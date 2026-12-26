use std::{path::PathBuf, sync::Arc};

use crossbeam_channel::Receiver;
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioSource, BootstrapPayload, CommittedEvent, DeviceChoice, DeviceInfo,
    EditSegmentOutcome, EditSegmentRequest, ErrorCode, ExportReceipt, ExportRequest,
    InferenceBackend, ModelSet, OpReceipt, RevisionRow, RuntimeStatus, SelectRevisionRequest,
    SessionEvent, SessionListPage, SessionRow, SnapshotPage, SnapshotQuery, Stage,
    StartSessionConfig, StatusPayload, StoppedSummary, StorageHandle, StreamingAsrEngine,
    SubscriptionAck, VadScorer,
};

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

/// Core session controller coordinating lifecycle actor, audio capture/DSP/ASR threads, and storage.
pub struct SessionController {
    deps: SessionDeps,
}

impl SessionController {
    pub fn new(deps: SessionDeps) -> AppResult<Self> {
        Ok(Self { deps })
    }

    pub fn models(&self) -> &Arc<ModelService> {
        &self.deps.models
    }

    pub fn runtime_status(&self) -> RuntimeStatus {
        (self.deps.runtime_status)()
    }

    pub fn bootstrap(&self) -> AppResult<BootstrapPayload> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "bootstrap not yet implemented"))
    }

    pub fn get_status(&self) -> AppResult<StatusPayload> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "get_status not yet implemented"))
    }

    pub fn list_devices(&self) -> AppResult<Vec<DeviceInfo>> {
        (self.deps.list_devices)()
    }

    pub fn subscribe(&self, _client_id: &str, _session_id: Option<&str>) -> AppResult<Subscription> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "subscribe not yet implemented"))
    }

    pub fn unsubscribe(&self, _subscription_id: &str) -> AppResult<()> {
        Ok(())
    }

    pub fn start_session(
        &self,
        _client_id: &str,
        _request_id: &str,
        _config: StartSessionConfig,
    ) -> AppResult<OpReceipt> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "start_session not yet implemented"))
    }

    pub fn pause_session(
        &self,
        _client_id: &str,
        _request_id: &str,
        _session_id: &str,
        _generation: u64,
    ) -> AppResult<OpReceipt> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "pause_session not yet implemented"))
    }

    pub fn resume_session(
        &self,
        _client_id: &str,
        _request_id: &str,
        _session_id: &str,
        _generation: u64,
        _device: Option<DeviceChoice>,
    ) -> AppResult<OpReceipt> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "resume_session not yet implemented"))
    }

    pub fn stop_session(
        &self,
        _client_id: &str,
        _request_id: &str,
        _session_id: &str,
        _generation: u64,
    ) -> AppResult<OpReceipt> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "stop_session not yet implemented"))
    }

    pub fn wait_until_stopped(&self, _session_id: &str, _timeout_ms: u64) -> AppResult<StoppedSummary> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "wait_until_stopped not yet implemented"))
    }

    pub fn shutdown_gracefully(&self, _timeout_ms: u64) -> AppResult<Option<StoppedSummary>> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "shutdown_gracefully not yet implemented"))
    }

    pub fn retry_save(&self) -> AppResult<u64> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "retry_save not yet implemented"))
    }

    pub fn export_unsaved(&self, _target_path: PathBuf, _overwrite_confirmed: bool) -> AppResult<ExportReceipt> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "export_unsaved not yet implemented"))
    }

    pub fn discard_unsaved(&self) -> AppResult<u64> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "discard_unsaved not yet implemented"))
    }

    pub fn ack_render(&self, _session_id: &str, _generation: u64, _segment_id: &str, _update: u32) -> AppResult<()> {
        Ok(())
    }

    pub fn list_sessions(&self, cursor: Option<&str>, limit: u16) -> AppResult<SessionListPage> {
        self.deps.storage.list_sessions(cursor, limit)
    }

    pub fn get_session(&self, session_id: &str) -> AppResult<SessionRow> {
        self.deps.storage.get_session(session_id)
    }

    pub fn get_snapshot(&self, query: &SnapshotQuery) -> AppResult<SnapshotPage> {
        self.deps.storage.snapshot(query)
    }

    pub fn get_changes(&self, session_id: &str, after_seq: u64, limit: u16) -> AppResult<Vec<CommittedEvent>> {
        self.deps.storage.changes(session_id, after_seq, limit)
    }

    pub fn list_revisions(&self, session_id: &str, segment_id: &str) -> AppResult<Vec<RevisionRow>> {
        self.deps.storage.list_revisions(session_id, segment_id)
    }

    pub fn edit_segment(&self, req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome> {
        self.deps.storage.edit_segment(req)
    }

    pub fn select_revision(&self, req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome> {
        self.deps.storage.select_revision(req)
    }

    pub fn delete_session(&self, _session_id: &str, _expected_last_seq: Option<u64>) -> AppResult<()> {
        Err(AppError::new(ErrorCode::Internal, Stage::Session, "delete_session not yet implemented"))
    }

    pub fn export_session(&self, req: &ExportRequest) -> AppResult<ExportReceipt> {
        self.deps.storage.export(req)
    }
}
