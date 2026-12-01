//! All authoritative native history pages can carry terminal handoff evidence.
use codex_tui::{app_server::ConversationEvent, conversation::ConversationPage};

pub(crate) fn conversation_event_page(event: &ConversationEvent) -> Option<&ConversationPage> {
    match event {
        ConversationEvent::Loaded(page)
        | ConversationEvent::OlderLoaded { page, .. }
        | ConversationEvent::TranscriptSearchJumpLoaded { page, .. } => Some(page),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use codex_tui::{
        conversation::ConversationTurn, domain::ThreadId, workref::delivery::native_terminal_state,
    };

    #[test]
    fn all_native_page_routes_expose_exact_terminal_turn_evidence() {
        let page = ConversationPage {
            thread_id: ThreadId::new("recipient"),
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
        };
        for event in [
            ConversationEvent::Loaded(page.clone()),
            ConversationEvent::OlderLoaded {
                page: page.clone(),
                turn_cursor: Some("cursor".into()),
                item_cursor: None,
            },
            ConversationEvent::TranscriptSearchJumpLoaded {
                page: page.clone(),
                item_id: "item".into(),
            },
        ] {
            let observed = conversation_event_page(&event).expect("native page");
            assert_eq!(observed.thread_id, page.thread_id);
            assert_eq!(native_terminal_state(observed, "turn-a"), Some("completed"));
            assert_eq!(native_terminal_state(observed, "other-turn"), None);
        }
        assert!(
            conversation_event_page(&ConversationEvent::PromptSubmitted {
                thread_id: page.thread_id,
                request_id: 1,
                turn_id: "turn-a".into(),
            })
            .is_none()
        );
    }
}
