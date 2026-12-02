use super::*;

#[test]
fn only_exact_resume_writer_conflicts_are_read_only_witnesses() {
    for (method, code, text, expected) in [
        (
            "thread/resume",
            -32600,
            "thread a already has an active writer",
            true,
        ),
        (
            "thread/resume",
            -32600,
            "thread b already has an active writer",
            false,
        ),
        (
            "thread/read",
            -32600,
            "thread a already has an active writer",
            false,
        ),
        (
            "thread/resume",
            -32602,
            "thread a already has an active writer",
            false,
        ),
        ("thread/resume", -32600, "thread a not found", false),
    ] {
        let error = anyhow::Error::new(RpcResponseError {
            method: method.into(),
            code: Some(code),
            message: text.into(),
        });
        assert_eq!(is_writer_conflict(&error, "a"), expected);
    }
}

#[test]
fn only_local_stdio_with_absolute_observed_home_can_scan_kernel_locks() {
    let mut status = BackendStatus::fake();
    status.codex_home = Some("/home/user/.codex".into());
    let target = ResolvedAppServerTarget::implicit_local(None);
    assert_eq!(
        local_home(&target, &status).is_some(),
        cfg!(target_os = "linux")
    );
    let remote = ResolvedAppServerTarget {
        name: "remote".into(),
        endpoint: ResolvedAppServerEndpoint::WebSocket {
            url: "ws://example.invalid".into(),
            auth_token: None,
        },
    };
    assert!(local_home(&remote, &status).is_none());
    status.codex_home = Some("relative".into());
    assert!(local_home(&target, &status).is_none());
}
