use super::*;

fn unlinked() -> AppState {
    let mut app = configured();
    let threads = app.threads[..2].to_vec();
    reduce(&mut app, Action::ReplaceThreads(threads));
    app.install_workrefs(Some(WorkRefLedger::default()));
    app
}

fn local_preview(app: &mut AppState) {
    assert!(app.handoff_delivery_available());
    reduce(app, Action::BeginHandoffDelivery);
    reduce(app, Action::InputText("review protocol".into()));
    assert!(reduce(app, Action::CommitInput).is_empty());
    assert!(
        app.handoff_preview_lines()
            .join("\n")
            .contains("Local collaboration only")
    );
    assert!(app.workref_ledger.items.is_empty());
}

#[test]
fn unlinked_send_creates_only_exact_local_pair_after_consent() {
    let mut app = unlinked();
    local_preview(&mut app);
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    app.set_handoff_preview_visible(true);
    let effects = reduce(&mut app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected reservation");
    };
    assert!(intent.local_pair);
    assert_eq!(intent.to.thread_id, app.threads[1].id.0);
    let mut ledger = app.workref_ledger.as_ref().clone();
    let index = intent.reserve(&mut ledger).unwrap();
    assert_eq!(ledger.items.len(), 1);
    let item = &ledger.items[&intent.key];
    assert_eq!(item.provider, "local-draft");
    assert!(item.url.is_none());
    assert_eq!(item.sessions.len(), 2);
    assert_eq!(item.handoffs[index].status, "unknown");
    assert!(intent.reserve(&mut ledger).is_err());
    let reverse = DeliveryIntent::new_local_pair(
        &ledger,
        intent.to.clone(),
        intent.from.clone(),
    )
    .unwrap();
    assert_eq!(reverse.key, intent.key);
    assert_eq!(reverse.to_alias, intent.from_alias);
    let effects = app.finish_handoff_reservation(intent.clone(), Ok((ledger, index)));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::SubmitHandoff { .. }
    )));
}

#[test]
fn cancel_or_source_drift_never_creates_local_pair() {
    let mut app = unlinked();
    local_preview(&mut app);
    reduce(&mut app, Action::CancelInput);
    assert!(app.workref_ledger.items.is_empty());

    let mut app = unlinked();
    local_preview(&mut app);
    app.set_handoff_preview_visible(true);
    app.threads[0].metadata.cwd = "/different-source".into();
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(app.workref_ledger.items.is_empty());
}

#[test]
fn allocated_slot_collision_preserves_external_authority() {
    let mut app = unlinked();
    local_preview(&mut app);
    app.set_handoff_preview_visible(true);
    let effects = reduce(&mut app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected reservation");
    };
    let mut ledger = WorkRefLedger::default();
    ledger
        .add_item(
            intent.key.clone(),
            WorkItem::new(
                "tapd".into(),
                "robot".into(),
                "bug".into(),
                "123".into(),
                Some("https://www.tapd.cn/".into()),
            )
            .unwrap(),
        )
        .unwrap();
    let before = ledger.clone();
    assert!(intent.reserve(&mut ledger).is_err());
    assert_eq!(ledger, before);
}
