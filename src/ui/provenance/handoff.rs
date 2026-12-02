//! Scoped, read-only native and manual handoff receipt counts.
use crate::workref::WorkItem;
use ratatui::text::Line;

pub(super) fn status_lines(item: &WorkItem, alias: &str) -> [Line<'static>; 3] {
    let mut counts = [0_usize; 6];
    for handoff in &item.handoffs {
        if handoff.from_alias != alias && handoff.to_alias != alias {
            continue;
        }
        let index = match handoff.status.as_str() {
            "prepared" => 0,
            "acknowledged" => 1,
            "unknown" => 2,
            "submitted" => 3,
            "completed" => 4,
            "failed" => 5,
            _ => continue,
        };
        counts[index] += 1;
    }
    let [prepared, ack, unknown, submitted, completed, failed] = counts;
    [
        Line::from(format!("  H: prepared={prepared} ack={ack}")),
        Line::from(format!("  unknown={unknown} submitted={submitted}")),
        Line::from(format!("  completed={completed} failed={failed}")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workref::HandoffRef;

    #[test]
    fn counts_all_states_without_crediting_unrelated_aliases() {
        let mut item = WorkItem::new(
            "local-draft".into(),
            "robot".into(),
            "technical".into(),
            "BUG17".into(),
            None,
        )
        .unwrap();
        for status in [
            "prepared",
            "acknowledged",
            "unknown",
            "submitted",
            "completed",
            "failed",
        ] {
            item.handoffs.push(HandoffRef {
                from_alias: "soc".into(),
                to_alias: "mcu".into(),
                summary: status.into(),
                status: status.into(),
                receipt: None,
            });
        }
        item.handoffs.push(HandoffRef {
            from_alias: "other".into(),
            to_alias: "test".into(),
            summary: "unrelated".into(),
            status: "completed".into(),
            receipt: Some("native-turn:other-turn".into()),
        });
        let text = status_lines(&item, "soc")
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("prepared=1 ack=1"));
        assert!(text.contains("unknown=1 submitted=1"));
        assert!(text.contains("completed=1 failed=1"));
    }
}
