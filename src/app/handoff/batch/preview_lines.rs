use super::*;

impl AppState {
    pub(in crate::app::handoff) fn batch_preview_lines(&self) -> Option<Vec<String>> {
        let batch = self.handoff_batch.as_ref()?;
        if batch.active() {
            return None;
        }
        if batch.call.is_some() {
            return Some(batch.source_call_lines());
        }
        let first = &batch.entries[0].intent;
        let mut lines = vec![
            format!(
                "REVIEW ALL {} RECIPIENTS / 核对全部接收方",
                batch.entries.len()
            ),
            format!("Target: {}", first.to.target_identity),
            format!("CODEX_HOME: {}", first.to.codex_home),
        ];
        for entry in &batch.entries {
            lines.push(format!(
                "#{} Thread: {}",
                entry.index, entry.intent.to.thread_id
            ));
            lines.push(format!("CWD: {}", entry.intent.expected_cwd));
            lines.extend(entry.intent.message().lines().map(str::to_owned));
        }
        lines.push(format!(
            "{} = sequential native turns, at most {}, 15 min consent",
            self.handoff_confirmation(),
            batch.entries.len()
        ));
        lines.push("Stop on failure/unknown; Ctrl+G stops future sends; no replay".into());
        Some(lines)
    }
}
