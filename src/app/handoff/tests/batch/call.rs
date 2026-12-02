use super::*;
use crate::conversation::{
    ConversationItem, ConversationItemKind, ConversationPage, ConversationTurn,
};

fn source_page(
    app: &AppState,
    status: &str,
    kind: ConversationItemKind,
    text: &str,
) -> ConversationPage {
    ConversationPage {
        thread_id: app.threads[0].id.clone(),
        title: None,
        turns: vec![ConversationTurn {
            id: "source-turn".into(),
            status: status.into(),
            started_at: None,
            completed_at: None,
            error: None,
        }],
        items: vec![ConversationItem {
            turn_id: "source-turn".into(),
            item_id: "source-item".into(),
            kind,
            text: text.into(),
            status: None,
        }],
        next_turn_cursor: None,
        next_item_cursor: None,
    }
}

fn armed() -> AppState {
    let mut app = batch_app();
    app.threads[0].runtime = RuntimeStatus::Working;
    let page = source_page(&app, "inProgress", ConversationItemKind::Assistant, "");
    reduce(&mut app, Action::ConversationLoaded(page));
    reduce(&mut app, Action::BeginHandoffDelivery);
    app.toggle_handoff_advanced();
    reduce(&mut app, Action::InputText("BUG17 !#0".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    let preview = app.handoff_preview_lines().join("\n");
    assert!(preview.contains("source-turn"));
    assert!(preview.contains("CODEX_TUI_CALL BUG17 #0"));
    assert!(preview.contains("ARM 2"));
    app.set_handoff_preview_visible(true);
    reduce(&mut app, Action::InputText("ARM 2".into()));
    let effects = reduce(&mut app, Action::CommitInput);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
    );
    assert!(app.advance_handoff_batch(Instant::now()).is_none());
    app
}

fn complete_source(app: &mut AppState, kind: ConversationItemKind, text: &str) {
    let page = source_page(app, "completed", kind, text);
    app.observe_handoff_call(&page);
    reduce(app, Action::ConversationLoaded(page));
    app.threads[0].runtime = RuntimeStatus::Ready;
}

fn reservation(effects: Vec<Effect>) -> Box<DeliveryIntent> {
    effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::ReserveHandoff(intent) => Some(intent),
            _ => None,
        })
        .expect("one reservation")
}

#[test]
fn call_uses_exact_source_evidence_and_returns_one_fixed_receipt() {
    let mut app = armed();
    complete_source(
        &mut app,
        ConversationItemKind::Assistant,
        "CODEX_TUI_CALL BUG17 #0",
    );
    let intent = reservation(app.advance_handoff_batch(Instant::now()).unwrap());
    assert_eq!(intent.to_alias, "mcu");
    let proof = intent.source_call.clone().unwrap();
    assert_eq!(proof.turn_id, "source-turn");
    assert_eq!(proof.item_id, "source-item");
    let mut ledger = settle_first(&mut app, intent);
    assert_eq!(ledger.items["BUG17"].handoffs[0].source_call, Some(proof));
    assert!(app.advance_handoff_batch(Instant::now()).is_none());
    ledger.item_mut("BUG17").unwrap().handoffs[0].status = "completed".into();
    app.finish_handoff_observation(Ok(ledger));
    let reply = reservation(app.advance_handoff_batch(Instant::now()).unwrap());
    assert_eq!(reply.to_alias, "soc");
    assert_eq!(reply.reply_to, Some(0));
    assert!(reply.summary.contains("turn=turn-0"));
    assert!(reply.source_call.is_none());
    let mut ledger = app.workref_ledger.as_ref().clone();
    let index = reply.reserve(&mut ledger).unwrap();
    let effects = app.finish_handoff_reservation(reply.clone(), Ok((ledger.clone(), index)));
    let ticket = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::SubmitHandoff { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("one return turn");
    let recipient = ThreadId::new(reply.to.thread_id.clone());
    assert!(
        app.handoff_native_receipt(&recipient, ticket, "return-turn".into())
            .is_some()
    );
    reply
        .record_turn(&mut ledger, index, "return-turn")
        .unwrap();
    app.finish_handoff_record(Ok(ledger.clone()));
    ledger.item_mut("BUG17").unwrap().handoffs[index].status = "completed".into();
    app.finish_handoff_observation(Ok(ledger));
    let effects = app.advance_handoff_batch(Instant::now()).unwrap();
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
    );
    assert!(app.handoff_batch.is_none());
}

#[test]
fn arbitrary_text_user_items_and_wrong_index_cannot_trigger_call() {
    for (kind, text) in [
        (ConversationItemKind::User, "CODEX_TUI_CALL BUG17 #0"),
        (ConversationItemKind::Assistant, "CODEX_TUI_CALL BUG17 #1"),
        (
            ConversationItemKind::Assistant,
            "prefix CODEX_TUI_CALL BUG17 #0",
        ),
    ] {
        let mut app = armed();
        complete_source(&mut app, kind, text);
        let effects = app.advance_handoff_batch(Instant::now()).unwrap();
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, Effect::ReserveHandoff(_)))
        );
        assert!(app.handoff_batch.is_none());
    }
}
