use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use localscribe_asr::NativeRuntime;
use localscribe_capture::{WasapiLoopbackSource, list_render_devices};
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioSource, DeviceChoice, ErrorCode, InferenceBackend, ModelSet,
    RuntimeStatus, Stage, StoppedSummary, StorageHandle, StreamingAsrEngine, SubscriptionAck,
    VadScorer, WireEvent,
};
use localscribe_session::{SessionController, SessionDeps};
use localscribe_storage::SqliteStorage;
use parking_lot::Mutex;
use tauri::Window;
use tauri::ipc::Channel;

use crate::commands::SubscribeReq;
use crate::grant::GrantManager;
use crate::paths::AppPaths;
use crate::probe::build_model_probe;

pub const SHUTDOWN_TIMEOUT_MS: u64 = 15_000;

struct SubscriptionEntry {
    stop: Arc<AtomicBool>,
    channel: Channel<WireEvent>,
}

struct SendEngine(localscribe_asr::ParaformerEngine);

// SAFETY: the engine owns its raw sherpa pointers exclusively; the controller moves it
// once to a single ASR worker thread and never accesses it from two threads at once.
unsafe impl Send for SendEngine {}

impl StreamingAsrEngine for SendEngine {
    fn warmup(&mut self) -> AppResult<()> {
        self.0.warmup()
    }

    fn begin(&mut self) -> AppResult<()> {
        self.0.begin()
    }

    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>> {
        self.0.push(samples)
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        self.0.finish()
    }

    fn abort(&mut self) {
        self.0.abort()
    }
}

pub struct AppState {
    pub paths: AppPaths,
    pub storage: Arc<dyn StorageHandle>,
    pub controller: Arc<SessionController>,
    pub models: Arc<ModelService>,
    pub grants: Arc<GrantManager>,
    subscriptions: Mutex<HashMap<String, SubscriptionEntry>>,
    pub active_model_jobs: Arc<Mutex<HashSet<String>>>,
    pub allow_close: AtomicBool,
    pub closing_in_progress: AtomicBool,
}

impl AppState {
    pub fn new(paths: AppPaths) -> AppResult<Arc<Self>> {
        let storage: Arc<dyn StorageHandle> = Arc::new(SqliteStorage::open(&paths.data_dir)?);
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
                let engine = runtime.create_paraformer(set, threads)?;
                Ok((Box::new(SendEngine(engine)), InferenceBackend::Cpu))
            })
        };

        let controller = Arc::new(SessionController::new(SessionDeps {
            storage: storage.clone(),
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
            allow_close: AtomicBool::new(false),
            closing_in_progress: AtomicBool::new(false),
        }))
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
        let stop = Arc::new(AtomicBool::new(false));
        self.subscriptions.lock().insert(
            ack.subscription_id.clone(),
            SubscriptionEntry {
                stop: stop.clone(),
                channel: channel.clone(),
            },
        );

        let state = self.clone();
        let subscription_id = ack.subscription_id.clone();
        std::thread::Builder::new()
            .name(format!("ipc-subscription-{subscription_id}"))
            .spawn(move || {
                let receiver = subscription.receiver;
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    match receiver.recv_timeout(Duration::from_millis(200)) {
                        Ok(event) => {
                            let wire: WireEvent = event.into();
                            if channel.send(wire).is_err() {
                                let _ = state.controller.unsubscribe(&subscription_id);
                                break;
                            }
                        }
                        Err(err) if err.is_timeout() => continue,
                        Err(_) => break,
                    }
                }
                state.subscriptions.lock().remove(&subscription_id);
            })
            .map_err(|e| {
                self.subscriptions.lock().remove(&ack.subscription_id);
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
            entry.stop.store(true, Ordering::SeqCst);
            self.controller.unsubscribe(subscription_id)?;
        }
        Ok(())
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

    pub fn start_graceful_close(self: &Arc<Self>, window: Window) {
        if self.allow_close.load(Ordering::SeqCst) {
            return;
        }
        if self.closing_in_progress.swap(true, Ordering::SeqCst) {
            return;
        }
        self.grants.revoke_all();
        self.cancel_active_model_jobs();

        let state = self.clone();
        tauri::async_runtime::spawn(async move {
            let controller = state.controller.clone();
            let joined = tauri::async_runtime::spawn_blocking(move || {
                controller.shutdown_gracefully(SHUTDOWN_TIMEOUT_MS)
            })
            .await;

            let outcome: AppResult<Option<StoppedSummary>> = match joined {
                Ok(result) => result,
                Err(err) => Err(AppError::new(
                    ErrorCode::Internal,
                    Stage::Session,
                    format!("shutdown task failed: {err}"),
                )),
            };

            match outcome {
                Ok(summary) => {
                    let unsaved = summary
                        .as_ref()
                        .map(|s| s.unsaved_count)
                        .filter(|count| *count > 0)
                        .or_else(|| {
                            state
                                .controller
                                .get_status()
                                .ok()
                                .map(|status| status.unsaved_count)
                                .filter(|count| *count > 0)
                        })
                        .unwrap_or(0);
                    if unsaved == 0 {
                        state.allow_close.store(true, Ordering::SeqCst);
                        state.closing_in_progress.store(false, Ordering::SeqCst);
                        let _ = window.destroy();
                    } else {
                        state.closing_in_progress.store(false, Ordering::SeqCst);
                        state.broadcast_error(AppError::new(
                            ErrorCode::InvalidState,
                            Stage::Session,
                            format!(
                                "还有 {unsaved} 条未保存的转录，窗口保持打开：请先重试保存或导出未保存内容，确认放弃后再关闭。"
                            ),
                        ));
                    }
                }
                Err(err) => {
                    state.closing_in_progress.store(false, Ordering::SeqCst);
                    state.broadcast_error(AppError::new(
                        ErrorCode::InvalidState,
                        Stage::Session,
                        format!("无法安全关闭窗口，已取消关闭：{}", err.message),
                    ));
                }
            }
        });
    }
}
