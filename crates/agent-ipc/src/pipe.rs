use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use localscribe_protocol::{AppError, AppResult, ErrorCode, Stage};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch, Notify, Semaphore};

use crate::paths::data_dir_hash;
use crate::protocol::{
    AgentErrorPayload, AgentEvent, AgentFrame, AgentRequestEnvelope, MAX_REQUEST_BYTES,
    MAX_RESPONSE_BYTES,
};

#[cfg(windows)]
use std::os::windows::io::AsRawHandle;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CancelIoEx(hfile: *mut std::ffi::c_void, lpoverlapped: *const std::ffi::c_void) -> i32;
}

#[cfg(windows)]
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions};

#[cfg(windows)]
use windows::core::{PCWSTR, PWSTR};
#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
#[cfg(windows)]
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    SDDL_REVISION_1,
};
#[cfg(windows)]
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
#[cfg(windows)]
use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
#[cfg(windows)]
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};

pub const IO_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_CONCURRENT_CONNS: usize = 16;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_PIPE_BUSY: i32 = 231;

// Avoid depending on Win32_Storage_FileSystem for these two flag values.
#[cfg(windows)]
const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;

pub type AgentHandler = Arc<
    dyn Fn(AgentRequestEnvelope, AgentResponder) -> Result<serde_json::Value, AgentErrorPayload>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct AgentResponder {
    request_id: String,
    tx: mpsc::Sender<AgentFrame>,
    cancel: Arc<AtomicBool>,
}

impl AgentResponder {
    pub fn new(
        request_id: String,
        tx: mpsc::Sender<AgentFrame>,
        cancel: Arc<AtomicBool>,
    ) -> Self {
        Self {
            request_id,
            tx,
            cancel,
        }
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn try_send_event(&self, event: AgentEvent) -> bool {
        if self.tx.is_closed() {
            return false;
        }
        let frame = AgentFrame::Event {
            request_id: self.request_id.clone(),
            event,
        };
        match self.tx.try_send(frame) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => true,
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }

    pub fn try_send_critical_event(&self, event: AgentEvent) -> Result<(), bool> {
        if self.tx.is_closed() {
            return Err(false);
        }
        let frame = AgentFrame::Event {
            request_id: self.request_id.clone(),
            event,
        };
        match self.tx.try_send(frame) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => Err(true),
            Err(mpsc::error::TrySendError::Closed(_)) => Err(false),
        }
    }

    pub fn send_event_blocking(&self, event: AgentEvent) -> bool {
        let frame = AgentFrame::Event {
            request_id: self.request_id.clone(),
            event,
        };
        self.tx.blocking_send(frame).is_ok()
    }

    pub fn cancel_flag(&self) -> Arc<AtomicBool> {
        self.cancel.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

pub struct PipeServerHandle {
    shutdown: Option<oneshot::Sender<()>>,
    pipe_name: String,
}

impl PipeServerHandle {
    pub fn new(pipe_name: String, shutdown: oneshot::Sender<()>) -> Self {
        Self {
            shutdown: Some(shutdown),
            pipe_name,
        }
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for PipeServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Debug, Clone, Default)]
pub struct ClientVerifyOptions {
    pub expected_server_exe: Option<PathBuf>,
}

#[cfg(windows)]
pub fn pipe_name(data_dir: &Path) -> AppResult<String> {
    let sid = current_user_sid_string().map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("failed to resolve current user SID: {e}"),
        )
    })?;
    Ok(format!(
        "\\\\.\\pipe\\LocalScribe.{}.{}",
        sid,
        data_dir_hash(data_dir)
    ))
}

#[cfg(not(windows))]
pub fn pipe_name(_data_dir: &Path) -> AppResult<String> {
    Err(AppError::new(
        ErrorCode::Internal,
        Stage::Ipc,
        "agent pipe is only supported on Windows",
    ))
}

#[cfg(windows)]
pub fn start_server(data_dir: &Path, handler: AgentHandler) -> AppResult<PipeServerHandle> {
    let name = pipe_name(data_dir)?;
    let sid = current_user_sid_string().map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("failed to resolve current user SID: {e}"),
        )
    })?;

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let thread_name = name.clone();
    std::thread::Builder::new()
        .name("localscribe-agent-ipc".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .thread_name("localscribe-agent-io")
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = ready_tx.send(Err(AppError::new(
                        ErrorCode::Internal,
                        Stage::Ipc,
                        format!("failed to create agent IPC runtime: {e}"),
                    )));
                    return;
                }
            };
            runtime.block_on(serve_windows(
                thread_name,
                sid,
                handler,
                shutdown_rx,
                ready_tx,
            ));
        })
        .map_err(|e| {
            AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                format!("failed to spawn agent IPC thread: {e}"),
            )
        })?;

    match ready_rx.recv_timeout(IO_TIMEOUT) {
        Ok(Ok(())) => Ok(PipeServerHandle::new(name, shutdown_tx)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            "timed out waiting for agent pipe server to start",
        )),
    }
}

#[cfg(not(windows))]
pub fn start_server(_data_dir: &Path, _handler: AgentHandler) -> AppResult<PipeServerHandle> {
    pipe_name(_data_dir)?;
    unreachable!()
}

#[cfg(windows)]
pub fn call_pipe<F>(
    data_dir: &Path,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    mut on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent),
{
    call_pipe_with_options(data_dir, envelope, verify, None, None, |event| {
        on_event(event);
        true
    })
}

#[cfg(windows)]
pub fn call_pipe_with_deadline<F>(
    data_dir: &Path,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    deadline: Option<Instant>,
    on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent) -> bool,
{
    call_pipe_with_options(data_dir, envelope, verify, deadline, None, on_event)
}

#[cfg(windows)]
pub fn call_pipe_with_options<F>(
    data_dir: &Path,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
    on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent) -> bool,
{
    let name = pipe_name(data_dir).map_err(|e| {
        AgentErrorPayload::new("connection_failed", "ipc", e.message)
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| {
            AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to create client runtime: {e}"),
            )
        })?;
    runtime.block_on(call_pipe_async(
        &name, envelope, verify, deadline, cancel, on_event,
    ))
}

#[cfg(not(windows))]
pub fn call_pipe<F>(
    data_dir: &Path,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    mut on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent),
{
    call_pipe_with_options(data_dir, envelope, verify, None, None, |event| {
        on_event(event);
        true
    })
}

#[cfg(not(windows))]
pub fn call_pipe_with_deadline<F>(
    data_dir: &Path,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    deadline: Option<Instant>,
    on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent) -> bool,
{
    call_pipe_with_options(data_dir, envelope, verify, deadline, None, on_event)
}

#[cfg(not(windows))]
pub fn call_pipe_with_options<F>(
    _data_dir: &Path,
    _envelope: &AgentRequestEnvelope,
    _verify: &ClientVerifyOptions,
    _deadline: Option<Instant>,
    _cancel: Option<Arc<AtomicBool>>,
    _on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent) -> bool,
{
    Err(AgentErrorPayload::new(
        "connection_failed",
        "ipc",
        "agent pipe is only supported on Windows",
    ))
}

fn timeout_error(message: &str) -> AgentErrorPayload {
    AgentErrorPayload::new("timeout", "ipc", message)
}

fn remaining_budget(
    deadline: Option<Instant>,
    error_message: &str,
) -> Result<Option<Duration>, AgentErrorPayload> {
    match deadline {
        Some(deadline) => {
            let now = Instant::now();
            if now >= deadline {
                Err(timeout_error(error_message))
            } else {
                Ok(Some(deadline - now))
            }
        }
        None => Ok(None),
    }
}

#[cfg(windows)]
async fn call_pipe_async<F>(
    pipe_name: &str,
    envelope: &AgentRequestEnvelope,
    verify: &ClientVerifyOptions,
    deadline: Option<Instant>,
    cancel: Option<Arc<AtomicBool>>,
    mut on_event: F,
) -> Result<serde_json::Value, AgentErrorPayload>
where
    F: FnMut(AgentEvent) -> bool,
{
    let line = envelope.to_json_line()?;
    remaining_budget(deadline, "timed out connecting to agent pipe")?;
    let mut client = open_client(pipe_name, deadline).await?;
    verify_server(&client, verify.expected_server_exe.as_deref())?;
    let write_budget = match remaining_budget(deadline, "timed out writing agent request")? {
        Some(remaining) => remaining.min(IO_TIMEOUT),
        None => IO_TIMEOUT,
    };

    let mut pending = Vec::new();
    let write_result = tokio::time::timeout(write_budget, async {
        client.write_all(line.as_bytes()).await?;
        client.flush().await?;
        Ok::<(), std::io::Error>(())
    })
    .await;

    match write_result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            // The server may have sent a busy Error frame and closed before we wrote.
            let busy_read_budget = match deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(timeout_error("timed out reading agent response"));
                    }
                    Duration::from_millis(500).min(remaining)
                }
                None => Duration::from_millis(500),
            };
            let mut frame_line = pending;
            if let Ok(Ok(Some(response))) = tokio::time::timeout(
                busy_read_budget,
                read_line_limited(&mut client, &mut frame_line, MAX_RESPONSE_BYTES),
            )
            .await
            {
                if let Ok(frame) = serde_json::from_slice::<AgentFrame>(&response) {
                    if let AgentFrame::Error { error, .. } = frame {
                        return Err(error);
                    }
                }
            }
            return Err(AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to write agent request: {e}"),
            )
            .with_retryable(true));
        }
        Err(_) => {
            return Err(timeout_error("timed out writing agent request"));
        }
    }

    loop {
        let read_result = if cancel.is_none() && deadline.is_none() {
            read_line_limited(&mut client, &mut pending, MAX_RESPONSE_BYTES).await
        } else {
            loop {
                if cancel
                    .as_deref()
                    .is_some_and(|flag| flag.load(Ordering::Acquire))
                {
                    return Err(AgentErrorPayload::new(
                        "broken_pipe",
                        "cli",
                        "stdout closed",
                    ));
                }
                let remaining = remaining_budget(deadline, "timed out reading agent response")?;
                let slice = match remaining {
                    Some(remaining) => remaining.min(Duration::from_millis(100)),
                    None => Duration::from_millis(100),
                };
                match tokio::time::timeout(
                    slice,
                    read_line_limited(&mut client, &mut pending, MAX_RESPONSE_BYTES),
                )
                .await
                {
                    Ok(result) => break result,
                    Err(_) => {
                        if remaining.is_some_and(|remaining| remaining <= slice) {
                            return Err(timeout_error("timed out reading agent response"));
                        }
                    }
                }
            }
        };
        let line = match read_result {
            Ok(Some(line)) => line,
            Ok(None) => return Err(outcome_unknown()),
            Err(err) => return Err(err),
        };
        let frame: AgentFrame = serde_json::from_slice(&line).map_err(|e| {
            AgentErrorPayload::new(
                "protocol_error",
                "ipc",
                format!("invalid response frame: {e}"),
            )
        })?;
        match frame {
            AgentFrame::Event { event, .. } => {
                if !on_event(event) {
                    return Err(AgentErrorPayload::new(
                        "broken_pipe",
                        "cli",
                        "stdout closed",
                    ));
                }
            }
            AgentFrame::Result { ok: true, data, .. } => return Ok(data),
            AgentFrame::Result { ok: false, .. } => {
                return Err(AgentErrorPayload::new(
                    "protocol_error",
                    "ipc",
                    "result frame has ok=false",
                ));
            }
            AgentFrame::Error { error, .. } => return Err(error),
        }
    }
}

#[cfg(not(windows))]
fn outcome_unknown() -> AgentErrorPayload {
    AgentErrorPayload::new(
        "outcome_unknown",
        "ipc",
        "连接在收到最终结果前断开，请先查询 status 确认状态",
    )
    .with_outcome_unknown(true)
}

#[cfg(windows)]
fn outcome_unknown() -> AgentErrorPayload {
    AgentErrorPayload::new(
        "outcome_unknown",
        "ipc",
        "连接在收到最终结果前断开，请先查询 status 确认状态",
    )
    .with_outcome_unknown(true)
}

fn frame_too_large(max_bytes: usize) -> AgentErrorPayload {
    AgentErrorPayload::new(
        "protocol_error",
        "ipc",
        format!("frame exceeds maximum size of {} bytes", max_bytes),
    )
}

async fn read_line_limited<R>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, AgentErrorPayload>
where
    R: AsyncRead + Unpin,
{
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if pos > max_bytes {
                return Err(frame_too_large(max_bytes));
            }
            let mut line: Vec<u8> = buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
        if buf.len() > max_bytes {
            return Err(frame_too_large(max_bytes));
        }
        let mut chunk = [0u8; 8192];
        match reader.read(&mut chunk).await {
            Ok(0) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                return Err(outcome_unknown());
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(outcome_unknown()),
        }
    }
}

#[cfg(windows)]
async fn open_client(
    pipe_name: &str,
    deadline: Option<Instant>,
) -> Result<NamedPipeClient, AgentErrorPayload> {
    let busy_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                return Err(timeout_error("timed out connecting to agent pipe"));
            }
        }
        let mut opts = ClientOptions::new();
        opts.security_qos_flags(SECURITY_IDENTIFICATION);
        match opts.open(pipe_name) {
            Ok(client) => return Ok(client),
            Err(e) => {
                let raw = e.raw_os_error();
                if raw == Some(ERROR_PIPE_BUSY) {
                    let wait_deadline = match deadline {
                        Some(deadline) => deadline.min(busy_deadline),
                        None => busy_deadline,
                    };
                    let now = Instant::now();
                    if now >= wait_deadline {
                        if deadline.is_some_and(|deadline| now >= deadline) {
                            return Err(timeout_error("timed out connecting to agent pipe"));
                        }
                        return Err(AgentErrorPayload::new(
                            "connection_failed",
                            "ipc",
                            format!("named pipe is busy: {e}"),
                        )
                        .with_retryable(true));
                    }
                    tokio::time::sleep(Duration::from_millis(25).min(wait_deadline - now)).await;
                    continue;
                }
                if raw == Some(ERROR_FILE_NOT_FOUND)
                    || e.kind() == std::io::ErrorKind::NotFound
                {
                    return Err(AgentErrorPayload::new(
                        "daemon_not_running",
                        "ipc",
                        format!("LocalScribe daemon is not running: {e}"),
                    ));
                }
                if raw == Some(ERROR_ACCESS_DENIED) {
                    return Err(AgentErrorPayload::new(
                        "identity_mismatch",
                        "ipc",
                        format!("access denied opening agent pipe: {e}"),
                    ));
                }
                return Err(AgentErrorPayload::new(
                    "connection_failed",
                    "ipc",
                    format!("failed to open agent pipe: {e}"),
                )
                .with_retryable(true));
            }
        }
    }
}

#[cfg(windows)]
fn verify_server(
    client: &NamedPipeClient,
    expected_exe: Option<&Path>,
) -> Result<(), AgentErrorPayload> {
    unsafe {
        let raw_handle = HANDLE(client.as_raw_handle());
        let mut pid: u32 = 0;
        GetNamedPipeServerProcessId(raw_handle, &mut pid).map_err(|e| {
            AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to query agent pipe server pid: {e}"),
            )
        })?;

        let process_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .map_err(|e| {
                AgentErrorPayload::new(
                    "connection_failed",
                    "ipc",
                    format!("failed to open agent pipe server process: {e}"),
                )
            })?;
        let _process_guard = HandleGuard(process_handle);

        let mut token = HANDLE::default();
        OpenProcessToken(process_handle, TOKEN_QUERY, &mut token).map_err(|e| {
            AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to open agent pipe server token: {e}"),
            )
        })?;
        let _token_guard = HandleGuard(token);

        let server_sid = token_user_sid_string(token).map_err(|e| {
            AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to read agent pipe server user: {e}"),
            )
        })?;
        let current_sid = current_user_sid_string().map_err(|e| {
            AgentErrorPayload::new(
                "connection_failed",
                "ipc",
                format!("failed to read current user: {e}"),
            )
        })?;
        if server_sid != current_sid {
            return Err(AgentErrorPayload::new(
                "identity_mismatch",
                "ipc",
                "agent pipe server runs under a different user identity",
            ));
        }

        if let Some(expected) = expected_exe {
            let mut buf = vec![0u16; 32768];
            let mut len = buf.len() as u32;
            QueryFullProcessImageNameW(
                process_handle,
                PROCESS_NAME_FORMAT(0),
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .map_err(|e| {
                AgentErrorPayload::new(
                    "connection_failed",
                    "ipc",
                    format!("failed to query agent pipe server executable: {e}"),
                )
            })?;
            let actual = String::from_utf16_lossy(&buf[..len as usize]);
            let expected_str = expected.to_string_lossy();
            if normalize_exe_path(&actual) != normalize_exe_path(&expected_str) {
                return Err(AgentErrorPayload::new(
                    "identity_mismatch",
                    "ipc",
                    format!(
                        "agent pipe server executable mismatch: expected {}, found {}",
                        expected.display(),
                        actual
                    ),
                ));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
struct HandleGuard(HANDLE);

#[cfg(windows)]
impl Drop for HandleGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn normalize_exe_path(path: &str) -> String {
    let mut normalized = path.replace('/', "\\");
    if let Some(rest) = normalized.strip_prefix("\\\\?\\") {
        normalized = rest.to_string();
    }
    normalized.to_lowercase()
}

#[cfg(windows)]
fn current_user_sid_string() -> Result<String, String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
            .map_err(|e| format!("OpenProcessToken: {e}"))?;
        let _guard = HandleGuard(token);
        token_user_sid_string(token)
    }
}

#[cfg(windows)]
fn token_user_sid_string(token: HANDLE) -> Result<String, String> {
    unsafe {
        let mut needed: u32 = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            return Err("GetTokenInformation returned zero size".to_string());
        }
        let mut buffer = vec![0u8; needed as usize];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
            needed,
            &mut needed,
        )
        .map_err(|e| format!("GetTokenInformation: {e}"))?;
        let user = std::ptr::read_unaligned(buffer.as_ptr() as *const TOKEN_USER);
        let mut sid_string = PWSTR(std::ptr::null_mut());
        ConvertSidToStringSidW(user.User.Sid, &mut sid_string)
            .map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
        let result = sid_string
            .to_string()
            .map_err(|e| format!("SID to string: {e}"));
        let _ = LocalFree(Some(HLOCAL(sid_string.0 as *mut std::ffi::c_void)));
        result
    }
}

#[cfg(windows)]
fn create_server_instance(
    pipe_name: &str,
    sid: &str,
    first: bool,
) -> AppResult<NamedPipeServer> {
    let sddl = format!("D:P(A;;GA;;;{sid})");
    let sddl_wide: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl_wide.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )
        .map_err(|e| {
            AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                format!("failed to build agent pipe security descriptor: {e}"),
            )
        })?;
        let _descriptor_guard = SecurityDescriptorGuard(descriptor);
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: windows::core::BOOL(0),
        };
        let mut options = ServerOptions::new();
        options.reject_remote_clients(true);
        options.first_pipe_instance(first);
        options
            .create_with_security_attributes_raw(
                pipe_name,
                &attributes as *const SECURITY_ATTRIBUTES as *mut std::ffi::c_void,
            )
            .map_err(|e| {
                if first && e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                    AppError::new(
                        ErrorCode::AlreadyExists,
                        Stage::Ipc,
                        format!("agent pipe already exists: {e}"),
                    )
                } else {
                    AppError::new(
                        ErrorCode::Internal,
                        Stage::Ipc,
                        format!("failed to create agent pipe instance: {e}"),
                    )
                }
            })
    }
}

#[cfg(windows)]
struct SecurityDescriptorGuard(PSECURITY_DESCRIPTOR);

#[cfg(windows)]
impl Drop for SecurityDescriptorGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

#[cfg(windows)]
async fn serve_windows(
    pipe_name: String,
    sid: String,
    handler: AgentHandler,
    mut shutdown_rx: oneshot::Receiver<()>,
    ready_tx: std::sync::mpsc::Sender<AppResult<()>>,
) {
    let semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_CONNS));
    let (shutdown_tx, shutdown_rx_conn) = watch::channel(false);
    let mut current = match create_server_instance(&pipe_name, &sid, true) {
        Ok(server) => server,
        Err(e) => {
            let _ = ready_tx.send(Err(e));
            return;
        }
    };
    if ready_tx.send(Ok(())).is_err() {
        return;
    }

    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown_rx => break,
            result = current.connect() => {
                match result {
                    Ok(()) => {
                        match create_server_instance(&pipe_name, &sid, false) {
                            Ok(next) => {
                                let connected = std::mem::replace(&mut current, next);
                                let sem = semaphore.clone();
                                let h = handler.clone();
                                let shutdown = shutdown_rx_conn.clone();
                                tokio::spawn(async move {
                                    handle_connection(connected, sem, h, shutdown).await;
                                });
                            }
                            Err(e) => {
                                eprintln!("[agent-ipc] failed to create next pipe instance: {e}");
                                break;
                            }
                        }
                    }
                    Err(e) => {
                        let shutting_down = shutdown_rx.try_recv().is_ok();
                        if !shutting_down {
                            eprintln!("[agent-ipc] pipe accept failed: {e}");
                        }
                        break;
                    }
                }
            }
        }
    }
    let _ = shutdown_tx.send(true);
}

#[cfg(windows)]
fn frame_line(request_id: &str, payload: AgentErrorPayload) -> Vec<u8> {
    let frame = AgentFrame::error(request_id, payload);
    let mut line = serde_json::to_string(&frame).unwrap_or_else(|_| {
        "{\"type\":\"error\",\"request_id\":\"\",\"ok\":false,\"error\":{\"code\":\"protocol_error\",\"stage\":\"ipc\",\"message\":\"failed to encode response\",\"retryable\":false}}".to_string()
    });
    line.push('\n');
    line.into_bytes()
}

#[cfg(windows)]
fn cancel_and_disconnect(pipe: &NamedPipeServer) {
    unsafe {
        CancelIoEx(HANDLE(pipe.as_raw_handle()).0, std::ptr::null());
    }
    let _ = pipe.disconnect();
}

#[cfg(windows)]
async fn read_pipe_some(pipe: &NamedPipeServer, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        pipe.readable().await?;
        match pipe.try_read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(windows)]
async fn read_line_limited_pipe(
    pipe: &NamedPipeServer,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, AgentErrorPayload> {
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if pos > max_bytes {
                return Err(frame_too_large(max_bytes));
            }
            let mut line: Vec<u8> = buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            return Ok(Some(line));
        }
        if buf.len() > max_bytes {
            return Err(frame_too_large(max_bytes));
        }
        let mut chunk = [0u8; 8192];
        match read_pipe_some(pipe, &mut chunk).await {
            Ok(0) => {
                if buf.is_empty() {
                    return Ok(None);
                }
                return Err(outcome_unknown());
            }
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(outcome_unknown()),
        }
    }
}

#[cfg(windows)]
async fn wait_write_idle(pipe: &NamedPipeServer, deadline: Instant) -> bool {
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, pipe.writable()).await {
            Ok(Ok(())) => {}
            _ => return false,
        }
        match pipe.try_write(&[]) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                if remaining.is_zero() {
                    return false;
                }
                return matches!(
                    tokio::time::timeout(remaining, pipe.writable()).await,
                    Ok(Ok(()))
                );
            }
            Err(_) => return false,
        }
    }
}

#[cfg(windows)]
async fn write_bytes_deadline(pipe: &NamedPipeServer, bytes: &[u8]) -> bool {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut offset = 0;
    while offset < bytes.len() {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return false;
        };
        if remaining.is_zero() {
            return false;
        }
        match tokio::time::timeout(remaining, pipe.writable()).await {
            Ok(Ok(())) => {}
            _ => return false,
        }
        match pipe.try_write(&bytes[offset..]) {
            Ok(n) if n > 0 => offset += n,
            Ok(_) => return false,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(_) => return false,
        }
    }
    wait_write_idle(pipe, deadline).await
}

#[cfg(windows)]
async fn reply_and_close(pipe: &NamedPipeServer, line: &[u8]) {
    if !write_bytes_deadline(pipe, line).await {
        cancel_and_disconnect(pipe);
    }
}

#[cfg(windows)]
async fn handle_connection(
    server: NamedPipeServer,
    semaphore: Arc<Semaphore>,
    handler: AgentHandler,
    mut server_shutdown: watch::Receiver<bool>,
) {
    let server = Arc::new(server);
    let permit = match semaphore.try_acquire_owned() {
        Ok(permit) => permit,
        Err(_) => {
            let line = frame_line(
                "",
                AgentErrorPayload::new(
                    "busy",
                    "ipc",
                    format!(
                        "too many concurrent agent connections (limit {})",
                        MAX_CONCURRENT_CONNS
                    ),
                ),
            );
            reply_and_close(&server, &line).await;
            return;
        }
    };

    let mut pending = Vec::new();
    let first_line = match tokio::time::timeout(
        IO_TIMEOUT,
        read_line_limited_pipe(&server, &mut pending, MAX_REQUEST_BYTES),
    )
    .await
    {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => return,
        Ok(Err(err)) => {
            let line = frame_line("", err);
            reply_and_close(&server, &line).await;
            return;
        }
        Err(_) => {
            let line = frame_line(
                "",
                AgentErrorPayload::new("timeout", "ipc", "timed out reading request"),
            );
            reply_and_close(&server, &line).await;
            return;
        }
    };

    let text = match std::str::from_utf8(&first_line) {
        Ok(text) => text,
        Err(_) => {
            let line = frame_line(
                "",
                AgentErrorPayload::new("protocol_error", "ipc", "request is not valid UTF-8"),
            );
            reply_and_close(&server, &line).await;
            return;
        }
    };
    let envelope = match AgentRequestEnvelope::parse_json_line(text) {
        Ok(envelope) => envelope,
        Err((request_id, err)) => {
            let line = frame_line(request_id.as_deref().unwrap_or(""), err);
            reply_and_close(&server, &line).await;
            return;
        }
    };

    let request_id = envelope.request_id.clone();
    let (tx, rx) = mpsc::channel::<AgentFrame>(64);
    let cancel = Arc::new(AtomicBool::new(false));
    let notify = Arc::new(Notify::new());
    let responder = AgentResponder::new(request_id.clone(), tx.clone(), cancel.clone());

    // The handler owns a permit clone so the slot is not released until the
    // blocking closure has actually returned, even after a disconnect.
    let permit = Arc::new(permit);
    let handler_permit = permit.clone();
    let handler_for_task = handler.clone();
    let mut handler_task = tokio::task::spawn_blocking(move || {
        let _permit = handler_permit;
        handler_for_task(envelope, responder)
    });

    let writer_pipe = server.clone();
    let writer_cancel = cancel.clone();
    let writer_notify = notify.clone();
    let writer_request_id = request_id.clone();
    let mut writer_task = tokio::spawn(async move {
        write_frames(
            writer_pipe,
            rx,
            writer_cancel,
            writer_notify,
            writer_request_id,
        )
        .await;
    });

    let watcher_pipe = server.clone();
    let watcher_cancel = cancel.clone();
    let watcher_notify = notify.clone();
    let watcher_task = tokio::spawn(async move {
        let mut buf = [0u8; 1024];
        loop {
            if *server_shutdown.borrow() {
                watcher_cancel.store(true, Ordering::Release);
                watcher_notify.notify_one();
                break;
            }
            tokio::select! {
                changed = server_shutdown.changed() => {
                    if changed.is_err() || *server_shutdown.borrow() {
                        watcher_cancel.store(true, Ordering::Release);
                        watcher_notify.notify_one();
                        break;
                    }
                }
                result = read_pipe_some(&watcher_pipe, &mut buf) => {
                    match result {
                        Ok(0) | Err(_) => {
                            watcher_cancel.store(true, Ordering::Release);
                            watcher_notify.notify_one();
                            break;
                        }
                        Ok(_) => {}
                    }
                }
            }
        }
    });

    let handler_finished = tokio::select! {
        result = &mut handler_task => Some(result),
        _ = &mut writer_task => None,
    };

    match handler_finished {
        Some(result) => {
            let frame = match result {
                Ok(Ok(value)) => match AgentFrame::result(request_id.clone(), &value) {
                    Ok(frame) => frame,
                    Err(e) => AgentFrame::error(
                        request_id.clone(),
                        AgentErrorPayload::new(
                            "internal",
                            "ipc",
                            format!("failed to serialize handler result: {e}"),
                        ),
                    ),
                },
                Ok(Err(err)) => AgentFrame::error(request_id.clone(), err),
                Err(join_err) => AgentFrame::error(
                    request_id.clone(),
                    AgentErrorPayload::new(
                        "internal",
                        "ipc",
                        format!("request handler failed: {join_err}"),
                    ),
                ),
            };
            let _ = tx.send(frame).await;
            drop(tx);
            let _ = writer_task.await;
        }
        None => {
            cancel.store(true, Ordering::Release);
            drop(tx);
            watcher_task.abort();
            cancel_and_disconnect(&server);
            // Never abort the blocking handler: wait until it observes the
            // cancelled responder and actually returns.
            let _ = handler_task.await;
        }
    }
    watcher_task.abort();
    drop(server);
    drop(permit);
}

#[cfg(windows)]
fn frame_request_id(frame: &AgentFrame, fallback: &str) -> String {
    match frame {
        AgentFrame::Event { request_id, .. }
        | AgentFrame::Result { request_id, .. }
        | AgentFrame::Error { request_id, .. } => {
            if request_id.is_empty() {
                fallback.to_string()
            } else {
                request_id.clone()
            }
        }
    }
}

#[cfg(windows)]
async fn write_frames(
    pipe: Arc<NamedPipeServer>,
    mut rx: mpsc::Receiver<AgentFrame>,
    cancel: Arc<AtomicBool>,
    notify: Arc<Notify>,
    request_id: String,
) {
    loop {
        if cancel.load(Ordering::Acquire) {
            return;
        }
        let frame = tokio::select! {
            biased;
            _ = notify.notified() => return,
            frame = rx.recv() => match frame {
                Some(frame) => frame,
                None => return,
            },
        };
        let mut line = match serde_json::to_string(&frame) {
            Ok(line) => line,
            Err(e) => {
                cancel.store(true, Ordering::Release);
                let rid = frame_request_id(&frame, &request_id);
                let error_line = frame_line(
                    &rid,
                    AgentErrorPayload::new(
                        "internal",
                        "ipc",
                        format!("failed to encode response frame: {e}"),
                    ),
                );
                if !write_bytes_deadline(&pipe, &error_line).await {
                    cancel_and_disconnect(&pipe);
                }
                return;
            }
        };
        if line.len() > MAX_RESPONSE_BYTES {
            cancel.store(true, Ordering::Release);
            let rid = frame_request_id(&frame, &request_id);
            let error_line = frame_line(
                &rid,
                AgentErrorPayload::new(
                    "protocol_error",
                    "ipc",
                    "response exceeds 16 MiB limit; use pagination or the desktop app",
                ),
            );
            if !write_bytes_deadline(&pipe, &error_line).await {
                cancel_and_disconnect(&pipe);
            }
            return;
        }
        line.push('\n');
        if !write_bytes_deadline(&pipe, line.as_bytes()).await {
            cancel.store(true, Ordering::Release);
            cancel_and_disconnect(&pipe);
            return;
        }
    }
}
