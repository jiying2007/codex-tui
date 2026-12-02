//! Ephemeral operator-authorized batches. No daemon, model-driven expansion or replay.
use super::*;
use std::time::Duration;

mod call;
mod preview;
mod preview_lines;

const MAX_BATCH: usize = 3;
const BATCH_TTL: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Debug)]
struct Entry {
    index: usize,
    intent: DeliveryIntent,
}

impl Entry {
    fn status<'a>(&self, ledger: &'a WorkRefLedger) -> Option<&'a str> {
        self.intent.validate(ledger).ok()?;
        let item = ledger.items.get(&self.intent.key)?;
        let handoff = item.handoffs.get(self.index)?;
        if !self.intent.matches(handoff)
            || item
                .handoffs
                .iter()
                .filter(|candidate| self.intent.matches(candidate))
                .count()
                != 1
        {
            return None;
        }
        Some(handoff.status.as_str())
    }
}

#[derive(Clone, Debug)]
pub(in crate::app) struct HandoffBatch {
    entries: Vec<Entry>,
    cursor: usize,
    deadline: Option<Instant>,
    cancelled: bool,
    call: Option<call::SourceCall>,
}

impl HandoffBatch {
    fn current(&self) -> &Entry {
        &self.entries[self.cursor]
    }

    fn active(&self) -> bool {
        self.deadline.is_some()
    }

    fn within_budget(&self, now: Instant) -> bool {
        !self.cancelled && self.deadline.is_some_and(|deadline| now < deadline)
    }
}

impl AppState {
    fn entry_ready(&self, entry: &Entry) -> bool {
        !self.should_quit
            && self.planning_store_error.is_none()
            && !self.workref_link_pending
            && entry.status(&self.workref_ledger) == Some("prepared")
            && self.handoff_recipient_cwd(&entry.intent.to).as_deref()
                == Some(entry.intent.expected_cwd.as_str())
            && self
                .thread_by_id(&ThreadId::new(entry.intent.from.thread_id.clone()))
                .is_some()
    }

    pub(super) fn start_handoff_batch(&mut self, now: Instant) {
        if let Some(batch) = &mut self.handoff_batch {
            batch.deadline = Some(now + BATCH_TTL);
        }
    }

    pub(super) fn batch_allows_reservation(
        &self,
        intent: &DeliveryIntent,
        index: usize,
        now: Instant,
    ) -> bool {
        self.handoff_batch.as_ref().is_none_or(|batch| {
            batch.within_budget(now)
                && batch.current().index == index
                && batch.current().intent == *intent
                && self.planning_store_error.is_none()
                && self.thread_index_by_id.contains_key(&intent.from.thread_id)
                && self.call_admission_ready(batch)
        })
    }

    pub(in crate::app) fn batch_watch_owners(&self) -> Vec<String> {
        let Some(batch) = self.handoff_batch.as_ref() else {
            return vec![];
        };
        if !batch.active() || batch.cancelled {
            return vec![];
        }
        let mut owners = vec![batch.current().intent.to.thread_id.clone()];
        if batch.call.is_some() {
            owners.push(batch.entries[0].intent.from.thread_id.clone());
        }
        owners.retain(|id| self.thread_index_by_id.contains_key(id));
        owners
    }

    fn stop_batch(&mut self, reason: &str) -> Vec<Effect> {
        if matches!(self.handoff_state, HandoffState::Reserving(_)) {
            // Keep the reservation identity until its ordered store reply arrives.
            // The admission check will suppress the native send.
            if let Some(batch) = &mut self.handoff_batch {
                batch.cancelled = true;
            }
        } else {
            self.handoff_batch = None;
        }
        self.handoff_notice(format!(
            "batch stopped: {reason}; already admitted native turns are not interrupted"
        ));
        crate::app::watch::reconcile(self, vec![])
    }

    pub fn stop_active_handoff_batch(&mut self) -> Option<Vec<Effect>> {
        let batch = self.handoff_batch.as_ref()?;
        (batch.active() && !batch.cancelled).then(|| self.stop_batch("operator cancelled"))
    }

    /// Called after ordered registry and storage events. No new RPC is admitted
    /// until the preceding exact native completion has been durably recorded.
    pub fn advance_handoff_batch(&mut self, now: Instant) -> Option<Vec<Effect>> {
        let batch = self.handoff_batch.as_ref()?;
        if !batch.active() || batch.cancelled {
            return None;
        }
        let entry = batch.current();
        let scope = self.workref_scope_identity();
        if !batch.within_budget(now)
            || self.should_quit
            || self.planning_store_error.is_some()
            || !self
                .thread_index_by_id
                .contains_key(&entry.intent.from.thread_id)
            || !self
                .thread_index_by_id
                .contains_key(&entry.intent.to.thread_id)
            || scope.as_ref().is_none_or(|(target, home)| {
                *target != entry.intent.to.target_identity || *home != entry.intent.to.codex_home
            })
        {
            return Some(self.stop_batch("consent expired or session/scope/store changed"));
        }
        if batch.call.is_some() && batch.cursor == 0 {
            let snapshot = batch.clone();
            if let Some(effects) = self.advance_source_call(&snapshot) {
                return effects;
            }
        }
        let batch = self.handoff_batch.as_ref()?;
        let entry = batch.current();
        if !matches!(self.handoff_state, HandoffState::Idle) {
            return None;
        }
        match entry.status(&self.workref_ledger) {
            Some("submitted") => {
                if self
                    .conversations
                    .get(&entry.intent.to.thread_id)
                    .is_some_and(|conversation| conversation.error.is_some())
                {
                    return Some(self.stop_batch("recipient history unavailable"));
                }
                return None;
            }
            Some("completed") => {}
            _ => return Some(self.stop_batch("previous outcome not completed")),
        }
        let next_index = batch.cursor + 1;
        if next_index == batch.entries.len() {
            if batch.call.is_some() && batch.cursor == 0 {
                return Some(self.reserve_call_return());
            }
            self.handoff_batch = None;
            self.handoff_notice(
                "batch native turns completed; business acceptance not established",
            );
            return Some(crate::app::watch::reconcile(self, vec![]));
        }
        let next = &batch.entries[next_index];
        if !self.entry_ready(next) {
            return Some(self.stop_batch("next recipient or prepared record changed"));
        }
        let intent = Box::new(next.intent.clone());
        self.handoff_batch.as_mut()?.cursor = next_index;
        self.handoff_state = HandoffState::Reserving(intent.clone());
        self.handoff_notice(format!(
            "batch step {} reserved for local commit",
            next_index + 1
        ));
        Some(crate::app::watch::reconcile(
            self,
            vec![Effect::ReserveHandoff(intent)],
        ))
    }
}
