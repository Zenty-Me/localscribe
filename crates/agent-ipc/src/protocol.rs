use localscribe_protocol::{
    AiNoteTemplate, AppError, DeviceChoice, ExportFormat, ModelInfo, RuntimeStatus, SessionRow,
    StatusPayload, WireEvent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const AGENT_PROTOCOL_VERSION: u32 = 1;
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct AgentRequestEnvelope {
    pub v: u32,
    pub request_id: String,
    pub request: AgentRequest,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireRequestEnvelope {
    v: u32,
    request_id: String,
    op: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    args: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentRequest {
    Status,
    Devices,
    Models,
    Open,
    DaemonQuit,
    RecordStart {
        #[serde(default)]
        device: Option<DeviceChoice>,
        #[serde(default)]
        title: Option<String>,
    },
    RecordPause {
        session_id: String,
        generation: u64,
    },
    RecordResume {
        session_id: String,
        generation: u64,
        #[serde(default)]
        device: Option<DeviceChoice>,
    },
    RecordStop {
        session_id: String,
        generation: u64,
    },
    RecordWatch {
        session_id: String,
    },
    SessionList {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        cursor: Option<String>,
        #[serde(default)]
        limit: Option<u32>,
    },
    SessionGet {
        session_id: String,
        #[serde(default)]
        before_cursor: Option<String>,
        #[serde(default, with = "localscribe_protocol::opt_seq_serde")]
        as_of_seq: Option<u64>,
        #[serde(default)]
        limit: Option<u32>,
    },
    SessionExport {
        session_id: String,
        format: ExportFormat,
        #[serde(default, with = "localscribe_protocol::opt_seq_serde")]
        as_of_seq: Option<u64>,
    },
    NoteList {
        session_id: String,
    },
    NoteGenerate {
        session_id: String,
        #[serde(default)]
        template: Option<AiNoteTemplate>,
        #[serde(default)]
        stream: bool,
    },
    VideoImport {
        url: String,
        #[serde(default)]
        stream: bool,
    },
}

impl AgentRequestEnvelope {
    pub fn new(request_id: impl Into<String>, request: AgentRequest) -> Self {
        Self {
            v: AGENT_PROTOCOL_VERSION,
            request_id: request_id.into(),
            request,
        }
    }

    pub fn to_json_line(&self) -> Result<String, AgentErrorPayload> {
        let value = serde_json::to_value(&self.request)
            .map_err(|e| AgentErrorPayload::new("protocol_error", "ipc", format!("serialize request: {e}")))?;
        let obj = value.as_object().ok_or_else(|| {
            AgentErrorPayload::new("protocol_error", "ipc", "serialized request is not an object")
        })?;
        let op = obj
            .get("op")
            .and_then(Value::as_str)
            .ok_or_else(|| AgentErrorPayload::new("protocol_error", "ipc", "missing op"))?
            .to_string();
        let args = obj.get("args").cloned();
        let wire = WireRequestEnvelope {
            v: self.v,
            request_id: self.request_id.clone(),
            op,
            args,
        };
        let mut line = serde_json::to_string(&wire)
            .map_err(|e| AgentErrorPayload::new("protocol_error", "ipc", format!("encode envelope: {e}")))?;
        line.push('\n');
        Ok(line)
    }

    pub fn parse_json_line(line: &str) -> Result<Self, (Option<String>, AgentErrorPayload)> {
        let wire: WireRequestEnvelope = serde_json::from_str(line).map_err(|e| {
            (
                None,
                AgentErrorPayload::new("protocol_error", "ipc", format!("invalid request frame: {e}")),
            )
        })?;
        let req_id = Some(wire.request_id.clone());
        if wire.request_id.trim().is_empty() {
            return Err((
                None,
                AgentErrorPayload::new("invalid_argument", "ipc", "request_id must not be empty"),
            ));
        }
        if wire.v != AGENT_PROTOCOL_VERSION {
            return Err((
                req_id,
                AgentErrorPayload::new(
                    "version_mismatch",
                    "ipc",
                    format!(
                        "unsupported protocol version {} (expected {})",
                        wire.v, AGENT_PROTOCOL_VERSION
                    ),
                ),
            ));
        }
        let mut obj = serde_json::Map::new();
        obj.insert("op".to_string(), Value::String(wire.op));
        if let Some(args) = wire.args {
            obj.insert("args".to_string(), args);
        }
        let request: AgentRequest = serde_json::from_value(Value::Object(obj)).map_err(|e| {
            (
                req_id.clone(),
                AgentErrorPayload::new("invalid_argument", "ipc", format!("invalid request args: {e}")),
            )
        })?;
        Ok(Self {
            v: wire.v,
            request_id: wire.request_id,
            request,
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentFrame {
    Event {
        request_id: String,
        event: AgentEvent,
    },
    Result {
        request_id: String,
        ok: bool,
        data: Value,
    },
    Error {
        request_id: String,
        ok: bool,
        error: AgentErrorPayload,
    },
}

impl AgentFrame {
    pub fn result<T: Serialize>(request_id: impl Into<String>, data: &T) -> serde_json::Result<Self> {
        Ok(Self::Result {
            request_id: request_id.into(),
            ok: true,
            data: serde_json::to_value(data)?,
        })
    }

    pub fn error(request_id: impl Into<String>, error: AgentErrorPayload) -> Self {
        Self::Error {
            request_id: request_id.into(),
            ok: false,
            error,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentEvent {
    Progress {
        job_id: String,
        stage: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        percent: Option<u8>,
    },
    WatchAck {
        subscription_id: String,
        session_id: String,
        #[serde(with = "localscribe_protocol::seq_serde")]
        last_seq: u64,
    },
    WatchEvent {
        event: WireEvent,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentErrorPayload {
    pub code: String,
    pub stage: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default)]
    pub native_code: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outcome_unknown: bool,
}

impl AgentErrorPayload {
    pub fn new(
        code: impl Into<String>,
        stage: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            stage: stage.into(),
            message: message.into(),
            retryable: false,
            native_code: None,
            outcome_unknown: false,
        }
    }

    pub fn with_retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }

    pub fn with_outcome_unknown(mut self, outcome_unknown: bool) -> Self {
        self.outcome_unknown = outcome_unknown;
        self
    }
}

impl From<AppError> for AgentErrorPayload {
    fn from(err: AppError) -> Self {
        let code = serde_json::to_value(err.code)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "internal".to_string());
        let stage = serde_json::to_value(err.stage)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "ipc".to_string());
        Self {
            code,
            stage,
            message: err.message,
            retryable: err.retryable,
            native_code: err.native_code,
            outcome_unknown: false,
        }
    }
}

pub fn exit_code_for_error(code: &str) -> i32 {
    match code {
        "invalid_argument" => 2,
        "daemon_not_running"
        | "connection_failed"
        | "identity_mismatch"
        | "version_mismatch"
        | "protocol_error"
        | "outcome_unknown" => 3,
        "not_found" => 4,
        "busy"
        | "invalid_state"
        | "stale_generation"
        | "stale_client"
        | "export_target_exists"
        | "edit_conflict"
        | "storage_locked"
        | "model_missing" => 5,
        "timeout" => 6,
        "cancelled" => 7,
        _ => 1,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentJobSummary {
    pub job_id: String,
    pub kind: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusResponse {
    pub pid: u32,
    pub version: String,
    pub data_dir: String,
    pub portable: bool,
    pub window_open: bool,
    pub closing: bool,
    pub active_jobs: Vec<AgentJobSummary>,
    pub status: StatusPayload,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsResponse {
    pub models: Vec<ModelInfo>,
    pub runtime: RuntimeStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenResponse {
    pub accepted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonQuitResponse {
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportData {
    pub format: ExportFormat,
    #[serde(with = "localscribe_protocol::seq_serde")]
    pub last_seq: u64,
    pub segment_count: u64,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoImportResult {
    pub session: SessionRow,
    pub used_subtitles: bool,
}
