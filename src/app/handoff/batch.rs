//! Ephemeral operator-authorized batches. No daemon, model-driven expansion or replay.
use super::*;
use std::time::Duration;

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
    pub(super) fn handoff_preview_plan(
        &self,
        origin: &ThreadId,
        input: &str,
    ) -> anyhow::Result<(DeliveryIntent, Option<HandoffBatch>)> {
        let mut words = input.split_whitespace();
        let key = words.next().unwrap_or_default();
        let selection = words.next().unwrap_or_default();
        if !selection.starts_with('#') || !selection.contains(',') {
            return Ok((self.handoff_intent(origin, input)?, None));
        }
        anyhow::ensure!(words.next().is_none(), "batch accepts only KEY #0,#1[,#2]");
        let indices = selection.split(',').collect::<Vec<_>>();
        anyhow::ensure!(
            (2..=MAX_BATCH).contains(&indices.len()),
            "batch requires 2 or 3 explicitly prepared handoffs"
        );
        let scope = self
            .workref_scope_identity()
            .ok_or_else(|| anyhow::anyhow!("live Target/Home unavailable"))?;
        let mut entries = Vec::new();
        let mut recipients = BTreeSet::new();
        for value in indices {
            let index: usize = value
                .strip_prefix('#')
                .ok_or_else(|| anyhow::anyhow!("each index must start with #"))?
                .parse()?;
            let intent = self.handoff_intent(origin, &format!("{key} #{index}"))?;
            anyhow::ensure!(
                intent.from.target_identity == scope.0
                    && intent.from.codex_home == scope.1
                    && intent.from.thread_id == origin.0,
                "batch requires one exact live source session"
            );
            anyhow::ensure!(
                recipients.insert(intent.to.thread_id.clone()),
                "batch recipients must be distinct native sessions"
            );
            let entry = Entry { index, intent };
            anyhow::ensure!(
                entry.status(&self.workref_ledger) == Some("prepared"),
                "batch entry is not an unambiguous prepared handoff"
            );
            entries.push(entry);
        }
        let first = entries[0].intent.clone();
        Ok((
            first,
            Some(HandoffBatch {
                entries,
                cursor: 0,
                deadline: None,
                cancelled: false,
            }),
        ))
    }

    pub(super) fn handoff_confirmation(&self) -> String {
        self.handoff_batch
            .as_ref()
            .map(|batch| format!("SEND {}", batch.entries.len()))
            .unwrap_or_else(|| "SEND".into())
    }

    fn entry_ready(&self, entry: &Entry) -> bool {
        !self.should_quit
            && self.planning_store_error.is_none()
            && !self.workref_link_pending
            && entry.status(&self.workref_ledger) == Some("prepared")
            && self.handoff_recipient_cwd(&entry.intent.to).as_deref()
                == Some(entry.intent.expected_cwd.as_str())
            && self.thread_by_id(&ThreadId::new(entry.intent.from.thread_id.clone())).is_some()
    }

    pub(super) fn batch_preview_ready(&self) -> bool {
        self.handoff_batch.as_ref().is_none_or(|batch| {
            !batch.active() && batch.entries.iter().all(|entry| self.entry_ready(entry))
        })
    }

    pub(super) fn start_handoff_batch(&mut self, now: Instant) {
        if let Some(batch) = &mut self.handoff_batch {
            batch.deadline = Some(now + BATCH_TTL);
        }
    }

    pub(super) fn batch_preview_lines(&self) -> Option<Vec<String>> {
        let batch = self.handoff_batch.as_ref()?;
        if batch.active() {
            return None;
        }
        let first = &batch.entries[0].intent;
        let mut lines = vec![
            format!("REVIEW ALL {} RECIPIENTS / 核对全部接收方", batch.entries.len()),
            format!("Target: {}", first.to.target_identity),
            format!("CODEX_HOME: {}", first.to.codex_home),
        ];
        for entry in &batch.entries {
            lines.push(format!(
                "#{} Thread: {}",
                entry.index, entry.intent.to.thread_id
            ));
            lines.push(format!("CWD: {}", entry.intent.expected_cwd));
            lines.extend(entry.intent.message().lines().map(str::to_owned));
        }
        lines.push(format!(
            "{} = sequential native turns, at most {}, 15 min consent",
            self.handoff_confirmation(),
            batch.entries.len()
        ));
        lines.push("Stop on failure/unknown; Ctrl+G stops future sends; no replay".into());
        Some(lines)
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
        })
    }

    pub(in crate::app) fn batch_watch_owner(&self) -> Option<&str> {
        let batch = self.handoff_batch.as_ref()?;
        if !batch.active() || batch.cancelled {
            return None;
        }
        let id = &batch.current().intent.to.thread_id;
        self.thread_index_by_id.contains_key(id).then_some(id.as_str())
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
        batch.active().then(|| self.stop_batch("operator cancelled"))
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
            || scope.as_ref().is_none_or(|(target, home)| {
                *target != entry.intent.to.target_identity || *home != entry.intent.to.codex_home
            })
        {
            return Some(self.stop_batch("consent expired or scope/store changed"));
        }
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
            self.handoff_batch = None;
            self.handoff_notice("batch native turns completed; business acceptance not established");
            return Some(crate::app::watch::reconcile(self, vec![]));
        }
        let next = &batch.entries[next_index];
        if !self.entry_ready(next) {
            return Some(self.stop_batch("next recipient or prepared record changed"));
        }
        let intent = Box::new(next.intent.clone());
        self.handoff_batch.as_mut()?.cursor = next_index;
        self.handoff_state = HandoffState::Reserving(intent.clone());
        self.handoff_notice(format!("batch step {} reserved for local commit", next_index + 1));
        Some(crate::app::watch::reconcile(
            self,
            vec![Effect::ReserveHandoff(intent)],
        ))
    }
}
