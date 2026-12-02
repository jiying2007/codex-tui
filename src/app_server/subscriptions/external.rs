//! Read-only ownership is not a subscription acknowledgement or a write lease.
use super::*;

impl Subscriptions {
    pub(in crate::app_server) fn external_writer(&self, id: &str) -> bool {
        self.read_only.contains(id) || (self.writer_locks.contains(id) && !self.confirmed(id))
    }

    pub(in crate::app_server) fn set_writer_locks(&mut self, ids: BTreeSet<String>) -> bool {
        let changed = self.writer_locks != ids;
        self.writer_locks = ids;
        changed
    }

    pub(in crate::app_server) fn read_only_count(&self) -> usize {
        self.read_only.len()
    }

    pub(super) fn mark_read_only(&mut self, id: &str) {
        self.read_only.insert(id.to_owned());
    }
}

impl RpcSession {
    pub(in crate::app_server) async fn ensure_readable(&mut self, id: &ThreadId) -> Result<()> {
        if self.subscriptions.external_writer(&id.0) {
            self.subscriptions.mark_read_only(&id.0);
            return Ok(());
        }
        match self.ensure_subscribed(id).await {
            Err(error) if local_writer::is_writer_conflict(&error, &id.0) => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observing_external_writer_never_grants_or_automatically_reclaims_subscription() {
        let mut subscriptions = Subscriptions::default();
        let owner = BTreeSet::from(["one".into()]);
        assert!(subscriptions.set_writer_locks(owner.clone()));
        assert!(subscriptions.next_action(&owner).is_none());
        subscriptions.mark_read_only("one");
        assert!(!subscriptions.confirmed("one"));
        assert!(subscriptions.set_writer_locks(BTreeSet::new()));
        assert!(subscriptions.next_action(&owner).is_none());
        subscriptions.next_action(&BTreeSet::new());
        assert_eq!(
            subscriptions.next_action(&owner),
            Some((ThreadId::new("one"), true))
        );
    }
}
