mod export;

use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    path::{Component, Path, PathBuf},
    sync::Mutex,
    thread::{self, JoinHandle},
    time::Duration,
};

use crossbeam_channel::{Receiver, Sender, bounded};
use localscribe_protocol::{
    AppError, AppResult, CommitAck, CommittedEvent, DurableEvent, EditConflict,
    EditSegmentOutcome, EditSegmentRequest, EpochRow, ErrorCode, ExportFormat, ExportReceipt, ExportRequest,
    GapEvent, RevisionChange, RevisionKind, RevisionRow, SelectRevisionRequest, SegmentRow,
    SessionListPage, SessionRow, SessionStatus, SnapshotPage, SnapshotQuery, Stage, StorageHandle,
    TimelineEntry, TimelineEventKind, WriteOp,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Serialize, de::DeserializeOwned};

const LOCK_FILE_NAME: &str = "localscribe.lock";
const DATABASE_FILE_NAME: &str = "localscribe.db";
const WRITE_QUEUE_CAPACITY: usize = 256;
const BUSY_TIMEOUT_MS: u64 = 5000;

const SESSION_SELECT: &str = "SELECT id, title, started_utc, ended_utc, status, model_id, \
    model_version, precision, backend, last_seq, last_committed_ms, end_reason, \
    source_url, source_platform FROM sessions";

type RawSession = (
    String,
    String,
    String,
    Option<String>,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
);

type RawSegmentLite = (String, String, i64, i64, i64, i64, String, i64);
type RawSegmentFull = (String, String, i64, i64, i64, i64, i64, i64, String, i64);
type RawRevision = (String, String, i64, String, String, Option<i64>, i64, String);
type RawTimeline = (
    String,
    i64,
    String,
    Option<i64>,
    Option<String>,
    Option<i64>,
    i64,
    i64,
    Option<String>,
);

enum WriteMsg {
    Op {
        op: WriteOp,
        reply: Sender<AppResult<CommitAck>>,
    },
    Edit {
        req: EditSegmentRequest,
        reply: Sender<AppResult<EditSegmentOutcome>>,
    },
    Select {
        req: SelectRevisionRequest,
        reply: Sender<AppResult<EditSegmentOutcome>>,
    },
    Recover {
        reply: Sender<AppResult<Vec<String>>>,
    },
    SaveNote {
        req: localscribe_protocol::SaveNoteRequest,
        reply: Sender<AppResult<localscribe_protocol::SessionNoteRow>>,
    },
    UpdateNote {
        req: localscribe_protocol::UpdateNoteRequest,
        reply: Sender<AppResult<localscribe_protocol::SessionNoteRow>>,
    },
    DeleteNote {
        note_id: String,
        reply: Sender<AppResult<()>>,
    },
    ImportVideoSession {
        req: localscribe_protocol::ImportVideoSessionRequest,
        reply: Sender<AppResult<SessionRow>>,
    },
}

/// Single-writer SQLite storage handle with independent read connection and process writer lock.
pub struct SqliteStorage {
    data_dir: PathBuf,
    writer_tx: Option<Sender<WriteMsg>>,
    writer_handle: Option<JoinHandle<()>>,
    reader: Mutex<Connection>,
    _lock_file: File,
}

impl SqliteStorage {
    pub fn open(data_dir: &Path) -> AppResult<Self> {
        std::fs::create_dir_all(data_dir).map_err(|e| {
            storage_error(
                ErrorCode::StorageIoFailed,
                format!("create data dir {}: {e}", data_dir.display()),
            )
        })?;

        let lock_path = data_dir.join(LOCK_FILE_NAME);
        let lock_file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| {
                storage_error(
                    ErrorCode::StorageIoFailed,
                    format!("open lock file {}: {e}", lock_path.display()),
                )
            })?;
        match lock_file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(storage_error(
                    ErrorCode::StorageLocked,
                    format!("data directory is already in use: {}", data_dir.display()),
                ));
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(storage_error(
                    ErrorCode::StorageIoFailed,
                    format!("lock {}: {e}", lock_path.display()),
                ));
            }
        }

        let db_path = data_dir.join(DATABASE_FILE_NAME);
        let writer_conn = open_writer_connection(&db_path)?;
        let reader_conn = open_reader_connection(&db_path)?;

        let (tx, rx) = bounded::<WriteMsg>(WRITE_QUEUE_CAPACITY);
        let writer_dir = data_dir.to_path_buf();
        let handle = thread::Builder::new()
            .name("localscribe-storage-writer".to_string())
            .spawn(move || writer_loop(writer_conn, writer_dir, rx))
            .map_err(|e| {
                storage_error(
                    ErrorCode::StorageIoFailed,
                    format!("spawn storage writer thread: {e}"),
                )
            })?;

        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            writer_tx: Some(tx),
            writer_handle: Some(handle),
            reader: Mutex::new(reader_conn),
            _lock_file: lock_file,
        })
    }

    fn send_write_msg<T>(
        &self,
        make: impl FnOnce(Sender<AppResult<T>>) -> WriteMsg,
    ) -> AppResult<T> {
        let tx = self.writer_tx.as_ref().ok_or_else(|| {
            storage_error(ErrorCode::InvalidState, "storage handle is shutting down")
        })?;
        let (reply_tx, reply_rx) = bounded::<AppResult<T>>(1);
        tx.send(make(reply_tx)).map_err(|_| {
            storage_error(ErrorCode::InvalidState, "storage writer thread is unavailable")
        })?;
        reply_rx.recv().map_err(|_| {
            storage_error(ErrorCode::InvalidState, "storage writer thread stopped before replying")
        })?
    }

    fn with_reader<T>(&self, f: impl FnOnce(&mut Connection) -> AppResult<T>) -> AppResult<T> {
        let mut conn = self.reader.lock().map_err(|_| {
            storage_error(ErrorCode::Internal, "storage reader mutex poisoned")
        })?;
        f(&mut conn)
    }

    pub fn render_export(
        &self,
        session_id: &str,
        format: ExportFormat,
        expected_last_seq: Option<u64>,
    ) -> AppResult<(String, u64, u64)> {
        let (session_snapshot, high_water, segments_with_revisions, timeline, gaps) =
            self.with_reader(|conn| {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Deferred)
                    .map_err(sql_err)?;
                let session = load_session_row(&tx, session_id)?;
                let high_water = expected_last_seq
                    .map(|expected| expected.min(session.last_seq))
                    .unwrap_or(session.last_seq);
                let session_snapshot = load_session_row_as_of(&tx, session_id, high_water)?;
                let segments = load_all_segments_as_of(&tx, session_id, high_water)?;
                let mut segments_with_revisions = Vec::with_capacity(segments.len());
                for segment in segments {
                    let revisions =
                        load_revision_rows(&tx, session_id, &segment.segment_id, Some(high_water))?;
                    segments_with_revisions.push((segment, revisions));
                }
                let timeline = load_timeline_entries(&tx, session_id, Some(high_water))?;
                let gaps = load_gaps(&tx, session_id, high_water)?;
                tx.commit().map_err(sql_err)?;
                Ok((
                    session_snapshot,
                    high_water,
                    segments_with_revisions,
                    timeline,
                    gaps,
                ))
            })?;
        let bytes = export::render(
            format,
            &session_snapshot,
            high_water,
            &segments_with_revisions,
            &timeline,
            &gaps,
        )?;
        let content = String::from_utf8(bytes).map_err(|e| {
            storage_error(ErrorCode::Internal, format!("export output is not utf-8: {e}"))
        })?;
        Ok((content, high_water, segments_with_revisions.len() as u64))
    }
}

impl Drop for SqliteStorage {
    fn drop(&mut self) {
        drop(self.writer_tx.take());
        if let Some(handle) = self.writer_handle.take() {
            let _ = handle.join();
        }
    }
}

fn writer_loop(mut conn: Connection, data_dir: PathBuf, rx: Receiver<WriteMsg>) {
    while let Ok(msg) = rx.recv() {
        match msg {
            WriteMsg::Op { op, reply } => {
                let result = apply_write_op(&mut conn, &data_dir, &op);
                let _ = reply.send(result);
            }
            WriteMsg::Edit { req, reply } => {
                let result = apply_edit_segment(&mut conn, &req);
                let _ = reply.send(result);
            }
            WriteMsg::Select { req, reply } => {
                let result = apply_select_revision(&mut conn, &req);
                let _ = reply.send(result);
            }
            WriteMsg::Recover { reply } => {
                let result = apply_recover_interrupted(&mut conn);
                let _ = reply.send(result);
            }
            WriteMsg::SaveNote { req, reply } => {
                let result = apply_save_note(&mut conn, &req);
                let _ = reply.send(result);
            }
            WriteMsg::UpdateNote { req, reply } => {
                let result = apply_update_note(&mut conn, &req);
                let _ = reply.send(result);
            }
            WriteMsg::DeleteNote { note_id, reply } => {
                let result = apply_delete_note(&mut conn, &note_id);
                let _ = reply.send(result);
            }
            WriteMsg::ImportVideoSession { req, reply } => {
                let result = apply_import_video_session(&mut conn, &req);
                let _ = reply.send(result);
            }
        }
    }
}

fn open_writer_connection(db_path: &Path) -> AppResult<Connection> {
    let mut conn = Connection::open(db_path).map_err(sql_err)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(sql_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(sql_err)?;
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(sql_err)?;
    if !journal_mode.eq_ignore_ascii_case("wal") {
        return Err(storage_error(
            ErrorCode::StorageIoFailed,
            format!("failed to enable WAL journal mode (got '{journal_mode}')"),
        ));
    }
    conn.pragma_update(None, "synchronous", "FULL")
        .map_err(sql_err)?;
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(sql_err)?;
    if version < 1 {
        conn.execute_batch(include_str!("../migrations/0001_init.sql"))
            .map_err(sql_err)?;
    }
    if version < 2 {
        conn.execute_batch(include_str!("../migrations/0002_ai_notes.sql"))
            .map_err(sql_err)?;
    }
    if version < 3 {
        migrate_v3(&mut conn)?;
    }
    Ok(conn)
}

fn migrate_v3(conn: &mut Connection) -> AppResult<()> {
    let tx = begin_immediate(conn)?;
    let existing_columns: Vec<String> = {
        let mut stmt = tx.prepare("PRAGMA table_info(sessions)").map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(sql_err)?
    };
    for (column, ddl) in [
        (
            "source_url",
            "ALTER TABLE sessions ADD COLUMN source_url TEXT",
        ),
        (
            "source_platform",
            "ALTER TABLE sessions ADD COLUMN source_platform TEXT",
        ),
    ] {
        if !existing_columns.iter().any(|c| c == column) {
            tx.execute_batch(ddl).map_err(sql_err)?;
        }
    }
    tx.pragma_update(None, "user_version", 3).map_err(sql_err)?;
    tx.commit().map_err(sql_err)?;
    Ok(())
}

fn open_reader_connection(db_path: &Path) -> AppResult<Connection> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(sql_err)?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(sql_err)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(sql_err)?;
    Ok(conn)
}

fn begin_immediate(conn: &mut Connection) -> AppResult<Transaction<'_>> {
    conn.transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_err)
}

// ---------------------------------------------------------------------------
// Error and conversion helpers
// ---------------------------------------------------------------------------

fn storage_error(code: ErrorCode, message: impl Into<String>) -> AppError {
    AppError::new(code, Stage::Storage, message)
}

fn not_found(what: &str, id: &str) -> AppError {
    storage_error(ErrorCode::NotFound, format!("{what} not found: {id}"))
}

fn invalid_argument(message: impl Into<String>) -> AppError {
    storage_error(ErrorCode::InvalidArgument, message)
}

fn corrupt(message: impl Into<String>) -> AppError {
    storage_error(ErrorCode::StorageCorrupt, message)
}

fn sql_err(err: rusqlite::Error) -> AppError {
    let retryable = matches!(
        &err,
        rusqlite::Error::SqliteFailure(e, _)
            if matches!(
                e.code,
                rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked
            )
    );
    let mut app = storage_error(ErrorCode::StorageIoFailed, format!("sqlite error: {err}"));
    if retryable {
        app = app.retryable();
    }
    app
}

fn json_err(err: serde_json::Error) -> AppError {
    storage_error(ErrorCode::Internal, format!("json error: {err}"))
}

fn enum_to_str<T: Serialize>(value: &T) -> AppResult<String> {
    match serde_json::to_value(value).map_err(json_err)? {
        serde_json::Value::String(s) => Ok(s),
        _ => Err(storage_error(
            ErrorCode::Internal,
            "expected enum to serialize as a string",
        )),
    }
}

fn parse_enum<T: DeserializeOwned>(value: &str) -> AppResult<T> {
    serde_json::from_value(serde_json::Value::String(value.to_string()))
        .map_err(|e| corrupt(format!("invalid stored enum value '{value}': {e}")))
}

fn u64_sql(value: u64) -> AppResult<i64> {
    i64::try_from(value).map_err(|_| corrupt(format!("value {value} exceeds SQLite INTEGER range")))
}

fn sql_u64(value: i64) -> AppResult<u64> {
    u64::try_from(value).map_err(|_| corrupt(format!("negative INTEGER {value} where u64 expected")))
}

fn sql_u32(value: i64) -> AppResult<u32> {
    u32::try_from(value).map_err(|_| corrupt(format!("INTEGER {value} out of u32 range")))
}

fn sql_u16(value: i64) -> AppResult<u16> {
    u16::try_from(value).map_err(|_| corrupt(format!("INTEGER {value} out of u16 range")))
}

fn sql_opt_u32(value: Option<i64>) -> AppResult<Option<u32>> {
    value.map(sql_u32).transpose()
}

fn count_query(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> AppResult<u64> {
    let count: i64 = conn.query_row(sql, params, |row| row.get(0)).map_err(sql_err)?;
    sql_u64(count)
}

fn count_u32(conn: &Connection, sql: &str, params: impl rusqlite::Params) -> AppResult<u32> {
    let count = count_query(conn, sql, params)?;
    u32::try_from(count).map_err(|_| corrupt("row count overflow"))
}

fn now_utc() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn terminal_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Completed | SessionStatus::Interrupted | SessionStatus::Error
    )
}

fn active_status(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Loading
            | SessionStatus::Live
            | SessionStatus::Pausing
            | SessionStatus::Paused
            | SessionStatus::Stopping
    )
}

fn timeline_kind_for_status(status: SessionStatus) -> TimelineEventKind {
    match status {
        SessionStatus::Pausing | SessionStatus::Paused | SessionStatus::Stopping => {
            TimelineEventKind::Pause
        }
        SessionStatus::Loading | SessionStatus::Live => TimelineEventKind::Resume,
        SessionStatus::Completed => TimelineEventKind::SessionCompleted,
        SessionStatus::Interrupted => TimelineEventKind::SessionInterrupted,
        SessionStatus::Error => TimelineEventKind::SessionError,
    }
}

fn conflict_error(
    session_id: &str,
    segment_id: &str,
    current_rev: u32,
    current_text: String,
    selection_seq: u64,
) -> AppError {
    AppError::new(ErrorCode::Conflict, Stage::Storage, "edit conflict").with_conflict(EditConflict {
        session_id: session_id.to_string(),
        segment_id: segment_id.to_string(),
        current_rev,
        current_text,
        selection_seq,
    })
}

fn resolve_managed_path(data_dir: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() {
        return None;
    }
    let rel = Path::new(relative);
    if rel.is_absolute() {
        return None;
    }
    for component in rel.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => return None,
        }
    }
    Some(data_dir.join(rel))
}

// ---------------------------------------------------------------------------
// Row helpers
// ---------------------------------------------------------------------------

fn raw_session_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSession> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
        row.get(13)?,
    ))
}

fn preview_from_text(s: String) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        let mut preview: String = trimmed.chars().take(80).collect();
        if trimmed.chars().count() > 80 {
            preview.push('…');
        }
        Some(preview)
    }
}

fn load_session_preview(conn: &Connection, session_id: &str) -> AppResult<Option<String>> {
    let text: Option<String> = conn
        .query_row(
            "SELECT r.text FROM segments s \
             JOIN revisions r ON r.session_id = s.session_id AND r.segment_id = s.segment_id AND r.rev = s.selected_rev \
             WHERE s.session_id = ?1 \
             ORDER BY s.start_ms ASC, s.created_seq ASC, s.segment_id ASC \
             LIMIT 1",
            params![session_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(text.and_then(preview_from_text))
}

fn load_session_preview_as_of(
    conn: &Connection,
    session_id: &str,
    as_of: u64,
) -> AppResult<Option<String>> {
    let raw = conn
        .query_row(
            "SELECT session_id, segment_id, epoch, start_ms, end_ms, created_seq, \
             cut_reason, estimated FROM segments \
             WHERE session_id = ?1 AND created_seq <= ?2 \
             ORDER BY start_ms ASC, created_seq ASC, segment_id ASC \
             LIMIT 1",
            params![session_id, u64_sql(as_of)?],
            raw_segment_lite_from_row,
        )
        .optional()
        .map_err(sql_err)?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let segment = reconstruct_segment_as_of(conn, raw, as_of)?;
    Ok(preview_from_text(segment.text))
}

fn session_from_raw(
    raw: RawSession,
    segment_count: u64,
    gap_count: u64,
    preview_text: Option<String>,
) -> AppResult<SessionRow> {
    let (
        id,
        title,
        started_utc,
        ended_utc,
        status,
        model_id,
        model_version,
        precision,
        backend,
        last_seq,
        last_committed_ms,
        end_reason,
        source_url,
        source_platform,
    ) = raw;
    Ok(SessionRow {
        id,
        title,
        started_utc,
        ended_utc,
        status: parse_enum(&status)?,
        model_id,
        model_version,
        precision: parse_enum(&precision)?,
        backend: parse_enum(&backend)?,
        last_seq: sql_u64(last_seq)?,
        last_committed_ms: sql_u64(last_committed_ms)?,
        segment_count,
        gap_count,
        end_reason,
        preview_text,
        source_url,
        source_platform,
    })
}

fn load_session_row(conn: &Connection, session_id: &str) -> AppResult<SessionRow> {
    let sql = format!("{SESSION_SELECT} WHERE id = ?1");
    let raw = conn
        .query_row(&sql, params![session_id], raw_session_from_row)
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("session", session_id))?;
    let segment_count = count_query(
        conn,
        "SELECT COUNT(*) FROM segments WHERE session_id = ?1",
        params![session_id],
    )?;
    let gap_count = count_query(
        conn,
        "SELECT COUNT(*) FROM timeline_events WHERE session_id = ?1 AND kind = 'gap'",
        params![session_id],
    )?;
    let preview_text = load_session_preview(conn, session_id)?;
    session_from_raw(raw, segment_count, gap_count, preview_text)
}

fn load_session_row_as_of(conn: &Connection, session_id: &str, as_of: u64) -> AppResult<SessionRow> {
    let sql = format!("{SESSION_SELECT} WHERE id = ?1");
    let raw = conn
        .query_row(&sql, params![session_id], raw_session_from_row)
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("session", session_id))?;
    let as_of_sql = u64_sql(as_of)?;
    let segment_count = count_query(
        conn,
        "SELECT COUNT(*) FROM segments WHERE session_id = ?1 AND created_seq <= ?2",
        params![session_id, as_of_sql],
    )?;
    let gap_count = count_query(
        conn,
        "SELECT COUNT(*) FROM timeline_events WHERE session_id = ?1 AND kind = 'gap' AND seq <= ?2",
        params![session_id, as_of_sql],
    )?;
    let preview_text = load_session_preview_as_of(conn, session_id, as_of)?;
    let mut session = session_from_raw(raw, segment_count, gap_count, preview_text)?;
    session.last_seq = as_of;
    Ok(session)
}

fn session_exists(conn: &Connection, session_id: &str) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sessions WHERE id = ?1",
            params![session_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(sql_err)?
        .is_some())
}

fn current_progress(conn: &Connection, session_id: &str) -> AppResult<(u64, u64)> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT last_seq, last_committed_ms FROM sessions WHERE id = ?1",
            params![session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql_err)?;
    let (last_seq, last_committed_ms) =
        row.ok_or_else(|| not_found("session", session_id))?;
    Ok((sql_u64(last_seq)?, sql_u64(last_committed_ms)?))
}

fn update_session_seq(conn: &Connection, session_id: &str, seq: u64) -> AppResult<()> {
    conn.execute(
        "UPDATE sessions SET last_seq = ?1 WHERE id = ?2",
        params![u64_sql(seq)?, session_id],
    )
    .map_err(sql_err)?;
    Ok(())
}

fn epoch_exists(conn: &Connection, session_id: &str, epoch: u32) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM epochs WHERE session_id = ?1 AND epoch = ?2",
            params![session_id, i64::from(epoch)],
            |_| Ok(()),
        )
        .optional()
        .map_err(sql_err)?
        .is_some())
}

fn load_epoch_row(conn: &Connection, session_id: &str, epoch: u32) -> AppResult<EpochRow> {
    type RawEpoch = (
        String,
        i64,
        String,
        String,
        i64,
        i64,
        i64,
        Option<i64>,
        Option<String>,
    );
    let raw: RawEpoch = conn
        .query_row(
            "SELECT session_id, epoch, device_id, device_name, source_sample_rate, \
             source_channels, start_ms, end_ms, end_reason FROM epochs \
             WHERE session_id = ?1 AND epoch = ?2",
            params![session_id, i64::from(epoch)],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            },
        )
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("epoch", &format!("{session_id}/{epoch}")))?;
    Ok(EpochRow {
        session_id: raw.0,
        epoch: sql_u32(raw.1)?,
        device_id: raw.2,
        device_name: raw.3,
        source_sample_rate: sql_u32(raw.4)?,
        source_channels: sql_u16(raw.5)?,
        start_ms: sql_u64(raw.6)?,
        end_ms: raw.7.map(sql_u64).transpose()?,
        end_reason: raw.8,
    })
}

fn segment_exists(conn: &Connection, session_id: &str, segment_id: &str) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM segments WHERE session_id = ?1 AND segment_id = ?2",
            params![session_id, segment_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(sql_err)?
        .is_some())
}

fn load_revision_text(
    conn: &Connection,
    session_id: &str,
    segment_id: &str,
    rev: u32,
) -> AppResult<String> {
    conn.query_row(
        "SELECT text FROM revisions WHERE session_id = ?1 AND segment_id = ?2 AND rev = ?3",
        params![session_id, segment_id, i64::from(rev)],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(sql_err)?
    .ok_or_else(|| corrupt(format!("missing revision {rev} for segment {segment_id}")))
}

fn raw_segment_full_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSegmentFull> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
    ))
}

fn segment_from_raw_full(conn: &Connection, raw: RawSegmentFull) -> AppResult<SegmentRow> {
    let session_id = raw.0;
    let segment_id = raw.1;
    let selected_rev = sql_u32(raw.6)?;
    let text = load_revision_text(conn, &session_id, &segment_id, selected_rev)?;
    let revision_count = count_u32(
        conn,
        "SELECT COUNT(*) FROM revisions WHERE session_id = ?1 AND segment_id = ?2",
        params![session_id, segment_id],
    )?;
    Ok(SegmentRow {
        session_id,
        segment_id,
        epoch: sql_u32(raw.2)?,
        start_ms: sql_u64(raw.3)?,
        end_ms: sql_u64(raw.4)?,
        created_seq: sql_u64(raw.5)?,
        selected_rev,
        selection_seq: sql_u64(raw.7)?,
        text,
        revision_count,
        cut_reason: parse_enum(&raw.8)?,
        estimated: raw.9 != 0,
    })
}

fn load_segment_row(
    conn: &Connection,
    session_id: &str,
    segment_id: &str,
) -> AppResult<SegmentRow> {
    let raw = conn
        .query_row(
            "SELECT session_id, segment_id, epoch, start_ms, end_ms, created_seq, \
             selected_rev, selection_seq, cut_reason, estimated FROM segments \
             WHERE session_id = ?1 AND segment_id = ?2",
            params![session_id, segment_id],
            raw_segment_full_from_row,
        )
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("segment", segment_id))?;
    segment_from_raw_full(conn, raw)
}

fn revision_exists(
    conn: &Connection,
    session_id: &str,
    segment_id: &str,
    rev: u32,
) -> AppResult<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM revisions WHERE session_id = ?1 AND segment_id = ?2 AND rev = ?3",
            params![session_id, segment_id, i64::from(rev)],
            |_| Ok(()),
        )
        .optional()
        .map_err(sql_err)?
        .is_some())
}

fn max_rev(conn: &Connection, session_id: &str, segment_id: &str) -> AppResult<u32> {
    let max: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(rev), 0) FROM revisions WHERE session_id = ?1 AND segment_id = ?2",
            params![session_id, segment_id],
            |row| row.get(0),
        )
        .map_err(sql_err)?;
    sql_u32(max)
}

fn raw_revision_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawRevision> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn revision_from_raw(raw: RawRevision) -> AppResult<RevisionRow> {
    Ok(RevisionRow {
        session_id: raw.0,
        segment_id: raw.1,
        rev: sql_u32(raw.2)?,
        kind: parse_enum(&raw.3)?,
        text: raw.4,
        base_rev: sql_opt_u32(raw.5)?,
        created_seq: sql_u64(raw.6)?,
        created_utc: raw.7,
    })
}

fn load_revision_row(
    conn: &Connection,
    session_id: &str,
    segment_id: &str,
    rev: u32,
) -> AppResult<RevisionRow> {
    let raw = conn
        .query_row(
            "SELECT session_id, segment_id, rev, kind, text, base_rev, created_seq, created_utc \
             FROM revisions WHERE session_id = ?1 AND segment_id = ?2 AND rev = ?3",
            params![session_id, segment_id, i64::from(rev)],
            raw_revision_from_row,
        )
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("revision", &format!("{segment_id}/{rev}")))?;
    revision_from_raw(raw)
}

fn load_revision_rows(
    conn: &Connection,
    session_id: &str,
    segment_id: &str,
    as_of: Option<u64>,
) -> AppResult<Vec<RevisionRow>> {
    let raws: Vec<RawRevision> = if let Some(as_of) = as_of {
        let mut stmt = conn
            .prepare(
                "SELECT session_id, segment_id, rev, kind, text, base_rev, created_seq, created_utc \
                 FROM revisions WHERE session_id = ?1 AND segment_id = ?2 AND created_seq <= ?3 \
                 ORDER BY rev ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![session_id, segment_id, u64_sql(as_of)?],
                raw_revision_from_row,
            )
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    } else {
        let mut stmt = conn
            .prepare(
                "SELECT session_id, segment_id, rev, kind, text, base_rev, created_seq, created_utc \
                 FROM revisions WHERE session_id = ?1 AND segment_id = ?2 ORDER BY rev ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![session_id, segment_id], raw_revision_from_row)
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    };
    raws.into_iter().map(revision_from_raw).collect()
}

fn raw_timeline_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawTimeline> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
    ))
}

fn timeline_from_raw(raw: RawTimeline) -> AppResult<TimelineEntry> {
    Ok(TimelineEntry {
        session_id: raw.0,
        seq: sql_u64(raw.1)?,
        kind: parse_enum(&raw.2)?,
        epoch: sql_opt_u32(raw.3)?,
        segment_id: raw.4,
        rev: sql_opt_u32(raw.5)?,
        start_ms: sql_u64(raw.6)?,
        end_ms: sql_u64(raw.7)?,
        reason: raw.8,
    })
}

fn load_timeline_entries(
    conn: &Connection,
    session_id: &str,
    as_of: Option<u64>,
) -> AppResult<Vec<TimelineEntry>> {
    const COLS: &str = "SELECT session_id, seq, kind, epoch, segment_id, rev, start_ms, end_ms, \
                        reason FROM timeline_events";
    let raws: Vec<RawTimeline> = if let Some(as_of) = as_of {
        let sql = format!("{COLS} WHERE session_id = ?1 AND seq <= ?2 ORDER BY seq ASC");
        let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(params![session_id, u64_sql(as_of)?], raw_timeline_from_row)
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    } else {
        let sql = format!("{COLS} WHERE session_id = ?1 ORDER BY seq ASC");
        let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(params![session_id], raw_timeline_from_row)
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    };
    raws.into_iter().map(timeline_from_raw).collect()
}

fn load_gaps(conn: &Connection, session_id: &str, as_of: u64) -> AppResult<Vec<GapEvent>> {
    type RawGap = (i64, i64, Option<String>, Option<String>);
    let mut stmt = conn
        .prepare(
            "SELECT start_ms, end_ms, reason, payload_json FROM timeline_events \
             WHERE session_id = ?1 AND kind = 'gap' AND seq <= ?2 ORDER BY seq ASC",
        )
        .map_err(sql_err)?;
    let rows = stmt
        .query_map(params![session_id, u64_sql(as_of)?], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(sql_err)?;
    let raws: Vec<RawGap> = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)?;
    let mut gaps = Vec::with_capacity(raws.len());
    for (start_ms, end_ms, reason, payload) in raws {
        let start_ms = sql_u64(start_ms)?;
        let end_ms = sql_u64(end_ms)?;
        let gap = if let Some(payload) = payload {
            let event: CommittedEvent = serde_json::from_str(&payload)
                .map_err(|e| corrupt(format!("invalid gap payload: {e}")))?;
            match event.data {
                DurableEvent::Gap { gap } => gap,
                _ => GapEvent {
                    start_ms,
                    end_ms,
                    dropped_frames: 0,
                    reason: reason.unwrap_or_default(),
                },
            }
        } else {
            GapEvent {
                start_ms,
                end_ms,
                dropped_frames: 0,
                reason: reason.unwrap_or_default(),
            }
        };
        gaps.push(gap);
    }
    Ok(gaps)
}

fn raw_segment_lite_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawSegmentLite> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
    ))
}

fn reconstruct_segment_as_of(
    conn: &Connection,
    raw: RawSegmentLite,
    as_of: u64,
) -> AppResult<SegmentRow> {
    let (session_id, segment_id, epoch, start_ms, end_ms, created_seq, cut_reason, estimated) = raw;
    let epoch = sql_u32(epoch)?;
    let start_ms = sql_u64(start_ms)?;
    let end_ms = sql_u64(end_ms)?;
    let created_seq = sql_u64(created_seq)?;
    let as_of_sql = u64_sql(as_of)?;

    let mut selected_rev = 1u32;
    let mut selection_seq = created_seq;
    let payloads: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT payload_json FROM timeline_events \
                 WHERE session_id = ?1 AND segment_id = ?2 AND seq <= ?3 \
                 AND payload_json IS NOT NULL ORDER BY seq DESC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![session_id, segment_id, as_of_sql], |row| {
                row.get::<_, String>(0)
            })
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    };
    for payload in payloads {
        let event: CommittedEvent = serde_json::from_str(&payload)
            .map_err(|e| corrupt(format!("invalid timeline payload: {e}")))?;
        if let DurableEvent::Revision { change } = event.data
            && change.segment_id == segment_id
        {
            selected_rev = change.selected_rev;
            selection_seq = change.selection_seq;
            break;
        }
    }

    let revision_count = count_u32(
        conn,
        "SELECT COUNT(*) FROM revisions \
         WHERE session_id = ?1 AND segment_id = ?2 AND created_seq <= ?3",
        params![session_id, segment_id, as_of_sql],
    )?;
    let text: Option<String> = conn
        .query_row(
            "SELECT text FROM revisions \
             WHERE session_id = ?1 AND segment_id = ?2 AND rev = ?3 AND created_seq <= ?4",
            params![session_id, segment_id, i64::from(selected_rev), as_of_sql],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    let text = text.ok_or_else(|| {
        corrupt(format!(
            "missing revision {selected_rev} for segment {segment_id} at seq {as_of}"
        ))
    })?;

    Ok(SegmentRow {
        session_id,
        segment_id,
        epoch,
        start_ms,
        end_ms,
        created_seq,
        selected_rev,
        selection_seq,
        text,
        revision_count,
        cut_reason: parse_enum(&cut_reason)?,
        estimated: estimated != 0,
    })
}

fn query_snapshot_segments(
    conn: &Connection,
    session_id: &str,
    as_of: u64,
    limit_plus_one: i64,
    cursor: Option<(u64, String)>,
) -> AppResult<Vec<RawSegmentLite>> {
    const SELECT: &str = "SELECT session_id, segment_id, epoch, start_ms, end_ms, created_seq, \
                          cut_reason, estimated FROM segments";
    if let Some((cursor_start, cursor_segment)) = cursor {
        let sql = format!(
            "{SELECT} WHERE session_id = ?1 AND created_seq <= ?2 \
             AND (start_ms < ?3 OR (start_ms = ?3 AND segment_id < ?4)) \
             ORDER BY start_ms DESC, segment_id DESC LIMIT ?5"
        );
        let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![
                    session_id,
                    u64_sql(as_of)?,
                    u64_sql(cursor_start)?,
                    cursor_segment,
                    limit_plus_one
                ],
                raw_segment_lite_from_row,
            )
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)
    } else {
        let sql = format!(
            "{SELECT} WHERE session_id = ?1 AND created_seq <= ?2 \
             ORDER BY start_ms DESC, segment_id DESC LIMIT ?3"
        );
        let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![session_id, u64_sql(as_of)?, limit_plus_one],
                raw_segment_lite_from_row,
            )
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)
    }
}

fn parse_segment_cursor(cursor: &str) -> AppResult<(u64, String)> {
    let (ms_part, segment_part) = cursor
        .split_once(':')
        .ok_or_else(|| invalid_argument(format!("invalid segment cursor: {cursor}")))?;
    let start_ms = ms_part
        .parse::<u64>()
        .map_err(|_| invalid_argument(format!("invalid segment cursor: {cursor}")))?;
    Ok((start_ms, segment_part.to_string()))
}

fn load_all_segments_as_of(
    conn: &Connection,
    session_id: &str,
    as_of: u64,
) -> AppResult<Vec<SegmentRow>> {
    let raws: Vec<RawSegmentLite> = {
        let mut stmt = conn
            .prepare(
                "SELECT session_id, segment_id, epoch, start_ms, end_ms, created_seq, \
                 cut_reason, estimated FROM segments \
                 WHERE session_id = ?1 AND created_seq <= ?2 \
                 ORDER BY start_ms ASC, segment_id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(
                params![session_id, u64_sql(as_of)?],
                raw_segment_lite_from_row,
            )
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    };
    let mut segments = Vec::with_capacity(raws.len());
    for raw in raws {
        segments.push(reconstruct_segment_as_of(conn, raw, as_of)?);
    }
    Ok(segments)
}

// ---------------------------------------------------------------------------
// Event emission and idempotency
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn emit_event(
    conn: &Connection,
    session_id: &str,
    seq: u64,
    op_id: &str,
    event_index: u32,
    kind: TimelineEventKind,
    epoch: Option<u32>,
    segment_id: Option<&str>,
    rev: Option<u32>,
    start_ms: u64,
    end_ms: u64,
    reason: Option<&str>,
    data: DurableEvent,
) -> AppResult<CommittedEvent> {
    let event = CommittedEvent {
        session_id: session_id.to_string(),
        epoch,
        seq,
        data,
    };
    let payload_json = serde_json::to_string(&event).map_err(json_err)?;
    let kind_str = enum_to_str(&kind)?;
    conn.execute(
        "INSERT INTO timeline_events (session_id, seq, kind, epoch, segment_id, rev, start_ms, \
         end_ms, reason, op_id, event_index, payload_json) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            session_id,
            u64_sql(seq)?,
            kind_str,
            epoch.map(i64::from),
            segment_id,
            rev.map(i64::from),
            u64_sql(start_ms)?,
            u64_sql(end_ms)?,
            reason,
            op_id,
            i64::from(event_index),
            payload_json
        ],
    )
    .map_err(sql_err)?;
    Ok(event)
}

#[derive(Serialize, serde::Deserialize)]
struct StoredAck {
    session_id: String,
    #[serde(with = "localscribe_protocol::seq_serde")]
    last_seq: u64,
    events: Vec<CommittedEvent>,
}

fn ack_to_json(ack: &CommitAck) -> AppResult<String> {
    let stored = StoredAck {
        session_id: ack.session_id.clone(),
        last_seq: ack.last_seq,
        events: ack.events.clone(),
    };
    serde_json::to_string(&stored).map_err(json_err)
}

fn load_idempotency_json(
    conn: &Connection,
    session_id: &str,
    op_id: &str,
    fingerprint: &str,
) -> AppResult<Option<String>> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT fingerprint, ack_json FROM idempotency_ops \
             WHERE session_id = ?1 AND op_id = ?2",
            params![session_id, op_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql_err)?;
    match row {
        None => Ok(None),
        Some((stored_fp, ack_json)) => {
            if stored_fp != fingerprint {
                return Err(storage_error(
                    ErrorCode::Conflict,
                    format!("op_id '{op_id}' was already used with a different payload"),
                ));
            }
            Ok(Some(ack_json))
        }
    }
}

fn check_ack_idem(
    conn: &Connection,
    session_id: &str,
    op_id: &str,
    fingerprint: &str,
) -> AppResult<Option<CommitAck>> {
    match load_idempotency_json(conn, session_id, op_id, fingerprint)? {
        None => Ok(None),
        Some(ack_json) => {
            let stored: StoredAck = serde_json::from_str(&ack_json)
                .map_err(|e| corrupt(format!("corrupt idempotent ack: {e}")))?;
            Ok(Some(CommitAck {
                session_id: stored.session_id,
                last_seq: stored.last_seq,
                events: stored.events,
            }))
        }
    }
}

fn check_outcome_idem(
    conn: &Connection,
    session_id: &str,
    op_id: &str,
    fingerprint: &str,
) -> AppResult<Option<EditSegmentOutcome>> {
    match load_idempotency_json(conn, session_id, op_id, fingerprint)? {
        None => Ok(None),
        Some(ack_json) => {
            let outcome: EditSegmentOutcome = serde_json::from_str(&ack_json)
                .map_err(|e| corrupt(format!("corrupt idempotent outcome: {e}")))?;
            Ok(Some(outcome))
        }
    }
}

fn save_idempotency(
    conn: &Connection,
    session_id: &str,
    op_id: &str,
    fingerprint: &str,
    ack_json: &str,
) -> AppResult<()> {
    conn.execute(
        "INSERT INTO idempotency_ops (session_id, op_id, fingerprint, ack_json) \
         VALUES (?1, ?2, ?3, ?4)",
        params![session_id, op_id, fingerprint, ack_json],
    )
    .map_err(sql_err)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Write transaction handlers
// ---------------------------------------------------------------------------

fn apply_write_op(
    conn: &mut Connection,
    data_dir: &Path,
    op: &WriteOp,
) -> AppResult<CommitAck> {
    let fingerprint = format!("{op:?}");
    match op {
        WriteOp::CreateSession {
            op_id,
            session_id,
            title,
            model_id,
            model_version,
            precision,
            backend,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            if session_exists(&tx, session_id)? {
                return Err(storage_error(
                    ErrorCode::AlreadyExists,
                    format!("session already exists: {session_id}"),
                ));
            }
            let seq = 1u64;
            let started_utc = now_utc();
            let session_row = SessionRow {
                id: session_id.clone(),
                title: title.clone(),
                started_utc: started_utc.clone(),
                ended_utc: None,
                status: SessionStatus::Loading,
                model_id: model_id.clone(),
                model_version: model_version.clone(),
                precision: *precision,
                backend: *backend,
                last_seq: seq,
                last_committed_ms: 0,
                segment_count: 0,
                gap_count: 0,
                end_reason: None,
                preview_text: None,
                source_url: None,
                source_platform: None,
            };
            tx.execute(
                "INSERT INTO sessions (id, title, started_utc, ended_utc, status, model_id, \
                 model_version, precision, backend, last_seq, last_committed_ms, end_reason) \
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, 0, NULL)",
                params![
                    session_id,
                    title,
                    started_utc,
                    enum_to_str(&SessionStatus::Loading)?,
                    model_id,
                    model_version,
                    enum_to_str(precision)?,
                    enum_to_str(backend)?,
                    u64_sql(seq)?
                ],
            )
            .map_err(sql_err)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::SessionCreated,
                None,
                None,
                None,
                0,
                0,
                None,
                DurableEvent::SessionChanged {
                    session: session_row,
                },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::UpdateSessionStatus {
            op_id,
            session_id,
            status,
            end_reason,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let current = load_session_row(&tx, session_id)?;
            let ended_utc = if terminal_status(*status) {
                current
                    .ended_utc
                    .clone()
                    .or_else(|| Some(now_utc()))
            } else {
                current.ended_utc.clone()
            };
            let seq = current.last_seq + 1;
            tx.execute(
                "UPDATE sessions SET status = ?1, end_reason = ?2, ended_utc = ?3, \
                 last_seq = ?4 WHERE id = ?5",
                params![
                    enum_to_str(status)?,
                    end_reason.as_deref(),
                    ended_utc.as_deref(),
                    u64_sql(seq)?,
                    session_id
                ],
            )
            .map_err(sql_err)?;
            let updated = load_session_row(&tx, session_id)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                timeline_kind_for_status(*status),
                None,
                None,
                None,
                0,
                updated.last_committed_ms,
                end_reason.as_deref(),
                DurableEvent::SessionChanged {
                    session: updated,
                },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::RenameSession {
            op_id,
            session_id,
            title,
        } => {
            let trimmed = title.trim();
            if trimmed.is_empty() {
                return Err(invalid_argument("session title cannot be empty"));
            }
            if trimmed.chars().count() > 120 {
                return Err(invalid_argument("session title exceeds 120 characters"));
            }
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let current = load_session_row(&tx, session_id)?;
            let seq = current.last_seq + 1;
            tx.execute(
                "UPDATE sessions SET title = ?1, last_seq = ?2 WHERE id = ?3",
                params![trimmed, u64_sql(seq)?, session_id],
            )
            .map_err(sql_err)?;
            let updated = load_session_row(&tx, session_id)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::SessionRenamed,
                None,
                None,
                None,
                0,
                updated.last_committed_ms,
                None,
                DurableEvent::SessionChanged { session: updated },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::OpenEpoch {
            op_id,
            session_id,
            epoch,
            device_id,
            device_name,
            source_sample_rate,
            source_channels,
            start_ms,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            if !session_exists(&tx, session_id)? {
                return Err(not_found("session", session_id));
            }
            if epoch_exists(&tx, session_id, *epoch)? {
                return Err(storage_error(
                    ErrorCode::AlreadyExists,
                    format!("epoch {epoch} already exists for session {session_id}"),
                ));
            }
            let (last_seq, _) = current_progress(&tx, session_id)?;
            let seq = last_seq + 1;
            tx.execute(
                "INSERT INTO epochs (session_id, epoch, device_id, device_name, \
                 source_sample_rate, source_channels, start_ms, end_ms, end_reason) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL)",
                params![
                    session_id,
                    i64::from(*epoch),
                    device_id,
                    device_name,
                    i64::from(*source_sample_rate),
                    i64::from(*source_channels),
                    u64_sql(*start_ms)?
                ],
            )
            .map_err(sql_err)?;
            update_session_seq(&tx, session_id, seq)?;
            let epoch_row = EpochRow {
                session_id: session_id.clone(),
                epoch: *epoch,
                device_id: device_id.clone(),
                device_name: device_name.clone(),
                source_sample_rate: *source_sample_rate,
                source_channels: *source_channels,
                start_ms: *start_ms,
                end_ms: None,
                end_reason: None,
            };
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::EpochOpened,
                Some(*epoch),
                None,
                None,
                *start_ms,
                *start_ms,
                None,
                DurableEvent::EpochChanged { epoch: epoch_row },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::CloseEpoch {
            op_id,
            session_id,
            epoch,
            end_ms,
            end_reason,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let (last_seq, last_committed) = current_progress(&tx, session_id)?;
            let existing = load_epoch_row(&tx, session_id, *epoch)?;
            tx.execute(
                "UPDATE epochs SET end_ms = ?1, end_reason = ?2 \
                 WHERE session_id = ?3 AND epoch = ?4",
                params![
                    u64_sql(*end_ms)?,
                    end_reason,
                    session_id,
                    i64::from(*epoch)
                ],
            )
            .map_err(sql_err)?;
            let seq = last_seq + 1;
            tx.execute(
                "UPDATE sessions SET last_seq = ?1, last_committed_ms = ?2 WHERE id = ?3",
                params![
                    u64_sql(seq)?,
                    u64_sql((*end_ms).max(last_committed))?,
                    session_id
                ],
            )
            .map_err(sql_err)?;
            let updated_epoch = EpochRow {
                end_ms: Some(*end_ms),
                end_reason: Some(end_reason.clone()),
                ..existing
            };
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::EpochClosed,
                Some(*epoch),
                None,
                None,
                updated_epoch.start_ms,
                *end_ms,
                Some(end_reason.as_str()),
                DurableEvent::EpochChanged {
                    epoch: updated_epoch,
                },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::CommitLiveSegment {
            op_id,
            session_id,
            epoch,
            segment_id,
            start_ms,
            end_ms,
            text,
            cut_reason,
            estimated,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            if !session_exists(&tx, session_id)? {
                return Err(not_found("session", session_id));
            }
            if !epoch_exists(&tx, session_id, *epoch)? {
                return Err(not_found(
                    "epoch",
                    &format!("{session_id}/{epoch}"),
                ));
            }
            if segment_exists(&tx, session_id, segment_id)? {
                return Err(storage_error(
                    ErrorCode::AlreadyExists,
                    format!("segment already exists: {segment_id}"),
                ));
            }
            let (last_seq, last_committed) = current_progress(&tx, session_id)?;
            let seq = last_seq + 1;
            let now = now_utc();
            let cut_reason_str = enum_to_str(cut_reason)?;
            let segment_row = SegmentRow {
                session_id: session_id.clone(),
                segment_id: segment_id.clone(),
                epoch: *epoch,
                start_ms: *start_ms,
                end_ms: *end_ms,
                created_seq: seq,
                selected_rev: 1,
                selection_seq: seq,
                text: text.clone(),
                revision_count: 1,
                cut_reason: *cut_reason,
                estimated: *estimated,
            };
            tx.execute(
                "INSERT INTO segments (session_id, segment_id, epoch, start_ms, end_ms, \
                 created_seq, selected_rev, selection_seq, cut_reason, estimated) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?6, ?7, ?8)",
                params![
                    session_id,
                    segment_id,
                    i64::from(*epoch),
                    u64_sql(*start_ms)?,
                    u64_sql(*end_ms)?,
                    u64_sql(seq)?,
                    cut_reason_str,
                    if *estimated { 1i64 } else { 0i64 }
                ],
            )
            .map_err(sql_err)?;
            tx.execute(
                "INSERT INTO revisions (session_id, segment_id, rev, kind, text, base_rev, \
                 created_seq, created_utc) VALUES (?1, ?2, 1, 'live', ?3, NULL, ?4, ?5)",
                params![session_id, segment_id, text, u64_sql(seq)?, now],
            )
            .map_err(sql_err)?;
            tx.execute(
                "UPDATE sessions SET last_seq = ?1, last_committed_ms = ?2 WHERE id = ?3",
                params![
                    u64_sql(seq)?,
                    u64_sql((*end_ms).max(last_committed))?,
                    session_id
                ],
            )
            .map_err(sql_err)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::SegmentCommitted,
                Some(*epoch),
                Some(segment_id),
                Some(1),
                *start_ms,
                *end_ms,
                Some(&cut_reason_str),
                DurableEvent::Committed {
                    segment: segment_row,
                },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::AppendRevision {
            op_id,
            session_id,
            segment_id,
            kind,
            text,
            base_rev,
            expected_selection_seq,
            select_if_manual,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let (last_seq, _) = current_progress(&tx, session_id)?;
            let segment = load_segment_row(&tx, session_id, segment_id)?;
            if !revision_exists(&tx, session_id, segment_id, *base_rev)? {
                return Err(not_found(
                    "base revision",
                    &format!("{segment_id}/{base_rev}"),
                ));
            }
            if let Some(expected) = expected_selection_seq
                && *expected != segment.selection_seq
            {
                return Err(conflict_error(
                    session_id,
                    segment_id,
                    segment.selected_rev,
                    segment.text.clone(),
                    segment.selection_seq,
                ));
            }
            let new_rev = max_rev(&tx, session_id, segment_id)? + 1;
            let append_seq = last_seq + 1;
            let now = now_utc();
            tx.execute(
                "INSERT INTO revisions (session_id, segment_id, rev, kind, text, base_rev, \
                 created_seq, created_utc) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    session_id,
                    segment_id,
                    i64::from(new_rev),
                    enum_to_str(kind)?,
                    text,
                    i64::from(*base_rev),
                    u64_sql(append_seq)?,
                    now
                ],
            )
            .map_err(sql_err)?;
            let current_selected = load_revision_row(
                &tx,
                session_id,
                segment_id,
                segment.selected_rev,
            )?;
            let will_select =
                *select_if_manual && current_selected.kind != RevisionKind::Manual;
            let mut events = Vec::with_capacity(2);
            events.push(emit_event(
                &tx,
                session_id,
                append_seq,
                op_id,
                0,
                TimelineEventKind::RevisionAppended,
                Some(segment.epoch),
                Some(segment_id),
                Some(new_rev),
                segment.start_ms,
                segment.end_ms,
                None,
                DurableEvent::Revision {
                    change: RevisionChange {
                        segment_id: segment_id.clone(),
                        rev: new_rev,
                        selected_rev: segment.selected_rev,
                        selection_seq: segment.selection_seq,
                        kind: *kind,
                        text: text.clone(),
                        base_rev: Some(*base_rev),
                    },
                },
            )?);
            let mut final_seq = append_seq;
            if will_select {
                let select_seq = append_seq + 1;
                tx.execute(
                    "UPDATE segments SET selected_rev = ?1, selection_seq = ?2 \
                     WHERE session_id = ?3 AND segment_id = ?4",
                    params![
                        i64::from(new_rev),
                        u64_sql(select_seq)?,
                        session_id,
                        segment_id
                    ],
                )
                .map_err(sql_err)?;
                events.push(emit_event(
                    &tx,
                    session_id,
                    select_seq,
                    op_id,
                    1,
                    TimelineEventKind::RevisionSelected,
                    Some(segment.epoch),
                    Some(segment_id),
                    Some(new_rev),
                    segment.start_ms,
                    segment.end_ms,
                    None,
                    DurableEvent::Revision {
                        change: RevisionChange {
                            segment_id: segment_id.clone(),
                            rev: new_rev,
                            selected_rev: new_rev,
                            selection_seq: select_seq,
                            kind: *kind,
                            text: text.clone(),
                            base_rev: Some(*base_rev),
                        },
                    },
                )?);
                final_seq = select_seq;
            }
            update_session_seq(&tx, session_id, final_seq)?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: final_seq,
                events,
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::SelectRevision {
            op_id,
            session_id,
            segment_id,
            target_rev,
            expected_selection_seq,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let segment = load_segment_row(&tx, session_id, segment_id)?;
            let target = load_revision_row(&tx, session_id, segment_id, *target_rev)?;
            if segment.selection_seq != *expected_selection_seq {
                return Err(conflict_error(
                    session_id,
                    segment_id,
                    segment.selected_rev,
                    segment.text,
                    segment.selection_seq,
                ));
            }
            let (last_seq, _) = current_progress(&tx, session_id)?;
            let seq = last_seq + 1;
            tx.execute(
                "UPDATE segments SET selected_rev = ?1, selection_seq = ?2 \
                 WHERE session_id = ?3 AND segment_id = ?4",
                params![
                    i64::from(*target_rev),
                    u64_sql(seq)?,
                    session_id,
                    segment_id
                ],
            )
            .map_err(sql_err)?;
            update_session_seq(&tx, session_id, seq)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::RevisionSelected,
                Some(segment.epoch),
                Some(segment_id),
                Some(*target_rev),
                segment.start_ms,
                segment.end_ms,
                None,
                DurableEvent::Revision {
                    change: RevisionChange {
                        segment_id: segment_id.clone(),
                        rev: *target_rev,
                        selected_rev: *target_rev,
                        selection_seq: seq,
                        kind: target.kind,
                        text: target.text,
                        base_rev: target.base_rev,
                    },
                },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::RecordGap {
            op_id,
            session_id,
            epoch,
            gap,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            if !session_exists(&tx, session_id)? {
                return Err(not_found("session", session_id));
            }
            if !epoch_exists(&tx, session_id, *epoch)? {
                return Err(not_found("epoch", &format!("{session_id}/{epoch}")));
            }
            let (last_seq, last_committed) = current_progress(&tx, session_id)?;
            let seq = last_seq + 1;
            tx.execute(
                "UPDATE sessions SET last_seq = ?1, last_committed_ms = ?2 WHERE id = ?3",
                params![
                    u64_sql(seq)?,
                    u64_sql(gap.end_ms.max(last_committed))?,
                    session_id
                ],
            )
            .map_err(sql_err)?;
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                TimelineEventKind::Gap,
                Some(*epoch),
                None,
                None,
                gap.start_ms,
                gap.end_ms,
                Some(gap.reason.as_str()),
                DurableEvent::Gap { gap: gap.clone() },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::RecordTimeline {
            op_id,
            session_id,
            epoch,
            kind,
            start_ms,
            end_ms,
            reason,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            if !session_exists(&tx, session_id)? {
                return Err(not_found("session", session_id));
            }
            if let Some(epoch) = epoch
                && !epoch_exists(&tx, session_id, *epoch)?
            {
                return Err(not_found("epoch", &format!("{session_id}/{epoch}")));
            }
            let (last_seq, _) = current_progress(&tx, session_id)?;
            let seq = last_seq + 1;
            update_session_seq(&tx, session_id, seq)?;
            let entry = TimelineEntry {
                session_id: session_id.clone(),
                seq,
                kind: *kind,
                epoch: *epoch,
                segment_id: None,
                rev: None,
                start_ms: *start_ms,
                end_ms: *end_ms,
                reason: reason.clone(),
            };
            let event = emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                0,
                *kind,
                *epoch,
                None,
                None,
                *start_ms,
                *end_ms,
                reason.as_deref(),
                DurableEvent::Timeline { entry },
            )?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events: vec![event],
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::FinishSession {
            op_id,
            session_id,
            epoch,
            end_ms,
            status,
            end_reason,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let session = load_session_row(&tx, session_id)?;
            let mut seq = session.last_seq;
            let mut events = Vec::new();
            if let Some(epoch) = epoch {
                let existing = load_epoch_row(&tx, session_id, *epoch)?;
                if existing.end_ms.is_none() {
                    seq += 1;
                    tx.execute(
                        "UPDATE epochs SET end_ms = ?1, end_reason = ?2 \
                         WHERE session_id = ?3 AND epoch = ?4",
                        params![
                            u64_sql(*end_ms)?,
                            end_reason,
                            session_id,
                            i64::from(*epoch)
                        ],
                    )
                    .map_err(sql_err)?;
                    let updated_epoch = EpochRow {
                        end_ms: Some(*end_ms),
                        end_reason: Some(end_reason.clone()),
                        ..existing
                    };
                    events.push(emit_event(
                        &tx,
                        session_id,
                        seq,
                        op_id,
                        events.len() as u32,
                        TimelineEventKind::EpochClosed,
                        Some(*epoch),
                        None,
                        None,
                        updated_epoch.start_ms,
                        *end_ms,
                        Some(end_reason.as_str()),
                        DurableEvent::EpochChanged {
                            epoch: updated_epoch,
                        },
                    )?);
                }
            }
            seq += 1;
            let ended_utc = if terminal_status(*status) {
                session.ended_utc.clone().or_else(|| Some(now_utc()))
            } else {
                session.ended_utc.clone()
            };
            let last_committed = session.last_committed_ms.max(*end_ms);
            tx.execute(
                "UPDATE sessions SET status = ?1, end_reason = ?2, ended_utc = ?3, \
                 last_seq = ?4, last_committed_ms = ?5 WHERE id = ?6",
                params![
                    enum_to_str(status)?,
                    Some(end_reason.as_str()),
                    ended_utc.as_deref(),
                    u64_sql(seq)?,
                    u64_sql(last_committed)?,
                    session_id
                ],
            )
            .map_err(sql_err)?;
            let updated = load_session_row(&tx, session_id)?;
            events.push(emit_event(
                &tx,
                session_id,
                seq,
                op_id,
                events.len() as u32,
                timeline_kind_for_status(*status),
                *epoch,
                None,
                None,
                0,
                last_committed,
                Some(end_reason.as_str()),
                DurableEvent::SessionChanged { session: updated },
            )?);
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: seq,
                events,
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            Ok(ack)
        }
        WriteOp::DeleteSession {
            op_id,
            session_id,
            expected_last_seq,
        } => {
            let tx = begin_immediate(conn)?;
            if let Some(ack) = check_ack_idem(&tx, session_id, op_id, &fingerprint)? {
                return Ok(ack);
            }
            let session = load_session_row(&tx, session_id)?;
            if active_status(session.status) {
                return Err(storage_error(
                    ErrorCode::InvalidState,
                    format!("cannot delete active session: {session_id}"),
                ));
            }
            if let Some(expected) = expected_last_seq
                && *expected != session.last_seq
            {
                return Err(storage_error(
                    ErrorCode::Conflict,
                    format!(
                        "session {} changed: expected last_seq {}, current {}",
                        session_id, expected, session.last_seq
                    ),
                ));
            }
            let artifact_paths: Vec<String> = {
                let mut stmt = tx
                    .prepare("SELECT relative_path FROM artifacts WHERE session_id = ?1")
                    .map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![session_id], |row| row.get::<_, String>(0))
                    .map_err(sql_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            };
            for relative in artifact_paths {
                if let Some(path) = resolve_managed_path(data_dir, &relative) {
                    match std::fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return Err(storage_error(
                                ErrorCode::StorageIoFailed,
                                format!("remove artifact {}: {e}", path.display()),
                            ));
                        }
                    }
                }
            }
            tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
                .map_err(sql_err)?;
            tx.execute(
                "DELETE FROM idempotency_ops WHERE session_id = ?1 AND op_id <> ?2",
                params![session_id, op_id],
            )
            .map_err(sql_err)?;
            let ack = CommitAck {
                session_id: session_id.clone(),
                last_seq: session.last_seq,
                events: Vec::new(),
            };
            save_idempotency(&tx, session_id, op_id, &fingerprint, &ack_to_json(&ack)?)?;
            tx.commit().map_err(sql_err)?;
            remove_session_assets(data_dir, session_id)?;
            Ok(ack)
        }
    }
}

fn remove_session_assets(data_dir: &Path, session_id: &str) -> AppResult<()> {
    let is_safe = !session_id.is_empty()
        && !session_id.contains('/')
        && !session_id.contains('\\')
        && !session_id.contains("..");
    if !is_safe {
        return Ok(());
    }
    let asset_dir = data_dir.join("assets").join(session_id);
    match std::fs::remove_dir_all(&asset_dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(storage_error(
            ErrorCode::StorageIoFailed,
            format!("remove session assets {}: {e}", asset_dir.display()),
        )),
    }
}

fn apply_edit_segment(
    conn: &mut Connection,
    req: &EditSegmentRequest,
) -> AppResult<EditSegmentOutcome> {
    let fingerprint = serde_json::to_string(req).map_err(json_err)?;
    let tx = begin_immediate(conn)?;
    if let Some(outcome) = check_outcome_idem(
        &tx,
        &req.session_id,
        &req.op_id,
        &fingerprint,
    )? {
        return Ok(outcome);
    }
    let segment = load_segment_row(&tx, &req.session_id, &req.segment_id)?;
    if segment.selected_rev != req.base_rev
        || segment.selection_seq != req.expected_selection_seq
    {
        return Ok(EditSegmentOutcome::Conflict {
            conflict: EditConflict {
                session_id: req.session_id.clone(),
                segment_id: req.segment_id.clone(),
                current_rev: segment.selected_rev,
                current_text: segment.text,
                selection_seq: segment.selection_seq,
            },
        });
    }
    let (last_seq, _) = current_progress(&tx, &req.session_id)?;
    let new_rev = max_rev(&tx, &req.session_id, &req.segment_id)? + 1;
    let append_seq = last_seq + 1;
    let now = now_utc();
    tx.execute(
        "INSERT INTO revisions (session_id, segment_id, rev, kind, text, base_rev, \
         created_seq, created_utc) VALUES (?1, ?2, ?3, 'manual', ?4, ?5, ?6, ?7)",
        params![
            req.session_id,
            req.segment_id,
            i64::from(new_rev),
            req.text,
            i64::from(req.base_rev),
            u64_sql(append_seq)?,
            now
        ],
    )
    .map_err(sql_err)?;
    let appended = emit_event(
        &tx,
        &req.session_id,
        append_seq,
        &req.op_id,
        0,
        TimelineEventKind::RevisionAppended,
        Some(segment.epoch),
        Some(&req.segment_id),
        Some(new_rev),
        segment.start_ms,
        segment.end_ms,
        None,
        DurableEvent::Revision {
            change: RevisionChange {
                segment_id: req.segment_id.clone(),
                rev: new_rev,
                selected_rev: segment.selected_rev,
                selection_seq: segment.selection_seq,
                kind: RevisionKind::Manual,
                text: req.text.clone(),
                base_rev: Some(req.base_rev),
            },
        },
    )?;
    let select_seq = append_seq + 1;
    tx.execute(
        "UPDATE segments SET selected_rev = ?1, selection_seq = ?2 \
         WHERE session_id = ?3 AND segment_id = ?4",
        params![
            i64::from(new_rev),
            u64_sql(select_seq)?,
            req.session_id,
            req.segment_id
        ],
    )
    .map_err(sql_err)?;
    update_session_seq(&tx, &req.session_id, select_seq)?;
    let selected = emit_event(
        &tx,
        &req.session_id,
        select_seq,
        &req.op_id,
        1,
        TimelineEventKind::RevisionSelected,
        Some(segment.epoch),
        Some(&req.segment_id),
        Some(new_rev),
        segment.start_ms,
        segment.end_ms,
        None,
        DurableEvent::Revision {
            change: RevisionChange {
                segment_id: req.segment_id.clone(),
                rev: new_rev,
                selected_rev: new_rev,
                selection_seq: select_seq,
                kind: RevisionKind::Manual,
                text: req.text.clone(),
                base_rev: Some(req.base_rev),
            },
        },
    )?;
    let revision = RevisionRow {
        session_id: req.session_id.clone(),
        segment_id: req.segment_id.clone(),
        rev: new_rev,
        kind: RevisionKind::Manual,
        text: req.text.clone(),
        base_rev: Some(req.base_rev),
        created_seq: append_seq,
        created_utc: now,
    };
    let updated_segment = SegmentRow {
        session_id: segment.session_id,
        segment_id: segment.segment_id,
        epoch: segment.epoch,
        start_ms: segment.start_ms,
        end_ms: segment.end_ms,
        created_seq: segment.created_seq,
        selected_rev: new_rev,
        selection_seq: select_seq,
        text: req.text.clone(),
        revision_count: segment.revision_count + 1,
        cut_reason: segment.cut_reason,
        estimated: segment.estimated,
    };
    let outcome = EditSegmentOutcome::Updated {
        segment: updated_segment,
        revision,
        last_seq: select_seq,
    };
    let outcome_json = serde_json::to_string(&outcome).map_err(json_err)?;
    save_idempotency(
        &tx,
        &req.session_id,
        &req.op_id,
        &fingerprint,
        &outcome_json,
    )?;
    tx.commit().map_err(sql_err)?;
    let _ = (appended, selected);
    Ok(outcome)
}

fn apply_select_revision(
    conn: &mut Connection,
    req: &SelectRevisionRequest,
) -> AppResult<EditSegmentOutcome> {
    let fingerprint = serde_json::to_string(req).map_err(json_err)?;
    let tx = begin_immediate(conn)?;
    if let Some(outcome) = check_outcome_idem(
        &tx,
        &req.session_id,
        &req.op_id,
        &fingerprint,
    )? {
        return Ok(outcome);
    }
    let segment = load_segment_row(&tx, &req.session_id, &req.segment_id)?;
    let target = load_revision_row(&tx, &req.session_id, &req.segment_id, req.target_rev)?;
    if segment.selection_seq != req.expected_selection_seq {
        return Ok(EditSegmentOutcome::Conflict {
            conflict: EditConflict {
                session_id: req.session_id.clone(),
                segment_id: req.segment_id.clone(),
                current_rev: segment.selected_rev,
                current_text: segment.text,
                selection_seq: segment.selection_seq,
            },
        });
    }
    let (last_seq, _) = current_progress(&tx, &req.session_id)?;
    let seq = last_seq + 1;
    tx.execute(
        "UPDATE segments SET selected_rev = ?1, selection_seq = ?2 \
         WHERE session_id = ?3 AND segment_id = ?4",
        params![
            i64::from(req.target_rev),
            u64_sql(seq)?,
            req.session_id,
            req.segment_id
        ],
    )
    .map_err(sql_err)?;
    update_session_seq(&tx, &req.session_id, seq)?;
    emit_event(
        &tx,
        &req.session_id,
        seq,
        &req.op_id,
        0,
        TimelineEventKind::RevisionSelected,
        Some(segment.epoch),
        Some(&req.segment_id),
        Some(req.target_rev),
        segment.start_ms,
        segment.end_ms,
        None,
        DurableEvent::Revision {
            change: RevisionChange {
                segment_id: req.segment_id.clone(),
                rev: req.target_rev,
                selected_rev: req.target_rev,
                selection_seq: seq,
                kind: target.kind,
                text: target.text.clone(),
                base_rev: target.base_rev,
            },
        },
    )?;
    let updated_segment = SegmentRow {
        session_id: segment.session_id,
        segment_id: segment.segment_id,
        epoch: segment.epoch,
        start_ms: segment.start_ms,
        end_ms: segment.end_ms,
        created_seq: segment.created_seq,
        selected_rev: req.target_rev,
        selection_seq: seq,
        text: target.text.clone(),
        revision_count: segment.revision_count,
        cut_reason: segment.cut_reason,
        estimated: segment.estimated,
    };
    let outcome = EditSegmentOutcome::Updated {
        segment: updated_segment,
        revision: target,
        last_seq: seq,
    };
    let outcome_json = serde_json::to_string(&outcome).map_err(json_err)?;
    save_idempotency(
        &tx,
        &req.session_id,
        &req.op_id,
        &fingerprint,
        &outcome_json,
    )?;
    tx.commit().map_err(sql_err)?;
    Ok(outcome)
}

fn apply_recover_interrupted(conn: &mut Connection) -> AppResult<Vec<String>> {
    let tx = begin_immediate(conn)?;
    let active: Vec<(String, i64, i64)> = {
        let mut stmt = tx
            .prepare(
                "SELECT id, last_seq, last_committed_ms FROM sessions \
                 WHERE status IN ('loading', 'live', 'pausing', 'paused', 'stopping') \
                 ORDER BY started_utc ASC, id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(sql_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql_err)?
    };
    let mut recovered = Vec::with_capacity(active.len());
    for (session_id, last_seq, last_committed_ms) in active {
        let seq = sql_u64(last_seq)? + 1;
        let last_committed = sql_u64(last_committed_ms)?;
        let now = now_utc();
        tx.execute(
            "UPDATE epochs SET end_ms = ?1, end_reason = COALESCE(end_reason, 'interrupted') \
             WHERE session_id = ?2 AND end_ms IS NULL",
            params![u64_sql(last_committed)?, session_id],
        )
        .map_err(sql_err)?;
        tx.execute(
            "UPDATE sessions SET status = 'interrupted', ended_utc = ?1, \
             end_reason = COALESCE(end_reason, 'interrupted'), last_seq = ?2 WHERE id = ?3",
            params![now, u64_sql(seq)?, session_id],
        )
        .map_err(sql_err)?;
        let updated = load_session_row(&tx, &session_id)?;
        let op_id = format!("__recover_{seq}");
        emit_event(
            &tx,
            &session_id,
            seq,
            &op_id,
            0,
            TimelineEventKind::SessionInterrupted,
            None,
            None,
            None,
            0,
            last_committed,
            Some("interrupted"),
            DurableEvent::SessionChanged { session: updated },
        )?;
        recovered.push(session_id);
    }
    tx.commit().map_err(sql_err)?;
    Ok(recovered)
}

// ---------------------------------------------------------------------------
// StorageHandle implementation
// ---------------------------------------------------------------------------

impl StorageHandle for SqliteStorage {
    fn write(&self, op: WriteOp) -> AppResult<CommitAck> {
        self.send_write_msg(|reply| WriteMsg::Op { op, reply })
    }

    fn list_sessions(&self, cursor: Option<&str>, limit: u16) -> AppResult<SessionListPage> {
        self.with_reader(|conn| {
            let parsed_cursor = match cursor {
                Some(cursor) => {
                    let (started, id) = cursor.split_once('|').ok_or_else(|| {
                        invalid_argument(format!("invalid session cursor: {cursor}"))
                    })?;
                    Some((started.to_string(), id.to_string()))
                }
                None => None,
            };
            let limit_i64 = i64::from(limit);
            let fetch = limit_i64 + 1;
            let raws: Vec<RawSession> = if let Some((started, id)) = &parsed_cursor {
                let sql = format!(
                    "{SESSION_SELECT} WHERE (started_utc < ?1 OR (started_utc = ?1 AND id < ?2)) \
                     ORDER BY started_utc DESC, id DESC LIMIT ?3"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![started, id, fetch], raw_session_from_row)
                    .map_err(sql_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            } else {
                let sql = format!(
                    "{SESSION_SELECT} ORDER BY started_utc DESC, id DESC LIMIT ?1"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![fetch], raw_session_from_row)
                    .map_err(sql_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            };
            let had_more = raws.len() > usize::from(limit);
            let mut sessions = Vec::with_capacity(raws.len().min(usize::from(limit) + 1));
            for raw in raws.into_iter().take(usize::from(limit)) {
                let id = raw.0.clone();
                let segment_count = count_query(
                    conn,
                    "SELECT COUNT(*) FROM segments WHERE session_id = ?1",
                    params![id],
                )?;
                let gap_count = count_query(
                    conn,
                    "SELECT COUNT(*) FROM timeline_events WHERE session_id = ?1 AND kind = 'gap'",
                    params![id],
                )?;
                let preview_text = load_session_preview(conn, &id)?;
                sessions.push(session_from_raw(raw, segment_count, gap_count, preview_text)?);
            }
            let next_cursor = if had_more {
                sessions
                    .last()
                    .map(|session| format!("{}|{}", session.started_utc, session.id))
            } else {
                None
            };
            Ok(SessionListPage {
                sessions,
                next_cursor,
            })
        })
    }

    fn search_sessions(
        &self,
        query: Option<&str>,
        cursor: Option<&str>,
        limit: u16,
    ) -> AppResult<SessionListPage> {
        let Some(trimmed) = query.map(str::trim).filter(|s| !s.is_empty()) else {
            return self.list_sessions(cursor, limit);
        };
        let escaped = trimmed
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let pattern = format!("%{escaped}%");
        self.with_reader(|conn| {
            let parsed_cursor = match cursor {
                Some(cursor) => {
                    let (started, id) = cursor.split_once('|').ok_or_else(|| {
                        invalid_argument(format!("invalid session cursor: {cursor}"))
                    })?;
                    Some((started.to_string(), id.to_string()))
                }
                None => None,
            };
            let limit_i64 = i64::from(limit);
            let fetch = limit_i64 + 1;
            let match_clause = "(title LIKE ?1 ESCAPE '\\' OR EXISTS (\
                SELECT 1 FROM segments seg \
                JOIN revisions r ON r.session_id = seg.session_id \
                  AND r.segment_id = seg.segment_id AND r.rev = seg.selected_rev \
                WHERE seg.session_id = sessions.id AND r.text LIKE ?1 ESCAPE '\\'))";
            let raws: Vec<RawSession> = if let Some((started, id)) = &parsed_cursor {
                let sql = format!(
                    "{SESSION_SELECT} WHERE {match_clause} \
                     AND (started_utc < ?2 OR (started_utc = ?2 AND id < ?3)) \
                     ORDER BY started_utc DESC, id DESC LIMIT ?4"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![pattern, started, id, fetch], raw_session_from_row)
                    .map_err(sql_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            } else {
                let sql = format!(
                    "{SESSION_SELECT} WHERE {match_clause} \
                     ORDER BY started_utc DESC, id DESC LIMIT ?2"
                );
                let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
                let rows = stmt
                    .query_map(params![pattern, fetch], raw_session_from_row)
                    .map_err(sql_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(sql_err)?
            };
            let had_more = raws.len() > usize::from(limit);
            let mut sessions = Vec::with_capacity(raws.len().min(usize::from(limit) + 1));
            for raw in raws.into_iter().take(usize::from(limit)) {
                let id = raw.0.clone();
                let segment_count = count_query(
                    conn,
                    "SELECT COUNT(*) FROM segments WHERE session_id = ?1",
                    params![id],
                )?;
                let gap_count = count_query(
                    conn,
                    "SELECT COUNT(*) FROM timeline_events WHERE session_id = ?1 AND kind = 'gap'",
                    params![id],
                )?;
                let preview_text = load_session_preview(conn, &id)?;
                sessions.push(session_from_raw(raw, segment_count, gap_count, preview_text)?);
            }
            let next_cursor = if had_more {
                sessions
                    .last()
                    .map(|session| format!("{}|{}", session.started_utc, session.id))
            } else {
                None
            };
            Ok(SessionListPage {
                sessions,
                next_cursor,
            })
        })
    }

    fn get_session(&self, session_id: &str) -> AppResult<SessionRow> {
        self.with_reader(|conn| load_session_row(conn, session_id))
    }

    fn snapshot(&self, query: &SnapshotQuery) -> AppResult<SnapshotPage> {
        self.with_reader(|conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Deferred)
                .map_err(sql_err)?;
            let session = load_session_row(&tx, &query.session_id)?;
            let high_water = query
                .as_of_seq
                .map(|as_of| as_of.min(session.last_seq))
                .unwrap_or(session.last_seq);
            let session_snapshot = load_session_row_as_of(&tx, &query.session_id, high_water)?;
            let cursor = match &query.before_cursor {
                Some(cursor) => Some(parse_segment_cursor(cursor)?),
                None => None,
            };
            let limit = usize::from(query.limit);
            let raw_rows = query_snapshot_segments(
                &tx,
                &query.session_id,
                high_water,
                i64::from(query.limit) + 1,
                cursor,
            )?;
            let had_more = raw_rows.len() > limit;
            let raw_rows: Vec<RawSegmentLite> = raw_rows.into_iter().take(limit).collect();
            let next_cursor = if had_more && limit > 0 {
                let last = raw_rows.last().ok_or_else(|| {
                    corrupt("missing last segment while computing cursor")
                })?;
                let start_ms = sql_u64(last.3)?;
                Some(format!("{start_ms}:{}", last.1))
            } else {
                None
            };
            let mut segments = Vec::with_capacity(raw_rows.len());
            for raw in raw_rows {
                segments.push(reconstruct_segment_as_of(&tx, raw, high_water)?);
            }
            segments.reverse();
            let timeline = load_timeline_entries(&tx, &query.session_id, Some(high_water))?;
            tx.commit().map_err(sql_err)?;
            Ok(SnapshotPage {
                session: session_snapshot,
                last_seq: high_water,
                segments,
                next_cursor,
                timeline,
            })
        })
    }

    fn changes(
        &self,
        session_id: &str,
        after_seq: u64,
        limit: u16,
    ) -> AppResult<Vec<CommittedEvent>> {
        self.with_reader(|conn| {
            if !session_exists(conn, session_id)? {
                return Err(not_found("session", session_id));
            }
            if limit == 0 {
                return Ok(Vec::new());
            }
            let mut stmt = conn
                .prepare(
                    "SELECT payload_json FROM timeline_events \
                     WHERE session_id = ?1 AND seq > ?2 ORDER BY seq ASC LIMIT ?3",
                )
                .map_err(sql_err)?;
            let rows = stmt
                .query_map(
                    params![session_id, u64_sql(after_seq)?, i64::from(limit)],
                    |row| row.get::<_, Option<String>>(0),
                )
                .map_err(sql_err)?;
            let mut events = Vec::new();
            for row in rows {
                let payload = row.map_err(sql_err)?;
                let payload = payload.ok_or_else(|| {
                    corrupt("timeline event is missing its durable payload")
                })?;
                let event: CommittedEvent = serde_json::from_str(&payload)
                    .map_err(|e| corrupt(format!("invalid timeline payload: {e}")))?;
                events.push(event);
            }
            Ok(events)
        })
    }

    fn list_revisions(
        &self,
        session_id: &str,
        segment_id: &str,
    ) -> AppResult<Vec<RevisionRow>> {
        self.with_reader(|conn| {
            if !session_exists(conn, session_id)? {
                return Err(not_found("session", session_id));
            }
            if !segment_exists(conn, session_id, segment_id)? {
                return Err(not_found("segment", segment_id));
            }
            load_revision_rows(conn, session_id, segment_id, None)
        })
    }

    fn edit_segment(&self, req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome> {
        let req = req.clone();
        self.send_write_msg(|reply| WriteMsg::Edit { req, reply })
    }

    fn select_revision(&self, req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome> {
        let req = req.clone();
        self.send_write_msg(|reply| WriteMsg::Select { req, reply })
    }

    fn export(&self, req: &ExportRequest) -> AppResult<ExportReceipt> {
        if !req.overwrite_confirmed && req.target_path.symlink_metadata().is_ok() {
            return Err(AppError::new(
                ErrorCode::ExportTargetExists,
                Stage::Export,
                format!(
                    "export target already exists: {}",
                    req.target_path.display()
                ),
            ));
        }
        let (content, high_water, segment_count) =
            self.render_export(&req.session_id, req.format, req.expected_last_seq)?;
        export::write_atomic(
            &req.target_path,
            content.as_bytes(),
            req.overwrite_confirmed,
        )?;
        Ok(ExportReceipt {
            path: req.target_path.to_string_lossy().into_owned(),
            format: req.format,
            last_seq: high_water,
            segment_count,
        })
    }

    fn recover_interrupted(&self) -> AppResult<Vec<String>> {
        self.send_write_msg(|reply| WriteMsg::Recover { reply })
    }

    fn list_notes(&self, session_id: &str) -> AppResult<Vec<localscribe_protocol::SessionNoteRow>> {
        self.with_reader(|conn| {
            if !session_exists(conn, session_id)? {
                return Err(not_found("session", session_id));
            }
            load_session_notes(conn, session_id)
        })
    }

    fn save_note(
        &self,
        req: localscribe_protocol::SaveNoteRequest,
    ) -> AppResult<localscribe_protocol::SessionNoteRow> {
        self.send_write_msg(|reply| WriteMsg::SaveNote { req, reply })
    }

    fn update_note(
        &self,
        req: localscribe_protocol::UpdateNoteRequest,
    ) -> AppResult<localscribe_protocol::SessionNoteRow> {
        self.send_write_msg(|reply| WriteMsg::UpdateNote { req, reply })
    }

    fn delete_note(&self, note_id: &str) -> AppResult<()> {
        let note_id = note_id.to_string();
        self.send_write_msg(|reply| WriteMsg::DeleteNote { note_id, reply })
    }

    fn export_note(&self, req: &localscribe_protocol::ExportNoteRequest) -> AppResult<ExportReceipt> {
        if !req.overwrite_confirmed && req.target_path.symlink_metadata().is_ok() {
            return Err(AppError::new(
                ErrorCode::ExportTargetExists,
                Stage::Export,
                format!(
                    "export target already exists: {}",
                    req.target_path.display()
                ),
            ));
        }
        let note = self.with_reader(|conn| load_single_note(conn, &req.note_id))?;
        let (mut content, created_asset_dir) = copy_and_rewrite_note_assets(
            &self.data_dir,
            &req.target_path,
            &note.markdown,
        )?;
        if !content.ends_with('\n') {
            content.push('\n');
        }
        if let Err(err) = export::write_atomic(
            &req.target_path,
            content.as_bytes(),
            req.overwrite_confirmed,
        ) {
            if let Some(dir) = created_asset_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            return Err(err);
        }
        Ok(ExportReceipt {
            path: req.target_path.to_string_lossy().into_owned(),
            format: localscribe_protocol::ExportFormat::Markdown,
            last_seq: note.source_last_seq,
            segment_count: 1,
        })
    }

    fn import_video_session(
        &self,
        req: localscribe_protocol::ImportVideoSessionRequest,
    ) -> AppResult<SessionRow> {
        self.send_write_msg(|reply| WriteMsg::ImportVideoSession { req, reply })
    }
}

/// Copies any `localscribe-asset://<session_id>/<file>` images referenced in `markdown`
/// into a freshly created `<target_dir>/<note_stem>_assets[_N]/` directory and rewrites
/// links to relative Markdown paths. Every reference is validated before any disk write.
fn copy_and_rewrite_note_assets(
    data_dir: &Path,
    target_md: &Path,
    markdown: &str,
) -> AppResult<(String, Option<PathBuf>)> {
    const PREFIX: &str = "localscribe-asset://";
    if !markdown.contains(PREFIX) {
        return Ok((markdown.to_string(), None));
    }
    let parent = target_md.parent().unwrap_or_else(|| Path::new("."));
    let stem = target_md
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("note");

    // Pass 1: resolve and validate every asset before creating any directory.
    let mut refs: Vec<(usize, usize, PathBuf, String)> = Vec::new();
    let mut src_to_dest: HashMap<PathBuf, String> = HashMap::new();
    let mut used_dest_names: HashSet<String> = HashSet::new();
    let mut search_from = 0;
    while let Some(offset) = markdown[search_from..].find(PREFIX) {
        let pos = search_from + offset;
        let after = &markdown[pos + PREFIX.len()..];
        let end = after
            .find(|c: char| c == ')' || c.is_whitespace() || c == '"' || c == '\'')
            .unwrap_or(after.len());
        let rel = &after[..end];
        let token_end = pos + PREFIX.len() + end;
        search_from = token_end;
        let src_path = resolve_managed_path(&data_dir.join("assets"), rel)
            .filter(|p| p.is_file())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::StorageIoFailed,
                    Stage::Export,
                    format!("note asset not found: {rel}"),
                )
            })?;
        std::fs::File::open(&src_path).map_err(|e| {
            AppError::new(
                ErrorCode::StorageIoFailed,
                Stage::Export,
                format!("note asset not readable: {rel}: {e}"),
            )
        })?;
        let file_name = src_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::StorageIoFailed,
                    Stage::Export,
                    format!("invalid note asset file name: {rel}"),
                )
            })?
            .to_string();
        let dest_file_name = if let Some(existing) = src_to_dest.get(&src_path) {
            existing.clone()
        } else {
            let dest = if used_dest_names.contains(&file_name) {
                let path = Path::new(&file_name);
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&file_name);
                let extension = path.extension().and_then(|e| e.to_str());
                let mut suffix = 2u32;
                loop {
                    let candidate = match extension {
                        Some(ext) => format!("{stem}_{suffix}.{ext}"),
                        None => format!("{stem}_{suffix}"),
                    };
                    if !used_dest_names.contains(&candidate) {
                        break candidate;
                    }
                    suffix += 1;
                }
            } else {
                file_name.clone()
            };
            used_dest_names.insert(dest.clone());
            src_to_dest.insert(src_path.clone(), dest.clone());
            dest
        };
        refs.push((pos, token_end, src_path, dest_file_name));
    }

    // Claim an exclusive directory so existing `<stem>_assets` content is never touched.
    let base_name = format!("{stem}_assets");
    let mut counter = 1u32;
    let (asset_folder_name, asset_dest_dir) = loop {
        let name = if counter == 1 {
            base_name.clone()
        } else {
            format!("{base_name}_{counter}")
        };
        let dir = parent.join(&name);
        match std::fs::create_dir(&dir) {
            Ok(()) => break (name, dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => counter += 1,
            Err(e) => {
                return Err(AppError::new(
                    ErrorCode::StorageIoFailed,
                    Stage::Export,
                    format!("create asset export dir {}: {e}", dir.display()),
                ));
            }
        }
    };

    for (src_path, file_name) in &src_to_dest {
        let dest_path = asset_dest_dir.join(file_name);
        if let Err(e) = std::fs::copy(src_path, &dest_path) {
            let _ = std::fs::remove_dir_all(&asset_dest_dir);
            return Err(AppError::new(
                ErrorCode::StorageIoFailed,
                Stage::Export,
                format!("copy note asset {file_name} to {}: {e}", dest_path.display()),
            ));
        }
    }

    let mut out = String::with_capacity(markdown.len());
    let mut cursor = 0;
    for (pos, token_end, _, file_name) in &refs {
        out.push_str(&markdown[cursor..*pos]);
        out.push_str(&format!(
            "./{}/{}",
            percent_encode_path_segment(&asset_folder_name),
            percent_encode_path_segment(file_name)
        ));
        cursor = *token_end;
    }
    out.push_str(&markdown[cursor..]);
    Ok((out, Some(asset_dest_dir)))
}

fn percent_encode_path_segment(segment: &str) -> String {
    let mut encoded = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char);
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

fn note_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    i64,
    String,
    String,
)> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
        row.get(12)?,
    ))
}

fn decode_note_tuple(
    raw: (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i64,
        String,
        String,
    ),
) -> AppResult<localscribe_protocol::SessionNoteRow> {
    let (
        note_id,
        session_id,
        template,
        provider_id,
        model,
        title,
        summary,
        markdown,
        structured_json,
        custom_instruction,
        source_last_seq,
        created_utc,
        updated_utc,
    ) = raw;
    let structured = match structured_json {
        Some(json) if !json.trim().is_empty() => Some(
            serde_json::from_str::<localscribe_protocol::NoteStructuredMeta>(&json)
                .map_err(|e| corrupt(format!("invalid note structured_json: {e}")))?,
        ),
        _ => None,
    };
    Ok(localscribe_protocol::SessionNoteRow {
        note_id,
        session_id,
        template: parse_enum(&template)?,
        provider_id,
        model,
        title,
        summary,
        markdown,
        structured,
        custom_instruction,
        source_last_seq: sql_u64(source_last_seq)?,
        created_utc,
        updated_utc,
    })
}

const NOTE_SELECT: &str = "SELECT note_id, session_id, template, provider_id, model, title, \
    summary, markdown, structured_json, custom_instruction, source_last_seq, created_utc, updated_utc \
    FROM session_notes";

fn load_session_notes(
    conn: &Connection,
    session_id: &str,
) -> AppResult<Vec<localscribe_protocol::SessionNoteRow>> {
    let sql = format!(
        "{NOTE_SELECT} WHERE session_id = ?1 ORDER BY updated_utc DESC, note_id DESC"
    );
    let mut stmt = conn.prepare(&sql).map_err(sql_err)?;
    let rows = stmt
        .query_map(params![session_id], note_from_row)
        .map_err(sql_err)?;
    let raws = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sql_err)?;
    raws.into_iter().map(decode_note_tuple).collect()
}

fn load_single_note(
    conn: &Connection,
    note_id: &str,
) -> AppResult<localscribe_protocol::SessionNoteRow> {
    let sql = format!("{NOTE_SELECT} WHERE note_id = ?1");
    let raw = conn
        .query_row(&sql, params![note_id], note_from_row)
        .optional()
        .map_err(sql_err)?
        .ok_or_else(|| not_found("note", note_id))?;
    decode_note_tuple(raw)
}

fn apply_save_note(
    conn: &mut Connection,
    req: &localscribe_protocol::SaveNoteRequest,
) -> AppResult<localscribe_protocol::SessionNoteRow> {
    if req.markdown.trim().is_empty() {
        return Err(invalid_argument("note markdown cannot be empty"));
    }
    let tx = begin_immediate(conn)?;
    if !session_exists(&tx, &req.session_id)? {
        return Err(not_found("session", &req.session_id));
    }
    let now = now_utc();
    let structured_json = req
        .structured
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(json_err)?;
    tx.execute(
        "INSERT INTO session_notes (note_id, session_id, template, provider_id, model, title, \
         summary, markdown, structured_json, custom_instruction, source_last_seq, created_utc, updated_utc) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            req.note_id,
            req.session_id,
            enum_to_str(&req.template)?,
            req.provider_id,
            req.model,
            req.title.trim(),
            req.summary.trim(),
            req.markdown,
            structured_json,
            req.custom_instruction.as_deref(),
            u64_sql(req.source_last_seq)?,
            now,
            now
        ],
    )
    .map_err(sql_err)?;
    let row = load_single_note(&tx, &req.note_id)?;
    tx.commit().map_err(sql_err)?;
    Ok(row)
}

fn apply_update_note(
    conn: &mut Connection,
    req: &localscribe_protocol::UpdateNoteRequest,
) -> AppResult<localscribe_protocol::SessionNoteRow> {
    if req.markdown.trim().is_empty() {
        return Err(invalid_argument("note markdown cannot be empty"));
    }
    let tx = begin_immediate(conn)?;
    let existing = load_single_note(&tx, &req.note_id)?;
    let now = now_utc();
    let title = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&existing.title);
    let summary = req
        .summary
        .as_deref()
        .map(str::trim)
        .unwrap_or(&existing.summary);
    let structured = req.structured.as_ref().or(existing.structured.as_ref());
    let structured_json = structured
        .map(serde_json::to_string)
        .transpose()
        .map_err(json_err)?;
    tx.execute(
        "UPDATE session_notes SET title = ?1, summary = ?2, markdown = ?3, \
         structured_json = ?4, updated_utc = ?5 WHERE note_id = ?6",
        params![title, summary, req.markdown, structured_json, now, req.note_id],
    )
    .map_err(sql_err)?;
    let updated = load_single_note(&tx, &req.note_id)?;
    tx.commit().map_err(sql_err)?;
    Ok(updated)
}

fn apply_delete_note(conn: &mut Connection, note_id: &str) -> AppResult<()> {
    let tx = begin_immediate(conn)?;
    let affected = tx
        .execute("DELETE FROM session_notes WHERE note_id = ?1", params![note_id])
        .map_err(sql_err)?;
    if affected == 0 {
        return Err(not_found("note", note_id));
    }
    tx.commit().map_err(sql_err)?;
    Ok(())
}

fn apply_import_video_session(
    conn: &mut Connection,
    req: &localscribe_protocol::ImportVideoSessionRequest,
) -> AppResult<SessionRow> {
    if req.session_id.trim().is_empty() {
        return Err(invalid_argument("session_id cannot be empty"));
    }
    if req.source_url.trim().is_empty() {
        return Err(invalid_argument("source_url cannot be empty"));
    }
    let tx = begin_immediate(conn)?;
    if session_exists(&tx, &req.session_id)? {
        return Err(storage_error(
            ErrorCode::AlreadyExists,
            format!("session already exists: {}", req.session_id),
        ));
    }
    let now = now_utc();
    let title = if req.title.trim().is_empty() {
        "视频导入记录"
    } else {
        req.title.trim()
    };
    let last_committed_ms = req
        .segments
        .iter()
        .map(|s| s.end_ms.max(s.start_ms))
        .max()
        .unwrap_or(0);
    let total_seq = 2u64 + req.segments.len() as u64 + 1;

    tx.execute(
        "INSERT INTO sessions (id, title, started_utc, ended_utc, status, model_id, \
         model_version, precision, backend, last_seq, last_committed_ms, end_reason, \
         source_url, source_platform) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, 'video_imported', ?12, ?13)",
        params![
            req.session_id,
            title,
            now,
            now,
            enum_to_str(&SessionStatus::Completed)?,
            req.model_id,
            req.model_version,
            enum_to_str(&req.precision)?,
            enum_to_str(&req.backend)?,
            u64_sql(total_seq)?,
            u64_sql(last_committed_ms)?,
            req.source_url.trim(),
            req.source_platform.trim()
        ],
    )
    .map_err(sql_err)?;

    tx.execute(
        "INSERT INTO epochs (session_id, epoch, device_id, device_name, source_sample_rate, \
         source_channels, start_ms, end_ms, end_reason) \
         VALUES (?1, 1, 'video', ?2, 16000, 1, 0, ?3, 'video_imported')",
        params![req.session_id, req.source_platform.trim(), u64_sql(last_committed_ms)?],
    )
    .map_err(sql_err)?;

    let mut seq = 2u64;
    for (idx, seg) in req.segments.iter().enumerate() {
        let text = seg.text.trim();
        if text.is_empty() {
            continue;
        }
        seq += 1;
        let segment_id = format!("vseg-{:04}", idx + 1);
        let end_ms = seg.end_ms.max(seg.start_ms);
        tx.execute(
            "INSERT INTO segments (session_id, segment_id, epoch, start_ms, end_ms, \
             created_seq, selected_rev, selection_seq, cut_reason, estimated) \
             VALUES (?1, ?2, 1, ?3, ?4, ?5, 1, ?5, 'silence', 0)",
            params![
                req.session_id,
                segment_id,
                u64_sql(seg.start_ms)?,
                u64_sql(end_ms)?,
                u64_sql(seq)?
            ],
        )
        .map_err(sql_err)?;
        tx.execute(
            "INSERT INTO revisions (session_id, segment_id, rev, kind, text, base_rev, \
             created_seq, created_utc) VALUES (?1, ?2, 1, 'live', ?3, NULL, ?4, ?5)",
            params![req.session_id, segment_id, text, u64_sql(seq)?, now],
        )
        .map_err(sql_err)?;
    }

    let final_seq = seq + 1;
    tx.execute(
        "UPDATE sessions SET last_seq = ?1 WHERE id = ?2",
        params![u64_sql(final_seq)?, req.session_id],
    )
    .map_err(sql_err)?;
    tx.execute(
        "INSERT INTO timeline_events (session_id, seq, kind, epoch, segment_id, rev, \
         start_ms, end_ms, reason, op_id, event_index) VALUES (?1, ?2, 'session_completed', 1, NULL, NULL, 0, ?3, 'video_imported', ?4, 0)",
        params![
            req.session_id,
            u64_sql(final_seq)?,
            u64_sql(last_committed_ms)?,
            format!("import:{}", req.session_id)
        ],
    )
    .map_err(sql_err)?;

    let row = load_session_row(&tx, &req.session_id)?;
    tx.commit().map_err(sql_err)?;
    Ok(row)
}
