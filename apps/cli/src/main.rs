use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use localscribe_agent_ipc::paths::{default_data_root, portable_root, resolve_data_dir_with};
use localscribe_agent_ipc::protocol::{
    AgentErrorPayload, AgentFrame, AgentRequest, AgentRequestEnvelope, ExportData,
};
use localscribe_agent_ipc::{call_pipe_with_options, exit_code_for_error, ClientVerifyOptions};
use localscribe_protocol::{AiNoteTemplate, DeviceChoice, ExportFormat};
use serde::Serialize;
use tempfile::NamedTempFile;
use uuid::Uuid;

#[cfg(windows)]
const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5;
#[cfg(windows)]
const FILE_TYPE_PIPE: u32 = 3;
#[cfg(windows)]
const ERROR_BROKEN_PIPE: u32 = 109;
#[cfg(windows)]
const ERROR_NO_DATA: u32 = 232;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(nstdhandle: u32) -> *mut std::ffi::c_void;
    fn GetFileType(hfile: *mut std::ffi::c_void) -> u32;
    fn WriteFile(
        hfile: *mut std::ffi::c_void,
        lpbuffer: *const std::ffi::c_void,
        nnumberofbytestowrite: u32,
        lpnumberofbyteswritten: *mut u32,
        lpoverlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn GetLastError() -> u32;
}

#[cfg(windows)]
struct StdoutCloseMonitor {
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(windows)]
impl Drop for StdoutCloseMonitor {
    fn drop(&mut self) {
        self.done
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(windows)]
fn start_stdout_close_monitor() -> Option<StdoutCloseMonitor> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle.is_null() || handle as isize == -1 {
            return None;
        }
        if GetFileType(handle) != FILE_TYPE_PIPE {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let cancel_thread = cancel.clone();
        let done_thread = done.clone();
        let handle_addr = handle as usize;
        std::thread::Builder::new()
            .name("localscribe-stdout-watch".to_string())
            .spawn(move || {
                let handle = handle_addr as *mut std::ffi::c_void;
                while !done_thread.load(Ordering::Acquire) {
                    let mut written: u32 = 0;
                    let ok = WriteFile(
                        handle,
                        std::ptr::null(),
                        0,
                        &mut written,
                        std::ptr::null_mut(),
                    );
                    if ok == 0 {
                        let err = GetLastError();
                        if err == ERROR_BROKEN_PIPE || err == ERROR_NO_DATA {
                            cancel_thread.store(true, Ordering::Release);
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            })
            .ok()?;
        Some(StdoutCloseMonitor { cancel, done })
    }
}

#[cfg(debug_assertions)]
const TEST_STUB_ENV: &str = "LOCALSCRIBE_CLI_TEST_STUB";
#[cfg(debug_assertions)]
const TEST_EXPECTED_EXE_ENV: &str = "LOCALSCRIBE_CLI_TEST_EXPECTED_SERVER_EXE";

#[derive(Parser)]
#[command(
    name = "localscribe",
    version,
    about = "LocalScribe local agent control CLI (JSON output on stdout)"
)]
struct Cli {
    /// Force portable layout rooted beside the executable
    #[arg(long, global = true)]
    portable: bool,

    /// Emit JSON (the default; accepted for compatibility)
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    Daemon {
        #[command(subcommand)]
        action: DaemonAction,
    },
    /// Query daemon status
    Status,
    /// List audio devices
    Devices,
    /// List installed models
    Models,
    /// Open the desktop window
    Open,
    Record {
        #[command(subcommand)]
        action: RecordAction,
    },
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    Note {
        #[command(subcommand)]
        action: NoteAction,
    },
    Video {
        #[command(subcommand)]
        action: VideoAction,
    },
}

#[derive(Subcommand)]
enum DaemonAction {
    /// Start the desktop daemon if it is not already running
    Start,
    /// Ask the running daemon to quit
    Quit,
}

#[derive(Subcommand)]
enum RecordAction {
    Start(RecordStartArgs),
    Pause(GenerationArgs),
    Resume(RecordResumeArgs),
    Stop(GenerationArgs),
    /// Stream live recording events until interrupted
    Watch(SessionIdArgs),
}

#[derive(Args)]
struct SessionIdArgs {
    session_id: String,
}

#[derive(Args)]
struct GenerationArgs {
    session_id: String,
    #[arg(long)]
    generation: u64,
}

#[derive(Args)]
struct RecordStartArgs {
    #[arg(long)]
    device: Option<String>,
    #[arg(long)]
    title: Option<String>,
}

#[derive(Args)]
struct RecordResumeArgs {
    session_id: String,
    #[arg(long)]
    generation: u64,
    #[arg(long)]
    device: Option<String>,
}

#[derive(Subcommand)]
enum SessionAction {
    List(SessionListArgs),
    Get(SessionGetArgs),
    Export(SessionExportArgs),
}

#[derive(Args)]
struct SessionListArgs {
    #[arg(long)]
    query: Option<String>,
    #[arg(long)]
    cursor: Option<String>,
    #[arg(long)]
    limit: Option<u32>,
}

#[derive(Args)]
struct SessionGetArgs {
    session_id: String,
    #[arg(long)]
    before: Option<String>,
    #[arg(long)]
    as_of: Option<u64>,
    #[arg(long)]
    limit: Option<u32>,
}

#[derive(Args)]
struct SessionExportArgs {
    session_id: String,
    #[arg(long, value_enum)]
    format: FormatArg,
    #[arg(long)]
    out: PathBuf,
    #[arg(long)]
    as_of: Option<u64>,
}

#[derive(Clone, Copy, ValueEnum)]
enum FormatArg {
    Markdown,
    Txt,
    Srt,
    Json,
}

impl From<FormatArg> for ExportFormat {
    fn from(value: FormatArg) -> Self {
        match value {
            FormatArg::Markdown => ExportFormat::Markdown,
            FormatArg::Txt => ExportFormat::Txt,
            FormatArg::Srt => ExportFormat::Srt,
            FormatArg::Json => ExportFormat::Json,
        }
    }
}

#[derive(Subcommand)]
enum NoteAction {
    List(SessionIdArgs),
    /// Generate an AI note (may send transcript text to a configured remote LLM service and incur costs)
    Generate(NoteGenerateArgs),
}

#[derive(Args)]
struct NoteGenerateArgs {
    session_id: String,
    /// Note template: auto | general | tech_video | meeting | interview
    #[arg(long, value_enum)]
    template: Option<TemplateArg>,
    #[arg(long)]
    stream: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum TemplateArg {
    Auto,
    General,
    #[value(name = "tech_video")]
    TechVideo,
    Meeting,
    Interview,
}

impl From<TemplateArg> for AiNoteTemplate {
    fn from(value: TemplateArg) -> Self {
        match value {
            TemplateArg::Auto => AiNoteTemplate::Auto,
            TemplateArg::General => AiNoteTemplate::General,
            TemplateArg::TechVideo => AiNoteTemplate::TechVideo,
            TemplateArg::Meeting => AiNoteTemplate::Meeting,
            TemplateArg::Interview => AiNoteTemplate::Interview,
        }
    }
}

#[derive(Subcommand)]
enum VideoAction {
    Import(VideoImportArgs),
}

#[derive(Args)]
struct VideoImportArgs {
    url: String,
    #[arg(long)]
    stream: bool,
}

fn main() {
    #[cfg(debug_assertions)]
    if maybe_run_test_stub() {
        return;
    }

    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => {
            use clap::error::ErrorKind;
            if matches!(err.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
                print!("{err}");
                let _ = io::stdout().flush();
                std::process::exit(0);
            }
            let payload =
                AgentErrorPayload::new("invalid_argument", "cli", err.to_string().trim());
            emit_frame(&AgentFrame::error("", payload));
            std::process::exit(2);
        }
    };

    let data_dir = resolve_data_dir(cli.portable);
    let expected = expected_server_exe();
    let exit_code = run(cli, &data_dir, expected);
    std::process::exit(exit_code);
}

fn run(cli: Cli, data_dir: &Path, expected: Option<PathBuf>) -> i32 {
    match cli.command {
        Commands::Daemon { action } => match action {
            DaemonAction::Start => daemon_start(data_dir, cli.portable, expected.as_deref()),
            DaemonAction::Quit => {
                let (rid, result) = call_request(data_dir, AgentRequest::DaemonQuit, false, expected);
                finish_simple(rid, result)
            }
        },
        Commands::Status => {
            let (rid, result) = call_request(data_dir, AgentRequest::Status, false, expected);
            finish_simple(rid, result)
        }
        Commands::Devices => {
            let (rid, result) = call_request(data_dir, AgentRequest::Devices, false, expected);
            finish_simple(rid, result)
        }
        Commands::Models => {
            let (rid, result) = call_request(data_dir, AgentRequest::Models, false, expected);
            finish_simple(rid, result)
        }
        Commands::Open => {
            let (rid, result) = call_request(data_dir, AgentRequest::Open, false, expected);
            finish_simple(rid, result)
        }
        Commands::Record { action } => match action {
            RecordAction::Start(args) => {
                let request = AgentRequest::RecordStart {
                    device: args.device.map(|id| DeviceChoice::Endpoint { id }),
                    title: args.title,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            RecordAction::Pause(args) => {
                let request = AgentRequest::RecordPause {
                    session_id: args.session_id,
                    generation: args.generation,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            RecordAction::Resume(args) => {
                let request = AgentRequest::RecordResume {
                    session_id: args.session_id,
                    generation: args.generation,
                    device: args.device.map(|id| DeviceChoice::Endpoint { id }),
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            RecordAction::Stop(args) => {
                let request = AgentRequest::RecordStop {
                    session_id: args.session_id,
                    generation: args.generation,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            RecordAction::Watch(args) => {
                let request = AgentRequest::RecordWatch {
                    session_id: args.session_id,
                };
                let (rid, result) = call_request(data_dir, request, true, expected);
                finish_simple(rid, result)
            }
        },
        Commands::Session { action } => match action {
            SessionAction::List(args) => {
                let request = AgentRequest::SessionList {
                    query: args.query,
                    cursor: args.cursor,
                    limit: args.limit,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            SessionAction::Get(args) => {
                if args.before.is_some() && args.as_of.is_none() {
                    return fail(
                        "invalid_argument",
                        "cli",
                        "--before requires --as-of",
                    );
                }
                let request = AgentRequest::SessionGet {
                    session_id: args.session_id,
                    before_cursor: args.before,
                    as_of_seq: args.as_of,
                    limit: args.limit,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            SessionAction::Export(args) => {
                session_export(data_dir, args, expected)
            }
        },
        Commands::Note { action } => match action {
            NoteAction::List(args) => {
                let request = AgentRequest::NoteList {
                    session_id: args.session_id,
                };
                let (rid, result) = call_request(data_dir, request, false, expected);
                finish_simple(rid, result)
            }
            NoteAction::Generate(args) => {
                let request = AgentRequest::NoteGenerate {
                    session_id: args.session_id,
                    template: args.template.map(Into::into),
                    stream: args.stream,
                };
                let (rid, result) = call_request(data_dir, request, args.stream, expected);
                finish_simple(rid, result)
            }
        },
        Commands::Video { action } => match action {
            VideoAction::Import(args) => {
                let request = AgentRequest::VideoImport {
                    url: args.url,
                    stream: args.stream,
                };
                let (rid, result) = call_request(data_dir, request, args.stream, expected);
                finish_simple(rid, result)
            }
        },
    }
}

fn resolve_data_dir(portable: bool) -> PathBuf {
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_deref().and_then(Path::parent);
    let cwd = std::env::current_dir().ok();
    let (data_dir, _) = resolve_data_dir_with(
        &default_data_root(),
        exe_dir,
        cwd.as_deref(),
        portable,
        |key| std::env::var_os(key).map(PathBuf::from),
    );
    data_dir
}

fn expected_server_exe() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(TEST_EXPECTED_EXE_ENV) {
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("localscribe-desktop.exe"))
}

fn call_request(
    data_dir: &Path,
    request: AgentRequest,
    streaming: bool,
    expected: Option<PathBuf>,
) -> (String, Result<serde_json::Value, AgentErrorPayload>) {
    call_request_with_deadline(data_dir, request, streaming, expected, None)
}

fn call_request_with_deadline(
    data_dir: &Path,
    request: AgentRequest,
    streaming: bool,
    expected: Option<PathBuf>,
    deadline: Option<Instant>,
) -> (String, Result<serde_json::Value, AgentErrorPayload>) {
    let request_id = Uuid::new_v4().to_string();
    let Some(expected_server_exe) = expected else {
        return (
            request_id,
            Err(AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                "cannot determine current executable path",
            )),
        );
    };
    let envelope = AgentRequestEnvelope::new(request_id.clone(), request);
    let verify = ClientVerifyOptions {
        expected_server_exe: Some(expected_server_exe),
    };
    #[cfg(windows)]
    let monitor = if streaming {
        start_stdout_close_monitor()
    } else {
        None
    };
    #[cfg(windows)]
    let cancel = monitor.as_ref().map(|monitor| monitor.cancel.clone());
    #[cfg(not(windows))]
    let cancel = {
        let _ = streaming;
        None
    };
    let result = call_pipe_with_options(
        data_dir,
        &envelope,
        &verify,
        deadline,
        cancel,
        |event| {
            if streaming {
                let frame = AgentFrame::Event {
                    request_id: request_id.clone(),
                    event,
                };
                emit_frame(&frame)
            } else {
                true
            }
        },
    );
    #[cfg(windows)]
    drop(monitor);
    (request_id, result)
}

fn finish_simple(
    request_id: String,
    result: Result<serde_json::Value, AgentErrorPayload>,
) -> i32 {
    match result {
        Ok(data) => {
            let ok = emit_frame(&AgentFrame::Result {
                request_id,
                ok: true,
                data,
            });
            if ok { 0 } else { 1 }
        }
        Err(error) => {
            let code = exit_code_for_error(&error.code);
            let ok = emit_frame(&AgentFrame::error(request_id, error));
            if ok { code } else { 1 }
        }
    }
}

fn fail(code: &str, stage: &str, message: impl Into<String>) -> i32 {
    let payload = AgentErrorPayload::new(code, stage, message);
    let ok = emit_frame(&AgentFrame::error("", payload));
    if ok {
        exit_code_for_error(code)
    } else {
        1
    }
}

fn emit_frame(frame: &AgentFrame) -> bool {
    let line = match serde_json::to_string(frame) {
        Ok(line) => line,
        Err(err) => {
            eprintln!("failed to serialize output frame: {err}");
            return false;
        }
    };
    let mut out = io::stdout().lock();
    if writeln!(out, "{line}").is_err() || out.flush().is_err() {
        return false;
    }
    true
}

#[derive(Serialize)]
struct ExportResult {
    path: String,
    format: ExportFormat,
    #[serde(with = "localscribe_protocol::seq_serde")]
    last_seq: u64,
    segment_count: u64,
}

fn session_export(
    data_dir: &Path,
    args: SessionExportArgs,
    expected: Option<PathBuf>,
) -> i32 {
    if std::fs::symlink_metadata(&args.out).is_ok() {
        return fail(
            "export_target_exists",
            "export",
            format!("export target already exists: {}", args.out.display()),
        );
    }
    let parent = args
        .out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    if !parent.is_dir() {
        return fail(
            "invalid_argument",
            "export",
            format!("export parent directory does not exist: {}", parent.display()),
        );
    }

    let format: ExportFormat = args.format.into();
    let out = args.out;
    let request = AgentRequest::SessionExport {
        session_id: args.session_id,
        format,
        as_of_seq: args.as_of,
    };
    let (rid, result) = call_request(data_dir, request, false, expected);
    let data = match result {
        Ok(data) => data,
        Err(error) => {
            let code = exit_code_for_error(&error.code);
            let _ = emit_frame(&AgentFrame::error(rid, error));
            return code;
        }
    };
    let export: ExportData = match serde_json::from_value(data) {
        Ok(export) => export,
        Err(err) => {
            let payload = AgentErrorPayload::new(
                "protocol_error",
                "export",
                format!("invalid export response: {err}"),
            );
            let _ = emit_frame(&AgentFrame::error(rid, payload));
            return exit_code_for_error("protocol_error");
        }
    };

    if let Err((code, message)) = write_export_file(&out, &parent, &export.content) {
        let payload = AgentErrorPayload::new(code, "export", message);
        let _ = emit_frame(&AgentFrame::error(rid, payload));
        return exit_code_for_error(code);
    }

    let result = ExportResult {
        path: out.to_string_lossy().to_string(),
        format: export.format,
        last_seq: export.last_seq,
        segment_count: export.segment_count,
    };
    match serde_json::to_value(&result) {
        Ok(value) => finish_simple(rid, Ok(value)),
        Err(err) => {
            let payload = AgentErrorPayload::new(
                "internal",
                "export",
                format!("failed to serialize export receipt: {err}"),
            );
            let _ = emit_frame(&AgentFrame::error(rid, payload));
            exit_code_for_error("internal")
        }
    }
}

fn write_export_file(
    out: &Path,
    parent: &Path,
    content: &str,
) -> Result<(), (&'static str, String)> {
    let mut temp = NamedTempFile::new_in(parent).map_err(|err| {
        (
            "export_failed",
            format!("failed to create temporary export file: {err}"),
        )
    })?;
    temp.write_all(content.as_bytes()).map_err(|err| {
        (
            "export_failed",
            format!("failed to write temporary export file: {err}"),
        )
    })?;
    temp.as_file().sync_all().map_err(|err| {
        (
            "export_failed",
            format!("failed to sync temporary export file: {err}"),
        )
    })?;
    match temp.persist_noclobber(out) {
        Ok(_) => Ok(()),
        Err(err) => {
            if err.error.kind() == io::ErrorKind::AlreadyExists {
                Err((
                    "export_target_exists",
                    format!("export target already exists: {}", out.display()),
                ))
            } else {
                Err((
                    "export_failed",
                    format!("failed to persist export file: {}", err.error),
                ))
            }
        }
    }
}

fn desktop_exe_sibling() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("localscribe-desktop.exe"))
}

fn daemon_start(
    data_dir: &Path,
    portable_flag: bool,
    expected_server_exe: Option<&Path>,
) -> i32 {
    let expected_owned = expected_server_exe.map(Path::to_path_buf);
    let deadline = Instant::now() + Duration::from_secs(10);
    let (probe_rid, probe) = call_request_with_deadline(
        data_dir,
        AgentRequest::Status,
        false,
        expected_owned.clone(),
        Some(deadline),
    );
    match probe {
        Ok(data) => {
            return finish_simple(probe_rid, Ok(data));
        }
        Err(error) if error.code == "daemon_not_running" => {}
        Err(error) => {
            let code = exit_code_for_error(&error.code);
            let _ = emit_frame(&AgentFrame::error(probe_rid, error));
            return code;
        }
    }

    let Some(desktop_exe) = desktop_exe_sibling() else {
        return fail(
            "daemon_not_running",
            "daemon",
            "cannot determine desktop executable path beside current executable",
        );
    };
    if !desktop_exe.is_file() {
        return fail(
            "daemon_not_running",
            "daemon",
            format!(
                "desktop executable not found beside CLI: {}",
                desktop_exe.display()
            ),
        );
    }

    let exe_dir = desktop_exe.parent();
    let pass_portable = portable_flag || portable_root(exe_dir, false).is_some();
    let mut command = Command::new(&desktop_exe);
    command.arg("--autostart");
    if pass_portable {
        command.arg("--portable");
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Err(err) = command.spawn() {
        return fail(
            "connection_failed",
            "daemon",
            format!("failed to spawn {}: {err}", desktop_exe.display()),
        );
    }

    loop {
        let (rid, result) = call_request_with_deadline(
            data_dir,
            AgentRequest::Status,
            false,
            expected_owned.clone(),
            Some(deadline),
        );
        match result {
            Ok(data) => {
                let ok = emit_frame(&AgentFrame::Result {
                    request_id: rid,
                    ok: true,
                    data,
                });
                return if ok { 0 } else { 1 };
            }
            Err(error) => {
                if error.code != "daemon_not_running" {
                    let code = exit_code_for_error(&error.code);
                    let _ = emit_frame(&AgentFrame::error(rid, error));
                    return code;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    let payload = AgentErrorPayload::new(
                        "timeout",
                        "daemon",
                        "timed out waiting for daemon to become ready",
                    );
                    let code = exit_code_for_error("timeout");
                    let _ = emit_frame(&AgentFrame::error(rid, payload));
                    return code;
                }
                std::thread::sleep(Duration::from_millis(150).min(remaining));
                continue;
            }
        }
    }
}

#[cfg(debug_assertions)]
fn maybe_run_test_stub() -> bool {
    if std::env::var(TEST_STUB_ENV).ok().as_deref() != Some("1") {
        return false;
    }
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if !args.iter().any(|arg| arg == "--autostart") {
        return false;
    }
    run_test_stub(&args);
    true
}

#[cfg(debug_assertions)]
fn env_millis(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(default)
}

#[cfg(debug_assertions)]
fn run_test_stub(args: &[std::ffi::OsString]) {
    use localscribe_agent_ipc::{start_server, AgentHandler};
    use std::sync::Arc;

    let portable = args.iter().any(|arg| arg == "--portable");
    let data_dir = resolve_data_dir(portable);
    let delay = env_millis("LOCALSCRIBE_CLI_TEST_STUB_DELAY_MS", 0);
    let lifetime = env_millis("LOCALSCRIBE_CLI_TEST_STUB_LIFETIME_MS", 1500);
    println!("LOCALSCRIBE_CLI_TEST_STUB_STDOUT_SENTINEL");
    let _ = io::stdout().flush();
    if delay > 0 {
        std::thread::sleep(Duration::from_millis(delay));
    }
    let data_dir_for_handler = data_dir.clone();
    let handler: AgentHandler = Arc::new(move |envelope, _responder| {
        match envelope.request {
            AgentRequest::Status => Ok(serde_json::json!({
                "pid": std::process::id(),
                "version": env!("CARGO_PKG_VERSION"),
                "data_dir": data_dir_for_handler.to_string_lossy(),
                "portable": portable,
                "window_open": false,
                "closing": false,
                "active_jobs": [],
                "status": {}
            })),
            _ => Err(AgentErrorPayload::new(
                "invalid_argument",
                "ipc",
                "test stub only supports status",
            )),
        }
    });
    let mut handle = match start_server(&data_dir, handler) {
        Ok(handle) => handle,
        Err(err) => {
            eprintln!("test stub failed to start server: {}", err.message);
            std::process::exit(1);
        }
    };
    std::thread::sleep(Duration::from_millis(lifetime));
    handle.shutdown();
    std::thread::sleep(Duration::from_millis(20));
    std::process::exit(0);
}
