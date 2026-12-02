//! Manual operator view; does not submit a native turn.
use super::*;

pub(super) fn print(ledger: &WorkRefLedger, key: &str, index: usize) -> Result<()> {
    let item = ledger
        .items
        .get(key)
        .ok_or_else(|| anyhow::anyhow!("unknown workref item"))?;
    let handoff = item
        .handoffs
        .get(index)
        .ok_or_else(|| anyhow::anyhow!("unknown handoff index"))?;
    println!(
        "WORKREF: {} · {} / {} [{}] · MANUAL/UNVERIFIED",
        item.provider,
        crate::text::sanitize_inline(&item.space),
        crate::text::sanitize_inline(&item.external_id),
        item.kind
    );
    if let Some(url) = &item.url {
        println!("ORIGINAL ITEM: {}", crate::text::sanitize_inline(url));
    }
    for (direction, alias) in [("FROM", &handoff.from_alias), ("TO", &handoff.to_alias)] {
        let session = item
            .sessions
            .get(alias)
            .ok_or_else(|| anyhow::anyhow!("handoff session alias missing"))?;
        println!(
            "{direction}: {} · repo {} · role {}",
            crate::text::sanitize_inline(alias),
            crate::text::sanitize_inline(&session.repository),
            crate::text::sanitize_inline(&session.role)
        );
        println!(
            "  TARGET: {}",
            crate::text::sanitize_inline(&session.target_identity)
        );
        println!(
            "  CODEX_HOME: {}",
            crate::text::sanitize_inline(&session.codex_home)
        );
        println!(
            "  THREAD: {}",
            crate::text::sanitize_inline(&session.thread_id)
        );
    }
    if let Some(parent) = handoff.reply_to {
        println!("REPLY TO HANDOFF: #{parent}");
    }
    println!(
        "SUMMARY: {}",
        crate::text::sanitize_inline(&handoff.summary)
    );
    if item.contracts.is_empty() {
        println!("CONTRACT: none recorded (unverified)");
    }
    for contract in &item.contracts {
        println!(
            "CONTRACT: {} {} @ {}{}",
            contract.kind,
            crate::text::sanitize_inline(&contract.source),
            crate::text::sanitize_inline(&contract.revision),
            contract
                .git_sha
                .as_deref()
                .map(|sha| format!(" git={sha}"))
                .unwrap_or_default()
        );
    }
    if item.evidence.is_empty() {
        println!("EVIDENCE: none recorded (not proof of passing)");
    }
    for evidence in &item.evidence {
        println!(
            "EVIDENCE: {} {} @ {} · result={} · environment={} (as recorded)",
            evidence.kind,
            crate::text::sanitize_inline(&evidence.source),
            crate::text::sanitize_inline(&evidence.revision),
            evidence.result,
            crate::text::sanitize_inline(&evidence.environment)
        );
    }
    println!(
        "HANDOFF STATUS: {} (manual copy is not delivery; evidence is not independently verified)",
        handoff.status
    );
    Ok(())
}
