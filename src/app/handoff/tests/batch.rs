use super::*;
use crate::workref::SessionRef;

fn batch_app() -> AppState {
    let mut app = configured();
    let mut ledger = app.workref_ledger.as_ref().clone();
    let (target_identity, codex_home) = app.workref_scope_identity().unwrap();
    let thread = &mut app.threads[2];
    thread.runtime = RuntimeStatus::Ready;
    thread.metadata.cwd = "/repo/test".into();
    ledger
        .add_session(
            "BUG17",
            "test".into(),
            SessionRef {
                target_identity,
                codex_home,
                thread_id: thread.id.0.clone(),
                repository: thread.metadata.cwd.clone(),
                role: "test".into(),
            },
        )
        .unwrap();
    for (to, text) in [("mcu", "inspect r3"), ("test", "run bench")] {
        ledger
            .prepare_handoff("BUG17", "soc".into(), to.into(), text.into())
            .unwrap();
    }
    app.install_workrefs(Some(ledger));
    app
}

fn confirm(app: &mut AppState) -> Box<DeliveryIntent> {
    reduce(app, Action::BeginHandoffDelivery);
    reduce(app, Action::InputText("BUG17 #0,#1".into()));
    assert!(reduce(app, Action::CommitInput).is_empty());
    let preview = app.handoff_preview_lines().join("\n");
    assert!(preview.contains("inspect r3"));
    assert!(preview.contains("run bench"));
    assert!(preview.contains("SEND 2"));
    reduce(app, Action::InputText("SEND 2".into()));
    assert!(reduce(app, Action::CommitInput).is_empty());
    app.set_handoff_preview_visible(true);
    let effects = reduce(app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected exactly one reservation");
    };
    intent.clone()
}

fn settle_first(app: &mut AppState, intent: Box<DeliveryIntent>) -> WorkRefLedger {
    let mut ledger = app.workref_ledger.as_ref().clone();
    let index = intent.reserve(&mut ledger).unwrap();
    assert_eq!(index, 0);
    let effects = app.finish_handoff_reservation(intent.clone(), Ok((ledger.clone(), index)));
    let request_id = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::SubmitHandoff { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("native send");
    let recipient = ThreadId::new(intent.to.thread_id.clone());
    assert!(
        app.handoff_native_receipt(&recipient, request_id, "turn-0".into())
            .is_some()
    );
    intent.record_turn(&mut ledger, index, "turn-0").unwrap();
    app.finish_handoff_record(Ok(ledger.clone()));
    ledger
}

#[test]
fn batch_waits_for_durable_completion_before_second_reservation() {
    let mut app = batch_app();
    let intent = confirm(&mut app);
    let mut ledger = settle_first(&mut app, intent);
    assert!(app.advance_handoff_batch(Instant::now()).is_none());
    assert_eq!(ledger.items["BUG17"].handoffs[1].status, "prepared");
    ledger.item_mut("BUG17").unwrap().handoffs[0].status = "completed".into();
    app.finish_handoff_observation(Ok(ledger));
    let effects = app.advance_handoff_batch(Instant::now()).unwrap();
    let next = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ReserveHandoff(intent) => Some(intent),
            _ => None,
        })
        .expect("second reservation");
    assert_eq!(next.to_alias, "test");
    assert!(app.advance_handoff_batch(Instant::now()).is_none());
}

#[test]
fn cancellation_during_reservation_never_dispatches_native_turn() {
    let mut app = batch_app();
    let intent = confirm(&mut app);
    app.stop_active_handoff_batch().unwrap();
    let mut ledger = app.workref_ledger.as_ref().clone();
    let index = intent.reserve(&mut ledger).unwrap();
    assert!(
        app.finish_handoff_reservation(intent, Ok((ledger, index)))
            .is_empty()
    );
    assert_eq!(app.workref_ledger.items["BUG17"].handoffs[0].status, "unknown");
    assert_eq!(app.workref_ledger.items["BUG17"].handoffs[1].status, "prepared");
    assert!(app.advance_handoff_batch(Instant::now()).is_none());
}

#[test]
fn failure_timeout_or_duplicate_recipient_cannot_expand_batch() {
    let mut app = batch_app();
    let origin = app.threads[0].id.clone();
    assert!(app.handoff_preview_plan(&origin, "BUG17 #0,#0").is_err());
    let intent = confirm(&mut app);
    let mut ledger = settle_first(&mut app, intent);
    ledger.item_mut("BUG17").unwrap().handoffs[0].status = "failed".into();
    app.finish_handoff_observation(Ok(ledger));
    let effects = app.advance_handoff_batch(Instant::now()).unwrap();
    assert!(!effects.iter().any(|effect| matches!(effect, Effect::ReserveHandoff(_))));
    assert!(app.handoff_batch.is_none());

    let mut app = batch_app();
    let intent = confirm(&mut app);
    let _ = settle_first(&mut app, intent);
    let effects = app
        .advance_handoff_batch(Instant::now() + std::time::Duration::from_secs(901))
        .unwrap();
    assert!(!effects.iter().any(|effect| matches!(effect, Effect::ReserveHandoff(_))));
    assert!(app.handoff_batch.is_none());
}
