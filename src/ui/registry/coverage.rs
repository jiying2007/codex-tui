//! Separate inventory coverage from pagination; never infer absent writers.
use super::*;

pub(super) fn registry_inventory_label(app: &AppState) -> String {
    let missing = &app.backend_status.optional_capabilities_missing;
    let partial = missing.iter().any(|v| v == "thread/list:known-source-kinds");
    let mut history = registry_history_label(
        app.language,
        app.backend_status.connected && !app.backend_status.registry_complete && !partial,
        !app.filter.is_empty(),
        app.show_all_history,
    )
    .to_owned();
    if partial {
        history.push_str(tr(app, " · SOURCES PARTIAL", " · 来源不全"));
    }
    if missing.iter().any(|v| {
        matches!(
            v.as_str(),
            "local-writer-lock-observation" | "local-writer-metadata"
        )
    }) {
        history.push_str(tr(app, " · WRITERS PARTIAL", " · 活跃会话不全"));
    }
    history
}
