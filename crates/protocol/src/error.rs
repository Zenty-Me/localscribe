use serde::{Deserialize, Serialize};
use thiserror::Error;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidArgument,
    InvalidState,
    StaleClient,
    StaleGeneration,
    NotFound,
    Conflict,
    AlreadyExists,
    Cancelled,
    Timeout,
    DeviceNotFound,
    DeviceUnavailable,
    DeviceFormatUnsupported,
    DeviceLost,
    ComInitFailed,
    AudioPipelineError,
    RuntimeMissing,
    RuntimeLoadFailed,
    RuntimeArchMismatch,
    RuntimeSymbolMissing,
    RuntimeVersionMismatch,
    RuntimeHashMismatch,
    ModelMissing,
    ModelInvalid,
    ModelHashMismatch,
    ModelDownloadFailed,
    ModelImportInvalid,
    AsrInitFailed,
    AsrInferenceFailed,
    VadInitFailed,
    VadInferenceFailed,
    StorageLocked,
    StorageIoFailed,
    StorageCorrupt,
    ExportTargetExists,
    ExportFailed,
    GrantInvalid,
    Internal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Bootstrap,
    Capture,
    Audio,
    Vad,
    Asr,
    Runtime,
    Models,
    Storage,
    Export,
    Session,
    Ipc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Error)]
#[error("[{stage:?}:{code:?}] {message}")]
#[serde(rename_all = "snake_case")]
pub struct AppError {
    pub code: ErrorCode,
    pub stage: Stage,
    pub message: String,
    pub retryable: bool,
    pub native_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict: Option<EditConflict>,
}

impl AppError {
    pub fn new(code: ErrorCode, stage: Stage, message: impl Into<String>) -> Self {
        Self {
            code,
            stage,
            message: message.into(),
            retryable: false,
            native_code: None,
            conflict: None,
        }
    }

    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }

    pub fn with_native_code(mut self, code: i64) -> Self {
        self.native_code = Some(code);
        self
    }

    pub fn with_conflict(mut self, conflict: EditConflict) -> Self {
        self.conflict = Some(conflict);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EditConflict {
    pub session_id: String,
    pub segment_id: String,
    pub current_rev: u32,
    pub current_text: String,
    #[serde(with = "crate::seq_serde")]
    pub selection_seq: u64,
}
