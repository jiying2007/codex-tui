use super::*;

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
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
    );
    assert!(app.handoff_batch.is_none());

    let mut app = batch_app();
    let intent = confirm(&mut app);
    let _ = settle_first(&mut app, intent);
    let effects = app
        .advance_handoff_batch(Instant::now() + std::time::Duration::from_secs(901))
        .unwrap();
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
    );
    assert!(app.handoff_batch.is_none());
}

#[test]
fn missing_source_or_recipient_stops_remaining_delegation() {
    for missing in [0, 1] {
        let mut app = batch_app();
        let intent = confirm(&mut app);
        let mut ledger = settle_first(&mut app, intent);
        ledger.item_mut("BUG17").unwrap().handoffs[0].status = "completed".into();
        app.finish_handoff_observation(Ok(ledger));
        let mut remaining = app.threads.clone();
        remaining.remove(missing);
        reduce(&mut app, Action::ReplaceThreads(remaining));
        let effects = app.advance_handoff_batch(Instant::now()).unwrap();
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
        );
        assert!(app.handoff_batch.is_none());
    }
}
