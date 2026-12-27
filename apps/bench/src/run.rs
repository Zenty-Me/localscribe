use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use localscribe_asr::{
    EXPECTED_ORT_VERSION, EXPECTED_SHERPA_VERSION, MockAsrEngine, MockVadScorer, NativeRuntime,
    ParaformerEngine, SileroVadScorer,
};
use localscribe_capture::WavAudioSource;
use localscribe_models::{EMBEDDED_MANIFEST_JSON, ModelService};
use localscribe_protocol::{
    AppError, AppResult, AudioSource, DurableEvent, ErrorCode, ExportFormat, ExportReceipt,
    ExportRequest, InferenceBackend, ModelManager, ModelSet, Precision, RuntimeStatus, SegmentRow,
    SessionEvent, SessionMetrics, SessionState, SnapshotQuery, Stage, StartSessionConfig,
    StoppedSummary, StreamingAsrEngine, VAD_WINDOW_SAMPLES, VadScorer,
};
use localscribe_session::{SessionController, SessionDeps};
use localscribe_storage::SqliteStorage;
use serde_json::json;

use crate::cli::{Cli, LoopbackArgs, ReplayArgs, device_choice, path_display};
use crate::commands::{MOCK_VAD_THRESHOLD, emit_json, now_nanos, open_model_service};

struct ReplayPacedSink<'a> {
    inner: &'a mut dyn localscribe_protocol::CaptureSink,
    pace_delay: Option<Duration>,
}

impl localscribe_protocol::CaptureSink for ReplayPacedSink<'_> {
    fn packet(&mut self, packet: localscribe_protocol::RawAudioPacket<'_>) {
        self.inner.packet(packet);
        if let Some(delay) = self.pace_delay {
            std::thread::sleep(delay);
        }
    }

    fn heartbeat(&mut self, now_100ns: u64, through_seq: u64) {
        self.inner.heartbeat(now_100ns, through_seq);
    }

    fn device_event(&mut self, reason: localscribe_protocol::CaptureEndReason, message: &str) {
        self.inner.device_event(reason, message);
    }
}

struct ReplayWavSource {
    inner: WavAudioSource,
    pace_delay: Option<Duration>,
    eof: Arc<AtomicBool>,
}

impl AudioSource for ReplayWavSource {
    fn open(
        &mut self,
        choice: &localscribe_protocol::DeviceChoice,
    ) -> AppResult<localscribe_protocol::OpenedEndpoint> {
        self.inner.open(choice)
    }

    fn run(
        &mut self,
        sink: &mut dyn localscribe_protocol::CaptureSink,
        stop: &localscribe_protocol::StopSignal,
    ) -> AppResult<localscribe_protocol::CaptureEndReason> {
        let mut paced = ReplayPacedSink {
            inner: sink,
            pace_delay: self.pace_delay,
        };
        let res = self.inner.run(&mut paced, stop);
        self.eof.store(true, Ordering::Release);
        res
    }
}

struct SendVad(SileroVadScorer);

// shortcut: SessionDeps requires Send containers, but the sherpa wrapper owns raw
// pointers and is only touched from the single session pipeline thread.
unsafe impl Send for SendVad {}

impl VadScorer for SendVad {
    fn score(&mut self, samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        self.0.score(samples)
    }

    fn reset(&mut self) {
        self.0.reset();
    }
}

struct SendAsr(ParaformerEngine);

// shortcut: see SendVad; single-threaded engine ownership only.
unsafe impl Send for SendAsr {}

impl StreamingAsrEngine for SendAsr {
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

#[cfg(windows)]
mod ctrlc {
    use std::sync::atomic::{AtomicBool, Ordering};

    static TRIGGERED: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn handler(_ctrl_type: u32) -> i32 {
        TRIGGERED.store(true, Ordering::SeqCst);
        1
    }

    pub fn install() {
        static INSTALLED: std::sync::Once = std::sync::Once::new();
        INSTALLED.call_once(|| unsafe {
            let _ = SetConsoleCtrlHandler(Some(handler), 1);
        });
    }

    pub fn triggered() -> bool {
        TRIGGERED.load(Ordering::SeqCst)
    }
}

#[cfg(not(windows))]
mod ctrlc {
    pub fn install() {}
    pub fn triggered() -> bool {
        false
    }
}

struct Collector {
    json: bool,
    started_at: Instant,
    first_token_at: Option<Instant>,
    committed: HashMap<String, SegmentRow>,
    stopped: Option<StoppedSummary>,
    error: Option<AppError>,
    metrics: Option<SessionMetrics>,
    raw_queue_max_ms: u64,
    pcm_queue_max_ms: u64,
    partial_active: bool,
    gap_events: u64,
    partial_count: u64,
    last_partial_segment: Option<String>,
    last_state: Option<SessionState>,
}

impl Collector {
    fn new(json: bool) -> Self {
        Self {
            json,
            started_at: Instant::now(),
            first_token_at: None,
            committed: HashMap::new(),
            stopped: None,
            error: None,
            metrics: None,
            raw_queue_max_ms: 0,
            pcm_queue_max_ms: 0,
            partial_active: false,
            gap_events: 0,
            partial_count: 0,
            last_partial_segment: None,
            last_state: None,
        }
    }

    fn observe_text(&mut self, text: &str) {
        if self.first_token_at.is_none() && !text.trim().is_empty() {
            self.first_token_at = Some(Instant::now());
        }
    }

    fn on_event(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Durable(committed) => match committed.data {
                DurableEvent::Committed { segment } => {
                    self.observe_text(&segment.text);
                    if self.json {
                        let _ = emit_json_stderr(&json!({
                            "type": "committed",
                            "session_id": committed.session_id,
                            "seq": committed.seq,
                            "segment": segment,
                        }));
                    } else {
                        if self.partial_active {
                            println!();
                            self.partial_active = false;
                        }
                        println!(
                            "[committed {}..{}ms] {}",
                            segment.start_ms, segment.end_ms, segment.text
                        );
                    }
                    self.committed.insert(segment.segment_id.clone(), segment);
                }
                DurableEvent::Gap { gap } => {
                    self.gap_events += 1;
                    if !self.json {
                        let _ = writeln!(
                            io::stderr(),
                            "[gap {}..{}ms dropped_frames={} reason={:?}]",
                            gap.start_ms,
                            gap.end_ms,
                            gap.dropped_frames,
                            gap.reason
                        );
                    }
                }
                _ => {}
            },
            SessionEvent::State {
                version,
                state,
                device_name,
                reason,
                ..
            } => {
                if self.last_state != Some(state) {
                    self.last_state = Some(state);
                    if self.json {
                        let _ = emit_json_stderr(&json!({
                            "type": "state",
                            "state": state,
                            "version": version,
                            "device_name": device_name,
                            "reason": reason,
                        }));
                    } else if state == SessionState::Error {
                        let _ = writeln!(
                            io::stderr(),
                            "[state] error version={version} reason={}",
                            reason.as_deref().unwrap_or("-")
                        );
                    }
                }
            }
            SessionEvent::Stopped(summary) => {
                self.stopped = Some(summary);
            }
            SessionEvent::Partial(partial) => {
                self.partial_count += 1;
                self.observe_text(&partial.text);
                if self.json {
                    let _ = emit_json_stderr(&json!({
                        "type": "partial",
                        "segment_id": partial.segment_id,
                        "update": partial.update,
                        "start_ms": partial.start_ms,
                        "text": partial.text,
                    }));
                } else {
                    let same = self
                        .last_partial_segment
                        .as_deref()
                        .map(|id| id == partial.segment_id)
                        .unwrap_or(false);
                    if same {
                        print!("\r\x1b[2K[partial] {}", partial.text);
                    } else {
                        if self.partial_active {
                            println!();
                        }
                        print!("[partial] {}", partial.text);
                    }
                    let _ = io::stdout().flush();
                    self.partial_active = true;
                    self.last_partial_segment = Some(partial.segment_id.clone());
                }
            }
            SessionEvent::PartialCleared { segment_id, .. } => {
                if !self.json && self.partial_active {
                    println!();
                    self.partial_active = false;
                }
                if self.json {
                    let _ = emit_json_stderr(&json!({
                        "type": "partial_cleared",
                        "segment_id": segment_id,
                    }));
                }
            }
            SessionEvent::Metrics { metrics, .. } => {
                self.raw_queue_max_ms = self.raw_queue_max_ms.max(metrics.raw_queue_ms);
                self.pcm_queue_max_ms = self.pcm_queue_max_ms.max(metrics.pcm_queue_ms);
                self.metrics = Some(metrics);
            }
            SessionEvent::Error { error, .. } => {
                if self.error.is_none() {
                    self.error = Some(error);
                }
            }
            _ => {}
        }
    }
}

fn emit_json_stderr(value: &serde_json::Value) -> AppResult<()> {
    let mut stderr = io::stderr().lock();
    serde_json::to_writer(&mut stderr, value)
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Bootstrap, format!("write stderr JSON: {e}")))?;
    writeln!(stderr)
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Bootstrap, format!("write stderr: {e}")))
}

fn wav_duration_ms(path: &Path) -> AppResult<u64> {
    let reader = hound::WavReader::open(path).map_err(|e| {
        AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Audio,
            format!("cannot open WAV {}: {e}", path_display(path)),
        )
    })?;
    let spec = reader.spec();
    if spec.sample_rate == 0 || spec.channels == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Audio,
            format!("WAV has invalid header: {}", path_display(path)),
        ));
    }
    let frames = reader.duration() as u64;
    Ok(frames.saturating_mul(1000) / spec.sample_rate as u64)
}

fn build_mock_service(
    data_dir: &Path,
    model_id: &str,
    precision: Precision,
) -> AppResult<Arc<ModelService>> {
    let models_dir = data_dir.join("mock-models");
    let mut manifest: serde_json::Value = serde_json::from_str(EMBEDDED_MANIFEST_JSON).map_err(|e| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Models,
            format!("parse embedded manifest: {e}"),
        )
    })?;
    let models = manifest
        .get_mut("models")
        .and_then(|v| v.as_array_mut())
        .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest missing models"))?;
    for model in models.iter_mut() {
        let variants = model
            .get_mut("variants")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest missing variants"))?;
        for variant in variants.values_mut() {
            let files = variant
                .get_mut("files")
                .and_then(|v| v.as_array_mut())
                .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest missing files"))?;
            for file in files.iter_mut() {
                let obj = file
                    .as_object_mut()
                    .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest file not an object"))?;
                obj.insert("size_bytes".to_string(), json!(1));
            }
            let count = files.len();
            let obj = variant
                .as_object_mut()
                .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest variant not an object"))?;
            obj.insert("total_bytes".to_string(), json!(count));
        }
    }
    let model = manifest
        .get("models")
        .and_then(|v| v.as_array())
        .and_then(|models| {
            models
                .iter()
                .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(model_id))
                .or_else(|| models.first())
        })
        .ok_or_else(|| AppError::new(ErrorCode::NotFound, Stage::Models, "manifest has no models"))?
        .clone();
    let actual_id = model
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or(model_id)
        .to_string();
    let version = model
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let precision_key = match precision {
        Precision::Int8 => "int8",
        Precision::Fp32 => "fp32",
    };
    let files = model
        .get("variants")
        .and_then(|v| v.get(precision_key))
        .and_then(|v| v.get("files"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest variant missing files"))?;
    let variant_dir = models_dir.join(&actual_id).join(&version).join(precision_key);
    fs::create_dir_all(&variant_dir).map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Models,
            format!("create mock model dir: {e}"),
        )
    })?;
    for file in files {
        let name = file
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| AppError::new(ErrorCode::ModelInvalid, Stage::Models, "manifest file missing name"))?;
        fs::write(variant_dir.join(name), [0u8]).map_err(|e| {
            AppError::new(
                ErrorCode::StorageIoFailed,
                Stage::Models,
                format!("write mock model file {name}: {e}"),
            )
        })?;
    }
    let vad_path = models_dir.join("silero_vad.onnx");
    fs::write(&vad_path, [0u8]).map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Models,
            format!("write mock vad: {e}"),
        )
    })?;
    let manifest_json = serde_json::to_string(&manifest).map_err(|e| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Models,
            format!("serialize mock manifest: {e}"),
        )
    })?;
    fs::write(
        models_dir.join("active.json"),
        serde_json::to_vec(&json!({
            "model_id": actual_id,
            "version": version,
            "precision": precision_key,
        }))
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Models, format!("serialize active.json: {e}")))?,
    )
    .map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Models,
            format!("write mock active.json: {e}"),
        )
    })?;
    let service = ModelService::with_manifest_json(models_dir, vad_path, &manifest_json, None)?;
    Ok(Arc::new(service))
}

struct BaseInfo {
    mode: &'static str,
    model_id: String,
    precision: Precision,
    threads: u16,
    mock: bool,
    realtime: bool,
    json: bool,
    audio_duration_ms: Option<u64>,
}

enum WaitMode {
    Loopback { stop_after: Duration },
    Replay { timeout: Duration, eof: Arc<AtomicBool> },
}

fn run_session(
    controller: &SessionController,
    config: StartSessionConfig,
    wait_mode: WaitMode,
    base: BaseInfo,
    export_md: Option<PathBuf>,
) -> AppResult<serde_json::Value> {
    let client_id = "localscribe-bench";
    let request_id = format!("bench-{}-{}", std::process::id(), now_nanos());
    let subscription = controller.subscribe(client_id, None)?;
    let mut collector = Collector::new(base.json);
    collector.started_at = Instant::now();
    let receiver = subscription.receiver;
    let receipt = controller.start_session(client_id, &request_id, config)?;
    let session_id = receipt.session_id.clone();

    match &wait_mode {
        WaitMode::Loopback { stop_after } => {
            ctrlc::install();
            let deadline = Instant::now() + *stop_after;
            loop {
                if collector.stopped.is_some() || collector.error.is_some() {
                    break;
                }
                if Instant::now() >= deadline || ctrlc::triggered() {
                    break;
                }
                let wait = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100));
                match receiver.try_recv() {
                    Ok(event) => collector.on_event(event),
                    Err(_) => std::thread::sleep(wait.min(Duration::from_millis(10))),
                }
            }
            if collector.stopped.is_none() && collector.error.is_none() {
                let summary = controller.shutdown_gracefully(10_000)?;
                if let Some(summary) = summary {
                    collector.stopped = Some(summary);
                }
                let drain_until = Instant::now() + Duration::from_millis(1000);
                while Instant::now() < drain_until {
                    match receiver.try_recv() {
                        Ok(event) => {
                            let was_stopped = matches!(event, SessionEvent::Stopped(_));
                            collector.on_event(event);
                            if was_stopped {
                                break;
                            }
                        }
                        Err(_) => {
                            if collector.stopped.is_some() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        }
                    }
                }
                while let Ok(event) = receiver.try_recv() {
                    collector.on_event(event);
                }
            }
        }
        WaitMode::Replay { timeout, eof } => {
            let deadline = Instant::now() + *timeout;
            let mut timed_out = false;
            let mut reached_eof = false;
            loop {
                if collector.stopped.is_some() || collector.error.is_some() {
                    break;
                }
                if eof.load(Ordering::Acquire) {
                    reached_eof = true;
                    break;
                }
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                let wait = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(100));
                match receiver.try_recv() {
                    Ok(event) => collector.on_event(event),
                    Err(_) => std::thread::sleep(wait.min(Duration::from_millis(10))),
                }
            }
            if collector.error.is_none() && collector.stopped.is_none() {
                if reached_eof || timed_out {
                    if let Some(summary) = controller.shutdown_gracefully(15_000)? {
                        collector.stopped = Some(summary);
                    }
                    while let Ok(event) = receiver.try_recv() {
                        collector.on_event(event);
                    }
                    if collector.stopped.is_none() {
                        return Err(AppError::new(
                            ErrorCode::Timeout,
                            Stage::Session,
                            format!("replay session {session_id} did not stop within timeout"),
                        ));
                    }
                } else {
                    let summary = controller.wait_until_stopped(&session_id, 15_000)?;
                    while let Ok(event) = receiver.try_recv() {
                        collector.on_event(event);
                    }
                    if collector.stopped.is_none() {
                        collector.stopped = Some(summary);
                    }
                }
            }
        }
    }
    let ended_at = Instant::now();
    if let Some(error) = collector.error.take() {
        return Err(error);
    }
    let stopped = collector.stopped.clone().ok_or_else(|| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Session,
            format!("session {session_id} ended without StoppedSummary"),
        )
    })?;
    if collector.metrics.is_none() {
        if let Ok(status) = controller.get_status() {
            collector.metrics = status.metrics;
        }
    }
    let mut segments: Vec<SegmentRow> = match snapshot_all(controller, &session_id) {
        Ok(found) if !found.is_empty() => found,
        _ => collector.committed.values().cloned().collect(),
    };
    segments.sort_by_key(|segment| (segment.start_ms, segment.created_seq));
    let final_text = segments
        .iter()
        .map(|segment| segment.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    let mut export_receipt: Option<ExportReceipt> = None;
    if let Some(target) = export_md {
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    AppError::new(
                        ErrorCode::ExportFailed,
                        Stage::Export,
                        format!("create export directory: {e}"),
                    )
                })?;
            }
        }
        let receipt = controller.export_session(&ExportRequest {
            session_id: session_id.clone(),
            format: ExportFormat::Markdown,
            target_path: target,
            expected_last_seq: None,
            overwrite_confirmed: true,
        })?;
        export_receipt = Some(receipt);
    }

    let elapsed_ms = ended_at
        .duration_since(collector.started_at)
        .as_millis() as u64;
    let audio_duration_ms = match &wait_mode {
        WaitMode::Replay { .. } => base.audio_duration_ms.unwrap_or(0),
        WaitMode::Loopback { .. } => elapsed_ms,
    };
    let rtf = if audio_duration_ms > 0 {
        elapsed_ms as f32 / audio_duration_ms as f32
    } else {
        0.0
    };
    let first_token_ms = collector
        .first_token_at
        .map(|at| at.duration_since(collector.started_at).as_millis() as u64);

    let metrics = collector.metrics.clone();
    let gap_count = metrics
        .as_ref()
        .map(|m| m.gap_count)
        .unwrap_or(stopped.gap_count);
    let gap_ms = metrics
        .as_ref()
        .map(|m| m.total_gap_ms)
        .unwrap_or(stopped.gap_ms);
    let backend = metrics
        .as_ref()
        .map(|m| m.backend)
        .unwrap_or(if base.mock {
            InferenceBackend::Mock
        } else {
            InferenceBackend::Cpu
        });

    Ok(json!({
        "mode": base.mode,
        "status": "completed",
        "session_id": session_id,
        "model_id": base.model_id,
        "precision": match base.precision { Precision::Int8 => "int8", Precision::Fp32 => "fp32" },
        "threads": base.threads,
        "mock": base.mock,
        "realtime": base.realtime,
        "backend": backend,
        "audio_duration_ms": audio_duration_ms,
        "elapsed_ms": elapsed_ms,
        "rtf": rtf,
        "first_token_ms": first_token_ms,
        "first_token_latency_ms": first_token_ms,
        "saved_segments": stopped.saved_count,
        "saved_count": stopped.saved_count,
        "unsaved_segments": stopped.unsaved_count,
        "unsaved_count": stopped.unsaved_count,
        "gap_count": gap_count,
        "gap_ms": gap_ms,
        "event_gap_count": collector.gap_events,
        "queue_watermarks": {
            "raw_queue_ms": metrics.as_ref().map(|m| m.raw_queue_ms).unwrap_or(0),
            "pcm_queue_ms": metrics.as_ref().map(|m| m.pcm_queue_ms).unwrap_or(0),
            "raw_queue_max_ms": collector.raw_queue_max_ms,
            "pcm_queue_max_ms": collector.pcm_queue_max_ms,
        },
        "metrics": metrics,
        "stopped_summary": stopped,
        "segments": segments,
        "final_text": final_text,
        "export_md": export_receipt.map(|r| r.path),
        "partial_events": collector.partial_count,
    }))
}

fn snapshot_all(controller: &SessionController, session_id: &str) -> AppResult<Vec<SegmentRow>> {
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let page = controller.get_snapshot(&SnapshotQuery {
            session_id: session_id.to_string(),
            before_cursor: cursor.clone(),
            limit: u16::MAX,
            as_of_seq: None,
        })?;
        all.extend(page.segments);
        match page.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(all)
}

fn output_report(cli: &Cli, report: &serde_json::Value) -> AppResult<i32> {
    if cli.json {
        emit_json(report)?;
    } else {
        print_human_report(report);
    }
    Ok(0)
}

fn print_human_report(report: &serde_json::Value) {
    let get_u64 = |key: &str| report.get(key).and_then(|v| v.as_u64());
    println!(
        "Mode        : {} (session {})",
        report.get("mode").and_then(|v| v.as_str()).unwrap_or("-"),
        report.get("session_id").and_then(|v| v.as_str()).unwrap_or("-")
    );
    println!(
        "Model       : {} precision={} threads={} mock={} realtime={} backend={}",
        report.get("model_id").and_then(|v| v.as_str()).unwrap_or("-"),
        report.get("precision").and_then(|v| v.as_str()).unwrap_or("-"),
        get_u64("threads").unwrap_or(0),
        report.get("mock").and_then(|v| v.as_bool()).unwrap_or(false),
        report.get("realtime").and_then(|v| v.as_bool()).unwrap_or(false),
        report
            .get("backend")
            .and_then(|v| v.as_str())
            .unwrap_or("-")
    );
    println!(
        "Audio       : {} ms, elapsed {} ms, RTF {:.3}",
        get_u64("audio_duration_ms").unwrap_or(0),
        get_u64("elapsed_ms").unwrap_or(0),
        report.get("rtf").and_then(|v| v.as_f64()).unwrap_or(0.0)
    );
    match get_u64("first_token_ms") {
        Some(ms) => println!("First token : {ms} ms"),
        None => println!("First token : n/a"),
    }
    println!(
        "Segments    : saved={} unsaved={} gaps={} ({} ms)",
        get_u64("saved_segments").unwrap_or(0),
        get_u64("unsaved_segments").unwrap_or(0),
        get_u64("gap_count").unwrap_or(0),
        get_u64("gap_ms").unwrap_or(0)
    );
    if let Some(queue) = report.get("queue_watermarks") {
        println!(
            "Queue       : raw={} ms (max {}) pcm={} ms (max {})",
            queue.get("raw_queue_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            queue.get("raw_queue_max_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            queue.get("pcm_queue_ms").and_then(|v| v.as_u64()).unwrap_or(0),
            queue.get("pcm_queue_max_ms").and_then(|v| v.as_u64()).unwrap_or(0)
        );
    }
    if let Some(segments) = report.get("segments").and_then(|v| v.as_array()) {
        for segment in segments {
            println!(
                "  [{}..{}ms] {}",
                segment.get("start_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                segment.get("end_ms").and_then(|v| v.as_u64()).unwrap_or(0),
                segment.get("text").and_then(|v| v.as_str()).unwrap_or("")
            );
        }
    }
    let final_text = report.get("final_text").and_then(|v| v.as_str()).unwrap_or("");
    if !final_text.is_empty() {
        println!("Final text  : {}", final_text.replace('\n', " / "));
    }
    if let Some(path) = report.get("export_md").and_then(|v| v.as_str()) {
        println!("Export md   : {path}");
    }
}

pub fn cmd_loopback(cli: &Cli, args: &LoopbackArgs) -> AppResult<i32> {
    if args.seconds == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Session,
            "--seconds must be >= 1",
        ));
    }
    if args.threads == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Session,
            "--threads must be >= 1",
        ));
    }
    let runtime_dir = cli.resolve_runtime_dir();
    let data_dir = cli.resolve_data_dir();
    let storage = Arc::new(SqliteStorage::open(&data_dir)?);
    let service = Arc::new(open_model_service(cli, true)?);
    let status_runtime_dir = runtime_dir.clone();
    let vad_runtime_dir = runtime_dir.clone();
    let asr_runtime_dir = runtime_dir.clone();
    let deps = SessionDeps {
        storage,
        models: service,
        runtime_status: Arc::new(move || NativeRuntime::check_status(&status_runtime_dir)),
        list_devices: Arc::new(localscribe_capture::list_render_devices),
        open_audio_source: Arc::new(|_choice| {
            Ok(Box::new(localscribe_capture::WasapiLoopbackSource::new()) as Box<dyn AudioSource>)
        }),
        create_vad: Arc::new(move |set: &ModelSet| {
            let runtime = NativeRuntime::init_or_get(&vad_runtime_dir)?;
            let vad = runtime.create_silero_vad(&set.vad)?;
            Ok(Box::new(SendVad(vad)) as Box<dyn VadScorer + Send>)
        }),
        create_asr: Arc::new(move |set: &ModelSet, threads: u16| {
            let runtime = NativeRuntime::init_or_get(&asr_runtime_dir)?;
            let engine = runtime.create_paraformer(set, threads)?;
            Ok((
                Box::new(SendAsr(engine)) as Box<dyn StreamingAsrEngine + Send>,
                InferenceBackend::Cpu,
            ))
        }),
    };
    let controller = SessionController::new(deps)?;
    let config = StartSessionConfig {
        device: device_choice(&args.device),
        model_id: args.common.model_id.clone(),
        precision: args.common.precision.precision(),
        asr_threads: args.threads,
        title: Some("localscribe-bench loopback".to_string()),
    };
    let base = BaseInfo {
        mode: "loopback",
        model_id: args.common.model_id.clone(),
        precision: args.common.precision.precision(),
        threads: args.threads,
        mock: false,
        realtime: true,
        json: cli.json,
        audio_duration_ms: None,
    };
    let report = run_session(
        &controller,
        config,
        WaitMode::Loopback {
            stop_after: Duration::from_secs(args.seconds),
        },
        base,
        args.export_md.clone(),
    )?;
    output_report(cli, &report)
}

pub fn cmd_replay(cli: &Cli, args: &ReplayArgs) -> AppResult<i32> {
    if args.threads == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Session,
            "--threads must be >= 1",
        ));
    }
    let audio_duration_ms = wav_duration_ms(&args.input)?;
    let data_dir = cli.resolve_data_dir();
    let storage = Arc::new(SqliteStorage::open(&data_dir)?);
    let precision = args.common.precision.precision();
    let input_path = args.input.clone();
    let realtime = args.realtime;

    let (service, resolved_model_id, runtime_status, list_devices, create_vad, create_asr) =
        if args.mock {
            let service = build_mock_service(&data_dir, &args.common.model_id, precision)?;
            let resolved_model_id = service
                .active_model()?
                .map(|set| set.id)
                .unwrap_or_else(|| args.common.model_id.clone());
            let status = RuntimeStatus {
                ready: true,
                runtime_dir: String::new(),
                sherpa_version: Some(EXPECTED_SHERPA_VERSION.to_string()),
                ort_version: Some(EXPECTED_ORT_VERSION.to_string()),
                expected_sherpa_version: EXPECTED_SHERPA_VERSION.to_string(),
                expected_ort_version: EXPECTED_ORT_VERSION.to_string(),
                backend: InferenceBackend::Mock,
                files: Vec::new(),
                error: None,
            };
            let runtime_status: Arc<dyn Fn() -> RuntimeStatus + Send + Sync> =
                Arc::new(move || status.clone());
            let list_devices: Arc<dyn Fn() -> AppResult<Vec<localscribe_protocol::DeviceInfo>> + Send + Sync> =
                Arc::new(|| Ok(Vec::new()));
            let create_vad: Arc<dyn Fn(&ModelSet) -> AppResult<Box<dyn VadScorer + Send>> + Send + Sync> =
                Arc::new(|_set: &ModelSet| {
                    Ok(Box::new(MockVadScorer::from_energy_threshold(MOCK_VAD_THRESHOLD))
                        as Box<dyn VadScorer + Send>)
                });
            let create_asr: Arc<
                dyn Fn(&ModelSet, u16) -> AppResult<(Box<dyn StreamingAsrEngine + Send>, InferenceBackend)>
                    + Send
                    + Sync,
            > = Arc::new(|_set: &ModelSet, _threads: u16| {
                let engine = MockAsrEngine::new()
                    .with_push_results(vec![Some("mock partial".to_string()); 4096])
                    .with_finish_results(vec![Some("mock transcription".to_string()); 256]);
                Ok((
                    Box::new(engine) as Box<dyn StreamingAsrEngine + Send>,
                    InferenceBackend::Mock,
                ))
            });
            (
                service,
                resolved_model_id,
                runtime_status,
                list_devices,
                create_vad,
                create_asr,
            )
        } else {
            let runtime_dir = cli.resolve_runtime_dir();
            let service = Arc::new(open_model_service(cli, true)?);
            let status_runtime_dir = runtime_dir.clone();
            let runtime_status: Arc<dyn Fn() -> RuntimeStatus + Send + Sync> =
                Arc::new(move || NativeRuntime::check_status(&status_runtime_dir));
            let list_devices: Arc<dyn Fn() -> AppResult<Vec<localscribe_protocol::DeviceInfo>> + Send + Sync> =
                Arc::new(localscribe_capture::list_render_devices);
            let vad_runtime_dir = runtime_dir.clone();
            let create_vad: Arc<dyn Fn(&ModelSet) -> AppResult<Box<dyn VadScorer + Send>> + Send + Sync> =
                Arc::new(move |set: &ModelSet| {
                    let runtime = NativeRuntime::init_or_get(&vad_runtime_dir)?;
                    let vad = runtime.create_silero_vad(&set.vad)?;
                    Ok(Box::new(SendVad(vad)) as Box<dyn VadScorer + Send>)
                });
            let asr_runtime_dir = runtime_dir;
            let create_asr: Arc<
                dyn Fn(&ModelSet, u16) -> AppResult<(Box<dyn StreamingAsrEngine + Send>, InferenceBackend)>
                    + Send
                    + Sync,
            > = Arc::new(move |set: &ModelSet, threads: u16| {
                let runtime = NativeRuntime::init_or_get(&asr_runtime_dir)?;
                let engine = runtime.create_paraformer(set, threads)?;
                Ok((
                    Box::new(SendAsr(engine)) as Box<dyn StreamingAsrEngine + Send>,
                    InferenceBackend::Cpu,
                ))
            });
            (
                service,
                args.common.model_id.clone(),
                runtime_status,
                list_devices,
                create_vad,
                create_asr,
            )
        };

    let eof = Arc::new(AtomicBool::new(false));
    let eof_source = eof.clone();
    let pace_delay = if realtime {
        None
    } else {
        Some(Duration::from_millis(2))
    };
    let deps = SessionDeps {
        storage,
        models: service,
        runtime_status,
        list_devices,
        open_audio_source: Arc::new(move |_choice| {
            Ok(Box::new(ReplayWavSource {
                inner: WavAudioSource::new(input_path.clone(), realtime),
                pace_delay,
                eof: eof_source.clone(),
            }) as Box<dyn AudioSource>)
        }),
        create_vad,
        create_asr,
    };
    let controller = SessionController::new(deps)?;
    let config = StartSessionConfig {
        device: localscribe_protocol::DeviceChoice::DefaultMultimedia,
        model_id: resolved_model_id.clone(),
        precision,
        asr_threads: args.threads,
        title: Some(if args.mock {
            "localscribe-bench replay (mock)".to_string()
        } else {
            "localscribe-bench replay".to_string()
        }),
    };
    let base = BaseInfo {
        mode: "replay",
        model_id: resolved_model_id,
        precision,
        threads: args.threads,
        mock: args.mock,
        realtime: args.realtime,
        json: cli.json,
        audio_duration_ms: Some(audio_duration_ms),
    };
    let timeout = Duration::from_millis(audio_duration_ms.max(1) + 60_000);
    let report = run_session(
        &controller,
        config,
        WaitMode::Replay { timeout, eof },
        base,
        args.export_md.clone(),
    )?;
    output_report(cli, &report)
}
