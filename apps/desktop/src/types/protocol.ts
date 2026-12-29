// Frozen single-source TypeScript mirror of crates/protocol & Tauri 2 IPC contract.
// Owned by coordinator — workers must treat this file as READ-ONLY.

export const PROTOCOL_VERSION = 1;

export type SeqString = string; // Decimal u64 string, compare using BigInt(a) vs BigInt(b)

export type ErrorCode =
  | "invalid_argument"
  | "invalid_state"
  | "stale_client"
  | "stale_generation"
  | "not_found"
  | "conflict"
  | "already_exists"
  | "cancelled"
  | "timeout"
  | "device_not_found"
  | "device_unavailable"
  | "device_format_unsupported"
  | "device_lost"
  | "com_init_failed"
  | "audio_pipeline_error"
  | "runtime_missing"
  | "runtime_load_failed"
  | "runtime_arch_mismatch"
  | "runtime_symbol_missing"
  | "runtime_version_mismatch"
  | "runtime_hash_mismatch"
  | "model_missing"
  | "model_invalid"
  | "model_hash_mismatch"
  | "model_download_failed"
  | "model_import_invalid"
  | "asr_init_failed"
  | "asr_inference_failed"
  | "vad_init_failed"
  | "vad_inference_failed"
  | "storage_locked"
  | "storage_io_failed"
  | "storage_corrupt"
  | "export_target_exists"
  | "export_failed"
  | "grant_invalid"
  | "internal";

export type Stage =
  | "bootstrap"
  | "capture"
  | "audio"
  | "vad"
  | "asr"
  | "runtime"
  | "models"
  | "storage"
  | "export"
  | "session"
  | "ipc";

export interface EditConflict {
  session_id: string;
  segment_id: string;
  current_rev: number;
  current_text: string;
  selection_seq: SeqString;
}

export interface AppError {
  code: ErrorCode;
  stage: Stage;
  message: string;
  retryable: boolean;
  native_code: number | null;
  conflict?: EditConflict | null;
}

export type DeviceChoice =
  | { kind: "default_multimedia" }
  | { kind: "endpoint"; id: string };

export interface DeviceInfo {
  id: string;
  name: string;
  is_default: boolean;
  sample_rate: number | null;
  channels: number | null;
}

export type Precision = "int8" | "fp32";
export type InferenceBackend = "cpu" | "cuda" | "mock";

export interface RuntimeFileStatus {
  name: string;
  present: boolean;
  hash_ok: boolean;
  path: string | null;
}

export interface RuntimeStatus {
  ready: boolean;
  runtime_dir: string;
  sherpa_version: string | null;
  ort_version: string | null;
  expected_sherpa_version: string;
  expected_ort_version: string;
  backend: InferenceBackend;
  files: RuntimeFileStatus[];
  error: string | null;
}

export type ModelArch = "streaming_paraformer" | "sense_voice" | "whisper" | "qwen3_asr";
export type ModelFileRole = "encoder" | "decoder" | "model" | "conv_frontend" | "tokenizer" | "tokens";

export interface ModelFileSpec {
  role: ModelFileRole;
  name: string;
  size_bytes: number;
  sha256: string;
}

export type ModelInstallSource =
  | { kind: "official" }
  | { kind: "hf_mirror" }
  | { kind: "custom_https"; base_url: string }
  | { kind: "local_directory"; path: string }
  | { kind: "local_archive"; path: string };

export interface ModelPrecisionInfo {
  precision: Precision;
  recommended: boolean;
  total_bytes: number;
  installed: boolean;
  active: boolean;
  files: ModelFileSpec[];
}

export interface ModelInfo {
  id: string;
  arch?: ModelArch;
  name: string;
  version: string;
  languages: string[];
  sample_rate: number;
  license: string;
  description: string;
  install_dir: string;
  variants: ModelPrecisionInfo[];
}

export type ModelJobPhase =
  | "queued"
  | "downloading"
  | "extracting"
  | "verifying"
  | "probing"
  | "activating"
  | "completed"
  | "cancelled"
  | "failed";

export interface ModelProgress {
  job_id: string;
  model_id: string;
  precision: Precision;
  phase: ModelJobPhase;
  file: string | null;
  bytes: number;
  total: number | null;
  message: string | null;
  error: string | null;
}

export type ModelJobState = ModelProgress;

export type SessionState =
  | "idle"
  | "loading"
  | "live"
  | "pausing"
  | "paused"
  | "stopping"
  | "error";

export type SessionStatus =
  | "loading"
  | "live"
  | "pausing"
  | "paused"
  | "stopping"
  | "completed"
  | "interrupted"
  | "error";

export type RevisionKind = "live" | "refine" | "manual";
export type CutReason =
  | "silence"
  | "no_packet"
  | "soft"
  | "hard"
  | "pause"
  | "stop"
  | "gap"
  | "device_lost";

export type TimelineEventKind =
  | "session_created"
  | "session_renamed"
  | "epoch_opened"
  | "epoch_closed"
  | "segment_committed"
  | "revision_appended"
  | "revision_selected"
  | "pause"
  | "resume"
  | "gap"
  | "hard_split"
  | "session_completed"
  | "session_interrupted"
  | "session_error";

export type ExportFormat = "markdown" | "txt" | "json" | "srt";

export interface GapEvent {
  start_ms: number;
  end_ms: number;
  dropped_frames: number;
  reason: string;
}

export interface SessionRow {
  id: string;
  title: string;
  started_utc: string;
  ended_utc: string | null;
  status: SessionStatus;
  model_id: string;
  model_version: string;
  precision: Precision;
  backend: InferenceBackend;
  last_seq: SeqString;
  last_committed_ms: number;
  segment_count: number;
  gap_count: number;
  end_reason: string | null;
  preview_text?: string | null;
  source_url?: string | null;
  source_platform?: string | null;
}

export interface SegmentRow {
  session_id: string;
  segment_id: string;
  epoch: number;
  start_ms: number;
  end_ms: number;
  created_seq: SeqString;
  selected_rev: number;
  selection_seq: SeqString;
  text: string;
  revision_count: number;
  cut_reason: CutReason;
  estimated: boolean;
}

export interface RevisionRow {
  session_id: string;
  segment_id: string;
  rev: number;
  kind: RevisionKind;
  text: string;
  base_rev: number | null;
  created_seq: SeqString;
  created_utc: string;
}

export interface RevisionChange {
  segment_id: string;
  rev: number;
  selected_rev: number;
  selection_seq: SeqString;
  kind: RevisionKind;
  text: string;
  base_rev: number | null;
}

export interface TimelineEntry {
  session_id: string;
  seq: SeqString;
  kind: TimelineEventKind;
  epoch: number | null;
  segment_id: string | null;
  rev: number | null;
  start_ms: number;
  end_ms: number;
  reason: string | null;
}

export interface AudioLevel {
  rms: number;
  peak: number;
  speech_prob: number;
  speech_active: boolean;
  no_signal: boolean;
}

export interface SessionMetrics {
  elapsed_ms: number;
  raw_queue_ms: number;
  pcm_queue_ms: number;
  dropped_frames: number;
  gap_count: number;
  total_gap_ms: number;
  decode_rtf: number;
  last_first_token_ms: number | null;
  backend: InferenceBackend;
  model_ready: boolean;
  saved_segments: number;
  unsaved_segments: number;
}

export interface PartialCaption {
  session_id: string;
  epoch: number;
  generation: number;
  segment_id: string;
  update: number;
  start_ms: number;
  text: string;
}

export interface ActiveSessionInfo {
  session_id: string;
  generation: number;
  epoch: number;
  device_id: string;
  device_name: string;
  model_id: string;
  precision: Precision;
  backend: InferenceBackend;
  state: SessionState;
  last_seq: SeqString;
  unsaved_count: number;
}

export interface BootstrapPayload {
  protocol_version: number;
  client_id: string;
  state: SessionState;
  active: ActiveSessionInfo | null;
  runtime: RuntimeStatus;
  models: ModelInfo[];
  recovered_sessions: string[];
}

export interface StatusPayload {
  state: SessionState;
  active: ActiveSessionInfo | null;
  current_partial: PartialCaption | null;
  metrics: SessionMetrics | null;
  unsaved_count: number;
}

export interface SubscriptionAck {
  subscription_id: string;
  state: SessionState;
  active: ActiveSessionInfo | null;
  current_partial: PartialCaption | null;
  last_seq: SeqString;
}

export interface OpReceipt {
  request_id: string;
  session_id: string;
  generation: number;
  state: SessionState;
}

export interface StoppedSummary {
  session_id: string;
  generation: number;
  last_seq: SeqString;
  saved_count: number;
  gap_count: number;
  gap_ms: number;
  unsaved_count: number;
  end_reason?: string | null;
}

export interface SessionListPage {
  sessions: SessionRow[];
  next_cursor: string | null;
}

export interface SnapshotPage {
  session: SessionRow;
  last_seq: SeqString;
  segments: SegmentRow[];
  next_cursor: string | null;
  timeline: TimelineEntry[];
}

export type EditSegmentOutcome =
  | {
      outcome: "updated";
      segment: SegmentRow;
      revision: RevisionRow;
      last_seq: SeqString;
    }
  | {
      outcome: "conflict";
      conflict: EditConflict;
    };

export interface PathGrant {
  grant_id: string;
  display_name: string;
  exists: boolean;
}

export interface ExportReceipt {
  path: string;
  format: ExportFormat;
  last_seq: SeqString;
  segment_count: number;
}

export type WireEvent =
  | {
      type: "partial";
      session_id: string;
      epoch: number;
      generation: number;
      segment_id: string;
      update: number;
      start_ms: number;
      text: string;
    }
  | {
      type: "partial_cleared";
      session_id: string;
      epoch: number;
      generation: number;
      segment_id: string;
    }
  | {
      type: "committed";
      session_id: string;
      epoch: number;
      seq: SeqString;
      segment: SegmentRow;
    }
  | {
      type: "revision";
      session_id: string;
      seq: SeqString;
      change: RevisionChange;
    }
  | {
      type: "session_changed";
      session_id: string;
      seq: SeqString;
      session: SessionRow;
    }
  | {
      type: "timeline";
      session_id: string;
      seq: SeqString;
      entry: TimelineEntry;
    }
  | {
      type: "gap";
      session_id: string;
      epoch: number | null;
      seq: SeqString;
      gap: GapEvent;
    }
  | {
      type: "state";
      session_id: string | null;
      epoch: number | null;
      generation: number | null;
      version: number;
      state: SessionState;
      device_name: string | null;
      reason: string | null;
    }
  | {
      type: "stopped";
      summary: StoppedSummary;
    }
  | {
      type: "meter";
      session_id: string;
      generation: number;
      level: AudioLevel;
    }
  | {
      type: "metrics";
      session_id: string;
      generation: number;
      metrics: SessionMetrics;
    }
  | {
      type: "session_deleted";
      session_id: string;
    }
  | {
      type: "error";
      session_id: string | null;
      generation: number | null;
      error: AppError;
    }
  | {
      type: "resync_required";
      session_id: string | null;
    };

// ============================================================================
// Tauri 2 IPC Command Request Payloads (all commands take `{ req }` (+ optional `onEvent`/`onProgress` Channel))
// ============================================================================

export interface SubscribeReq {
  client_id: string;
  session_id: string | null;
}

export interface UnsubscribeReq {
  subscription_id: string;
}

export interface StartSessionReq {
  client_id: string;
  request_id: string;
  device: DeviceChoice;
  model_id: string;
  precision: Precision;
  asr_threads?: number;
  playback_speed_x100?: number;
  title?: string | null;
}

export interface SessionOpReq {
  client_id: string;
  request_id: string;
  session_id: string;
  generation: number;
}

export interface ResumeSessionReq extends SessionOpReq {
  device?: DeviceChoice | null;
}

export interface ListSessionsReq {
  cursor?: string | null;
  limit?: number;
  query?: string | null;
}

export interface RenameSessionReq {
  session_id: string;
  title: string;
  op_id?: string | null;
}

export interface GetSnapshotReq {
  session_id: string;
  before_cursor?: string | null;
  limit?: number;
  as_of_seq?: SeqString | null;
}

export interface GetChangesReq {
  session_id: string;
  after_seq: SeqString;
  limit?: number;
}

export interface ListRevisionsReq {
  session_id: string;
  segment_id: string;
}

export interface EditSegmentReq {
  session_id: string;
  segment_id: string;
  base_rev: number;
  expected_selection_seq: SeqString;
  text: string;
  op_id: string;
}

export interface SelectRevisionReq {
  session_id: string;
  segment_id: string;
  target_rev: number;
  expected_selection_seq: SeqString;
  op_id: string;
}

export interface DeleteSessionReq {
  session_id: string;
  expected_last_seq?: SeqString | null;
}

export interface PickExportTargetReq {
  format: ExportFormat;
  default_name?: string | null;
}

export interface ExportSessionReq {
  session_id: string;
  format: ExportFormat;
  grant_id: string;
  expected_last_seq?: SeqString | null;
  overwrite_confirmed: boolean;
}

export interface ExportUnsavedReq {
  grant_id: string;
  overwrite_confirmed: boolean;
}

export interface PickModelSourceReq {
  kind: "archive" | "folder";
}

export type InstallModelSourceInput =
  | { kind: "official" }
  | { kind: "hf_mirror" }
  | { kind: "custom_https"; base_url: string }
  | { kind: "grant"; grant_id: string };

export interface InstallModelReq {
  model_id: string;
  precision: Precision;
  source: InstallModelSourceInput;
}

export interface ModelJobReq {
  job_id: string;
}

export interface ActivateModelReq {
  model_id: string;
  version: string;
  precision: Precision;
}

// ============================================================================
// AI Structured Markdown Notes & Multi-Provider LLM Config
// ============================================================================

export type AiProviderProtocol = "openai_compatible" | "anthropic" | "gemini";
export type AiNoteTemplate = "auto" | "general" | "tech_video" | "meeting" | "interview";
export type ImageProviderProtocol = "magpie_cli" | "openai_compatible" | "gemini";

export interface ImageGenConfig {
  enabled: boolean;
  protocol: ImageProviderProtocol;
  base_url: string;
  api_key: string;
  model: string;
  size: string;
}

export interface NoteVisualOptions {
  include_keyframes: boolean;
  include_mermaid: boolean;
  include_ai_images: boolean;
  max_keyframes?: number;
  max_ai_images?: number;
}

export interface VideoToolsStatus {
  yt_dlp_path: string | null;
  ffmpeg_path: string | null;
  magpie_path: string | null;
}

export type VideoImportEvent =
  | { type: "started"; job_id: string; url: string }
  | { type: "progress"; job_id: string; stage: string; message: string; percent: number | null }
  | { type: "completed"; job_id: string; session: SessionRow; used_subtitles: boolean }
  | { type: "cancelled"; job_id: string }
  | { type: "error"; job_id: string; error: AppError };

export interface AssetCaptureResult {
  asset_url: string;
  local_path: string;
  caption: string;
}

export interface AiProviderProfile {
  id: string;
  name: string;
  protocol: AiProviderProtocol;
  base_url: string;
  api_key: string;
  model: string;
  temperature: number;
}

export interface AiConfig {
  active_profile_id: string | null;
  default_template: AiNoteTemplate;
  auto_rename_unnamed: boolean;
  profiles: AiProviderProfile[];
  image_gen?: ImageGenConfig | null;
}

export interface AiConnectionTestResult {
  ok: boolean;
  latency_ms: number;
  model: string;
  message: string;
}

export interface NoteActionItem {
  text: string;
  owner: string | null;
  done: boolean;
  timestamp_ms: number | null;
}

export interface NoteTermItem {
  term: string;
  definition: string;
}

export interface NoteStructuredMeta {
  scene: string | null;
  tags: string[];
  highlights: string[];
  action_items: NoteActionItem[];
  terms: NoteTermItem[];
}

export interface SessionNoteRow {
  note_id: string;
  session_id: string;
  template: AiNoteTemplate;
  provider_id: string;
  model: string;
  title: string;
  summary: string;
  markdown: string;
  structured: NoteStructuredMeta | null;
  custom_instruction: string | null;
  source_last_seq: SeqString;
  created_utc: string;
  updated_utc: string;
}

export type AiNoteStreamEvent =
  | { type: "started"; job_id: string; session_id: string; model: string; template: AiNoteTemplate }
  | { type: "chunk"; job_id: string; delta: string }
  | { type: "progress"; job_id: string; message: string }
  | { type: "completed"; job_id: string; note: SessionNoteRow }
  | { type: "cancelled"; job_id: string }
  | { type: "error"; job_id: string; error: AppError };

export interface ListNotesReq {
  session_id: string;
}

export interface GenerateAiNoteReq {
  session_id: string;
  profile_id?: string | null;
  template?: AiNoteTemplate;
  custom_instruction?: string | null;
  visuals?: NoteVisualOptions;
  cookies_browser?: string | null;
}

export interface ImportVideoReq {
  url: string;
  cookies_browser?: string | null;
}

export interface CancelVideoImportReq {
  job_id: string;
}

export interface CaptureVideoFrameReq {
  session_id: string;
  timestamp_ms: number;
  caption?: string | null;
  cookies_browser?: string | null;
}

export interface GenerateNoteImageReq {
  session_id: string;
  prompt: string;
  caption?: string | null;
}

export interface CancelAiNoteReq {
  job_id: string;
}

export interface UpdateNoteReq {
  note_id: string;
  title?: string | null;
  summary?: string | null;
  markdown: string;
  structured?: NoteStructuredMeta | null;
}

export interface DeleteNoteReq {
  note_id: string;
}

export interface ExportNoteReq {
  note_id: string;
  grant_id: string;
  overwrite_confirmed: boolean;
}

export interface AiJobReceipt {
  job_id: string;
}

export interface AckRenderReq {
  session_id: string;
  generation: number;
  segment_id: string;
  update: number;
}

export interface AgentJobSummary {
  job_id: string;
  kind: string;
  source: string;
  session_id?: string | null;
}

export type BackgroundJobSummary = AgentJobSummary;

export interface AgentChangedPayload {
  kind: string;
  session_id?: string | null;
  job_id?: string | null;
}

export interface CloseRequestedPayload {
  source?: "gui" | "agent" | string;
  request_id?: string | null;
}

export interface ConfirmWindowCloseReq {
  source?: string | null;
  request_id?: string | null;
}

export interface CancelWindowCloseReq {
  request_id?: string | null;
}
