//! Fair bounded retries when a held native thread has not persisted metadata yet.
use super::*;

const LOCK_CAP: &str = "local-writer-lock-observation";
const META_CAP: &str = "local-writer-metadata";

fn update_coverage(status: &mut BackendStatus, capability: &str, complete: bool) -> bool {
    let known = if complete {
        &status.capabilities
    } else {
        &status.optional_capabilities_missing
    };
    let changed = !known.iter().any(|value| value == capability);
    mark_optional_capability(status, capability, complete);
    changed
}

pub(in crate::app_server) fn scan_failed(status: &mut BackendStatus) -> bool {
    // A failed scan is not proof that the original writers have exited.
    update_coverage(status, LOCK_CAP, false)
}

fn next_missing(
    ids: &BTreeSet<String>,
    threads: &BTreeMap<String, ThreadSummary>,
    cursor: Option<&str>,
) -> Option<String> {
    let mut candidates = ids.iter().filter(|id| !threads.contains_key(*id));
    candidates
        .clone()
        .find(|id| cursor.is_none_or(|last| id.as_str() > last))
        .or_else(|| candidates.next())
        .cloned()
}

pub(in crate::app_server) async fn reconcile_scan(
    rpc: &mut RpcSession,
    threads: &mut BTreeMap<String, ThreadSummary>,
    status: &mut BackendStatus,
    mut ids: BTreeSet<String>,
    can_read: bool,
    cursor: &mut Option<String>,
) -> bool {
    ids.retain(|id| {
        !rpc.subscriptions.confirmed(id)
            && threads
                .get(id)
                .is_none_or(|thread| thread.metadata.loaded != Some(true))
    });
    let next = next_missing(&ids, threads, cursor.as_deref());
    let mut changed = rpc.subscriptions.set_writer_locks(ids.clone());
    changed |= update_coverage(status, LOCK_CAP, true);
    // One metadata RPC per successful scan, round-robin across missing rows.
    // A not-yet-persisted session can become readable without releasing its lock.
    if can_read && let Some(id) = next {
        *cursor = Some(id.clone());
        if let Ok(thread) = read_missing_thread(rpc, &id).await {
            threads.insert(id, thread);
            changed = true;
        }
    }
    changed | update_coverage(status, META_CAP, ids.iter().all(|id| threads.contains_key(id)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_metadata_retries_are_fair_and_ignore_disappeared_writers() {
        let mut ids = BTreeSet::from(["a".into(), "b".into(), "c".into()]);
        let threads = BTreeMap::new();
        let mut cursor = None;
        for expected in ["a", "b", "c", "a"] {
            cursor = next_missing(&ids, &threads, cursor.as_deref());
            assert_eq!(cursor.as_deref(), Some(expected));
        }
        ids.remove("b");
        assert_eq!(
            next_missing(&ids, &threads, cursor.as_deref()).as_deref(),
            Some("c")
        );
    }

    #[test]
    fn coverage_reports_transitions_without_republishing_every_scan() {
        let mut status = BackendStatus::fake();
        assert!(update_coverage(&mut status, META_CAP, false));
        assert!(!update_coverage(&mut status, META_CAP, false));
        assert!(update_coverage(&mut status, META_CAP, true));
        assert!(!update_coverage(&mut status, META_CAP, true));
        assert!(scan_failed(&mut status));
        assert!(!scan_failed(&mut status));
        assert!(status.optional_capabilities_missing.contains(&LOCK_CAP.into()));
    }
}
