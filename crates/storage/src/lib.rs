use std::path::Path;

use localscribe_protocol::{
    AppError, AppResult, CommitAck, CommittedEvent, EditSegmentOutcome, EditSegmentRequest,
    ErrorCode, ExportReceipt, ExportRequest, RevisionRow, SelectRevisionRequest, SessionListPage,
    SessionRow, SnapshotPage, SnapshotQuery, Stage, StorageHandle, WriteOp,
};

/// Single-writer SQLite storage handle with independent read connection and process writer lock.
pub struct SqliteStorage;

impl SqliteStorage {
    pub fn open(_data_dir: &Path) -> AppResult<Self> {
        Err(AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Storage,
            "SqliteStorage::open not yet implemented",
        ))
    }
}

impl StorageHandle for SqliteStorage {
    fn write(&self, _op: WriteOp) -> AppResult<CommitAck> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn list_sessions(&self, _cursor: Option<&str>, _limit: u16) -> AppResult<SessionListPage> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn get_session(&self, _session_id: &str) -> AppResult<SessionRow> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn snapshot(&self, _query: &SnapshotQuery) -> AppResult<SnapshotPage> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn changes(&self, _session_id: &str, _after_seq: u64, _limit: u16) -> AppResult<Vec<CommittedEvent>> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn list_revisions(&self, _session_id: &str, _segment_id: &str) -> AppResult<Vec<RevisionRow>> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn edit_segment(&self, _req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn select_revision(&self, _req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }

    fn export(&self, _req: &ExportRequest) -> AppResult<ExportReceipt> {
        Err(AppError::new(ErrorCode::ExportFailed, Stage::Export, "not implemented"))
    }

    fn recover_interrupted(&self) -> AppResult<Vec<String>> {
        Err(AppError::new(ErrorCode::StorageIoFailed, Stage::Storage, "not implemented"))
    }
}
