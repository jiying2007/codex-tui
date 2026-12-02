//! Explicit response correlation using immutable handoff indices in one work item.
use super::*;

impl WorkItem {
    /// A reply is a new handoff, not evidence of business acceptance.
    pub(crate) fn reply_route(&self, parent: usize) -> Result<(&str, &str)> {
        let handoff = self
            .handoffs
            .get(parent)
            .ok_or_else(|| anyhow::anyhow!("unknown reply parent"))?;
        ensure!(
            matches!(handoff.status.as_str(), "completed" | "acknowledged"),
            "reply requires a completed or manually acknowledged parent"
        );
        handoff.validate(&self.sessions)?;
        let from = &self.sessions[&handoff.to_alias];
        let to = &self.sessions[&handoff.from_alias];
        ensure!(
            from.target_identity != to.target_identity
                || from.codex_home != to.codex_home
                || from.thread_id != to.thread_id,
            "reply requires distinct native sessions"
        );
        Ok((&handoff.to_alias, &handoff.from_alias))
    }

    pub(crate) fn validate_reply(
        &self,
        parent: Option<usize>,
        from: &str,
        to: &str,
        index: usize,
    ) -> Result<()> {
        if let Some(parent) = parent {
            ensure!(parent < index, "reply parent must precede its child");
            ensure!(
                self.reply_route(parent)? == (from, to),
                "reply must reverse the original exact session aliases"
            );
        }
        Ok(())
    }
}

impl WorkRefLedger {
    pub fn prepare_handoff(
        &mut self,
        key: &str,
        from_alias: String,
        to_alias: String,
        summary: String,
    ) -> Result<usize> {
        self.prepare_correlated_handoff(key, from_alias, to_alias, summary, None)
    }

    /// Local preparation only; does not contact a model or deliver a message.
    pub fn prepare_reply(&mut self, key: &str, parent: usize, summary: String) -> Result<usize> {
        bounded("reply summary", &summary, 320)?;
        ensure!(
            crate::text::sanitize_inline(&summary) == summary,
            "reply contains unsafe or non-displayable text"
        );
        let (from, to) = self.item_mut(key)?.reply_route(parent)?;
        let (from, to) = (from.to_owned(), to.to_owned());
        self.prepare_correlated_handoff(key, from, to, summary, Some(parent))
    }

    pub(crate) fn prepare_correlated_handoff(
        &mut self,
        key: &str,
        from_alias: String,
        to_alias: String,
        summary: String,
        reply_to: Option<usize>,
    ) -> Result<usize> {
        let item = self.item_mut(key)?;
        let candidate = HandoffRef {
            from_alias,
            to_alias,
            summary,
            reply_to,
            status: "prepared".into(),
            receipt: None,
        };
        candidate.validate(&item.sessions)?;
        item.validate_reply(
            reply_to,
            &candidate.from_alias,
            &candidate.to_alias,
            item.handoffs.len(),
        )?;
        if let Some(index) = item.handoffs.iter().position(|h| {
            h.from_alias == candidate.from_alias
                && h.to_alias == candidate.to_alias
                && h.summary == candidate.summary
                && h.reply_to == candidate.reply_to
        }) {
            return Ok(index);
        }
        ensure!(item.handoffs.len() < MAX_REFS, "too many handoffs");
        item.handoffs.push(candidate);
        Ok(item.handoffs.len() - 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ledger() -> WorkRefLedger {
        let mut ledger = WorkRefLedger::default();
        ledger
            .add_item(
                "TASK".into(),
                WorkItem::new(
                    "local-draft".into(),
                    "robot".into(),
                    "technical".into(),
                    "TASK".into(),
                    None,
                )
                .unwrap(),
            )
            .unwrap();
        for alias in ["a", "b", "c"] {
            ledger
                .add_session(
                    "TASK",
                    alias.into(),
                    SessionRef {
                        target_identity: format!("target-{alias}"),
                        codex_home: "/home/test/.codex".into(),
                        thread_id: "same-thread".into(),
                        repository: format!("/repo/{alias}"),
                        role: "development".into(),
                    },
                )
                .unwrap();
        }
        ledger
            .prepare_handoff("TASK", "a".into(), "b".into(), "request".into())
            .unwrap();
        ledger
    }

    #[test]
    fn reply_is_correlated_idempotent_and_round_trips_without_rewriting_parent() {
        let mut ledger = ledger();
        assert!(ledger.prepare_reply("TASK", 0, "result".into()).is_err());
        ledger
            .acknowledge_handoff("TASK", 0, "explicit-ack".into())
            .unwrap();
        let parent = ledger.items["TASK"].handoffs[0].clone();
        let index = ledger.prepare_reply("TASK", 0, "result".into()).unwrap();
        assert_eq!(index, 1);
        assert_eq!(ledger.prepare_reply("TASK", 0, "result".into()).unwrap(), 1);
        let reply = &ledger.items["TASK"].handoffs[index];
        assert_eq!((&*reply.from_alias, &*reply.to_alias), ("b", "a"));
        assert_eq!(reply.reply_to, Some(0));
        assert_eq!(reply.status, "prepared");
        assert_eq!(ledger.items["TASK"].handoffs[0], parent);
        let json = serde_json::to_string(&ledger).unwrap();
        let reopened: WorkRefLedger = serde_json::from_str(&json).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, ledger);
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert!(value["items"]["TASK"]["handoffs"][0].get("replyTo").is_none());
    }

    #[test]
    fn invalid_parent_direction_and_cycles_fail_closed() {
        let mut ledger = ledger();
        ledger
            .acknowledge_handoff("TASK", 0, "explicit-ack".into())
            .unwrap();
        assert!(
            ledger
                .prepare_correlated_handoff(
                    "TASK",
                    "c".into(),
                    "a".into(),
                    "spoof".into(),
                    Some(0),
                )
                .is_err()
        );
        let index = ledger.prepare_reply("TASK", 0, "result".into()).unwrap();
        ledger.item_mut("TASK").unwrap().handoffs[index].reply_to = Some(index);
        assert!(ledger.validate().is_err());
    }
}
