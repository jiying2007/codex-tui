use super::*;

#[test]
fn native_reply_reservation_preserves_original_turn_and_parent() {
    let (mut ledger, mut intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    intent
        .record_turn(&mut ledger, index, "original-turn")
        .unwrap();
    assert!(
        ledger
            .prepare_reply("TASK", index, "result".into())
            .is_err()
    );
    ledger.item_mut("TASK").unwrap().handoffs[index].status = "completed".into();
    std::mem::swap(&mut intent.from_alias, &mut intent.to_alias);
    std::mem::swap(&mut intent.from, &mut intent.to);
    intent.expected_cwd = "/repo/a".into();
    intent.summary = "result".into();
    intent.reply_to = Some(index);
    let reply = ledger
        .prepare_reply("TASK", index, "result".into())
        .unwrap();
    assert_eq!(intent.reserve(&mut ledger).unwrap(), reply);
    assert!(intent.message().contains(" / reply to #0]"));
    intent
        .record_turn(&mut ledger, reply, "reply-turn")
        .unwrap();
    assert_eq!(ledger.items["TASK"].handoffs[reply].reply_to, Some(index));
    assert_eq!(
        ledger.items["TASK"].handoffs[index].receipt.as_deref(),
        Some("native-turn:original-turn")
    );
    assert!(intent.reserve(&mut ledger).is_err());
    ledger.validate().unwrap();
}
