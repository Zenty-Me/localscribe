use std::{
    io::{self, Write},
    sync::atomic::AtomicBool,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use localscribe_asr::{NativeRuntime, probe_model_set};
use localscribe_capture::{WasapiLoopbackSource, decode_to_mono_f32, list_render_devices};
use localscribe_models::ModelService;
use localscribe_protocol::{
    AppError, AppResult, AudioFormat, AudioSource, CaptureEndReason, CaptureSink,
    ErrorCode, InstallModelRequest, ModelInstallSource, ModelJobPhase, ModelManager, ModelProgress,
    OpenedEndpoint, RawAudioPacket, Stage, StopSignal, PACKET_FLAG_DATA_DISCONTINUITY,
    PACKET_FLAG_SILENT,
};
use serde::Serialize;
use serde_json::json;

use crate::cli::{
    CaptureArgs, Cli, ModelsAction, ModelsActivateArgs, ModelsImportArgs, ModelsInstallArgs,
    ProbeModelArgs, SourceArg, device_choice, path_display,
};

pub const MOCK_VAD_THRESHOLD: f32 = 0.001;

pub fn emit_json<T: Serialize>(value: &T) -> AppResult<()> {
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, value)
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Bootstrap, format!("serialize JSON: {e}")))?;
    writeln!(stdout)
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Bootstrap, format!("write stdout: {e}")))
}

pub fn open_model_service(cli: &Cli, with_probe: bool) -> AppResult<ModelService> {
    let runtime_dir = cli.resolve_runtime_dir();
    let vad_path = runtime_dir.join("silero_vad.onnx");
    let probe: Option<localscribe_models::ModelProbeFn> = if with_probe {
        let rt = runtime_dir.clone();
        Some(std::sync::Arc::new(move |set| probe_model_set(&rt, set)))
    } else {
        None
    };
    ModelService::new(cli.resolve_models_dir(), vad_path, probe)
}

pub fn run_command(cli: &Cli) -> AppResult<i32> {
    match &cli.command {
        crate::cli::Command::Devices => cmd_devices(cli),
        crate::cli::Command::Runtime => cmd_runtime(cli),
        crate::cli::Command::Models { action } => cmd_models(cli, action),
        crate::cli::Command::ProbeModel(args) => cmd_probe_model(cli, args),
        crate::cli::Command::Capture(args) => cmd_capture(cli, args),
        crate::cli::Command::Loopback(args) => crate::run::cmd_loopback(cli, args),
        crate::cli::Command::Replay(args) => crate::run::cmd_replay(cli, args),
    }
}

fn cmd_devices(cli: &Cli) -> AppResult<i32> {
    let devices = list_render_devices()?;
    if cli.json {
        emit_json(&devices)?;
    } else if devices.is_empty() {
        println!("No render devices found.");
    } else {
        println!("{:<38} {:<8} {:<10} {}", "ID", "DEFAULT", "FORMAT", "NAME");
        for device in &devices {
            let format = match (device.sample_rate, device.channels) {
                (Some(rate), Some(channels)) => format!("{rate}Hz/{channels}ch"),
                _ => "-".to_string(),
            };
            println!(
                "{:<38} {:<8} {:<10} {}",
                device.id,
                if device.is_default { "yes" } else { "no" },
                format,
                device.name
            );
        }
    }
    Ok(0)
}

fn cmd_runtime(cli: &Cli) -> AppResult<i32> {
    let runtime_dir = cli.resolve_runtime_dir();
    let status = NativeRuntime::check_status(&runtime_dir);
    if cli.json {
        emit_json(&status)?;
    } else {
        println!("Runtime dir : {}", status.runtime_dir);
        println!("Ready       : {}", status.ready);
        println!(
            "Backend     : {:?}  sherpa={:?}  ort={:?}",
            status.backend, status.sherpa_version, status.ort_version
        );
        println!("Files:");
        for file in &status.files {
            println!(
                "  {:<32} present={:<5} hash_ok={:<5} path={}",
                file.name,
                file.present,
                file.hash_ok,
                file.path.as_deref().unwrap_or("-")
            );
        }
        if let Some(error) = &status.error {
            eprintln!("Runtime error: {error}");
        }
    }
    Ok(if status.ready { 0 } else { 1 })
}

fn cmd_models(cli: &Cli, action: &ModelsAction) -> AppResult<i32> {
    let service = open_model_service(cli, true)?;
    match action {
        ModelsAction::List => {
            let catalog = service.catalog()?;
            if cli.json {
                emit_json(&catalog)?;
            } else {
                for model in &catalog {
                    println!(
                        "{}  version={}  dir={}",
                        model.id, model.version, model.install_dir
                    );
                    for variant in &model.variants {
                        println!(
                            "  {:<5} recommended={:<5} installed={:<5} active={:<5} bytes={}",
                            format!("{:?}", variant.precision).to_lowercase(),
                            variant.recommended,
                            variant.installed,
                            variant.active,
                            variant.total_bytes
                        );
                    }
                }
            }
            Ok(0)
        }
        ModelsAction::Install(args) => {
            let req = install_request(args)?;
            run_install(cli, &service, req)
        }
        ModelsAction::Import(args) => {
            let req = import_request(args)?;
            run_install(cli, &service, req)
        }
        ModelsAction::Activate(args) => activate_model(cli, &service, args),
    }
}

fn install_request(args: &ModelsInstallArgs) -> AppResult<InstallModelRequest> {
    let source = match args.source {
        SourceArg::Official => ModelInstallSource::Official,
        SourceArg::HfMirror => ModelInstallSource::HfMirror,
        SourceArg::CustomHttps => {
            let url = args.url.as_deref().ok_or_else(|| {
                AppError::new(
                    ErrorCode::InvalidArgument,
                    Stage::Models,
                    "--source custom-https requires --url https://...",
                )
            })?;
            if !url.starts_with("https://") {
                return Err(AppError::new(
                    ErrorCode::InvalidArgument,
                    Stage::Models,
                    format!("custom model URL must use https://, got: {url}"),
                ));
            }
            ModelInstallSource::CustomHttps {
                base_url: url.to_string(),
            }
        }
    };
    Ok(InstallModelRequest {
        model_id: args.common.model_id.clone(),
        precision: args.common.precision.precision(),
        source,
    })
}

fn import_request(args: &ModelsImportArgs) -> AppResult<InstallModelRequest> {
    let path = &args.path;
    let source = if path.is_dir() {
        ModelInstallSource::LocalDirectory {
            path: path_display(path),
        }
    } else if path.is_file()
        && path
            .file_name()
            .map(|name| name.to_string_lossy().ends_with(".tar.bz2"))
            .unwrap_or(false)
    {
        ModelInstallSource::LocalArchive {
            path: path_display(path),
        }
    } else {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Models,
            format!("--path must be a directory or .tar.bz2 archive: {}", path_display(path)),
        ));
    };
    Ok(InstallModelRequest {
        model_id: args.common.model_id.clone(),
        precision: args.common.precision.precision(),
        source,
    })
}

fn run_install(cli: &Cli, service: &ModelService, req: InstallModelRequest) -> AppResult<i32> {
    let job_id = format!("bench-{}-{}", std::process::id(), now_nanos());
    let cancel = AtomicBool::new(false);
    let mut last_phase: Option<ModelJobPhase> = None;
    let mut last_print = Instant::now() - Duration::from_secs(1);
    let set = service.install_blocking(&job_id, &req, &cancel, &mut |progress: ModelProgress| {
        let phase_changed = last_phase != Some(progress.phase);
        if phase_changed || last_print.elapsed() >= Duration::from_millis(200) {
            last_phase = Some(progress.phase);
            last_print = Instant::now();
            eprintln!(
                "[{:?}] {} {:?} file={} bytes={}/{} {}",
                progress.phase,
                progress.model_id,
                format!("{:?}", progress.precision).to_lowercase(),
                progress.file.as_deref().unwrap_or("-"),
                progress.bytes,
                progress
                    .total
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                progress.message.as_deref().unwrap_or("")
            );
            if let Some(error) = &progress.error {
                eprintln!("install error: {error}");
            }
        }
    })?;
    if cli.json {
        emit_json(&set)?;
    } else {
        println!(
            "Installed {} {} {}: encoder={} decoder={} tokens={} vad={}",
            set.id,
            set.version,
            format!("{:?}", set.precision).to_lowercase(),
            path_display(&set.encoder),
            path_display(&set.decoder),
            path_display(&set.tokens),
            path_display(&set.vad)
        );
    }
    Ok(0)
}

fn activate_model(cli: &Cli, service: &ModelService, args: &ModelsActivateArgs) -> AppResult<i32> {
    let version = match &args.version {
        Some(version) => version.clone(),
        None => {
            let catalog = service.catalog()?;
            let model = catalog
                .iter()
                .find(|model| model.id == args.common.model_id)
                .ok_or_else(|| {
                    AppError::new(
                        ErrorCode::NotFound,
                        Stage::Models,
                        format!("model not found in catalog: {}", args.common.model_id),
                    )
                })?;
            model.version.clone()
        }
    };
    let set = service.activate(
        &args.common.model_id,
        &version,
        args.common.precision.precision(),
    )?;
    if cli.json {
        emit_json(&set)?;
    } else {
        println!(
            "Activated {} {} {} (encoder={})",
            set.id,
            set.version,
            format!("{:?}", set.precision).to_lowercase(),
            path_display(&set.encoder)
        );
    }
    Ok(0)
}

fn cmd_probe_model(cli: &Cli, args: &ProbeModelArgs) -> AppResult<i32> {
    let service = open_model_service(cli, false)?;
    let set = service.resolve(&args.common.model_id, args.common.precision.precision())?;
    let runtime_dir = cli.resolve_runtime_dir();
    probe_model_set(&runtime_dir, &set)?;
    if cli.json {
        emit_json(&json!({ "probed": true, "model_set": set }))?;
    } else {
        println!(
            "Probe OK: {} {} {} (encoder={})",
            set.id,
            set.version,
            format!("{:?}", set.precision).to_lowercase(),
            path_display(&set.encoder)
        );
    }
    Ok(0)
}

struct CaptureStats {
    format: AudioFormat,
    packets: u64,
    frames: u64,
    bytes: u64,
    silent_packets: u64,
    silent_frames: u64,
    discontinuity_flags: u64,
    gaps: u64,
    gap_packets: u64,
    last_seq: Option<u64>,
    peak_rms: f32,
    heartbeats: u64,
    last_heartbeat_seq: u64,
    device_events: Vec<(CaptureEndReason, String)>,
    decode_error: Option<AppError>,
    mono: Vec<f32>,
}
impl Default for CaptureStats {
    fn default() -> Self {
        Self {
            format: AudioFormat {
                rate: 0,
                channels: 0,
                channel_mask: 0,
                block_align: 0,
                encoding: localscribe_protocol::AudioEncoding::Pcm16,
                valid_bits: 0,
            },
            packets: 0,
            frames: 0,
            bytes: 0,
            silent_packets: 0,
            silent_frames: 0,
            discontinuity_flags: 0,
            gaps: 0,
            gap_packets: 0,
            last_seq: None,
            peak_rms: 0.0,
            heartbeats: 0,
            last_heartbeat_seq: 0,
            device_events: Vec::new(),
            decode_error: None,
            mono: Vec::new(),
        }
    }
}

impl CaptureSink for CaptureStats {
    fn packet(&mut self, packet: RawAudioPacket<'_>) {
        self.packets += 1;
        self.frames += packet.frames as u64;
        self.bytes += packet.bytes.len() as u64;
        if let Some(last) = self.last_seq {
            if packet.seq > last + 1 {
                self.gaps += 1;
                self.gap_packets += packet.seq - last - 1;
            } else if packet.seq <= last {
                self.gaps += 1;
            }
        }
        self.last_seq = Some(packet.seq);
        if packet.flags & PACKET_FLAG_DATA_DISCONTINUITY != 0 {
            self.discontinuity_flags += 1;
        }
        let rms = if self.decode_error.is_none() {
            self.mono.clear();
            match decode_to_mono_f32(
                &self.format,
                packet.bytes,
                packet.frames,
                &mut self.mono,
            ) {
                Ok(()) => rms_of(&self.mono),
                Err(error) => {
                    self.decode_error = Some(error);
                    0.0
                }
            }
        } else {
            0.0
        };
        if rms > self.peak_rms {
            self.peak_rms = rms;
        }
        if packet.flags & PACKET_FLAG_SILENT != 0 || rms < 1e-5 {
            self.silent_packets += 1;
            self.silent_frames += packet.frames as u64;
        }
    }

    fn heartbeat(&mut self, _now_100ns: u64, through_seq: u64) {
        self.heartbeats += 1;
        self.last_heartbeat_seq = through_seq;
    }

    fn device_event(&mut self, reason: CaptureEndReason, message: &str) {
        self.device_events.push((reason, message.to_string()));
    }
}

impl CaptureStats {
    fn new(format: AudioFormat) -> Self {
        Self {
            format,
            ..Self::default()
        }
    }
}

fn rms_of(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum = samples.iter().map(|s| s * s).sum::<f32>();
    (sum / samples.len() as f32).sqrt()
}

fn cmd_capture(cli: &Cli, args: &CaptureArgs) -> AppResult<i32> {
    if args.seconds == 0 {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Capture,
            "--seconds must be >= 1",
        ));
    }
    let choice = device_choice(&args.device);
    let mut source = WasapiLoopbackSource::new();
    let endpoint: OpenedEndpoint = source.open(&choice)?;
    let stop = StopSignal::new();
    let stop_thread = stop.clone();
    let duration = Duration::from_secs(args.seconds);
    std::thread::spawn(move || {
        std::thread::sleep(duration);
        stop_thread.trigger();
    });
    let mut stats = CaptureStats::new(endpoint.format.clone());
    let started = Instant::now();
    let reason = source.run(&mut stats, &stop)?;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if let Some(error) = stats.decode_error.take() {
        return Err(error);
    }
    let report = json!({
        "device_name": endpoint.device_name,
        "device_id": endpoint.device_id,
        "is_default": endpoint.is_default_choice,
        "rate": endpoint.format.rate,
        "channels": endpoint.format.channels,
        "encoding": format!("{:?}", endpoint.format.encoding),
        "block_align": endpoint.format.block_align,
        "seconds": args.seconds,
        "packets": stats.packets,
        "frames": stats.frames,
        "bytes": stats.bytes,
        "silent_packets": stats.silent_packets,
        "silent_frames": stats.silent_frames,
        "discontinuity_flags": stats.discontinuity_flags,
        "gaps": stats.gaps,
        "gap_packets": stats.gap_packets,
        "peak_rms": stats.peak_rms,
        "heartbeats": stats.heartbeats,
        "last_heartbeat_seq": stats.last_heartbeat_seq,
        "device_events": stats.device_events.iter().map(|(r, m)| json!({"reason": r, "message": m})).collect::<Vec<_>>(),
        "end_reason": reason,
        "elapsed_ms": elapsed_ms,
    });
    if cli.json {
        emit_json(&report)?;
    } else {
        println!("Device      : {} ({})", endpoint.device_name, endpoint.device_id);
        println!(
            "Format      : {} Hz, {} ch, {:?} (block_align={})",
            endpoint.format.rate, endpoint.format.channels, endpoint.format.encoding, endpoint.format.block_align
        );
        println!("Packets     : {}", stats.packets);
        println!("Frames      : {}", stats.frames);
        println!("Silent      : {} packets / {} frames", stats.silent_packets, stats.silent_frames);
        println!("Peak RMS    : {:.6}", stats.peak_rms);
        println!("Gaps        : {} ({} packets)", stats.gaps, stats.gap_packets);
        println!("Elapsed     : {} ms (end={:?})", elapsed_ms, reason);
    }
    Ok(0)
}

pub fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}
