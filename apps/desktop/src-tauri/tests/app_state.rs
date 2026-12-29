use localscribe_desktop_lib::paths::{resolve_runtime_dir, AppPaths};
use localscribe_desktop_lib::state::AppState;
use std::sync::Arc;

use localscribe_agent_ipc::{
    AgentErrorPayload, AgentRequest, AgentRequestEnvelope, AgentResponder,
};
use localscribe_desktop_lib::agent::dispatch_request;
use localscribe_protocol::{
    ErrorCode, ExportFormat, InferenceBackend, Precision, SnapshotQuery, StorageHandle, WriteOp,
};

fn responder() -> AgentResponder {
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    AgentResponder::new(
        "req-test".into(),
        tx,
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    )
}

fn dispatch(
    state: &Arc<AppState>,
    request: AgentRequest,
) -> Result<serde_json::Value, AgentErrorPayload> {
    dispatch_request(
        None,
        state,
        AgentRequestEnvelope::new("req-test", request),
        responder(),
    )
}

fn app_paths(temp: &tempfile::TempDir) -> AppPaths {
    AppPaths {
        data_dir: temp.path().join("data"),
        models_dir: temp.path().join("models"),
        runtime_dir: temp.path().join("missing-runtime"),
        webview2_dir: temp.path().join("webview2"),
        portable: false,
    }
}

#[test]
fn app_state_starts_with_missing_runtime_and_serves_history() {
    let temp = tempfile::tempdir().expect("tempdir");
    let missing_runtime = temp.path().join("does-not-exist-runtime");
    let paths = AppPaths {
        data_dir: temp.path().join("data"),
        models_dir: temp.path().join("models"),
        runtime_dir: missing_runtime.clone(),
        webview2_dir: temp.path().join("webview2"),
        portable: false,
    };

    let app = AppState::new(paths).expect("AppState must initialize without runtime files");

    let runtime = app.controller.runtime_status();
    assert!(!runtime.ready);
    assert_eq!(runtime.runtime_dir, missing_runtime.to_string_lossy());
    assert!(runtime.error.is_some());

    let models = app.models.list_models().expect("catalog works without runtime");
    assert!(!models.is_empty());
    assert!(models.iter().all(|model| {
        model
            .variants
            .iter()
            .all(|variant| !variant.installed && !variant.active)
    }));

    let empty_page = app.controller.list_sessions(None, 50).expect("list sessions");
    assert!(empty_page.sessions.is_empty());

    let created = app
        .storage
        .write(WriteOp::CreateSession {
            op_id: "op-create-1".into(),
            session_id: "session-1".into(),
            title: "History without runtime".into(),
            model_id: "paraformer-zh".into(),
            model_version: "1.0.0".into(),
            precision: Precision::Int8,
            backend: InferenceBackend::Cpu,
        })
        .expect("create session");
    assert_eq!(created.session_id, "session-1");

    let page = app.controller.list_sessions(None, 50).expect("list sessions after create");
    assert_eq!(page.sessions.len(), 1);
    assert_eq!(page.sessions[0].id, "session-1");
    assert_eq!(page.sessions[0].title, "History without runtime");
    assert_eq!(page.sessions[0].status, localscribe_protocol::SessionStatus::Loading);

    let snapshot = app
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: "session-1".into(),
            before_cursor: None,
            limit: 50,
            as_of_seq: None,
        })
        .expect("snapshot works without runtime");
    assert_eq!(snapshot.session.id, "session-1");
    assert!(snapshot.segments.is_empty());

    let changes = app
        .controller
        .get_changes("session-1", 0, 50)
        .expect("changes work without runtime");
    assert!(!changes.is_empty());
}

#[test]
fn agent_dispatch_reports_jobs_and_enforces_admission() {
    let temp = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(AppState::new(app_paths(&temp)).expect("AppState"));
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let guard = state
        .register_ai_job("job-1".into(), "agent", Some("s1".into()), cancel)
        .expect("register job");

    let status = dispatch(&state, AgentRequest::Status).expect("status");
    assert_eq!(status["window_open"], false);
    assert_eq!(status["closing"], false);
    assert_eq!(status["active_jobs"][0]["job_id"], "job-1");
    assert_eq!(status["active_jobs"][0]["kind"], "ai_note");
    assert_eq!(status["active_jobs"][0]["source"], "agent");
    assert_eq!(status["active_jobs"][0]["session_id"], "s1");

    let quit = dispatch(&state, AgentRequest::DaemonQuit).unwrap_err();
    assert_eq!(quit.code, "busy");
    let second = match state.register_ai_job(
        "job-2".into(),
        "gui",
        Some("s2".into()),
        Arc::new(std::sync::atomic::AtomicBool::new(false)),
    ) {
        Ok(_) => panic!("second AI job must be rejected"),
        Err(err) => err,
    };
    assert_eq!(second.code, localscribe_protocol::ErrorCode::Conflict);
    drop(guard);
    assert!(state.background_jobs_summary().is_empty());

    state
        .closing_in_progress
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let err = dispatch(
        &state,
        AgentRequest::RecordStart {
            device: None,
            title: None,
        },
    )
    .unwrap_err();
    assert_eq!(err.code, "invalid_state");
}

#[test]
fn agent_dispatch_validates_video_urls_without_network() {
    let temp = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(AppState::new(app_paths(&temp)).expect("AppState"));
    for url in [
        "http://www.youtube.com/watch?v=x",
        "https://localhost/video",
        "https://127.0.0.1/video",
        "https://user@www.youtube.com/watch?v=x",
        "https://www.youtube.com:8443/watch?v=x",
    ] {
        let err = dispatch(
            &state,
            AgentRequest::VideoImport {
                url: url.into(),
                stream: false,
            },
        )
        .unwrap_err();
        assert_eq!(err.code, "invalid_argument", "url {url}");
    }
    assert!(state.background_jobs_summary().is_empty());
}

#[test]
fn agent_dispatch_exports_session_without_filesystem() {
    let temp = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(AppState::new(app_paths(&temp)).expect("AppState"));
    state
        .storage
        .write(WriteOp::CreateSession {
            op_id: "op-create-1".into(),
            session_id: "session-1".into(),
            title: "Agent export".into(),
            model_id: "paraformer-zh".into(),
            model_version: "1.0.0".into(),
            precision: Precision::Int8,
            backend: InferenceBackend::Cpu,
        })
        .expect("create session");

    let exported = dispatch(
        &state,
        AgentRequest::SessionExport {
            session_id: "session-1".into(),
            format: ExportFormat::Markdown,
            as_of_seq: None,
        },
    )
    .expect("export");
    assert_eq!(exported["format"], "markdown");
    assert_eq!(exported["segment_count"], 0);
    assert!(exported["content"].as_str().unwrap().contains("Agent export"));

    let page = dispatch(
        &state,
        AgentRequest::SessionList {
            query: None,
            cursor: None,
            limit: Some(10),
        },
    )
    .expect("list");
    assert_eq!(page["sessions"][0]["id"], "session-1");

    let invalid = dispatch(
        &state,
        AgentRequest::SessionList {
            query: None,
            cursor: None,
            limit: Some(0),
        },
    )
    .unwrap_err();
    assert_eq!(invalid.code, "invalid_argument");

    let notes = dispatch(
        &state,
        AgentRequest::NoteGenerate {
            session_id: "session-1".into(),
            template: None,
            stream: false,
        },
    )
    .unwrap_err();
    assert_eq!(notes.code, "invalid_state");
}

#[test]
fn runtime_dir_resolution_prefers_env_then_resource_then_dev() {
    let temp = tempfile::tempdir().expect("tempdir");
    let env_dir = temp.path().join("env-runtime");
    let resource = temp.path().join("resources");
    let resource_runtime = resource.join("native").join("win-x64");
    let exe_dir = temp.path().join("bin");
    let cwd = temp.path().join("repo");

    assert_eq!(
        resolve_runtime_dir(
            Some(&env_dir),
            Some(&resource),
            Some(&exe_dir),
            Some(&cwd)
        ),
        env_dir
    );

    std::fs::create_dir_all(&resource_runtime).expect("create resource runtime");
    std::fs::write(resource_runtime.join("runtime-manifest.json"), "{}").expect("manifest");
    assert_eq!(
        resolve_runtime_dir(None, Some(&resource), Some(&exe_dir), Some(&cwd)),
        resource_runtime
    );

    let dev_runtime = cwd
        .join("apps")
        .join("desktop")
        .join("src-tauri")
        .join("resources")
        .join("native")
        .join("win-x64");
    std::fs::create_dir_all(&dev_runtime).expect("create dev runtime");
    std::fs::write(dev_runtime.join("sherpa-onnx-c-api.dll"), "dll").expect("dll");
    let outside = temp.path().join("outside");
    assert_eq!(
        resolve_runtime_dir(None, None, Some(&outside), Some(&cwd)),
        dev_runtime
    );
}

#[test]
fn second_daemon_quit_returns_busy_without_overwriting_pending_id() {
    let temp = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(AppState::new(app_paths(&temp)).expect("AppState"));
    *state.pending_agent_quit_id.lock() = Some("agent-quit-1".into());

    let err = dispatch(&state, AgentRequest::DaemonQuit).unwrap_err();
    assert_eq!(err.code, "busy");
    assert_eq!(err.message, "已有退出确认正在等待处理");
    assert_eq!(
        state.pending_agent_quit_id.lock().as_deref(),
        Some("agent-quit-1")
    );
}

#[test]
fn agent_quit_confirmations_are_one_time_and_preserve_closing_reservation() {
    use std::sync::atomic::Ordering;

    let temp = tempfile::tempdir().expect("tempdir");
    let state = Arc::new(AppState::new(app_paths(&temp)).expect("AppState"));

    // Two staggered quit confirmations: replacing the pending id invalidates
    // the older request.
    *state.pending_agent_quit_id.lock() = Some("agent-quit-1".into());
    *state.pending_agent_quit_id.lock() = Some("agent-quit-2".into());
    assert_ne!(
        state.pending_agent_quit_id.lock().as_deref(),
        Some("agent-quit-1")
    );
    assert_eq!(
        state.pending_agent_quit_id.lock().as_deref(),
        Some("agent-quit-2")
    );
    assert!(!state.closing_in_progress.load(Ordering::SeqCst));

    // The stale confirmation left admission open, so a third record request
    // still passes admission (it fails later only because no model is active).
    let record = dispatch(
        &state,
        AgentRequest::RecordStart {
            device: None,
            title: None,
        },
    )
    .expect_err("no active model");
    assert_eq!(record.code, "model_missing");
    assert!(!state.closing_in_progress.load(Ordering::SeqCst));

    // A failed reservation while a background job runs leaves closing free.
    let job = state
        .register_ai_job(
            "job-exit".into(),
            "gui",
            None,
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
        )
        .expect("register job");
    let busy = state.reserve_agent_quit().expect_err("job blocks exit");
    assert_eq!(busy.code, ErrorCode::Conflict);
    assert!(!state.closing_in_progress.load(Ordering::SeqCst));
    drop(job);

    // A failed reservation never clears a closing reservation held by another
    // flow, and reporting the failure leaves it untouched.
    state.closing_in_progress.store(true, Ordering::SeqCst);
    let err = state
        .reserve_agent_quit()
        .expect_err("closing is already reserved");
    assert_eq!(err.code, ErrorCode::InvalidState);
    assert!(state.closing_in_progress.load(Ordering::SeqCst));
    state.notify_exit_failed(None, "stale confirm".into(), 0);
    assert!(state.closing_in_progress.load(Ordering::SeqCst));

    state.release_closing_and_fail(None, "released".into(), 0);
    assert!(!state.closing_in_progress.load(Ordering::SeqCst));
}
