//! Bind local editor receipts to ordered storage work, including failed admission.
use crate::{
    apply_planning_store_result,
    runtime_store::RuntimeStore,
    runtime_store_worker::{StoreEvent, StoreWorker},
};
use codex_tui::{
    app::{Action, AppState, reduce},
    planning::PlanningSnapshot,
};

pub(crate) fn submit<F>(app: &mut AppState, worker: &mut StoreWorker, ticket: Option<u64>, job: F)
where
    F: FnOnce(&mut RuntimeStore) -> Result<PlanningSnapshot, String> + Send + 'static,
{
    if let Err(error) = worker.planning_with_ticket(job, None, ticket) {
        if let Some(ticket) = ticket {
            app.finish_local_edit_write(
                ticket,
                Err(format!("operation was not accepted: {error}")),
            );
        } else {
            reduce(app, Action::MutationNotice(error));
        }
    }
}

pub(crate) fn apply_event(app: &mut AppState, event: StoreEvent) -> bool {
    match event {
        StoreEvent::Operator(error) => {
            if let Some(error) = error {
                reduce(app, Action::PlanningStoreDegraded(Some(error)));
            }
        }
        StoreEvent::Planning(result, notice, ticket) => {
            let succeeded = result.is_ok();
            if let Some(ticket) = ticket {
                app.finish_local_edit_write(
                    ticket,
                    result.as_ref().map(|_| ()).map_err(Clone::clone),
                );
            }
            apply_planning_store_result(app, result);
            if succeeded && let Some(notice) = notice {
                reduce(app, Action::MutationNotice(notice));
            }
            return succeeded;
        }
        StoreEvent::Stopped => {
            let error = "local state worker stopped; write outcome is unconfirmed".to_string();
            if app.workref_link_pending {
                app.workref_link_outcome_unknown(error.clone());
            }
            app.handoff_worker_stopped(&error);
            if let Some(ticket) = app.pending_local_edit_ticket() {
                app.finish_local_edit_write(ticket, Err(error.clone()));
            }
            reduce(app, Action::PlanningStoreDegraded(Some(error)));
        }
        StoreEvent::Search { scope, result } => {
            if app.transcript_scope() == Some(scope.as_str()) {
                match result {
                    Ok(results) => {
                        reduce(app, Action::TranscriptSearchLoaded(results));
                    }
                    Err(error) => {
                        reduce(app, Action::MutationNotice(error));
                    }
                }
            }
        }
        StoreEvent::WorkrefLinked { key, result } => match result {
            Ok((ledger, alias)) => {
                app.finish_workref_link_success(key, ledger, alias);
            }
            Err(error) => {
                let storage_failure = error.starts_with("SQLite workref read failed:")
                    || error.starts_with("SQLite workref write failed:");
                app.finish_workref_link_failure(error.clone());
                if storage_failure {
                    reduce(app, Action::PlanningStoreDegraded(Some(error)));
                }
            }
        },
        StoreEvent::HandoffReserved { .. } => {
            // Reservation is handled by the main loop, which owns the native actor.
            app.handoff_storage_uncertain("handoff reservation was not routed");
        }
        StoreEvent::HandoffRecorded(result) => app.finish_handoff_record(result),
        StoreEvent::HandoffObserved(result) => app.finish_handoff_observation(result),
        StoreEvent::Notice(Some(error)) => {
            reduce(app, Action::MutationNotice(error));
        }
        StoreEvent::Notice(None) => {}
    }
    false
}

#[cfg(test)]
#[path = "runtime_local_edit/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "runtime_local_edit/route_tests.rs"]
mod route_tests;

#[cfg(test)]
#[path = "runtime_local_edit/workref_tests.rs"]
mod workref_tests;
