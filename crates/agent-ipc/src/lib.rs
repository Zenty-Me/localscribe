pub mod paths;
pub mod pipe;
pub mod protocol;

pub use paths::{
    data_dir_hash, default_data_root, normalize_data_dir, portable_root, resolve_data_dir_with,
    wake_window_name,
};
pub use pipe::{
    AgentHandler, AgentResponder, ClientVerifyOptions, IO_TIMEOUT, MAX_CONCURRENT_CONNS,
    PipeServerHandle, call_pipe, call_pipe_with_deadline, call_pipe_with_options, pipe_name,
    start_server,
};
pub use protocol::{
    AGENT_PROTOCOL_VERSION, AgentErrorPayload, AgentEvent, AgentFrame, AgentJobSummary,
    AgentRequest, AgentRequestEnvelope, DaemonQuitResponse, DaemonStatusResponse, ExportData,
    MAX_REQUEST_BYTES, MAX_RESPONSE_BYTES, ModelsResponse, OpenResponse, VideoImportResult,
    exit_code_for_error,
};
