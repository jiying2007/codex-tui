use super::*;

#[test]
fn reply_editor_requires_original_recipient_and_previews_correlated_message() {
    let mut app = configured();
    let mut ledger = app.workref_ledger.as_ref().clone();
    ledger
        .prepare_handoff("BUG17", "soc".into(), "mcu".into(), "inspect r3".into())
        .unwrap();
    ledger
        .acknowledge_handoff("BUG17", 0, "explicit-ack".into())
        .unwrap();
    app.install_workrefs(Some(ledger));
    assert!(
        app.handoff_intent(&app.threads[0].id, "BUG17 @0 result")
            .is_err()
    );
    app.view = View::Thread(app.threads[1].id.clone());
    reduce(&mut app, Action::BeginHandoffDelivery);
    app.toggle_handoff_advanced();
    reduce(&mut app, Action::InputText("BUG17 @0 result".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    let lines = app.handoff_preview_lines().join("\n");
    assert!(lines.contains("[WorkRef BUG17 / mcu -> soc / reply to #0]"));
    app.set_handoff_preview_visible(true);
    reduce(&mut app, Action::InputText("SEND".into()));
    let effects = reduce(&mut app, Action::CommitInput);
    let [Effect::ReserveHandoff(intent)] = effects.as_slice() else {
        panic!("expected reservation, not a send");
    };
    assert_eq!(intent.reply_to, Some(0));
    assert_eq!(intent.expected_cwd, "/repo/soc");
}
