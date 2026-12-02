//! Observe existing Linux writer locks without opening, acquiring or deleting them.
//! Native App Server metadata remains authoritative; ownership is not inference activity.
use super::*;
use crate::app_server_target::ResolvedAppServerEndpoint;
use crate::codex_protocol::ThreadWire;
use crate::domain::RuntimeStatus;
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;

pub(super) fn local_home(
    target: &ResolvedAppServerTarget,
    status: &BackendStatus,
) -> Option<PathBuf> {
    if !cfg!(target_os = "linux")
        || !matches!(&target.endpoint, ResolvedAppServerEndpoint::Stdio { .. })
    {
        return None;
    }
    let home = PathBuf::from(status.codex_home.as_deref()?);
    home.is_absolute().then_some(home)
}

pub(super) fn scan(home: &Path) -> Result<BTreeSet<String>> {
    #[cfg(target_os = "linux")]
    {
        linux::scan(home)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = home;
        Ok(BTreeSet::new())
    }
}

pub(super) fn is_writer_conflict(error: &anyhow::Error, id: &str) -> bool {
    error.downcast_ref::<RpcResponseError>().is_some_and(|error| {
        error.method == "thread/resume"
            && error.code == Some(-32600)
            && error.message.contains(&format!("thread {id} already has an active writer"))
    })
}

pub(super) fn snapshot(
    generation: u64,
    threads: &BTreeMap<String, ThreadSummary>,
    status: &BackendStatus,
    subscriptions: &subscriptions::Subscriptions,
) -> BackendSnapshot {
    let mut projection = super::snapshot(generation, threads, status);
    for thread in &mut projection.threads {
        if subscriptions.external_writer(&thread.id.0) {
            thread.runtime = RuntimeStatus::ExternalWriter;
        }
    }
    projection
}

pub(super) async fn read_missing_thread(
    rpc: &mut RpcSession,
    id: &str,
) -> Result<ThreadSummary> {
    let metadata = rpc
        .request("thread/read", json!({"threadId": id, "includeTurns": false}))
        .await?;
    let wire: ThreadWire = serde_json::from_value(
        metadata.get("thread").cloned().context("missing native thread")?,
    )?;
    anyhow::ensure!(wire.id == id, "local writer identity was not confirmed");
    Ok(normalize_thread(wire, None))
}

pub(super) fn verify_read_identity(
    rpc: &RpcSession,
    id: &ThreadId,
    metadata: &Value,
) -> Result<()> {
    if rpc.subscriptions.external_writer(&id.0) {
        anyhow::ensure!(
            metadata.pointer("/thread/id").and_then(Value::as_str) == Some(id.0.as_str()),
            "read-only snapshot returned another thread"
        );
    }
    Ok(())
}

pub(super) fn read_title(
    rpc: &RpcSession,
    id: &ThreadId,
    metadata: &Value,
) -> Result<Option<String>> {
    verify_read_identity(rpc, id, metadata)?;
    Ok(parse_thread_title(metadata))
}

/// One already-viewed snapshot per tick, never a global transcript polling loop.
pub(super) async fn refresh_one(
    rpc: &mut RpcSession,
    watches: &WatchSet,
    tx: &mpsc::Sender<ConversationEvent>,
    cursor: &mut Option<String>,
) {
    let ids = watches.snapshot();
    let candidates = ids.iter().filter(|id| rpc.subscriptions.external_writer(id));
    let next = candidates
        .clone()
        .find(|id| cursor.as_ref().is_none_or(|last| *id > last))
        .or_else(|| candidates.into_iter().next())
        .cloned();
    if let Some(id) = next {
        *cursor = Some(id.clone());
        if watches.contains(&id) {
            emit_conversation_load(rpc, ThreadId::new(id), tx).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_resume_writer_conflicts_are_read_only_witnesses() {
        for (method, code, text, expected) in [
            ("thread/resume", -32600, "thread a already has an active writer", true),
            ("thread/resume", -32600, "thread b already has an active writer", false),
            ("thread/read", -32600, "thread a already has an active writer", false),
            ("thread/resume", -32602, "thread a already has an active writer", false),
            ("thread/resume", -32600, "thread a not found", false),
        ] {
            let error = anyhow::Error::new(RpcResponseError {
                method: method.into(),
                code: Some(code),
                message: text.into(),
            });
            assert_eq!(is_writer_conflict(&error, "a"), expected);
        }
    }

    #[test]
    fn only_local_stdio_with_absolute_observed_home_can_scan_kernel_locks() {
        let mut status = BackendStatus::fake();
        status.codex_home = Some("/home/user/.codex".into());
        let target = ResolvedAppServerTarget::implicit_local(None);
        assert_eq!(local_home(&target, &status).is_some(), cfg!(target_os = "linux"));
        let remote = ResolvedAppServerTarget {
            name: "remote".into(),
            endpoint: ResolvedAppServerEndpoint::WebSocket {
                url: "ws://example.invalid".into(),
                auth_token: None,
            },
        };
        assert!(local_home(&remote, &status).is_none());
        status.codex_home = Some("relative".into());
        assert!(local_home(&target, &status).is_none());
    }
}
