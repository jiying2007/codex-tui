//! Explicit, bounded directed handoffs. Reservation is durable before any RPC.
use super::{HandoffRef, SessionRef, WorkRefLedger, bounded};
use anyhow::{Result, ensure};

/// Captured local references and the exact recipient CWD shown to the operator.
/// This is not an authorization token; the live actor must recheck the recipient.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryIntent {
    pub key: String,
    pub from_alias: String,
    pub to_alias: String,
    pub from: SessionRef,
    pub to: SessionRef,
    pub summary: String,
    pub reply_to: Option<usize>,
    pub expected_cwd: String,
}

impl DeliveryIntent {
    pub fn validate(&self, ledger: &WorkRefLedger) -> Result<()> {
        let item = ledger
            .items
            .get(&self.key)
            .ok_or_else(|| anyhow::anyhow!("work item no longer exists"))?;
        ensure!(
            self.from_alias != self.to_alias
                && item.sessions.get(&self.from_alias) == Some(&self.from)
                && item.sessions.get(&self.to_alias) == Some(&self.to),
            "handoff aliases or identities changed"
        );
        ensure!(
            self.from.target_identity != self.to.target_identity
                || self.from.codex_home != self.to.codex_home
                || self.from.thread_id != self.to.thread_id,
            "handoff requires distinct native sessions"
        );
        item.validate_reply(
            self.reply_to,
            &self.from_alias,
            &self.to_alias,
            item.handoffs.len(),
        )?;
        bounded("handoff summary", &self.summary, 320)?;
        bounded("recipient CWD", &self.expected_cwd, 512)?;
        ensure!(
            [
                &self.summary,
                &self.to.target_identity,
                &self.to.codex_home,
                &self.to.thread_id,
                &self.expected_cwd,
                &self.key,
                &self.from_alias,
                &self.to_alias
            ]
            .iter()
            .all(|value| crate::text::sanitize_inline(value) == value.as_str()),
            "handoff contains unsafe or non-displayable text"
        );
        Ok(())
    }

    /// Only the selected summary is shared; no history, secrets, contracts or
    /// other attached evidence are implicitly copied across sessions.
    pub fn message(&self) -> String {
        let reply = self
            .reply_to
            .map(|index| format!(" / reply to #{index}"))
            .unwrap_or_default();
        format!(
            "[WorkRef {} / {} -> {}{}]\n{}",
            self.key, self.from_alias, self.to_alias, reply, self.summary
        )
    }

    pub fn reserve(&self, ledger: &mut WorkRefLedger) -> Result<usize> {
        self.validate(ledger)?;
        let index = ledger.prepare_correlated_handoff(
            &self.key,
            self.from_alias.clone(),
            self.to_alias.clone(),
            self.summary.clone(),
            self.reply_to,
        )?;
        let handoff = &mut ledger.item_mut(&self.key)?.handoffs[index];
        ensure!(
            handoff.status == "prepared",
            "handoff already reserved, submitted or acknowledged; reconcile instead of retrying"
        );
        // A process crash between commit and native response is deliberately
        // unknown. No restart path is permitted to send this item again.
        handoff.status = "unknown".into();
        Ok(index)
    }

    pub fn record_turn(
        &self,
        ledger: &mut WorkRefLedger,
        index: usize,
        turn_id: &str,
    ) -> Result<()> {
        bounded("native turn ID", turn_id, 160)?;
        self.validate(ledger)?;
        let handoff = ledger
            .item_mut(&self.key)?
            .handoffs
            .get_mut(index)
            .ok_or_else(|| anyhow::anyhow!("reservation missing"))?;
        ensure!(
            self.matches(handoff) && handoff.status == "unknown" && handoff.receipt.is_none(),
            "native receipt does not match the reserved handoff"
        );
        handoff.status = "submitted".into();
        handoff.receipt = Some(format!("native-turn:{turn_id}"));
        Ok(())
    }

    pub fn matches(&self, handoff: &HandoffRef) -> bool {
        handoff.from_alias == self.from_alias
            && handoff.to_alias == self.to_alias
            && handoff.summary == self.summary
            && handoff.reply_to == self.reply_to
    }
}

pub fn native_terminal_state(
    page: &crate::conversation::ConversationPage,
    id: &str,
) -> Option<&'static str> {
    match page
        .turns
        .iter()
        .find(|turn| turn.id == id)?
        .status
        .as_str()
    {
        "completed" => Some("completed"),
        "failed" | "interrupted" => Some("failed"),
        _ => None,
    }
}

fn terminal_observation(
    sessions: &std::collections::BTreeMap<String, SessionRef>,
    handoff: &HandoffRef,
    target: &str,
    home: &str,
    page: &crate::conversation::ConversationPage,
) -> Option<&'static str> {
    let to = sessions.get(&handoff.to_alias)?;
    if handoff.status != "submitted"
        || to.target_identity != target
        || to.codex_home != home
        || to.thread_id != page.thread_id.0
    {
        return None;
    }
    native_terminal_state(
        page,
        handoff.receipt.as_deref()?.strip_prefix("native-turn:")?,
    )
}

pub fn has_terminal_observation(
    ledger: &WorkRefLedger,
    target: &str,
    home: &str,
    page: &crate::conversation::ConversationPage,
) -> bool {
    ledger.items.values().any(|item| {
        item.handoffs.iter().any(|handoff| {
            terminal_observation(&item.sessions, handoff, target, home, page).is_some()
        })
    })
}

/// Derive terminal observations only from the exact recipient and exact Turn.
/// Absence (including bounded history) is not proof of failure or completion.
pub fn observe_native_turns(
    ledger: &mut WorkRefLedger,
    target: &str,
    home: &str,
    page: &crate::conversation::ConversationPage,
) -> bool {
    let mut changed = false;
    for item in ledger.items.values_mut() {
        for handoff in &mut item.handoffs {
            let Some(state) = terminal_observation(&item.sessions, handoff, target, home, page)
            else {
                continue;
            };
            handoff.status = state.into();
            changed = true;
        }
    }
    changed
}

#[cfg(test)]
mod tests;
