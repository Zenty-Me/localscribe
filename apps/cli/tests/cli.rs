use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tempfile::TempDir;

fn cli_exe() -> &'static str {
    env!("CARGO_BIN_EXE_localscribe")
}

fn stub_exe() -> &'static str {
    env!("CARGO_BIN_EXE_localscribe_test_stub")
}

#[cfg(not(debug_assertions))]
fn test_exe() -> PathBuf {
    std::env::current_exe().unwrap()
}

fn setup_bin(tmp: &TempDir) -> PathBuf {
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    fs::copy(cli_exe(), bin_dir.join("localscribe.exe")).unwrap();
    fs::copy(stub_exe(), bin_dir.join("localscribe-desktop.exe")).unwrap();
    bin_dir
}

fn run_cli(dir: &Path, args: &[&str]) -> Output {
    Command::new(cli_exe())
        .args(args)
        .env("LOCALSCRIBE_DATA_DIR", dir)
        .env_remove("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE")
        .output()
        .unwrap()
}

fn run_cli_at(bin_dir: &Path, dir: &Path, args: &[&str]) -> Output {
    Command::new(bin_dir.join("localscribe.exe"))
        .args(args)
        .env("LOCALSCRIBE_DATA_DIR", dir)
        .env_remove("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE")
        .output()
        .unwrap()
}

struct FakeServer {
    child: Child,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spawn_fake_server(
    bin_dir: &Path,
    data_dir: &Path,
    mode: &str,
    state_file: Option<&Path>,
) -> FakeServer {
    let mut cmd = Command::new(bin_dir.join("localscribe-desktop.exe"));
    cmd.env("LOCALSCRIBE_CLI_TEST_FAKE_MODE", mode)
        .env("LOCALSCRIBE_CLI_TEST_FAKE_DATA_DIR", data_dir)
        .env("LOCALSCRIBE_CLI_TEST_FAKE_LIFETIME_MS", "60000")
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(path) = state_file {
        cmd.env("LOCALSCRIBE_CLI_TEST_FAKE_STATE_FILE", path);
    }
    let mut child = cmd.spawn().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "fake server exited before ready");
        if line.contains("LOCALSCRIBE_CLI_TEST_FAKE_READY") {
            break;
        }
    }
    FakeServer { child }
}

fn parse_frames(output: &Output) -> Vec<(String, localscribe_agent_ipc::AgentFrame)> {
    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let value: Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("invalid JSON line {line:?}: {e}"));
            let frame: localscribe_agent_ipc::AgentFrame = serde_json::from_value(value.clone())
                .unwrap_or_else(|e| panic!("invalid AgentFrame {value}: {e}"));
            (line.to_string(), frame)
        })
        .collect()
}

#[test]
fn help_and_version_exit_zero() {
    let out = Command::new(cli_exe()).arg("--help").output().unwrap();
    assert!(out.status.success(), "status: {:?}", out.status);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Usage"), "help text: {text}");
    assert!(text.contains("session") && text.contains("record") && text.contains("note"));

    let out = Command::new(cli_exe()).arg("--version").output().unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8(out.stdout).unwrap().trim().is_empty());

    let out = Command::new(cli_exe())
        .args(["note", "generate", "--help"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap().to_lowercase();
    assert!(text.contains("remote llm") && text.contains("cost"), "{text}");
    assert!(text.contains("tech_video") && text.contains("meeting") && text.contains("interview"));
}

#[test]
fn parse_error_is_json_on_stdout_with_exit_two() {
    let tmp = TempDir::new().unwrap();
    let out = run_cli(tmp.path(), &["definitely-not-a-command"]);
    assert_eq!(out.status.code(), Some(2));
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 1);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "invalid_argument")
        }
        other => panic!("expected error frame, got {other:?}"),
    }
}

#[test]
fn daemon_not_running_returns_three() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("no-daemon-data");
    let out = run_cli(&dir, &["status"]);
    assert_eq!(out.status.code(), Some(3));
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 1);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "daemon_not_running")
        }
        other => panic!("expected error frame, got {other:?}"),
    }
}

#[test]
fn single_frame_success_prints_one_result_frame() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let dir = tmp.path().join("data");
    let _server = spawn_fake_server(&bin_dir, &dir, "status", None);
    let out = run_cli_at(&bin_dir, &dir, &["status"]);
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 1);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Result { request_id, ok: true, data } => {
            assert!(!request_id.is_empty());
            assert_eq!(data["pid"], 1234);
        }
        other => panic!("expected result frame, got {other:?}"),
    }
}

#[test]
fn streaming_watch_emits_events_then_single_terminal_frame() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let dir = tmp.path().join("data");
    let _server = spawn_fake_server(&bin_dir, &dir, "watch", None);
    let out = run_cli_at(&bin_dir, &dir, &["record", "watch", "watch-session"]);
    assert_eq!(out.status.code(), Some(0));
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 4);
    let mut terminal = 0;
    let mut request_id: Option<String> = None;
    for (_, frame) in &frames {
        let rid = match frame {
            localscribe_agent_ipc::AgentFrame::Event { request_id, .. } => {
                assert_eq!(terminal, 0, "event after terminal frame");
                request_id.clone()
            }
            localscribe_agent_ipc::AgentFrame::Result { request_id, ok: true, .. } => {
                terminal += 1;
                request_id.clone()
            }
            localscribe_agent_ipc::AgentFrame::Error { .. } => panic!("unexpected error frame"),
            _ => panic!("unexpected terminal result"),
        };
        if let Some(first) = &request_id {
            assert_eq!(first, &rid, "frames must share request_id");
        } else {
            request_id = Some(rid);
        }
    }
    assert_eq!(terminal, 1);
}

#[test]
fn export_writes_atomically_and_never_overwrites() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let dir = tmp.path().join("data");
    let out_dir = tmp.path().join("exports");
    fs::create_dir_all(&out_dir).unwrap();
    let state_file = tmp.path().join("export-state.txt");
    let _server = spawn_fake_server(&bin_dir, &dir, "export", Some(&state_file));

    let target = out_dir.join("result.md");
    let target_str = target.to_string_lossy().to_string();
    let out = run_cli_at(
        &bin_dir,
        &dir,
        &[
            "session",
            "export",
            "sess-1",
            "--format",
            "markdown",
            "--out",
            &target_str,
            "--as-of",
            "42",
        ],
    );
    assert_eq!(out.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(fs::read_to_string(&target).unwrap(), "# Title\n\nhello\n");
    assert_eq!(fs::read_to_string(&state_file).unwrap(), "sess-1|Some(42)\n");
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 1);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Result { ok: true, data, .. } => {
            assert_eq!(data["path"], target.to_string_lossy().as_ref());
            assert_eq!(data["last_seq"], "42");
            assert_eq!(data["segment_count"], 3);
            assert!(data.get("content").is_none());
        }
        other => panic!("expected result frame, got {other:?}"),
    }
    let entries: Vec<_> = fs::read_dir(&out_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0], "result.md");

    fs::write(&target, "keep me").unwrap();
    let out = run_cli_at(
        &bin_dir,
        &dir,
        &[
            "session",
            "export",
            "sess-1",
            "--format",
            "markdown",
            "--out",
            &target_str,
        ],
    );
    assert_eq!(out.status.code(), Some(5));
    let frames = parse_frames(&out);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "export_target_exists")
        }
        other => panic!("expected error frame, got {other:?}"),
    }
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep me");
    assert_eq!(fs::read_to_string(&state_file).unwrap(), "sess-1|Some(42)\n");
}

#[test]
fn session_get_before_requires_as_of_locally() {
    let tmp = TempDir::new().unwrap();
    let out = run_cli(
        tmp.path(),
        &["session", "get", "sess-1", "--before", "cursor-1"],
    );
    assert_eq!(out.status.code(), Some(2));
    let frames = parse_frames(&out);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "invalid_argument")
        }
        other => panic!("expected error frame, got {other:?}"),
    }
}

#[test]
fn daemon_start_spawns_sibling_waits_for_ready_and_captures_stdio() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let data_dir = tmp.path().join("data");

    let started = Instant::now();
    let out = Command::new(bin_dir.join("localscribe.exe"))
        .arg("daemon")
        .arg("start")
        .env("LOCALSCRIBE_DATA_DIR", &data_dir)
        .env_remove("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE")
        .env("LOCALSCRIBE_CLI_TEST_FAKE_MODE", "daemon")
        .env("LOCALSCRIBE_CLI_TEST_FAKE_DELAY_MS", "300")
        .env("LOCALSCRIBE_CLI_TEST_FAKE_LIFETIME_MS", "800")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(started.elapsed() >= Duration::from_millis(250));
    let stdout = String::from_utf8(out.stdout.clone()).unwrap();
    assert!(!stdout.contains("LOCALSCRIBE_CLI_TEST_STUB_STDOUT_SENTINEL"));
    let frames = parse_frames(&out);
    assert_eq!(frames.len(), 1);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Result { ok: true, data, .. } => {
            assert!(data["pid"].as_u64().unwrap_or(0) > 0);
            assert_eq!(data["data_dir"], data_dir.to_string_lossy().as_ref());
            assert_eq!(data["portable"], false);
        }
        other => panic!("expected result frame, got {other:?}"),
    }
    std::thread::sleep(Duration::from_millis(900));
}

#[test]
fn daemon_start_first_status_probe_obeys_deadline() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let data_dir = tmp.path().join("data");
    let _server = spawn_fake_server(&bin_dir, &data_dir, "hang", None);
    let started = Instant::now();
    let out = run_cli_at(&bin_dir, &data_dir, &["daemon", "start"]);
    assert_eq!(out.status.code(), Some(6), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(started.elapsed() < Duration::from_secs(30));
    let frames = parse_frames(&out);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "timeout");
        }
        other => panic!("expected timeout error frame, got {other:?}"),
    }
}

#[test]
fn closed_stdout_cancels_streaming_watch_and_exits_nonzero() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let data_dir = tmp.path().join("data");
    let state_file = tmp.path().join("watch-state.txt");
    let _server = spawn_fake_server(&bin_dir, &data_dir, "watch_until_cancel", Some(&state_file));

    let mut child = Command::new(bin_dir.join("localscribe.exe"))
        .args(["record", "watch", "s"])
        .env("LOCALSCRIBE_DATA_DIR", &data_dir)
        .env_remove("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    drop(child.stdout.take());

    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("CLI did not exit after stdout closed");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success());

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut cancelled = false;
    while Instant::now() < deadline {
        if fs::read_to_string(&state_file).map(|s| s.contains("cancelled")).unwrap_or(false) {
            cancelled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cancelled, "server handler was not cancelled");
}

#[test]
fn closed_stdout_while_watch_silent_cancels_and_exits_nonzero() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = setup_bin(&tmp);
    let data_dir = tmp.path().join("data");
    let state_file = tmp.path().join("watch-silent-state.txt");
    let _server = spawn_fake_server(&bin_dir, &data_dir, "watch_silent", Some(&state_file));

    let mut child = Command::new(bin_dir.join("localscribe.exe"))
        .args(["record", "watch", "watch-session"])
        .env("LOCALSCRIBE_DATA_DIR", &data_dir)
        .env_remove("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let frame: localscribe_agent_ipc::AgentFrame = serde_json::from_str(line.trim()).unwrap();
    match frame {
        localscribe_agent_ipc::AgentFrame::Event {
            event: localscribe_agent_ipc::AgentEvent::WatchAck { .. },
            ..
        } => {}
        other => panic!("expected WatchAck frame, got {other:?}"),
    }
    drop(reader);

    let deadline = Instant::now() + Duration::from_millis(1500);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("CLI did not exit within 1.5s after stdout closed");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success(), "CLI must exit non-zero after stdout closed");

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut cancelled = false;
    while Instant::now() < deadline {
        if fs::read_to_string(&state_file)
            .map(|s| s.contains("cancelled"))
            .unwrap_or(false)
        {
            cancelled = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(cancelled, "server handler was not cancelled");
}

#[cfg(not(debug_assertions))]
#[test]
fn release_ignores_expected_server_exe_env_override() {
    let tmp = TempDir::new().unwrap();
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let cli_path = bin_dir.join("localscribe.exe");
    fs::copy(cli_exe(), &cli_path).unwrap();
    let data_dir = tmp.path().join("data");
    let handler: localscribe_agent_ipc::AgentHandler = std::sync::Arc::new(|envelope, _responder| match envelope.request {
        localscribe_agent_ipc::AgentRequest::Status => Ok(serde_json::json!({"pid": 1})),
        other => Err(localscribe_agent_ipc::AgentErrorPayload::new(
            "invalid_argument",
            "test",
            format!("unexpected request: {other:?}"),
        )),
    });
    let mut server = localscribe_agent_ipc::start_server(&data_dir, handler).unwrap();
    let out = Command::new(&cli_path)
        .arg("status")
        .env("LOCALSCRIBE_DATA_DIR", &data_dir)
        .env("LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE", test_exe())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let frames = parse_frames(&out);
    match &frames[0].1 {
        localscribe_agent_ipc::AgentFrame::Error { error, .. } => {
            assert_eq!(error.code, "identity_mismatch");
        }
        other => panic!("expected identity_mismatch frame, got {other:?}"),
    }
    server.shutdown();
}
