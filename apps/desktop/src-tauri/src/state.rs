use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crossbeam_channel::{Receiver, Sender};
use localscribe_asr::NativeRuntime;
use localscribe_capture::{WasapiLoopbackSource, list_render_devices};
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioSource, DeviceChoice, ErrorCode, InferenceBackend, ModelSet,
    RuntimeStatus, SessionState, Stage, StoppedSummary, StorageHandle, StreamingAsrEngine,
    SubscriptionAck, VadScorer, WireEvent,
};
use localscribe_session::{SessionController, SessionDeps};
use localscribe_storage::SqliteStorage;
use parking_lot::Mutex;
use tauri::AppHandle;
use tauri::ipc::Channel;
use tauri::menu::CheckMenuItem;

use crate::commands::SubscribeReq;
use crate::grant::GrantManager;
use crate::paths::AppPaths;
use crate::probe::build_model_probe;

pub const SHUTDOWN_TIMEOUT_MS: u64 = 15_000;

struct SubscriptionEntry {
    stop: Sender<()>,
    channel: Channel<WireEvent>,
}

pub struct AppState {
    pub paths: AppPaths,
    pub storage: Arc<dyn StorageHandle>,
    pub controller: Arc<SessionController>,
    pub models: Arc<ModelService>,
    pub grants: Arc<GrantManager>,
    subscriptions: Mutex<HashMap<String, SubscriptionEntry>>,
    pub active_model_jobs: Arc<Mutex<HashSet<String>>>,
    pub active_ai_jobs: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    pub active_video_jobs: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    pub allow_exit: AtomicBool,
    pub closing_in_progress: AtomicBool,
    pub frontend_ready: AtomicBool,
    pub in_flight_ops: AtomicUsize,
    pub window_creating: AtomicBool,
    pub tray_autostart: Mutex<Option<CheckMenuItem<tauri::Wry>>>,
    pub pending_exit_failed: Mutex<Option<serde_json::Value>>,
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
                runtime.create_asr_engine(set, threads)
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
            active_ai_jobs: Arc::new(Mutex::new(HashMap::new())),
            active_video_jobs: Arc::new(Mutex::new(HashMap::new())),
            allow_exit: AtomicBool::new(false),
            closing_in_progress: AtomicBool::new(false),
            frontend_ready: AtomicBool::new(false),
            in_flight_ops: AtomicUsize::new(0),
            window_creating: AtomicBool::new(false),
            tray_autostart: Mutex::new(None),
            pending_exit_failed: Mutex::new(None),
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
        for flag in self.active_ai_jobs.lock().values() {
            flag.store(true, Ordering::SeqCst);
        }
        for flag in self.active_video_jobs.lock().values() {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub fn can_release_window(&self, visible: bool) -> bool {
        if visible {
            return false;
        }
        if self.closing_in_progress.load(Ordering::SeqCst) {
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

    pub fn start_graceful_exit(self: &Arc<Self>, app_handle: AppHandle) {
        if self.allow_exit.load(Ordering::SeqCst) {
            return;
        }
        if self.closing_in_progress.swap(true, Ordering::SeqCst) {
            return;
        }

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
                Ok(summary) => match state.controller.get_status() {
                    Err(err) => {
                        let unsaved = summary
                            .as_ref()
                            .map(|summary| summary.unsaved_count)
                            .unwrap_or(0);
                        fail_graceful_exit(
                            &state,
                            &app_handle,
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
                            state.cancel_active_tasks();
                            state.grants.revoke_all();
                            state.clear_subscriptions();
                            state.allow_exit.store(true, Ordering::SeqCst);
                            state.closing_in_progress.store(false, Ordering::SeqCst);
                            app_handle.exit(0);
                        } else {
                            fail_graceful_exit(
                                &state,
                                &app_handle,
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
                    fail_graceful_exit(
                        &state,
                        &app_handle,
                        format!("无法安全退出，已取消退出：{}", err.message),
                        unsaved,
                    );
                }
            }
        });
    }
}

fn fail_graceful_exit(state: &Arc<AppState>, app_handle: &AppHandle, message: String, unsaved: u64) {
    state.closing_in_progress.store(false, Ordering::SeqCst);
    let payload = serde_json::json!({
        "message": message.clone(),
        "unsaved_count": unsaved,
    });
    crate::open_main_with_event(app_handle.clone(), Some(("app:exit_failed", payload)));
    state.broadcast_error(AppError::new(
        ErrorCode::InvalidState,
        Stage::Session,
        message,
    ));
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

        let ai_flag = Arc::new(AtomicBool::new(false));
        state
            .active_ai_jobs
            .lock()
            .insert("ai-1".to_string(), ai_flag.clone());
        assert!(!state.can_release_window(false));
        state.active_ai_jobs.lock().clear();
        assert!(ai_flag.load(Ordering::SeqCst) == false);
        assert!(state.can_release_window(false));

        state
            .active_video_jobs
            .lock()
            .insert("video-1".to_string(), Arc::new(AtomicBool::new(false)));
        assert!(!state.can_release_window(false));
        state.active_video_jobs.lock().clear();

        state.active_model_jobs.lock().insert("model-1".to_string());
        assert!(!state.can_release_window(false));
        state.active_model_jobs.lock().clear();

        state.closing_in_progress.store(true, Ordering::SeqCst);
        assert!(!state.can_release_window(false));
        state.closing_in_progress.store(false, Ordering::SeqCst);
        assert!(state.can_release_window(false));
    }

    #[test]
    fn cancel_active_tasks_sets_all_flags() {
        let (_temp, state) = test_state();
        let ai = Arc::new(AtomicBool::new(false));
        let video = Arc::new(AtomicBool::new(false));
        state
            .active_ai_jobs
            .lock()
            .insert("ai".to_string(), ai.clone());
        state
            .active_video_jobs
            .lock()
            .insert("video".to_string(), video.clone());
        state.cancel_active_tasks();
        assert!(ai.load(Ordering::SeqCst));
        assert!(video.load(Ordering::SeqCst));
    }
}
