use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use localscribe_agent_ipc::{
    AgentErrorPayload, AgentEvent, AgentHandler, AgentRequest, start_server,
};
use serde_json::json;

fn state_append(line: &str) {
    if let Ok(path) = std::env::var("LOCALSCRIBE_CLI_TEST_FAKE_STATE_FILE") {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{line}").unwrap();
        file.flush().unwrap();
    }
}

fn main() {
    let mode = std::env::var("LOCALSCRIBE_CLI_TEST_FAKE_MODE").unwrap_or_else(|_| "status".into());
    let data_dir = std::env::var_os("LOCALSCRIBE_CLI_TEST_FAKE_DATA_DIR")
        .or_else(|| std::env::var_os("LOCALSCRIBE_DATA_DIR"))
        .map(PathBuf::from)
        .expect("fake desktop requires LOCALSCRIBE_DATA_DIR");
    fs::create_dir_all(&data_dir).unwrap();
    let delay_ms: u64 = std::env::var("LOCALSCRIBE_CLI_TEST_FAKE_DELAY_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let lifetime_ms: u64 = std::env::var("LOCALSCRIBE_CLI_TEST_FAKE_LIFETIME_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(60_000);

    println!("LOCALSCRIBE_CLI_TEST_STUB_STDOUT_SENTINEL");
    let _ = std::io::stdout().flush();
    if delay_ms > 0 {
        thread::sleep(Duration::from_millis(delay_ms));
    }

    let mode_handler = mode.clone();
    let data_dir_for_handler = data_dir.clone();
    let handler: AgentHandler = std::sync::Arc::new(move |envelope, responder| match mode_handler.as_str() {
        "hang" => {
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while std::time::Instant::now() < deadline && !responder.is_cancelled() {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(json!({"late": true}))
        }
        "watch_until_cancel" => {
            while !responder.is_cancelled() {
                if !responder.try_send_event(AgentEvent::Progress {
                    job_id: "job".into(),
                    stage: "watching".into(),
                    message: "tick".into(),
                    percent: None,
                }) {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            if responder.is_cancelled() {
                state_append("cancelled");
            }
            Ok(json!({"watching": true}))
        }
        "watch_silent" => {
            if !responder.try_send_event(AgentEvent::WatchAck {
                subscription_id: "sub".into(),
                session_id: "watch-session".into(),
                last_seq: 0,
            }) {
                return Ok(json!({"watching": false}));
            }
            while !responder.is_cancelled() {
                thread::sleep(Duration::from_millis(10));
            }
            state_append("cancelled");
            Ok(json!({"watching": true}))
        }
        "watch" => match envelope.request {
            AgentRequest::RecordWatch { ref session_id } if session_id == "watch-session" => {
                for i in 0..3 {
                    assert!(responder.try_send_event(AgentEvent::Progress {
                        job_id: "job".into(),
                        stage: "transcribing".into(),
                        message: format!("chunk {i}"),
                        percent: Some(i as u8 * 10),
                    }));
                }
                Ok(json!({"watching": true}))
            }
            other => Err(AgentErrorPayload::new(
                "invalid_argument",
                "test",
                format!("unexpected request: {other:?}"),
            )),
        },
        "export" => match envelope.request {
            AgentRequest::SessionExport { session_id, format, as_of_seq } => {
                if session_id != "sess-1" || format != localscribe_protocol::ExportFormat::Markdown {
                    return Err(AgentErrorPayload::new(
                        "invalid_argument",
                        "test",
                        "unexpected export request".to_string(),
                    ));
                }
                state_append(&format!("{session_id}|{as_of_seq:?}"));
                Ok(json!({
                    "format": "markdown",
                    "last_seq": "42",
                    "segment_count": 3,
                    "content": "# Title\n\nhello\n"
                }))
            }
            other => Err(AgentErrorPayload::new(
                "invalid_argument",
                "test",
                format!("unexpected request: {other:?}"),
            )),
        },
        "daemon" => match envelope.request {
            AgentRequest::Status => Ok(json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "data_dir": data_dir_for_handler.to_string_lossy(),
                "portable": false,
                "window_open": false,
                "closing": false,
                "active_jobs": [],
                "status": {}
            })),
            other => Err(AgentErrorPayload::new(
                "invalid_argument",
                "test",
                format!("unexpected request: {other:?}"),
            )),
        },
        _ => match envelope.request {
            AgentRequest::Status => Ok(json!({"pid": 1234, "version": "test"})),
            other => Err(AgentErrorPayload::new(
                "invalid_argument",
                "test",
                format!("unexpected request: {other:?}"),
            )),
        },
    });

    let mut server = start_server(&data_dir, handler).unwrap();
    println!("LOCALSCRIBE_CLI_TEST_FAKE_READY");
    let _ = std::io::stdout().flush();
    thread::sleep(Duration::from_millis(lifetime_ms));
    server.shutdown();
}
