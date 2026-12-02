use super::*;
use crate::conversation::{ConversationPage, ConversationTurn};
use crate::domain::ThreadId;
use crate::workref::WorkItem;

fn fixture() -> (WorkRefLedger, DeliveryIntent) {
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
    let from = SessionRef {
        target_identity: "target-a".into(),
        codex_home: "/home/a".into(),
        thread_id: "thread-a".into(),
        repository: "/repo/a".into(),
        role: "source".into(),
    };
    let to = SessionRef {
        target_identity: "target-b".into(),
        codex_home: "/home/b".into(),
        thread_id: "thread-b".into(),
        repository: "/repo/b".into(),
        role: "recipient".into(),
    };
    ledger
        .add_session("TASK", "a".into(), from.clone())
        .unwrap();
    ledger.add_session("TASK", "b".into(), to.clone()).unwrap();
    let intent = DeliveryIntent {
        key: "TASK".into(),
        from_alias: "a".into(),
        to_alias: "b".into(),
        from,
        to,
        summary: "inspect protocol revision".into(),
        reply_to: None,
        expected_cwd: "/repo/b".into(),
    };
    (ledger, intent)
}

#[test]
fn hidden_control_characters_cannot_authorize_delivery() {
    let (mut ledger, mut intent) = fixture();
    intent.summary = "visible\u{202e}hidden".into();
    assert!(intent.reserve(&mut ledger).is_err());
    assert!(ledger.items["TASK"].handoffs.is_empty());
}

#[test]
fn unknown_is_durable_and_cannot_be_reserved_again() {
    let (mut ledger, intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    assert_eq!(ledger.items["TASK"].handoffs[index].status, "unknown");
    let mut reopened: WorkRefLedger =
        serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
    reopened.validate().unwrap();
    assert!(intent.reserve(&mut reopened).is_err());
    assert_eq!(reopened, ledger);
    let mut wrong = intent.clone();
    wrong.to.codex_home = "/other".into();
    assert!(wrong.record_turn(&mut reopened, index, "turn-a").is_err());
    intent.record_turn(&mut reopened, index, "turn-a").unwrap();
    reopened.validate().unwrap();
    assert!(intent.record_turn(&mut reopened, index, "other").is_err());
    assert_eq!(reopened.items["TASK"].handoffs[index].status, "submitted");
}

#[test]
fn only_exact_target_home_thread_and_turn_can_observe_terminal_state() {
    let (mut ledger, intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    intent.record_turn(&mut ledger, index, "turn-a").unwrap();
    let mut page = ConversationPage {
        thread_id: ThreadId::new("thread-b"),
        title: None,
        turns: vec![ConversationTurn {
            id: "different".into(),
            status: "completed".into(),
            started_at: None,
            completed_at: None,
            error: None,
        }],
        items: vec![],
        next_turn_cursor: None,
        next_item_cursor: None,
    };
    assert!(!observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    page.turns[0].id = "turn-a".into();
    assert!(!observe_native_turns(
        &mut ledger,
        "target-a",
        "/home/b",
        &page
    ));
    assert!(!observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/a",
        &page
    ));
    assert!(observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    assert_eq!(ledger.items["TASK"].handoffs[index].status, "completed");
    assert_eq!(
        ledger.items["TASK"].handoffs[index].receipt.as_deref(),
        Some("native-turn:turn-a")
    );
}

#[test]
fn native_reply_reservation_preserves_original_turn_and_parent() {
    let (mut ledger, mut intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    intent
        .record_turn(&mut ledger, index, "original-turn")
        .unwrap();
    assert!(ledger.prepare_reply("TASK", index, "result".into()).is_err());
    ledger.item_mut("TASK").unwrap().handoffs[index].status = "completed".into();
    std::mem::swap(&mut intent.from_alias, &mut intent.to_alias);
    std::mem::swap(&mut intent.from, &mut intent.to);
    intent.expected_cwd = "/repo/a".into();
    intent.summary = "result".into();
    intent.reply_to = Some(index);
    let reply = ledger.prepare_reply("TASK", index, "result".into()).unwrap();
    assert_eq!(intent.reserve(&mut ledger).unwrap(), reply);
    assert!(intent.message().contains(" / reply to #0]"));
    intent.record_turn(&mut ledger, reply, "reply-turn").unwrap();
    assert_eq!(ledger.items["TASK"].handoffs[reply].reply_to, Some(index));
    assert_eq!(
        ledger.items["TASK"].handoffs[index].receipt.as_deref(),
        Some("native-turn:original-turn")
    );
    assert!(intent.reserve(&mut ledger).is_err());
    ledger.validate().unwrap();
}
