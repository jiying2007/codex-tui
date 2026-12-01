//! One explicitly confirmed handoff at a time; native prompt tickets remain authoritative.
use super::*;
use crate::workref::{SessionRef, delivery::DeliveryIntent};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Default)]
pub(super) struct PreviewVisibility(AtomicBool);

impl Clone for PreviewVisibility {
    fn clone(&self) -> Self {
        Self(AtomicBool::new(self.0.load(Ordering::Relaxed)))
    }
}

#[derive(Clone, Debug, Default)]
pub(super) enum HandoffState {
    #[default]
    Idle,
    Select {
        origin: ThreadId,
        scope: (String, String),
    },
    Preview {
        origin: ThreadId,
        intent: Box<DeliveryIntent>,
        visible: PreviewVisibility,
    },
    Reserving(Box<DeliveryIntent>),
    Sending {
        intent: Box<DeliveryIntent>,
        index: usize,
        request_id: u64,
    },
    Recording {
        intent: Box<DeliveryIntent>,
        turn_id: String,
    },
}

impl AppState {
    pub fn handoff_delivery_available(&self) -> bool {
        matches!(self.handoff_state, HandoffState::Idle)
            && !self.workref_link_pending
            && self.planning_store_error.is_none()
            && self.workref_scope_identity().is_some()
            && self.selected_local_target().is_some_and(|source| {
                source.kind == SourceKind::CodexThread
                    && !self.manual_workrefs_for_thread(&source.value).is_empty()
            })
    }

    pub(super) fn begin_handoff_delivery(&mut self) {
        if !self.handoff_delivery_available() {
            return;
        }
        let Some(source) = self.selected_local_target() else {
            return;
        };
        let Some(scope) = self.workref_scope_identity() else {
            return;
        };
        self.handoff_state = HandoffState::Select {
            origin: ThreadId::new(source.value),
            scope,
        };
        self.input_buffer.clear();
        self.input_mode = InputMode::HandoffDelivery;
    }

    fn handoff_recipient_cwd(&self, session: &SessionRef) -> Option<String> {
        let scope = self.workref_scope_identity()?;
        if scope.0 != session.target_identity || scope.1 != session.codex_home {
            return None;
        }
        let id = ThreadId::new(session.thread_id.clone());
        let thread = self.thread_by_id(&id)?;
        if thread.runtime != RuntimeStatus::Ready
            || self
                .pending_requests
                .iter()
                .any(|request| request.thread_id == id)
            || thread.metadata.cwd.is_empty()
        {
            return None;
        }
        let cwd = &thread.metadata.cwd;
        let repo_matches = session.repository == *cwd
            || session.repository == thread.workspace
            || self.git_context(&id).is_some_and(|context| {
                context.cwd == *cwd
                    && context.error.is_none()
                    && context
                        .repo
                        .as_ref()
                        .is_some_and(|repo| repo.primary_root == session.repository)
            });
        repo_matches.then(|| cwd.clone())
    }

    fn handoff_intent(&self, origin: &ThreadId, input: &str) -> anyhow::Result<DeliveryIntent> {
        let mut fields = input.trim().splitn(3, ' ');
        let key = fields.next().unwrap_or_default();
        let selection = fields.next().unwrap_or_default();
        let item = self
            .workref_ledger
            .items
            .get(key)
            .ok_or_else(|| anyhow::anyhow!("unknown workref key"))?;
        let scope = self
            .workref_scope_identity()
            .ok_or_else(|| anyhow::anyhow!("live Target/Home unavailable"))?;
        let is_origin = |session: &SessionRef| {
            session.target_identity == scope.0
                && session.codex_home == scope.1
                && session.thread_id == origin.0
        };
        let (from_alias, to_alias, summary) = if let Some(index) = selection.strip_prefix('#') {
            let index: usize = index.parse()?;
            let handoff = item
                .handoffs
                .get(index)
                .ok_or_else(|| anyhow::anyhow!("unknown handoff index"))?;
            anyhow::ensure!(handoff.status == "prepared", "handoff not prepared");
            anyhow::ensure!(
                fields.next().is_none(),
                "prepared handoff takes only KEY #index"
            );
            (
                handoff.from_alias.clone(),
                handoff.to_alias.clone(),
                handoff.summary.clone(),
            )
        } else {
            let mut matches = item
                .sessions
                .iter()
                .filter(|(_, session)| is_origin(session));
            let (alias, _) = matches
                .next()
                .ok_or_else(|| anyhow::anyhow!("selected source is not linked"))?;
            anyhow::ensure!(matches.next().is_none(), "source aliases are ambiguous");
            (
                alias.clone(),
                selection.to_string(),
                fields.next().unwrap_or_default().trim().to_string(),
            )
        };
        let from = item
            .sessions
            .get(&from_alias)
            .ok_or_else(|| anyhow::anyhow!("source alias missing"))?;
        let to = item
            .sessions
            .get(&to_alias)
            .ok_or_else(|| anyhow::anyhow!("recipient alias missing"))?;
        anyhow::ensure!(
            is_origin(from) || is_origin(to),
            "select the linked source or exact recipient"
        );
        let expected_cwd = self.handoff_recipient_cwd(to).ok_or_else(|| {
            anyhow::anyhow!("recipient not idle/visible in active Target/Home; locate it first")
        })?;
        let intent = DeliveryIntent {
            key: key.into(),
            from_alias,
            to_alias,
            from: from.clone(),
            to: to.clone(),
            summary,
            expected_cwd,
        };
        intent.validate(&self.workref_ledger)?;
        anyhow::ensure!(
            !item
                .handoffs
                .iter()
                .any(|handoff| { intent.matches(handoff) && handoff.status != "prepared" }),
            "this handoff already has a receipt or uncertain outcome"
        );
        Ok(intent)
    }

    fn handoff_notice(&mut self, text: impl Into<String>) {
        self.mutation_notice = Some(text.into());
    }

    fn handoff_origin_current(&self, origin: &ThreadId) -> bool {
        self.selected_local_target().is_some_and(|source| {
            source.kind == SourceKind::CodexThread && source.value == origin.0
        })
    }

    pub(super) fn commit_handoff_delivery(&mut self) -> Vec<Effect> {
        match self.handoff_state.clone() {
            HandoffState::Select { origin, scope } => {
                if !self.handoff_origin_current(&origin)
                    || self.workref_scope_identity().as_ref() != Some(&scope)
                {
                    self.cancel_handoff_delivery();
                    self.handoff_notice("source or Target/Home changed; no message sent");
                    return vec![];
                }
                match self.handoff_intent(&origin, &self.input_buffer) {
                    Ok(intent) => {
                        self.handoff_state = HandoffState::Preview {
                            origin,
                            intent: Box::new(intent),
                            visible: PreviewVisibility::default(),
                        };
                        self.input_buffer.clear();
                    }
                    Err(error) => self.handoff_notice(error.to_string()),
                }
            }
            HandoffState::Preview {
                origin,
                intent,
                visible,
            } => {
                if !visible.0.load(Ordering::Relaxed) || self.input_buffer != "SEND" {
                    self.handoff_notice("type SEND to confirm the displayed recipient and message");
                    return vec![];
                }
                if !self.handoff_origin_current(&origin)
                    || self.handoff_recipient_cwd(&intent.to).as_deref()
                        != Some(intent.expected_cwd.as_str())
                    || intent.validate(&self.workref_ledger).is_err()
                {
                    self.cancel_handoff_delivery();
                    self.handoff_notice("recipient identity or readiness changed; no message sent");
                    return vec![];
                }
                self.input_mode = InputMode::Normal;
                self.input_buffer.clear();
                self.handoff_state = HandoffState::Reserving(intent.clone());
                return vec![Effect::ReserveHandoff(intent)];
            }
            _ => {}
        }
        vec![]
    }

    pub(super) fn cancel_handoff_delivery(&mut self) {
        if matches!(
            self.handoff_state,
            HandoffState::Select { .. } | HandoffState::Preview { .. }
        ) {
            self.handoff_state = HandoffState::Idle;
            self.input_mode = InputMode::Normal;
            self.input_buffer.clear();
        }
    }

    pub(crate) fn set_handoff_preview_visible(&self, value: bool) {
        if let HandoffState::Preview { visible, .. } = &self.handoff_state {
            visible.0.store(value, Ordering::Relaxed);
        }
    }

    pub fn handoff_preview_lines(&self) -> Vec<String> {
        if let HandoffState::Preview { intent, .. } = &self.handoff_state {
            return vec![
                "REVIEW EXACT RECIPIENT / 核对准确接收方".into(),
                format!("Target: {}", intent.to.target_identity),
                format!("CODEX_HOME: {}", intent.to.codex_home),
                format!("Thread: {}", intent.to.thread_id),
                format!("CWD: {}", intent.expected_cwd),
                "Message (user-selected text only):".into(),
                format!(
                    "[WorkRef {} / {} -> {}]",
                    intent.key, intent.from_alias, intent.to_alias
                ),
                intent.summary.clone(),
                "SEND = one native turn; no automatic retry or steering".into(),
            ];
        }
        let Some(origin) = self.selected_local_target() else {
            return vec![];
        };
        self.manual_workrefs_for_thread(&origin.value)
            .into_iter()
            .take(4)
            .map(|(key, _, item)| {
                format!(
                    "{key} · aliases: {}",
                    item.sessions.keys().cloned().collect::<Vec<_>>().join(", ")
                )
            })
            .collect()
    }

    /// Only the committed reservation from this invocation may lead to one send.
    pub fn finish_handoff_reservation(
        &mut self,
        intent: Box<DeliveryIntent>,
        result: Result<(WorkRefLedger, usize), String>,
    ) -> Vec<Effect> {
        let HandoffState::Reserving(expected) = &self.handoff_state else {
            return vec![];
        };
        if expected != &intent {
            self.handoff_storage_uncertain("reservation identity mismatch");
            return vec![];
        }
        let (ledger, index) = match result {
            Ok(value) => value,
            Err(error) => {
                self.handoff_storage_uncertain(&error);
                return vec![];
            }
        };
        self.install_workrefs(Some(ledger));
        if self.should_quit
            || self.handoff_recipient_cwd(&intent.to).as_deref()
                != Some(intent.expected_cwd.as_str())
            || intent.validate(&self.workref_ledger).is_err()
            || !self
                .workref_ledger
                .items
                .get(&intent.key)
                .is_some_and(|item| {
                    item.handoffs.get(index).is_some_and(|handoff| {
                        intent.matches(handoff) && handoff.status == "unknown"
                    })
                })
        {
            self.handoff_state = HandoffState::Idle;
            self.handoff_notice("reservation retained as unknown; target changed; no send");
            return vec![];
        }
        let id = ThreadId::new(intent.to.thread_id.clone());
        let Some(request_id) = self.prompt_submissions.begin(&id) else {
            self.handoff_state = HandoffState::Idle;
            self.handoff_notice("native prompt already pending; reservation retained; no send");
            return vec![];
        };
        // Never clear or replace the recipient's unrelated composer draft.
        self.prompt_submissions.edited(&id);
        let effect = Effect::SubmitHandoff {
            thread_id: id,
            request_id,
            text: intent.message(),
            expected_cwd: intent.expected_cwd.clone(),
        };
        self.handoff_state = HandoffState::Sending {
            intent,
            index,
            request_id,
        };
        self.handoff_notice("handoff reserved; waiting for native Turn receipt");
        super::watch::reconcile(self, vec![effect])
    }

    pub fn handoff_native_receipt(
        &mut self,
        thread: &ThreadId,
        request_id: u64,
        turn_id: String,
    ) -> Option<Effect> {
        let HandoffState::Sending {
            intent,
            index,
            request_id: expected,
        } = &self.handoff_state
        else {
            return None;
        };
        if *expected != request_id || intent.to.thread_id != thread.0 {
            return None;
        }
        let scope = self.workref_scope_identity();
        if scope.as_ref().is_none_or(|(target, home)| {
            target != &intent.to.target_identity || home != &intent.to.codex_home
        }) {
            self.handoff_storage_uncertain("native receipt scope changed");
            return None;
        }
        let effect = Effect::RecordHandoff {
            intent: intent.clone(),
            index: *index,
            turn_id: turn_id.clone(),
        };
        self.handoff_state = HandoffState::Recording {
            intent: intent.clone(),
            turn_id,
        };
        Some(effect)
    }

    pub(super) fn handoff_prompt_failed(&mut self, thread: &ThreadId, request_id: u64) {
        if matches!(
            &self.handoff_state,
            HandoffState::Sending { intent, request_id: expected, .. }
                if *expected == request_id && intent.to.thread_id == thread.0
        ) {
            self.handoff_state = HandoffState::Idle;
            self.handoff_notice("handoff outcome unknown; inspect exact recipient history; never retry automatically");
        }
    }

    pub fn finish_handoff_record(&mut self, result: Result<WorkRefLedger, String>) {
        match result {
            Ok(ledger) => {
                self.install_workrefs(Some(ledger));
                if matches!(self.handoff_state, HandoffState::Recording { .. }) {
                    self.handoff_state = HandoffState::Idle;
                    self.handoff_notice(
                        "native Turn receipt saved; task completion not established",
                    );
                }
            }
            Err(error) => self.handoff_storage_uncertain(&error),
        }
    }

    pub fn finish_handoff_observation(&mut self, result: Result<WorkRefLedger, String>) {
        match result {
            Ok(ledger) => self.install_workrefs(Some(ledger)),
            Err(error) => self.handoff_storage_uncertain(&error),
        }
    }

    pub(super) fn handoff_scope_changed(&mut self) {
        let stale = match &self.handoff_state {
            HandoffState::Sending { intent, .. } => {
                self.workref_scope_identity().as_ref()
                    != Some(&(
                        intent.to.target_identity.clone(),
                        intent.to.codex_home.clone(),
                    ))
            }
            _ => false,
        };
        if stale {
            self.handoff_storage_uncertain("recipient scope changed while awaiting native receipt");
        }
    }

    pub fn handoff_worker_stopped(&mut self, error: &str) {
        if !matches!(self.handoff_state, HandoffState::Idle) {
            self.handoff_storage_uncertain(error);
        }
    }

    pub fn handoff_storage_uncertain(&mut self, error: &str) {
        self.handoff_state = HandoffState::Idle;
        self.install_workrefs(None);
        if self.input_mode == InputMode::HandoffDelivery {
            self.input_mode = InputMode::Normal;
            self.input_buffer.clear();
        }
        self.handoff_notice(format!(
            "handoff local outcome unconfirmed; inspect SQLite before retry: {error}"
        ));
    }

    /// Completion observation is read-only until the existing store worker commits.
    pub fn handoff_observation_scope(
        &self,
        page: &crate::conversation::ConversationPage,
    ) -> Option<(String, String)> {
        let (target, home) = self.workref_scope_identity()?;
        let recording = matches!(&self.handoff_state, HandoffState::Recording { intent, turn_id }
            if intent.to.target_identity == target && intent.to.codex_home == home
                && intent.to.thread_id == page.thread_id.0
                && crate::workref::delivery::native_terminal_state(page, turn_id).is_some());
        (recording
            || crate::workref::delivery::has_terminal_observation(
                &self.workref_ledger,
                &target,
                &home,
                page,
            ))
        .then_some((target, home))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{Action, reduce},
        app_server_target::ResolvedAppServerTarget,
        backend::{CodexBackend, FakeBackend},
        store::LocalStateV1,
        workref::WorkItem,
    };

    fn configured() -> AppState {
        let target = ResolvedAppServerTarget::implicit_local(None);
        let mut app = AppState::new(FakeBackend::scaled(3).snapshot().threads);
        app.configure_operator_target(&target);
        app.apply_local_state(&LocalStateV1::default());
        let mut status = crate::backend::BackendStatus::starting(target.status_source());
        status.connected = true;
        status.codex_home = Some("/home/test/.codex".into());
        app.backend_status = status;
        app.bind_operator_status();
        let mut ledger = WorkRefLedger::default();
        ledger
            .add_item(
                "BUG17".into(),
                WorkItem::new(
                    "local-draft".into(),
                    "robot".into(),
                    "technical".into(),
                    "BUG17".into(),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        app.install_workrefs(Some(ledger.clone()));
        let (target_identity, codex_home) = app.workref_scope_identity().unwrap();
        for (index, alias) in ["soc", "mcu"].into_iter().enumerate() {
            let thread = &mut app.threads[index];
            thread.runtime = RuntimeStatus::Ready;
            thread.metadata.cwd = format!("/repo/{alias}");
            ledger
                .add_session(
                    "BUG17",
                    alias.into(),
                    SessionRef {
                        target_identity: target_identity.clone(),
                        codex_home: codex_home.clone(),
                        thread_id: thread.id.0.clone(),
                        repository: thread.metadata.cwd.clone(),
                        role: "development".into(),
                    },
                )
                .unwrap();
        }
        app.view = View::Thread(app.threads[0].id.clone());
        app.install_workrefs(Some(ledger));
        app
    }

    fn preview(app: &mut AppState) {
        reduce(app, Action::BeginHandoffDelivery);
        assert_eq!(app.input_mode, InputMode::HandoffDelivery);
        reduce(app, Action::InputText("BUG17 mcu inspect r3".into()));
        assert!(reduce(app, Action::CommitInput).is_empty());
    }

    #[test]
    fn directed_handoff_requires_rendered_confirmation_and_durable_reservation() {
        let mut app = configured();
        preview(&mut app);
        reduce(&mut app, Action::InputText("SEND".into()));
        assert!(reduce(&mut app, Action::CommitInput).is_empty());
        app.set_handoff_preview_visible(true);
        let effects = reduce(&mut app, Action::CommitInput);
        let intent = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::ReserveHandoff(intent) => Some(intent),
                _ => None,
            })
            .expect("reservation, not a native send");
        let mut ledger = app.workref_ledger.as_ref().clone();
        let index = intent.reserve(&mut ledger).unwrap();
        let effects = app.finish_handoff_reservation(intent.clone(), Ok((ledger, index)));
        let (thread, request_id) = effects
            .into_iter()
            .find_map(|effect| match effect {
                Effect::SubmitHandoff {
                    thread_id,
                    request_id,
                    expected_cwd,
                    text,
                } => {
                    assert_eq!(expected_cwd, "/repo/mcu");
                    assert_eq!(text, intent.message());
                    Some((thread_id, request_id))
                }
                _ => None,
            })
            .expect("send after storage receipt");
        assert_eq!(thread, app.threads[1].id);
        assert!(
            app.finish_handoff_reservation(intent.clone(), Err("duplicate".into()))
                .is_empty()
        );
        assert!(
            app.handoff_native_receipt(&thread, request_id + 1, "wrong".into())
                .is_none()
        );
        assert!(matches!(
            app.handoff_native_receipt(&thread, request_id, "turn-a".into()),
            Some(Effect::RecordHandoff { .. })
        ));
    }

    #[test]
    fn directed_handoff_fails_closed_on_busy_recipient_and_home_drift() {
        let mut app = configured();
        preview(&mut app);
        app.set_handoff_preview_visible(true);
        app.threads[1].runtime = RuntimeStatus::Working;
        reduce(&mut app, Action::InputText("SEND".into()));
        assert!(reduce(&mut app, Action::CommitInput).is_empty());
        assert_eq!(app.input_mode, InputMode::Normal);

        let mut app = configured();
        preview(&mut app);
        app.set_handoff_preview_visible(true);
        app.backend_status.codex_home = Some("/other/.codex".into());
        reduce(&mut app, Action::InputText("SEND".into()));
        assert!(reduce(&mut app, Action::CommitInput).is_empty());
    }
}
