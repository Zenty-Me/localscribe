use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use localscribe_agent_ipc::{
    AgentErrorPayload, AgentEvent, AgentFrame, AgentHandler, AgentRequest, AgentRequestEnvelope,
    ClientVerifyOptions, call_pipe, data_dir_hash, exit_code_for_error, normalize_data_dir,
    pipe_name, portable_root, resolve_data_dir_with, start_server,
};
use serde_json::json;
use tempfile::TempDir;

fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<PathBuf> {
    let map: HashMap<String, Option<PathBuf>> = pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), Some(PathBuf::from(v))))
        .collect();
    move |key: &str| map.get(key).cloned().flatten()
}

#[test]
fn paths_portable_detection_matrix() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();

    let exe_app = root.join("app");
    std::fs::create_dir_all(&exe_app).unwrap();
    assert_eq!(portable_root(Some(&exe_app), false), None);
    std::fs::write(root.join("LocalScribe.vbs"), "wscript").unwrap();
    assert_eq!(portable_root(Some(&exe_app), false), Some(root.to_path_buf()));

    let tmp2 = TempDir::new().unwrap();
    let root2 = tmp2.path();
    let exe_upper = root2.join("APP");
    std::fs::create_dir_all(root2.join("data")).unwrap();
    assert_eq!(portable_root(Some(&exe_upper), false), None);
    std::fs::create_dir_all(root2.join("models")).unwrap();
    std::fs::create_dir_all(&exe_upper).unwrap();
    assert_eq!(portable_root(Some(&exe_upper), false), Some(root2.to_path_buf()));

    let normal = root.join("normal_bin");
    std::fs::create_dir_all(normal.join("data")).unwrap();
    std::fs::create_dir_all(normal.join("models")).unwrap();
    assert_eq!(portable_root(Some(&normal), false), None);
    assert_eq!(
        portable_root(Some(&normal), true),
        Some(normal.clone())
    );
}

#[test]
fn paths_resolve_data_dir_matrix() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path();
    let default_root = root.join("default");
    let cwd = root.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let exe_app = root.join("APP");
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::create_dir_all(root.join("models")).unwrap();
    std::fs::create_dir_all(&exe_app).unwrap();

    let (dir, portable) = resolve_data_dir_with(
        &default_root,
        Some(&exe_app),
        Some(&cwd),
        false,
        |_| None,
    );
    assert!(portable);
    assert_eq!(dir, root.join("data"));

    let (dir, portable) = resolve_data_dir_with(
        &default_root,
        Some(&cwd),
        Some(&cwd),
        false,
        |_| None,
    );
    assert!(!portable);
    assert_eq!(dir, default_root.join("data"));

    let (dir, _) = resolve_data_dir_with(
        &default_root,
        Some(&exe_app),
        Some(&cwd),
        true,
        |key| match key {
            "LOCALSCRIBE_DATA_DIR" => Some(PathBuf::from("relative/数据 目录")),
            _ => None,
        },
    );
    assert_eq!(dir, cwd.join("relative/数据 目录"));

    let (dir, _) = resolve_data_dir_with(
        &default_root,
        Some(&exe_app),
        Some(&cwd),
        false,
        |key| match key {
            "LOCALSCRIBE_DATA_DIR" => Some(PathBuf::from("")),
            _ => None,
        },
    );
    assert_eq!(dir, root.join("data"));

    let absolute = root.join("absolute");
    let (dir, _) = resolve_data_dir_with(
        &default_root,
        Some(&exe_app),
        Some(&cwd),
        false,
        |key| match key {
            "LOCALSCRIBE_DATA_DIR" => Some(absolute.clone()),
            _ => None,
        },
    );
    assert_eq!(dir, absolute);

    let _ = env_map(&[]);
}

#[test]
fn paths_normalization_and_hash_are_stable() {
    let missing = PathBuf::from(r"C:\不存在的目录\LocalScribe");
    let existing = PathBuf::from(r"c:/不存在的目录/LocalScribe/");
    assert_eq!(normalize_data_dir(&missing), normalize_data_dir(&existing));
    assert_eq!(data_dir_hash(&missing), data_dir_hash(&existing));
    let spaced_a = PathBuf::from(r"D:\中文 空格\dir");
    let spaced_b = PathBuf::from(r"d:/中文 空格/dir/");
    assert_eq!(data_dir_hash(&spaced_a), data_dir_hash(&spaced_b));
    assert_ne!(data_dir_hash(&missing), data_dir_hash(&spaced_a));
}

#[test]
fn protocol_validation_and_exit_codes() {
    let err = AgentRequestEnvelope::parse_json_line(
        r#"{"v":2,"request_id":"r1","op":"status"}"#,
    )
    .unwrap_err();
    assert_eq!(err.0.as_deref(), Some("r1"));
    assert_eq!(err.1.code, "version_mismatch");

    let err = AgentRequestEnvelope::parse_json_line(
        r#"{"v":1,"request_id":"r2","op":"status","extra":true}"#,
    )
    .unwrap_err();
    assert_eq!(err.1.code, "protocol_error");

    let err = AgentRequestEnvelope::parse_json_line(
        r#"{"v":1,"request_id":"r3","op":"session_list","args":{"query":null,"bogus":1}}"#,
    )
    .unwrap_err();
    assert_eq!(err.1.code, "invalid_argument");

    let env = AgentRequestEnvelope::parse_json_line(
        r#"{"v":1,"request_id":"r4","op":"session_get","args":{"session_id":"s","as_of_seq":"42"}}"#,
    )
    .unwrap();
    match env.request {
        AgentRequest::SessionGet { as_of_seq, .. } => assert_eq!(as_of_seq, Some(42)),
        other => panic!("unexpected request: {other:?}"),
    }

    assert_eq!(exit_code_for_error("invalid_argument"), 2);
    assert_eq!(exit_code_for_error("daemon_not_running"), 3);
    assert_eq!(exit_code_for_error("not_found"), 4);
    assert_eq!(exit_code_for_error("export_target_exists"), 5);
    assert_eq!(exit_code_for_error("timeout"), 6);
    assert_eq!(exit_code_for_error("cancelled"), 7);
    assert_eq!(exit_code_for_error("conflict"), 5);
    assert_eq!(exit_code_for_error("something_else"), 1);
}

#[cfg(windows)]
fn test_server(
    dir: &Path,
    handler: AgentHandler,
) -> localscribe_agent_ipc::PipeServerHandle {
    let handle = start_server(dir, handler).unwrap();
    assert!(handle
        .pipe_name()
        .starts_with("\\\\.\\pipe\\LocalScribe."));
    handle
}

#[cfg(windows)]
fn expected_self() -> ClientVerifyOptions {
    ClientVerifyOptions {
        expected_server_exe: Some(std::env::current_exe().unwrap()),
    }
}

#[cfg(windows)]
#[test]
fn pipe_round_trip_and_verification() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("data 中文");
    let handler: AgentHandler = Arc::new(|envelope, _responder| {
        assert_eq!(envelope.request_id, "req-1");
        Ok(json!({"accepted": true}))
    });
    let mut server = test_server(&dir, handler);

    let envelope = AgentRequestEnvelope::new("req-1", AgentRequest::Status);
    let value = call_pipe(&dir, &envelope, &expected_self(), |_| {}).unwrap();
    assert_eq!(value, json!({"accepted": true}));

    let wrong = ClientVerifyOptions {
        expected_server_exe: Some(PathBuf::from(r"C:\definitely\not\localscribe-desktop.exe")),
    };
    let err = call_pipe(&dir, &envelope, &wrong, |_| {}).unwrap_err();
    assert_eq!(err.code, "identity_mismatch");

    let name = pipe_name(&dir).unwrap();
    assert_eq!(name, server.pipe_name());
    server.shutdown();

    let started = Instant::now();
    loop {
        match OpenOptions::new().read(true).write(true).open(&name) {
            Ok(_) => {
                if started.elapsed() > Duration::from_secs(3) {
                    panic!("pipe still open after shutdown");
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => break,
        }
    }
}

#[cfg(windows)]
#[test]
fn pipe_streams_events_then_terminal() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let handler: AgentHandler = Arc::new(|envelope, responder| {
        for i in 0..3 {
            assert!(responder.try_send_event(AgentEvent::Progress {
                job_id: "job-1".to_string(),
                stage: "working".to_string(),
                message: format!("step {i}"),
                percent: Some(i as u8),
            }));
        }
        assert!(responder.try_send_event(AgentEvent::Progress {
            job_id: "job-1".to_string(),
            stage: "done".to_string(),
            message: "done".to_string(),
            percent: Some(100),
        }));
        Ok(json!({"id": envelope.request_id}))
    });
    let mut server = test_server(&dir, handler);

    let mut seen = Vec::new();
    let envelope = AgentRequestEnvelope::new("stream-1", AgentRequest::RecordWatch {
        session_id: "s1".to_string(),
    });
    let value = call_pipe(&dir, &envelope, &expected_self(), |event| seen.push(event)).unwrap();
    assert_eq!(value, json!({"id": "stream-1"}));
    assert_eq!(seen.len(), 4);
    assert!(matches!(seen[0], AgentEvent::Progress { .. }));

    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_rejects_oversized_request() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let handler: AgentHandler = Arc::new(|_, _| Ok(json!({"unexpected": true})));
    let mut server = test_server(&dir, handler);
    let name = pipe_name(&dir).unwrap();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    let oversized = vec![b'a'; 64 * 1024 + 1];
    let _ = file.write_all(&oversized);
    let _ = file.flush();
    let mut reader = BufReader::new(&file);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let frame: AgentFrame = serde_json::from_str(line.trim()).unwrap();
    match frame {
        AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "protocol_error");
        }
        other => panic!("unexpected frame: {other:?}"),
    }
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_rejects_oversized_response() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let handler: AgentHandler = Arc::new(|_, _| {
        Ok(json!({"blob": "x".repeat(17 * 1024 * 1024)}))
    });
    let mut server = test_server(&dir, handler);
    let envelope = AgentRequestEnvelope::new("big-1", AgentRequest::Status);
    let err = call_pipe(&dir, &envelope, &expected_self(), |_| {}).unwrap_err();
    assert_eq!(err.code, "protocol_error");
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_server_early_disconnect_is_outcome_unknown() {
    use tokio::io::AsyncReadExt;

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let name = pipe_name(&dir).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let server_barrier = barrier.clone();
    let server_name = name.clone();
    let server_thread = thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut server = tokio::net::windows::named_pipe::ServerOptions::new()
                .first_pipe_instance(true)
                .create(&server_name)
                .unwrap();
            server_barrier.wait();
            server.connect().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = server.read(&mut buf).await;
            drop(server);
        });
    });
    barrier.wait();

    let envelope = AgentRequestEnvelope::new("early-1", AgentRequest::Status);
    let err = call_pipe(&dir, &envelope, &expected_self(), |_| {}).unwrap_err();
    assert_eq!(err.code, "outcome_unknown");
    assert!(err.outcome_unknown);
    assert_eq!(
        err.message,
        "连接在收到最终结果前断开，请先查询 status 确认状态"
    );
    server_thread.join().unwrap();
}

#[cfg(windows)]
#[test]
fn pipe_client_disconnect_cancels_handler() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let observed = Arc::new(AtomicBool::new(false));
    let entered = Arc::new(Barrier::new(2));
    let observed_in_handler = observed.clone();
    let entered_in_handler = entered.clone();
    let handler: AgentHandler = Arc::new(move |_envelope, responder| {
        entered_in_handler.wait();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if responder.is_cancelled() {
                observed_in_handler.store(true, Ordering::SeqCst);
                return Ok(json!({"cancelled": true}));
            }
            thread::sleep(Duration::from_millis(10));
        }
        Ok(json!({"cancelled": false}))
    });
    let mut server = test_server(&dir, handler);
    let name = pipe_name(&dir).unwrap();

    let envelope = AgentRequestEnvelope::new("cancel-1", AgentRequest::Status);
    let request_line = envelope.to_json_line().unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    file.write_all(request_line.as_bytes()).unwrap();
    file.flush().unwrap();
    entered.wait();
    drop(file);

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !observed.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(20));
    }
    assert!(observed.load(Ordering::SeqCst), "handler was not cancelled");
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_concurrency_limit_returns_busy() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    let active = Arc::new(AtomicUsize::new(0));
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let active_in_handler = active.clone();
    let gate_in_handler = gate.clone();
    let handler: AgentHandler = Arc::new(move |_envelope, _responder| {
        active_in_handler.fetch_add(1, Ordering::SeqCst);
        let (lock, cvar) = &*gate_in_handler;
        let mut released = lock.lock().unwrap();
        while !*released {
            released = cvar.wait(released).unwrap();
        }
        Ok(json!({"ok": true}))
    });
    let mut server = test_server(&dir, handler);

    let mut threads = Vec::new();
    for i in 0..localscribe_agent_ipc::MAX_CONCURRENT_CONNS {
        let dir = dir.clone();
        threads.push(thread::spawn(move || {
            let envelope = AgentRequestEnvelope::new(
                format!("conc-{i}"),
                AgentRequest::Status,
            );
            call_pipe(&dir, &envelope, &expected_self(), |_| {})
        }));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline
        && active.load(Ordering::SeqCst) < localscribe_agent_ipc::MAX_CONCURRENT_CONNS
    {
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        active.load(Ordering::SeqCst),
        localscribe_agent_ipc::MAX_CONCURRENT_CONNS
    );

    let name = pipe_name(&dir).unwrap();
    let envelope = AgentRequestEnvelope::new("busy-1", AgentRequest::Status);
    let line = envelope.to_json_line().unwrap();
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    let _ = file.write_all(line.as_bytes());
    let _ = file.flush();
    let mut reader = BufReader::new(&file);
    let mut response = String::new();
    reader.read_line(&mut response).unwrap();
    let frame: AgentFrame = serde_json::from_str(response.trim()).unwrap();
    match frame {
        AgentFrame::Error { error, .. } => assert_eq!(error.code, "busy"),
        other => panic!("unexpected busy frame: {other:?}"),
    }

    {
        let (lock, cvar) = &*gate;
        let mut released = lock.lock().unwrap();
        *released = true;
        cvar.notify_all();
    }
    for thread in threads {
        let result = thread.join().unwrap();
        assert!(result.is_ok(), "concurrent request failed: {result:?}");
    }
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_request_parse_errors_return_error_frame() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let handler: AgentHandler = Arc::new(|_, _| Ok(json!({"unexpected": true})));
    let mut server = test_server(&dir, handler);
    let name = pipe_name(&dir).unwrap();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&name)
        .unwrap();
    writeln!(file, "{{\"v\":99,\"request_id\":\"old\",\"op\":\"status\"}}").unwrap();
    file.flush().unwrap();
    let mut reader = BufReader::new(&file);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let frame: AgentFrame = serde_json::from_str(line.trim()).unwrap();
    match frame {
        AgentFrame::Error { request_id, error, .. } => {
            assert_eq!(request_id, "old");
            assert_eq!(error.code, "version_mismatch");
        }
        other => panic!("unexpected frame: {other:?}"),
    }
    server.shutdown();
}

#[test]
fn missing_pipe_maps_to_daemon_not_running() {
    if cfg!(windows) {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("no-daemon");
        let envelope = AgentRequestEnvelope::new("missing-1", AgentRequest::Status);
        let options = ClientVerifyOptions {
            expected_server_exe: Some(PathBuf::from(r"C:\Windows\System32\notepad.exe")),
        };
        let err = call_pipe(&dir, &envelope, &options, |_| {}).unwrap_err();
        assert_eq!(err.code, "daemon_not_running");
    }
}

#[allow(dead_code)]
fn _unused(_: AgentErrorPayload) {}

#[cfg(windows)]
#[test]
fn call_pipe_with_deadline_stops_on_closed_stdout_and_cancels_handler() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancelled_in_handler = cancelled.clone();
    let handler: AgentHandler = Arc::new(move |_envelope, responder| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !responder.is_cancelled() {
            let _ = responder.try_send_critical_event(AgentEvent::Progress {
                job_id: "job".to_string(),
                stage: "working".to_string(),
                message: "tick".to_string(),
                percent: None,
            });
            thread::sleep(Duration::from_millis(10));
        }
        if responder.is_cancelled() {
            cancelled_in_handler.store(true, Ordering::SeqCst);
        }
        Ok(json!({"late": true}))
    });
    let mut server = test_server(&dir, handler);
    let envelope = AgentRequestEnvelope::new(
        "closed-stdout",
        AgentRequest::RecordWatch {
            session_id: "s1".to_string(),
        },
    );
    let started = Instant::now();
    let err = localscribe_agent_ipc::call_pipe_with_deadline(
        &dir,
        &envelope,
        &expected_self(),
        None,
        |_event| false,
    )
    .unwrap_err();
    assert_eq!(err.code, "broken_pipe");
    assert_eq!(err.stage, "cli");
    assert_eq!(err.message, "stdout closed");
    assert!(started.elapsed() < Duration::from_secs(1));

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !cancelled.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cancelled.load(Ordering::SeqCst), "handler was not cancelled");
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn call_pipe_with_deadline_times_out_and_cancels_handler() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let cancelled = Arc::new(AtomicBool::new(false));
    let cancelled_in_handler = cancelled.clone();
    let handler: AgentHandler = Arc::new(move |_envelope, responder| {
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !responder.is_cancelled() {
            thread::sleep(Duration::from_millis(10));
        }
        if responder.is_cancelled() {
            cancelled_in_handler.store(true, Ordering::SeqCst);
        }
        Ok(json!({"late": true}))
    });
    let mut server = test_server(&dir, handler);
    let envelope = AgentRequestEnvelope::new("deadline-1", AgentRequest::Status);
    let started = Instant::now();
    let deadline = Instant::now() + Duration::from_millis(150);
    let err = localscribe_agent_ipc::call_pipe_with_deadline(
        &dir,
        &envelope,
        &expected_self(),
        Some(deadline),
        |_event| true,
    )
    .unwrap_err();
    assert_eq!(err.code, "timeout");
    assert_eq!(err.stage, "ipc");
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(100), "returned too early: {elapsed:?}");
    assert!(elapsed < Duration::from_secs(1), "returned too late: {elapsed:?}");

    let wait_until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_until && !cancelled.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cancelled.load(Ordering::SeqCst), "handler was not cancelled");
    server.shutdown();
}

#[cfg(windows)]
#[test]
fn pipe_server_shutdown_cancels_in_flight_handler() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().to_path_buf();
    let cancelled = Arc::new(AtomicBool::new(false));
    let started = Arc::new(AtomicBool::new(false));
    let cancelled_in_handler = cancelled.clone();
    let started_in_handler = started.clone();
    let handler: AgentHandler = Arc::new(move |_envelope, responder| {
        started_in_handler.store(true, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && !responder.is_cancelled() {
            thread::sleep(Duration::from_millis(10));
        }
        if responder.is_cancelled() {
            cancelled_in_handler.store(true, Ordering::SeqCst);
        }
        Ok(json!({"late": true}))
    });
    let mut server = test_server(&dir, handler);
    let dir_for_client = dir.clone();
    let client = thread::spawn(move || {
        let envelope = AgentRequestEnvelope::new("shutdown-1", AgentRequest::Status);
        localscribe_agent_ipc::call_pipe(&dir_for_client, &envelope, &expected_self(), |_| {})
    });
    let wait_started = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_started && !started.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(started.load(Ordering::SeqCst), "handler did not start");
    server.shutdown();
    let wait_until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < wait_until && !cancelled.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cancelled.load(Ordering::SeqCst), "handler was not cancelled on shutdown");
    let _ = client.join();
}

#[cfg(windows)]
#[test]
fn pipe_server_write_timeout_disconnects_and_releases_permit() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path();
    let handler: AgentHandler = Arc::new(|envelope, _responder| {
        if envelope.request_id.starts_with("block-") {
            Ok(json!({"blob": "x".repeat(1024 * 1024)}))
        } else {
            Ok(json!({"ok": true}))
        }
    });
    let mut server = test_server(&dir, handler);
    let name = pipe_name(&dir).unwrap();
    let mut files = Vec::new();
    for i in 0..localscribe_agent_ipc::MAX_CONCURRENT_CONNS {
        let mut file = loop {
            match OpenOptions::new().read(true).write(true).open(&name) {
                Ok(file) => break file,
                Err(err) if err.raw_os_error() == Some(231) => {
                    thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!("failed to open pipe: {err:?}"),
            }
        };
        let envelope = AgentRequestEnvelope::new(format!("block-{i}"), AgentRequest::Status);
        file.write_all(envelope.to_json_line().unwrap().as_bytes())
            .unwrap();
        file.flush().unwrap();
        files.push(file);
    }

    thread::sleep(localscribe_agent_ipc::IO_TIMEOUT + Duration::from_millis(800));

    let mut reader = BufReader::new(&files[0]);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => {}
        Ok(_) => assert!(
            serde_json::from_str::<AgentFrame>(line.trim()).is_err(),
            "disconnected client should not receive a complete frame"
        ),
    }

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut last_error = None;
    loop {
        let envelope = AgentRequestEnvelope::new("after", AgentRequest::Status);
        match call_pipe(&dir, &envelope, &expected_self(), |_| {}) {
            Ok(value) => {
                assert_eq!(value, json!({"ok": true}));
                break;
            }
            Err(error) if error.code == "busy" && Instant::now() < deadline => {
                last_error = Some(error);
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("permit was not released: {error:?}"),
        }
    }
    let _ = last_error;
    server.shutdown();
}
