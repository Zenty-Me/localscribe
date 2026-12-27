use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{
    asr::{InferenceBackend, Precision},
    audio::{CutReason, GapEvent},
    error::{AppResult, EditConflict},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Loading,
    Live,
    Pausing,
    Paused,
    Stopping,
    Completed,
    Interrupted,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionKind {
    Live,
    Refine,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineEventKind {
    SessionCreated,
    SessionRenamed,
    EpochOpened,
    EpochClosed,
    SegmentCommitted,
    RevisionAppended,
    RevisionSelected,
    Pause,
    Resume,
    Gap,
    HardSplit,
    SessionCompleted,
    SessionInterrupted,
    SessionError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportFormat {
    Markdown,
    Txt,
    Json,
    Srt,
}

impl ExportFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            ExportFormat::Markdown => "md",
            ExportFormat::Txt => "txt",
            ExportFormat::Json => "json",
            ExportFormat::Srt => "srt",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub started_utc: String,
    pub ended_utc: Option<String>,
    pub status: SessionStatus,
    pub model_id: String,
    pub model_version: String,
    pub precision: Precision,
    pub backend: InferenceBackend,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
    pub last_committed_ms: u64,
    pub segment_count: u64,
    pub gap_count: u64,
    pub end_reason: Option<String>,
    #[serde(default)]
    pub preview_text: Option<String>,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub source_platform: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EpochRow {
    pub session_id: String,
    pub epoch: u32,
    pub device_id: String,
    pub device_name: String,
    pub source_sample_rate: u32,
    pub source_channels: u16,
    pub start_ms: u64,
    pub end_ms: Option<u64>,
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SegmentRow {
    pub session_id: String,
    pub segment_id: String,
    pub epoch: u32,
    pub start_ms: u64,
    pub end_ms: u64,
    #[serde(with = "crate::seq_serde")]
    pub created_seq: u64,
    pub selected_rev: u32,
    #[serde(with = "crate::seq_serde")]
    pub selection_seq: u64,
    pub text: String,
    pub revision_count: u32,
    pub cut_reason: CutReason,
    pub estimated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RevisionRow {
    pub session_id: String,
    pub segment_id: String,
    pub rev: u32,
    pub kind: RevisionKind,
    pub text: String,
    pub base_rev: Option<u32>,
    #[serde(with = "crate::seq_serde")]
    pub created_seq: u64,
    pub created_utc: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct TimelineEntry {
    pub session_id: String,
    #[serde(with = "crate::seq_serde")]
    pub seq: u64,
    pub kind: TimelineEventKind,
    pub epoch: Option<u32>,
    pub segment_id: Option<String>,
    pub rev: Option<u32>,
    pub start_ms: u64,
    pub end_ms: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ArtifactRow {
    pub id: i64,
    pub session_id: String,
    pub kind: String,
    pub relative_path: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub byte_offset: u64,
    pub byte_length: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RevisionChange {
    pub segment_id: String,
    pub rev: u32,
    pub selected_rev: u32,
    #[serde(with = "crate::seq_serde")]
    pub selection_seq: u64,
    pub kind: RevisionKind,
    pub text: String,
    pub base_rev: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event_kind", rename_all = "snake_case")]
pub enum DurableEvent {
    SessionChanged { session: SessionRow },
    EpochChanged { epoch: EpochRow },
    Committed { segment: SegmentRow },
    Revision { change: RevisionChange },
    Gap { gap: GapEvent },
    Timeline { entry: TimelineEntry },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CommittedEvent {
    pub session_id: String,
    pub epoch: Option<u32>,
    #[serde(with = "crate::seq_serde")]
    pub seq: u64,
    pub data: DurableEvent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOp {
    CreateSession {
        op_id: String,
        session_id: String,
        title: String,
        model_id: String,
        model_version: String,
        precision: Precision,
        backend: InferenceBackend,
    },
    UpdateSessionStatus {
        op_id: String,
        session_id: String,
        status: SessionStatus,
        end_reason: Option<String>,
    },
    RenameSession {
        op_id: String,
        session_id: String,
        title: String,
    },
    OpenEpoch {
        op_id: String,
        session_id: String,
        epoch: u32,
        device_id: String,
        device_name: String,
        source_sample_rate: u32,
        source_channels: u16,
        start_ms: u64,
    },
    CloseEpoch {
        op_id: String,
        session_id: String,
        epoch: u32,
        end_ms: u64,
        end_reason: String,
    },
    CommitLiveSegment {
        op_id: String,
        session_id: String,
        epoch: u32,
        segment_id: String,
        start_ms: u64,
        end_ms: u64,
        text: String,
        cut_reason: CutReason,
        estimated: bool,
    },
    AppendRevision {
        op_id: String,
        session_id: String,
        segment_id: String,
        kind: RevisionKind,
        text: String,
        base_rev: u32,
        expected_selection_seq: Option<u64>,
        select_if_manual: bool,
    },
    SelectRevision {
        op_id: String,
        session_id: String,
        segment_id: String,
        target_rev: u32,
        expected_selection_seq: u64,
    },
    RecordGap {
        op_id: String,
        session_id: String,
        epoch: u32,
        gap: GapEvent,
    },
    RecordTimeline {
        op_id: String,
        session_id: String,
        epoch: Option<u32>,
        kind: TimelineEventKind,
        start_ms: u64,
        end_ms: u64,
        reason: Option<String>,
    },
    FinishSession {
        op_id: String,
        session_id: String,
        epoch: Option<u32>,
        end_ms: u64,
        status: SessionStatus,
        end_reason: String,
    },
    DeleteSession {
        op_id: String,
        session_id: String,
        expected_last_seq: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitAck {
    pub session_id: String,
    pub last_seq: u64,
    pub events: Vec<CommittedEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SnapshotQuery {
    pub session_id: String,
    pub before_cursor: Option<String>,
    pub limit: u16,
    #[serde(default, with = "crate::opt_seq_serde")]
    pub as_of_seq: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SnapshotPage {
    pub session: SessionRow,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
    pub segments: Vec<SegmentRow>,
    pub next_cursor: Option<String>,
    pub timeline: Vec<TimelineEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionListPage {
    pub sessions: Vec<SessionRow>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EditSegmentRequest {
    pub session_id: String,
    pub segment_id: String,
    pub base_rev: u32,
    #[serde(with = "crate::seq_serde")]
    pub expected_selection_seq: u64,
    pub text: String,
    pub op_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EditSegmentOutcome {
    Updated {
        segment: SegmentRow,
        revision: RevisionRow,
        #[serde(with = "crate::seq_serde")]
        last_seq: u64,
    },
    Conflict {
        conflict: EditConflict,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SelectRevisionRequest {
    pub session_id: String,
    pub segment_id: String,
    pub target_rev: u32,
    #[serde(with = "crate::seq_serde")]
    pub expected_selection_seq: u64,
    pub op_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub session_id: String,
    pub format: ExportFormat,
    pub target_path: PathBuf,
    pub expected_last_seq: Option<u64>,
    pub overwrite_confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExportReceipt {
    pub path: String,
    pub format: ExportFormat,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
    pub segment_count: u64,
}

pub trait StorageHandle: Send + Sync {
    fn write(&self, op: WriteOp) -> AppResult<CommitAck>;
    fn list_sessions(&self, cursor: Option<&str>, limit: u16) -> AppResult<SessionListPage>;
    fn search_sessions(
        &self,
        query: Option<&str>,
        cursor: Option<&str>,
        limit: u16,
    ) -> AppResult<SessionListPage> {
        let _ = query;
        self.list_sessions(cursor, limit)
    }
    fn get_session(&self, session_id: &str) -> AppResult<SessionRow>;
    fn snapshot(&self, query: &SnapshotQuery) -> AppResult<SnapshotPage>;
    fn changes(&self, session_id: &str, after_seq: u64, limit: u16) -> AppResult<Vec<CommittedEvent>>;
    fn list_revisions(&self, session_id: &str, segment_id: &str) -> AppResult<Vec<RevisionRow>>;
    fn edit_segment(&self, req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome>;
    fn select_revision(&self, req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome>;
    fn export(&self, req: &ExportRequest) -> AppResult<ExportReceipt>;
    fn recover_interrupted(&self) -> AppResult<Vec<String>>;

    fn list_notes(&self, _session_id: &str) -> AppResult<Vec<crate::SessionNoteRow>> {
        Ok(Vec::new())
    }
    fn save_note(&self, _req: crate::SaveNoteRequest) -> AppResult<crate::SessionNoteRow> {
        Err(crate::AppError::new(
            crate::ErrorCode::Internal,
            crate::Stage::Storage,
            "notes storage not implemented",
        ))
    }
    fn update_note(&self, _req: crate::UpdateNoteRequest) -> AppResult<crate::SessionNoteRow> {
        Err(crate::AppError::new(
            crate::ErrorCode::Internal,
            crate::Stage::Storage,
            "notes storage not implemented",
        ))
    }
    fn delete_note(&self, _note_id: &str) -> AppResult<()> {
        Err(crate::AppError::new(
            crate::ErrorCode::Internal,
            crate::Stage::Storage,
            "notes storage not implemented",
        ))
    }
    fn export_note(&self, _req: &crate::ExportNoteRequest) -> AppResult<ExportReceipt> {
        Err(crate::AppError::new(
            crate::ErrorCode::Internal,
            crate::Stage::Export,
            "note export not implemented",
        ))
    }
    fn import_video_session(
        &self,
        _req: crate::ImportVideoSessionRequest,
    ) -> AppResult<SessionRow> {
        Err(crate::AppError::new(
            crate::ErrorCode::Internal,
            crate::Stage::Storage,
            "video session import not implemented",
        ))
    }
}
