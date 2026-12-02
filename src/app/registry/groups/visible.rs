//! Recent history must not hide live or externally owned sessions.
use super::*;

impl AppState {
    pub fn visible_indices_with_match_count(&self) -> (Vec<usize>, usize) {
        let query = self.filter.trim().to_lowercase();
        let show_all_matches = self.show_all_history || !query.is_empty();
        let mut visible = Vec::with_capacity(if show_all_matches {
            self.threads.len()
        } else {
            REGISTRY_RECENT_LIMIT.min(self.threads.len())
        });
        let groups = self.registry_group_projection();
        let matched: Vec<_> = self
            .threads
            .iter()
            .map(|thread| self.thread_visible_in_registry_with_query(thread, &query))
            .collect();
        let matched_count = matched.iter().filter(|&&value| value).count();
        let mut recency: Vec<_> = self
            .threads
            .iter()
            .map(|thread| thread.metadata.updated_at)
            .collect();

        if show_all_matches {
            visible.extend((0..matched.len()).filter(|&index| matched[index]));
        } else {
            // An out-of-scope ancestor cannot represent a matching child.
            // Resolve roots iteratively with path compression so deep chains
            // remain linear, even when the newest member precedes its owner.
            let roots = scoped_group_roots(&groups, &matched);
            for (index, root) in roots.iter().enumerate() {
                if let Some(root) = *root {
                    recency[root] = recency[root].max(self.threads[index].metadata.updated_at);
                }
            }
            let mut represented = vec![false; self.threads.len()];
            let mut displayed_positions = 0_usize;
            for (index, root) in roots.into_iter().enumerate() {
                let Some(root) = root else {
                    continue;
                };
                if !represented[root] {
                    represented[root] = true;
                    let owner = &self.threads[root];
                    if displayed_positions < REGISTRY_RECENT_LIMIT
                        || owner.pinned
                        || owner.prioritized_live()
                        || self.thread_needs_attention(root)
                        || groups[root].2 > 0
                        || root == self.selected
                    {
                        visible.push(root);
                    }
                    displayed_positions += 1;
                }
                // Exceptional child rows retain their own identity and action
                // path, even when the representative is outside the window.
                let thread = &self.threads[index];
                if index != root
                    && (thread.pinned
                        || thread.prioritized_live()
                        || self.thread_needs_attention(index)
                        || index == self.selected)
                {
                    visible.push(index);
                    displayed_positions += 1;
                }
            }
        }

        // Bound the source window before sorting; preserve the selected row.
        visible.sort_by_cached_key(|&index| {
            let thread = &self.threads[index];
            (
                std::cmp::Reverse(self.thread_needs_attention(index) || groups[index].2 > 0),
                std::cmp::Reverse(thread.prioritized_live()),
                std::cmp::Reverse(thread.pinned),
                std::cmp::Reverse(recency[index]),
                &thread.id.0,
            )
        });
        (visible, matched_count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{CodexBackend, FakeBackend};

    #[test]
    fn external_writer_and_native_working_survive_recent_window() {
        let mut threads = FakeBackend::scaled(64).snapshot().threads;
        for thread in &mut threads {
            thread.runtime = RuntimeStatus::Inactive;
            thread.attention.clear();
            thread.pinned = false;
        }
        threads[60].runtime = RuntimeStatus::ExternalWriter;
        threads[61].runtime = RuntimeStatus::Working;
        threads[61].metadata.loaded = Some(true);
        let app = AppState::new(threads);
        let rows = app.visible_indices();
        assert!(rows.contains(&60));
        assert!(rows.contains(&61));
        assert!(app.threads[rows[0]].prioritized_live());
    }
}
