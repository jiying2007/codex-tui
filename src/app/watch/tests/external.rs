use super::*;

#[test]
fn external_in_progress_snapshot_is_not_background_write_ownership() {
    let mut state = idle_app();
    let id = state.current_thread_id().unwrap().clone();
    let mut rows = state.threads.clone();
    rows.iter_mut().find(|row| row.id == id).unwrap().runtime = RuntimeStatus::ExternalWriter;
    reduce(&mut state, Action::ReplaceThreads(rows));
    let mut page = empty_page(id.clone());
    page.turns.push(crate::conversation::ConversationTurn {
        id: "other-writer-turn".into(),
        status: "inProgress".into(),
        started_at: None,
        completed_at: None,
        error: None,
    });
    reduce(&mut state, Action::ConversationLoaded(page));
    assert!(state.watched_conversations.contains(&id.0));
    let effects = reduce(&mut state, Action::Back);
    assert!(effects.contains(&Effect::StopWatchingConversation(id.clone())));
    assert!(!state.watched_conversations.contains(&id.0));
    assert!(!state.active_history_watches.contains(&id.0));
}
