use super::*;
use crate::conversation::{
    ApprovalContext, InteractiveRequest, InteractiveRequestKind, RpcRequestId,
};

#[test]
fn source_thread_footer_exposes_handoff_notice_without_losing_history() {
    let mut app = app("SOURCE_HISTORY");
    app.language = crate::i18n::UiLanguage::English;
    app.mutation_notice =
        Some("handoff outcome unknown\u{001b}[2J; inspect exact recipient history".into());
    for height in [9, 14, 24] {
        let output = sized_screen(&app, height);
        assert!(output.contains("handoff outcome unknown�[2J"));
        assert!(output.contains("SOURCE_HISTORY"));
    }
    app.mutation_notice = None;
    assert!(screen(&app).contains("PgUp/PgDn scroll"));
}

#[test]
fn native_approval_controls_take_priority_over_background_notice() {
    let mut app = app("SOURCE_HISTORY");
    app.language = crate::i18n::UiLanguage::English;
    app.mutation_notice = Some("handoff outcome unknown".into());
    app.pending_requests.push(InteractiveRequest {
        request_id: RpcRequestId::Integer(3),
        thread_id: ThreadId::new("viewport-thread"),
        turn_id: "turn".into(),
        item_id: "approval".into(),
        kind: InteractiveRequestKind::CommandApproval {
            context: ApprovalContext::from(serde_json::json!({})),
            command: "cargo check".into(),
            cwd: "/repo".into(),
            reason: None,
        },
    });
    let output = screen(&app);
    assert!(output.contains("NEEDS YOU"));
    assert!(output.contains("d full details"));
    assert!(!output.contains("handoff outcome unknown"));
}
