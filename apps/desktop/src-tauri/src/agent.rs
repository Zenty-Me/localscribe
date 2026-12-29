use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::RecvTimeoutError;
use localscribe_agent_ipc::{
    AgentErrorPayload, AgentEvent, AgentHandler, AgentRequest, AgentRequestEnvelope,
    AgentResponder, DaemonQuitResponse, DaemonStatusResponse, ExportData, ModelsResponse,
    OpenResponse, VideoImportResult,
};
use localscribe_protocol::{
    AiNoteStreamEvent, AiNoteTemplate, AppError, DeviceChoice, ErrorCode, ModelManager,
    NoteVisualOptions, SessionEvent, SessionState, SnapshotQuery, Stage, StartSessionConfig,
    WireEvent, DEFAULT_SILENCE_TIMEOUT_MS,
};
use localscribe_session::SessionController;
use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::{run_ai_note_task, run_video_import_task};
use crate::state::{AppState, SHUTDOWN_TIMEOUT_MS};

pub fn make_handler(app: AppHandle, state: Arc<AppState>) -> AgentHandler {
    Arc::new(move |envelope, responder| {
        dispatch_request(Some(&app), &state, envelope, responder)
    })
}

pub fn dispatch_request(
    app: Option<&AppHandle>,
    state: &Arc<AppState>,
    envelope: AgentRequestEnvelope,
    responder: AgentResponder,
) -> Result<Value, AgentErrorPayload> {
    let request_id = envelope.request_id;
    match envelope.request {
        AgentRequest::Status => {
            let status = state.controller.get_status().map_err(map_app_error)?;
            let window_open = app
                .map(|handle| handle.get_webview_window("main").is_some())
                .unwrap_or(false);
            to_value(DaemonStatusResponse {
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                data_dir: state.paths.data_dir.to_string_lossy().into_owned(),
                portable: state.paths.portable,
                window_open,
                closing: state.closing_in_progress.load(std::sync::atomic::Ordering::SeqCst),
                active_jobs: state.background_jobs_summary(),
                status,
            })
        }
        AgentRequest::Devices => {
            let devices = state.controller.list_devices().map_err(map_app_error)?;
            to_value(devices)
        }
        AgentRequest::Models => {
            let models = state.models.list_models().map_err(map_app_error)?;
            let runtime = state.controller.runtime_status();
            to_value(ModelsResponse { models, runtime })
        }
        AgentRequest::Open => {
            if let Some(handle) = app {
                crate::open_main(handle.clone());
            }
            to_value(OpenResponse { accepted: true })
        }
        AgentRequest::DaemonQuit => handle_daemon_quit(app, state).map(|status| {
            to_value(DaemonQuitResponse { status }).expect("DaemonQuitResponse serializes")
        }),
        AgentRequest::RecordStart { device, title } => {
            let _start_guard = state.begin_session_start().map_err(map_app_error)?;
            let model = state.models.active_model().map_err(map_app_error)?;
            let Some(set) = model else {
                return Err(AgentErrorPayload::new(
                    "model_missing",
                    "models",
                    "尚未激活 ASR 模型，请先安装并激活模型",
                ));
            };
            let receipt = state
                .controller
                .start_session_agent(
                    &request_id,
                    StartSessionConfig {
                        device: device.unwrap_or(DeviceChoice::DefaultMultimedia),
                        model_id: set.id,
                        precision: set.precision,
                        asr_threads: 4,
                        playback_speed_x100: 100,
                        silence_timeout_ms: DEFAULT_SILENCE_TIMEOUT_MS,
                        title,
                    },
                )
                .map_err(map_app_error)?;
            state.notify_agent_changed("recording_started", Some(&receipt.session_id), None);
            to_value(receipt)
        }
        AgentRequest::RecordPause {
            session_id,
            generation,
        } => {
            let receipt = state
                .controller
                .pause_session_agent(&request_id, &session_id, generation)
                .map_err(map_app_error)?;
            to_value(receipt)
        }
        AgentRequest::RecordResume {
            session_id,
            generation,
            device,
        } => {
            let receipt = state
                .controller
                .resume_session_agent(&request_id, &session_id, generation, device)
                .map_err(map_app_error)?;
            to_value(receipt)
        }
        AgentRequest::RecordStop {
            session_id,
            generation,
        } => {
            state
                .controller
                .stop_session_agent(&request_id, &session_id, generation)
                .map_err(map_app_error)?;
            let outcome = state
                .controller
                .wait_until_stopped(&session_id, SHUTDOWN_TIMEOUT_MS);
            state.notify_agent_changed("recording_stopped", Some(&session_id), None);
            to_value(outcome.map_err(map_app_error)?)
        }
        AgentRequest::RecordWatch { session_id } => {
            handle_record_watch(state, &session_id, &responder)
        }
        AgentRequest::SessionList {
            query,
            cursor,
            limit,
        } => {
            let limit = parse_limit(limit, 50)?;
            let page = state
                .controller
                .search_sessions(query.as_deref(), cursor.as_deref(), limit)
                .map_err(map_app_error)?;
            to_value(page)
        }
        AgentRequest::SessionGet {
            session_id,
            before_cursor,
            as_of_seq,
            limit,
        } => {
            if before_cursor.is_some() && as_of_seq.is_none() {
                return Err(AgentErrorPayload::new(
                    "invalid_argument",
                    "ipc",
                    "before_cursor 需要同时提供 as_of_seq",
                ));
            }
            let limit = parse_limit(limit, 100)?;
            let page = state
                .controller
                .get_snapshot(&SnapshotQuery {
                    session_id,
                    before_cursor,
                    limit,
                    as_of_seq,
                })
                .map_err(map_app_error)?;
            to_value(page)
        }
        AgentRequest::SessionExport {
            session_id,
            format,
            as_of_seq,
        } => {
            let (content, last_seq, segment_count) = state
                .storage
                .render_export(&session_id, format, as_of_seq)
                .map_err(map_app_error)?;
            to_value(ExportData {
                format,
                last_seq,
                segment_count,
                content,
            })
        }
        AgentRequest::NoteList { session_id } => {
            let notes = state
                .controller
                .list_notes(&session_id)
                .map_err(map_app_error)?;
            to_value(notes)
        }
        AgentRequest::NoteGenerate {
            session_id,
            template,
            stream,
        } => handle_note_generate(state, &session_id, template, stream, &responder),
        AgentRequest::VideoImport { url, stream } => {
            handle_video_import(state, &url, stream, &responder)
        }
    }
}

fn handle_daemon_quit(
    app: Option<&AppHandle>,
    state: &Arc<AppState>,
) -> Result<String, AgentErrorPayload> {
    let _admission = state.admission.lock();
    if state.pending_agent_quit_id.lock().is_some() {
        return Err(busy_payload("已有退出确认正在等待处理"));
    }
    if let Some(handle) = app {
        if !state
            .window_releasing
            .load(std::sync::atomic::Ordering::SeqCst)
            && let Some(window) = handle.get_webview_window("main")
        {
            let request_id = uuid::Uuid::new_v4().to_string();
            ensure_quit_ready(state)?;
            if !state
                .frontend_ready
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                return Err(busy_payload("界面尚未就绪，请稍后再试"));
            }
            *state.pending_agent_quit_id.lock() = Some(request_id.clone());
            drop(_admission);
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            if window
                .emit(
                    "app:close_requested",
                    serde_json::json!({ "source": "agent", "request_id": request_id }),
                )
                .is_err()
            {
                let _admission = state.admission.lock();
                let mut pending = state.pending_agent_quit_id.lock();
                if pending.as_deref() == Some(request_id.as_str()) {
                    *pending = None;
                }
                return Err(busy_payload("无法通知界面确认退出"));
            }
            return Ok("pending_ui".to_string());
        }
    }
    state.reserve_agent_quit_locked().map_err(map_app_error)?;
    drop(_admission);
    state.spawn_agent_graceful_exit(app.cloned());
    Ok("requested".to_string())
}

fn ensure_quit_ready(state: &Arc<AppState>) -> Result<(), AgentErrorPayload> {
    if state
        .closing_in_progress
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(invalid_state_payload("应用正在退出"));
    }
    if state
        .update_operation_active
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(busy_payload("正在下载或安装更新，请稍后再退出"));
    }
    if state.in_flight_ops.load(std::sync::atomic::Ordering::SeqCst) != 0 {
        return Err(busy_payload("正在处理媒体或图片操作"));
    }
    if !state.active_ai_jobs.lock().is_empty()
        || !state.active_video_jobs.lock().is_empty()
        || !state.active_model_jobs.lock().is_empty()
        || state
            .starting_model_jobs
            .load(std::sync::atomic::Ordering::SeqCst)
            != 0
    {
        return Err(busy_payload("后台任务正在运行，请先等待完成或取消"));
    }
    if state
        .starting_session
        .load(std::sync::atomic::Ordering::SeqCst)
        || !state.deleting_sessions.lock().is_empty()
    {
        return Err(busy_payload("会话操作正在进行"));
    }
    let status = state.controller.get_status().map_err(map_app_error)?;
    if status.state != SessionState::Idle {
        return Err(busy_payload("录音进行中，请先停止录音"));
    }
    if status.unsaved_count > 0 {
        return Err(invalid_state_payload("存在未保存的转录，无法退出"));
    }
    Ok(())
}

struct WatchUnsubscribe {
    controller: Arc<SessionController>,
    subscription_id: String,
}

impl Drop for WatchUnsubscribe {
    fn drop(&mut self) {
        let _ = self.controller.unsubscribe(&self.subscription_id);
    }
}

fn handle_record_watch(
    state: &Arc<AppState>,
    session_id: &str,
    responder: &AgentResponder,
) -> Result<Value, AgentErrorPayload> {
    let subscription = state
        .controller
        .subscribe_agent(Some(session_id))
        .map_err(map_app_error)?;
    let ack = subscription.ack.clone();
    let active_matches = ack
        .active
        .as_ref()
        .is_some_and(|active| active.session_id == session_id);
    if !active_matches {
        let _ = state.controller.unsubscribe(&ack.subscription_id);
        return Err(invalid_state_payload("no active session matches this session id"));
    }
    let _guard = WatchUnsubscribe {
        controller: state.controller.clone(),
        subscription_id: ack.subscription_id.clone(),
    };
    if !responder.send_event_blocking(AgentEvent::WatchAck {
        subscription_id: ack.subscription_id.clone(),
        session_id: session_id.to_string(),
        last_seq: ack.last_seq,
    }) {
        return Err(cancelled_payload("客户端已断开"));
    }
    loop {
        if responder.is_cancelled() {
            return Err(cancelled_payload("客户端已断开"));
        }
        match subscription.receiver.recv_timeout(Duration::from_millis(200)) {
            Ok(SessionEvent::Meter { .. }) | Ok(SessionEvent::Metrics { .. }) => continue,
            Ok(SessionEvent::Stopped(summary)) => {
                if summary.session_id == session_id {
                    if summary.unsaved_count > 0 {
                        return Err(map_app_error(AppError::new(
                            ErrorCode::StorageIoFailed,
                            Stage::Session,
                            format!("{} unsaved segments remain", summary.unsaved_count),
                        )));
                    }
                    return to_value(summary);
                }
            }
            Ok(SessionEvent::ResyncRequired { .. }) => {
                let wire: WireEvent = SessionEvent::ResyncRequired {
                    session_id: Some(session_id.to_string()),
                }
                .into();
                if !responder.send_event_blocking(AgentEvent::WatchEvent { event: wire }) {
                    return Err(cancelled_payload("客户端已断开"));
                }
                return Err(AgentErrorPayload::new(
                    "resync_required",
                    "ipc",
                    "事件流落后，请按快照重查",
                ));
            }
            Ok(event) => {
                let wire: WireEvent = event.into();
                if !responder.send_event_blocking(AgentEvent::WatchEvent { event: wire }) {
                    return Err(cancelled_payload("客户端已断开"));
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(cancelled_payload("订阅已关闭"));
            }
        }
    }
}

fn handle_note_generate(
    state: &Arc<AppState>,
    session_id: &str,
    template: Option<AiNoteTemplate>,
    stream: bool,
    responder: &AgentResponder,
) -> Result<Value, AgentErrorPayload> {
    state
        .ensure_ai_note_target(session_id)
        .map_err(map_app_error)?;
    let job_id = format!("agent-ai-{}", uuid::Uuid::new_v4());
    let cancel = responder.cancel_flag();
    let guard = state
        .register_ai_job(job_id.clone(), "agent", Some(session_id.to_string()), cancel.clone())
        .map_err(map_app_error)?;
    let visuals = NoteVisualOptions {
        include_keyframes: false,
        include_mermaid: true,
        include_ai_images: false,
        ..Default::default()
    };
    let template = template.unwrap_or_default();
    let mut emit = |event: AiNoteStreamEvent| {
        if !stream {
            return;
        }
        match event {
            AiNoteStreamEvent::Started {
                job_id, model, ..
            } => {
                let _ = responder.try_send_event(AgentEvent::Progress {
                    job_id,
                    stage: "started".to_string(),
                    message: model,
                    percent: None,
                });
            }
            AiNoteStreamEvent::Progress { job_id, message } => {
                if !responder.try_send_event(AgentEvent::Progress {
                    job_id,
                    stage: "progress".to_string(),
                    message,
                    percent: None,
                }) {
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                }
            }
            _ => {}
        }
    };
    let result = run_ai_note_task(
        state,
        &job_id,
        session_id,
        None,
        template,
        None,
        &visuals,
        None,
        false,
        &cancel,
        &mut emit,
    );
    drop(guard);
    match result {
        Ok(note) => {
            state.notify_agent_changed("note_changed", Some(session_id), Some(&job_id));
            to_value(note)
        }
        Err(err) => Err(map_app_error(err)),
    }
}

fn handle_video_import(
    state: &Arc<AppState>,
    raw_url: &str,
    stream: bool,
    responder: &AgentResponder,
) -> Result<Value, AgentErrorPayload> {
    let url = validate_agent_url(raw_url)?;
    let job_id = format!("agent-video-{}", uuid::Uuid::new_v4());
    let cancel = responder.cancel_flag();
    let guard = state
        .register_video_job(job_id.clone(), "agent", cancel.clone())
        .map_err(map_app_error)?;
    let result = run_video_import_task(state, &url, None, cancel, |stage, message, percent| {
        if stream {
            let _ = responder.try_send_event(AgentEvent::Progress {
                job_id: job_id.clone(),
                stage: stage.to_string(),
                message: message.to_string(),
                percent,
            });
        }
    });
    drop(guard);
    match result {
        Ok((session, used_subtitles)) => {
            state.notify_agent_changed("video_imported", Some(&session.id), Some(&job_id));
            to_value(VideoImportResult {
                session,
                used_subtitles,
            })
        }
        Err(err) => Err(map_app_error(err)),
    }
}

fn parse_limit(limit: Option<u32>, default: u32) -> Result<u16, AgentErrorPayload> {
    let value = limit.unwrap_or(default);
    if !(1..=500).contains(&value) {
        return Err(AgentErrorPayload::new(
            "invalid_argument",
            "ipc",
            "limit must be between 1 and 500",
        ));
    }
    Ok(value as u16)
}

fn validate_agent_url(raw: &str) -> Result<String, AgentErrorPayload> {
    validate_url(raw).map_err(|message| AgentErrorPayload::new("invalid_argument", "ipc", message))
}

fn validate_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("视频地址不能为空".to_string());
    }
    let Some(rest) = trimmed.strip_prefix("https://") else {
        return Err("仅支持 https:// 视频地址".to_string());
    };
    if rest
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("视频地址包含非法字符".to_string());
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() {
        return Err("视频地址缺少主机名".to_string());
    }
    if authority.contains('@') {
        return Err("视频地址不允许包含用户信息".to_string());
    }
    let host: &str;
    let mut port: Option<&str> = None;
    if authority.starts_with('[') {
        return Err("不允许使用 IPv6 字面量地址".to_string());
    }
    if let Some((h, p)) = authority.rsplit_once(':') {
        if h.contains(':') {
            return Err("不允许使用 IPv6 字面量地址".to_string());
        }
        host = h;
        port = Some(p);
    } else {
        host = authority;
    }
    if let Some(port) = port {
        if port.is_empty()
            || !port.bytes().all(|byte| byte.is_ascii_digit())
            || port.parse::<u16>().ok() != Some(443)
        {
            return Err("仅允许默认 HTTPS 端口 443".to_string());
        }
    }
    let host = host.to_ascii_lowercase();
    if host.is_empty() {
        return Err("视频地址缺少主机名".to_string());
    }
    if host.len() > 253
        || host.starts_with('.')
        || host.ends_with('.')
        || host.contains("..")
        || !host
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.')
        || host.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
        })
    {
        return Err("视频地址主机名不合法".to_string());
    }
    if host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host == "local"
    {
        return Err("不允许访问本地主机地址".to_string());
    }
    if host.parse::<Ipv4Addr>().is_ok() || host.parse::<Ipv6Addr>().is_ok() {
        return Err("不允许使用 IP 字面量地址".to_string());
    }
    if !host.contains('.')
        || host
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch == '.')
    {
        return Err("视频地址主机名不合法".to_string());
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| "视频地址格式不合法".to_string())?;
    if parsed.host_str() != Some(host.as_str()) {
        return Err("视频地址主机名不合法".to_string());
    }
    Ok(trimmed.to_string())
}

fn to_value<T: Serialize>(value: T) -> Result<Value, AgentErrorPayload> {
    serde_json::to_value(value).map_err(|err| {
        AgentErrorPayload::new("internal", "ipc", format!("序列化响应失败：{err}"))
    })
}

fn map_app_error(err: AppError) -> AgentErrorPayload {
    let mut payload = AgentErrorPayload::from(err);
    if payload.code == "conflict" {
        payload.code = "busy".to_string();
    }
    payload
}

fn busy_payload(message: &str) -> AgentErrorPayload {
    AgentErrorPayload::new("busy", "session", message)
}

fn invalid_state_payload(message: &str) -> AgentErrorPayload {
    AgentErrorPayload::new("invalid_state", "session", message)
}

fn cancelled_payload(message: &str) -> AgentErrorPayload {
    AgentErrorPayload::new("cancelled", "ipc", message)
}

#[cfg(test)]
mod tests {
    use super::validate_url;

    #[test]
    fn strict_url_validation_blocks_unsafe_targets() {
        assert!(validate_url("https://www.youtube.com/watch?v=abc").is_ok());
        assert!(validate_url("https://www.bilibili.com/video/BV1xx").is_ok());
        assert!(validate_url("https://x.com/user/status/1").is_ok());
        assert!(validate_url("https://www.youtube.com:443/watch?v=abc").is_ok());
        assert!(validate_url("http://www.youtube.com/watch?v=abc").is_err());
        assert!(validate_url("https://user@www.youtube.com/watch?v=abc").is_err());
        assert!(validate_url("https://localhost/video").is_err());
        assert!(validate_url("https://printer.local/video").is_err());
        assert!(validate_url("https://127.0.0.1/video").is_err());
        assert!(validate_url("https://0x7f.0.0.1/video").is_err());
        assert!(validate_url("https://0x7f.1/video").is_err());
        assert!(validate_url("https://[::1]/video").is_err());
        assert!(validate_url("https://www.youtube.com:8443/video").is_err());
        assert!(validate_url("https://www.youtube.com:+443/video").is_err());
        assert!(validate_url("https:///video").is_err());
        let long_label = "a".repeat(64);
        assert!(validate_url(&format!("https://{long_label}.com/video")).is_err());
        let long_host = format!("{}.com", vec!["abcdefghij"; 30].join("."));
        assert!(long_host.len() > 253);
        assert!(validate_url(&format!("https://{long_host}/video")).is_err());
    }
}
