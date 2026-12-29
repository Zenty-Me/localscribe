use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use localscribe_agent_ipc::{AgentJobSummary, PipeServerHandle};
use localscribe_asr::NativeRuntime;
use localscribe_capture::{WasapiLoopbackSource, list_render_devices};
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioSource, DeviceChoice, ErrorCode, InferenceBackend, ModelSet,
    RuntimeStatus, SessionState, SessionStatus, Stage, StorageHandle, StreamingAsrEngine,
    SubscriptionAck, VadScorer, WireEvent,
};
use localscribe_session::{SessionController, SessionDeps};
use localscribe_storage::SqliteStorage;
use parking_lot::Mutex;
use tauri::ipc::Channel;
use tauri::menu::CheckMenuItem;
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::SubscribeReq;
use crate::grant::GrantManager;
use crate::paths::AppPaths;
use crate::probe::build_model_probe;

pub const SHUTDOWN_TIMEOUT_MS: u64 = 15_000;

struct SubscriptionEntry {
    stop: Sender<()>,
    channel: Channel<WireEvent>,
}

#[derive(Debug, Clone)]
pub struct JobRecord {
    pub job_id: String,
    pub source: String,
    pub session_id: Option<String>,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobKind {
    Ai,
    Video,
}

pub struct JobGuard {
    state: Arc<AppState>,
    kind: JobKind,
    job_id: String,
    session_id: Option<String>,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        match self.kind {
            JobKind::Ai => {
                self.state.active_ai_jobs.lock().remove(&self.job_id);
            }
            JobKind::Video => {
                self.state.active_video_jobs.lock().remove(&self.job_id);
            }
        }
        self.state
            .notify_agent_changed("jobs_changed", self.session_id.as_deref(), Some(&self.job_id));
    }
}

pub struct SessionStartGuard {
    state: Arc<AppState>,
}

impl Drop for SessionStartGuard {
    fn drop(&mut self) {
        self.state.starting_session.store(false, Ordering::SeqCst);
        self.state.notify_agent_changed("jobs_changed", None, None);
    }
}

pub struct DeleteSessionGuard {
    state: Arc<AppState>,
    session_id: String,
}

impl Drop for DeleteSessionGuard {
    fn drop(&mut self) {
        self.state.deleting_sessions.lock().remove(&self.session_id);
        self.state
            .notify_agent_changed("jobs_changed", Some(&self.session_id), None);
    }
}

pub struct InFlightGuard {
    state: Arc<AppState>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.state.in_flight_ops.fetch_sub(1, Ordering::SeqCst);
        self.state.notify_agent_changed("jobs_changed", None, None);
    }
}

pub struct ModelInstallGuard {
    state: Arc<AppState>,
}

impl Drop for ModelInstallGuard {
    fn drop(&mut self) {
        self.state.starting_model_jobs.fetch_sub(1, Ordering::SeqCst);
        self.state.notify_agent_changed("jobs_changed", None, None);
    }
}

pub struct AppState {
    pub paths: AppPaths,
    pub storage: Arc<SqliteStorage>,
    pub controller: Arc<SessionController>,
    pub models: Arc<ModelService>,
    pub grants: Arc<GrantManager>,
    subscriptions: Mutex<HashMap<String, SubscriptionEntry>>,
    pub active_model_jobs: Arc<Mutex<HashSet<String>>>,
    pub active_ai_jobs: Arc<Mutex<HashMap<String, JobRecord>>>,
    pub active_video_jobs: Arc<Mutex<HashMap<String, JobRecord>>>,
    pub allow_exit: AtomicBool,
    pub closing_in_progress: AtomicBool,
    pub update_operation_active: AtomicBool,
    pub frontend_ready: AtomicBool,
    pub in_flight_ops: AtomicUsize,
    pub starting_model_jobs: AtomicUsize,
    pub pending_agent_quit_id: Mutex<Option<String>>,
    pub window_creating: AtomicBool,
    pub tray_autostart: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
    pub pending_exit_failed: Mutex<Option<serde_json::Value>>,
    pub starting_session: AtomicBool,
    pub deleting_sessions: Mutex<HashSet<String>>,
    pub window_releasing: AtomicBool,
    pub reopen_after_release: AtomicBool,
    pub admission: Mutex<()>,
    pub agent_server: Mutex<Option<PipeServerHandle>>,
    app_handle: Mutex<Option<AppHandle>>,
}

impl AppState {
    pub fn new(paths: AppPaths) -> AppResult<Arc<Self>> {
        let storage = Arc::new(SqliteStorage::open(&paths.data_dir)?);
        let models = Arc::new(ModelService::new(
            paths.models_dir.clone(),
            paths.runtime_dir.join("silero_vad.onnx"),
            Some(build_model_probe(paths.runtime_dir.clone())),
        )?);
        let grants = Arc::new(GrantManager::new());

        let runtime_dir = paths.runtime_dir.clone();
        let runtime_status: Arc<dyn Fn() -> RuntimeStatus + Send + Sync> = {
            let runtime_dir = runtime_dir.clone();
            Arc::new(move || NativeRuntime::check_status(&runtime_dir))
        };
        let list_devices: Arc<dyn Fn() -> AppResult<Vec<localscribe_protocol::DeviceInfo>> + Send + Sync> =
            Arc::new(list_render_devices);
        let open_audio_source: Arc<
            dyn Fn(&DeviceChoice) -> AppResult<Box<dyn AudioSource>> + Send + Sync,
        > = Arc::new(|_choice| Ok(Box::new(WasapiLoopbackSource::new())));
        let create_vad: Arc<
            dyn Fn(&ModelSet) -> AppResult<Box<dyn VadScorer + Send>> + Send + Sync,
        > = {
            let runtime_dir = runtime_dir.clone();
            Arc::new(move |set: &ModelSet| {
                let runtime = NativeRuntime::init_or_get(&runtime_dir)?;
                Ok(Box::new(runtime.create_silero_vad(&set.vad)?))
            })
        };
        let create_asr: Arc<
            dyn Fn(&ModelSet, u16) -> AppResult<(Box<dyn StreamingAsrEngine + Send>, InferenceBackend)>
                + Send
                + Sync,
        > = {
            let runtime_dir = runtime_dir.clone();
            Arc::new(move |set: &ModelSet, threads: u16| {
                let runtime = NativeRuntime::init_or_get(&runtime_dir)?;
                runtime.create_asr_engine(set, threads)
            })
        };

        let controller = Arc::new(SessionController::new(SessionDeps {
            storage: storage.clone() as Arc<dyn StorageHandle>,
            models: models.clone(),
            runtime_status,
            list_devices,
            open_audio_source,
            create_vad,
            create_asr,
        })?);

        Ok(Arc::new(Self {
            paths,
            storage,
            controller,
            models,
            grants,
            subscriptions: Mutex::new(HashMap::new()),
            active_model_jobs: Arc::new(Mutex::new(HashSet::new())),
            active_ai_jobs: Arc::new(Mutex::new(HashMap::new())),
            active_video_jobs: Arc::new(Mutex::new(HashMap::new())),
            allow_exit: AtomicBool::new(false),
            closing_in_progress: AtomicBool::new(false),
            update_operation_active: AtomicBool::new(false),
            frontend_ready: AtomicBool::new(false),
            in_flight_ops: AtomicUsize::new(0),
            starting_model_jobs: AtomicUsize::new(0),
            pending_agent_quit_id: Mutex::new(None),
            window_creating: AtomicBool::new(false),
            tray_autostart: Mutex::new(None),
            pending_exit_failed: Mutex::new(None),
            starting_session: AtomicBool::new(false),
            deleting_sessions: Mutex::new(HashSet::new()),
            window_releasing: AtomicBool::new(false),
            reopen_after_release: AtomicBool::new(false),
            admission: Mutex::new(()),
            agent_server: Mutex::new(None),
            app_handle: Mutex::new(None),
        }))
    }

    pub fn set_app_handle(&self, app_handle: AppHandle) {
        *self.app_handle.lock() = Some(app_handle);
    }

    fn ensure_open(&self) -> AppResult<()> {
        if self.closing_in_progress.load(Ordering::SeqCst) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "应用正在退出，无法开始新任务",
            ));
        }
        if self.update_operation_active.load(Ordering::SeqCst) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "正在下载或安装更新，请稍后再试",
            ));
        }
        if self.window_releasing.load(Ordering::SeqCst) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "窗口正在释放，无法开始新任务",
            ));
        }
        Ok(())
    }

    fn busy(message: impl Into<String>) -> AppError {
        // The protocol error enum does not have a Busy variant; Conflict is
        // translated to the agent-facing "busy" code by agent.rs.
        AppError::new(ErrorCode::Conflict, Stage::Session, message)
    }

    pub fn begin_session_start(self: &Arc<Self>) -> AppResult<SessionStartGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        if self.starting_session.load(Ordering::SeqCst) {
            return Err(Self::busy("录音正在启动"));
        }
        if !self.active_video_jobs.lock().is_empty() {
            return Err(Self::busy("视频导入进行中，无法开始录音"));
        }
        self.starting_session.store(true, Ordering::SeqCst);
        Ok(SessionStartGuard { state: self.clone() })
    }

    pub fn begin_in_flight_op(self: &Arc<Self>) -> AppResult<InFlightGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        self.in_flight_ops.fetch_add(1, Ordering::SeqCst);
        Ok(InFlightGuard { state: self.clone() })
    }

    pub fn begin_model_install(self: &Arc<Self>) -> AppResult<ModelInstallGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        self.starting_model_jobs.fetch_add(1, Ordering::SeqCst);
        Ok(ModelInstallGuard { state: self.clone() })
    }

    pub fn ensure_ai_note_target(&self, session_id: &str) -> AppResult<()> {
        if self.deleting_sessions.lock().contains(session_id) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "会话正在删除，无法进行 AI 整理",
            ));
        }
        let status = self.controller.get_status()?;
        if status
            .active
            .as_ref()
            .map(|active| active.session_id == session_id)
            .unwrap_or(false)
        {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "不能对正在录音的会话进行 AI 整理",
            ));
        }
        let session = self.storage.get_session(session_id)?;
        if matches!(
            session.status,
            SessionStatus::Loading
                | SessionStatus::Live
                | SessionStatus::Pausing
                | SessionStatus::Paused
                | SessionStatus::Stopping
        ) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "会话尚未结束，无法进行 AI 整理",
            ));
        }
        if session.segment_count == 0 {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "该会话暂无已确认字幕，无法进行 AI 整理",
            ));
        }
        Ok(())
    }

    pub fn register_ai_job(
        self: &Arc<Self>,
        job_id: String,
        source: &str,
        session_id: Option<String>,
        cancel: Arc<AtomicBool>,
    ) -> AppResult<JobGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        if !self.active_ai_jobs.lock().is_empty() {
            return Err(Self::busy("已有一个 AI 整理任务正在运行"));
        }
        if let Some(session_id) = &session_id {
            if self.deleting_sessions.lock().contains(session_id) {
                return Err(AppError::new(
                    ErrorCode::InvalidState,
                    Stage::Session,
                    "会话正在删除，无法进行 AI 整理",
                ));
            }
        }
        self.active_ai_jobs.lock().insert(
            job_id.clone(),
            JobRecord {
                job_id: job_id.clone(),
                source: source.to_string(),
                session_id: session_id.clone(),
                cancel,
            },
        );
        drop(_admission);
        self.notify_agent_changed("jobs_changed", session_id.as_deref(), Some(&job_id));
        Ok(JobGuard {
            state: self.clone(),
            kind: JobKind::Ai,
            job_id,
            session_id,
        })
    }

    pub fn register_video_job(
        self: &Arc<Self>,
        job_id: String,
        source: &str,
        cancel: Arc<AtomicBool>,
    ) -> AppResult<JobGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        if !self.active_video_jobs.lock().is_empty() {
            return Err(Self::busy("已有一个视频导入任务正在运行"));
        }
        if self.starting_session.load(Ordering::SeqCst)
            || self.controller.get_status()?.state != SessionState::Idle
        {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "录音进行中，无法导入视频",
            ));
        }
        self.active_video_jobs.lock().insert(
            job_id.clone(),
            JobRecord {
                job_id: job_id.clone(),
                source: source.to_string(),
                session_id: None,
                cancel,
            },
        );
        drop(_admission);
        self.notify_agent_changed("jobs_changed", None, Some(&job_id));
        Ok(JobGuard {
            state: self.clone(),
            kind: JobKind::Video,
            job_id,
            session_id: None,
        })
    }

    pub fn begin_delete_session(self: &Arc<Self>, session_id: &str) -> AppResult<DeleteSessionGuard> {
        let _admission = self.admission.lock();
        self.ensure_open()?;
        if self
            .active_ai_jobs
            .lock()
            .values()
            .any(|job| job.session_id.as_deref() == Some(session_id))
        {
            return Err(Self::busy("该会话正在整理 AI 笔记"));
        }
        if self.deleting_sessions.lock().contains(session_id) {
            return Err(Self::busy("该会话正在删除"));
        }
        self.deleting_sessions.lock().insert(session_id.to_string());
        drop(_admission);
        self.notify_agent_changed("jobs_changed", Some(session_id), None);
        Ok(DeleteSessionGuard {
            state: self.clone(),
            session_id: session_id.to_string(),
        })
    }

    pub fn try_begin_window_release(&self) -> bool {
        let _admission = self.admission.lock();
        if self.window_releasing.load(Ordering::SeqCst) {
            return false;
        }
        if !self.can_release_window(false) {
            return false;
        }
        self.window_releasing.store(true, Ordering::SeqCst);
        true
    }

    pub fn background_jobs_summary(&self) -> Vec<AgentJobSummary> {
        let mut jobs = Vec::new();
        for record in self.active_ai_jobs.lock().values() {
            jobs.push(AgentJobSummary {
                job_id: record.job_id.clone(),
                kind: "ai_note".to_string(),
                source: record.source.clone(),
                session_id: record.session_id.clone(),
            });
        }
        for record in self.active_video_jobs.lock().values() {
            jobs.push(AgentJobSummary {
                job_id: record.job_id.clone(),
                kind: "video_import".to_string(),
                source: record.source.clone(),
                session_id: record.session_id.clone(),
            });
        }
        for job_id in self.active_model_jobs.lock().iter() {
            jobs.push(AgentJobSummary {
                job_id: job_id.clone(),
                kind: "model_install".to_string(),
                source: "gui".to_string(),
                session_id: None,
            });
        }
        jobs.sort_by(|a, b| a.job_id.cmp(&b.job_id));
        jobs
    }

    pub fn has_active_background_jobs(&self) -> bool {
        !self.active_ai_jobs.lock().is_empty()
            || !self.active_video_jobs.lock().is_empty()
            || !self.active_model_jobs.lock().is_empty()
    }

    pub fn notify_agent_changed(&self, kind: &str, session_id: Option<&str>, job_id: Option<&str>) {
        let app = self.app_handle.lock().clone();
        let Some(app) = app else {
            return;
        };
        let Some(window) = app.get_webview_window("main") else {
            return;
        };
        let _ = window.emit(
            "app:agent_changed",
            serde_json::json!({
                "kind": kind,
                "session_id": session_id,
                "job_id": job_id,
            }),
        );
        if let Ok(visible) = window.is_visible() {
            if !visible && self.can_release_window(false) {
                let _ = window.emit("app:prepare_release", ());
            }
        }
    }

    pub fn subscribe(
        self: &Arc<Self>,
        req: SubscribeReq,
        channel: Channel<WireEvent>,
    ) -> AppResult<SubscriptionAck> {
        let subscription = self
            .controller
            .subscribe(&req.client_id, req.session_id.as_deref())?;
        let ack = subscription.ack.clone();
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(1);
        self.subscriptions.lock().insert(
            ack.subscription_id.clone(),
            SubscriptionEntry {
                stop: stop_tx,
                channel: channel.clone(),
            },
        );

        let state = self.clone();
        let subscription_id = ack.subscription_id.clone();
        std::thread::Builder::new()
            .name(format!("ipc-subscription-{subscription_id}"))
            .spawn(move || {
                let receiver: Receiver<_> = subscription.receiver;
                loop {
                    crossbeam_channel::select! {
                        recv(receiver) -> msg => match msg {
                            Ok(event) => {
                                let wire: WireEvent = event.into();
                                if channel.send(wire).is_err() {
                                    break;
                                }
                            }
                            Err(_) => break,
                        },
                        recv(stop_rx) -> _ => break,
                    }
                }
                let _ = state.controller.unsubscribe(&subscription_id);
                state.subscriptions.lock().remove(&subscription_id);
            })
            .map_err(|e| {
                self.subscriptions.lock().remove(&ack.subscription_id);
                let _ = self.controller.unsubscribe(&ack.subscription_id);
                AppError::new(
                    ErrorCode::Internal,
                    Stage::Ipc,
                    format!("failed to spawn subscription forwarding thread: {e}"),
                )
            })?;

        Ok(ack)
    }

    pub fn unsubscribe(&self, subscription_id: &str) -> AppResult<()> {
        let entry = self.subscriptions.lock().remove(subscription_id);
        if let Some(entry) = entry {
            let _ = entry.stop.try_send(());
            self.controller.unsubscribe(subscription_id)?;
        }
        Ok(())
    }

    pub fn clear_subscriptions(&self) {
        let entries: Vec<(String, SubscriptionEntry)> =
            self.subscriptions.lock().drain().collect();
        for (subscription_id, entry) in entries {
            let _ = entry.stop.try_send(());
            let _ = self.controller.unsubscribe(&subscription_id);
        }
    }

    pub fn cancel_active_tasks(&self) {
        self.cancel_active_model_jobs();
        for record in self.active_ai_jobs.lock().values() {
            record.cancel.store(true, Ordering::SeqCst);
        }
        for record in self.active_video_jobs.lock().values() {
            record.cancel.store(true, Ordering::SeqCst);
        }
    }

    pub fn can_release_window(&self, visible: bool) -> bool {
        !self.update_operation_active.load(Ordering::SeqCst) && self.release_ready(visible)
    }

    fn release_ready(&self, visible: bool) -> bool {
        if visible {
            return false;
        }
        if self.closing_in_progress.load(Ordering::SeqCst)
            || self.window_releasing.load(Ordering::SeqCst)
        {
            return false;
        }
        if self.starting_session.load(Ordering::SeqCst)
            || self.starting_model_jobs.load(Ordering::SeqCst) != 0
        {
            return false;
        }
        if !self.deleting_sessions.lock().is_empty() {
            return false;
        }
        if self.in_flight_ops.load(Ordering::SeqCst) != 0 {
            return false;
        }
        if !self.active_ai_jobs.lock().is_empty()
            || !self.active_video_jobs.lock().is_empty()
            || !self.active_model_jobs.lock().is_empty()
        {
            return false;
        }
        match self.controller.get_status() {
            Ok(status) => status.state == SessionState::Idle && status.unsaved_count == 0,
            Err(_) => false,
        }
    }

    pub fn cancel_active_model_jobs(&self) {
        let job_ids: Vec<String> = {
            let mut jobs = self.active_model_jobs.lock();
            jobs.drain().collect()
        };
        for job_id in job_ids {
            let _ = self.models.cancel_job(&job_id);
        }
    }

    pub fn broadcast_error(&self, error: AppError) {
        let event = WireEvent::Error {
            session_id: None,
            generation: None,
            error,
        };
        let channels: Vec<Channel<WireEvent>> = self
            .subscriptions
            .lock()
            .values()
            .map(|entry| entry.channel.clone())
            .collect();
        for channel in channels {
            let _ = channel.send(event.clone());
        }
    }

    fn exit_block_reason(&self) -> Option<String> {
        if self.in_flight_ops.load(Ordering::SeqCst) > 0 {
            return Some("正在处理媒体或图片操作".to_string());
        }
        if self.starting_session.load(Ordering::SeqCst)
            || self.starting_model_jobs.load(Ordering::SeqCst) != 0
            || !self.deleting_sessions.lock().is_empty()
        {
            return Some("会话或模型操作正在进行".to_string());
        }
        if !self.active_ai_jobs.lock().is_empty() {
            return Some("AI 整理任务正在运行".to_string());
        }
        if !self.active_video_jobs.lock().is_empty() {
            return Some("视频导入任务正在运行".to_string());
        }
        if !self.active_model_jobs.lock().is_empty() {
            return Some("模型任务正在运行".to_string());
        }
        None
    }

    /// Report an exit failure to the UI and agent channels without touching the
    /// `closing_in_progress` reservation, which may be held by another flow.
    pub fn notify_exit_failed(
        self: &Arc<Self>,
        app_handle: Option<&AppHandle>,
        message: String,
        unsaved: u64,
    ) {
        let payload = serde_json::json!({
            "message": message.clone(),
            "unsaved_count": unsaved,
        });
        if let Some(app_handle) = app_handle {
            crate::open_main_with_event(app_handle.clone(), Some(("app:exit_failed", payload)));
        }
        self.broadcast_error(AppError::new(
            ErrorCode::InvalidState,
            Stage::Session,
            message,
        ));
    }

    /// Release an exit reservation this flow owns, then notify the failure.
    pub fn release_closing_and_fail(
        self: &Arc<Self>,
        app_handle: Option<&AppHandle>,
        message: String,
        unsaved: u64,
    ) {
        {
            let _admission = self.admission.lock();
            self.closing_in_progress.store(false, Ordering::SeqCst);
        }
        self.notify_exit_failed(app_handle, message, unsaved);
    }

    pub fn start_graceful_exit(self: &Arc<Self>, app_handle: AppHandle) {
        if self.allow_exit.load(Ordering::SeqCst) {
            return;
        }
        {
            let _admission = self.admission.lock();
            if self.closing_in_progress.load(Ordering::SeqCst) {
                return;
            }
            if self.update_operation_active.load(Ordering::SeqCst) {
                let unsaved = self
                    .controller
                    .get_status()
                    .map(|status| status.unsaved_count)
                    .unwrap_or(0);
                drop(_admission);
                self.notify_exit_failed(
                    Some(&app_handle),
                    "正在下载或安装更新，已取消退出。请等待更新完成后再退出。".to_string(),
                    unsaved,
                );
                return;
            }
            if let Some(reason) = self.exit_block_reason() {
                let unsaved = self
                    .controller
                    .get_status()
                    .map(|status| status.unsaved_count)
                    .unwrap_or(0);
                let message = format!(
                    "还有后台任务正在运行，已取消退出：{reason}。请先等待任务完成或取消任务后再退出。"
                );
                drop(_admission);
                self.notify_exit_failed(Some(&app_handle), message, unsaved);
                return;
            }
            self.closing_in_progress.store(true, Ordering::SeqCst);
        }
        self.spawn_graceful_exit(Some(app_handle), Duration::ZERO, false);
    }

    pub fn start_graceful_exit_confirmed(self: &Arc<Self>, app_handle: AppHandle) {
        if self.allow_exit.load(Ordering::SeqCst) {
            return;
        }
        {
            let _admission = self.admission.lock();
            if self.closing_in_progress.load(Ordering::SeqCst) {
                return;
            }
            if self.update_operation_active.load(Ordering::SeqCst) {
                let unsaved = self
                    .controller
                    .get_status()
                    .map(|status| status.unsaved_count)
                    .unwrap_or(0);
                drop(_admission);
                self.notify_exit_failed(
                    Some(&app_handle),
                    "正在下载或安装更新，已取消退出。请等待更新完成后再退出。".to_string(),
                    unsaved,
                );
                return;
            }
            self.closing_in_progress.store(true, Ordering::SeqCst);
        }
        self.cancel_active_tasks();
        self.spawn_graceful_exit(Some(app_handle), Duration::ZERO, true);
    }

    pub fn prepare_for_update(&self) -> AppResult<()> {
        {
            let _admission = self.admission.lock();
            if self.closing_in_progress.load(Ordering::SeqCst)
                || self.window_releasing.load(Ordering::SeqCst)
            {
                return Err(AppError::new(
                    ErrorCode::InvalidState,
                    Stage::Bootstrap,
                    "应用正在退出或准备更新，请稍后再试",
                ));
            }
            if !self.release_ready(false) {
                let message = if let Some(reason) = self.exit_block_reason() {
                    format!("无法安装更新：{reason}，请等待完成后再试")
                } else if let Ok(status) = self.controller.get_status() {
                    if status.unsaved_count > 0 {
                        format!(
                            "当前有 {} 条未保存的转录，请先重试保存、导出或放弃后再更新",
                            status.unsaved_count
                        )
                    } else if status.state != SessionState::Idle {
                        "录音进行中，请先停止录音后再更新".to_string()
                    } else {
                        "当前有操作正在进行，请稍后再试".to_string()
                    }
                } else {
                    "无法确认当前状态，请稍后再试".to_string()
                };
                return Err(AppError::new(
                    ErrorCode::InvalidState,
                    Stage::Bootstrap,
                    message,
                ));
            }
            self.closing_in_progress.store(true, Ordering::SeqCst);
        }
        let outcome = self.controller.shutdown_gracefully(SHUTDOWN_TIMEOUT_MS);
        let ready = match (&outcome, self.controller.get_status()) {
            (Ok(_), Ok(status)) => status.state == SessionState::Idle && status.unsaved_count == 0,
            _ => false,
        };
        if ready {
            self.allow_exit.store(true, Ordering::SeqCst);
            return Ok(());
        }
        self.cancel_update_exit();
        match outcome {
            Err(err) => Err(err),
            Ok(_) => Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Bootstrap,
                "无法确认未保存状态或后台任务已结束，已取消更新",
            )),
        }
    }

    pub fn cancel_update_exit(&self) {
        let _admission = self.admission.lock();
        self.allow_exit.store(false, Ordering::SeqCst);
        self.closing_in_progress.store(false, Ordering::SeqCst);
    }

    pub fn begin_update_operation(&self) -> AppResult<()> {
        if self
            .update_operation_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Bootstrap,
                "已有更新操作正在进行，请稍后再试",
            ));
        }
        if self.closing_in_progress.load(Ordering::SeqCst)
            || self.window_releasing.load(Ordering::SeqCst)
            || self.pending_agent_quit_id.lock().is_some()
        {
            self.update_operation_active.store(false, Ordering::SeqCst);
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Bootstrap,
                "应用正在退出或切换窗口，请稍后再试",
            ));
        }
        Ok(())
    }

    pub fn finish_update_operation(&self) {
        self.update_operation_active.store(false, Ordering::SeqCst);
    }

    /// Reserve shutdown while the caller already holds the admission lock.
    pub fn reserve_agent_quit_locked(&self) -> AppResult<()> {
        if self.closing_in_progress.load(Ordering::SeqCst) {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "应用正在退出",
            ));
        }
        if self.update_operation_active.load(Ordering::SeqCst) {
            return Err(Self::busy("正在下载或安装更新，请稍后再退出"));
        }
        if self.in_flight_ops.load(Ordering::SeqCst) != 0 {
            return Err(Self::busy("正在处理媒体或图片操作"));
        }
        if !self.active_ai_jobs.lock().is_empty()
            || !self.active_video_jobs.lock().is_empty()
            || !self.active_model_jobs.lock().is_empty()
            || self.starting_model_jobs.load(Ordering::SeqCst) != 0
        {
            return Err(Self::busy("后台任务正在运行，请先等待完成或取消"));
        }
        if self.starting_session.load(Ordering::SeqCst)
            || !self.deleting_sessions.lock().is_empty()
        {
            return Err(Self::busy("会话操作正在进行"));
        }
        let status = self.controller.get_status()?;
        if status.state != SessionState::Idle {
            return Err(Self::busy("录音进行中，请先停止录音"));
        }
        if status.unsaved_count > 0 {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "存在未保存的转录，无法退出",
            ));
        }
        self.closing_in_progress.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub fn reserve_agent_quit(&self) -> AppResult<()> {
        let _admission = self.admission.lock();
        self.reserve_agent_quit_locked()
    }

    pub fn spawn_agent_graceful_exit(self: &Arc<Self>, app_handle: Option<AppHandle>) {
        self.spawn_graceful_exit(app_handle, Duration::from_millis(80), false);
    }

    fn spawn_graceful_exit(
        self: &Arc<Self>,
        app_handle: Option<AppHandle>,
        delay: Duration,
        force: bool,
    ) {
        let state = self.clone();
        let app_fail = app_handle.clone();
        let spawned = std::thread::Builder::new()
            .name("localscribe-graceful-exit".to_string())
            .spawn(move || {
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                let outcome = state
                    .controller
                    .shutdown_gracefully(SHUTDOWN_TIMEOUT_MS);
                match outcome {
                    Ok(summary) => match state.controller.get_status() {
                        Err(err) => {
                            let unsaved = summary
                                .as_ref()
                                .map(|summary| summary.unsaved_count)
                                .unwrap_or(0);
                            state.release_closing_and_fail(
                                app_handle.as_ref(),
                                format!("无法确认未保存状态，已取消退出：{}", err.message),
                                unsaved,
                            );
                        }
                        Ok(status) => {
                            let unsaved = summary
                                .as_ref()
                                .map(|summary| summary.unsaved_count)
                                .unwrap_or(0)
                                .max(status.unsaved_count);
                            if unsaved == 0 {
                                if !force {
                                    if let Some(reason) = state.exit_block_reason() {
                                        state.release_closing_and_fail(
                                            app_handle.as_ref(),
                                            format!(
                                                "还有后台任务正在运行，已取消退出：{reason}。请先等待任务完成或取消任务后再退出。"
                                            ),
                                            unsaved,
                                        );
                                        return;
                                    }
                                }
                                if let Some(mut server) = state.agent_server.lock().take() {
                                    server.shutdown();
                                }
                                state.cancel_active_tasks();
                                state.grants.revoke_all();
                                state.clear_subscriptions();
                                state.allow_exit.store(true, Ordering::SeqCst);
                                if let Some(app_handle) = app_handle {
                                    app_handle.exit(0);
                                }
                            } else {
                                state.release_closing_and_fail(
                                    app_handle.as_ref(),
                                    format!(
                                        "还有 {unsaved} 条未保存的转录，已取消退出：请先重试保存或导出未保存内容，确认放弃后再退出。"
                                    ),
                                    unsaved,
                                );
                            }
                        }
                    },
                    Err(err) => {
                        let unsaved = state
                            .controller
                            .get_status()
                            .map(|status| status.unsaved_count)
                            .unwrap_or(0);
                        state.release_closing_and_fail(
                            app_handle.as_ref(),
                            format!("无法安全退出，已取消退出：{}", err.message),
                            unsaved,
                        );
                    }
                }
            });
        if let Err(err) = spawned {
            let unsaved = self
                .controller
                .get_status()
                .map(|status| status.unsaved_count)
                .unwrap_or(0);
            self.release_closing_and_fail(
                app_fail.as_ref(),
                format!("无法启动退出流程，已取消退出：{err}"),
                unsaved,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    use crate::paths::AppPaths;

    fn test_state() -> (tempfile::TempDir, Arc<AppState>) {
        let temp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            data_dir: temp.path().join("data"),
            models_dir: temp.path().join("models"),
            runtime_dir: temp.path().join("runtime"),
            webview2_dir: temp.path().join("webview2"),
            portable: false,
        };
        let state = AppState::new(paths).expect("state");
        (temp, state)
    }

    fn test_channel() -> Channel<WireEvent> {
        Channel::new(|_| Ok::<(), tauri::Error>(()))
    }

    #[test]
    fn subscription_is_cleaned_up_on_unsubscribe_and_clear() {
        let (_temp, state) = test_state();
        let client_id = state.controller.bootstrap().expect("bootstrap").client_id;
        let first = state
            .subscribe(
                SubscribeReq {
                    client_id: client_id.clone(),
                    session_id: None,
                },
                test_channel(),
            )
            .expect("subscribe first");
        assert_eq!(state.subscriptions.lock().len(), 1);

        state.unsubscribe(&first.subscription_id).expect("unsubscribe");
        assert_eq!(state.subscriptions.lock().len(), 0);
        assert!(state
            .controller
            .unsubscribe(&first.subscription_id)
            .is_err());

        let second = state
            .subscribe(
                SubscribeReq {
                    client_id,
                    session_id: None,
                },
                test_channel(),
            )
            .expect("subscribe second");
        state.clear_subscriptions();
        assert_eq!(state.subscriptions.lock().len(), 0);
        assert!(state
            .controller
            .unsubscribe(&second.subscription_id)
            .is_err());
    }

    #[test]
    fn release_window_requires_hidden_idle_and_no_active_work() {
        let (_temp, state) = test_state();
        assert!(!state.can_release_window(true));
        assert!(state.can_release_window(false));

        state.in_flight_ops.store(1, Ordering::SeqCst);
        assert!(!state.can_release_window(false));
        state.in_flight_ops.store(0, Ordering::SeqCst);

        let ai = JobRecord {
            job_id: "ai-1".to_string(),
            source: "gui".to_string(),
            session_id: None,
            cancel: Arc::new(AtomicBool::new(false)),
        };
        state
            .active_ai_jobs
            .lock()
            .insert("ai-1".to_string(), ai);
        assert!(!state.can_release_window(false));
        state.active_ai_jobs.lock().clear();
        assert!(state.can_release_window(false));

        state.active_video_jobs.lock().insert(
            "video-1".to_string(),
            JobRecord {
                job_id: "video-1".to_string(),
                source: "gui".to_string(),
                session_id: None,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        assert!(!state.can_release_window(false));
        state.active_video_jobs.lock().clear();

        state.active_model_jobs.lock().insert("model-1".to_string());
        assert!(!state.can_release_window(false));
        state.active_model_jobs.lock().clear();

        state.starting_session.store(true, Ordering::SeqCst);
        assert!(!state.can_release_window(false));
        state.starting_session.store(false, Ordering::SeqCst);

        state.deleting_sessions.lock().insert("sess-1".to_string());
        assert!(!state.can_release_window(false));
        state.deleting_sessions.lock().clear();
        assert!(state.can_release_window(false));

        state.closing_in_progress.store(true, Ordering::SeqCst);
        assert!(!state.can_release_window(false));
        state.closing_in_progress.store(false, Ordering::SeqCst);
        assert!(state.can_release_window(false));

        state.begin_update_operation().unwrap();
        assert!(!state.can_release_window(false));
        state.finish_update_operation();
        assert!(state.can_release_window(false));
    }

    #[test]
    fn update_operation_rejects_concurrent_downloads_until_finished() {
        let (_temp, state) = test_state();
        state.begin_update_operation().expect("first update starts");
        let err = state
            .begin_update_operation()
            .expect_err("second update must be rejected");
        assert!(err.message.contains("已有更新操作正在进行"));
        state.finish_update_operation();
        state.begin_update_operation().expect("update can retry");
        state.finish_update_operation();
    }

    #[test]
    fn prepare_for_update_rejects_background_jobs_and_resets_on_failure() {
        let (_temp, state) = test_state();

        state.prepare_for_update().expect("prepare idle");
        assert!(state.allow_exit.load(Ordering::SeqCst));
        assert!(state.closing_in_progress.load(Ordering::SeqCst));

        state.cancel_update_exit();
        assert!(!state.allow_exit.load(Ordering::SeqCst));
        assert!(!state.closing_in_progress.load(Ordering::SeqCst));

        state.in_flight_ops.store(1, Ordering::SeqCst);
        let err = state.prepare_for_update().expect_err("in-flight ops block update");
        assert!(err.message.contains("无法安装更新"));
        assert!(!state.allow_exit.load(Ordering::SeqCst));
        assert!(!state.closing_in_progress.load(Ordering::SeqCst));
        state.in_flight_ops.store(0, Ordering::SeqCst);

        state.active_ai_jobs.lock().insert(
            "ai-1".to_string(),
            JobRecord {
                job_id: "ai-1".to_string(),
                source: "gui".to_string(),
                session_id: None,
                cancel: Arc::new(AtomicBool::new(false)),
            },
        );
        let err = state.prepare_for_update().expect_err("active jobs block update");
        assert!(err.message.contains("AI 整理任务正在运行"));
        assert!(!state.closing_in_progress.load(Ordering::SeqCst));
        state.active_ai_jobs.lock().clear();

        state.closing_in_progress.store(true, Ordering::SeqCst);
        assert!(state.prepare_for_update().is_err());
        state.closing_in_progress.store(false, Ordering::SeqCst);
        assert!(state.prepare_for_update().is_ok());
        state.cancel_update_exit();
    }

    #[test]
    fn cancel_active_tasks_sets_all_flags() {
        let (_temp, state) = test_state();
        let ai = Arc::new(AtomicBool::new(false));
        let video = Arc::new(AtomicBool::new(false));
        state.active_ai_jobs.lock().insert(
            "ai".to_string(),
            JobRecord {
                job_id: "ai".to_string(),
                source: "gui".to_string(),
                session_id: None,
                cancel: ai.clone(),
            },
        );
        state.active_video_jobs.lock().insert(
            "video".to_string(),
            JobRecord {
                job_id: "video".to_string(),
                source: "gui".to_string(),
                session_id: None,
                cancel: video.clone(),
            },
        );
        state.cancel_active_tasks();
        assert!(ai.load(Ordering::SeqCst));
        assert!(video.load(Ordering::SeqCst));
    }
}
