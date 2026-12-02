//! Explicit, bounded directed handoffs. Reservation is durable before any RPC.
use super::{HandoffRef, SessionRef, SourceCallRef, WorkRefLedger, bounded};
use anyhow::{Result, ensure};

mod observation;
mod pair;
pub(super) use observation::validate_observed_items;
pub use pair::LOCAL_ROLE;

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
    pub source_call: Option<SourceCallRef>,
    pub local_pair: bool,
}

impl DeliveryIntent {
    pub fn validate(&self, ledger: &WorkRefLedger) -> Result<()> {
        let template = self.local_pair.then(|| self.pair_template()).transpose()?;
        let item = if let Some(item) = ledger.items.get(&self.key) {
            if let Some(template) = &template {
                ensure!(
                    pair::same_pair(item, template),
                    "local collaboration slot belongs to another pair"
                );
            }
            item
        } else {
            ensure!(
                ledger.items.len() < super::MAX_ITEMS,
                "local ledger is full"
            );
            template
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("work item no longer exists"))?
        };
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
        if let Some(source) = &self.source_call {
            ensure!(
                self.reply_to.is_none(),
                "source call must be an original handoff"
            );
            source.validate()?;
        }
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
        if self.local_pair && !ledger.items.contains_key(&self.key) {
            ledger.add_item(self.key.clone(), self.pair_template()?)?;
        }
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
        handoff.source_call = self.source_call.clone();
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
            self.matches(handoff)
                && handoff.status == "unknown"
                && handoff.receipt.is_none()
                && handoff.source_call == self.source_call,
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

pub use observation::{has_terminal_observation, observe_native_turns};

#[cfg(test)]
mod tests;
