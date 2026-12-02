//! Local-only collaboration reuses the existing ledger and atomic reservation.
use super::*;
use crate::workref::{MAX_ITEMS, WorkItem};

const PREFIX: &str = "session-pair-";
pub const LOCAL_ROLE: &str = "local-collaboration";

pub(super) fn same_pair(left: &WorkItem, right: &WorkItem) -> bool {
    left.provider == right.provider
        && left.space == right.space
        && left.kind == right.kind
        && left.external_id == right.external_id
        && left.url == right.url
        && left.sessions == right.sessions
}

impl DeliveryIntent {
    /// Build a preview route; neither allocation nor preview writes any state.
    pub fn new_local_pair(
        ledger: &WorkRefLedger,
        from: SessionRef,
        to: SessionRef,
    ) -> Result<Self> {
        let (from_alias, to_alias) = if from.thread_id < to.thread_id {
            ("peer-a", "peer-b")
        } else {
            ("peer-b", "peer-a")
        };
        let expected_cwd = to.repository.clone();
        let mut intent = Self {
            key: String::new(),
            from_alias: from_alias.into(),
            to_alias: to_alias.into(),
            from,
            to,
            summary: String::new(),
            reply_to: None,
            expected_cwd,
            source_call: None,
            local_pair: true,
        };
        let mut free = None;
        for slot in 1..=MAX_ITEMS {
            intent.key = format!("{PREFIX}{slot}");
            let template = intent.pair_template()?;
            match ledger.items.get(&intent.key) {
                Some(existing) if same_pair(existing, &template) => return Ok(intent),
                Some(_) => {}
                None if free.is_none() => free = Some(intent.key.clone()),
                None => {}
            }
        }
        ensure!(ledger.items.len() < MAX_ITEMS, "local ledger is full");
        intent.key = free.ok_or_else(|| anyhow::anyhow!("no free collaboration slot"))?;
        Ok(intent)
    }

    pub(super) fn pair_template(&self) -> Result<WorkItem> {
        let slot = self
            .key
            .strip_prefix(PREFIX)
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|slot| (1..=MAX_ITEMS).contains(slot))
            .ok_or_else(|| anyhow::anyhow!("invalid local collaboration slot"))?;
        ensure!(
            self.key == format!("{PREFIX}{slot}")
                && self.from.target_identity == self.to.target_identity
                && self.from.codex_home == self.to.codex_home
                && self.from.thread_id != self.to.thread_id
                && self.from.role == LOCAL_ROLE
                && self.to.role == LOCAL_ROLE
                && self.expected_cwd == self.to.repository
                && self.reply_to.is_none()
                && self.source_call.is_none(),
            "local collaboration requires an exact same-scope pair"
        );
        let aliases = if self.from.thread_id < self.to.thread_id {
            ("peer-a", "peer-b")
        } else {
            ("peer-b", "peer-a")
        };
        ensure!(
            (self.from_alias.as_str(), self.to_alias.as_str()) == aliases,
            "local collaboration alias mismatch"
        );
        let mut item = WorkItem::new(
            "local-draft".into(),
            "session-collaboration".into(),
            "technical".into(),
            self.key.clone(),
            None,
        )?;
        item.sessions
            .insert(self.from_alias.clone(), self.from.clone());
        item.sessions.insert(self.to_alias.clone(), self.to.clone());
        item.validate()?;
        Ok(item)
    }
}
