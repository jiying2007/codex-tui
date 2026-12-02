//! Complete pre-authorization preview of immutable prepared entries.
use super::*;

impl AppState {
    pub(in crate::app::handoff) fn handoff_preview_plan(
        &self,
        origin: &ThreadId,
        input: &str,
    ) -> anyhow::Result<(DeliveryIntent, Option<HandoffBatch>)> {
        let mut words = input.split_whitespace();
        let key = words.next().unwrap_or_default();
        let selection = words.next().unwrap_or_default();
        if let Some(index) = selection.strip_prefix("!#") {
            anyhow::ensure!(words.next().is_none(), "call accepts only KEY !#index");
            return self.preview_source_call(origin, key, index.parse()?);
        }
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
                call: None,
            }),
        ))
    }

    pub(in crate::app::handoff) fn handoff_confirmation(&self) -> String {
        self.handoff_batch
            .as_ref()
            .map(HandoffBatch::confirmation)
            .unwrap_or_else(|| "SEND".into())
    }

    pub(in crate::app::handoff) fn batch_preview_ready(&self) -> bool {
        self.handoff_batch.as_ref().is_none_or(|batch| {
            !batch.active()
                && batch.entries.iter().all(|entry| self.entry_ready(entry))
                && self.call_preview_ready(batch)
        })
    }
}
