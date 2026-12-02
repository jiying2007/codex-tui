//! Ad hoc local collaboration: exact current scope, no external ticket.
use super::*;
use crate::workref::delivery::LOCAL_ROLE;

fn local_session(thread: &ThreadSummary, scope: &(String, String)) -> SessionRef {
    SessionRef {
        target_identity: scope.0.clone(),
        codex_home: scope.1.clone(),
        thread_id: thread.id.0.clone(),
        repository: thread.metadata.cwd.clone(),
        role: LOCAL_ROLE.into(),
    }
}

impl AppState {
    pub(super) fn extend_local_picker(&self, origin: &ThreadId, rows: &mut Vec<Row>) {
        let Some(scope) = self.workref_scope_identity() else {
            return;
        };
        let Some(source) = self.thread_by_id(origin) else {
            return;
        };
        let from = local_session(source, &scope);
        if self.handoff_session_cwd(&from).is_none() || rows.len() > MAX_ROWS {
            return;
        }
        let covered = rows
            .iter()
            .filter(|row| matches!(row.kind, Choice::New))
            .map(|row| row.intent.to.thread_id.clone())
            .collect::<BTreeSet<_>>();
        for index in self.visible_indices() {
            let Some(thread) = self.threads.get(index) else {
                continue;
            };
            if thread.id == *origin || covered.contains(&thread.id.0) {
                continue;
            }
            let to = local_session(thread, &scope);
            if self.handoff_recipient_cwd(&to).is_none() {
                continue;
            }
            let Ok(intent) = DeliveryIntent::new_local_pair(&self.workref_ledger, from.clone(), to)
            else {
                continue;
            };
            let title = crate::text::truncate_display(
                &crate::text::sanitize_inline(thread.display_title()),
                48,
            );
            rows.push(Row {
                intent,
                kind: Choice::Local,
                title: Some(title),
            });
            if rows.len() > MAX_ROWS {
                break;
            }
        }
    }

    pub(in crate::app::handoff) fn local_pair_source_ready(&self, intent: &DeliveryIntent) -> bool {
        intent.from.role != LOCAL_ROLE
            || self.handoff_session_cwd(&intent.from).as_deref()
                == Some(intent.from.repository.as_str())
    }

    pub(super) fn validate_local_picker_intent(
        &self,
        origin: &ThreadId,
        intent: DeliveryIntent,
    ) -> anyhow::Result<DeliveryIntent> {
        anyhow::ensure!(
            intent.local_pair
                && intent.from.thread_id == origin.0
                && self.local_pair_source_ready(&intent)
                && self.handoff_recipient_cwd(&intent.to).as_deref()
                    == Some(intent.expected_cwd.as_str()),
            "local collaboration recipient or source changed; reopen the editor"
        );
        intent.validate(&self.workref_ledger)?;
        anyhow::ensure!(
            !self
                .workref_ledger
                .items
                .get(&intent.key)
                .is_some_and(|item| {
                    item.handoffs
                        .iter()
                        .any(|handoff| intent.matches(handoff) && handoff.status != "prepared")
                }),
            "this handoff already has a receipt or uncertain outcome"
        );
        Ok(intent)
    }
}
