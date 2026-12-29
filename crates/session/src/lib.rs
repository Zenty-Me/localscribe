use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering},
        mpsc as std_mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{Receiver, Sender, TryRecvError, TrySendError, bounded, never, select, tick};
use localscribe_audio::{AudioPipeline, AudioPipelineConfig};
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioFormat, AudioLevel, AudioSource, BootstrapPayload,
    CaptureEndReason, CaptureSink, CommittedEvent, CutReason, DeviceChoice, DeviceInfo,
    EditSegmentOutcome, EditSegmentRequest, ErrorCode, ExportFormat, ExportReceipt, ExportRequest,
    GapEvent, InferenceBackend, ModelManager, ModelSet, OpReceipt, PartialCaption,
    RawAudioPacket, RuntimeStatus, RunKey, SelectRevisionRequest, SessionEvent, SessionListPage,
    SessionMetrics, SessionRow, SessionState, SnapshotPage, SnapshotQuery, Stage,
    StartSessionConfig, StatusPayload, StopSignal, StoppedSummary, StorageHandle,
    StreamingAsrEngine, SubscriptionAck, VadEvent, VadScorer, WriteOp, CommitAck, SessionStatus,
    VAD_WINDOW_SAMPLES, PROTOCOL_VERSION,
};
use parking_lot::{Condvar, Mutex};
use uuid::Uuid;

/// Factory closures injected into SessionController so real Windows/ORT/sherpa
/// implementations and deterministic offline mocks share the exact same controller.
pub struct SessionDeps {
    pub storage: Arc<dyn StorageHandle>,
    pub models: Arc<ModelService>,
    pub runtime_status: Arc<dyn Fn() -> RuntimeStatus + Send + Sync>,
    pub list_devices: Arc<dyn Fn() -> AppResult<Vec<DeviceInfo>> + Send + Sync>,
    pub open_audio_source: Arc<dyn Fn(&DeviceChoice) -> AppResult<Box<dyn AudioSource>> + Send + Sync>,
    pub create_vad: Arc<dyn Fn(&ModelSet) -> AppResult<Box<dyn VadScorer + Send>> + Send + Sync>,
    pub create_asr:
        Arc<dyn Fn(&ModelSet, u16) -> AppResult<(Box<dyn StreamingAsrEngine + Send>, InferenceBackend)> + Send + Sync>,
}

pub struct Subscription {
    pub ack: SubscriptionAck,
    pub receiver: Receiver<SessionEvent>,
}

const RAW_QUEUE_CAPACITY: usize = 100;
const CTRL_QUEUE_CAPACITY: usize = 256;
const SUB_QUEUE_CAPACITY: usize = 512;
const ASR_PARTIAL_INTERVAL: Duration = Duration::from_millis(100);
const METRICS_INTERVAL: Duration = Duration::from_secs(1);
const METER_INTERVAL: Duration = Duration::from_millis(100);

struct SubEntry {
    session_id: Option<String>,
    tx: Sender<SessionEvent>,
    resync_scheduled: Arc<AtomicBool>,
}

struct Control {
    client_id: Option<String>,
    generation_counter: u64,
    state_version: u64,
    state: SessionState,
    active: Option<ActiveSession>,
    subscribers: HashMap<String, SubEntry>,
    recovered_sessions: Vec<String>,
    last_stopped: Option<StoppedSummary>,
    unsaved: Vec<UnsavedSegment>,
}

struct Shared {
    deps: SessionDeps,
    control: Mutex<Control>,
    cv: Condvar,
}

struct ActiveSession {
    session_id: String,
    generation: u64,
    epoch: u32,
    config: StartSessionConfig,
    model_version: String,
    backend: InferenceBackend,
    device_id: String,
    device_name: String,
    last_seq: u64,
    saved_segments: u64,
    gap_count: u64,
    gap_ms: u64,
    session_row_created: bool,
    epoch_row_open: bool,
    timeline_ms: u64,
    partial: Option<PartialCaption>,
    last_first_token_ms: Option<u64>,
    model_ready: bool,
    run: Arc<RunRuntime>,
    last_error: Option<AppError>,
}

const REQUESTED_END_PAUSE: u8 = 1;
const REQUESTED_END_STOP: u8 = 2;
const REQUESTED_END_SILENCE_TIMEOUT: u8 = 3;
// Rejects low mic floor noise (~0.0005-0.002) while quiet speech still resets via post-AGC VAD.
const SILENCE_RMS_THRESHOLD: f32 = 0.005;
const SILENCE_SPEECH_PROB_THRESHOLD: f32 = 0.35;
const HUNDRED_NS_PER_MS: u64 = 10_000;

struct RunRuntime {
    run_key: RunKey,
    stop_signal: StopSignal,
    requested_end: AtomicU8, // 0 none, 1 pause, 2 stop, 3 silence_timeout
    cancelled: AtomicBool,
    epoch_end_ms: AtomicU64,
    model_ready: AtomicBool,
    raw_queue_ms: AtomicU64,
    pcm_queue_ms: AtomicU64,
    dropped_frames: AtomicU64,
    decode_wall_ns: AtomicU64,
    decode_audio_ms: AtomicU64,
    capture_reason: Mutex<Option<CaptureEndReason>>,
    capture_error: Mutex<Option<AppError>>,
    device_msg: Mutex<Option<String>>,
    asr_done: AtomicBool,
}

impl RunRuntime {
    fn new(run_key: RunKey, initial_ms: u64) -> Self {
        Self {
            run_key,
            stop_signal: StopSignal::new(),
            requested_end: AtomicU8::new(0),
            cancelled: AtomicBool::new(false),
            epoch_end_ms: AtomicU64::new(initial_ms),
            model_ready: AtomicBool::new(false),
            raw_queue_ms: AtomicU64::new(0),
            pcm_queue_ms: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(0),
            decode_wall_ns: AtomicU64::new(0),
            decode_audio_ms: AtomicU64::new(0),
            capture_reason: Mutex::new(None),
            capture_error: Mutex::new(None),
            device_msg: Mutex::new(None),
            asr_done: AtomicBool::new(false),
        }
    }
}

#[derive(Debug, Clone)]
struct UnsavedSegment {
    op_id: String,
    session_id: String,
    epoch: u32,
    segment_id: String,
    start_ms: u64,
    end_ms: u64,
    text: String,
    cut_reason: CutReason,
    estimated: bool,
}

/// Core session controller coordinating lifecycle actor, audio capture/DSP/ASR threads, and storage.
pub struct SessionController {
    inner: Arc<Shared>,
}

impl SessionController {
    pub fn new(deps: SessionDeps) -> AppResult<Self> {
        let recovered_sessions = deps.storage.recover_interrupted()?;
        Ok(Self {
            inner: Arc::new(Shared {
                deps,
                control: Mutex::new(Control {
                    client_id: None,
                    generation_counter: 0,
                    state_version: 0,
                    state: SessionState::Idle,
                    active: None,
                    subscribers: HashMap::new(),
                    recovered_sessions,
                    last_stopped: None,
                    unsaved: Vec::new(),
                }),
                cv: Condvar::new(),
            }),
        })
    }

    pub fn models(&self) -> &Arc<ModelService> {
        &self.inner.deps.models
    }

    pub fn runtime_status(&self) -> RuntimeStatus {
        (self.inner.deps.runtime_status)()
    }

    pub fn bootstrap(&self) -> AppResult<BootstrapPayload> {
        let client_id = Uuid::new_v4().to_string();
        let models = self.inner.deps.models.catalog()?;
        let runtime = (self.inner.deps.runtime_status)();
        let mut ctrl = self.inner.control.lock();
        ctrl.client_id = Some(client_id.clone());
        let (state, active) = (ctrl.state, active_info(&ctrl));
        let recovered_sessions = ctrl.recovered_sessions.clone();
        Ok(BootstrapPayload {
            protocol_version: PROTOCOL_VERSION,
            client_id,
            state,
            active,
            runtime,
            models,
            recovered_sessions,
        })
    }

    pub fn get_status(&self) -> AppResult<StatusPayload> {
        let ctrl = self.inner.control.lock();
        let active = active_info(&ctrl);
        let current_partial = ctrl.active.as_ref().and_then(|a| a.partial.clone());
        let metrics = ctrl.active.as_ref().map(|a| build_metrics(&ctrl, a));
        Ok(StatusPayload {
            state: ctrl.state,
            active,
            current_partial,
            metrics,
            unsaved_count: ctrl.unsaved.len() as u64,
        })
    }

    pub fn list_devices(&self) -> AppResult<Vec<DeviceInfo>> {
        (self.inner.deps.list_devices)()
    }

    pub fn subscribe(&self, client_id: &str, session_id: Option<&str>) -> AppResult<Subscription> {
        self.subscribe_inner(Caller::Gui(client_id), session_id)
    }

    pub fn subscribe_agent(&self, session_id: Option<&str>) -> AppResult<Subscription> {
        self.subscribe_inner(Caller::Agent, session_id)
    }

    fn subscribe_inner(&self, caller: Caller<'_>, session_id: Option<&str>) -> AppResult<Subscription> {
        let mut ctrl = self.inner.control.lock();
        if let Caller::Gui(client_id) = caller {
            validate_client(&mut ctrl, client_id)?;
        }
        let subscription_id = Uuid::new_v4().to_string();
        let (tx, receiver) = bounded(SUB_QUEUE_CAPACITY);
        let ack = SubscriptionAck {
            subscription_id: subscription_id.clone(),
            state: ctrl.state,
            active: active_info(&ctrl),
            current_partial: ctrl.active.as_ref().and_then(|a| a.partial.clone()),
            last_seq: current_last_seq(&ctrl, session_id),
        };
        ctrl.subscribers.insert(
            subscription_id,
            SubEntry {
                session_id: session_id.map(str::to_string),
                tx,
                resync_scheduled: Arc::new(AtomicBool::new(false)),
            },
        );
        Ok(Subscription { ack, receiver })
    }

    pub fn unsubscribe(&self, subscription_id: &str) -> AppResult<()> {
        let mut ctrl = self.inner.control.lock();
        if ctrl.subscribers.remove(subscription_id).is_some() {
            Ok(())
        } else {
            Err(AppError::new(
                ErrorCode::NotFound,
                Stage::Session,
                "subscription not found",
            ))
        }
    }

    pub fn start_session(
        &self,
        client_id: &str,
        request_id: &str,
        config: StartSessionConfig,
    ) -> AppResult<OpReceipt> {
        self.start_session_inner(Caller::Gui(client_id), request_id, config)
    }

    pub fn start_session_agent(&self, request_id: &str, config: StartSessionConfig) -> AppResult<OpReceipt> {
        self.start_session_inner(Caller::Agent, request_id, config)
    }

    fn start_session_inner(
        &self,
        caller: Caller<'_>,
        request_id: &str,
        config: StartSessionConfig,
    ) -> AppResult<OpReceipt> {
        let mut ctrl = self.inner.control.lock();
        if let Caller::Gui(client_id) = caller {
            validate_client(&mut ctrl, client_id)?;
        }
        if ctrl.active.is_some() || ctrl.state != SessionState::Idle {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "cannot start a session while another is active",
            ));
        }
        if !ctrl.unsaved.is_empty() {
            return Err(unsaved_error(ctrl.unsaved.len() as u64));
        }
        ctrl.generation_counter += 1;
        let generation = ctrl.generation_counter;
        let session_id = format!("sess-{}", Uuid::new_v4());
        let backend = (self.inner.deps.runtime_status)().backend;
        let run_key = RunKey {
            session_id: session_id.clone(),
            epoch: 1,
            generation,
        };
        let run = Arc::new(RunRuntime::new(run_key.clone(), 0));
        let active = ActiveSession {
            session_id: session_id.clone(),
            generation,
            epoch: 1,
            config,
            model_version: String::new(),
            backend,
            device_id: String::new(),
            device_name: String::new(),
            last_seq: 0,
            saved_segments: 0,
            gap_count: 0,
            gap_ms: 0,
            session_row_created: false,
            epoch_row_open: false,
            timeline_ms: 0,
            partial: None,
            last_first_token_ms: None,
            model_ready: false,
            run,
            last_error: None,
        };
        ctrl.active = Some(active);
        broadcast_state(&mut ctrl, SessionState::Loading, Some(run_key), None, None);
        self.inner.cv.notify_all();
        drop(ctrl);
        let shared = self.inner.clone();
        let driver_session = session_id.clone();
        thread::spawn(move || driver_main(shared, driver_session));
        Ok(OpReceipt {
            request_id: request_id.to_string(),
            session_id,
            generation,
            state: SessionState::Loading,
        })
    }

    pub fn pause_session(
        &self,
        client_id: &str,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        self.pause_session_inner(Caller::Gui(client_id), request_id, session_id, generation)
    }

    pub fn pause_session_agent(
        &self,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        self.pause_session_inner(Caller::Agent, request_id, session_id, generation)
    }

    fn pause_session_inner(
        &self,
        caller: Caller<'_>,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        let mut ctrl = self.inner.control.lock();
        if let Caller::Gui(client_id) = caller {
            validate_client(&mut ctrl, client_id)?;
        }
        let state_before = ctrl.state;
        let active = require_active_mut(&mut ctrl, session_id, generation)?;
        if state_before != SessionState::Live {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "pause requires a live session",
            ));
        }
        active.run.requested_end.store(1, Ordering::Release);
        active.run.stop_signal.trigger();
        let run_key = active.run.run_key.clone();
        let device_name = Some(active.device_name.clone());
        broadcast_state(
            &mut ctrl,
            SessionState::Pausing,
            Some(run_key),
            device_name,
            Some("paused".to_string()),
        );
        self.inner.cv.notify_all();
        Ok(OpReceipt {
            request_id: request_id.to_string(),
            session_id: session_id.to_string(),
            generation,
            state: SessionState::Pausing,
        })
    }

    pub fn resume_session(
        &self,
        client_id: &str,
        request_id: &str,
        session_id: &str,
        generation: u64,
        device: Option<DeviceChoice>,
    ) -> AppResult<OpReceipt> {
        self.resume_session_inner(Caller::Gui(client_id), request_id, session_id, generation, device)
    }

    pub fn resume_session_agent(
        &self,
        request_id: &str,
        session_id: &str,
        generation: u64,
        device: Option<DeviceChoice>,
    ) -> AppResult<OpReceipt> {
        self.resume_session_inner(Caller::Agent, request_id, session_id, generation, device)
    }

    fn resume_session_inner(
        &self,
        caller: Caller<'_>,
        request_id: &str,
        session_id: &str,
        generation: u64,
        device: Option<DeviceChoice>,
    ) -> AppResult<OpReceipt> {
        let mut ctrl = self.inner.control.lock();
        if let Caller::Gui(client_id) = caller {
            validate_client(&mut ctrl, client_id)?;
        }
        let state = ctrl.state;
        let active = require_active_mut(&mut ctrl, session_id, generation)?;
        if state != SessionState::Paused {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "resume requires a paused session",
            ));
        }
        if let Some(device) = device {
            active.config.device = device;
        }
        active.epoch += 1;
        let epoch = active.epoch;
        let run_key = RunKey {
            session_id: session_id.to_string(),
            epoch,
            generation,
        };
        active.run = Arc::new(RunRuntime::new(run_key.clone(), active.timeline_ms));
        active.partial = None;
        active.model_ready = false;
        let device_name = Some(active.device_name.clone());
        broadcast_state(
            &mut ctrl,
            SessionState::Loading,
            Some(run_key),
            device_name,
            None,
        );
        self.inner.cv.notify_all();
        Ok(OpReceipt {
            request_id: request_id.to_string(),
            session_id: session_id.to_string(),
            generation,
            state: SessionState::Loading,
        })
    }

    pub fn stop_session(
        &self,
        client_id: &str,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        self.stop_session_inner(Caller::Gui(client_id), request_id, session_id, generation)
    }

    pub fn stop_session_agent(
        &self,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        self.stop_session_inner(Caller::Agent, request_id, session_id, generation)
    }

    fn stop_session_inner(
        &self,
        caller: Caller<'_>,
        request_id: &str,
        session_id: &str,
        generation: u64,
    ) -> AppResult<OpReceipt> {
        let mut ctrl = self.inner.control.lock();
        if let Caller::Gui(client_id) = caller {
            validate_client(&mut ctrl, client_id)?;
        }
        if ctrl.active.is_none() {
            if let Some(summary) = ctrl
                .last_stopped
                .as_ref()
                .filter(|s| s.session_id == session_id)
            {
                if summary.generation != generation {
                    return Err(stale_generation());
                }
                return Ok(OpReceipt {
                    request_id: request_id.to_string(),
                    session_id: session_id.to_string(),
                    generation,
                    state: SessionState::Idle,
                });
            }
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "no active session matches this session id",
            ));
        }
        let state_before = ctrl.state;
        if state_before == SessionState::Stopping {
            let _ = require_active_mut(&mut ctrl, session_id, generation)?;
        } else {
            let active = require_active_mut(&mut ctrl, session_id, generation)?;
            let run = active.run.clone();
            let device_name = Some(active.device_name.clone());
            if state_before == SessionState::Loading {
                run.cancelled.store(true, Ordering::Release);
            }
            run.requested_end.store(2, Ordering::Release);
            run.stop_signal.trigger();
            let run_key = run.run_key.clone();
            broadcast_state(
                &mut ctrl,
                SessionState::Stopping,
                Some(run_key),
                device_name,
                Some("stopped".to_string()),
            );
            self.inner.cv.notify_all();
        }
        let receipt_state = ctrl.state;
        Ok(OpReceipt {
            request_id: request_id.to_string(),
            session_id: session_id.to_string(),
            generation,
            state: receipt_state,
        })
    }

    pub fn wait_until_stopped(
        &self,
        session_id: &str,
        timeout_ms: u64,
    ) -> AppResult<StoppedSummary> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let shared = &self.inner;
        {
            let mut ctrl = shared.control.lock();
            if let Some(active) = ctrl.active.as_ref() {
                if active.session_id != session_id {
                    return Err(AppError::new(
                        ErrorCode::InvalidState,
                        Stage::Session,
                        "another session is active",
                    ));
                }
                if ctrl.state != SessionState::Stopping {
                    let run = active.run.clone();
                    if ctrl.state == SessionState::Loading {
                        run.cancelled.store(true, Ordering::Release);
                    }
                    run.requested_end.store(2, Ordering::Release);
                    run.stop_signal.trigger();
                    let run_key = run.run_key.clone();
                    let device_name = Some(active.device_name.clone());
                    broadcast_state(
                        &mut ctrl,
                        SessionState::Stopping,
                        Some(run_key),
                        device_name,
                        Some("stopped".to_string()),
                    );
                    shared.cv.notify_all();
                }
            } else if let Some(summary) = ctrl
                .last_stopped
                .as_ref()
                .filter(|s| s.session_id == session_id)
            {
                let unsaved = ctrl
                    .unsaved
                    .iter()
                    .filter(|u| u.session_id == session_id)
                    .count() as u64;
                let total = unsaved.max(summary.unsaved_count);
                if total > 0 {
                    return Err(unsaved_error(total));
                }
                return Ok(summary.clone());
            } else {
                return Err(AppError::new(
                    ErrorCode::InvalidState,
                    Stage::Session,
                    "no matching stopped session",
                ));
            }
        }
        loop {
            let mut ctrl = shared.control.lock();
            let active_gone = ctrl
                .active
                .as_ref()
                .map(|a| a.session_id != session_id)
                .unwrap_or(true);
            if active_gone
                && let Some(summary) = ctrl
                    .last_stopped
                    .as_ref()
                    .filter(|s| s.session_id == session_id)
            {
                let unsaved = ctrl
                    .unsaved
                    .iter()
                    .filter(|u| u.session_id == session_id)
                    .count() as u64;
                let total = unsaved.max(summary.unsaved_count);
                if total > 0 {
                    return Err(unsaved_error(total));
                }
                return Ok(summary.clone());
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(AppError::new(
                    ErrorCode::Timeout,
                    Stage::Session,
                    format!("timed out waiting for session {session_id} to stop"),
                ));
            }
            let wait = (deadline - now).min(Duration::from_millis(50));
            shared.cv.wait_for(&mut ctrl, wait);
        }
    }

    pub fn shutdown_gracefully(&self, timeout_ms: u64) -> AppResult<Option<StoppedSummary>> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let shared = &self.inner;
        let wait_session = {
            let mut ctrl = shared.control.lock();
            if let Some(active) = ctrl.active.as_ref() {
                let sid = active.session_id.clone();
                if ctrl.state != SessionState::Stopping {
                    let run = active.run.clone();
                    if ctrl.state == SessionState::Loading {
                        run.cancelled.store(true, Ordering::Release);
                    }
                    run.requested_end.store(2, Ordering::Release);
                    run.stop_signal.trigger();
                    let run_key = run.run_key.clone();
                    let device_name = Some(active.device_name.clone());
                    broadcast_state(
                        &mut ctrl,
                        SessionState::Stopping,
                        Some(run_key),
                        device_name,
                        Some("stopped".to_string()),
                    );
                    shared.cv.notify_all();
                }
                Some(sid)
            } else {
                if !ctrl.unsaved.is_empty() {
                    return Err(AppError::new(
                        ErrorCode::StorageIoFailed,
                        Stage::Session,
                        format!("{} unsaved segments remain", ctrl.unsaved.len()),
                    ));
                }
                return Ok(None);
            }
        };
        let sid = wait_session.expect("active session exists");
        let deadline_wait = |shared: &Arc<Shared>| -> AppResult<StoppedSummary> {
            loop {
                let mut ctrl = shared.control.lock();
                let active_gone = ctrl
                    .active
                    .as_ref()
                    .map(|a| a.session_id != sid)
                    .unwrap_or(true);
                if active_gone
                    && let Some(summary) = ctrl
                        .last_stopped
                        .as_ref()
                        .filter(|s| s.session_id == sid)
                {
                    if summary.unsaved_count > 0 || !ctrl.unsaved.is_empty() {
                        return Err(unsaved_error(summary.unsaved_count.max(ctrl.unsaved.len() as u64)));
                    }
                    return Ok(summary.clone());
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(AppError::new(
                        ErrorCode::Timeout,
                        Stage::Session,
                        "timed out waiting for graceful shutdown",
                    ));
                }
                let wait = (deadline - now).min(Duration::from_millis(50));
                shared.cv.wait_for(&mut ctrl, wait);
            }
        };
        deadline_wait(shared).map(Some)
    }

    pub fn retry_save(&self) -> AppResult<u64> {
        let items: Vec<UnsavedSegment> = self.inner.control.lock().unsaved.clone();
        if items.is_empty() {
            return Ok(0);
        }
        let mut saved = 0u64;
        let mut first_error: Option<AppError> = None;
        for item in items {
            let op = WriteOp::CommitLiveSegment {
                op_id: item.op_id.clone(),
                session_id: item.session_id.clone(),
                epoch: item.epoch,
                segment_id: item.segment_id.clone(),
                start_ms: item.start_ms,
                end_ms: item.end_ms,
                text: item.text.clone(),
                cut_reason: item.cut_reason,
                estimated: item.estimated,
            };
            let result = self.inner.deps.storage.write(op);
            match result {
                Ok(ack) => {
                    let mut ctrl = self.inner.control.lock();
                    ctrl.unsaved.retain(|u| u.op_id != item.op_id);
                    if let Some(active) = ctrl
                        .active
                        .as_mut()
                        .filter(|a| a.session_id == item.session_id)
                    {
                        active.last_seq = ack.last_seq;
                        active.saved_segments += 1;
                    }
                    if let Some(summary) = ctrl
                        .last_stopped
                        .as_mut()
                        .filter(|s| s.session_id == item.session_id)
                    {
                        summary.unsaved_count = summary.unsaved_count.saturating_sub(1);
                        summary.last_seq = ack.last_seq;
                        summary.saved_count += 1;
                    }
                    for ev in &ack.events {
                        ctrl.broadcast(
                            Some(&item.session_id),
                            SessionEvent::Durable(ev.clone()),
                            true,
                        );
                    }
                    saved += 1;
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if saved == 0
            && let Some(err) = first_error
        {
            return Err(err);
        }
        Ok(saved)
    }

    pub fn export_unsaved(
        &self,
        target_path: PathBuf,
        overwrite_confirmed: bool,
    ) -> AppResult<ExportReceipt> {
        let (items, last_seq) = {
            let ctrl = self.inner.control.lock();
            let last_seq = ctrl
                .active
                .as_ref()
                .map(|a| a.last_seq)
                .unwrap_or(0);
            (ctrl.unsaved.clone(), last_seq)
        };
        if path_exists(&target_path) && !overwrite_confirmed {
            return Err(AppError::new(
                ErrorCode::ExportTargetExists,
                Stage::Export,
                format!("export target already exists: {}", target_path.display()),
            ));
        }
        let mut body = String::from("# LocalScribe unsaved segments\n\n");
        for item in &items {
            body.push_str(&format!(
                "## session {} · epoch {} · {}–{} ms · {:?}\n\n{}\n\n",
                item.session_id, item.epoch, item.start_ms, item.end_ms, item.cut_reason, item.text
            ));
        }
        let parent = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(export_io_error)?;
        let tmp = parent.join(format!(".localscribe-export-{}.tmp", Uuid::new_v4()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            use std::io::Write;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(export_io_error(err));
        }
        if path_exists(&target_path) {
            if !overwrite_confirmed {
                let _ = fs::remove_file(&tmp);
                return Err(AppError::new(
                    ErrorCode::ExportTargetExists,
                    Stage::Export,
                    format!("export target already exists: {}", target_path.display()),
                ));
            }
            if let Err(err) = fs::remove_file(&target_path) {
                let _ = fs::remove_file(&tmp);
                return Err(export_io_error(err));
            }
        }
        if let Err(err) = fs::rename(&tmp, &target_path) {
            let _ = fs::remove_file(&tmp);
            return Err(export_io_error(err));
        }
        Ok(ExportReceipt {
            path: target_path.to_string_lossy().into_owned(),
            format: ExportFormat::Markdown,
            last_seq,
            segment_count: items.len() as u64,
        })
    }

    pub fn discard_unsaved(&self) -> AppResult<u64> {
        let mut ctrl = self.inner.control.lock();
        let count = ctrl.unsaved.len() as u64;
        ctrl.unsaved.clear();
        if let Some(summary) = ctrl.last_stopped.as_mut() {
            summary.unsaved_count = 0;
        }
        Ok(count)
    }

    pub fn ack_render(
        &self,
        _session_id: &str,
        _generation: u64,
        _segment_id: &str,
        _update: u32,
    ) -> AppResult<()> {
        Ok(())
    }

    pub fn list_sessions(&self, cursor: Option<&str>, limit: u16) -> AppResult<SessionListPage> {
        self.inner.deps.storage.list_sessions(cursor, limit)
    }

    pub fn search_sessions(
        &self,
        query: Option<&str>,
        cursor: Option<&str>,
        limit: u16,
    ) -> AppResult<SessionListPage> {
        self.inner.deps.storage.search_sessions(query, cursor, limit)
    }

    pub fn rename_session(
        &self,
        session_id: &str,
        title: String,
        op_id: Option<String>,
    ) -> AppResult<SessionRow> {
        let trimmed = title.trim().to_string();
        if trimmed.is_empty() {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                Stage::Session,
                "会话标题不能为空",
            ));
        }
        let op = WriteOp::RenameSession {
            op_id: op_id.unwrap_or_else(|| format!("rename:{session_id}:{}", uuid::Uuid::new_v4())),
            session_id: session_id.to_string(),
            title: trimmed.clone(),
        };
        let ack = self.inner.deps.storage.write(op)?;
        let mut ctrl = self.inner.control.lock();
        if let Some(active) = ctrl
            .active
            .as_mut()
            .filter(|a| a.session_id == session_id)
        {
            active.last_seq = ack.last_seq;
            active.config.title = Some(trimmed);
        }
        let mut updated_row = None;
        for ev in &ack.events {
            if let localscribe_protocol::DurableEvent::SessionChanged { session } = &ev.data {
                updated_row = Some(session.clone());
            }
            ctrl.broadcast(Some(session_id), SessionEvent::Durable(ev.clone()), true);
        }
        drop(ctrl);
        match updated_row {
            Some(row) => Ok(row),
            None => self.inner.deps.storage.get_session(session_id),
        }
    }

    pub fn get_session(&self, session_id: &str) -> AppResult<SessionRow> {
        self.inner.deps.storage.get_session(session_id)
    }

    pub fn get_snapshot(&self, query: &SnapshotQuery) -> AppResult<SnapshotPage> {
        self.inner.deps.storage.snapshot(query)
    }

    pub fn get_changes(
        &self,
        session_id: &str,
        after_seq: u64,
        limit: u16,
    ) -> AppResult<Vec<CommittedEvent>> {
        self.inner.deps.storage.changes(session_id, after_seq, limit)
    }

    pub fn list_revisions(
        &self,
        session_id: &str,
        segment_id: &str,
    ) -> AppResult<Vec<localscribe_protocol::RevisionRow>> {
        self.inner.deps.storage.list_revisions(session_id, segment_id)
    }

    pub fn edit_segment(&self, req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome> {
        self.inner.deps.storage.edit_segment(req)
    }

    pub fn select_revision(&self, req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome> {
        self.inner.deps.storage.select_revision(req)
    }

    pub fn delete_session(
        &self,
        session_id: &str,
        expected_last_seq: Option<u64>,
    ) -> AppResult<()> {
        let ctrl = self.inner.control.lock();
        if ctrl
            .active
            .as_ref()
            .map(|a| a.session_id == session_id)
            .unwrap_or(false)
        {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Session,
                "cannot delete an active session",
            ));
        }
        let op = WriteOp::DeleteSession {
            op_id: format!("delete:{session_id}:{}", expected_last_seq.unwrap_or(0)),
            session_id: session_id.to_string(),
            expected_last_seq,
        };
        drop(ctrl);
        let ack = self.inner.deps.storage.write(op)?;
        let mut ctrl = self.inner.control.lock();
        if ctrl
            .last_stopped
            .as_ref()
            .map(|s| s.session_id == session_id)
            .unwrap_or(false)
        {
            ctrl.last_stopped = None;
        }
        ctrl.unsaved.retain(|u| u.session_id != session_id);
        for ev in &ack.events {
            ctrl.broadcast(
                Some(session_id),
                SessionEvent::Durable(ev.clone()),
                true,
            );
        }
        ctrl.broadcast(
            Some(session_id),
            SessionEvent::SessionDeleted {
                session_id: session_id.to_string(),
            },
            true,
        );
        Ok(())
    }

    pub fn export_session(&self, req: &ExportRequest) -> AppResult<ExportReceipt> {
        self.inner.deps.storage.export(req)
    }

    pub fn list_notes(&self, session_id: &str) -> AppResult<Vec<localscribe_protocol::SessionNoteRow>> {
        self.inner.deps.storage.list_notes(session_id)
    }

    pub fn save_note(
        &self,
        req: localscribe_protocol::SaveNoteRequest,
    ) -> AppResult<localscribe_protocol::SessionNoteRow> {
        self.inner.deps.storage.save_note(req)
    }

    pub fn update_note(
        &self,
        req: localscribe_protocol::UpdateNoteRequest,
    ) -> AppResult<localscribe_protocol::SessionNoteRow> {
        self.inner.deps.storage.update_note(req)
    }

    pub fn delete_note(&self, note_id: &str) -> AppResult<()> {
        self.inner.deps.storage.delete_note(note_id)
    }

    pub fn export_note(&self, req: &localscribe_protocol::ExportNoteRequest) -> AppResult<ExportReceipt> {
        self.inner.deps.storage.export_note(req)
    }

    pub fn import_video_session(
        &self,
        req: localscribe_protocol::ImportVideoSessionRequest,
    ) -> AppResult<SessionRow> {
        self.inner.deps.storage.import_video_session(req)
    }
}

enum Caller<'a> {
    Gui(&'a str),
    Agent,
}

fn validate_client(ctrl: &mut Control, client_id: &str) -> AppResult<()> {
    if client_id.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Session,
            "client id must not be empty",
        ));
    }
    match &ctrl.client_id {
        Some(current) if current != client_id => Err(AppError::new(
            ErrorCode::StaleClient,
            Stage::Session,
            "stale client id",
        )),
        Some(_) => Ok(()),
        None => {
            ctrl.client_id = Some(client_id.to_string());
            Ok(())
        }
    }
}

fn stale_generation() -> AppError {
    AppError::new(
        ErrorCode::StaleGeneration,
        Stage::Session,
        "stale session generation",
    )
}

fn unsaved_error(count: u64) -> AppError {
    AppError::new(
        ErrorCode::StorageIoFailed,
        Stage::Session,
        format!("{count} unsaved segments remain"),
    )
}

fn require_active_mut<'a>(
    ctrl: &'a mut Control,
    session_id: &str,
    generation: u64,
) -> AppResult<&'a mut ActiveSession> {
    let matches = ctrl
        .active
        .as_ref()
        .map(|a| a.session_id == session_id)
        .unwrap_or(false);
    if !matches {
        return Err(AppError::new(
            ErrorCode::InvalidState,
            Stage::Session,
            "session id does not match the active session",
        ));
    }
    if ctrl.active.as_ref().is_some_and(|a| a.generation != generation) {
        return Err(stale_generation());
    }
    Ok(ctrl.active.as_mut().expect("checked active"))
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn export_io_error(err: std::io::Error) -> AppError {
    AppError::new(
        ErrorCode::ExportFailed,
        Stage::Export,
        format!("export failed: {err}"),
    )
}

impl Control {
    fn broadcast(&mut self, session_id: Option<&str>, event: SessionEvent, durable: bool) {
        let mut slow = Vec::new();
        for (id, sub) in self.subscribers.iter_mut() {
            let matches = sub.session_id.is_none()
                || session_id.is_none()
                || sub.session_id.as_deref() == session_id;
            if !matches {
                continue;
            }
            if durable {
                if sub.resync_scheduled.load(Ordering::Acquire) {
                    continue;
                }
                match sub.tx.try_send(event.clone()) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        sub.resync_scheduled.store(true, Ordering::Release);
                        slow.push((
                            id.clone(),
                            sub.tx.clone(),
                            sub.session_id.clone(),
                            sub.resync_scheduled.clone(),
                        ));
                    }
                    Err(TrySendError::Disconnected(_)) => {}
                }
            } else {
                let _ = sub.tx.try_send(event.clone());
            }
        }
        for (_, tx, filter, flag) in slow {
            thread::spawn(move || {
                let ev = SessionEvent::ResyncRequired { session_id: filter };
                loop {
                    match tx.send_timeout(ev.clone(), Duration::from_secs(5)) {
                        Ok(()) => {
                            flag.store(false, Ordering::Release);
                            break;
                        }
                        Err(crossbeam_channel::SendTimeoutError::Timeout(_)) => continue,
                        Err(crossbeam_channel::SendTimeoutError::Disconnected(_)) => {
                            flag.store(false, Ordering::Release);
                            break;
                        }
                    }
                }
            });
        }
    }
}

fn broadcast_state(
    ctrl: &mut Control,
    state: SessionState,
    run: Option<RunKey>,
    device_name: Option<String>,
    reason: Option<String>,
) -> u64 {
    ctrl.state = state;
    ctrl.state_version += 1;
    let version = ctrl.state_version;
    let session_id = run.as_ref().map(|r| r.session_id.clone());
    ctrl.broadcast(
        session_id.as_deref(),
        SessionEvent::State {
            run,
            version,
            state,
            device_name,
            reason,
        },
        true,
    );
    version
}

fn current_last_seq(ctrl: &Control, session_id: Option<&str>) -> u64 {
    if let Some(active) = &ctrl.active {
        return active.last_seq;
    }
    ctrl.last_stopped
        .as_ref()
        .filter(|s| session_id.map(|id| id == s.session_id).unwrap_or(true))
        .map(|s| s.last_seq)
        .unwrap_or(0)
}

fn active_info(ctrl: &Control) -> Option<localscribe_protocol::ActiveSessionInfo> {
    let active = ctrl.active.as_ref()?;
    let unsaved_count = ctrl
        .unsaved
        .iter()
        .filter(|u| u.session_id == active.session_id)
        .count() as u64;
    Some(localscribe_protocol::ActiveSessionInfo {
        session_id: active.session_id.clone(),
        generation: active.generation,
        epoch: active.epoch,
        device_id: active.device_id.clone(),
        device_name: active.device_name.clone(),
        model_id: active.config.model_id.clone(),
        precision: active.config.precision,
        backend: active.backend,
        state: ctrl.state,
        last_seq: active.last_seq,
        unsaved_count,
    })
}

fn build_metrics(ctrl: &Control, active: &ActiveSession) -> SessionMetrics {
    let run = &active.run;
    let wall_ns = run.decode_wall_ns.load(Ordering::Acquire);
    let audio_ns = run.decode_audio_ms.load(Ordering::Acquire) * 1_000_000;
    let decode_rtf = if audio_ns > 0 {
        wall_ns as f32 / audio_ns as f32
    } else {
        0.0
    };
    let unsaved_segments = ctrl
        .unsaved
        .iter()
        .filter(|u| u.session_id == active.session_id)
        .count() as u64;
    SessionMetrics {
        elapsed_ms: run
            .epoch_end_ms
            .load(Ordering::Acquire)
            .max(active.timeline_ms),
        raw_queue_ms: run.raw_queue_ms.load(Ordering::Acquire),
        pcm_queue_ms: run.pcm_queue_ms.load(Ordering::Acquire),
        dropped_frames: run.dropped_frames.load(Ordering::Acquire),
        gap_count: active.gap_count,
        total_gap_ms: active.gap_ms,
        decode_rtf,
        last_first_token_ms: active.last_first_token_ms,
        backend: active.backend,
        model_ready: active.model_ready,
        saved_segments: active.saved_segments,
        unsaved_segments,
    }
}

fn emit_metrics(shared: &Arc<Shared>, run: &Arc<RunRuntime>) {
    let mut ctrl = shared.control.lock();
    let Some(active) = ctrl.active.as_ref().filter(|a| a.session_id == run.run_key.session_id) else {
        return;
    };
    let metrics = build_metrics(&ctrl, active);
    let event_key = run.run_key.clone();
    let sid = event_key.session_id.clone();
    ctrl.broadcast(
        Some(&sid),
        SessionEvent::Metrics {
            run: event_key,
            metrics,
        },
        false,
    );
}

fn emit_error_event(shared: &Arc<Shared>, run: &Arc<RunRuntime>, error: AppError) {
    let mut ctrl = shared.control.lock();
    ctrl.broadcast(
        Some(&run.run_key.session_id),
        SessionEvent::Error {
            run: Some(run.run_key.clone()),
            error,
        },
        true,
    );
}

fn set_error_for_session(
    shared: &Arc<Shared>,
    session_id: &str,
    run: &Arc<RunRuntime>,
    error: AppError,
) {
    run.cancelled.store(true, Ordering::Release);
    run.requested_end.store(2, Ordering::Release);
    run.stop_signal.trigger();
    let mut ctrl = shared.control.lock();
    let already_error = ctrl.state == SessionState::Error;
    let mut device_name = None;
    if let Some(active) = ctrl.active.as_mut().filter(|a| a.session_id == session_id) {
        active.last_error = Some(error.clone());
        active.partial = None;
        device_name = Some(active.device_name.clone());
    }
    if !already_error {
        broadcast_state(
            &mut ctrl,
            SessionState::Error,
            Some(run.run_key.clone()),
            device_name,
            Some(error.message.clone()),
        );
        ctrl.broadcast(
            Some(session_id),
            SessionEvent::Error {
                run: Some(run.run_key.clone()),
                error,
            },
            true,
        );
    }
    shared.cv.notify_all();
}

fn apply_ack<F>(shared: &Arc<Shared>, session_id: &str, ack: CommitAck, update: F)
where
    F: FnOnce(&mut ActiveSession, &CommitAck),
{
    let mut ctrl = shared.control.lock();
    if let Some(active) = ctrl
        .active
        .as_mut()
        .filter(|a| a.session_id == session_id)
    {
        active.last_seq = ack.last_seq;
        update(active, &ack);
    }
    for ev in &ack.events {
        ctrl.broadcast(
            Some(session_id),
            SessionEvent::Durable(ev.clone()),
            true,
        );
    }
    shared.cv.notify_all();
}

struct Prepared {
    asr: Box<dyn StreamingAsrEngine + Send>,
    vad: Box<dyn VadScorer + Send>,
    backend: InferenceBackend,
    model_version: String,
}

struct OwnedPacket {
    seq: u64,
    frames: u32,
    device_pos: Option<u64>,
    qpc_100ns: Option<u64>,
    flags: u32,
    bytes: Vec<u8>,
}

enum ControlMsg {
    Dropped { dropped_frames: u64 },
    Heartbeat { now_100ns: u64, through_seq: u64 },
    EndOfInput(localscribe_protocol::EndOfInput),
}

#[derive(Clone)]
enum QueuedAsr {
    Event(VadEvent),
    Eof,
}

struct AsrState {
    events: VecDeque<QueuedAsr>,
    audio_count: usize,
    isolating: bool,
    closed: bool,
}

struct AsrQueue {
    max_audio: usize,
    state: Mutex<AsrState>,
    cv: Condvar,
}

impl AsrQueue {
    fn new(max_audio: usize) -> Self {
        Self {
            max_audio: max_audio.max(1),
            state: Mutex::new(AsrState {
                events: VecDeque::new(),
                audio_count: 0,
                isolating: false,
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn try_push_audio(&self, ev: QueuedAsr) -> bool {
        let mut state = self.state.lock();
        if state.closed {
            return true;
        }
        if state.isolating || state.audio_count >= self.max_audio {
            return false;
        }
        state.events.push_back(ev);
        state.audio_count += 1;
        self.cv.notify_one();
        true
    }

    fn push_control(&self, ev: QueuedAsr) {
        let mut state = self.state.lock();
        if state.closed {
            return;
        }
        state.events.push_back(ev);
        self.cv.notify_one();
    }

    fn push_eof(&self) {
        let mut state = self.state.lock();
        if state.closed {
            return;
        }
        state.closed = true;
        state.events.push_back(QueuedAsr::Eof);
        self.cv.notify_all();
    }

    fn pop_timeout(&self, timeout: Duration) -> Option<QueuedAsr> {
        let mut state = self.state.lock();
        if state.events.is_empty() {
            self.cv.wait_for(&mut state, timeout);
        }
        let ev = state.events.pop_front()?;
        if matches!(ev, QueuedAsr::Event(VadEvent::Audio(_))) {
            state.audio_count = state.audio_count.saturating_sub(1);
        }
        Some(ev)
    }

    fn audio_count(&self) -> usize {
        self.state.lock().audio_count
    }

    fn is_isolating(&self) -> bool {
        self.state.lock().isolating
    }

    fn max_audio(&self) -> usize {
        self.max_audio
    }

    fn set_isolating(&self, value: bool) {
        self.state.lock().isolating = value;
    }
}

struct DynVad(Box<dyn VadScorer + Send>);

impl VadScorer for DynVad {
    fn score(&mut self, samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        self.0.score(samples)
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

/// Wraps any `StreamingAsrEngine` with pitch-preserving WSOLA time-stretching
/// when playback speed compensation (1.25x..2.0x) is enabled.
struct SpeedCompensatedAsr {
    inner: Box<dyn StreamingAsrEngine + Send>,
    speed_x100: u16,
    pending: Vec<f32>,
    raw_utterance: Vec<f32>,
}

impl SpeedCompensatedAsr {
    fn new(inner: Box<dyn StreamingAsrEngine + Send>, speed_x100: u16) -> Self {
        Self {
            inner,
            speed_x100,
            pending: Vec::with_capacity(16_000),
            raw_utterance: Vec::with_capacity(16_000 * 16),
        }
    }
}

impl StreamingAsrEngine for SpeedCompensatedAsr {
    fn warmup(&mut self) -> AppResult<()> {
        self.inner.warmup()
    }

    fn begin(&mut self) -> AppResult<()> {
        self.pending.clear();
        self.raw_utterance.clear();
        self.inner.begin()
    }

    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>> {
        // Retain raw utterance (capped at 25s pre-stretch) for seamless whole-utterance finalization.
        const MAX_RAW_SAMPLES: usize = 25 * 16_000;
        let rem = MAX_RAW_SAMPLES.saturating_sub(self.raw_utterance.len());
        self.raw_utterance
            .extend_from_slice(&samples[..samples.len().min(rem)]);

        // For LLM-based engines (e.g. Qwen3-ASR) under sped-up playback, skip redundant
        // chunked partial decodes and decode the whole seamlessly WSOLA-stretched sentence once on finish().
        if self.inner.skip_sped_up_partials() {
            return Ok(None);
        }

        self.pending.extend_from_slice(samples);
        const CHUNK: usize = 12_800; // 0.8s @ 16kHz for fewer partial seam boundaries
        let mut latest = None;
        while self.pending.len() >= CHUNK {
            let block: Vec<f32> = self.pending.drain(..CHUNK).collect();
            let stretched =
                localscribe_audio::wsola::stretch_for_playback_speed(&block, self.speed_x100);
            if let Some(text) = self.inner.push(&stretched)? {
                latest = Some(text);
            }
        }
        Ok(latest)
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        let raw = std::mem::take(&mut self.raw_utterance);
        let tail = std::mem::take(&mut self.pending);
        if !raw.is_empty() {
            let full_stretched =
                localscribe_audio::wsola::stretch_for_playback_speed(&raw, self.speed_x100);
            if let Some(res) = self.inner.finish_with_audio(&full_stretched) {
                return res;
            }
        }
        if !tail.is_empty() {
            let stretched =
                localscribe_audio::wsola::stretch_for_playback_speed(&tail, self.speed_x100);
            let _ = self.inner.push(&stretched)?;
        }
        self.inner.finish()
    }

    fn abort(&mut self) {
        self.pending.clear();
        self.raw_utterance.clear();
        self.inner.abort();
    }

    fn max_queue_frames(&self) -> usize {
        self.inner.max_queue_frames()
    }
}

fn driver_main(shared: Arc<Shared>, session_id: String) {
    loop {
        let state = {
            let ctrl = shared.control.lock();
            if ctrl.state != SessionState::Idle
                && ctrl
                    .active
                    .as_ref()
                    .map(|a| a.session_id != session_id)
                    .unwrap_or(true)
            {
                return;
            }
            ctrl.state
        };
        match state {
            SessionState::Idle => return,
            SessionState::Stopping => {
                finalize_stop(&shared, &session_id);
            }
            SessionState::Error => {
                park_state(&shared, SessionState::Error);
            }
            SessionState::Paused => {
                park_state(&shared, SessionState::Paused);
            }
            SessionState::Pausing => {
                let run = {
                    let ctrl = shared.control.lock();
                    ctrl.active
                        .as_ref()
                        .filter(|a| a.session_id == session_id)
                        .map(|a| (a.run.clone(), a.device_name.clone()))
                };
                if let Some((run, device_name)) = run {
                    close_epoch_pause(
                        &shared,
                        &session_id,
                        &run,
                        device_name,
                        "paused",
                        "paused",
                    );
                }
            }
            SessionState::Loading => {
                load_and_run_epoch(&shared, &session_id);
            }
            SessionState::Live => {
                let info = {
                    let ctrl = shared.control.lock();
                    ctrl.active
                        .as_ref()
                        .filter(|a| a.session_id == session_id)
                        .map(|a| {
                            (
                                a.run.clone(),
                                a.device_name.clone(),
                                a.run.capture_error.lock().clone(),
                                *a.run.capture_reason.lock(),
                            )
                        })
                };
                let Some((run, device_name, capture_error, reason)) = info else {
                    return;
                };
                if let Some(err) = capture_error {
                    set_error_for_session(&shared, &session_id, &run, err);
                    continue;
                }
                match reason {
                    Some(CaptureEndReason::DeviceLost) => {
                        close_epoch_pause(
                            &shared,
                            &session_id,
                            &run,
                            device_name,
                            "device_lost",
                            "device_lost",
                        );
                    }
                    Some(CaptureEndReason::DefaultDeviceChanged) => {
                        close_epoch_pause(
                            &shared,
                            &session_id,
                            &run,
                            device_name,
                            "default_device_changed",
                            "default_device_changed",
                        );
                    }
                    _ => {
                        park_state(&shared, SessionState::Live);
                    }
                }
            }
        }
    }
}

fn park_state(shared: &Arc<Shared>, state: SessionState) {
    let mut ctrl = shared.control.lock();
    while ctrl.state == state {
        shared.cv.wait(&mut ctrl);
    }
}

fn still_loading(shared: &Arc<Shared>, run: &Arc<RunRuntime>) -> bool {
    let ctrl = shared.control.lock();
    ctrl.state == SessionState::Loading
        && !run.cancelled.load(Ordering::Acquire)
        && run.requested_end.load(Ordering::Acquire) == 0
}

fn load_and_run_epoch(shared: &Arc<Shared>, session_id: &str) {
    let snapshot = {
        let ctrl = shared.control.lock();
        let Some(active) = ctrl
            .active
            .as_ref()
            .filter(|a| a.session_id == session_id)
        else {
            return;
        };
        Some((
            active.run.clone(),
            active.config.clone(),
            active.epoch,
            active.timeline_ms,
            active.session_row_created,
            active.epoch_row_open,
        ))
    };
    let Some((run, config, epoch, timeline_ms, session_row_created, _epoch_row_open)) = snapshot
    else {
        return;
    };
    let (tx, rx) = std_mpsc::channel::<AppResult<Prepared>>();
    {
        let models = shared.deps.models.clone();
        let runtime_status = shared.deps.runtime_status.clone();
        let create_vad = shared.deps.create_vad.clone();
        let create_asr = shared.deps.create_asr.clone();
        let config = config.clone();
        thread::spawn(move || {
            let result = (|| -> AppResult<Prepared> {
                let status = runtime_status();
                if status.backend != InferenceBackend::Mock && !status.ready {
                    return Err(AppError::new(
                        ErrorCode::RuntimeMissing,
                        Stage::Runtime,
                        status
                            .error
                            .unwrap_or_else(|| "runtime is not ready".to_string()),
                    ));
                }
                let model_set = models.resolve(&config.model_id, config.precision)?;
                let (asr_raw, backend) = create_asr(&model_set, config.asr_threads)?;
                let mut asr: Box<dyn StreamingAsrEngine + Send> =
                    if config.playback_speed_x100 > 105 {
                        Box::new(SpeedCompensatedAsr::new(asr_raw, config.playback_speed_x100))
                    } else {
                        asr_raw
                    };
                let vad = create_vad(&model_set)?;
                asr.warmup()?;
                Ok(Prepared {
                    asr,
                    vad,
                    backend,
                    model_version: model_set.version,
                })
            })();
            let _ = tx.send(result);
        });
    }
    let prepared = loop {
        match rx.try_recv() {
            Ok(result) => break result,
            Err(std_mpsc::TryRecvError::Empty) => {}
            Err(std_mpsc::TryRecvError::Disconnected) => {
                break Err(AppError::new(
                    ErrorCode::Internal,
                    Stage::Session,
                    "preparation worker disconnected",
                ));
            }
        }
        let ctrl = shared.control.lock();
        if ctrl.state != SessionState::Loading
            || run.cancelled.load(Ordering::Acquire)
            || run.requested_end.load(Ordering::Acquire) != 0
        {
            return;
        }
        drop(ctrl);
        thread::sleep(Duration::from_millis(5));
    };
    let prepared = match prepared {
        Ok(prepared) => prepared,
        Err(err) => {
            if !still_loading(shared, &run) {
                return;
            }
            set_error_for_session(shared, session_id, &run, err);
            return;
        }
    };
    if !still_loading(shared, &run) {
        return;
    }
    let mut source = match (shared.deps.open_audio_source)(&config.device) {
        Ok(source) => source,
        Err(err) => {
            if still_loading(shared, &run) {
                set_error_for_session(shared, session_id, &run, err);
            }
            return;
        }
    };
    let opened = match source.open(&config.device) {
        Ok(opened) => opened,
        Err(err) => {
            if still_loading(shared, &run) {
                set_error_for_session(shared, session_id, &run, err);
            }
            return;
        }
    };
    if !still_loading(shared, &run) {
        return;
    }
    if !session_row_created {
        let op = WriteOp::CreateSession {
            op_id: format!("create:{session_id}"),
            session_id: session_id.to_string(),
            title: config
                .title
                .clone()
                .unwrap_or_else(|| "未命名会话".to_string()),
            model_id: config.model_id.clone(),
            model_version: prepared.model_version.clone(),
            precision: config.precision,
            backend: prepared.backend,
        };
        match shared.deps.storage.write(op) {
            Ok(ack) => {
                apply_ack(shared, session_id, ack, |active, _| {
                    active.session_row_created = true;
                });
            }
            Err(err) => {
                if still_loading(shared, &run) {
                    set_error_for_session(shared, session_id, &run, err);
                }
                return;
            }
        }
    }
    if !still_loading(shared, &run) {
        return;
    }
    let open_op = WriteOp::OpenEpoch {
        op_id: format!("open:{session_id}:{epoch}"),
        session_id: session_id.to_string(),
        epoch,
        device_id: opened.device_id.clone(),
        device_name: opened.device_name.clone(),
        source_sample_rate: opened.format.rate,
        source_channels: opened.format.channels,
        start_ms: timeline_ms,
    };
    match shared.deps.storage.write(open_op) {
        Ok(ack) => {
            apply_ack(shared, session_id, ack, |active, _| {
                active.epoch_row_open = true;
            });
        }
        Err(err) => {
            if still_loading(shared, &run) {
                set_error_for_session(shared, session_id, &run, err);
            }
            return;
        }
    }
    if !still_loading(shared, &run) {
        return;
    }
    {
        let mut ctrl = shared.control.lock();
        if ctrl.state != SessionState::Loading {
            return;
        }
        let Some(active) = ctrl
            .active
            .as_mut()
            .filter(|a| a.session_id == session_id)
        else {
            return;
        };
        active.device_id = opened.device_id.clone();
        active.device_name = opened.device_name.clone();
        active.backend = prepared.backend;
        active.model_version = prepared.model_version.clone();
        active.model_ready = true;
        run.model_ready.store(true, Ordering::Release);
        run.epoch_end_ms
            .store(active.timeline_ms.max(run.epoch_end_ms.load(Ordering::Acquire)), Ordering::Release);
        let device_name = Some(opened.device_name.clone());
        let run_key = run.run_key.clone();
        broadcast_state(
            &mut ctrl,
            SessionState::Live,
            Some(run_key),
            device_name,
            None,
        );
        shared.cv.notify_all();
    }
    let source_format = opened.format;
    let (raw_tx, raw_rx) = bounded::<OwnedPacket>(RAW_QUEUE_CAPACITY);
    let (ctrl_tx, ctrl_rx) = bounded::<ControlMsg>(CTRL_QUEUE_CAPACITY);
    let asr_queue = Arc::new(AsrQueue::new(prepared.asr.max_queue_frames()));
    let run_capture = run.clone();
    let ctrl_tx_capture = ctrl_tx.clone();
    let capture_handle = thread::spawn(move || {
        capture_thread(source, raw_tx, ctrl_tx_capture, run_capture);
    });
    let dsp_state = DspState::new(
        shared.clone(),
        run.clone(),
        session_id.to_string(),
        epoch,
        source_format,
        timeline_ms,
        config.playback_speed_x100,
        config.silence_timeout_ms,
        DynVad(prepared.vad),
        asr_queue.clone(),
    );
    let dsp_handle = thread::spawn(move || {
        dsp_thread(dsp_state, raw_rx, ctrl_rx);
    });
    let asr_run = run.clone();
    let asr_shared = shared.clone();
    let asr_session = session_id.to_string();
    let asr_handle = thread::spawn(move || {
        asr_thread(
            asr_shared,
            asr_run,
            prepared.asr,
            asr_queue,
            asr_session,
            epoch,
        );
    });
    let _ = capture_handle.join();
    let _ = dsp_handle.join();
    let _ = asr_handle.join();
}

fn close_epoch_pause(
    shared: &Arc<Shared>,
    session_id: &str,
    run: &Arc<RunRuntime>,
    device_name: String,
    end_reason: &str,
    state_reason: &str,
) {
    let ctrl_snapshot = {
        let ctrl = shared.control.lock();
        let Some(active) = ctrl
            .active
            .as_ref()
            .filter(|a| a.session_id == session_id)
        else {
            return;
        };
        Some((
            active.epoch,
            active.epoch_row_open,
            active.session_row_created,
            active.timeline_ms,
        ))
    };
    let Some((epoch, epoch_row_open, session_row_created, timeline_ms)) = ctrl_snapshot else {
        return;
    };
    let end_ms = run
        .epoch_end_ms
        .load(Ordering::Acquire)
        .max(timeline_ms);
    if session_row_created && epoch_row_open {
        let op = WriteOp::CloseEpoch {
            op_id: format!("close:{session_id}:{epoch}:{end_ms}"),
            session_id: session_id.to_string(),
            epoch,
            end_ms,
            end_reason: end_reason.to_string(),
        };
        match shared.deps.storage.write(op) {
            Ok(ack) => {
                apply_ack(shared, session_id, ack, |active, _| {
                    active.epoch_row_open = false;
                    active.timeline_ms = end_ms;
                    active.model_ready = true;
                });
            }
            Err(err) => {
                set_error_for_session(shared, session_id, run, err);
                return;
            }
        }
    } else {
        let mut ctrl = shared.control.lock();
        if let Some(active) = ctrl
            .active
            .as_mut()
            .filter(|a| a.session_id == session_id)
        {
            active.timeline_ms = end_ms;
        }
    }
    let mut ctrl = shared.control.lock();
    let Some(active) = ctrl
        .active
        .as_mut()
        .filter(|a| a.session_id == session_id)
    else {
        return;
    };
    active.timeline_ms = end_ms;
    active.partial = None;
    let run_key = run.run_key.clone();
    broadcast_state(
        &mut ctrl,
        SessionState::Paused,
        Some(run_key),
        Some(device_name),
        Some(state_reason.to_string()),
    );
    shared.cv.notify_all();
}

fn finalize_stop(shared: &Arc<Shared>, session_id: &str) {
    let snapshot = {
        let ctrl = shared.control.lock();
        let Some(active) = ctrl
            .active
            .as_ref()
            .filter(|a| a.session_id == session_id)
        else {
            return;
        };
        (
            active.run.clone(),
            active.epoch,
            active.generation,
            active.timeline_ms,
            active.device_name.clone(),
            active.session_row_created,
            active.epoch_row_open,
            active.last_error.clone(),
        )
    };
    let (
        run,
        epoch,
        generation,
        timeline_ms,
        device_name,
        session_row_created,
        epoch_row_open,
        last_error,
    ) = snapshot;
    let end_ms = run
        .epoch_end_ms
        .load(Ordering::Acquire)
        .max(timeline_ms);
    let end_reason = if let Some(err) = last_error.as_ref() {
        format!("error: {}", err.message)
    } else if run.requested_end.load(Ordering::Acquire) == REQUESTED_END_SILENCE_TIMEOUT {
        "silence_timeout".to_string()
    } else {
        "stopped".to_string()
    };
    if session_row_created {
        let status = if last_error.is_some() {
            SessionStatus::Error
        } else {
            SessionStatus::Completed
        };
        let op = WriteOp::FinishSession {
            op_id: format!("finish:{session_id}:{generation}:{epoch}:{end_ms}"),
            session_id: session_id.to_string(),
            epoch: if epoch_row_open { Some(epoch) } else { None },
            end_ms,
            status,
            end_reason: end_reason.clone(),
        };
        match shared.deps.storage.write(op) {
            Ok(ack) => {
                apply_ack(shared, session_id, ack, |active, _| {
                    active.epoch_row_open = false;
                    active.timeline_ms = end_ms;
                });
            }
            Err(err) => {
                set_error_for_session(shared, session_id, &run, err);
                return;
            }
        }
    }
    let mut ctrl = shared.control.lock();
    let Some(active) = ctrl.active.take() else {
        return;
    };
    if active.session_id != session_id {
        ctrl.active = Some(active);
        return;
    }
    let unsaved_count = ctrl
        .unsaved
        .iter()
        .filter(|u| u.session_id == session_id)
        .count() as u64;
    let summary = StoppedSummary {
        session_id: session_id.to_string(),
        generation,
        last_seq: active.last_seq,
        saved_count: active.saved_segments,
        gap_count: active.gap_count,
        gap_ms: active.gap_ms,
        unsaved_count,
        end_reason: Some(end_reason.clone()),
    };
    ctrl.last_stopped = Some(summary.clone());
    let run_key = run.run_key.clone();
    let idle_reason = (end_reason == "silence_timeout").then_some(end_reason);
    broadcast_state(
        &mut ctrl,
        SessionState::Idle,
        Some(run_key),
        Some(device_name),
        idle_reason,
    );
    ctrl.broadcast(
        Some(session_id),
        SessionEvent::Stopped(summary),
        true,
    );
    shared.cv.notify_all();
}

fn capture_thread(
    mut source: Box<dyn AudioSource>,
    raw_tx: Sender<OwnedPacket>,
    ctrl_tx: Sender<ControlMsg>,
    run: Arc<RunRuntime>,
) {
    let mut sink = CaptureSinkImpl {
        raw_tx,
        ctrl_tx: ctrl_tx.clone(),
        run: run.clone(),
        pending_gap: 0,
        last_enqueued_seq: 0,
    };
    let result = source.run(&mut sink, &run.stop_signal);
    let mapped = match &result {
        Err(err) => {
            *run.capture_error.lock() = Some(err.clone());
            CaptureEndReason::Error
        }
        Ok(original) => {
            match run.requested_end.load(Ordering::Acquire) {
                REQUESTED_END_PAUSE => CaptureEndReason::Paused,
                REQUESTED_END_STOP | REQUESTED_END_SILENCE_TIMEOUT => CaptureEndReason::Stopped,
                _ => *original,
            }
        }
    };
    *run.capture_reason.lock() = Some(mapped);
    let pending_gap = if sink.pending_gap > 0 {
        Some(GapEvent {
            start_ms: 0,
            end_ms: 0,
            dropped_frames: sink.pending_gap,
            reason: "raw_queue_full".to_string(),
        })
    } else {
        None
    };
    let _ = ctrl_tx.send(ControlMsg::EndOfInput(localscribe_protocol::EndOfInput {
        last_enqueued_seq: sink.last_enqueued_seq,
        pending_gap,
        reason: mapped,
    }));
}

struct CaptureSinkImpl {
    raw_tx: Sender<OwnedPacket>,
    ctrl_tx: Sender<ControlMsg>,
    run: Arc<RunRuntime>,
    pending_gap: u64,
    last_enqueued_seq: u64,
}

impl CaptureSinkImpl {
    fn flush_pending_gap(&mut self) -> bool {
        if self.pending_gap == 0 {
            return true;
        }
        let frames = self.pending_gap;
        match self.ctrl_tx.try_send(ControlMsg::Dropped {
            dropped_frames: frames,
        }) {
            Ok(()) => {
                self.pending_gap = 0;
                true
            }
            Err(TrySendError::Full(_)) => false,
            Err(TrySendError::Disconnected(_)) => {
                self.pending_gap = 0;
                true
            }
        }
    }
}

impl CaptureSink for CaptureSinkImpl {
    fn packet(&mut self, packet: RawAudioPacket<'_>) {
        if !self.flush_pending_gap() {
            let frames = u64::from(packet.frames);
            self.pending_gap += frames;
            self.run.dropped_frames.fetch_add(frames, Ordering::Relaxed);
            return;
        }
        let owned = OwnedPacket {
            seq: packet.seq,
            frames: packet.frames,
            device_pos: packet.device_pos,
            qpc_100ns: packet.qpc_100ns,
            flags: packet.flags,
            bytes: packet.bytes.to_vec(),
        };
        match self.raw_tx.try_send(owned) {
            Ok(()) => {
                self.last_enqueued_seq = packet.seq;
            }
            Err(TrySendError::Full(_)) => {
                let frames = u64::from(packet.frames);
                self.pending_gap += frames;
                self.run.dropped_frames.fetch_add(frames, Ordering::Relaxed);
            }
            Err(TrySendError::Disconnected(_)) => {}
        }
    }

    fn heartbeat(&mut self, now_100ns: u64, through_seq: u64) {
        let _ = self.ctrl_tx.send_timeout(
            ControlMsg::Heartbeat {
                now_100ns,
                through_seq,
            },
            Duration::from_millis(10),
        );
    }

    fn device_event(&mut self, _reason: CaptureEndReason, message: &str) {
        *self.run.device_msg.lock() = Some(message.to_string());
    }
}

struct DspState {
    shared: Arc<Shared>,
    run: Arc<RunRuntime>,
    session_id: String,
    epoch: u32,
    format: AudioFormat,
    epoch_offset_ms: u64,
    playback_speed_x100: u16,
    silence_timeout_ms: u64,
    silence_origin_qpc_100ns: Option<u64>,
    last_sound_qpc_100ns: Option<u64>,
    last_sound_wall: Instant,
    silence_triggered: bool,
    vad: Option<DynVad>,
    pipeline: Option<AudioPipeline<DynVad>>,
    last_processed_seq: u64,
    queued_heartbeats: Vec<(u64, u64)>,
    pre_dropped: u64,
    isolation_dropped: u64,
    asr_queue: Arc<AsrQueue>,
    last_meter: Option<Instant>,
}

impl DspState {
    #[allow(clippy::too_many_arguments)]
    fn new(
        shared: Arc<Shared>,
        run: Arc<RunRuntime>,
        session_id: String,
        epoch: u32,
        format: AudioFormat,
        epoch_offset_ms: u64,
        playback_speed_x100: u16,
        silence_timeout_ms: u64,
        vad: DynVad,
        asr_queue: Arc<AsrQueue>,
    ) -> Self {
        Self {
            shared,
            run,
            session_id,
            epoch,
            format,
            epoch_offset_ms,
            playback_speed_x100,
            silence_timeout_ms,
            silence_origin_qpc_100ns: None,
            last_sound_qpc_100ns: None,
            last_sound_wall: Instant::now(),
            silence_triggered: false,
            vad: Some(vad),
            pipeline: None,
            last_processed_seq: 0,
            queued_heartbeats: Vec::new(),
            pre_dropped: 0,
            isolation_dropped: 0,
            asr_queue,
            last_meter: None,
        }
    }

    fn note_sound(&mut self, qpc_100ns: Option<u64>) {
        self.last_sound_wall = Instant::now();
        if let Some(qpc) = qpc_100ns {
            self.silence_origin_qpc_100ns.get_or_insert(qpc);
            self.last_sound_qpc_100ns = Some(
                self.last_sound_qpc_100ns
                    .map_or(qpc, |prev| prev.max(qpc)),
            );
        }
    }

    fn note_silence_at(&mut self, qpc_100ns: Option<u64>) {
        if self.silence_timeout_ms == 0 || self.silence_triggered {
            return;
        }
        let Some(qpc) = qpc_100ns else {
            return;
        };
        let origin = *self.silence_origin_qpc_100ns.get_or_insert(qpc);
        let anchor = self.last_sound_qpc_100ns.unwrap_or(origin);
        let silent_ms = qpc.saturating_sub(anchor) / HUNDRED_NS_PER_MS;
        if silent_ms >= self.silence_timeout_ms {
            self.trigger_silence_timeout();
        }
    }

    fn check_wall_silence(&mut self) {
        if self.silence_timeout_ms == 0 || self.silence_triggered {
            return;
        }
        if self.last_sound_wall.elapsed() >= Duration::from_millis(self.silence_timeout_ms) {
            self.trigger_silence_timeout();
        }
    }

    fn trigger_silence_timeout(&mut self) {
        if self.silence_triggered {
            return;
        }
        self.silence_triggered = true;
        let mut ctrl = self.shared.control.lock();
        if ctrl.state != SessionState::Live {
            return;
        }
        let Some(active) = ctrl
            .active
            .as_ref()
            .filter(|a| a.session_id == self.session_id && Arc::ptr_eq(&a.run, &self.run))
        else {
            return;
        };
        if self
            .run
            .requested_end
            .compare_exchange(
                0,
                REQUESTED_END_SILENCE_TIMEOUT,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            return;
        }
        self.run.stop_signal.trigger();
        let run_key = self.run.run_key.clone();
        let device_name = Some(active.device_name.clone());
        broadcast_state(
            &mut ctrl,
            SessionState::Stopping,
            Some(run_key),
            device_name,
            Some("silence_timeout".to_string()),
        );
        self.shared.cv.notify_all();
    }

    fn update_queue_metrics(&self) {
        let count = self.asr_queue.audio_count() as u64;
        self.run
            .pcm_queue_ms
            .store(count.saturating_mul(20), Ordering::Relaxed);
    }

    fn ensure_pipeline(&mut self, qpc_100ns: u64) {
        if self.pipeline.is_some() {
            return;
        }
        let Some(vad) = self.vad.take() else {
            return;
        };
        match AudioPipeline::new(
            self.format,
            self.epoch_offset_ms,
            qpc_100ns,
            vad,
            AudioPipelineConfig::for_live_session(self.playback_speed_x100),
        ) {
            Ok(pipeline) => {
                self.pipeline = Some(pipeline);
                if self.pre_dropped > 0 {
                    let dropped = self.pre_dropped;
                    self.pre_dropped = 0;
                    self.record_drop_now(dropped, "raw_queue_full");
                }
            }
            Err(err) => {
                emit_error_event(&self.shared, &self.run, err);
            }
        }
    }

    fn record_drop_now(&mut self, dropped_frames: u64, reason: &str) {
        if dropped_frames == 0 {
            return;
        }
        let Some(pipeline) = self.pipeline.as_mut() else {
            self.pre_dropped += dropped_frames;
            return;
        };
        let output = pipeline.record_dropped_frames(dropped_frames, reason);
        self.run.epoch_end_ms.store(
            pipeline.current_ms().max(self.epoch_offset_ms),
            Ordering::Release,
        );
        let events = output.events;
        self.forward_output_events(events);
    }

    fn forward_output_events(&mut self, events: Vec<VadEvent>) {
        for event in events {
            match event {
                VadEvent::Begin {
                    segment_id,
                    span,
                    feed_from,
                    speech_from,
                    start_ms,
                    estimated,
                } => {
                    let namespaced = format!("e{}-{segment_id}", self.epoch);
                    self.asr_queue.push_control(QueuedAsr::Event(VadEvent::Begin {
                        segment_id: namespaced,
                        span,
                        feed_from,
                        speech_from,
                        start_ms,
                        estimated,
                    }));
                }
                VadEvent::Audio(frame) => {
                    let frames = self.format.rate as u64 * u64::from(frame.valid) / 16_000;
                    let frames = frames.max(1);
                    if !self
                        .asr_queue
                        .try_push_audio(QueuedAsr::Event(VadEvent::Audio(frame.clone())))
                    {
                        self.run.dropped_frames.fetch_add(frames, Ordering::Relaxed);
                        if !self.asr_queue.is_isolating() {
                            self.asr_queue.set_isolating(true);
                            self.record_drop_now(frames, "asr_queue_full");
                        } else {
                            self.isolation_dropped += frames;
                        }
                    }
                }
                VadEvent::End {
                    segment_id,
                    span,
                    feed_to,
                    speech_to,
                    end_ms,
                    reason,
                } => {
                    let namespaced = format!("e{}-{segment_id}", self.epoch);
                    self.asr_queue
                        .push_control(QueuedAsr::Event(VadEvent::End {
                            segment_id: namespaced,
                            span,
                            feed_to,
                            speech_to,
                            end_ms,
                            reason,
                        }));
                }
                VadEvent::Gap(gap) => {
                    self.asr_queue
                        .push_control(QueuedAsr::Event(VadEvent::Gap(gap)));
                }
            }
        }
        self.update_queue_metrics();
        self.maybe_recover_isolation();
    }

    fn maybe_recover_isolation(&mut self) {
        if !self.asr_queue.is_isolating() {
            return;
        }
        if self.asr_queue.audio_count() > self.asr_queue.max_audio() / 2 {
            return;
        }
        let dropped = self.isolation_dropped;
        self.isolation_dropped = 0;
        self.asr_queue.set_isolating(false);
        if dropped == 0 {
            return;
        }
        let Some(pipeline) = self.pipeline.as_mut() else {
            return;
        };
        let output = pipeline.record_dropped_frames(dropped, "asr_queue_full");
        self.run.epoch_end_ms.store(
            pipeline.current_ms().max(self.epoch_offset_ms),
            Ordering::Release,
        );
        self.forward_output_events(output.events);
    }

    fn emit_meter(&mut self, level: Option<AudioLevel>) {
        let Some(level) = level else {
            return;
        };
        let now = Instant::now();
        if let Some(last) = self.last_meter
            && now.duration_since(last) < METER_INTERVAL
        {
            return;
        }
        self.last_meter = Some(now);
        let mut ctrl = self.shared.control.lock();
        ctrl.broadcast(
            Some(&self.session_id),
            SessionEvent::Meter {
                run: self.run.run_key.clone(),
                level,
            },
            false,
        );
    }

    fn process_output(&mut self, events: Vec<VadEvent>, level: Option<AudioLevel>) {
        if let Some(pipeline) = self.pipeline.as_ref() {
            self.run.epoch_end_ms.store(
                pipeline.current_ms().max(self.epoch_offset_ms),
                Ordering::Release,
            );
        }
        self.forward_output_events(events);
        self.emit_meter(level);
    }

    fn process_packet(&mut self, packet: OwnedPacket) {
        if self.pipeline.is_none() {
            self.ensure_pipeline(packet.qpc_100ns.unwrap_or(0));
        }
        let packet_end_qpc = packet.qpc_100ns.map(|qpc| {
            let dur_100ns = if self.format.rate == 0 {
                0
            } else {
                (u128::from(packet.frames) * 10_000_000 / u128::from(self.format.rate))
                    .min(u128::from(u64::MAX)) as u64
            };
            qpc.saturating_add(dur_100ns)
        });
        let Some(pipeline) = self.pipeline.as_mut() else {
            return;
        };
        let raw = RawAudioPacket {
            seq: packet.seq,
            frames: packet.frames,
            device_pos: packet.device_pos,
            qpc_100ns: packet.qpc_100ns,
            flags: packet.flags,
            bytes: &packet.bytes,
        };
        match pipeline.process_packet(raw) {
            Ok(output) => {
                self.last_processed_seq = packet.seq;
                let has_sound = output
                    .events
                    .iter()
                    .any(|e| matches!(e, VadEvent::Begin { .. } | VadEvent::Audio(_)))
                    || output.level.is_some_and(|l| {
                        l.speech_active
                            || l.speech_prob >= SILENCE_SPEECH_PROB_THRESHOLD
                            || l.rms >= SILENCE_RMS_THRESHOLD
                    });
                self.process_output(output.events, output.level);
                if has_sound {
                    self.note_sound(packet_end_qpc);
                } else {
                    self.note_silence_at(packet_end_qpc);
                }
                self.drain_ready_heartbeats();
            }
            Err(err) => {
                emit_error_event(&self.shared, &self.run, err);
            }
        }
    }

    fn handle_heartbeat(&mut self, now_100ns: u64, through_seq: u64) {
        if self.pipeline.is_none() && through_seq == 0 {
            self.ensure_pipeline(now_100ns);
        }
        if self.pipeline.is_none() || self.last_processed_seq < through_seq {
            self.queued_heartbeats.push((now_100ns, through_seq));
            return;
        }
        let Some(pipeline) = self.pipeline.as_mut() else {
            return;
        };
        match pipeline.process_heartbeat(now_100ns, through_seq) {
            Ok(output) => {
                let has_voice = output
                    .events
                    .iter()
                    .any(|e| matches!(e, VadEvent::Begin { .. } | VadEvent::Audio(_)))
                    || output.level.is_some_and(|l| l.speech_active);
                self.process_output(output.events, output.level);
                if has_voice {
                    self.note_sound(Some(now_100ns));
                } else {
                    self.note_silence_at(Some(now_100ns));
                }
            }
            Err(err) => {
                emit_error_event(&self.shared, &self.run, err);
            }
        }
    }

    fn drain_ready_heartbeats(&mut self) {
        let mut remaining = Vec::new();
        let ready = std::mem::take(&mut self.queued_heartbeats);
        for (now, through) in ready {
            if self.pipeline.is_some() && self.last_processed_seq >= through {
                self.handle_heartbeat(now, through);
            } else {
                remaining.push((now, through));
            }
        }
        self.queued_heartbeats = remaining;
    }

    fn handle_control(&mut self, msg: ControlMsg) {
        match msg {
            ControlMsg::Dropped { dropped_frames } => {
                if self.pipeline.is_some() {
                    self.record_drop_now(dropped_frames, "raw_queue_full");
                } else {
                    self.pre_dropped += dropped_frames;
                }
            }
            ControlMsg::Heartbeat {
                now_100ns,
                through_seq,
            } => self.handle_heartbeat(now_100ns, through_seq),
            ControlMsg::EndOfInput(_) => {}
        }
    }

    fn finish_eoi(&mut self, eoi: localscribe_protocol::EndOfInput, raw_rx: &Receiver<OwnedPacket>) {
        if eoi.reason != CaptureEndReason::Stopped
            || self.run.requested_end.load(Ordering::Acquire) != 0
        {
            self.silence_triggered = true;
        }
        while let Ok(packet) = raw_rx.try_recv() {
            self.process_packet(packet);
        }
        if let Some(gap) = eoi.pending_gap
            && gap.dropped_frames > 0
        {
            if self.pipeline.is_some() {
                self.record_drop_now(gap.dropped_frames, "raw_queue_full");
            }
        }
        let cut_reason = match eoi.reason {
            CaptureEndReason::Paused => CutReason::Pause,
            CaptureEndReason::Stopped => CutReason::Stop,
            CaptureEndReason::DeviceLost | CaptureEndReason::DefaultDeviceChanged => {
                CutReason::DeviceLost
            }
            CaptureEndReason::Error => CutReason::Stop,
        };
        if let Some(pipeline) = self.pipeline.as_mut() {
            match pipeline.flush(cut_reason) {
                Ok(output) => {
                    self.run.epoch_end_ms.store(
                        pipeline.current_ms().max(self.epoch_offset_ms),
                        Ordering::Release,
                    );
                    self.forward_output_events(output.events);
                    self.emit_meter(output.level);
                }
                Err(err) => emit_error_event(&self.shared, &self.run, err),
            }
        }
        self.asr_queue.push_eof();
    }
}

fn dsp_thread(dsp: DspState, raw_rx: Receiver<OwnedPacket>, ctrl_rx: Receiver<ControlMsg>) {
    let mut dsp = dsp;
    let mut eoi: Option<localscribe_protocol::EndOfInput> = None;
    let mut raw_closed = false;
    let mut ctrl_closed = false;
    let wall_tick = if dsp.silence_timeout_ms > 0 {
        tick(Duration::from_millis((dsp.silence_timeout_ms / 4).clamp(50, 1_000)))
    } else {
        never()
    };
    loop {
        while let Ok(msg) = ctrl_rx.try_recv() {
            if let ControlMsg::EndOfInput(end) = msg {
                eoi = Some(end);
                break;
            }
            dsp.handle_control(msg);
        }
        if eoi.is_some() {
            break;
        }
        let raw_len = raw_rx.len() as u64;
        dsp.run
            .raw_queue_ms
            .store(raw_len.saturating_mul(20), Ordering::Relaxed);
        let mut processed_raw = false;
        match raw_rx.try_recv() {
            Ok(packet) => {
                dsp.process_packet(packet);
                processed_raw = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => raw_closed = true,
        }
        if processed_raw {
            continue;
        }
        if raw_closed && ctrl_closed {
            break;
        }
        select! {
            recv(ctrl_rx) -> msg => {
                match msg {
                    Ok(ControlMsg::EndOfInput(end)) => eoi = Some(end),
                    Ok(other) => dsp.handle_control(other),
                    Err(_) => ctrl_closed = true,
                }
            }
            recv(raw_rx) -> msg => {
                match msg {
                    Ok(packet) => dsp.process_packet(packet),
                    Err(_) => raw_closed = true,
                }
            }
            recv(wall_tick) -> _ => {
                dsp.check_wall_silence();
            }
        }
    }
    if let Some(eoi) = eoi {
        dsp.finish_eoi(eoi, &raw_rx);
    } else {
        // Both channels closed without an EOI; still close the ASR queue.
        if let Some(pipeline) = dsp.pipeline.as_mut() {
            if let Ok(output) = pipeline.flush(CutReason::Stop) {
                dsp.process_output(output.events, output.level);
            }
        }
        dsp.asr_queue.push_eof();
    }
}

struct CurrentSegment {
    raw_id: String,
    id: String,
    start_ms: u64,
    estimated: bool,
    last_text: String,
    update: u32,
    last_emit: Option<Instant>,
    first_text_seen: bool,
    live_started: Instant,
}

fn asr_thread(
    shared: Arc<Shared>,
    run: Arc<RunRuntime>,
    mut engine: Box<dyn StreamingAsrEngine + Send>,
    queue: Arc<AsrQueue>,
    session_id: String,
    epoch: u32,
) {
    let mut current: Option<CurrentSegment> = None;
    let mut last_metrics = Instant::now();
    loop {
        let Some(item) = queue.pop_timeout(Duration::from_millis(1000)) else {
            if last_metrics.elapsed() >= METRICS_INTERVAL {
                emit_metrics(&shared, &run);
                last_metrics = Instant::now();
            }
            continue;
        };
        let was_eof = matches!(item, QueuedAsr::Eof);
        match item {
            QueuedAsr::Eof => {
                emit_metrics(&shared, &run);
                run.asr_done.store(true, Ordering::Release);
                return;
            }
            QueuedAsr::Event(VadEvent::Begin {
                segment_id,
                start_ms,
                estimated,
                ..
            }) => {
                let begin_result = engine.begin();
                if let Err(err) = begin_result {
                    emit_error_event(&shared, &run, err);
                    current = None;
                    continue;
                }
                let id = segment_id.clone();
                current = Some(CurrentSegment {
                    raw_id: segment_id.clone(),
                    id,
                    start_ms,
                    estimated,
                    last_text: String::new(),
                    update: 0,
                    last_emit: None,
                    first_text_seen: false,
                    live_started: Instant::now(),
                });
            }
            QueuedAsr::Event(VadEvent::Audio(frame)) => {
                let Some(seg) = current.as_mut() else {
                    continue;
                };
                let start = Instant::now();
                let result = engine.push(frame.valid_slice());
                let elapsed_ns = start.elapsed().as_nanos() as u64;
                run.decode_wall_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
                let audio_ms = u64::from(frame.valid) * 1000 / 16_000;
                run.decode_audio_ms.fetch_add(audio_ms.max(1), Ordering::Relaxed);
                match result {
                    Ok(Some(text)) => {
                        if !text.is_empty() && text != seg.last_text {
                            seg.last_text = text.clone();
                            if !seg.first_text_seen {
                                seg.first_text_seen = true;
                                let latency = seg.live_started.elapsed().as_millis() as u64;
                                let mut ctrl = shared.control.lock();
                                if let Some(active) = ctrl
                                    .active
                                    .as_mut()
                                    .filter(|a| a.session_id == session_id)
                                {
                                    active.last_first_token_ms = Some(latency);
                                }
                            }
                            let should_emit = seg
                                .last_emit
                                .map(|t| t.elapsed() >= ASR_PARTIAL_INTERVAL)
                                .unwrap_or(true);
                            if should_emit {
                                seg.update += 1;
                                seg.last_emit = Some(Instant::now());
                                let caption = PartialCaption {
                                    session_id: session_id.clone(),
                                    epoch,
                                    generation: run.run_key.generation,
                                    segment_id: seg.id.clone(),
                                    update: seg.update,
                                    start_ms: seg.start_ms,
                                    text,
                                };
                                let mut ctrl = shared.control.lock();
                                if let Some(active) = ctrl
                                    .active
                                    .as_mut()
                                    .filter(|a| a.session_id == session_id)
                                {
                                    active.partial = Some(caption.clone());
                                }
                                ctrl.broadcast(
                                    Some(&session_id),
                                    SessionEvent::Partial(caption),
                                    false,
                                );
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        emit_error_event(&shared, &run, err);
                    }
                }
            }
            QueuedAsr::Event(VadEvent::End {
                segment_id,
                end_ms,
                reason,
                ..
            }) => {
                let Some(seg) = current.take() else {
                    continue;
                };
                if seg.raw_id != segment_id {
                    current = Some(seg);
                    continue;
                }
                let start = Instant::now();
                let result = engine.finish();
                let elapsed_ns = start.elapsed().as_nanos() as u64;
                run.decode_wall_ns.fetch_add(elapsed_ns, Ordering::Relaxed);
                match result {
                    Ok(Some(text)) if !text.is_empty() => {
                        let op_id = format!(
                            "commit:{}:{}:{}",
                            session_id, epoch, seg.raw_id
                        );
                        let segment_id = seg.id.clone();
                        let op = WriteOp::CommitLiveSegment {
                            op_id: op_id.clone(),
                            session_id: session_id.clone(),
                            epoch,
                            segment_id: segment_id.clone(),
                            start_ms: seg.start_ms,
                            end_ms,
                            text: text.clone(),
                            cut_reason: reason,
                            estimated: seg.estimated,
                        };
                        match shared.deps.storage.write(op) {
                            Ok(ack) => {
                                let run_key = run.run_key.clone();
                                let mut auto_title: Option<String> = None;
                                {
                                    let mut ctrl = shared.control.lock();
                                    if let Some(active) = ctrl
                                        .active
                                        .as_mut()
                                        .filter(|a| a.session_id == session_id)
                                    {
                                        active.last_seq = ack.last_seq;
                                        let is_first = active.saved_segments == 0;
                                        active.saved_segments += 1;
                                        active.partial = None;
                                        if is_first {
                                            let unnamed = active
                                                .config
                                                .title
                                                .as_deref()
                                                .map(|t| t.trim().is_empty() || t.trim() == "未命名会话")
                                                .unwrap_or(true);
                                            if unnamed {
                                                let derived = derive_auto_title(&text);
                                                if !derived.is_empty() {
                                                    active.config.title = Some(derived.clone());
                                                    auto_title = Some(derived);
                                                }
                                            }
                                        }
                                    }
                                    for ev in &ack.events {
                                        ctrl.broadcast(
                                            Some(&session_id),
                                            SessionEvent::Durable(ev.clone()),
                                            true,
                                        );
                                    }
                                    ctrl.broadcast(
                                        Some(&session_id),
                                        SessionEvent::PartialCleared {
                                            run: run_key,
                                            segment_id,
                                        },
                                        true,
                                    );
                                    shared.cv.notify_all();
                                }
                                if let Some(derived_title) = auto_title {
                                    let rename_op = WriteOp::RenameSession {
                                        op_id: format!("autotitle:{session_id}"),
                                        session_id: session_id.clone(),
                                        title: derived_title,
                                    };
                                    if let Ok(rename_ack) = shared.deps.storage.write(rename_op) {
                                        let mut ctrl = shared.control.lock();
                                        if let Some(active) = ctrl
                                            .active
                                            .as_mut()
                                            .filter(|a| a.session_id == session_id)
                                        {
                                            active.last_seq = rename_ack.last_seq;
                                        }
                                        for ev in &rename_ack.events {
                                            ctrl.broadcast(
                                                Some(&session_id),
                                                SessionEvent::Durable(ev.clone()),
                                                true,
                                            );
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                let unsaved = UnsavedSegment {
                                    op_id,
                                    session_id: session_id.clone(),
                                    epoch,
                                    segment_id: seg.id.clone(),
                                    start_ms: seg.start_ms,
                                    end_ms,
                                    text,
                                    cut_reason: reason,
                                    estimated: seg.estimated,
                                };
                                {
                                    let mut ctrl = shared.control.lock();
                                    if !ctrl.unsaved.iter().any(|u| u.op_id == unsaved.op_id) {
                                        ctrl.unsaved.push(unsaved);
                                    }
                                }
                                set_error_for_session(&shared, &session_id, &run, err);
                            }
                        }
                    }
                    Ok(_) => {
                        let run_key = run.run_key.clone();
                        let mut ctrl = shared.control.lock();
                        if let Some(active) = ctrl
                            .active
                            .as_mut()
                            .filter(|a| a.session_id == session_id)
                        {
                            active.partial = None;
                        }
                        ctrl.broadcast(
                            Some(&session_id),
                            SessionEvent::PartialCleared {
                                run: run_key,
                                segment_id: seg.id,
                            },
                            true,
                        );
                    }
                    Err(err) => {
                        emit_error_event(&shared, &run, err);
                        let run_key = run.run_key.clone();
                        let mut ctrl = shared.control.lock();
                        if let Some(active) = ctrl
                            .active
                            .as_mut()
                            .filter(|a| a.session_id == session_id)
                        {
                            active.partial = None;
                        }
                        ctrl.broadcast(
                            Some(&session_id),
                            SessionEvent::PartialCleared {
                                run: run_key,
                                segment_id: seg.id,
                            },
                            true,
                        );
                    }
                }
            }
            QueuedAsr::Event(VadEvent::Gap(gap)) => {
                let op_id = {
                    let ctrl = shared.control.lock();
                    let existing = ctrl
                        .active
                        .as_ref()
                        .map(|a| a.gap_count)
                        .unwrap_or(0);
                    format!("gap:{}:{}:{}", session_id, epoch, existing)
                };
                let op = WriteOp::RecordGap {
                    op_id,
                    session_id: session_id.clone(),
                    epoch,
                    gap: gap.clone(),
                };
                match shared.deps.storage.write(op) {
                    Ok(ack) => {
                        let mut ctrl = shared.control.lock();
                        if let Some(active) = ctrl
                            .active
                            .as_mut()
                            .filter(|a| a.session_id == session_id)
                        {
                            active.last_seq = ack.last_seq;
                            active.gap_count += 1;
                            active.gap_ms += gap.end_ms.saturating_sub(gap.start_ms);
                        }
                        for ev in &ack.events {
                            ctrl.broadcast(
                                Some(&session_id),
                                SessionEvent::Durable(ev.clone()),
                                true,
                            );
                        }
                        shared.cv.notify_all();
                    }
                    Err(err) => {
                        set_error_for_session(&shared, &session_id, &run, err);
                    }
                }
            }
        }
        if !was_eof && last_metrics.elapsed() >= METRICS_INTERVAL {
            emit_metrics(&shared, &run);
            last_metrics = Instant::now();
        }
        dsp_queue_metric(&queue, &run);
    }
}

fn derive_auto_title(text: &str) -> String {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return String::new();
    }
    let mut out: String = cleaned.chars().take(24).collect();
    let truncated = cleaned.chars().count() > 24;
    while matches!(
        out.chars().last(),
        Some('，' | '。' | '、' | '！' | '？' | ',' | '.' | '!' | '?' | ' ' | ';' | '；')
    ) {
        out.pop();
    }
    if truncated && !out.is_empty() {
        out.push('…');
    }
    out
}

fn dsp_queue_metric(queue: &AsrQueue, run: &RunRuntime) {
    let count = queue.audio_count() as u64;
    run.pcm_queue_ms
        .store(count.saturating_mul(20), Ordering::Relaxed);
}

