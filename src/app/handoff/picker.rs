//! Default collaboration editor: pick an exact linked peer, type a task, preview.
use super::*;

const MAX_ROWS: usize = 128;
const VISIBLE_ROWS: usize = 5;

#[derive(Clone, Debug)]
pub(super) struct Picker {
    rows: Vec<Row>,
    selected: usize,
    limited: bool,
}

#[derive(Clone, Debug)]
struct Row {
    intent: DeliveryIntent,
    kind: Choice,
}

#[derive(Clone, Copy, Debug)]
enum Choice {
    New,
    Prepared(usize),
    Reply(usize),
}

impl Row {
    fn label(&self, language: crate::i18n::UiLanguage) -> String {
        let intent = &self.intent;
        let action = match self.kind {
            Choice::New => local_text(language, "Send", "发送").to_owned(),
            Choice::Prepared(index) => format!(
                "{} #{index}",
                local_text(language, "Prepared", "待发送")
            ),
            Choice::Reply(index) => format!(
                "{} #{index}",
                local_text(language, "Reply", "回复")
            ),
        };
        format!(
            "{action} · {} · {} · {}",
            intent.to_alias, intent.to.repository, intent.key
        )
    }
}

impl Picker {
    pub(super) fn lines(&self, language: crate::i18n::UiLanguage) -> Vec<String> {
        if self.rows.is_empty() {
            return vec![
                local_text(
                    language,
                    "No idle linked recipient in this Target/Home. Tab: advanced",
                    "当前 Target/Home 无空闲关联接收方。Tab：高级操作",
                )
                .into(),
            ];
        }
        let start = self
            .selected
            .saturating_sub(VISIBLE_ROWS - 1)
            .min(self.rows.len().saturating_sub(VISIBLE_ROWS));
        let mut lines = vec![format!(
            "{} {}/{}{}",
            local_text(language, "Recipient / action", "接收方 / 操作"),
            self.selected + 1,
            self.rows.len(),
            if self.limited { "+" } else { "" },
        )];
        for (index, row) in self.rows.iter().enumerate().skip(start).take(VISIBLE_ROWS) {
            let cursor = if index == self.selected { ">" } else { " " };
            lines.push(format!("{cursor} {}", row.label(language)));
        }
        if matches!(self.rows[self.selected].kind, Choice::Prepared(_)) {
            lines.push(
                local_text(
                    language,
                    "Saved message: leave input empty; Enter previews",
                    "已保存消息：输入留空，Enter 预览",
                )
                .into(),
            );
        }
        lines
    }
}

impl AppState {
    pub(super) fn handoff_picker(&self, origin: &ThreadId) -> Picker {
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        for (key, alias, item) in self.manual_workrefs_for_thread(&origin.0) {
            let from = &item.sessions[alias];
            let unique = item
                .sessions
                .values()
                .filter(|session| {
                    session.thread_id == from.thread_id
                        && session.target_identity == from.target_identity
                        && session.codex_home == from.codex_home
                })
                .count()
                == 1;
            for to in item.sessions.keys() {
                if !unique || to == alias {
                    continue;
                }
                // An empty summary is a draft route only. Never reserve it.
                if let Some(intent) = self.picker_route(key, alias, to, None) {
                    rows.push(Row {
                        intent,
                        kind: Choice::New,
                    });
                }
                if rows.len() > MAX_ROWS {
                    break;
                }
            }
            for (index, handoff) in item.handoffs.iter().enumerate().rev() {
                if seen.contains(&(key, index)) {
                    continue;
                }
                let row = match handoff.status.as_str() {
                    "prepared" => self
                        .handoff_intent(origin, &format!("{key} #{index}"))
                        .ok()
                        .map(|intent| Row {
                            intent,
                            kind: Choice::Prepared(index),
                        }),
                    "completed" | "acknowledged" if handoff.to_alias == alias => {
                        item.reply_route(index).ok().and_then(|(from, to)| {
                            self.picker_route(key, from, to, Some(index))
                                .map(|intent| Row {
                                    intent,
                                    kind: Choice::Reply(index),
                                })
                        })
                    }
                    _ => None,
                };
                if let Some(row) = row {
                    seen.insert((key, index));
                    rows.push(row);
                }
                if rows.len() > MAX_ROWS {
                    break;
                }
            }
            if rows.len() > MAX_ROWS {
                break;
            }
        }
        let limited = rows.len() > MAX_ROWS;
        rows.truncate(MAX_ROWS);
        Picker {
            rows,
            selected: 0,
            limited,
        }
    }

    fn picker_route(
        &self,
        key: &str,
        from_alias: &str,
        to_alias: &str,
        reply_to: Option<usize>,
    ) -> Option<DeliveryIntent> {
        let item = self.workref_ledger.items.get(key)?;
        let from = item.sessions.get(from_alias)?;
        let to = item.sessions.get(to_alias)?;
        if from.thread_id == to.thread_id
            && from.target_identity == to.target_identity
            && from.codex_home == to.codex_home
        {
            return None;
        }
        self.handoff_session_cwd(from)?;
        let expected_cwd = self.handoff_recipient_cwd(to)?;
        Some(DeliveryIntent {
            key: key.into(),
            from_alias: from_alias.into(),
            to_alias: to_alias.into(),
            from: from.clone(),
            to: to.clone(),
            summary: String::new(),
            reply_to,
            expected_cwd,
            source_call: None,
        })
    }

    pub(super) fn picker_intent(
        &self,
        origin: &ThreadId,
        picker: &Picker,
    ) -> anyhow::Result<DeliveryIntent> {
        let row = picker
            .rows
            .get(picker.selected)
            .ok_or_else(|| anyhow::anyhow!("no available recipient"))?;
        let key = &row.intent.key;
        let text = self.input_buffer.trim();
        let mut expected = row.intent.clone();
        let command = match row.kind {
            Choice::New => {
                expected.summary = text.into();
                format!("{key} {} {text}", expected.to_alias)
            }
            Choice::Prepared(index) => {
                anyhow::ensure!(text.is_empty(), "saved message requires empty input");
                format!("{key} #{index}")
            }
            Choice::Reply(index) => {
                expected.summary = text.into();
                format!("{key} @{index} {text}")
            }
        };
        let intent = self.handoff_intent(origin, &command)?;
        anyhow::ensure!(
            intent == expected,
            "recipient changed; reopen collaboration"
        );
        Ok(intent)
    }

    pub fn move_handoff_picker(&mut self, delta: i32) {
        if let HandoffState::Select {
            picker: Some(picker),
            ..
        } = &mut self.handoff_state
        {
            picker.selected = picker
                .selected
                .saturating_add_signed(delta as isize)
                .min(picker.rows.len().saturating_sub(1));
            self.mutation_notice = None;
        }
    }

    pub fn toggle_handoff_advanced(&mut self) {
        let HandoffState::Select { origin, picker, .. } = &self.handoff_state else {
            return;
        };
        if !self.input_buffer.is_empty() {
            self.handoff_notice("clear the input before switching editor modes");
            return;
        }
        let next = picker
            .is_none()
            .then(|| Box::new(self.handoff_picker(origin)));
        if let HandoffState::Select { picker, .. } = &mut self.handoff_state {
            *picker = next;
        }
        self.mutation_notice = None;
    }

    pub fn handoff_editor_hint(&self) -> String {
        match &self.handoff_state {
            HandoffState::Select {
                picker: Some(_), ..
            } => local_text(
                self.language,
                "Up/Down choose · type task · Enter preview · Tab advanced · Esc",
                "↑/↓ 选择 · 输入任务 · Enter 预览 · Tab 高级 · Esc",
            )
            .into(),
            HandoffState::Select { .. } => {
                "KEY ALIAS text / #index / @index reply / #0,#1 / !#index call; Tab".into()
            }
            HandoffState::Preview { quick: true, .. } => local_text(
                self.language,
                "Review full preview · Enter send · Esc cancel",
                "核对完整预览 · Enter 发送 · Esc 取消",
            )
            .into(),
            HandoffState::Preview { .. } => format!(
                "Review full preview · type {} · Enter · Esc",
                self.handoff_confirmation()
            ),
            _ => String::new(),
        }
    }

    pub(super) fn advanced_handoff_lines(&self) -> Vec<String> {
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
