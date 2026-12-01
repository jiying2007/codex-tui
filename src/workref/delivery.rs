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
        format!(
            "[WorkRef {} / {} -> {}]\n{}",
            self.key, self.from_alias, self.to_alias, self.summary
        )
    }

    pub fn reserve(&self, ledger: &mut WorkRefLedger) -> Result<usize> {
        self.validate(ledger)?;
        let index = ledger.prepare_handoff(
            &self.key,
            self.from_alias.clone(),
            self.to_alias.clone(),
            self.summary.clone(),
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
mod tests {
    use super::*;
    use crate::conversation::{ConversationPage, ConversationTurn};
    use crate::domain::ThreadId;
    use crate::workref::WorkItem;

    fn fixture() -> (WorkRefLedger, DeliveryIntent) {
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
        let from = SessionRef {
            target_identity: "target-a".into(),
            codex_home: "/home/a".into(),
            thread_id: "thread-a".into(),
            repository: "/repo/a".into(),
            role: "source".into(),
        };
        let to = SessionRef {
            target_identity: "target-b".into(),
            codex_home: "/home/b".into(),
            thread_id: "thread-b".into(),
            repository: "/repo/b".into(),
            role: "recipient".into(),
        };
        ledger
            .add_session("TASK", "a".into(), from.clone())
            .unwrap();
        ledger.add_session("TASK", "b".into(), to.clone()).unwrap();
        let intent = DeliveryIntent {
            key: "TASK".into(),
            from_alias: "a".into(),
            to_alias: "b".into(),
            from,
            to,
            summary: "inspect protocol revision".into(),
            expected_cwd: "/repo/b".into(),
        };
        (ledger, intent)
    }

    #[test]
    fn hidden_control_characters_cannot_authorize_delivery() {
        let (mut ledger, mut intent) = fixture();
        intent.summary = "visible\u{202e}hidden".into();
        assert!(intent.reserve(&mut ledger).is_err());
        assert!(ledger.items["TASK"].handoffs.is_empty());
    }

    #[test]
    fn unknown_is_durable_and_cannot_be_reserved_again() {
        let (mut ledger, intent) = fixture();
        let index = intent.reserve(&mut ledger).unwrap();
        assert_eq!(ledger.items["TASK"].handoffs[index].status, "unknown");
        let mut reopened: WorkRefLedger =
            serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
        reopened.validate().unwrap();
        assert!(intent.reserve(&mut reopened).is_err());
        assert_eq!(reopened, ledger);
        let mut wrong = intent.clone();
        wrong.to.codex_home = "/other".into();
        assert!(wrong.record_turn(&mut reopened, index, "turn-a").is_err());
        intent.record_turn(&mut reopened, index, "turn-a").unwrap();
        reopened.validate().unwrap();
        assert!(intent.record_turn(&mut reopened, index, "other").is_err());
        assert_eq!(reopened.items["TASK"].handoffs[index].status, "submitted");
    }

    #[test]
    fn only_exact_target_home_thread_and_turn_can_observe_terminal_state() {
        let (mut ledger, intent) = fixture();
        let index = intent.reserve(&mut ledger).unwrap();
        intent.record_turn(&mut ledger, index, "turn-a").unwrap();
        let mut page = ConversationPage {
            thread_id: ThreadId::new("thread-b"),
            title: None,
            turns: vec![ConversationTurn {
                id: "different".into(),
                status: "completed".into(),
                started_at: None,
                completed_at: None,
                error: None,
            }],
            items: vec![],
            next_turn_cursor: None,
            next_item_cursor: None,
        };
        assert!(!observe_native_turns(
            &mut ledger,
            "target-b",
            "/home/b",
            &page
        ));
        page.turns[0].id = "turn-a".into();
        assert!(!observe_native_turns(
            &mut ledger,
            "target-a",
            "/home/b",
            &page
        ));
        assert!(!observe_native_turns(
            &mut ledger,
            "target-b",
            "/home/a",
            &page
        ));
        assert!(observe_native_turns(
            &mut ledger,
            "target-b",
            "/home/b",
            &page
        ));
        assert_eq!(ledger.items["TASK"].handoffs[index].status, "completed");
        assert_eq!(
            ledger.items["TASK"].handoffs[index].receipt.as_deref(),
            Some("native-turn:turn-a")
        );
    }
}
