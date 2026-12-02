//! Bounded, private collaboration projection. Never grants delivery or acceptance authority.
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffCounts {
    pub prepared: usize,
    pub acknowledged: usize,
    pub unknown: usize,
    pub submitted: usize,
    pub completed: usize,
    pub failed: usize,
}

impl HandoffCounts {
    pub fn count<'a>(handoffs: impl IntoIterator<Item = &'a HandoffRef>) -> Self {
        let mut counts = Self::default();
        for handoff in handoffs {
            match handoff.status.as_str() {
                "prepared" => counts.prepared += 1,
                "acknowledged" => counts.acknowledged += 1,
                "unknown" => counts.unknown += 1,
                "submitted" => counts.submitted += 1,
                "completed" => counts.completed += 1,
                "failed" => counts.failed += 1,
                _ => {}
            }
        }
        counts
    }
}

/// Preserve exact session scope and directed edges, not just a repository name.
/// Omit message bodies, external URLs and arbitrary manual receipt text.
pub fn collaboration_report(ledger: &WorkRefLedger, key: &str) -> Result<Value> {
    ledger.validate()?;
    let item = ledger
        .items
        .get(key)
        .ok_or_else(|| anyhow::anyhow!("unknown workref item"))?;
    let mut identities = BTreeSet::new();
    let mut edges = BTreeMap::<(&str, &str), Vec<usize>>::new();
    let mut handoffs = Vec::new();
    let mut unresolved = Vec::new();
    for (index, handoff) in item.handoffs.iter().enumerate() {
        edges
            .entry((&handoff.from_alias, &handoff.to_alias))
            .or_default()
            .push(index);
        let native = matches!(
            handoff.status.as_str(),
            "submitted" | "completed" | "failed"
        );
        if matches!(
            handoff.status.as_str(),
            "prepared" | "unknown" | "submitted" | "failed"
        ) {
            unresolved.push(index);
        }
        handoffs.push(json!({
            "index": index,
            "fromAlias": handoff.from_alias,
            "toAlias": handoff.to_alias,
            "replyTo": handoff.reply_to,
            "status": handoff.status,
            "observedAssistantItemIds": handoff.observed_assistant_items,
            "receiptAuthority": if native {
                "native-turn"
            } else if handoff.status == "acknowledged" {
                "manual-unverified"
            } else {
                "none"
            },
            "nativeTurnId": if native {
                handoff.receipt.as_deref().and_then(|value| value.strip_prefix("native-turn:"))
            } else {
                None
            },
        }));
    }
    let sessions = item
        .sessions
        .iter()
        .map(|(alias, session)| {
            identities.insert((
                &session.target_identity,
                &session.codex_home,
                &session.thread_id,
            ));
            json!({
                "alias": alias,
                "session": session,
                "outbound": HandoffCounts::count(item.handoffs.iter().filter(|h| &h.from_alias == alias)),
                "inbound": HandoffCounts::count(item.handoffs.iter().filter(|h| &h.to_alias == alias)),
            })
        })
        .collect::<Vec<_>>();
    let edges = edges
        .into_iter()
        .map(|((from, to), indices)| {
            let counts = HandoffCounts::count(indices.iter().map(|index| &item.handoffs[*index]));
            json!({
                "fromAlias": from,
                "toAlias": to,
                "handoffIndices": indices,
                "counts": counts,
            })
        })
        .collect::<Vec<_>>();
    let mut evidence_groups = BTreeMap::<(&str, &str, &str), BTreeMap<&str, usize>>::new();
    for evidence in &item.evidence {
        *evidence_groups
            .entry((&evidence.kind, &evidence.revision, &evidence.environment))
            .or_default()
            .entry(&evidence.result)
            .or_default() += 1;
    }
    let evidence_groups = evidence_groups
        .into_iter()
        .map(|((kind, revision, environment), outcomes)| {
            json!({
                "kind": kind,
                "revision": revision,
                "environment": environment,
                "outcomes": outcomes,
            })
        })
        .collect::<Vec<_>>();
    let contracts = item
        .contracts
        .iter()
        .map(|contract| {
            json!({
                "kind": contract.kind,
                "revision": contract.revision,
                "gitSha": contract.git_sha,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "schema": "codex-tui/workref-report/v1",
        "key": key,
        "source": "local-workref-ledger",
        "liveRegistryVerified": false,
        "evidenceAuthority": "manual-unverified",
        "businessAcceptance": "not-established",
        "distinctNativeSessions": identities.len(),
        "sessions": sessions,
        "edges": edges,
        "handoffs": handoffs,
        "handoffCounts": HandoffCounts::count(&item.handoffs),
        "unresolvedHandoffIndices": unresolved,
        "contracts": contracts,
        "evidenceGroups": evidence_groups,
    }))
}
