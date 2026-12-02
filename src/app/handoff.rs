//! One explicitly confirmed handoff at a time; native prompt tickets remain authoritative.
use super::*;
use crate::workref::{SessionRef, delivery::DeliveryIntent};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) mod batch;
mod picker;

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
        picker: Option<Box<picker::Picker>>,
    },
    Preview {
        origin: ThreadId,
        intent: Box<DeliveryIntent>,
        visible: PreviewVisibility,
        quick: bool,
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
            && self.handoff_batch.is_none()
            && !self.workref_link_pending
            && self.planning_store_error.is_none()
            && self.workref_scope_identity().is_some()
            && self.selected_local_target().is_some_and(|source| {
                source.kind == SourceKind::CodexThread
                    && self.local_target_live(&source)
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
        let origin = ThreadId::new(source.value);
        let picker = Some(Box::new(self.handoff_picker(&origin)));
        self.handoff_state = HandoffState::Select {
            origin,
            scope,
            picker,
        };
        self.input_buffer.clear();
        self.mutation_notice = None;
        self.input_mode = InputMode::HandoffDelivery;
    }

    fn handoff_session_cwd(&self, session: &SessionRef) -> Option<String> {
        let scope = self.workref_scope_identity()?;
        if scope.0 != session.target_identity || scope.1 != session.codex_home {
            return None;
        }
        let id = ThreadId::new(session.thread_id.clone());
        let thread = self.thread_by_id(&id)?;
        let cwd = &thread.metadata.cwd;
        if session.role == crate::workref::delivery::LOCAL_ROLE {
            return (!cwd.is_empty() && session.repository == *cwd).then(|| cwd.clone());
        }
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
        (!cwd.is_empty() && repo_matches).then(|| cwd.clone())
    }

    fn handoff_recipient_cwd(&self, session: &SessionRef) -> Option<String> {
        let id = ThreadId::new(session.thread_id.clone());
        let thread = self.thread_by_id(&id)?;
        if thread.runtime != RuntimeStatus::Ready
            || self
                .prompt_submissions
                .pending_thread_ids()
                .any(|pending| pending == &id.0)
            || self
                .pending_requests
                .iter()
                .any(|request| request.thread_id == id)
        {
            return None;
        }
        self.handoff_session_cwd(session)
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
        let (from_alias, to_alias, summary, reply_to) =
            if let Some(index) = selection.strip_prefix('#') {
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
                    handoff.reply_to,
                )
            } else if let Some(index) = selection.strip_prefix('@') {
                let index: usize = index.parse()?;
                let (from, to) = item.reply_route(index)?;
                anyhow::ensure!(
                    is_origin(&item.sessions[from]),
                    "select the original recipient to reply"
                );
                (
                    from.to_owned(),
                    to.to_owned(),
                    fields.next().unwrap_or_default().trim().to_string(),
                    Some(index),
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
                    None,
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
            reply_to,
            expected_cwd,
            source_call: None,
            local_pair: false,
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
            HandoffState::Select {
                origin,
                scope,
                picker,
            } => {
                if !self.handoff_origin_current(&origin)
                    || self.workref_scope_identity().as_ref() != Some(&scope)
                {
                    self.cancel_handoff_delivery();
                    self.handoff_notice("source or Target/Home changed; no message sent");
                    return vec![];
                }
                let quick = picker.is_some();
                let plan = if let Some(picker) = picker {
                    self.picker_intent(&origin, &picker)
                        .map(|intent| (intent, None))
                } else {
                    self.handoff_preview_plan(&origin, &self.input_buffer)
                };
                match plan {
                    Ok((intent, batch)) => {
                        self.handoff_batch = batch;
                        self.handoff_state = HandoffState::Preview {
                            origin,
                            intent: Box::new(intent),
                            visible: PreviewVisibility::default(),
                            quick,
                        };
                        self.input_buffer.clear();
                        self.mutation_notice = None;
                    }
                    Err(error) => self.handoff_notice(error.to_string()),
                }
            }
            HandoffState::Preview {
                origin,
                intent,
                visible,
                quick,
            } => {
                let confirmed = if quick {
                    self.input_buffer.is_empty()
                } else {
                    self.input_buffer == self.handoff_confirmation()
                };
                if !visible.0.load(Ordering::Relaxed) || !confirmed {
                    self.handoff_notice(self.handoff_editor_hint());
                    return vec![];
                }
                if !self.handoff_origin_current(&origin)
                    || self.handoff_recipient_cwd(&intent.to).as_deref()
                        != Some(intent.expected_cwd.as_str())
                    || intent.validate(&self.workref_ledger).is_err()
                    || !self.local_pair_source_ready(&intent)
                    || !self.batch_preview_ready()
                {
                    self.cancel_handoff_delivery();
                    self.handoff_notice("recipient identity or readiness changed; no message sent");
                    return vec![];
                }
                self.input_mode = InputMode::Normal;
                self.input_buffer.clear();
                self.start_handoff_batch(Instant::now());
                if self.batch_waits_for_source() {
                    self.handoff_state = HandoffState::Idle;
                    self.handoff_notice("call armed; waiting for the exact source Turn");
                    return vec![Effect::LoadConversation(origin)];
                }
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
            self.handoff_batch = None;
            self.input_mode = InputMode::Normal;
            self.input_buffer.clear();
        }
    }

    /// A queued terminal resize invalidates confirmation before the next key is handled.
    pub fn invalidate_handoff_preview(&self) {
        self.set_handoff_preview_visible(false);
    }

    pub(crate) fn set_handoff_preview_visible(&self, value: bool) {
        if let HandoffState::Preview { visible, .. } = &self.handoff_state {
            visible.0.store(value, Ordering::Relaxed);
        }
    }

    pub fn handoff_preview_lines(&self) -> Vec<String> {
        if let Some(lines) = self.batch_preview_lines() {
            return lines;
        }
        if let HandoffState::Preview { intent, quick, .. } = &self.handoff_state {
            let mut lines = vec![
                "REVIEW EXACT RECIPIENT / 核对准确接收方".into(),
                format!("Target: {}", intent.to.target_identity),
                format!("CODEX_HOME: {}", intent.to.codex_home),
                format!("Thread: {}", intent.to.thread_id),
                format!("CWD: {}", intent.expected_cwd),
                "Message (user-selected text only):".into(),
            ];
            if intent.local_pair {
                lines.push("Local collaboration only; no external issue is created".into());
            }
            lines.extend(intent.message().lines().map(str::to_owned));
            lines.push(if *quick {
                local_text(
                    self.language,
                    "Enter = send once; Esc cancels",
                    "Enter 确认发送一次；Esc 取消",
                )
                .into()
            } else {
                "SEND = one native turn; no automatic retry or steering".into()
            });
            return lines;
        }
        if let HandoffState::Select {
            picker: Some(picker),
            ..
        } = &self.handoff_state
        {
            return picker.lines(self.language);
        }
        self.advanced_handoff_lines()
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
            || !self.batch_allows_reservation(&intent, index, Instant::now())
            || !self.local_pair_source_ready(&intent)
            || self.handoff_recipient_cwd(&intent.to).as_deref()
                != Some(intent.expected_cwd.as_str())
            || intent.validate(&self.workref_ledger).is_err()
            || !self
                .workref_ledger
                .items
                .get(&intent.key)
                .is_some_and(|item| {
                    item.handoffs.get(index).is_some_and(|handoff| {
                        intent.matches(handoff)
                            && handoff.status == "unknown"
                            && handoff.source_call == intent.source_call
                    })
                })
        {
            self.handoff_state = HandoffState::Idle;
            self.handoff_batch = None;
            self.handoff_notice(
                "reservation retained as unknown; consent or target changed; no send",
            );
            return vec![];
        }
        let id = ThreadId::new(intent.to.thread_id.clone());
        let Some(request_id) = self.prompt_submissions.begin(&id) else {
            self.handoff_state = HandoffState::Idle;
            self.handoff_batch = None;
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
        if !matches!(self.handoff_state, HandoffState::Idle) || self.handoff_batch.is_some() {
            self.handoff_storage_uncertain(error);
        }
    }

    pub fn handoff_storage_uncertain(&mut self, error: &str) {
        self.handoff_batch = None;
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
mod tests;
