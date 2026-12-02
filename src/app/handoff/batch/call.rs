//! One exact native source turn can trigger a fixed call, then one receipt.
use super::*;
use crate::{
    conversation::{ConversationItemKind, ConversationPage},
    workref::SourceCallRef,
};

#[derive(Clone, Debug)]
pub(super) struct SourceCall {
    turn: String,
    cwd: String,
    decision: Decision,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Decision {
    Awaiting,
    Accepted(SourceCallRef),
    Rejected,
}

impl HandoffBatch {
    pub(super) fn confirmation(&self) -> String {
        if self.call.is_some() {
            "ARM 2".into()
        } else {
            format!("SEND {}", self.entries.len())
        }
    }

    fn marker(&self) -> String {
        format!(
            "CODEX_TUI_CALL {} #{}",
            self.entries[0].intent.key, self.entries[0].index
        )
    }

    pub(super) fn source_call_lines(&self) -> Vec<String> {
        let call = self.call.as_ref().expect("call preview");
        let intent = &self.entries[0].intent;
        let mut lines = vec![
            "REVIEW CONDITIONAL CALL + RECEIPT RETURN".into(),
            format!("Target: {}", intent.from.target_identity),
            format!("CODEX_HOME: {}", intent.from.codex_home),
            format!("Source thread: {}", intent.from.thread_id),
            format!("Source turn: {}", call.turn),
            format!("Source CWD: {}", call.cwd),
            format!("Exact assistant marker: {}", self.marker()),
            format!("Recipient thread: {}", intent.to.thread_id),
            format!("Recipient CWD: {}", intent.expected_cwd),
        ];
        lines.extend(intent.message().lines().map(str::to_owned));
        lines.push("Return: fixed native receipt + local report pointer".into());
        lines.push("ARM 2 = max 2 native turns, 15 min; no body forwarding or retry".into());
        lines.push("Ctrl+G stops future sends; native approvals unchanged".into());
        lines
    }
}

impl AppState {
    pub(super) fn preview_source_call(
        &self,
        origin: &ThreadId,
        key: &str,
        index: usize,
    ) -> anyhow::Result<(DeliveryIntent, Option<HandoffBatch>)> {
        let intent = self.handoff_intent(origin, &format!("{key} #{index}"))?;
        let entry = Entry {
            index,
            intent: intent.clone(),
        };
        anyhow::ensure!(
            intent.from.thread_id == origin.0
                && intent.from.target_identity == intent.to.target_identity
                && intent.from.codex_home == intent.to.codex_home
                && intent.reply_to.is_none(),
            "call requires an original prepared handoff from the exact source"
        );
        anyhow::ensure!(self.entry_ready(&entry), "prepared handoff unavailable");
        let cwd = self
            .handoff_session_cwd(&intent.from)
            .ok_or_else(|| anyhow::anyhow!("source CWD unavailable"))?;
        let turn = self
            .source_active_turn(&origin.0)
            .ok_or_else(|| anyhow::anyhow!("open a currently running source turn first"))?;
        anyhow::ensure!(
            crate::text::sanitize_inline(&cwd) == cwd
                && cwd.len() <= 512
                && SourceCallRef::valid_id(turn),
            "unsafe source identity"
        );
        Ok((
            intent,
            Some(HandoffBatch {
                entries: vec![entry],
                cursor: 0,
                deadline: None,
                cancelled: false,
                call: Some(SourceCall {
                    turn: turn.to_owned(),
                    cwd,
                    decision: Decision::Awaiting,
                }),
            }),
        ))
    }

    fn source_active_turn(&self, id: &str) -> Option<&str> {
        let thread = self.thread_by_id(&ThreadId::new(id))?;
        let conversation = self.conversations.get(id)?;
        if thread.runtime != RuntimeStatus::Working
            || conversation.loading
            || conversation.error.is_some()
        {
            return None;
        }
        let turn = conversation.turns.last()?;
        (turn.status == "inProgress").then_some(turn.id.as_str())
    }

    pub(super) fn call_preview_ready(&self, batch: &HandoffBatch) -> bool {
        batch.call.as_ref().is_none_or(|call| {
            let source = &batch.entries[0].intent.from;
            self.source_active_turn(&source.thread_id) == Some(call.turn.as_str())
                && self.handoff_session_cwd(source).as_deref() == Some(call.cwd.as_str())
        })
    }

    pub(in crate::app::handoff) fn batch_waits_for_source(&self) -> bool {
        self.handoff_batch
            .as_ref()
            .is_some_and(|batch| batch.call.is_some())
    }

    fn source_unchanged(&self, batch: &HandoffBatch) -> bool {
        let Some(call) = &batch.call else {
            return true;
        };
        let source = &batch.entries[0].intent.from;
        self.native_write_allowed(&ThreadId::new(source.thread_id.clone()))
            && self.handoff_session_cwd(source).as_deref() == Some(call.cwd.as_str())
            && self
                .conversations
                .get(&source.thread_id)
                .is_some_and(|conversation| {
                    conversation.error.is_none()
                        && conversation
                            .turns
                            .last()
                            .is_some_and(|turn| turn.id == call.turn)
                })
            && !self
                .prompt_submissions
                .pending_thread_ids()
                .any(|id| id == &source.thread_id)
    }

    pub(super) fn call_admission_ready(&self, batch: &HandoffBatch) -> bool {
        batch.call.as_ref().is_none_or(|call| {
            matches!(&call.decision, Decision::Accepted(_)) && self.source_unchanged(batch)
        })
    }

    /// Only a freshly routed native latest page selects the fixed call.
    pub fn observe_handoff_call(&mut self, page: &ConversationPage) {
        let Some(batch) = self.handoff_batch.as_ref() else {
            return;
        };
        let Some(call) = &batch.call else {
            return;
        };
        let source = &batch.entries[0].intent.from;
        if !batch.active()
            || batch.cancelled
            || page.thread_id.0 != source.thread_id
            || (batch.cursor != 0 && !matches!(self.handoff_state, HandoffState::Reserving(_)))
        {
            return;
        }
        let marker = batch.marker();
        let decision = match page.turns.last() {
            Some(turn) if turn.id == call.turn && turn.status == "inProgress" => return,
            Some(turn) if turn.id == call.turn && turn.status == "completed" => {
                if matches!(&call.decision, Decision::Accepted(_)) {
                    return;
                }
                let mut matches = page.items.iter().filter(|item| {
                    item.turn_id == call.turn
                        && item.kind == ConversationItemKind::Assistant
                        && item.text.trim() == marker
                        && SourceCallRef::valid_id(&item.item_id)
                });
                match (matches.next(), matches.next()) {
                    (Some(item), None) => Decision::Accepted(SourceCallRef {
                        turn_id: call.turn.clone(),
                        item_id: item.item_id.clone(),
                    }),
                    _ => Decision::Rejected,
                }
            }
            _ => Decision::Rejected,
        };
        if let Some(call) = self
            .handoff_batch
            .as_mut()
            .and_then(|batch| batch.call.as_mut())
            && !matches!(&call.decision, Decision::Rejected)
        {
            call.decision = decision;
        }
    }

    /// Some(None) means waiting rather than advancing the ordinary batch.
    pub(super) fn advance_source_call(
        &mut self,
        batch: &HandoffBatch,
    ) -> Option<Option<Vec<Effect>>> {
        let call = batch.call.as_ref()?;
        if matches!(&call.decision, Decision::Rejected) || !self.source_unchanged(batch) {
            return Some(Some(self.stop_batch("source call declined or changed")));
        }
        let Decision::Accepted(receipt) = &call.decision else {
            return Some(None);
        };
        if !matches!(self.handoff_state, HandoffState::Idle) {
            return Some(None);
        }
        let entry = batch.current();
        if entry.status(&self.workref_ledger) != Some("prepared") {
            return None;
        }
        if !self.entry_ready(entry) {
            return Some(Some(self.stop_batch("call recipient changed")));
        }
        let mut intent = entry.intent.clone();
        intent.source_call = Some(receipt.clone());
        let intent = Box::new(intent);
        self.handoff_batch.as_mut()?.entries[0].intent = (*intent).clone();
        self.handoff_state = HandoffState::Reserving(intent.clone());
        self.handoff_notice("source call observed; reserving one approved message");
        Some(Some(vec![Effect::ReserveHandoff(intent)]))
    }

    pub(super) fn reserve_call_return(&mut self) -> Vec<Effect> {
        match self.call_return_entry() {
            Ok(entry) => {
                let intent = Box::new(entry.intent.clone());
                if let Some(batch) = &mut self.handoff_batch {
                    batch.entries.push(entry);
                    batch.cursor = 1;
                }
                self.handoff_state = HandoffState::Reserving(intent.clone());
                self.handoff_notice("native completion observed; reserving receipt return");
                crate::app::watch::reconcile(self, vec![Effect::ReserveHandoff(intent)])
            }
            Err(error) => self.stop_batch(&error.to_string()),
        }
    }

    fn call_return_entry(&self) -> anyhow::Result<Entry> {
        let batch = self.handoff_batch.as_ref().expect("active call");
        let call = batch.call.as_ref().expect("call grant");
        let entry = batch.current();
        anyhow::ensure!(
            self.call_admission_ready(batch)
                && self.handoff_recipient_cwd(&entry.intent.from).as_deref()
                    == Some(call.cwd.as_str()),
            "original source not idle at the authorized CWD"
        );
        let item = &self.workref_ledger.items[&entry.intent.key];
        let handoff = &item.handoffs[entry.index];
        let turn = handoff
            .receipt
            .as_deref()
            .and_then(|receipt| receipt.strip_prefix("native-turn:"))
            .ok_or_else(|| anyhow::anyhow!("native receipt missing"))?;
        let summary = format!(
            "Native #{} completed; turn={turn}; report: codex-tui workref report --key {} --json",
            entry.index, entry.intent.key
        );
        let intent = DeliveryIntent {
            key: entry.intent.key.clone(),
            from_alias: entry.intent.to_alias.clone(),
            to_alias: entry.intent.from_alias.clone(),
            from: entry.intent.to.clone(),
            to: entry.intent.from.clone(),
            summary,
            reply_to: Some(entry.index),
            expected_cwd: call.cwd.clone(),
            source_call: None,
            local_pair: false,
        };
        intent.validate(&self.workref_ledger)?;
        anyhow::ensure!(
            !item.handoffs.iter().any(|handoff| intent.matches(handoff)),
            "receipt return already exists; never replay"
        );
        Ok(Entry {
            index: item.handoffs.len(),
            intent,
        })
    }
}
