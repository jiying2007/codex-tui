//! Existing watch and interactive request ownership helpers.
use super::*;

pub(in crate::app_server) fn desired(
    history: &WatchSet,
    pending: &BTreeMap<RpcRequestId, PendingServerRequest>,
) -> BTreeSet<String> {
    let mut ids = history.snapshot();
    ids.extend(pending.values().filter_map(|request| {
        request
            .params
            .get("threadId")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }));
    ids
}

pub(in crate::app_server) async fn refresh_owned(
    rpc: &mut RpcSession,
    id: ThreadId,
    history: &WatchSet,
    tx: &mpsc::Sender<ConversationEvent>,
) {
    if history.contains(&id.0) {
        emit_conversation_load(rpc, id, tx).await;
    }
}

pub(in crate::app_server) async fn retire_removed_owners(
    method: &str,
    params: &Value,
    pending: &mut BTreeMap<RpcRequestId, PendingServerRequest>,
    history: &WatchSet,
    tx: &mpsc::Sender<ConversationEvent>,
) {
    let mut retired = Vec::new();
    if matches!(method, "thread/archived" | "thread/deleted")
        && let Some(id) = params.get("threadId").and_then(Value::as_str)
    {
        // Authoritative removal invalidates the outstanding requests as well
        // as view watches. Otherwise a stale approval could resume the removed
        // thread before a later serverRequest/resolved reaches the actor.
        pending.retain(|request_id, request| {
            let keep = request.params.get("threadId").and_then(Value::as_str) != Some(id);
            if !keep {
                retired.push(request_id.clone());
            }
            keep
        });
    }
    watch_lifecycle::retire_removed_watches(method, params, history, tx).await;
    for request_id in retired {
        send_conversation_event(tx, ConversationEvent::InteractiveResolved { request_id }).await;
    }
}
