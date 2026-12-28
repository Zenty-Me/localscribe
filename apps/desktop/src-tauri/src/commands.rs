use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use localscribe_protocol::{
    AiConfig, AiConnectionTestResult, AiNoteStreamEvent, AiNoteTemplate, AiProviderProfile,
    AppError, AppResult, AssetCaptureResult, BootstrapPayload, CommittedEvent, DeviceChoice,
    DeviceInfo, EditSegmentOutcome, EditSegmentRequest, ErrorCode, ExportFormat, ExportNoteRequest,
    ExportReceipt, ExportRequest, InstallModelRequest, ModelInfo, ModelInstallSource,
    ModelJobPhase, ModelJobState, ModelManager, ModelProgress, ModelSet, NoteStructuredMeta,
    NoteVisualOptions, OpReceipt, Precision, RevisionRow, RuntimeStatus, SelectRevisionRequest,
    SessionListPage, SessionNoteRow, SnapshotPage, SnapshotQuery, Stage, StartSessionConfig,
    StatusPayload, SubscriptionAck, UpdateNoteRequest, VideoImportEvent, VideoToolsStatus,
    WireEvent,
};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;

use crate::grant::{GrantPurpose, PathGrant};
use crate::state::AppState;

const DEFAULT_LIST_LIMIT: u16 = 50;
const DEFAULT_SNAPSHOT_LIMIT: u16 = 100;
const DEFAULT_CHANGES_LIMIT: u16 = 200;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SubscribeReq {
    pub client_id: String,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct UnsubscribeReq {
    pub subscription_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct StartSessionReq {
    pub client_id: String,
    pub request_id: String,
    pub device: DeviceChoice,
    pub model_id: String,
    pub precision: Precision,
    pub asr_threads: Option<u16>,
    pub playback_speed_x100: Option<u16>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionOpReq {
    pub client_id: String,
    pub request_id: String,
    pub session_id: String,
    pub generation: u64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ResumeSessionReq {
    pub client_id: String,
    pub request_id: String,
    pub session_id: String,
    pub generation: u64,
    pub device: Option<DeviceChoice>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ExportUnsavedReq {
    pub grant_id: String,
    pub overwrite_confirmed: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AckRenderReq {
    pub session_id: String,
    pub generation: u64,
    pub segment_id: String,
    pub update: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ListSessionsReq {
    pub cursor: Option<String>,
    pub limit: Option<u16>,
    #[serde(default)]
    pub query: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct RenameSessionReq {
    pub session_id: String,
    pub title: String,
    #[serde(default)]
    pub op_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct GetSnapshotReq {
    pub session_id: String,
    pub before_cursor: Option<String>,
    pub limit: Option<u16>,
    #[serde(default, with = "localscribe_protocol::opt_seq_serde")]
    pub as_of_seq: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct GetChangesReq {
    pub session_id: String,
    #[serde(with = "localscribe_protocol::seq_serde")]
    pub after_seq: u64,
    pub limit: Option<u16>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ListRevisionsReq {
    pub session_id: String,
    pub segment_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct EditSegmentReq {
    pub session_id: String,
    pub segment_id: String,
    pub base_rev: u32,
    #[serde(with = "localscribe_protocol::seq_serde")]
    pub expected_selection_seq: u64,
    pub text: String,
    pub op_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct SelectRevisionReq {
    pub session_id: String,
    pub segment_id: String,
    pub target_rev: u32,
    #[serde(with = "localscribe_protocol::seq_serde")]
    pub expected_selection_seq: u64,
    pub op_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DeleteSessionReq {
    pub session_id: String,
    #[serde(default, with = "localscribe_protocol::opt_seq_serde")]
    pub expected_last_seq: Option<u64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PickExportTargetReq {
    pub format: ExportFormat,
    pub default_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ExportSessionReq {
    pub session_id: String,
    pub format: ExportFormat,
    pub grant_id: String,
    #[serde(default, with = "localscribe_protocol::opt_seq_serde")]
    pub expected_last_seq: Option<u64>,
    pub overwrite_confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelSourceKind {
    Archive,
    Folder,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct PickModelSourceReq {
    pub kind: ModelSourceKind,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InstallModelSourceInput {
    Official,
    HfMirror,
    CustomHttps { base_url: String },
    Grant { grant_id: String },
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct InstallModelReq {
    pub model_id: String,
    pub precision: Precision,
    pub source: InstallModelSourceInput,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelJobReq {
    pub job_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ActivateModelReq {
    pub model_id: String,
    pub version: String,
    pub precision: Precision,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ListNotesReq {
    pub session_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct GenerateAiNoteReq {
    pub session_id: String,
    #[serde(default)]
    pub profile_id: Option<String>,
    #[serde(default)]
    pub template: AiNoteTemplate,
    #[serde(default)]
    pub custom_instruction: Option<String>,
    #[serde(default)]
    pub visuals: NoteVisualOptions,
    #[serde(default)]
    pub cookies_browser: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ImportVideoReq {
    pub url: String,
    #[serde(default)]
    pub cookies_browser: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct CancelVideoImportReq {
    pub job_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct CaptureVideoFrameReq {
    pub session_id: String,
    pub timestamp_ms: u64,
    #[serde(default)]
    pub caption: Option<String>,
    #[serde(default)]
    pub cookies_browser: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct GenerateNoteImageReq {
    pub session_id: String,
    pub prompt: String,
    #[serde(default)]
    pub caption: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct CancelAiNoteReq {
    pub job_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct UpdateNoteReq {
    pub note_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    pub markdown: String,
    #[serde(default)]
    pub structured: Option<NoteStructuredMeta>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct DeleteNoteReq {
    pub note_id: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct ExportNoteReq {
    pub note_id: String,
    pub grant_id: String,
    pub overwrite_confirmed: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AiJobReceipt {
    pub job_id: String,
}

#[tauri::command(async)]
pub fn get_bootstrap(app: AppHandle, state: State<'_, Arc<AppState>>) -> AppResult<BootstrapPayload> {
    let payload = state.controller.bootstrap()?;
    state.frontend_ready.store(true, Ordering::SeqCst);
    if let Some(exit_failed) = state.pending_exit_failed.lock().take() {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.emit("app:exit_failed", exit_failed);
        }
    }
    Ok(payload)
}

#[tauri::command(async)]
pub fn release_window(app: AppHandle, state: State<'_, Arc<AppState>>) -> AppResult<()> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };
    let visible = match window.is_visible() {
        Ok(visible) => visible,
        Err(_) => return Ok(()),
    };
    if state.can_release_window(visible) {
        let _ = window.destroy();
    }
    Ok(())
}

#[tauri::command(async)]
pub fn confirm_window_close(app: AppHandle, state: State<'_, Arc<AppState>>) -> AppResult<()> {
    state.inner().start_graceful_exit(app);
    Ok(())
}

#[tauri::command(async)]
pub fn get_autostart(state: State<'_, Arc<AppState>>) -> AppResult<bool> {
    crate::autostart::get_autostart(state.paths.portable)
}

#[tauri::command(async)]
pub fn set_autostart(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    enabled: bool,
) -> AppResult<bool> {
    apply_autostart(&app, state.inner(), enabled)
}

pub fn apply_autostart(app: &AppHandle, state: &AppState, enabled: bool) -> AppResult<bool> {
    let exe = std::env::current_exe().map_err(|err| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("无法确定当前程序路径：{err}"),
        )
    })?;
    let actual = crate::autostart::set_autostart(enabled, &exe, state.paths.portable)?;
    if let Some(item) = state.tray_autostart.lock().as_ref() {
        let _ = item.set_checked(actual);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.emit("app:autostart_changed", actual);
    }
    Ok(actual)
}

#[tauri::command(async)]
pub fn get_status(state: State<'_, Arc<AppState>>) -> AppResult<StatusPayload> {
    state.controller.get_status()
}

#[tauri::command(async)]
pub fn list_devices(state: State<'_, Arc<AppState>>) -> AppResult<Vec<DeviceInfo>> {
    state.controller.list_devices()
}

#[tauri::command(async)]
pub fn check_runtime(state: State<'_, Arc<AppState>>) -> AppResult<RuntimeStatus> {
    Ok(state.controller.runtime_status())
}

#[tauri::command]
pub fn subscribe(
    state: State<'_, Arc<AppState>>,
    req: SubscribeReq,
    on_event: Channel<WireEvent>,
) -> AppResult<SubscriptionAck> {
    state.inner().subscribe(req, on_event)
}

#[tauri::command(async)]
pub fn unsubscribe(state: State<'_, Arc<AppState>>, req: UnsubscribeReq) -> AppResult<()> {
    state.unsubscribe(&req.subscription_id)
}

#[tauri::command(async)]
pub fn start_session(
    state: State<'_, Arc<AppState>>,
    req: StartSessionReq,
) -> AppResult<OpReceipt> {
    let config = StartSessionConfig {
        device: req.device,
        model_id: req.model_id,
        precision: req.precision,
        asr_threads: req.asr_threads.unwrap_or(4),
        playback_speed_x100: req.playback_speed_x100.unwrap_or(100),
        silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
        title: req.title,
    };
    state
        .controller
        .start_session(&req.client_id, &req.request_id, config)
}

#[tauri::command(async)]
pub fn pause_session(state: State<'_, Arc<AppState>>, req: SessionOpReq) -> AppResult<OpReceipt> {
    state.controller.pause_session(
        &req.client_id,
        &req.request_id,
        &req.session_id,
        req.generation,
    )
}

#[tauri::command(async)]
pub fn resume_session(
    state: State<'_, Arc<AppState>>,
    req: ResumeSessionReq,
) -> AppResult<OpReceipt> {
    state.controller.resume_session(
        &req.client_id,
        &req.request_id,
        &req.session_id,
        req.generation,
        req.device,
    )
}

#[tauri::command(async)]
pub fn stop_session(state: State<'_, Arc<AppState>>, req: SessionOpReq) -> AppResult<OpReceipt> {
    state.controller.stop_session(
        &req.client_id,
        &req.request_id,
        &req.session_id,
        req.generation,
    )
}

#[tauri::command(async)]
pub fn retry_save(state: State<'_, Arc<AppState>>) -> AppResult<u64> {
    state.controller.retry_save()
}

#[tauri::command(async)]
pub fn export_unsaved(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: ExportUnsavedReq,
) -> AppResult<ExportReceipt> {
    let token = state
        .grants
        .consume(&req.grant_id, window.label(), GrantPurpose::Export)?;
    match state
        .controller
        .export_unsaved(token.path.clone(), req.overwrite_confirmed)
    {
        Ok(receipt) => Ok(receipt),
        Err(err) => {
            if err.code == ErrorCode::ExportTargetExists && !req.overwrite_confirmed {
                state.grants.restore(token);
            }
            Err(err)
        }
    }
}

#[tauri::command(async)]
pub fn discard_unsaved(state: State<'_, Arc<AppState>>) -> AppResult<u64> {
    state.controller.discard_unsaved()
}

#[tauri::command(async)]
pub fn ack_render(state: State<'_, Arc<AppState>>, req: AckRenderReq) -> AppResult<()> {
    state
        .controller
        .ack_render(&req.session_id, req.generation, &req.segment_id, req.update)
}

#[tauri::command(async)]
pub fn list_sessions(
    state: State<'_, Arc<AppState>>,
    req: ListSessionsReq,
) -> AppResult<SessionListPage> {
    state.controller.search_sessions(
        req.query.as_deref(),
        req.cursor.as_deref(),
        req.limit.unwrap_or(DEFAULT_LIST_LIMIT),
    )
}

#[tauri::command(async)]
pub fn rename_session(
    state: State<'_, Arc<AppState>>,
    req: RenameSessionReq,
) -> AppResult<localscribe_protocol::SessionRow> {
    state
        .controller
        .rename_session(&req.session_id, req.title, req.op_id)
}

#[tauri::command(async)]
pub fn get_snapshot(
    state: State<'_, Arc<AppState>>,
    req: GetSnapshotReq,
) -> AppResult<SnapshotPage> {
    let query = SnapshotQuery {
        session_id: req.session_id,
        before_cursor: req.before_cursor,
        limit: req.limit.unwrap_or(DEFAULT_SNAPSHOT_LIMIT),
        as_of_seq: req.as_of_seq,
    };
    state.controller.get_snapshot(&query)
}

#[tauri::command(async)]
pub fn get_changes(
    state: State<'_, Arc<AppState>>,
    req: GetChangesReq,
) -> AppResult<Vec<CommittedEvent>> {
    state.controller.get_changes(
        &req.session_id,
        req.after_seq,
        req.limit.unwrap_or(DEFAULT_CHANGES_LIMIT),
    )
}

#[tauri::command(async)]
pub fn list_revisions(
    state: State<'_, Arc<AppState>>,
    req: ListRevisionsReq,
) -> AppResult<Vec<RevisionRow>> {
    state
        .controller
        .list_revisions(&req.session_id, &req.segment_id)
}

#[tauri::command(async)]
pub fn edit_segment(
    state: State<'_, Arc<AppState>>,
    req: EditSegmentReq,
) -> AppResult<EditSegmentOutcome> {
    let request = EditSegmentRequest {
        session_id: req.session_id,
        segment_id: req.segment_id,
        base_rev: req.base_rev,
        expected_selection_seq: req.expected_selection_seq,
        text: req.text,
        op_id: req.op_id,
    };
    state.controller.edit_segment(&request)
}

#[tauri::command(async)]
pub fn select_revision(
    state: State<'_, Arc<AppState>>,
    req: SelectRevisionReq,
) -> AppResult<EditSegmentOutcome> {
    let request = SelectRevisionRequest {
        session_id: req.session_id,
        segment_id: req.segment_id,
        target_rev: req.target_rev,
        expected_selection_seq: req.expected_selection_seq,
        op_id: req.op_id,
    };
    state.controller.select_revision(&request)
}

#[tauri::command(async)]
pub fn delete_session(state: State<'_, Arc<AppState>>, req: DeleteSessionReq) -> AppResult<()> {
    state
        .controller
        .delete_session(&req.session_id, req.expected_last_seq)
}

#[tauri::command]
pub async fn pick_export_target(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: PickExportTargetReq,
) -> AppResult<Option<PathGrant>> {
    let format = req.format;
    let filter_name = match format {
        ExportFormat::Markdown => "Markdown",
        ExportFormat::Txt => "Text",
        ExportFormat::Json => "JSON",
        ExportFormat::Srt => "SubRip Subtitle",
    };
    let mut builder = window
        .dialog()
        .file()
        .add_filter(filter_name, &[format.extension()]);
    if let Some(name) = req.default_name.as_deref().filter(|n| !n.is_empty()) {
        builder = builder.set_file_name(name);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.set_parent(&window).save_file(move |picked| {
        let _ = tx.send(picked);
    });
    let picked = rx.await.map_err(|_| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            "save dialog closed without returning a result",
        )
    })?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path.into_path().map_err(|e| {
        AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            format!("invalid export path returned by dialog: {e}"),
        )
    })?;
    state
        .grants
        .issue(window.label(), GrantPurpose::Export, Some(format), path)
        .map(Some)
}

#[tauri::command(async)]
pub fn export_session(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: ExportSessionReq,
) -> AppResult<ExportReceipt> {
    let token = state
        .grants
        .consume(&req.grant_id, window.label(), GrantPurpose::Export)?;
    if token.format != Some(req.format) {
        state.grants.restore(token);
        return Err(AppError::new(
            ErrorCode::GrantInvalid,
            Stage::Ipc,
            "export grant was issued for a different format",
        ));
    }
    let export_req = ExportRequest {
        session_id: req.session_id,
        format: req.format,
        target_path: token.path.clone(),
        expected_last_seq: req.expected_last_seq,
        overwrite_confirmed: req.overwrite_confirmed,
    };
    match state.controller.export_session(&export_req) {
        Ok(receipt) => Ok(receipt),
        Err(err) => {
            if err.code == ErrorCode::ExportTargetExists && !export_req.overwrite_confirmed {
                state.grants.restore(token);
            }
            Err(err)
        }
    }
}

#[tauri::command]
pub async fn pick_model_source(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: PickModelSourceReq,
) -> AppResult<Option<PathGrant>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let builder = window.dialog().file();
    match req.kind {
        ModelSourceKind::Archive => builder
            .add_filter("Model archive", &["tar.bz2", "bz2"])
            .pick_file(move |picked| {
                let _ = tx.send(picked);
            }),
        ModelSourceKind::Folder => builder.pick_folder(move |picked| {
            let _ = tx.send(picked);
        }),
    }
    let picked = rx.await.map_err(|_| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            "model source dialog closed without returning a result",
        )
    })?;
    let Some(file_path) = picked else {
        return Ok(None);
    };
    let path = file_path.into_path().map_err(|e| {
        AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            format!("invalid model source path returned by dialog: {e}"),
        )
    })?;
    let purpose = match req.kind {
        ModelSourceKind::Archive => GrantPurpose::ModelSourceArchive,
        ModelSourceKind::Folder => GrantPurpose::ModelSourceFolder,
    };
    state
        .grants
        .issue(window.label(), purpose, None, path)
        .map(Some)
}

#[tauri::command(async)]
pub fn list_models(state: State<'_, Arc<AppState>>) -> AppResult<Vec<ModelInfo>> {
    state.models.list_models()
}

#[tauri::command(async)]
pub fn install_model(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: InstallModelReq,
    on_progress: Channel<ModelProgress>,
) -> AppResult<ModelJobState> {
    let source = match req.source {
        InstallModelSourceInput::Official => ModelInstallSource::Official,
        InstallModelSourceInput::HfMirror => ModelInstallSource::HfMirror,
        InstallModelSourceInput::CustomHttps { base_url } => {
            ModelInstallSource::CustomHttps { base_url }
        }
        InstallModelSourceInput::Grant { grant_id } => {
            let token = state
                .grants
                .consume_model_source(&grant_id, window.label())?;
            let path = token.path.to_string_lossy().into_owned();
            match token.purpose {
                GrantPurpose::ModelSourceArchive => ModelInstallSource::LocalArchive { path },
                GrantPurpose::ModelSourceFolder => ModelInstallSource::LocalDirectory { path },
                GrantPurpose::Export => {
                    return Err(AppError::new(
                        ErrorCode::GrantInvalid,
                        Stage::Ipc,
                        "export grant cannot be used as a model source",
                    ));
                }
            }
        }
    };
    let install_req = InstallModelRequest {
        model_id: req.model_id,
        precision: req.precision,
        source,
    };
    let active_jobs = state.active_model_jobs.clone();
    let progress_channel = on_progress;
    let job_id = state.models.start_install(install_req, move |progress| {
        if is_terminal_phase(progress.phase) {
            active_jobs.lock().remove(&progress.job_id);
        }
        let _ = progress_channel.send(progress);
    })?;
    state.active_model_jobs.lock().insert(job_id.clone());
    let job = match state.models.get_job(&job_id) {
        Ok(job) => job,
        Err(err) => {
            state.active_model_jobs.lock().remove(&job_id);
            return Err(err);
        }
    };
    if is_terminal_phase(job.phase) {
        state.active_model_jobs.lock().remove(&job_id);
    }
    Ok(job)
}

#[tauri::command(async)]
pub fn get_model_job(
    state: State<'_, Arc<AppState>>,
    req: ModelJobReq,
) -> AppResult<ModelJobState> {
    state.models.get_job(&req.job_id)
}

#[tauri::command(async)]
pub fn cancel_model_job(
    state: State<'_, Arc<AppState>>,
    req: ModelJobReq,
) -> AppResult<ModelJobState> {
    state.models.cancel_job(&req.job_id)?;
    state.models.get_job(&req.job_id)
}

#[tauri::command(async)]
pub fn activate_model(state: State<'_, Arc<AppState>>, req: ActivateModelReq) -> AppResult<()> {
    state
        .models
        .activate(&req.model_id, &req.version, req.precision)
        .map(|_: ModelSet| ())
}

#[tauri::command(async)]
pub fn get_ai_config(state: State<'_, Arc<AppState>>) -> AppResult<AiConfig> {
    crate::ai::load_config(&state.paths.data_dir)
}

#[tauri::command(async)]
pub fn save_ai_config(state: State<'_, Arc<AppState>>, req: AiConfig) -> AppResult<AiConfig> {
    crate::ai::save_config(&state.paths.data_dir, &req)
}

#[tauri::command(async)]
pub fn test_ai_connection(req: AiProviderProfile) -> AppResult<AiConnectionTestResult> {
    crate::ai::test_connection(&req)
}

#[tauri::command(async)]
pub fn list_notes(
    state: State<'_, Arc<AppState>>,
    req: ListNotesReq,
) -> AppResult<Vec<SessionNoteRow>> {
    state.controller.list_notes(&req.session_id)
}

#[tauri::command]
pub fn generate_ai_note(
    state: State<'_, Arc<AppState>>,
    req: GenerateAiNoteReq,
    on_event: Channel<AiNoteStreamEvent>,
) -> AppResult<AiJobReceipt> {
    // Validate config presence synchronously so UI gets immediate feedback if unconfigured.
    let cfg = crate::ai::load_config(&state.paths.data_dir)?;
    if cfg.profiles.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidState,
            Stage::Ipc,
            "尚未配置 AI 模型，请先点击「配置 AI 模型」完成设置",
        ));
    }
    let job_id = format!("ai-{}", uuid::Uuid::new_v4());
    let cancel = Arc::new(AtomicBool::new(false));
    state
        .active_ai_jobs
        .lock()
        .insert(job_id.clone(), cancel.clone());

    let controller = state.controller.clone();
    let data_dir = state.paths.data_dir.clone();
    let jobs = state.active_ai_jobs.clone();
    let jid = job_id.clone();

    std::thread::Builder::new()
        .name(format!("ai-note-{jid}"))
        .spawn(move || {
            let mut emit = |ev: AiNoteStreamEvent| {
                let _ = on_event.send(ev);
            };
            let result = crate::ai::generate_session_note(
                &controller,
                &data_dir,
                &jid,
                &req.session_id,
                req.profile_id.as_deref(),
                req.template,
                req.custom_instruction.as_deref(),
                &req.visuals,
                req.cookies_browser.as_deref(),
                &cancel,
                &mut emit,
            );
            jobs.lock().remove(&jid);
            if let Err(err) = result
                && err.code != ErrorCode::Cancelled
            {
                let _ = on_event.send(AiNoteStreamEvent::Error {
                    job_id: jid,
                    error: err,
                });
            }
        })
        .map_err(|e| {
            state.active_ai_jobs.lock().remove(&job_id);
            AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                format!("启动 AI 整理线程失败：{e}"),
            )
        })?;

    Ok(AiJobReceipt { job_id })
}

#[tauri::command(async)]
pub fn cancel_ai_note(state: State<'_, Arc<AppState>>, req: CancelAiNoteReq) -> AppResult<()> {
    if let Some(flag) = state.active_ai_jobs.lock().get(&req.job_id) {
        flag.store(true, Ordering::Release);
    }
    Ok(())
}

#[tauri::command(async)]
pub fn update_note(
    state: State<'_, Arc<AppState>>,
    req: UpdateNoteReq,
) -> AppResult<SessionNoteRow> {
    state.controller.update_note(UpdateNoteRequest {
        note_id: req.note_id,
        title: req.title,
        summary: req.summary,
        markdown: req.markdown,
        structured: req.structured,
    })
}

#[tauri::command(async)]
pub fn delete_note(state: State<'_, Arc<AppState>>, req: DeleteNoteReq) -> AppResult<()> {
    state.controller.delete_note(&req.note_id)
}

#[tauri::command(async)]
pub fn export_note(
    state: State<'_, Arc<AppState>>,
    window: WebviewWindow,
    req: ExportNoteReq,
) -> AppResult<ExportReceipt> {
    let token = state
        .grants
        .consume(&req.grant_id, window.label(), GrantPurpose::Export)?;
    let export_req = ExportNoteRequest {
        note_id: req.note_id,
        target_path: token.path.clone(),
        overwrite_confirmed: req.overwrite_confirmed,
    };
    match state.controller.export_note(&export_req) {
        Ok(receipt) => Ok(receipt),
        Err(err) => {
            if err.code == ErrorCode::ExportTargetExists && !req.overwrite_confirmed {
                state.grants.restore(token);
            }
            Err(err)
        }
    }
}

#[tauri::command(async)]
pub fn detect_video_tools(state: State<'_, Arc<AppState>>) -> AppResult<VideoToolsStatus> {
    Ok(crate::video::detect_tools(&state.paths.data_dir))
}

#[tauri::command]
pub fn import_video(
    state: State<'_, Arc<AppState>>,
    req: ImportVideoReq,
    on_event: Channel<VideoImportEvent>,
) -> AppResult<AiJobReceipt> {
    let url = crate::video::validate_video_url(&req.url)?;
    let job_id = format!("vidjob-{}", uuid::Uuid::new_v4());
    let cancel = Arc::new(AtomicBool::new(false));
    state
        .active_video_jobs
        .lock()
        .insert(job_id.clone(), cancel.clone());

    let data_dir = state.paths.data_dir.clone();
    let runtime_dir = state.paths.runtime_dir.clone();
    let models = state.models.clone();
    let controller = state.controller.clone();
    let jobs = state.active_video_jobs.clone();
    let jid = job_id.clone();

    std::thread::Builder::new()
        .name(format!("video-import-{jid}"))
        .spawn(move || {
            let _ = on_event.send(VideoImportEvent::Started {
                job_id: jid.clone(),
                url: url.clone(),
            });
            let result = crate::video::run_video_import(
                &data_dir,
                &runtime_dir,
                &models,
                &controller,
                &url,
                req.cookies_browser.as_deref(),
                cancel.clone(),
                |stage, message, percent| {
                    let _ = on_event.send(VideoImportEvent::Progress {
                        job_id: jid.clone(),
                        stage: stage.to_string(),
                        message: message.to_string(),
                        percent,
                    });
                },
            );
            jobs.lock().remove(&jid);
            match result {
                Ok((session, used_subtitles)) => {
                    let _ = on_event.send(VideoImportEvent::Completed {
                        job_id: jid,
                        session,
                        used_subtitles,
                    });
                }
                Err(err) if err.code == ErrorCode::Cancelled => {
                    let _ = on_event.send(VideoImportEvent::Cancelled { job_id: jid });
                }
                Err(error) => {
                    let _ = on_event.send(VideoImportEvent::Error {
                        job_id: jid,
                        error,
                    });
                }
            }
        })
        .map_err(|e| {
            state.active_video_jobs.lock().remove(&job_id);
            AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                format!("启动视频导入线程失败：{e}"),
            )
        })?;

    Ok(AiJobReceipt { job_id })
}

#[tauri::command(async)]
pub fn cancel_video_import(
    state: State<'_, Arc<AppState>>,
    req: CancelVideoImportReq,
) -> AppResult<()> {
    if let Some(flag) = state.active_video_jobs.lock().get(&req.job_id) {
        flag.store(true, Ordering::SeqCst);
    }
    Ok(())
}

#[tauri::command(async)]
pub fn capture_video_frame(
    state: State<'_, Arc<AppState>>,
    req: CaptureVideoFrameReq,
) -> AppResult<AssetCaptureResult> {
    let _in_flight = InFlightGuard::new(&state.in_flight_ops);
    let session = state.storage.get_session(&req.session_id)?;
    let source_url = session
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidState,
                Stage::Ipc,
                "该记录没有关联的在线视频来源，无法截取视频原画",
            )
        })?;
    let caption = req
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("视频关键帧")
        .to_string();
    let cancel = AtomicBool::new(false);
    let mut frames = crate::video::extract_keyframes_batch(
        &state.paths.data_dir,
        &req.session_id,
        source_url,
        req.cookies_browser.as_deref(),
        &[(req.timestamp_ms, caption)],
        &cancel,
    )?;
    frames.pop().map(|(_, asset)| asset).ok_or_else(|| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            "未能从该时间点截取到视频画面，请尝试更换时间点或启用浏览器 Cookie",
        )
    })
}

#[tauri::command(async)]
pub fn generate_note_image(
    state: State<'_, Arc<AppState>>,
    req: GenerateNoteImageReq,
) -> AppResult<AssetCaptureResult> {
    let _in_flight = InFlightGuard::new(&state.in_flight_ops);
    let cfg = crate::ai::load_config(&state.paths.data_dir)?;
    let img_cfg = cfg
        .image_gen
        .as_ref()
        .filter(|g| g.enabled)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidState,
                Stage::Ipc,
                "尚未启用 AI 配图模型，请先在「设置 → AI 整理模型」中开启 Magpie 或其他生图模型",
            )
        })?;
    let cancel = AtomicBool::new(false);
    crate::media::generate_image_asset(
        img_cfg,
        &state.paths.data_dir,
        &req.session_id,
        &req.prompt,
        req.caption.as_deref().unwrap_or("AI 概念配图"),
        &cancel,
    )
}

struct InFlightGuard<'a>(&'a std::sync::atomic::AtomicUsize);

impl<'a> InFlightGuard<'a> {
    fn new(counter: &'a std::sync::atomic::AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(counter)
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn is_terminal_phase(phase: ModelJobPhase) -> bool {
    matches!(
        phase,
        ModelJobPhase::Completed | ModelJobPhase::Cancelled | ModelJobPhase::Failed
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_decimal_string_and_numeric_seq_fields() {
        let from_strings: EditSegmentReq = serde_json::from_str(
            r#"{
                "session_id": "s1",
                "segment_id": "seg1",
                "base_rev": 1,
                "expected_selection_seq": "17",
                "text": "hello",
                "op_id": "op1"
            }"#,
        )
        .expect("string seq");
        assert_eq!(from_strings.expected_selection_seq, 17);

        let from_number: EditSegmentReq = serde_json::from_str(
            r#"{
                "session_id": "s1",
                "segment_id": "seg1",
                "base_rev": 1,
                "expected_selection_seq": 18,
                "text": "hello",
                "op_id": "op1"
            }"#,
        )
        .expect("numeric seq");
        assert_eq!(from_number.expected_selection_seq, 18);

        let changes: GetChangesReq =
            serde_json::from_str(r#"{"session_id":"s1","after_seq":"42"}"#).expect("changes");
        assert_eq!(changes.after_seq, 42);
    }
}
