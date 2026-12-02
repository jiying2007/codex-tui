//! Explicit advanced syntax is kept outside the normal collaboration editor.
use super::*;

impl AppState {
    pub(in crate::app::handoff) fn advanced_handoff_lines(&self) -> Vec<String> {
        let Some(origin) = self.selected_local_target() else {
            return vec![];
        };
        let mut lines = Vec::new();
        for (key, alias, item) in self
            .manual_workrefs_for_thread(&origin.value)
            .into_iter()
            .take(3)
        {
            let peers = item
                .sessions
                .keys()
                .filter(|peer| peer.as_str() != alias)
                .take(4)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            lines.push(format!("{key} [{alias}] · peers: {peers}"));
            for (index, handoff) in item
                .handoffs
                .iter()
                .enumerate()
                .rev()
                .filter(|(_, h)| h.from_alias == alias || h.to_alias == alias)
                .take(2)
            {
                lines.push(format!(
                    "  {key} #{index}: {} -> {} [{}]{}",
                    handoff.from_alias,
                    handoff.to_alias,
                    handoff.status,
                    handoff
                        .reply_to
                        .map(|parent| format!(" reply to #{parent}"))
                        .unwrap_or_default()
                ));
            }
        }
        lines.push("More references and receipts: workref report --key KEY".into());
        lines
    }
}
