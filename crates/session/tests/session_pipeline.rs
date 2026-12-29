use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use localscribe_asr::{MockAsrEngine, MockVadScorer};
use localscribe_capture::MockAudioSource;
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioSource, BootstrapPayload, CommitAck, CommittedEvent, DeviceChoice,
    DeviceInfo, EditSegmentOutcome, EditSegmentRequest, ErrorCode, ExportReceipt, ExportRequest,
    InferenceBackend, ModelSet, Precision, RevisionRow, RuntimeStatus,
    SelectRevisionRequest, SessionEvent, SessionListPage, SessionRow,
    SessionState, SessionStatus, SnapshotPage, SnapshotQuery, Stage, StartSessionConfig,
    StorageHandle, VadScorer, WriteOp,
};
use localscribe_session::{SessionController, SessionDeps};
use localscribe_storage::SqliteStorage;
use parking_lot::Mutex;
use tempfile::TempDir;

const MODEL_ID: &str = "test-model";

fn tiny_manifest() -> String {
    let file = |role: &str, name: &str| {
        format!(
            "{{\"role\":\"{role}\",\"name\":\"{name}\",\"size_bytes\":4,\"sha256\":\"{}\"}}",
            "0".repeat(64)
        )
    };
    let files = [file("encoder", "enc.onnx"), file("decoder", "dec.onnx"), file("tokens", "tokens.txt")].join(",");
    let variant = |precision: &str| {
        format!(
            "{{\"precision\":\"{precision}\",\"recommended\":true,\"total_bytes\":12,\"files\":[{files}]}}"
        )
    };
    format!(
        "{{\"models\":[{{\"id\":\"{MODEL_ID}\",\"name\":\"Tiny\",\"version\":\"v1\",\"languages\":[\"zh\"],\"sample_rate\":16000,\"license\":\"MIT\",\"description\":\"tiny\",\"mirrors\":{{\"official\":\"https://example.invalid/a\",\"hf_mirror\":\"https://example.invalid/b\"}},\"variants\":{{\"int8\":{},\"fp32\":{}}}}}]}}",
        variant("int8"),
        variant("fp32")
    )
}

fn write_tiny_models(root: &Path) -> (ModelService, PathBuf) {
    let models_dir = root.join("models");
    let dir = models_dir.join(MODEL_ID).join("v1").join("int8");
    fs::create_dir_all(&dir).unwrap();
    for name in ["enc.onnx", "dec.onnx", "tokens.txt"] {
        fs::write(dir.join(name), b"xxxx").unwrap();
    }
    let vad_path = root.join("vad.onnx");
    fs::write(&vad_path, b"vad").unwrap();
    let service =
        ModelService::with_manifest_json(models_dir, vad_path.clone(), &tiny_manifest(), None)
            .unwrap();
    (service, vad_path)
}

fn ok_runtime() -> RuntimeStatus {
    RuntimeStatus {
        ready: true,
        runtime_dir: String::new(),
        sherpa_version: Some("mock".into()),
        ort_version: Some("mock".into()),
        expected_sherpa_version: "mock".into(),
        expected_ort_version: "mock".into(),
        backend: InferenceBackend::Mock,
        files: Vec::new(),
        error: None,
    }
}

fn devices() -> Vec<DeviceInfo> {
    vec![DeviceInfo {
        id: "mock-endpoint".into(),
        name: "Mock Render Endpoint".into(),
        is_default: true,
        sample_rate: Some(48_000),
        channels: Some(2),
    }]
}

fn speech_source(packets: usize) -> MockAudioSource {
    let mut source = MockAudioSource::with_default_endpoint();
    for _ in 0..packets {
        source.push_packet(960, 0.5);
    }
    source
}

struct Harness {
    _tmp: TempDir,
    controller: SessionController,
    client_id: String,
}

struct Setup {
    sources: Vec<MockAudioSource>,
    asr: Arc<dyn Fn() -> MockAsrEngine + Send + Sync>,
    prep_delay: Duration,
    storage_fail_commit: Arc<AtomicBool>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            asr: Arc::new(|| MockAsrEngine::new().finish_result(Some("最终文本".into()))),
            prep_delay: Duration::ZERO,
            storage_fail_commit: Arc::new(AtomicBool::new(false)),
        }
    }
}

struct FlakyStorage {
    inner: Arc<SqliteStorage>,
    fail_commit: Arc<AtomicBool>,
}

impl StorageHandle for FlakyStorage {
    fn write(&self, op: WriteOp) -> AppResult<CommitAck> {
        if self.fail_commit.load(Ordering::SeqCst)
            && matches!(op, WriteOp::CommitLiveSegment { .. })
        {
            return Err(AppError::new(
                ErrorCode::StorageIoFailed,
                Stage::Storage,
                "injected commit failure",
            ));
        }
        self.inner.write(op)
    }
    fn list_sessions(&self, cursor: Option<&str>, limit: u16) -> AppResult<SessionListPage> {
        self.inner.list_sessions(cursor, limit)
    }
    fn get_session(&self, session_id: &str) -> AppResult<SessionRow> {
        self.inner.get_session(session_id)
    }
    fn snapshot(&self, query: &SnapshotQuery) -> AppResult<SnapshotPage> {
        self.inner.snapshot(query)
    }
    fn changes(&self, session_id: &str, after_seq: u64, limit: u16) -> AppResult<Vec<CommittedEvent>> {
        self.inner.changes(session_id, after_seq, limit)
    }
    fn list_revisions(&self, session_id: &str, segment_id: &str) -> AppResult<Vec<RevisionRow>> {
        self.inner.list_revisions(session_id, segment_id)
    }
    fn edit_segment(&self, req: &EditSegmentRequest) -> AppResult<EditSegmentOutcome> {
        self.inner.edit_segment(req)
    }
    fn select_revision(&self, req: &SelectRevisionRequest) -> AppResult<EditSegmentOutcome> {
        self.inner.select_revision(req)
    }
    fn export(&self, req: &ExportRequest) -> AppResult<ExportReceipt> {
        self.inner.export(req)
    }
    fn recover_interrupted(&self) -> AppResult<Vec<String>> {
        self.inner.recover_interrupted()
    }
}

fn harness(setup: Setup) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let (models, _vad) = write_tiny_models(tmp.path());
    let storage = Arc::new(SqliteStorage::open(&tmp.path().join("data")).unwrap());
    let sources = Arc::new(Mutex::new(VecDeque::from(setup.sources)));
    let asr_fn = setup.asr;
    let prep_delay = setup.prep_delay;
    let deps = SessionDeps {
        storage: Arc::new(FlakyStorage {
            inner: storage.clone(),
            fail_commit: setup.storage_fail_commit,
        }),
        models: Arc::new(models),
        runtime_status: Arc::new(ok_runtime),
        list_devices: Arc::new(|| Ok(devices())),
        open_audio_source: Arc::new(move |_choice| {
            let source = sources.lock().pop_front().unwrap_or_else(|| speech_source(0));
            Ok(Box::new(source) as Box<dyn AudioSource>)
        }),
        create_vad: Arc::new(|_set: &ModelSet| {
            Ok(Box::new(MockVadScorer::from_energy_threshold(0.05)) as Box<dyn VadScorer + Send>)
        }),
        create_asr: Arc::new(move |_set: &ModelSet, _threads: u16| {
            if !prep_delay.is_zero() {
                thread::sleep(prep_delay);
            }
            let asr = asr_fn();
            Ok((
                Box::new(asr) as Box<dyn localscribe_protocol::StreamingAsrEngine + Send>,
                InferenceBackend::Mock,
            ))
        }),
    };
    let controller = SessionController::new(deps).unwrap();
    let bootstrap: BootstrapPayload = controller.bootstrap().unwrap();
    Harness {
        _tmp: tmp,
        controller,
        client_id: bootstrap.client_id,
    }
}

impl Harness {
    fn start(&self) -> localscribe_protocol::OpReceipt {
        self.start_with_silence_timeout(localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS)
    }

    fn start_with_silence_timeout(&self, silence_timeout_ms: u64) -> localscribe_protocol::OpReceipt {
        self.controller
            .start_session(
                &self.client_id,
                "req-start",
                StartSessionConfig {
                    device: DeviceChoice::DefaultMultimedia,
                    model_id: MODEL_ID.into(),
                    precision: Precision::Int8,
                    asr_threads: 2,
                    playback_speed_x100: 100,
                    silence_timeout_ms,
                    title: Some("测试".into()),
                },
            )
            .unwrap()
    }

    fn wait_state(&self, target: SessionState, timeout: Duration) -> localscribe_protocol::StatusPayload {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.controller.get_status().unwrap();
            if status.state == target {
                return status;
            }
            assert!(Instant::now() < deadline, "timeout waiting for {target:?}, got {:?}", status.state);
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_saved(&self, n: u64, timeout: Duration) -> localscribe_protocol::StatusPayload {
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.controller.get_status().unwrap();
            if status.metrics.as_ref().map(|m| m.saved_segments).unwrap_or(0) >= n {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "timeout waiting for saved>={n}, got {}",
                status.metrics.as_ref().map(|m| m.saved_segments).unwrap_or(0)
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn lifecycle_pause_resume_preserves_timeline_and_segments() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20), speech_source(20)];
    setup.asr = Arc::new(|| {
        MockAsrEngine::new()
            .push_result(Some("部分".into()))
            .finish_result(Some("最终文本".into()))
    });
    let h = harness(setup);
    let sub = h.controller.subscribe(&h.client_id, None).unwrap();
    let started = h.start();
    assert_eq!(started.state, SessionState::Loading);
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_saved(1, Duration::from_secs(5));
    h.controller
        .pause_session(&h.client_id, "req-pause", &sid, g)
        .unwrap();
    let paused = h.wait_state(SessionState::Paused, Duration::from_secs(5));
    let active = paused.active.expect("paused session remains active");
    assert_eq!(active.epoch, 1);

    h.controller
        .resume_session(&h.client_id, "req-resume", &sid, g, None)
        .unwrap();
    h.wait_saved(2, Duration::from_secs(5));
    h.controller
        .stop_session(&h.client_id, "req-stop", &sid, g)
        .unwrap();
    let summary = h.controller.wait_until_stopped(&sid, 5000).unwrap();
    assert_eq!(summary.saved_count, 2);
    assert_eq!(summary.generation, g);

    let page = h
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: sid.clone(),
            before_cursor: None,
            limit: 100,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(page.session.status, SessionStatus::Completed);
    assert_eq!(page.segments.len(), 2);
    assert_ne!(page.segments[0].segment_id, page.segments[1].segment_id);
    assert_eq!(page.segments.iter().filter(|s| s.epoch == 1).count(), 1);
    assert_eq!(page.segments.iter().filter(|s| s.epoch == 2).count(), 1);
    let epoch2 = page
        .segments
        .iter()
        .find(|s| s.epoch == 2)
        .unwrap();
    let seg1 = page.segments.iter().find(|s| s.epoch == 1).unwrap();
    assert!(epoch2.start_ms >= seg1.end_ms || epoch2.start_ms > 0);
    assert!(page.segments.iter().all(|s| !s.text.is_empty()));
    assert_eq!(h.controller.get_status().unwrap().state, SessionState::Idle);

    let mut saw_partial = false;
    let mut durable_segments = 0usize;
    let mut saw_paused = false;
    let mut saw_stopped = false;
    while let Ok(ev) = sub.receiver.try_recv() {
        match ev {
            SessionEvent::Partial(p) => {
                assert!(!p.text.is_empty());
                saw_partial = true;
            }
            SessionEvent::Durable(c)
                if matches!(
                    c.data,
                    localscribe_protocol::DurableEvent::Committed { .. }
                ) =>
            {
                durable_segments += 1;
            }
            SessionEvent::State { state: SessionState::Paused, .. } => saw_paused = true,
            SessionEvent::Stopped(s) => {
                assert_eq!(s.saved_count, 2);
                saw_stopped = true;
            }
            _ => {}
        }
    }
    assert!(saw_partial, "expected a partial caption before commit");
    assert_eq!(durable_segments, 2);
    assert!(saw_paused);
    assert!(saw_stopped);
}

#[test]
fn stop_during_loading_cancels_to_idle() {
    let mut setup = Setup::default();
    setup.prep_delay = Duration::from_millis(400);
    let h = harness(setup);
    let started = h.start();
    assert_eq!(started.state, SessionState::Loading);
    let stop = h
        .controller
        .stop_session(&h.client_id, "req-stop", &started.session_id, started.generation)
        .unwrap();
    assert_eq!(stop.state, SessionState::Stopping);
    let summary = h.controller.wait_until_stopped(&started.session_id, 5000).unwrap();
    assert_eq!(summary.saved_count, 0);
    assert_eq!(h.controller.get_status().unwrap().state, SessionState::Idle);
    assert!(h.controller.list_sessions(None, 20).unwrap().sessions.is_empty());
}

#[test]
fn repeated_stop_is_idempotent_and_commits_once() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20)];
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_saved(1, Duration::from_secs(5));
    let r1 = h
        .controller
        .stop_session(&h.client_id, "req-stop-1", &sid, g)
        .unwrap();
    let r2 = h
        .controller
        .stop_session(&h.client_id, "req-stop-2", &sid, g)
        .unwrap();
    assert_eq!(r1.state, r2.state);
    let summary = h.controller.wait_until_stopped(&sid, 5000).unwrap();
    assert_eq!(summary.saved_count, 1);
    let page = h
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: sid.clone(),
            before_cursor: None,
            limit: 50,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(page.segments.len(), 1);
    assert_eq!(page.session.status, SessionStatus::Completed);
    let r3 = h
        .controller
        .stop_session(&h.client_id, "req-stop-3", &sid, g)
        .unwrap();
    assert_eq!(r3.state, SessionState::Idle);
}

#[test]
fn agent_and_gui_clients_can_alternate_control() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(10)];
    let h = harness(setup);
    let old_client = h.client_id.clone();
    let new_client = h.controller.bootstrap().unwrap().client_id;

    let started = h
        .controller
        .start_session_agent(
            "agent-start",
            StartSessionConfig {
                device: DeviceChoice::DefaultMultimedia,
                model_id: MODEL_ID.into(),
                precision: Precision::Int8,
                asr_threads: 1,
                playback_speed_x100: 100,
                silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
                title: None,
            },
        )
        .unwrap();
    h.wait_state(SessionState::Live, Duration::from_secs(5));

    let stale = h
        .controller
        .pause_session(&old_client, "req-old", &started.session_id, started.generation)
        .unwrap_err();
    assert_eq!(stale.code, ErrorCode::StaleClient);

    h.controller
        .pause_session_agent("agent-pause", &started.session_id, started.generation)
        .unwrap();
    h.wait_state(SessionState::Paused, Duration::from_secs(5));

    h.controller
        .resume_session(
            &new_client,
            "gui-resume",
            &started.session_id,
            started.generation,
            None,
        )
        .unwrap();
    h.wait_state(SessionState::Live, Duration::from_secs(5));

    h.controller
        .stop_session_agent("agent-stop", &started.session_id, started.generation)
        .unwrap();
    let summary = h
        .controller
        .wait_until_stopped(&started.session_id, 5000)
        .unwrap();
    assert_eq!(summary.session_id, started.session_id);
    assert_eq!(summary.unsaved_count, 0);
}

#[test]
fn stale_client_and_generation_are_rejected() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(10)];
    let h = harness(setup);
    let err = h
        .controller
        .start_session(
            "stale-client",
            "req",
            StartSessionConfig {
                device: DeviceChoice::DefaultMultimedia,
                model_id: MODEL_ID.into(),
                precision: Precision::Int8,
                asr_threads: 1,
                playback_speed_x100: 100,
                silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
                title: None,
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleClient);
    assert_eq!(h.controller.bootstrap().unwrap().client_id != h.client_id, true);
    let old_start = h
        .controller
        .start_session(
            &h.client_id,
            "req-old",
            StartSessionConfig {
                device: DeviceChoice::DefaultMultimedia,
                model_id: MODEL_ID.into(),
                precision: Precision::Int8,
                asr_threads: 1,
                playback_speed_x100: 100,
                silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
                title: None,
            },
        )
        .unwrap_err();
    assert_eq!(old_start.code, ErrorCode::StaleClient);

    let new_client = h.controller.bootstrap().unwrap().client_id;
    let started = h
        .controller
        .start_session(
            &new_client,
            "req-new",
            StartSessionConfig {
                device: DeviceChoice::DefaultMultimedia,
                model_id: MODEL_ID.into(),
                precision: Precision::Int8,
                asr_threads: 1,
                playback_speed_x100: 100,
                silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
                title: None,
            },
        )
        .unwrap();
    h.wait_state(SessionState::Live, Duration::from_secs(5));
    let wrong_gen = h
        .controller
        .pause_session(&new_client, "req-p", &started.session_id, started.generation + 1)
        .unwrap_err();
    assert_eq!(wrong_gen.code, ErrorCode::StaleGeneration);
    let wrong_sid = h
        .controller
        .pause_session(&new_client, "req-p2", "other-session", started.generation)
        .unwrap_err();
    assert_eq!(wrong_sid.code, ErrorCode::InvalidState);
    h.controller
        .stop_session(&new_client, "req-s", &started.session_id, started.generation)
        .unwrap();
    h.controller.wait_until_stopped(&started.session_id, 5000).unwrap();
}

#[test]
fn slow_asr_backpressure_drops_audio_and_records_gaps() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(400)];
    setup.asr = Arc::new(|| MockAsrEngine::new().with_delay(Duration::from_millis(80)).finish_result(Some("慢速".into())));
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    h.wait_state(SessionState::Live, Duration::from_secs(5));
    thread::sleep(Duration::from_millis(250));
    let status = h.controller.get_status().unwrap();
    assert!(status.metrics.map(|m| m.pcm_queue_ms).unwrap_or(0) <= 500);
    let summary = h
        .controller
        .shutdown_gracefully(15000)
        .unwrap()
        .expect("active session should produce a stopped summary");
    assert!(summary.gap_count > 0, "expected gaps under slow ASR, got {summary:?}");
    assert_eq!(h.controller.get_status().unwrap().state, SessionState::Idle);
    let page = h
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: sid,
            before_cursor: None,
            limit: 50,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(page.session.status, SessionStatus::Completed);
    assert!(page.segments.len() <= 1);
}

#[test]
fn storage_failure_keeps_unsaved_export_discard_and_retry() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20), speech_source(20)];
    setup.storage_fail_commit.store(true, Ordering::SeqCst);
    let fail = setup.storage_fail_commit.clone();
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_state(SessionState::Error, Duration::from_secs(5));
    let status = h.controller.get_status().unwrap();
    assert_eq!(status.unsaved_count, 1);
    h.controller
        .stop_session(&h.client_id, "req-stop", &sid, g)
        .unwrap();
    let stop = h.controller.wait_until_stopped(&sid, 5000);
    assert!(stop.is_err(), "unsaved segments must surface as an error");

    let retry_err = h.controller.retry_save().unwrap_err();
    assert_eq!(retry_err.code, ErrorCode::StorageIoFailed);
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 1);

    let target = h._tmp.path().join("unsaved.md");
    let receipt = h.controller.export_unsaved(target.clone(), false).unwrap();
    assert_eq!(receipt.segment_count, 1);
    let body = fs::read_to_string(&target).unwrap();
    assert!(body.contains("最终文本"));
    let exists = h.controller.export_unsaved(target.clone(), false).unwrap_err();
    assert_eq!(exists.code, ErrorCode::ExportTargetExists);
    h.controller.export_unsaved(target.clone(), true).unwrap();
    assert_eq!(h.controller.discard_unsaved().unwrap(), 1);
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 0);

    let second = h.start();
    let sid2 = second.session_id.clone();
    let g2 = second.generation;
    h.wait_state(SessionState::Error, Duration::from_secs(5));
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 1);
    fail.store(false, Ordering::SeqCst);
    assert_eq!(h.controller.retry_save().unwrap(), 1);
    let page = h
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: sid2.clone(),
            before_cursor: None,
            limit: 50,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(page.segments.len(), 1);
    assert_eq!(page.segments[0].text, "最终文本");
    h.controller
        .stop_session(&h.client_id, "req-stop2", &sid2, g2)
        .unwrap();
    let summary = h.controller.wait_until_stopped(&sid2, 5000).unwrap();
    assert_eq!(summary.saved_count, 1);
    assert_eq!(summary.unsaved_count, 0);
}

#[test]
fn discard_clears_unsaved_count_for_repeated_agent_stop_summary() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20)];
    setup.storage_fail_commit.store(true, Ordering::SeqCst);
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_state(SessionState::Error, Duration::from_secs(5));
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 1);

    h.controller
        .stop_session_agent("agent-stop-1", &sid, g)
        .unwrap();
    assert!(h.controller.wait_until_stopped(&sid, 5000).is_err());

    assert_eq!(h.controller.discard_unsaved().unwrap(), 1);
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 0);

    h.controller
        .stop_session_agent("agent-stop-2", &sid, g)
        .unwrap();
    let summary = h.controller.wait_until_stopped(&sid, 5000).unwrap();
    assert_eq!(summary.unsaved_count, 0);
}

#[test]
fn delete_clears_unsaved_segments_and_unblocks_new_recordings() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20)];
    setup.storage_fail_commit.store(true, Ordering::SeqCst);
    let fail = setup.storage_fail_commit.clone();
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_state(SessionState::Error, Duration::from_secs(5));
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 1);
    let _ = h.controller.stop_session(&h.client_id, "req-stop", &sid, g);
    assert!(h.controller.wait_until_stopped(&sid, 5000).is_err());

    let row = h.controller.get_session(&sid).unwrap();
    h.controller.delete_session(&sid, Some(row.last_seq)).unwrap();
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 0);
    assert_eq!(h.controller.get_session(&sid).unwrap_err().code, ErrorCode::NotFound);

    fail.store(false, Ordering::SeqCst);
    let second = h.start();
    h.wait_state(SessionState::Live, Duration::from_secs(5));
    h.controller
        .stop_session(&h.client_id, "req-stop2", &second.session_id, second.generation)
        .unwrap();
    let summary = h.controller.wait_until_stopped(&second.session_id, 5000).unwrap();
    assert_eq!(summary.unsaved_count, 0);
}

#[test]
fn delete_rejects_active_and_broadcasts_session_deleted() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20)];
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    let err = h.controller.delete_session(&sid, None).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidState);
    let sub = h.controller.subscribe(&h.client_id, Some(&sid)).unwrap();
    h.wait_saved(1, Duration::from_secs(5));
    h.controller
        .stop_session(&h.client_id, "req-stop", &sid, g)
        .unwrap();
    h.controller.wait_until_stopped(&sid, 5000).unwrap();
    let row = h.controller.get_session(&sid).unwrap();
    h.controller.delete_session(&sid, Some(row.last_seq)).unwrap();
    assert_eq!(h.controller.get_session(&sid).unwrap_err().code, ErrorCode::NotFound);
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut deleted = false;
    while Instant::now() < deadline {
        match sub.receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(SessionEvent::SessionDeleted { session_id }) if session_id == sid => {
                deleted = true;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    assert!(deleted, "expected SessionDeleted event");
}

#[test]
fn silence_timeout_auto_stops_after_zero_packet_heartbeats() {
    let mut src = MockAudioSource::with_default_endpoint();
    src.push_heartbeat(Some(1_000 * 10_000))
        .push_heartbeat(Some(5_000 * 10_000))
        .push_heartbeat(Some(12_000 * 10_000));
    let mut setup = Setup::default();
    setup.sources = vec![src];
    let h = harness(setup);
    let sub = h.controller.subscribe(&h.client_id, None).unwrap();
    let started = h.start_with_silence_timeout(10_000);
    h.wait_state(SessionState::Idle, Duration::from_secs(5));

    let mut stopped_summary = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match sub.receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(SessionEvent::Stopped(summary)) if summary.session_id == started.session_id => {
                stopped_summary = Some(summary);
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let summary = stopped_summary.expect("expected Stopped event on silence timeout");
    assert_eq!(summary.saved_count, 0);
    assert_eq!(summary.end_reason.as_deref(), Some("silence_timeout"));
}

#[test]
fn silence_timeout_resets_on_speech_then_auto_stops_and_saves_segments() {
    // 48kHz, 960 frames = 20ms per packet.
    // 25 packets of speech (500ms), then silent packets + heartbeat 6s after speech.
    let mut src = MockAudioSource::with_default_endpoint();
    for _ in 0..25 {
        src.push_packet(960, 0.5);
    }
    for _ in 0..50 {
        src.push_silent(960);
    }
    src.push_heartbeat(Some(7_000 * 10_000));
    let mut setup = Setup::default();
    setup.sources = vec![src];
    let h = harness(setup);
    let sub = h.controller.subscribe(&h.client_id, None).unwrap();
    let started = h.start_with_silence_timeout(5_000);
    h.wait_state(SessionState::Idle, Duration::from_secs(5));

    let mut stopped_summary = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match sub.receiver.recv_timeout(Duration::from_millis(50)) {
            Ok(SessionEvent::Stopped(summary)) if summary.session_id == started.session_id => {
                stopped_summary = Some(summary);
                break;
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let summary = stopped_summary.expect("expected Stopped event after post-speech silence");
    assert_eq!(summary.saved_count, 1);
    assert_eq!(summary.end_reason.as_deref(), Some("silence_timeout"));
    let page = h
        .controller
        .get_snapshot(&SnapshotQuery {
            session_id: started.session_id,
            before_cursor: None,
            limit: 50,
            as_of_seq: None,
        })
        .unwrap();
    assert_eq!(page.session.status, SessionStatus::Completed);
    assert_eq!(page.segments.len(), 1);
}

#[test]
fn start_rejected_while_unsaved_segments_exist_until_retry_or_discard() {
    let mut setup = Setup::default();
    setup.sources = vec![speech_source(20)];
    setup.storage_fail_commit.store(true, Ordering::SeqCst);
    let fail = setup.storage_fail_commit.clone();
    let h = harness(setup);
    let started = h.start();
    let sid = started.session_id.clone();
    let g = started.generation;
    h.wait_state(SessionState::Error, Duration::from_secs(5));
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 1);
    let _ = h.controller.stop_session(&h.client_id, "req-stop", &sid, g);
    let _ = h.controller.wait_until_stopped(&sid, 5000);

    let config = || StartSessionConfig {
        device: DeviceChoice::DefaultMultimedia,
        model_id: MODEL_ID.into(),
        precision: Precision::Int8,
        asr_threads: 2,
        playback_speed_x100: 100,
        silence_timeout_ms: localscribe_protocol::DEFAULT_SILENCE_TIMEOUT_MS,
        title: Some("测试".into()),
    };
    let gui_err = h
        .controller
        .start_session(&h.client_id, "req-start-2", config())
        .unwrap_err();
    assert_eq!(gui_err.code, ErrorCode::StorageIoFailed);
    let agent_err = h
        .controller
        .start_session_agent("req-agent-2", config())
        .unwrap_err();
    assert_eq!(agent_err.code, ErrorCode::StorageIoFailed);

    fail.store(false, Ordering::SeqCst);
    assert_eq!(h.controller.retry_save().unwrap(), 1);
    assert_eq!(h.controller.get_status().unwrap().unsaved_count, 0);

    let second = h.start();
    let sid2 = second.session_id.clone();
    h.wait_state(SessionState::Live, Duration::from_secs(5));
    h.controller
        .stop_session(&h.client_id, "req-stop2", &sid2, second.generation)
        .unwrap();
    let summary = h.controller.wait_until_stopped(&sid2, 5000).unwrap();
    assert_eq!(summary.unsaved_count, 0);
}
