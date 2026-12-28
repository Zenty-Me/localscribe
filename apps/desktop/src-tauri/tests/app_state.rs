use localscribe_desktop_lib::paths::{resolve_runtime_dir, AppPaths};
use localscribe_desktop_lib::state::AppState;
use localscribe_protocol::{
    InferenceBackend, Precision, SnapshotQuery, WriteOp,
};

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
