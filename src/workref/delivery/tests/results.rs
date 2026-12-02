use super::*;
use crate::conversation::{ConversationItem, ConversationItemKind};

fn page() -> ConversationPage {
    ConversationPage {
        thread_id: ThreadId::new("thread-b"),
        title: None,
        turns: vec![ConversationTurn {
            id: "turn-a".into(),
            status: "completed".into(),
            started_at: None,
            completed_at: None,
            error: None,
        }],
        items: vec![],
        next_turn_cursor: None,
        next_item_cursor: None,
    }
}

fn item(turn: &str, id: &str, kind: ConversationItemKind) -> ConversationItem {
    ConversationItem {
        turn_id: turn.into(),
        item_id: id.into(),
        kind,
        text: "private assistant body, never persisted".into(),
        status: None,
    }
}

#[test]
fn exact_result_references_are_private_bounded_and_idempotent() {
    let (mut ledger, intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    intent.record_turn(&mut ledger, index, "turn-a").unwrap();
    let mut page = page();
    page.items = vec![
        item("turn-a", "msg-1", ConversationItemKind::Assistant),
        item("turn-a", "msg-1", ConversationItemKind::Assistant),
        item("other", "wrong-turn", ConversationItemKind::Assistant),
        item("turn-a", "user", ConversationItemKind::User),
        item("turn-a", "bad id", ConversationItemKind::Assistant),
    ];
    assert!(!has_terminal_observation(
        &ledger,
        "target-a",
        "/home/b",
        &page
    ));
    assert!(has_terminal_observation(
        &ledger,
        "target-b",
        "/home/b",
        &page
    ));
    assert!(observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    assert_eq!(
        ledger.items["TASK"].handoffs[index].observed_assistant_items,
        ["msg-1"]
    );
    assert!(!has_terminal_observation(
        &ledger,
        "target-b",
        "/home/b",
        &page
    ));
    page.turns.clear();
    page.items = (2..=20)
        .map(|n| {
            item(
                "turn-a",
                &format!("msg-{n}"),
                ConversationItemKind::Assistant,
            )
        })
        .collect();
    assert!(observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    assert_eq!(
        ledger.items["TASK"].handoffs[index]
            .observed_assistant_items
            .len(),
        8
    );
    assert!(!observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    ledger.validate().unwrap();
    let json = serde_json::to_string(&ledger).unwrap();
    assert!(!json.contains("private assistant body"));
    let reopened: WorkRefLedger = serde_json::from_str(&json).unwrap();
    assert_eq!(reopened, ledger);
    let report = crate::workref::report::collaboration_report(&ledger, "TASK").unwrap();
    assert_eq!(
        report["handoffs"][index]["observedAssistantItemIds"][0],
        "msg-1"
    );
    assert_eq!(report["businessAcceptance"], "not-established");
    assert!(!report.to_string().contains("private assistant body"));
}

#[test]
fn failed_turn_or_wrong_thread_cannot_create_result_references() {
    let (mut ledger, intent) = fixture();
    let index = intent.reserve(&mut ledger).unwrap();
    intent.record_turn(&mut ledger, index, "turn-a").unwrap();
    let mut page = page();
    page.items = vec![item("turn-a", "msg-1", ConversationItemKind::Assistant)];
    page.thread_id = ThreadId::new("wrong-thread");
    assert!(!observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    page.thread_id = ThreadId::new("thread-b");
    page.turns[0].status = "failed".into();
    assert!(observe_native_turns(
        &mut ledger,
        "target-b",
        "/home/b",
        &page
    ));
    let handoff = &mut ledger.item_mut("TASK").unwrap().handoffs[index];
    assert_eq!(handoff.status, "failed");
    assert!(handoff.observed_assistant_items.is_empty());
    handoff.observed_assistant_items.push("msg-1".into());
    assert!(ledger.validate().is_err());
}
