use super::*;
use crate::{
    app::{Action, reduce},
    app_server_target::ResolvedAppServerTarget,
    backend::{CodexBackend, FakeBackend},
    store::LocalStateV1,
    workref::WorkItem,
};

fn configured() -> AppState {
    let target = ResolvedAppServerTarget::implicit_local(None);
    let mut app = AppState::new(FakeBackend::scaled(3).snapshot().threads);
    app.configure_operator_target(&target);
    app.apply_local_state(&LocalStateV1::default());
    let mut status = crate::backend::BackendStatus::starting(target.status_source());
    status.connected = true;
    status.codex_home = Some("/home/test/.codex".into());
    app.backend_status = status;
    app.bind_operator_status();
    let mut ledger = WorkRefLedger::default();
    ledger
        .add_item(
            "BUG17".into(),
            WorkItem::new(
                "local-draft".into(),
                "robot".into(),
                "technical".into(),
                "BUG17".into(),
                None,
            )
            .unwrap(),
        )
        .unwrap();
    app.install_workrefs(Some(ledger.clone()));
    let (target_identity, codex_home) = app.workref_scope_identity().unwrap();
    for (index, alias) in ["soc", "mcu"].into_iter().enumerate() {
        let thread = &mut app.threads[index];
        thread.runtime = RuntimeStatus::Ready;
        thread.metadata.cwd = format!("/repo/{alias}");
        ledger
            .add_session(
                "BUG17",
                alias.into(),
                SessionRef {
                    target_identity: target_identity.clone(),
                    codex_home: codex_home.clone(),
                    thread_id: thread.id.0.clone(),
                    repository: thread.metadata.cwd.clone(),
                    role: "development".into(),
                },
            )
            .unwrap();
    }
    app.view = View::Thread(app.threads[0].id.clone());
    app.install_workrefs(Some(ledger));
    app
}

fn preview(app: &mut AppState) {
    reduce(app, Action::BeginHandoffDelivery);
    assert_eq!(app.input_mode, InputMode::HandoffDelivery);
    reduce(app, Action::InputText("BUG17 mcu inspect r3".into()));
    assert!(reduce(app, Action::CommitInput).is_empty());
}

#[test]
fn directed_handoff_requires_rendered_confirmation_and_durable_reservation() {
    let mut app = configured();
    preview(&mut app);
    reduce(&mut app, Action::InputText("SEND".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    app.set_handoff_preview_visible(true);
    let effects = reduce(&mut app, Action::CommitInput);
    let intent = effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::ReserveHandoff(intent) => Some(intent),
            _ => None,
        })
        .expect("reservation, not a native send");
    let mut ledger = app.workref_ledger.as_ref().clone();
    let index = intent.reserve(&mut ledger).unwrap();
    let effects = app.finish_handoff_reservation(intent.clone(), Ok((ledger, index)));
    let (thread, request_id) = effects
        .into_iter()
        .find_map(|effect| match effect {
            Effect::SubmitHandoff {
                thread_id,
                request_id,
                expected_cwd,
                text,
            } => {
                assert_eq!(expected_cwd, "/repo/mcu");
                assert_eq!(text, intent.message());
                Some((thread_id, request_id))
            }
            _ => None,
        })
        .expect("send after storage receipt");
    assert_eq!(thread, app.threads[1].id);
    assert!(
        app.finish_handoff_reservation(intent.clone(), Err("duplicate".into()))
            .is_empty()
    );
    assert!(
        app.handoff_native_receipt(&thread, request_id + 1, "wrong".into())
            .is_none()
    );
    assert!(matches!(
        app.handoff_native_receipt(&thread, request_id, "turn-a".into()),
        Some(Effect::RecordHandoff { .. })
    ));
}

#[test]
fn directed_handoff_fails_closed_on_busy_recipient_and_home_drift() {
    let mut app = configured();
    preview(&mut app);
    app.set_handoff_preview_visible(true);
    app.threads[1].runtime = RuntimeStatus::Working;
    reduce(&mut app, Action::InputText("SEND".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert_eq!(app.input_mode, InputMode::Normal);

    let mut app = configured();
    preview(&mut app);
    app.set_handoff_preview_visible(true);
    app.backend_status.codex_home = Some("/other/.codex".into());
    reduce(&mut app, Action::InputText("SEND".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
}

#[test]
fn resize_requires_fresh_full_preview_before_send() {
    let mut app = configured();
    preview(&mut app);
    app.set_handoff_preview_visible(true);
    reduce(&mut app, Action::InputText("SEND".into()));
    app.invalidate_handoff_preview();
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert_eq!(app.input_mode, InputMode::HandoffDelivery);
    assert!(app.workref_ledger.items["BUG17"].handoffs.is_empty());
    app.set_handoff_preview_visible(true);
    assert!(matches!(
        reduce(&mut app, Action::CommitInput).as_slice(),
        [Effect::ReserveHandoff(_)]
    ));
}

#[test]
fn pending_or_acknowledged_prompt_blocks_reservation_until_history() {
    let mut app = configured();
    preview(&mut app);
    app.set_handoff_preview_visible(true);
    let recipient = app.threads[1].id.clone();
    let ticket = app.prompt_submissions.begin(&recipient).unwrap();
    reduce(&mut app, Action::InputText("SEND".into()));
    assert!(reduce(&mut app, Action::CommitInput).is_empty());
    assert!(app.workref_ledger.items["BUG17"].handoffs.is_empty());
    reduce(
        &mut app,
        Action::PromptSubmitted {
            thread_id: recipient.clone(),
            request_id: ticket,
        },
    );
    assert!(
        app.handoff_recipient_cwd(&app.workref_ledger.items["BUG17"].sessions["mcu"])
            .is_none()
    );
    app.prompt_submissions.history_resolved(&recipient);
    assert!(
        app.handoff_recipient_cwd(&app.workref_ledger.items["BUG17"].sessions["mcu"])
            .is_some()
    );
}

#[test]
fn picker_shows_prepared_index_without_copying_summary_into_list() {
    let mut app = configured();
    let mut ledger = app.workref_ledger.as_ref().clone();
    ledger
        .prepare_handoff("BUG17", "soc".into(), "mcu".into(), "inspect r3".into())
        .unwrap();
    app.install_workrefs(Some(ledger));
    reduce(&mut app, Action::BeginHandoffDelivery);
    let lines = app.handoff_preview_lines().join("\n");
    assert!(lines.contains("BUG17 #0: soc -> mcu [prepared]"));
    assert!(!lines.contains("inspect r3"));
}
mod batch;
mod replies;
