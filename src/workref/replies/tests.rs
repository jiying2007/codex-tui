use super::*;

fn ledger() -> WorkRefLedger {
    let mut ledger = WorkRefLedger::default();
    ledger
        .add_item(
            "TASK".into(),
            WorkItem::new(
                "local-draft".into(),
                "robot".into(),
                "technical".into(),
                "TASK".into(),
                None,
            )
            .unwrap(),
        )
        .unwrap();
    for alias in ["a", "b", "c"] {
        ledger
            .add_session(
                "TASK",
                alias.into(),
                SessionRef {
                    target_identity: format!("target-{alias}"),
                    codex_home: "/home/test/.codex".into(),
                    thread_id: "same-thread".into(),
                    repository: format!("/repo/{alias}"),
                    role: "development".into(),
                },
            )
            .unwrap();
    }
    ledger
        .prepare_handoff("TASK", "a".into(), "b".into(), "request".into())
        .unwrap();
    ledger
}

#[test]
fn reply_is_correlated_idempotent_and_round_trips_without_rewriting_parent() {
    let mut ledger = ledger();
    assert!(ledger.prepare_reply("TASK", 0, "result".into()).is_err());
    ledger
        .acknowledge_handoff("TASK", 0, "explicit-ack".into())
        .unwrap();
    let parent = ledger.items["TASK"].handoffs[0].clone();
    let index = ledger.prepare_reply("TASK", 0, "result".into()).unwrap();
    assert_eq!(index, 1);
    assert_eq!(ledger.prepare_reply("TASK", 0, "result".into()).unwrap(), 1);
    let reply = &ledger.items["TASK"].handoffs[index];
    assert_eq!((&*reply.from_alias, &*reply.to_alias), ("b", "a"));
    assert_eq!(reply.reply_to, Some(0));
    assert_eq!(reply.status, "prepared");
    assert_eq!(ledger.items["TASK"].handoffs[0], parent);
    let json = serde_json::to_string(&ledger).unwrap();
    let reopened: WorkRefLedger = serde_json::from_str(&json).unwrap();
    reopened.validate().unwrap();
    assert_eq!(reopened, ledger);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert!(
        value["items"]["TASK"]["handoffs"][0]
            .get("replyTo")
            .is_none()
    );
}

#[test]
fn invalid_parent_direction_and_cycles_fail_closed() {
    let mut ledger = ledger();
    ledger
        .acknowledge_handoff("TASK", 0, "explicit-ack".into())
        .unwrap();
    assert!(
        ledger
            .prepare_correlated_handoff(
                "TASK",
                "c".into(),
                "a".into(),
                "spoof".into(),
                Some(0),
            )
            .is_err()
    );
    let index = ledger.prepare_reply("TASK", 0, "result".into()).unwrap();
    ledger.item_mut("TASK").unwrap().handoffs[index].reply_to = Some(index);
    assert!(ledger.validate().is_err());
}
