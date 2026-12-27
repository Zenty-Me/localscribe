import type {
  ActiveSessionInfo,
  AppError,
  AudioLevel,
  BootstrapPayload,
  DeviceInfo,
  ModelInfo,
  ModelProgress,
  RevisionRow,
  RuntimeStatus,
  SegmentRow,
  SessionMetrics,
  SessionRow,
  SnapshotPage,
  StatusPayload,
  SubscriptionAck,
  TimelineEntry,
} from "@/types/protocol";

export const SESSION_ID = "sess-1";
export const MODEL_ID = "sherpa-onnx-streaming-paraformer-bilingual-zh-en";

export function makeRuntime(overrides: Partial<RuntimeStatus> = {}): RuntimeStatus {
  return {
    ready: true,
    runtime_dir: "C:\\LocalScribe\\runtime",
    sherpa_version: "1.11.0",
    ort_version: "1.17.0",
    expected_sherpa_version: "1.11.0",
    expected_ort_version: "1.17.0",
    backend: "cpu",
    files: [
      {
        name: "sherpa-onnx-c-api.dll",
        present: true,
        hash_ok: true,
        path: "C:\\LocalScribe\\runtime\\sherpa-onnx-c-api.dll",
      },
    ],
    error: null,
    ...overrides,
  };
}

export function makeModelInfo(overrides: Partial<ModelInfo> = {}): ModelInfo {
  return {
    id: MODEL_ID,
    name: "Paraformer 流式中英双语",
    version: "2024-03-09-8e40c432",
    languages: ["zh", "en"],
    sample_rate: 16000,
    license: "Apache-2.0",
    description: "低延迟 CPU 实时转写",
    install_dir: "C:\\LocalScribe\\models\\paraformer",
    variants: [
      {
        precision: "int8",
        recommended: true,
        total_bytes: 237202501,
        installed: true,
        active: true,
        files: [],
      },
      {
        precision: "fp32",
        recommended: false,
        total_bytes: 864888677,
        installed: false,
        active: false,
        files: [],
      },
    ],
    ...overrides,
  };
}

export function makeSession(overrides: Partial<SessionRow> = {}): SessionRow {
  return {
    id: SESSION_ID,
    title: "测试会话",
    started_utc: "2026-12-01T10:00:00Z",
    ended_utc: null,
    status: "live",
    model_id: MODEL_ID,
    model_version: "2024-03-09-8e40c432",
    precision: "int8",
    backend: "cpu",
    last_seq: "0",
    last_committed_ms: 0,
    segment_count: 0,
    gap_count: 0,
    end_reason: null,
    ...overrides,
  };
}

export function makeActive(overrides: Partial<ActiveSessionInfo> = {}): ActiveSessionInfo {
  return {
    session_id: SESSION_ID,
    generation: 1,
    epoch: 1,
    device_id: "default",
    device_name: "扬声器 (Realtek)",
    model_id: MODEL_ID,
    precision: "int8",
    backend: "cpu",
    state: "live",
    last_seq: "0",
    unsaved_count: 0,
    ...overrides,
  };
}

export function makeSegment(overrides: Partial<SegmentRow> = {}): SegmentRow {
  return {
    session_id: SESSION_ID,
    segment_id: "seg-1",
    epoch: 1,
    start_ms: 1000,
    end_ms: 3000,
    created_seq: "2",
    selected_rev: 1,
    selection_seq: "2",
    text: "第一段字幕",
    revision_count: 1,
    cut_reason: "silence",
    estimated: false,
    ...overrides,
  };
}

export function makeRevision(overrides: Partial<RevisionRow> = {}): RevisionRow {
  return {
    session_id: SESSION_ID,
    segment_id: "seg-1",
    rev: 1,
    kind: "live",
    text: "第一段字幕",
    base_rev: null,
    created_seq: "2",
    created_utc: "2026-12-01T10:00:01Z",
    ...overrides,
  };
}

export function makeTimelineEntry(overrides: Partial<TimelineEntry> = {}): TimelineEntry {
  return {
    session_id: SESSION_ID,
    seq: "1",
    kind: "session_created",
    epoch: 1,
    segment_id: null,
    rev: null,
    start_ms: 0,
    end_ms: 0,
    reason: null,
    ...overrides,
  };
}

export function makeMetrics(overrides: Partial<SessionMetrics> = {}): SessionMetrics {
  return {
    elapsed_ms: 5000,
    raw_queue_ms: 0,
    pcm_queue_ms: 0,
    dropped_frames: 0,
    gap_count: 0,
    total_gap_ms: 0,
    decode_rtf: 0.2,
    last_first_token_ms: 120,
    backend: "cpu",
    model_ready: true,
    saved_segments: 1,
    unsaved_segments: 0,
    ...overrides,
  };
}

export function makeLevel(overrides: Partial<AudioLevel> = {}): AudioLevel {
  return {
    rms: 0.1,
    peak: 0.3,
    speech_prob: 0.9,
    speech_active: true,
    no_signal: false,
    ...overrides,
  };
}

export function makeSnapshot(overrides: Partial<SnapshotPage> = {}): SnapshotPage {
  return {
    session: makeSession(),
    last_seq: "10",
    segments: [],
    next_cursor: null,
    timeline: [],
    ...overrides,
  };
}

export function makeStatus(overrides: Partial<StatusPayload> = {}): StatusPayload {
  return {
    state: "idle",
    active: null,
    current_partial: null,
    metrics: null,
    unsaved_count: 0,
    ...overrides,
  };
}

export function makeSubscriptionAck(
  overrides: Partial<SubscriptionAck> = {},
): SubscriptionAck {
  return {
    subscription_id: "sub-1",
    state: "live",
    active: makeActive(),
    current_partial: null,
    last_seq: "10",
    ...overrides,
  };
}

export function makeBootstrap(overrides: Partial<BootstrapPayload> = {}): BootstrapPayload {
  return {
    protocol_version: 1,
    client_id: "client-1",
    state: "idle",
    active: null,
    runtime: makeRuntime(),
    models: [makeModelInfo()],
    recovered_sessions: [],
    ...overrides,
  };
}

export function makeDevice(overrides: Partial<DeviceInfo> = {}): DeviceInfo {
  return {
    id: "dev-default",
    name: "扬声器 (Realtek)",
    is_default: true,
    sample_rate: 48000,
    channels: 2,
    ...overrides,
  };
}

export function makeAppError(
  code: AppError["code"],
  message: string,
  stage: AppError["stage"] = "ipc",
): AppError {
  return {
    code,
    stage,
    message,
    retryable: false,
    native_code: null,
  };
}

export function makeProgress(overrides: Partial<ModelProgress> = {}): ModelProgress {
  return {
    job_id: "job-1",
    model_id: MODEL_ID,
    precision: "int8",
    phase: "queued",
    file: null,
    bytes: 0,
    total: null,
    message: null,
    error: null,
    ...overrides,
  };
}
