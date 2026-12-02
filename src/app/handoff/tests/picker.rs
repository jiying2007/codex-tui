use super::*;

#[test]
fn picker_shows_prepared_index_without_copying_summary_into_list() {
    let mut app = configured();
    let mut ledger = app.workref_ledger.as_ref().clone();
    ledger
        .prepare_handoff("BUG17", "soc".into(), "mcu".into(), "inspect r3".into())
        .unwrap();
    app.install_workrefs(Some(ledger));
    reduce(&mut app, Action::BeginHandoffDelivery);
    app.toggle_handoff_advanced();
    let lines = app.handoff_preview_lines().join("\n");
    assert!(lines.contains("BUG17 #0: soc -> mcu [prepared]"));
    assert!(!lines.contains("inspect r3"));
}

#[test]
fn normal_picker_needs_no_key_alias_or_send_keyword() {
    let mut app = configured();
    reduce(&mut app, Action::BeginHandoffDelivery);
    assert!(app.handoff_preview_lines().join("\n").contains("mcu"));
    reduce(&mut app, Action::InputText("检查协议 r3".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    let preview = app.handoff_preview_lines().join("\n");
    assert!(preview.contains("检查协议 r3"));
    assert!(preview.contains("/repo/mcu"));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    app.set_handoff_preview_visible(true);
    let effects = reduce(&mut app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected one durable reservation");
    };
    assert_eq!(intent.key, "BUG17");
    assert_eq!(intent.to_alias, "mcu");
    assert_eq!(intent.summary, "检查协议 r3");
}

#[test]
fn prepared_and_reply_rows_are_selectable_without_command_syntax() {
    let mut app = configured();
    let mut ledger = app.workref_ledger.as_ref().clone();
    ledger
        .prepare_handoff("BUG17", "soc".into(), "mcu".into(), "inspect r3".into())
        .unwrap();
    app.install_workrefs(Some(ledger));
    reduce(&mut app, Action::BeginHandoffDelivery);
    app.move_handoff_picker(1);
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(
        app.handoff_preview_lines()
            .join("\n")
            .contains("inspect r3")
    );
    reduce(&mut app, Action::CancelInput);

    let mut ledger = app.workref_ledger.as_ref().clone();
    ledger
        .acknowledge_handoff("BUG17", 0, "explicit-ack".into())
        .unwrap();
    app.install_workrefs(Some(ledger));
    app.view = View::Thread(app.threads[1].id.clone());
    reduce(&mut app, Action::BeginHandoffDelivery);
    app.move_handoff_picker(1);
    reduce(&mut app, Action::InputText("checked".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(
        app.handoff_preview_lines()
            .join("\n")
            .contains("reply to #0")
    );
    app.set_handoff_preview_visible(true);
    let effects = reduce(&mut app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected reply reservation");
    };
    assert_eq!(intent.reply_to, Some(0));
    assert_eq!(intent.to_alias, "soc");
}

#[test]
fn stale_picker_and_resize_cannot_send_to_changed_recipient() {
    let mut app = configured();
    reduce(&mut app, Action::BeginHandoffDelivery);
    reduce(&mut app, Action::InputText("check".into()));
    app.threads[1].metadata.cwd = "/different".into();
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(matches!(app.handoff_state, HandoffState::Select { .. }));

    let mut app = configured();
    reduce(&mut app, Action::BeginHandoffDelivery);
    reduce(&mut app, Action::InputText("check".into()));
    reduce(&mut app, Action::CommitInput);
    app.set_handoff_preview_visible(true);
    app.invalidate_handoff_preview();
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(app.workref_ledger.items["BUG17"].handoffs.is_empty());
}

mod local;
