use std::{
    collections::BTreeSet,
    fs,
    path::Path,
    sync::{Arc, Barrier},
    thread,
    time::Duration,
};

use localscribe_protocol::{
    AppResult, CommitAck, CutReason, DurableEvent, EditSegmentOutcome, EditSegmentRequest,
    ErrorCode, ExportFormat, ExportRequest, GapEvent, InferenceBackend, Precision, RevisionKind,
    SelectRevisionRequest, SessionStatus, SnapshotPage, SnapshotQuery, StorageHandle,
    TimelineEventKind, WriteOp,
};
use localscribe_storage::SqliteStorage;
use rusqlite::{Connection, params};
use serde_json::Value;
use tempfile::TempDir;

fn open_storage(dir: &TempDir) -> SqliteStorage {
    SqliteStorage::open(dir.path()).expect("open storage")
}

fn expect_err_code<T>(result: AppResult<T>, expected: ErrorCode) {
    match result {
        Ok(_) => panic!("expected error {expected:?}"),
        Err(err) => assert_eq!(err.code, expected, "unexpected error: {err}"),
    }
}

fn create_session_titled(storage: &SqliteStorage, id: &str, title: &str) -> CommitAck {
    storage
        .write(WriteOp::CreateSession {
            op_id: format!("create:{id}"),
            session_id: id.to_string(),
            title: title.to_string(),
            model_id: "whisper-large".into(),
            model_version: "v3".into(),
            precision: Precision::Int8,
            backend: InferenceBackend::Mock,
        })
        .expect("create session")
}

fn create_session(storage: &SqliteStorage, id: &str) -> CommitAck {
    create_session_titled(storage, id, "Test session")
}

fn open_epoch(storage: &SqliteStorage, id: &str, start_ms: u64) -> u64 {
    storage
        .write(WriteOp::OpenEpoch {
            op_id: format!("epoch:{id}"),
            session_id: id.into(),
            epoch: 1,
            device_id: "mic-1".into(),
            device_name: "Mock Mic".into(),
            source_sample_rate: 16000,
            source_channels: 1,
            start_ms,
        })
        .expect("open epoch")
        .last_seq
}

fn commit_segment(
    storage: &SqliteStorage,
    id: &str,
    segment_id: &str,
    start_ms: u64,
    end_ms: u64,
    text: &str,
) -> u64 {
    storage
        .write(WriteOp::CommitLiveSegment {
            op_id: format!("commit:{id}:{segment_id}"),
            session_id: id.into(),
            epoch: 1,
            segment_id: segment_id.into(),
            start_ms,
            end_ms,
            text: text.into(),
            cut_reason: CutReason::Silence,
            estimated: false,
        })
        .expect("commit segment")
        .last_seq
}

fn setup_segment(
    storage: &SqliteStorage,
    id: &str,
    start_ms: u64,
    end_ms: u64,
    text: &str,
) -> u64 {
    create_session(storage, id);
    open_epoch(storage, id, start_ms);
    commit_segment(storage, id, "seg-1", start_ms, end_ms, text)
}

fn snapshot_full(storage: &SqliteStorage, session_id: &str) -> SnapshotPage {
    storage
        .snapshot(&SnapshotQuery {
            session_id: session_id.into(),
            before_cursor: None,
            limit: u16::MAX,
            as_of_seq: None,
        })
        .expect("snapshot")
}

fn timeline_kinds(page: &SnapshotPage) -> Vec<TimelineEventKind> {
    page.timeline.iter().map(|entry| entry.kind).collect()
}

fn insert_artifact(data_dir: &Path, session_id: &str, kind: &str, relative_path: &str) {
    let conn = Connection::open(data_dir.join("localscribe.db")).unwrap();
    conn.busy_timeout(Duration::from_millis(5000)).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    conn.execute(
        "INSERT INTO artifacts (session_id, kind, relative_path, start_ms, end_ms, byte_offset, \
         byte_length) VALUES (?1, ?2, ?3, 0, 1000, 0, 1000)",
        params![session_id, kind, relative_path],
    )
    .unwrap();
}

#[test]
fn open_creates_schema_lock_wal_and_foreign_keys() {
    let dir = tempfile::tempdir().unwrap();
    {
        let storage = SqliteStorage::open(dir.path()).expect("first open");
        assert!(dir.path().join("localscribe.lock").is_file());
        assert!(dir.path().join("localscribe.db").is_file());
        expect_err_code(
            SqliteStorage::open(dir.path()),
            ErrorCode::StorageLocked,
        );
        drop(storage);
    }
    let storage = SqliteStorage::open(dir.path()).expect("reopen after drop releases lock");
    drop(storage);

    let conn = Connection::open(dir.path().join("localscribe.db")).unwrap();
    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(user_version, 3);
    let tables: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' \
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap();
        rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    assert_eq!(
        tables,
        vec![
            "artifacts",
            "epochs",
            "idempotency_ops",
            "revisions",
            "segments",
            "session_notes",
            "sessions",
            "timeline_events",
        ]
    );

    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    let fk_err = conn
        .execute(
            "INSERT INTO epochs (session_id, epoch, device_id, device_name, source_sample_rate, \
             source_channels, start_ms) VALUES ('missing', 1, 'd', 'D', 16000, 1, 0)",
            [],
        )
        .unwrap_err();
    assert!(
        matches!(fk_err, rusqlite::Error::SqliteFailure(_, _)),
        "expected FK failure, got {fk_err:?}"
    );
}

#[test]
fn v3_migration_resumes_after_partial_column_add() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("localscribe.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(include_str!("../migrations/0001_init.sql"))
            .unwrap();
        conn.execute_batch(include_str!("../migrations/0002_ai_notes.sql"))
            .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, title, started_utc, status, model_id, model_version, \
             precision, backend, last_seq, last_committed_ms) \
             VALUES ('s-v2', 'old session', '2025-01-01T00:00:00.000Z', 'completed', \
             'm', '1', 'int8', 'cpu', 1, 0)",
            [],
        )
        .unwrap();
        conn.execute_batch("ALTER TABLE sessions ADD COLUMN source_url TEXT;")
            .unwrap();
        conn.execute(
            "UPDATE sessions SET source_url = 'https://example.com/v' WHERE id = 's-v2'",
            [],
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }

    {
        let storage = SqliteStorage::open(dir.path()).expect("upgrade partial v2 db");
        let session = storage.get_session("s-v2").unwrap();
        assert_eq!(session.title, "old session");
        assert_eq!(session.source_url.as_deref(), Some("https://example.com/v"));
        assert_eq!(session.source_platform, None);
    }

    let conn = Connection::open(&db_path).unwrap();
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(user_version, 3);
    let columns: Vec<String> = {
        let mut stmt = conn.prepare("PRAGMA table_info(sessions)").unwrap();
        let rows = stmt.query_map([], |row| row.get::<_, String>(1)).unwrap();
        rows.collect::<rusqlite::Result<Vec<_>>>().unwrap()
    };
    assert!(columns.iter().any(|c| c == "source_url"));
    assert!(columns.iter().any(|c| c == "source_platform"));
}

#[test]
fn session_lifecycle_timeline_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);

    let create = create_session(&storage, "s-life");
    assert_eq!(create.last_seq, 1);
    assert_eq!(create.events.len(), 1);
    assert_eq!(create.events[0].seq, 1);
    match &create.events[0].data {
        DurableEvent::SessionChanged { session } => {
            assert_eq!(session.id, "s-life");
            assert_eq!(session.status, SessionStatus::Loading);
            assert_eq!(session.last_seq, 1);
            assert_eq!(session.segment_count, 0);
            assert_eq!(session.gap_count, 0);
            assert!(!session.started_utc.is_empty());
            assert!(session.ended_utc.is_none());
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let session = storage.get_session("s-life").unwrap();
    assert_eq!(session.status, SessionStatus::Loading);
    assert_eq!(session.last_seq, 1);
    assert_eq!(session.precision, Precision::Int8);
    assert_eq!(session.backend, InferenceBackend::Mock);

    expect_err_code(
        storage.write(WriteOp::CreateSession {
            op_id: "dup-create".into(),
            session_id: "s-life".into(),
            title: "dup".into(),
            model_id: "m".into(),
            model_version: "1".into(),
            precision: Precision::Fp32,
            backend: InferenceBackend::Cpu,
        }),
        ErrorCode::AlreadyExists,
    );

    let ack = storage
        .write(WriteOp::UpdateSessionStatus {
            op_id: "status-live".into(),
            session_id: "s-life".into(),
            status: SessionStatus::Live,
            end_reason: None,
        })
        .unwrap();
    assert_eq!(ack.last_seq, 2);

    let epoch_ack = storage
        .write(WriteOp::OpenEpoch {
            op_id: "epoch-1".into(),
            session_id: "s-life".into(),
            epoch: 1,
            device_id: "mic".into(),
            device_name: "Mock Mic".into(),
            source_sample_rate: 16000,
            source_channels: 1,
            start_ms: 1000,
        })
        .unwrap();
    assert_eq!(epoch_ack.last_seq, 3);
    match &epoch_ack.events[0].data {
        DurableEvent::EpochChanged { epoch } => {
            assert_eq!(epoch.epoch, 1);
            assert_eq!(epoch.start_ms, 1000);
            assert!(epoch.end_ms.is_none());
        }
        other => panic!("unexpected {other:?}"),
    }

    let seg1 = storage
        .write(WriteOp::CommitLiveSegment {
            op_id: "commit-1".into(),
            session_id: "s-life".into(),
            epoch: 1,
            segment_id: "seg-1".into(),
            start_ms: 1000,
            end_ms: 2000,
            text: "hello".into(),
            cut_reason: CutReason::Silence,
            estimated: false,
        })
        .unwrap();
    assert_eq!(seg1.last_seq, 4);
    match &seg1.events[0].data {
        DurableEvent::Committed { segment } => {
            assert_eq!(segment.segment_id, "seg-1");
            assert_eq!(segment.selected_rev, 1);
            assert_eq!(segment.selection_seq, 4);
            assert_eq!(segment.revision_count, 1);
            assert_eq!(segment.text, "hello");
            assert_eq!(segment.cut_reason, CutReason::Silence);
        }
        other => panic!("unexpected {other:?}"),
    }

    let gap_ack = storage
        .write(WriteOp::RecordGap {
            op_id: "gap-1".into(),
            session_id: "s-life".into(),
            epoch: 1,
            gap: GapEvent {
                start_ms: 2000,
                end_ms: 2500,
                dropped_frames: 5,
                reason: "packet_loss".into(),
            },
        })
        .unwrap();
    assert_eq!(gap_ack.last_seq, 5);
    match &gap_ack.events[0].data {
        DurableEvent::Gap { gap } => {
            assert_eq!(gap.start_ms, 2000);
            assert_eq!(gap.end_ms, 2500);
            assert_eq!(gap.dropped_frames, 5);
            assert_eq!(gap.reason, "packet_loss");
        }
        other => panic!("unexpected {other:?}"),
    }

    assert_eq!(commit_segment(&storage, "s-life", "seg-2", 2500, 3000, "world"), 6);

    let timeline_ack = storage
        .write(WriteOp::RecordTimeline {
            op_id: "timeline-1".into(),
            session_id: "s-life".into(),
            epoch: Some(1),
            kind: TimelineEventKind::HardSplit,
            start_ms: 1000,
            end_ms: 2000,
            reason: Some("split".into()),
        })
        .unwrap();
    assert_eq!(timeline_ack.last_seq, 7);
    match &timeline_ack.events[0].data {
        DurableEvent::Timeline { entry } => {
            assert_eq!(entry.kind, TimelineEventKind::HardSplit);
            assert_eq!(entry.start_ms, 1000);
            assert_eq!(entry.end_ms, 2000);
            assert_eq!(entry.reason.as_deref(), Some("split"));
        }
        other => panic!("unexpected {other:?}"),
    }

    assert_eq!(
        storage
            .write(WriteOp::UpdateSessionStatus {
                op_id: "status-paused".into(),
                session_id: "s-life".into(),
                status: SessionStatus::Paused,
                end_reason: None,
            })
            .unwrap()
            .last_seq,
        8
    );
    assert_eq!(
        storage
            .write(WriteOp::UpdateSessionStatus {
                op_id: "status-resumed".into(),
                session_id: "s-life".into(),
                status: SessionStatus::Live,
                end_reason: None,
            })
            .unwrap()
            .last_seq,
        9
    );

    let finish = storage
        .write(WriteOp::FinishSession {
            op_id: "finish-1".into(),
            session_id: "s-life".into(),
            epoch: Some(1),
            end_ms: 4000,
            status: SessionStatus::Completed,
            end_reason: "done".into(),
        })
        .unwrap();
    assert_eq!(finish.last_seq, 11);
    assert_eq!(finish.events.len(), 2);
    assert_eq!(finish.events[0].seq, 10);
    match &finish.events[0].data {
        DurableEvent::EpochChanged { epoch } => {
            assert_eq!(epoch.end_ms, Some(4000));
            assert_eq!(epoch.end_reason.as_deref(), Some("done"));
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(finish.events[1].seq, 11);
    match &finish.events[1].data {
        DurableEvent::SessionChanged { session } => {
            assert_eq!(session.status, SessionStatus::Completed);
            assert_eq!(session.last_seq, 11);
            assert_eq!(session.last_committed_ms, 4000);
            assert_eq!(session.end_reason.as_deref(), Some("done"));
            assert!(session.ended_utc.is_some());
            assert_eq!(session.segment_count, 2);
            assert_eq!(session.gap_count, 1);
        }
        other => panic!("unexpected {other:?}"),
    }

    let page = snapshot_full(&storage, "s-life");
    assert_eq!(page.last_seq, 11);
    assert_eq!(
        timeline_kinds(&page),
        vec![
            TimelineEventKind::SessionCreated,
            TimelineEventKind::Resume,
            TimelineEventKind::EpochOpened,
            TimelineEventKind::SegmentCommitted,
            TimelineEventKind::Gap,
            TimelineEventKind::SegmentCommitted,
            TimelineEventKind::HardSplit,
            TimelineEventKind::Pause,
            TimelineEventKind::Resume,
            TimelineEventKind::EpochClosed,
            TimelineEventKind::SessionCompleted,
        ]
    );
    assert_eq!(
        page.timeline.iter().map(|entry| entry.seq).collect::<Vec<_>>(),
        (1..=11).collect::<Vec<_>>()
    );
    assert_eq!(page.timeline[4].reason.as_deref(), Some("packet_loss"));
    assert_eq!(page.timeline[9].reason.as_deref(), Some("done"));
    assert_eq!(page.timeline[10].reason.as_deref(), Some("done"));

    let last_before = storage.get_session("s-life").unwrap().last_seq;
    expect_err_code(
        storage.write(WriteOp::OpenEpoch {
            op_id: "epoch-dup".into(),
            session_id: "s-life".into(),
            epoch: 1,
            device_id: "mic".into(),
            device_name: "Mock Mic".into(),
            source_sample_rate: 16000,
            source_channels: 1,
            start_ms: 5000,
        }),
        ErrorCode::AlreadyExists,
    );
    expect_err_code(
        storage.write(WriteOp::CommitLiveSegment {
            op_id: "commit-dup".into(),
            session_id: "s-life".into(),
            epoch: 1,
            segment_id: "seg-1".into(),
            start_ms: 5000,
            end_ms: 6000,
            text: "dup".into(),
            cut_reason: CutReason::Soft,
            estimated: false,
        }),
        ErrorCode::AlreadyExists,
    );
    expect_err_code(
        storage.write(WriteOp::CommitLiveSegment {
            op_id: "commit-bad-epoch".into(),
            session_id: "s-life".into(),
            epoch: 99,
            segment_id: "seg-9".into(),
            start_ms: 5000,
            end_ms: 6000,
            text: "x".into(),
            cut_reason: CutReason::Soft,
            estimated: false,
        }),
        ErrorCode::NotFound,
    );
    expect_err_code(
        storage.write(WriteOp::UpdateSessionStatus {
            op_id: "status-missing".into(),
            session_id: "missing".into(),
            status: SessionStatus::Live,
            end_reason: None,
        }),
        ErrorCode::NotFound,
    );
    expect_err_code(
        storage.write(WriteOp::RecordTimeline {
            op_id: "timeline-bad".into(),
            session_id: "s-life".into(),
            epoch: Some(99),
            kind: TimelineEventKind::HardSplit,
            start_ms: 0,
            end_ms: 1,
            reason: None,
        }),
        ErrorCode::NotFound,
    );
    expect_err_code(
        storage.write(WriteOp::FinishSession {
            op_id: "finish-missing".into(),
            session_id: "missing".into(),
            epoch: None,
            end_ms: 10,
            status: SessionStatus::Completed,
            end_reason: "x".into(),
        }),
        ErrorCode::NotFound,
    );
    assert_eq!(storage.get_session("s-life").unwrap().last_seq, last_before);
    assert_eq!(storage.get_session("s-life").unwrap().segment_count, 2);
    assert_eq!(storage.get_session("s-life").unwrap().gap_count, 1);
}

#[test]
fn close_epoch_updates_epoch_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    create_session(&storage, "s-close");
    open_epoch(&storage, "s-close", 100);
    let ack = storage
        .write(WriteOp::CloseEpoch {
            op_id: "close-1".into(),
            session_id: "s-close".into(),
            epoch: 1,
            end_ms: 500,
            end_reason: "manual".into(),
        })
        .unwrap();
    assert_eq!(ack.last_seq, 3);
    match &ack.events[0].data {
        DurableEvent::EpochChanged { epoch } => {
            assert_eq!(epoch.end_ms, Some(500));
            assert_eq!(epoch.end_reason.as_deref(), Some("manual"));
            assert_eq!(epoch.start_ms, 100);
        }
        other => panic!("unexpected {other:?}"),
    }
    let session = storage.get_session("s-close").unwrap();
    assert_eq!(session.last_seq, 3);
    assert_eq!(session.last_committed_ms, 500);
    let page = snapshot_full(&storage, "s-close");
    assert_eq!(
        page.timeline.last().unwrap().kind,
        TimelineEventKind::EpochClosed
    );
    expect_err_code(
        storage.write(WriteOp::CloseEpoch {
            op_id: "close-2".into(),
            session_id: "s-close".into(),
            epoch: 9,
            end_ms: 600,
            end_reason: "manual".into(),
        }),
        ErrorCode::NotFound,
    );
}

#[test]
fn edit_segment_idempotency_conflict_and_concurrency() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open_storage(&dir));
    assert_eq!(setup_segment(&storage, "s-edit", 0, 1000, "base"), 3);

    let req = EditSegmentRequest {
        session_id: "s-edit".into(),
        segment_id: "seg-1".into(),
        base_rev: 1,
        expected_selection_seq: 3,
        text: "edited".into(),
        op_id: "edit-1".into(),
    };
    let outcome = storage.edit_segment(&req).unwrap();
    let EditSegmentOutcome::Updated {
        segment,
        revision,
        last_seq,
    } = &outcome
    else {
        panic!("expected updated: {outcome:?}");
    };
    assert_eq!(*last_seq, 5);
    assert_eq!(segment.selected_rev, 2);
    assert_eq!(segment.selection_seq, 5);
    assert_eq!(segment.revision_count, 2);
    assert_eq!(segment.text, "edited");
    assert_eq!(revision.rev, 2);
    assert_eq!(revision.kind, RevisionKind::Manual);
    assert_eq!(revision.base_rev, Some(1));
    assert_eq!(revision.text, "edited");
    assert_eq!(revision.created_seq, 4);

    let changes = storage.changes("s-edit", 3, 10).unwrap();
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].seq, 4);
    match &changes[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.segment_id, "seg-1");
            assert_eq!(change.rev, 2);
            assert_eq!(change.selected_rev, 1);
            assert_eq!(change.selection_seq, 3);
            assert_eq!(change.kind, RevisionKind::Manual);
            assert_eq!(change.base_rev, Some(1));
            assert_eq!(change.text, "edited");
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(changes[1].seq, 5);
    match &changes[1].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 2);
            assert_eq!(change.selected_rev, 2);
            assert_eq!(change.selection_seq, 5);
        }
        other => panic!("unexpected {other:?}"),
    }
    let revisions = storage.list_revisions("s-edit", "seg-1").unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0].rev, 1);
    assert_eq!(revisions[0].kind, RevisionKind::Live);
    assert_eq!(revisions[0].base_rev, None);
    assert_eq!(revisions[1], *revision);

    let replay = storage.edit_segment(&req).unwrap();
    assert_eq!(replay, outcome);
    assert_eq!(storage.changes("s-edit", 3, 10).unwrap().len(), 2);
    assert_eq!(storage.get_session("s-edit").unwrap().last_seq, 5);
    assert_eq!(storage.list_revisions("s-edit", "seg-1").unwrap().len(), 2);

    let mut changed = req.clone();
    changed.text = "different".into();
    expect_err_code(storage.edit_segment(&changed), ErrorCode::Conflict);

    let stale_rev = EditSegmentRequest {
        base_rev: 1,
        expected_selection_seq: 3,
        text: "stale".into(),
        op_id: "edit-stale".into(),
        ..req.clone()
    };
    match storage.edit_segment(&stale_rev).unwrap() {
        EditSegmentOutcome::Conflict { conflict } => {
            assert_eq!(conflict.session_id, "s-edit");
            assert_eq!(conflict.segment_id, "seg-1");
            assert_eq!(conflict.current_rev, 2);
            assert_eq!(conflict.current_text, "edited");
            assert_eq!(conflict.selection_seq, 5);
        }
        other => panic!("expected conflict: {other:?}"),
    }
    let stale_seq = EditSegmentRequest {
        base_rev: 2,
        expected_selection_seq: 4,
        text: "stale-seq".into(),
        op_id: "edit-stale-seq".into(),
        ..req.clone()
    };
    match storage.edit_segment(&stale_seq).unwrap() {
        EditSegmentOutcome::Conflict { conflict } => {
            assert_eq!(conflict.current_rev, 2);
            assert_eq!(conflict.selection_seq, 5);
        }
        other => panic!("expected conflict: {other:?}"),
    }
    let missing_base = EditSegmentRequest {
        base_rev: 99,
        expected_selection_seq: 5,
        text: "x".into(),
        op_id: "edit-missing-base".into(),
        ..req.clone()
    };
    match storage.edit_segment(&missing_base).unwrap() {
        EditSegmentOutcome::Conflict { conflict } => assert_eq!(conflict.current_rev, 2),
        other => panic!("expected conflict: {other:?}"),
    }
    assert_eq!(storage.get_session("s-edit").unwrap().last_seq, 5);

    let unknown_session = EditSegmentRequest {
        session_id: "missing".into(),
        op_id: "edit-missing-session".into(),
        ..req.clone()
    };
    expect_err_code(storage.edit_segment(&unknown_session), ErrorCode::NotFound);
    let unknown_segment = EditSegmentRequest {
        segment_id: "nope".into(),
        op_id: "edit-missing-segment".into(),
        ..req.clone()
    };
    expect_err_code(storage.edit_segment(&unknown_segment), ErrorCode::NotFound);

    setup_segment(&storage, "s-race", 0, 1000, "race-base");
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for i in 0..2 {
        let storage = Arc::clone(&storage);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            storage
                .edit_segment(&EditSegmentRequest {
                    session_id: "s-race".into(),
                    segment_id: "seg-1".into(),
                    base_rev: 1,
                    expected_selection_seq: 3,
                    text: format!("worker-{i}"),
                    op_id: format!("race-{i}"),
                })
                .unwrap()
        }));
    }
    let outcomes: Vec<EditSegmentOutcome> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    let updated: Vec<_> = outcomes
        .iter()
        .filter(|o| matches!(o, EditSegmentOutcome::Updated { .. }))
        .collect();
    let conflicts: Vec<_> = outcomes
        .iter()
        .filter(|o| matches!(o, EditSegmentOutcome::Conflict { .. }))
        .collect();
    assert_eq!(updated.len(), 1, "outcomes: {outcomes:?}");
    assert_eq!(conflicts.len(), 1, "outcomes: {outcomes:?}");
    let EditSegmentOutcome::Updated {
        segment,
        last_seq,
        ..
    } = updated[0]
    else {
        unreachable!()
    };
    assert_eq!(*last_seq, 5);
    assert_eq!(segment.selected_rev, 2);
    assert_eq!(segment.selection_seq, 5);
    let final_revisions = storage.list_revisions("s-race", "seg-1").unwrap();
    assert_eq!(final_revisions.len(), 2);
    assert_eq!(final_revisions[1].text, segment.text);
    assert_eq!(storage.get_session("s-race").unwrap().last_seq, 5);
    assert_eq!(storage.changes("s-race", 3, 10).unwrap().len(), 2);
}

#[test]
fn select_revision_cas_aba_and_idempotency() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    assert_eq!(setup_segment(&storage, "s-select", 0, 1000, "original"), 3);
    let edited = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-select".into(),
            segment_id: "seg-1".into(),
            base_rev: 1,
            expected_selection_seq: 3,
            text: "edited".into(),
            op_id: "sel-edit".into(),
        })
        .unwrap();
    let EditSegmentOutcome::Updated { last_seq, .. } = edited else {
        panic!("edit failed");
    };
    assert_eq!(last_seq, 5);
    assert_eq!(storage.list_revisions("s-select", "seg-1").unwrap().len(), 2);

    let select_rev1 = SelectRevisionRequest {
        session_id: "s-select".into(),
        segment_id: "seg-1".into(),
        target_rev: 1,
        expected_selection_seq: 5,
        op_id: "select-1".into(),
    };
    let outcome = storage.select_revision(&select_rev1).unwrap();
    let EditSegmentOutcome::Updated {
        segment,
        revision,
        last_seq,
    } = &outcome
    else {
        panic!("expected updated: {outcome:?}");
    };
    assert_eq!(*last_seq, 6);
    assert_eq!(segment.selected_rev, 1);
    assert_eq!(segment.selection_seq, 6);
    assert_eq!(segment.text, "original");
    assert_eq!(revision.rev, 1);
    assert_eq!(revision.kind, RevisionKind::Live);
    let changes = storage.changes("s-select", 5, 10).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].seq, 6);
    match &changes[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 1);
            assert_eq!(change.selected_rev, 1);
            assert_eq!(change.selection_seq, 6);
            assert_eq!(change.kind, RevisionKind::Live);
            assert_eq!(change.text, "original");
            assert_eq!(change.base_rev, None);
        }
        other => panic!("unexpected {other:?}"),
    }

    assert_eq!(storage.select_revision(&select_rev1).unwrap(), outcome);
    assert_eq!(storage.get_session("s-select").unwrap().last_seq, 6);
    assert_eq!(storage.changes("s-select", 5, 10).unwrap().len(), 1);

    let mut different = select_rev1.clone();
    different.target_rev = 2;
    expect_err_code(storage.select_revision(&different), ErrorCode::Conflict);

    let select_rev2 = SelectRevisionRequest {
        session_id: "s-select".into(),
        segment_id: "seg-1".into(),
        target_rev: 2,
        expected_selection_seq: 6,
        op_id: "select-2".into(),
    };
    let updated2 = storage.select_revision(&select_rev2).unwrap();
    match &updated2 {
        EditSegmentOutcome::Updated {
            segment, last_seq, ..
        } => {
            assert_eq!(*last_seq, 7);
            assert_eq!(segment.selected_rev, 2);
            assert_eq!(segment.selection_seq, 7);
            assert_eq!(segment.text, "edited");
        }
        other => panic!("unexpected {other:?}"),
    }
    let aba = SelectRevisionRequest {
        session_id: "s-select".into(),
        segment_id: "seg-1".into(),
        target_rev: 1,
        expected_selection_seq: 6,
        op_id: "select-aba".into(),
    };
    match storage.select_revision(&aba).unwrap() {
        EditSegmentOutcome::Conflict { conflict } => {
            assert_eq!(conflict.current_rev, 2);
            assert_eq!(conflict.current_text, "edited");
            assert_eq!(conflict.selection_seq, 7);
        }
        other => panic!("expected ABA conflict: {other:?}"),
    }
    assert_eq!(storage.get_session("s-select").unwrap().last_seq, 7);
    assert_eq!(storage.list_revisions("s-select", "seg-1").unwrap().len(), 2);

    let missing_target = SelectRevisionRequest {
        target_rev: 99,
        expected_selection_seq: 7,
        op_id: "select-missing-rev".into(),
        session_id: "s-select".into(),
        segment_id: "seg-1".into(),
    };
    expect_err_code(
        storage.select_revision(&missing_target),
        ErrorCode::NotFound,
    );
    let missing_segment = SelectRevisionRequest {
        segment_id: "nope".into(),
        op_id: "select-missing-seg".into(),
        ..missing_target.clone()
    };
    expect_err_code(
        storage.select_revision(&missing_segment),
        ErrorCode::NotFound,
    );
    let missing_session = SelectRevisionRequest {
        session_id: "missing".into(),
        op_id: "select-missing-session".into(),
        ..missing_target
    };
    expect_err_code(
        storage.select_revision(&missing_session),
        ErrorCode::NotFound,
    );
    assert_eq!(storage.get_session("s-select").unwrap().last_seq, 7);

    // WriteOp::SelectRevision supports the same CAS semantics through write().
    let via_write = storage
        .write(WriteOp::SelectRevision {
            op_id: "select-write-1".into(),
            session_id: "s-select".into(),
            segment_id: "seg-1".into(),
            target_rev: 1,
            expected_selection_seq: 7,
        })
        .unwrap();
    assert_eq!(via_write.last_seq, 8);
    assert_eq!(via_write.events.len(), 1);
    match &via_write.events[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.selected_rev, 1);
            assert_eq!(change.selection_seq, 8);
        }
        other => panic!("unexpected {other:?}"),
    }
    let snapshot = snapshot_full(&storage, "s-select");
    assert_eq!(snapshot.segments[0].selected_rev, 1);
    assert_eq!(snapshot.segments[0].selection_seq, 8);
    match storage.write(WriteOp::SelectRevision {
        op_id: "select-write-stale".into(),
        session_id: "s-select".into(),
        segment_id: "seg-1".into(),
        target_rev: 2,
        expected_selection_seq: 7,
    }) {
        Ok(_) => panic!("expected stale conflict"),
        Err(err) => {
            assert_eq!(err.code, ErrorCode::Conflict);
            assert_eq!(err.conflict.expect("conflict").selection_seq, 8);
        }
    }
}

#[test]
fn append_revision_never_overrides_manual_selection() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    assert_eq!(setup_segment(&storage, "s-append", 0, 1000, "base"), 3);

    let first = storage
        .write(WriteOp::AppendRevision {
            op_id: "append-1".into(),
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            kind: RevisionKind::Refine,
            text: "refined-1".into(),
            base_rev: 1,
            expected_selection_seq: Some(3),
            select_if_manual: true,
        })
        .unwrap();
    assert_eq!(first.last_seq, 5);
    assert_eq!(first.events.len(), 2);
    match &first.events[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 2);
            assert_eq!(change.selected_rev, 1);
            assert_eq!(change.selection_seq, 3);
            assert_eq!(change.kind, RevisionKind::Refine);
            assert_eq!(change.text, "refined-1");
            assert_eq!(change.base_rev, Some(1));
        }
        other => panic!("unexpected {other:?}"),
    }
    match &first.events[1].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 2);
            assert_eq!(change.selected_rev, 2);
            assert_eq!(change.selection_seq, 5);
        }
        other => panic!("unexpected {other:?}"),
    }
    let page = snapshot_full(&storage, "s-append");
    assert_eq!(page.segments[0].selected_rev, 2);
    assert_eq!(page.segments[0].selection_seq, 5);
    assert_eq!(page.segments[0].revision_count, 2);
    assert_eq!(page.segments[0].text, "refined-1");
    assert_eq!(
        timeline_kinds(&page),
        vec![
            TimelineEventKind::SessionCreated,
            TimelineEventKind::EpochOpened,
            TimelineEventKind::SegmentCommitted,
            TimelineEventKind::RevisionAppended,
            TimelineEventKind::RevisionSelected,
        ]
    );

    let second = storage
        .write(WriteOp::AppendRevision {
            op_id: "append-2".into(),
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            kind: RevisionKind::Refine,
            text: "refined-2".into(),
            base_rev: 2,
            expected_selection_seq: None,
            select_if_manual: false,
        })
        .unwrap();
    assert_eq!(second.last_seq, 6);
    assert_eq!(second.events.len(), 1);
    match &second.events[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 3);
            assert_eq!(change.selected_rev, 2);
            assert_eq!(change.selection_seq, 5);
            assert_eq!(change.text, "refined-2");
        }
        other => panic!("unexpected {other:?}"),
    }

    let manual = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            base_rev: 2,
            expected_selection_seq: 5,
            text: "manual-text".into(),
            op_id: "manual-append".into(),
        })
        .unwrap();
    let EditSegmentOutcome::Updated {
        segment,
        revision,
        last_seq,
    } = manual
    else {
        panic!("manual edit failed");
    };
    assert_eq!(last_seq, 8);
    assert_eq!(revision.rev, 4);
    assert_eq!(segment.selected_rev, 4);
    assert_eq!(segment.selection_seq, 8);
    assert_eq!(segment.revision_count, 4);

    let third = storage
        .write(WriteOp::AppendRevision {
            op_id: "append-3".into(),
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            kind: RevisionKind::Refine,
            text: "refined-3".into(),
            base_rev: 4,
            expected_selection_seq: Some(8),
            select_if_manual: true,
        })
        .unwrap();
    assert_eq!(third.last_seq, 9);
    assert_eq!(third.events.len(), 1);
    match &third.events[0].data {
        DurableEvent::Revision { change } => {
            assert_eq!(change.rev, 5);
            assert_eq!(change.selected_rev, 4);
            assert_eq!(change.selection_seq, 8);
        }
        other => panic!("unexpected {other:?}"),
    }
    let after = snapshot_full(&storage, "s-append");
    assert_eq!(after.segments[0].selected_rev, 4);
    assert_eq!(after.segments[0].selection_seq, 8);
    assert_eq!(after.segments[0].revision_count, 5);
    assert_eq!(after.segments[0].text, "manual-text");
    let revisions = storage.list_revisions("s-append", "seg-1").unwrap();
    assert_eq!(
        revisions.iter().map(|r| r.rev).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5]
    );
    assert_eq!(
        revisions.iter().map(|r| r.kind).collect::<Vec<_>>(),
        vec![
            RevisionKind::Live,
            RevisionKind::Refine,
            RevisionKind::Refine,
            RevisionKind::Manual,
            RevisionKind::Refine,
        ]
    );

    expect_err_code(
        storage.write(WriteOp::AppendRevision {
            op_id: "append-bad-base".into(),
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            kind: RevisionKind::Refine,
            text: "x".into(),
            base_rev: 99,
            expected_selection_seq: None,
            select_if_manual: false,
        }),
        ErrorCode::NotFound,
    );
    match storage.write(WriteOp::AppendRevision {
        op_id: "append-stale".into(),
        session_id: "s-append".into(),
        segment_id: "seg-1".into(),
        kind: RevisionKind::Refine,
        text: "x".into(),
        base_rev: 4,
        expected_selection_seq: Some(1),
        select_if_manual: true,
    }) {
        Ok(_) => panic!("expected conflict error"),
        Err(err) => {
            assert_eq!(err.code, ErrorCode::Conflict);
            let conflict = err.conflict.expect("conflict payload");
            assert_eq!(conflict.current_rev, 4);
            assert_eq!(conflict.current_text, "manual-text");
            assert_eq!(conflict.selection_seq, 8);
        }
    }
    assert_eq!(storage.get_session("s-append").unwrap().last_seq, 9);
    assert_eq!(storage.list_revisions("s-append", "seg-1").unwrap().len(), 5);

    let replay = storage
        .write(WriteOp::AppendRevision {
            op_id: "append-1".into(),
            session_id: "s-append".into(),
            segment_id: "seg-1".into(),
            kind: RevisionKind::Refine,
            text: "refined-1".into(),
            base_rev: 1,
            expected_selection_seq: Some(3),
            select_if_manual: true,
        })
        .unwrap();
    assert_eq!(replay, first);
    assert_eq!(storage.get_session("s-append").unwrap().last_seq, 9);
}

#[test]
fn snapshot_as_of_seq_and_cursor_pagination() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    create_session(&storage, "s-snap");
    assert_eq!(open_epoch(&storage, "s-snap", 1000), 2);
    assert_eq!(commit_segment(&storage, "s-snap", "seg-1", 1000, 2000, "one"), 3);
    assert_eq!(commit_segment(&storage, "s-snap", "seg-2", 2000, 3000, "two"), 4);
    assert_eq!(commit_segment(&storage, "s-snap", "seg-3", 3000, 3000, "three"), 5);
    assert_eq!(commit_segment(&storage, "s-snap", "seg-4", 4000, 5000, "four"), 6);
    let edit2 = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-snap".into(),
            segment_id: "seg-2".into(),
            base_rev: 1,
            expected_selection_seq: 4,
            text: "two-edited".into(),
            op_id: "snap-edit-2".into(),
        })
        .unwrap();
    assert!(matches!(edit2, EditSegmentOutcome::Updated { last_seq: 8, .. }));
    let edit4 = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-snap".into(),
            segment_id: "seg-4".into(),
            base_rev: 1,
            expected_selection_seq: 6,
            text: "four-edited".into(),
            op_id: "snap-edit-4".into(),
        })
        .unwrap();
    assert!(matches!(edit4, EditSegmentOutcome::Updated { last_seq: 10, .. }));
    assert_eq!(
        storage
            .write(WriteOp::RecordGap {
                op_id: "snap-gap".into(),
                session_id: "s-snap".into(),
                epoch: 1,
                gap: GapEvent {
                    start_ms: 3200,
                    end_ms: 3600,
                    dropped_frames: 2,
                    reason: "lost".into(),
                },
            })
            .unwrap()
            .last_seq,
        11
    );

    let page = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 2,
            as_of_seq: Some(6),
        })
        .unwrap();
    assert_eq!(page.last_seq, 6);
    assert_eq!(page.session.last_seq, 6);
    assert_eq!(page.session.segment_count, 4);
    assert_eq!(page.session.gap_count, 0);
    assert_eq!(page.timeline.len(), 6);
    assert_eq!(
        page.segments
            .iter()
            .map(|s| s.segment_id.as_str())
            .collect::<Vec<_>>(),
        vec!["seg-3", "seg-4"]
    );
    assert_eq!(
        page.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec!["three", "four"]
    );
    assert_eq!(page.next_cursor.as_deref(), Some("3000:seg-3"));
    let page2 = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: page.next_cursor.clone(),
            limit: 2,
            as_of_seq: Some(6),
        })
        .unwrap();
    assert_eq!(page2.last_seq, 6);
    assert_eq!(
        page2
            .segments
            .iter()
            .map(|s| s.segment_id.as_str())
            .collect::<Vec<_>>(),
        vec!["seg-1", "seg-2"]
    );
    assert_eq!(
        page2.segments.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec!["one", "two"]
    );
    assert!(page2.next_cursor.is_none());
    let collected: BTreeSet<String> = page
        .segments
        .iter()
        .chain(page2.segments.iter())
        .map(|s| s.segment_id.clone())
        .collect();
    assert_eq!(collected.len(), 4);
    for seg in page.segments.iter().chain(page2.segments.iter()) {
        assert_eq!(seg.selected_rev, 1);
        assert_eq!(seg.revision_count, 1);
    }
    let trailing = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: Some("1000:seg-1".into()),
            limit: 10,
            as_of_seq: Some(6),
        })
        .unwrap();
    assert!(trailing.segments.is_empty());
    assert!(trailing.next_cursor.is_none());

    let page7 = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(7),
        })
        .unwrap();
    let seg2_at7 = page7
        .segments
        .iter()
        .find(|s| s.segment_id == "seg-2")
        .unwrap();
    assert_eq!(seg2_at7.selected_rev, 1);
    assert_eq!(seg2_at7.text, "two");
    assert_eq!(seg2_at7.revision_count, 2);
    assert_eq!(seg2_at7.selection_seq, 4);
    assert_eq!(page7.timeline.len(), 7);

    let page8 = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(8),
        })
        .unwrap();
    let seg2_at8 = page8
        .segments
        .iter()
        .find(|s| s.segment_id == "seg-2")
        .unwrap();
    assert_eq!(seg2_at8.selected_rev, 2);
    assert_eq!(seg2_at8.selection_seq, 8);
    assert_eq!(seg2_at8.text, "two-edited");
    assert_eq!(seg2_at8.revision_count, 2);
    let seg4_at8 = page8
        .segments
        .iter()
        .find(|s| s.segment_id == "seg-4")
        .unwrap();
    assert_eq!(seg4_at8.selected_rev, 1);
    assert_eq!(seg4_at8.text, "four");
    assert_eq!(seg4_at8.revision_count, 1);
    assert_eq!(page8.session.gap_count, 0);

    let page5 = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(5),
        })
        .unwrap();
    assert_eq!(page5.last_seq, 5);
    assert_eq!(page5.session.segment_count, 3);
    assert_eq!(
        page5
            .segments
            .iter()
            .map(|s| s.segment_id.as_str())
            .collect::<Vec<_>>(),
        vec!["seg-1", "seg-2", "seg-3"]
    );
    assert_eq!(page5.timeline.len(), 5);

    let page0 = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(0),
        })
        .unwrap();
    assert_eq!(page0.last_seq, 0);
    assert_eq!(page0.session.last_seq, 0);
    assert_eq!(page0.session.segment_count, 0);
    assert!(page0.segments.is_empty());
    assert!(page0.timeline.is_empty());

    let full = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(999),
        })
        .unwrap();
    assert_eq!(full.last_seq, 11);
    assert_eq!(full.session.last_seq, 11);
    assert_eq!(full.session.segment_count, 4);
    assert_eq!(full.session.gap_count, 1);
    assert_eq!(
        full.segments
            .iter()
            .map(|s| s.segment_id.as_str())
            .collect::<Vec<_>>(),
        vec!["seg-1", "seg-2", "seg-3", "seg-4"]
    );
    let seg2 = &full.segments[1];
    assert_eq!(seg2.selected_rev, 2);
    assert_eq!(seg2.selection_seq, 8);
    assert_eq!(seg2.text, "two-edited");
    assert_eq!(seg2.revision_count, 2);
    let seg4 = &full.segments[3];
    assert_eq!(seg4.selected_rev, 2);
    assert_eq!(seg4.selection_seq, 10);
    assert_eq!(seg4.text, "four-edited");
    assert_eq!(seg4.revision_count, 2);
    assert_eq!(full.timeline.len(), 11);
    assert_eq!(
        full.timeline.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=11).collect::<Vec<_>>()
    );

    expect_err_code(
        storage.snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: Some("abc".into()),
            limit: 10,
            as_of_seq: None,
        }),
        ErrorCode::InvalidArgument,
    );
    expect_err_code(
        storage.snapshot(&SnapshotQuery {
            session_id: "s-snap".into(),
            before_cursor: Some("1000".into()),
            limit: 10,
            as_of_seq: None,
        }),
        ErrorCode::InvalidArgument,
    );
    expect_err_code(
        storage.snapshot(&SnapshotQuery {
            session_id: "missing".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: None,
        }),
        ErrorCode::NotFound,
    );
}

#[test]
fn changes_replay_incrementally() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    setup_segment(&storage, "s-change", 0, 1000, "base");
    let all = storage.changes("s-change", 0, 10).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(all.iter().all(|e| e.session_id == "s-change"));
    assert!(
        matches!(&all[0].data, DurableEvent::SessionChanged { session } if session.status == SessionStatus::Loading)
    );
    assert!(
        matches!(&all[1].data, DurableEvent::EpochChanged { epoch } if epoch.epoch == 1 && epoch.start_ms == 0)
    );
    match &all[2].data {
        DurableEvent::Committed { segment } => {
            assert_eq!(segment.segment_id, "seg-1");
            assert_eq!(segment.text, "base");
        }
        other => panic!("unexpected {other:?}"),
    }

    let one = storage.changes("s-change", 1, 1).unwrap();
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].seq, 2);
    assert_eq!(storage.changes("s-change", 3, 10).unwrap().len(), 0);
    assert_eq!(storage.changes("s-change", 0, 0).unwrap().len(), 0);
    let limited = storage.changes("s-change", 0, 2).unwrap();
    assert_eq!(limited.iter().map(|e| e.seq).collect::<Vec<_>>(), vec![1, 2]);
    expect_err_code(storage.changes("missing", 0, 10), ErrorCode::NotFound);
}

#[test]
fn recover_interrupted_is_idempotent_and_closes_epochs() {
    let empty_dir = tempfile::tempdir().unwrap();
    let empty_storage = open_storage(&empty_dir);
    assert!(empty_storage.recover_interrupted().unwrap().is_empty());
    drop(empty_storage);

    let dir = tempfile::tempdir().unwrap();
    {
        let storage = open_storage(&dir);
        create_session(&storage, "active-1");
        assert_eq!(
            storage
                .write(WriteOp::UpdateSessionStatus {
                    op_id: "active-live".into(),
                    session_id: "active-1".into(),
                    status: SessionStatus::Live,
                    end_reason: None,
                })
                .unwrap()
                .last_seq,
            2
        );
        assert_eq!(open_epoch(&storage, "active-1", 100), 3);
        assert_eq!(commit_segment(&storage, "active-1", "seg-1", 100, 1500, "live"), 4);
        create_session(&storage, "done-1");
        assert_eq!(
            storage
                .write(WriteOp::UpdateSessionStatus {
                    op_id: "done-status".into(),
                    session_id: "done-1".into(),
                    status: SessionStatus::Completed,
                    end_reason: Some("finished".into()),
                })
                .unwrap()
                .last_seq,
            2
        );
    }
    let storage = open_storage(&dir);
    assert_eq!(
        storage.get_session("active-1").unwrap().status,
        SessionStatus::Live
    );
    assert_eq!(storage.get_session("active-1").unwrap().last_seq, 4);
    let recovered = storage.recover_interrupted().unwrap();
    assert_eq!(recovered, vec!["active-1".to_string()]);
    let session = storage.get_session("active-1").unwrap();
    assert_eq!(session.status, SessionStatus::Interrupted);
    assert_eq!(session.last_seq, 5);
    assert_eq!(session.end_reason.as_deref(), Some("interrupted"));
    assert!(session.ended_utc.is_some());
    assert_eq!(session.last_committed_ms, 1500);
    let changes = storage.changes("active-1", 4, 10).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].seq, 5);
    match &changes[0].data {
        DurableEvent::SessionChanged { session } => {
            assert_eq!(session.status, SessionStatus::Interrupted);
            assert_eq!(session.last_seq, 5);
        }
        other => panic!("unexpected {other:?}"),
    }
    let page = snapshot_full(&storage, "active-1");
    let last_entry = page.timeline.last().unwrap();
    assert_eq!(last_entry.kind, TimelineEventKind::SessionInterrupted);
    assert_eq!(last_entry.seq, 5);
    assert_eq!(last_entry.reason.as_deref(), Some("interrupted"));
    assert_eq!(last_entry.end_ms, 1500);
    let done = storage.get_session("done-1").unwrap();
    assert_eq!(done.status, SessionStatus::Completed);
    assert_eq!(done.last_seq, 2);
    let epoch_row: (Option<i64>, Option<String>) = {
        let conn = Connection::open(dir.path().join("localscribe.db")).unwrap();
        conn.busy_timeout(Duration::from_millis(5000)).unwrap();
        conn.query_row(
            "SELECT end_ms, end_reason FROM epochs WHERE session_id = 'active-1' AND epoch = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    };
    assert_eq!(epoch_row, (Some(1500), Some("interrupted".to_string())));

    assert!(storage.recover_interrupted().unwrap().is_empty());
    assert_eq!(storage.get_session("active-1").unwrap().last_seq, 5);
    assert_eq!(
        storage.get_session("active-1").unwrap().status,
        SessionStatus::Interrupted
    );
    assert_eq!(
        storage
            .snapshot(&SnapshotQuery {
                session_id: "active-1".into(),
                before_cursor: None,
                limit: 10,
                as_of_seq: None,
            })
            .unwrap()
            .timeline
            .len(),
        5
    );
}

#[test]
fn delete_session_rules_artifacts_cascade_and_replay() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let storage = SqliteStorage::open(&data_dir).unwrap();

    create_session(&storage, "s-active");
    expect_err_code(
        storage.write(WriteOp::DeleteSession {
            op_id: "del-active".into(),
            session_id: "s-active".into(),
            expected_last_seq: None,
        }),
        ErrorCode::InvalidState,
    );
    assert_eq!(storage.get_session("s-active").unwrap().status, SessionStatus::Loading);

    create_session(&storage, "s-del");
    storage
        .write(WriteOp::UpdateSessionStatus {
            op_id: "del-live".into(),
            session_id: "s-del".into(),
            status: SessionStatus::Live,
            end_reason: None,
        })
        .unwrap();
    open_epoch(&storage, "s-del", 0);
    commit_segment(&storage, "s-del", "seg-1", 0, 1000, "to-delete");
    let finished = storage
        .write(WriteOp::UpdateSessionStatus {
            op_id: "del-finished".into(),
            session_id: "s-del".into(),
            status: SessionStatus::Completed,
            end_reason: Some("done".into()),
        })
        .unwrap();
    assert_eq!(finished.last_seq, 5);

    let managed_file = data_dir.join("artifacts").join("s-del").join("seg-1.wav");
    fs::create_dir_all(managed_file.parent().unwrap()).unwrap();
    fs::write(&managed_file, b"audio-bytes").unwrap();
    let nested_file = data_dir
        .join("artifacts")
        .join("s-del")
        .join("nested")
        .join("part2.wav");
    fs::create_dir_all(nested_file.parent().unwrap()).unwrap();
    fs::write(&nested_file, b"nested").unwrap();
    let outside_file = temp.path().join("outside.wav");
    fs::write(&outside_file, b"keep-me").unwrap();
    insert_artifact(&data_dir, "s-del", "pcm", "artifacts/s-del/seg-1.wav");
    insert_artifact(&data_dir, "s-del", "pcm", "artifacts/s-del/nested/part2.wav");
    insert_artifact(&data_dir, "s-del", "pcm", "../outside.wav");
    insert_artifact(
        &data_dir,
        "s-del",
        "pcm",
        &outside_file.to_string_lossy(),
    );
    insert_artifact(&data_dir, "s-del", "pcm", "artifacts/s-del/missing.wav");

    let session_assets = data_dir.join("assets").join("s-del");
    fs::create_dir_all(&session_assets).unwrap();
    fs::write(session_assets.join("frame_1.jpg"), b"asset").unwrap();
    let other_assets = data_dir.join("assets").join("s-active");
    fs::create_dir_all(&other_assets).unwrap();
    fs::write(other_assets.join("keep.jpg"), b"keep").unwrap();

    expect_err_code(
        storage.write(WriteOp::DeleteSession {
            op_id: "del-stale".into(),
            session_id: "s-del".into(),
            expected_last_seq: Some(999),
        }),
        ErrorCode::Conflict,
    );
    assert!(managed_file.is_file());
    assert!(session_assets.is_dir());
    assert!(storage.get_session("s-del").is_ok());

    let ack = storage
        .write(WriteOp::DeleteSession {
            op_id: "del-ok".into(),
            session_id: "s-del".into(),
            expected_last_seq: Some(5),
        })
        .unwrap();
    assert_eq!(ack.session_id, "s-del");
    assert_eq!(ack.last_seq, 5);
    assert!(ack.events.is_empty());
    expect_err_code(storage.get_session("s-del"), ErrorCode::NotFound);
    assert!(!managed_file.exists());
    assert!(!nested_file.exists());
    assert!(!session_assets.exists());
    assert!(other_assets.join("keep.jpg").is_file());
    assert!(outside_file.is_file());
    assert_eq!(fs::read(&outside_file).unwrap(), b"keep-me");

    {
        let conn = Connection::open(data_dir.join("localscribe.db")).unwrap();
        conn.busy_timeout(Duration::from_millis(5000)).unwrap();
        let session_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id = 's-del'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(session_count, 0);
        for table in [
            "epochs",
            "segments",
            "revisions",
            "timeline_events",
            "artifacts",
        ] {
            let count: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM {table} WHERE session_id = 's-del'"),
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "table {table} should be empty for deleted session");
        }
        let idem_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM idempotency_ops WHERE session_id = 's-del'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(idem_count, 1);
        let idem_op: String = conn
            .query_row(
                "SELECT op_id FROM idempotency_ops WHERE session_id = 's-del'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(idem_op, "del-ok");
        let active_exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sessions WHERE id = 's-active'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(active_exists, 1);
    }

    let replay = storage
        .write(WriteOp::DeleteSession {
            op_id: "del-ok".into(),
            session_id: "s-del".into(),
            expected_last_seq: Some(5),
        })
        .unwrap();
    assert_eq!(replay, ack);
    expect_err_code(
        storage.write(WriteOp::DeleteSession {
            op_id: "del-ok".into(),
            session_id: "s-del".into(),
            expected_last_seq: None,
        }),
        ErrorCode::Conflict,
    );
    expect_err_code(
        storage.write(WriteOp::DeleteSession {
            op_id: "del-missing".into(),
            session_id: "missing".into(),
            expected_last_seq: None,
        }),
        ErrorCode::NotFound,
    );

    storage
        .write(WriteOp::UpdateSessionStatus {
            op_id: "active-done".into(),
            session_id: "s-active".into(),
            status: SessionStatus::Completed,
            end_reason: None,
        })
        .unwrap();
    let done_ack = storage
        .write(WriteOp::DeleteSession {
            op_id: "del-active-2".into(),
            session_id: "s-active".into(),
            expected_last_seq: Some(2),
        })
        .unwrap();
    assert_eq!(done_ack.last_seq, 2);
    expect_err_code(storage.get_session("s-active"), ErrorCode::NotFound);
}

#[test]
fn list_sessions_pagination_and_counts() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    for i in 0..5 {
        create_session(&storage, &format!("list-{i}"));
    }
    open_epoch(&storage, "list-2", 0);
    commit_segment(&storage, "list-2", "seg-1", 0, 1000, "hello");
    storage
        .write(WriteOp::RecordGap {
            op_id: "list-gap".into(),
            session_id: "list-2".into(),
            epoch: 1,
            gap: GapEvent {
                start_ms: 1000,
                end_ms: 1500,
                dropped_frames: 1,
                reason: "lost".into(),
            },
        })
        .unwrap();

    let all = storage.list_sessions(None, 10).unwrap();
    assert_eq!(all.sessions.len(), 5);
    assert!(all.next_cursor.is_none());
    for pair in all.sessions.windows(2) {
        let a = (&pair[0].started_utc, &pair[0].id);
        let b = (&pair[1].started_utc, &pair[1].id);
        assert!(
            a >= b,
            "sessions must be sorted by (started_utc DESC, id DESC): {a:?} before {b:?}"
        );
    }
    let highlighted = all
        .sessions
        .iter()
        .find(|s| s.id == "list-2")
        .unwrap();
    assert_eq!(highlighted.segment_count, 1);
    assert_eq!(highlighted.gap_count, 1);
    assert_eq!(highlighted.last_seq, 4);
    assert_eq!(highlighted.last_committed_ms, 1500);

    let mut paginated = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0usize;
    loop {
        let page = storage.list_sessions(cursor.as_deref(), 2).unwrap();
        assert!(page.sessions.len() <= 2);
        paginated.extend(page.sessions);
        pages += 1;
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(
        paginated.iter().map(|s| s.id.clone()).collect::<Vec<_>>(),
        all.sessions.iter().map(|s| s.id.clone()).collect::<Vec<_>>()
    );
    expect_err_code(
        storage.list_sessions(Some("not-a-cursor"), 2),
        ErrorCode::InvalidArgument,
    );
}

#[test]
fn export_formats_overwrite_and_as_of_snapshot() {
    let data = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = open_storage(&data);
    create_session_titled(&storage, "s-exp", "导出测试");
    assert_eq!(open_epoch(&storage, "s-exp", 65000), 2);
    assert_eq!(
        commit_segment(&storage, "s-exp", "seg-1", 65432, 66000, "第一段 hello"),
        3
    );
    assert_eq!(
        commit_segment(&storage, "s-exp", "seg-2", 70000, 70000, "zero duration"),
        4
    );
    assert_eq!(
        commit_segment(&storage, "s-exp", "seg-3", 80000, 81000, "   "),
        5
    );
    let edited = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-exp".into(),
            segment_id: "seg-1".into(),
            base_rev: 1,
            expected_selection_seq: 3,
            text: "第一段 edited".into(),
            op_id: "exp-edit".into(),
        })
        .unwrap();
    assert!(matches!(edited, EditSegmentOutcome::Updated { last_seq: 7, .. }));
    assert_eq!(
        storage
            .write(WriteOp::RecordGap {
                op_id: "exp-gap".into(),
                session_id: "s-exp".into(),
                epoch: 1,
                gap: GapEvent {
                    start_ms: 66000,
                    end_ms: 70000,
                    dropped_frames: 10,
                    reason: "silence".into(),
                },
            })
            .unwrap()
            .last_seq,
        8
    );

    let md_path = out.path().join("export.md");
    let receipt = storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Markdown,
            target_path: md_path.clone(),
            expected_last_seq: None,
            overwrite_confirmed: false,
        })
        .unwrap();
    assert_eq!(receipt.path, md_path.to_string_lossy());
    assert_eq!(receipt.format, ExportFormat::Markdown);
    assert_eq!(receipt.last_seq, 8);
    assert_eq!(receipt.segment_count, 3);
    let md = fs::read_to_string(&md_path).unwrap();
    assert!(md.starts_with("# 导出测试\n\n"));
    assert!(md.contains("- 会话 ID：s-exp\n"));
    assert!(md.contains("- 状态：loading\n"));
    assert!(md.contains("- 模型：whisper-large v3（int8 / mock）\n"));
    assert!(md.contains("- 时间线高水位：8\n\n"));
    assert!(md.contains(
        "## 缺口\n\n| 开始 | 结束 | 原因 |\n| --- | --- | --- |\n| 01:06 | 01:10 | silence |\n\n"
    ));
    assert!(md.contains(
        "## 正文\n\n[01:05] 第一段 edited\n\n[01:10] zero duration\n\n[01:20]    \n\n"
    ));

    let txt_path = out.path().join("export.txt");
    let receipt_txt = storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Txt,
            target_path: txt_path.clone(),
            expected_last_seq: None,
            overwrite_confirmed: false,
        })
        .unwrap();
    assert_eq!(receipt_txt.segment_count, 3);
    assert_eq!(
        fs::read_to_string(&txt_path).unwrap(),
        "第一段 edited\nzero duration\n   \n"
    );

    let srt_path = out.path().join("export.srt");
    storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Srt,
            target_path: srt_path.clone(),
            expected_last_seq: None,
            overwrite_confirmed: false,
        })
        .unwrap();
    assert_eq!(
        fs::read_to_string(&srt_path).unwrap(),
        "1\n00:01:05,432 --> 00:01:06,000\n第一段 edited\n\n\
         2\n00:01:10,000 --> 00:01:10,001\nzero duration\n\n"
    );

    let json_path = out.path().join("export.json");
    storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Json,
            target_path: json_path.clone(),
            expected_last_seq: Some(999),
            overwrite_confirmed: false,
        })
        .unwrap();
    let doc: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["last_seq"], "8");
    assert_eq!(doc["session"]["id"], "s-exp");
    assert_eq!(doc["session"]["title"], "导出测试");
    assert_eq!(doc["session"]["status"], "loading");
    assert_eq!(doc["session"]["segment_count"], 3);
    assert_eq!(doc["session"]["gap_count"], 1);
    let segments = doc["segments"].as_array().unwrap();
    assert_eq!(segments.len(), 3);
    assert_eq!(segments[0]["segment_id"], "seg-1");
    assert_eq!(segments[0]["selected_rev"], 2);
    assert_eq!(segments[0]["created_seq"], "3");
    assert_eq!(segments[0]["selection_seq"], "7");
    assert_eq!(segments[0]["text"], "第一段 edited");
    assert_eq!(segments[0]["revision_count"], 2);
    let revisions = segments[0]["revisions"].as_array().unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["rev"], 1);
    assert_eq!(revisions[0]["kind"], "live");
    assert_eq!(revisions[0]["text"], "第一段 hello");
    assert_eq!(revisions[0]["base_rev"], Value::Null);
    assert_eq!(revisions[1]["rev"], 2);
    assert_eq!(revisions[1]["kind"], "manual");
    assert_eq!(revisions[1]["text"], "第一段 edited");
    assert_eq!(revisions[1]["base_rev"], 1);
    assert_eq!(segments[1]["segment_id"], "seg-2");
    assert_eq!(segments[1]["text"], "zero duration");
    assert_eq!(segments[2]["segment_id"], "seg-3");
    assert_eq!(doc["timeline"].as_array().unwrap().len(), 8);
    assert_eq!(doc["timeline"][0]["seq"], "1");
    assert_eq!(doc["timeline"][0]["kind"], "session_created");
    let gaps = doc["gaps"].as_array().unwrap();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["start_ms"], 66000);
    assert_eq!(gaps[0]["end_ms"], 70000);
    assert_eq!(gaps[0]["dropped_frames"], 10);
    assert_eq!(gaps[0]["reason"], "silence");

    let asof_path = out.path().join("asof.json");
    let asof_receipt = storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Json,
            target_path: asof_path.clone(),
            expected_last_seq: Some(3),
            overwrite_confirmed: false,
        })
        .unwrap();
    assert_eq!(asof_receipt.last_seq, 3);
    assert_eq!(asof_receipt.segment_count, 1);
    let asof_doc: Value = serde_json::from_str(&fs::read_to_string(&asof_path).unwrap()).unwrap();
    assert_eq!(asof_doc["last_seq"], "3");
    assert_eq!(asof_doc["session"]["segment_count"], 1);
    assert_eq!(asof_doc["session"]["gap_count"], 0);
    let asof_segments = asof_doc["segments"].as_array().unwrap();
    assert_eq!(asof_segments.len(), 1);
    assert_eq!(asof_segments[0]["text"], "第一段 hello");
    assert_eq!(asof_segments[0]["selected_rev"], 1);
    assert_eq!(asof_segments[0]["revision_count"], 1);
    assert_eq!(asof_segments[0]["revisions"].as_array().unwrap().len(), 1);
    assert_eq!(asof_doc["timeline"].as_array().unwrap().len(), 3);
    assert_eq!(asof_doc["gaps"].as_array().unwrap().len(), 0);

    let existing_path = out.path().join("existing.txt");
    fs::write(&existing_path, "KEEP").unwrap();
    expect_err_code(
        storage.export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Txt,
            target_path: existing_path.clone(),
            expected_last_seq: None,
            overwrite_confirmed: false,
        }),
        ErrorCode::ExportTargetExists,
    );
    assert_eq!(fs::read_to_string(&existing_path).unwrap(), "KEEP");
    let overwrite_receipt = storage
        .export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Txt,
            target_path: existing_path.clone(),
            expected_last_seq: None,
            overwrite_confirmed: true,
        })
        .unwrap();
    assert_eq!(overwrite_receipt.last_seq, 8);
    assert_eq!(
        fs::read_to_string(&existing_path).unwrap(),
        "第一段 edited\nzero duration\n   \n"
    );

    let missing_target = out.path().join("never-created.txt");
    expect_err_code(
        storage.export(&ExportRequest {
            session_id: "missing".into(),
            format: ExportFormat::Txt,
            target_path: missing_target.clone(),
            expected_last_seq: None,
            overwrite_confirmed: false,
        }),
        ErrorCode::NotFound,
    );
    assert!(!missing_target.exists());
    let bad_parent = out.path().join("no-such-dir").join("a.txt");
    expect_err_code(
        storage.export(&ExportRequest {
            session_id: "s-exp".into(),
            format: ExportFormat::Txt,
            target_path: bad_parent,
            expected_last_seq: None,
            overwrite_confirmed: false,
        }),
        ErrorCode::ExportFailed,
    );

    let leftovers: Vec<_> = fs::read_dir(out.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".localscribe-export-"))
        .collect();
    assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");
}

#[test]
fn rename_and_search_sessions_and_preview() {
    let dir = TempDir::new().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();

    create_session_titled(&storage, "s-a", "未命名会话");
    open_epoch(&storage, "s-a", 0);
    commit_segment(&storage, "s-a", "seg-1", 0, 2000, "今天讨论 Rust 和 Tauri 架构设计。");

    create_session_titled(&storage, "s-b", "产品周会");
    open_epoch(&storage, "s-b", 0);
    commit_segment(&storage, "s-b", "seg-1", 0, 2000, "下周发布移动端版本。");

    // Empty rename rejected.
    expect_err_code(
        storage.write(WriteOp::RenameSession {
            op_id: "ren-empty".into(),
            session_id: "s-a".into(),
            title: "   ".into(),
        }),
        ErrorCode::InvalidArgument,
    );

    // Valid rename + idempotency.
    let ack = storage
        .write(WriteOp::RenameSession {
            op_id: "ren-1".into(),
            session_id: "s-a".into(),
            title: "  架构评审会议  ".into(),
        })
        .unwrap();
    assert_eq!(ack.events.len(), 1);
    let replay = storage
        .write(WriteOp::RenameSession {
            op_id: "ren-1".into(),
            session_id: "s-a".into(),
            title: "  架构评审会议  ".into(),
        })
        .unwrap();
    assert_eq!(replay.last_seq, ack.last_seq);

    let row_a = storage.get_session("s-a").unwrap();
    assert_eq!(row_a.title, "架构评审会议");
    assert_eq!(
        row_a.preview_text.as_deref(),
        Some("今天讨论 Rust 和 Tauri 架构设计。")
    );

    // Search by title.
    let by_title = storage.search_sessions(Some("产品周会"), None, 10).unwrap();
    assert_eq!(by_title.sessions.len(), 1);
    assert_eq!(by_title.sessions[0].id, "s-b");

    // Search by transcript content.
    let by_text = storage.search_sessions(Some("Tauri"), None, 10).unwrap();
    assert_eq!(by_text.sessions.len(), 1);
    assert_eq!(by_text.sessions[0].id, "s-a");
    assert_eq!(by_text.sessions[0].title, "架构评审会议");
}

#[test]
fn session_notes_crud_export_and_cascade() {
    let dir = TempDir::new().unwrap();
    let out = TempDir::new().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();

    create_session_titled(&storage, "s-note", "AI 整理测试");
    open_epoch(&storage, "s-note", 0);
    commit_segment(&storage, "s-note", "seg-1", 0, 2000, "这是一段测试语音。");

    let saved = storage
        .save_note(localscribe_protocol::SaveNoteRequest {
            note_id: "note-1".into(),
            session_id: "s-note".into(),
            template: localscribe_protocol::AiNoteTemplate::TechVideo,
            provider_id: "deepseek".into(),
            model: "deepseek-chat".into(),
            title: "技术笔记".into(),
            summary: "核心摘要".into(),
            markdown: "# 技术笔记\n\n- 要点一 [00:00]\n".into(),
            structured: Some(localscribe_protocol::NoteStructuredMeta {
                scene: Some("技术视频".into()),
                tags: vec!["Rust".into(), "AI".into()],
                highlights: vec!["支持流式生成".into()],
                action_items: vec![localscribe_protocol::NoteActionItem {
                    text: "验证导出".into(),
                    owner: None,
                    done: false,
                    timestamp_ms: Some(0),
                }],
                terms: vec![],
            }),
            custom_instruction: None,
            source_last_seq: 3,
        })
        .unwrap();
    assert_eq!(saved.note_id, "note-1");
    assert_eq!(saved.structured.as_ref().unwrap().tags, vec!["Rust", "AI"]);

    let listed = storage.list_notes("s-note").unwrap();
    assert_eq!(listed.len(), 1);

    let updated = storage
        .update_note(localscribe_protocol::UpdateNoteRequest {
            note_id: "note-1".into(),
            title: Some("技术笔记（修订）".into()),
            summary: None,
            markdown: "# 技术笔记（修订）\n\n- [x] 验证导出\n".into(),
            structured: None,
        })
        .unwrap();
    assert_eq!(updated.title, "技术笔记（修订）");
    assert!(updated.markdown.contains("[x] 验证导出"));

    let md_path = out.path().join("note.md");
    let receipt = storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-1".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap();
    assert_eq!(receipt.format, ExportFormat::Markdown);
    assert!(fs::read_to_string(&md_path).unwrap().contains("技术笔记（修订）"));

    // Finish and delete session -> note cascades cleanly.
    storage
        .write(WriteOp::FinishSession {
            op_id: "fin-note".into(),
            session_id: "s-note".into(),
            epoch: Some(1),
            end_ms: 2000,
            status: SessionStatus::Completed,
            end_reason: "stop".into(),
        })
        .unwrap();
    storage
        .write(WriteOp::DeleteSession {
            op_id: "del-note".into(),
            session_id: "s-note".into(),
            expected_last_seq: None,
        })
        .unwrap();
    expect_err_code(storage.delete_note("note-1"), ErrorCode::NotFound);
}

#[test]
fn import_video_session_and_asset_note_export() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();

    let imported = storage
        .import_video_session(localscribe_protocol::ImportVideoSessionRequest {
            session_id: "vid-1".into(),
            title: "Rust Async 讲解".into(),
            source_url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ".into(),
            source_platform: "youtube".into(),
            model_id: "video_subtitles".into(),
            model_version: "yt-dlp".into(),
            precision: Precision::Int8,
            backend: InferenceBackend::Cpu,
            segments: vec![
                localscribe_protocol::ImportedSegmentInput {
                    start_ms: 0,
                    end_ms: 5000,
                    text: "第一段字幕".into(),
                },
                localscribe_protocol::ImportedSegmentInput {
                    start_ms: 5000,
                    end_ms: 12000,
                    text: "第二段字幕".into(),
                },
            ],
        })
        .unwrap();
    assert_eq!(imported.segment_count, 2);
    assert_eq!(imported.source_platform.as_deref(), Some("youtube"));
    assert_eq!(
        imported.source_url.as_deref(),
        Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ")
    );

    // Place a fake local image asset and export a note referencing it.
    let asset_dir = dir.path().join("assets").join("vid-1");
    fs::create_dir_all(&asset_dir).unwrap();
    fs::write(asset_dir.join("frame_5000.jpg"), b"fake-jpeg-bytes").unwrap();

    storage
        .save_note(localscribe_protocol::SaveNoteRequest {
            note_id: "note-vid-1".into(),
            session_id: "vid-1".into(),
            template: localscribe_protocol::AiNoteTemplate::TechVideo,
            provider_id: "deepseek".into(),
            model: "deepseek-chat".into(),
            title: "Rust Async 笔记".into(),
            summary: "摘要".into(),
            markdown: "# Rust Async\n\n![关键画面](localscribe-asset://vid-1/frame_5000.jpg)\n".into(),
            structured: None,
            custom_instruction: None,
            source_last_seq: imported.last_seq,
        })
        .unwrap();

    let md_path = out.path().join("rust-async.md");
    storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-vid-1".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap();
    let exported = fs::read_to_string(&md_path).unwrap();
    assert!(exported.contains("./rust-async_assets/frame_5000.jpg"));
    assert!(out
        .path()
        .join("rust-async_assets")
        .join("frame_5000.jpg")
        .is_file());
}

#[test]
fn export_note_encodes_asset_links_and_rejects_missing_assets() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();
    create_session(&storage, "s-enc");

    let asset_dir = dir.path().join("assets").join("s-enc");
    fs::create_dir_all(&asset_dir).unwrap();
    fs::write(asset_dir.join("frame#1.jpg"), b"jpeg").unwrap();

    let save_note = |note_id: &str, markdown: &str| {
        storage
            .save_note(localscribe_protocol::SaveNoteRequest {
                note_id: note_id.into(),
                session_id: "s-enc".into(),
                template: localscribe_protocol::AiNoteTemplate::TechVideo,
                provider_id: "deepseek".into(),
                model: "deepseek-chat".into(),
                title: "编码测试".into(),
                summary: "摘要".into(),
                markdown: markdown.into(),
                structured: None,
                custom_instruction: None,
                source_last_seq: 1,
            })
            .unwrap();
    };
    save_note(
        "note-enc",
        "# 导出\n\n![图](localscribe-asset://s-enc/frame#1.jpg)\n",
    );

    let md_path = out.path().join("my note #1.md");
    storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-enc".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap();
    let exported = fs::read_to_string(&md_path).unwrap();
    assert!(
        exported.contains("./my%20note%20%231_assets/frame%231.jpg"),
        "unexpected exported markdown: {exported}"
    );
    assert!(out
        .path()
        .join("my note #1_assets")
        .join("frame#1.jpg")
        .is_file());

    save_note(
        "note-missing",
        "# 缺失\n\n![图](localscribe-asset://s-enc/missing.jpg)\n",
    );
    let missing_path = out.path().join("missing.md");
    let err = storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-missing".into(),
            target_path: missing_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StorageIoFailed);
    assert_eq!(err.stage, localscribe_protocol::Stage::Export);
    assert!(err.message.contains("missing.jpg"), "message: {}", err.message);
    assert!(!missing_path.exists());
}

#[test]
fn export_note_keeps_distinct_files_for_same_named_images() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();
    create_session(&storage, "sess-a");
    create_session(&storage, "sess-b");

    for (session, bytes) in [
        ("sess-a", b"bytes-from-a".as_slice()),
        ("sess-b", b"bytes-from-b".as_slice()),
    ] {
        let asset_dir = dir.path().join("assets").join(session);
        fs::create_dir_all(&asset_dir).unwrap();
        fs::write(asset_dir.join("frame_1000.jpg"), bytes).unwrap();
    }

    storage
        .save_note(localscribe_protocol::SaveNoteRequest {
            note_id: "note-dup-name".into(),
            session_id: "sess-a".into(),
            template: localscribe_protocol::AiNoteTemplate::TechVideo,
            provider_id: "deepseek".into(),
            model: "deepseek-chat".into(),
            title: "同名图片".into(),
            summary: "摘要".into(),
            markdown: "# 同名图片\n\n![A](localscribe-asset://sess-a/frame_1000.jpg)\n\n![B](localscribe-asset://sess-b/frame_1000.jpg)\n".into(),
            structured: None,
            custom_instruction: None,
            source_last_seq: 1,
        })
        .unwrap();

    let md_path = out.path().join("note.md");
    storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-dup-name".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap();

    let exported = fs::read_to_string(&md_path).unwrap();
    let line_a = exported.lines().find(|l| l.contains("![A]")).unwrap();
    let line_b = exported.lines().find(|l| l.contains("![B]")).unwrap();
    assert!(
        line_a.contains("(./note_assets/frame_1000.jpg)"),
        "unexpected line A: {line_a}"
    );
    assert!(
        line_b.contains("(./note_assets/frame_1000_2.jpg)"),
        "unexpected line B: {line_b}"
    );
    let asset_dir = out.path().join("note_assets");
    assert_eq!(fs::read_dir(&asset_dir).unwrap().count(), 2);
    assert_eq!(
        fs::read(asset_dir.join("frame_1000.jpg")).unwrap(),
        b"bytes-from-a"
    );
    assert_eq!(
        fs::read(asset_dir.join("frame_1000_2.jpg")).unwrap(),
        b"bytes-from-b"
    );
}

#[test]
fn export_note_never_overwrites_existing_asset_dir() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();
    create_session(&storage, "s-ov");

    let asset_dir = dir.path().join("assets").join("s-ov");
    fs::create_dir_all(&asset_dir).unwrap();
    fs::write(asset_dir.join("frame_1000.jpg"), b"new-bytes").unwrap();

    let old_assets = out.path().join("note_assets");
    fs::create_dir_all(&old_assets).unwrap();
    fs::write(old_assets.join("frame_1000.jpg"), b"old-bytes").unwrap();

    storage
        .save_note(localscribe_protocol::SaveNoteRequest {
            note_id: "note-ov".into(),
            session_id: "s-ov".into(),
            template: localscribe_protocol::AiNoteTemplate::TechVideo,
            provider_id: "deepseek".into(),
            model: "deepseek-chat".into(),
            title: "覆盖测试".into(),
            summary: "摘要".into(),
            markdown: "# 覆盖\n\n![图](localscribe-asset://s-ov/frame_1000.jpg)\n".into(),
            structured: None,
            custom_instruction: None,
            source_last_seq: 1,
        })
        .unwrap();

    let md_path = out.path().join("note.md");
    storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-ov".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: false,
        })
        .unwrap();

    let exported = fs::read_to_string(&md_path).unwrap();
    assert!(
        exported.contains("./note_assets_2/frame_1000.jpg"),
        "unexpected exported markdown: {exported}"
    );
    assert_eq!(
        fs::read(old_assets.join("frame_1000.jpg")).unwrap(),
        b"old-bytes"
    );
    assert_eq!(
        fs::read(out.path().join("note_assets_2").join("frame_1000.jpg")).unwrap(),
        b"new-bytes"
    );
}

#[test]
fn export_note_validates_all_assets_before_touching_disk() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let storage = SqliteStorage::open(dir.path()).unwrap();
    create_session(&storage, "s-val");

    let asset_dir = dir.path().join("assets").join("s-val");
    fs::create_dir_all(&asset_dir).unwrap();
    fs::write(asset_dir.join("frame_1.jpg"), b"first").unwrap();

    let old_assets = out.path().join("note_assets");
    fs::create_dir_all(&old_assets).unwrap();
    fs::write(old_assets.join("frame_1000.jpg"), b"old-bytes").unwrap();

    storage
        .save_note(localscribe_protocol::SaveNoteRequest {
            note_id: "note-val".into(),
            session_id: "s-val".into(),
            template: localscribe_protocol::AiNoteTemplate::TechVideo,
            provider_id: "deepseek".into(),
            model: "deepseek-chat".into(),
            title: "校验测试".into(),
            summary: "摘要".into(),
            markdown: "# 校验\n\n![一](localscribe-asset://s-val/frame_1.jpg)\n\n![二](localscribe-asset://s-val/frame_2.jpg)\n".into(),
            structured: None,
            custom_instruction: None,
            source_last_seq: 1,
        })
        .unwrap();

    let md_path = out.path().join("note.md");
    let err = storage
        .export_note(&localscribe_protocol::ExportNoteRequest {
            note_id: "note-val".into(),
            target_path: md_path.clone(),
            overwrite_confirmed: true,
        })
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StorageIoFailed);
    assert_eq!(err.stage, localscribe_protocol::Stage::Export);
    assert!(err.message.contains("frame_2.jpg"), "message: {}", err.message);
    assert_eq!(
        fs::read(old_assets.join("frame_1000.jpg")).unwrap(),
        b"old-bytes"
    );
    assert!(!out.path().join("note_assets_2").exists());
    assert!(!md_path.exists());
}

#[test]
fn snapshot_and_export_preview_use_historical_text_as_of_seq() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open_storage(&dir);
    create_session(&storage, "s-preview");
    assert_eq!(open_epoch(&storage, "s-preview", 1000), 2);
    assert_eq!(commit_segment(&storage, "s-preview", "seg-1", 1000, 2000, "原始文本"), 3);
    let edit = storage
        .edit_segment(&EditSegmentRequest {
            session_id: "s-preview".into(),
            segment_id: "seg-1".into(),
            base_rev: 1,
            expected_selection_seq: 3,
            text: "修改后文本".into(),
            op_id: "preview-edit".into(),
        })
        .unwrap();
    assert!(matches!(edit, EditSegmentOutcome::Updated { .. }));

    let before_first = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-preview".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(2),
        })
        .unwrap();
    assert!(before_first.session.preview_text.is_none());

    let before = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-preview".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: Some(3),
        })
        .unwrap();
    assert_eq!(before.session.preview_text.as_deref(), Some("原始文本"));

    let after = storage
        .snapshot(&SnapshotQuery {
            session_id: "s-preview".into(),
            before_cursor: None,
            limit: 10,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(after.session.preview_text.as_deref(), Some("修改后文本"));

    let (content, last_seq, _) = storage
        .render_export("s-preview", ExportFormat::Json, Some(3))
        .unwrap();
    assert_eq!(last_seq, 3);
    let historical: Value = serde_json::from_str(&content).unwrap();
    assert_eq!(historical["session"]["preview_text"], "原始文本");

    let (content_now, _, _) = storage
        .render_export("s-preview", ExportFormat::Json, None)
        .unwrap();
    let current: Value = serde_json::from_str(&content_now).unwrap();
    assert_eq!(current["session"]["preview_text"], "修改后文本");
}
