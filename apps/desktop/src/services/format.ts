import type {
  CutReason,
  InferenceBackend,
  ModelJobPhase,
  RevisionKind,
  SessionState,
  SessionStatus,
  TimelineEntry,
  TimelineEventKind,
} from "@/types/protocol";

function pad2(value: number): string {
  return value.toString().padStart(2, "0");
}

export function recordDisplayTitle(title: string | null | undefined): string {
  const trimmed = (title ?? "").trim();
  if (!trimmed || trimmed === "未命名会话" || trimmed === "未命名录音") {
    return "未命名记录";
  }
  return trimmed;
}

export function formatTimestamp(ms: number): string {
  const safe = Math.max(0, ms);
  const minutes = Math.floor(safe / 60000);
  const seconds = Math.floor((safe % 60000) / 1000);
  return `${pad2(minutes)}:${pad2(seconds)}`;
}

export function formatElapsed(ms: number): string {
  const safe = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(safe / 3600);
  const minutes = Math.floor((safe % 3600) / 60);
  const seconds = safe % 60;
  return `${pad2(hours)}:${pad2(minutes)}:${pad2(seconds)}`;
}

export function formatDateTime(utc: string | null | undefined): string {
  if (!utc) return "—";
  const date = new Date(utc);
  if (Number.isNaN(date.getTime())) return utc;
  return `${date.getFullYear()}-${pad2(date.getMonth() + 1)}-${pad2(date.getDate())} ${pad2(date.getHours())}:${pad2(date.getMinutes())}`;
}

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined) return "—";
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(1)} KB`;
  const mb = kb / 1024;
  if (mb < 1024) return `${mb.toFixed(1)} MB`;
  return `${(mb / 1024).toFixed(2)} GB`;
}

export function formatProgressPercent(bytes: number, total: number | null): number {
  if (!total || total <= 0) return 0;
  return Math.min(100, Math.max(0, Math.round((bytes / total) * 100)));
}

export function sessionStatusLabel(status: SessionStatus): string {
  switch (status) {
    case "loading":
      return "初始化中";
    case "live":
      return "转写中";
    case "pausing":
      return "暂停中";
    case "paused":
      return "已暂停";
    case "stopping":
      return "停止中";
    case "completed":
      return "已完成";
    case "interrupted":
      return "已中断";
    case "error":
      return "出错";
  }
}

export function sessionStateLabel(state: SessionState): string {
  switch (state) {
    case "idle":
      return "空闲";
    case "loading":
      return "初始化中";
    case "live":
      return "正在转写";
    case "pausing":
      return "暂停中";
    case "paused":
      return "已暂停";
    case "stopping":
      return "停止中";
    case "error":
      return "出错";
  }
}

export function sessionStatusBadgeClass(status: SessionStatus): string {
  switch (status) {
    case "live":
      return "badge badge-teal";
    case "completed":
      return "badge badge-ok";
    case "paused":
    case "pausing":
    case "interrupted":
      return "badge badge-warn";
    case "error":
      return "badge badge-danger";
    default:
      return "badge badge-neutral";
  }
}

export function sessionStateBadgeClass(state: SessionState): string {
  switch (state) {
    case "live":
      return "badge badge-teal";
    case "paused":
    case "pausing":
      return "badge badge-warn";
    case "error":
      return "badge badge-danger";
    default:
      return "badge badge-neutral";
  }
}

export function precisionLabel(precision: "int8" | "fp32"): string {
  return precision === "int8" ? "INT8" : "FP32";
}

export function backendDisplayLabel(backend: InferenceBackend | null | undefined): string {
  switch (backend) {
    case "cuda":
      return "GPU (CUDA) · 仅存文字";
    case "mock":
      return "Mock · 仅存文字（测试后端）";
    default:
      return "CPU · 仅存文字";
  }
}

export function shortModelName(modelId: string | null | undefined): string {
  if (!modelId) return "未知模型";
  if (modelId.includes("qwen3-asr")) return "Qwen3-ASR 0.6B";
  if (modelId.includes("sense-voice")) return "SenseVoice";
  if (modelId.includes("whisper-turbo")) return "Whisper Turbo";
  if (modelId.includes("paraformer")) return "Paraformer";
  return modelId;
}

export function formatDurationShort(ms: number | null | undefined): string {
  if (!ms || ms <= 0) return "00:00";
  const totalSec = Math.round(ms / 1000);
  const hours = Math.floor(totalSec / 3600);
  const minutes = Math.floor((totalSec % 3600) / 60);
  const seconds = totalSec % 60;
  if (hours > 0) return `${hours}:${pad2(minutes)}:${pad2(seconds)}`;
  return `${pad2(minutes)}:${pad2(seconds)}`;
}

export function modelPhaseLabel(phase: ModelJobPhase): string {
  switch (phase) {
    case "queued":
      return "排队等待";
    case "downloading":
      return "正在下载";
    case "extracting":
      return "正在解压";
    case "verifying":
      return "校验文件";
    case "probing":
      return "加载探测";
    case "activating":
      return "激活模型";
    case "completed":
      return "已完成";
    case "cancelled":
      return "已取消";
    case "failed":
      return "失败";
  }
}

export function revisionKindLabel(kind: RevisionKind): string {
  switch (kind) {
    case "live":
      return "实时";
    case "refine":
      return "精修";
    case "manual":
      return "手动";
  }
}

export function cutReasonLabel(reason: CutReason): string {
  switch (reason) {
    case "silence":
      return "静音切分";
    case "no_packet":
      return "无音频包";
    case "soft":
      return "软切分";
    case "hard":
      return "硬切分";
    case "pause":
      return "暂停切分";
    case "stop":
      return "停止切分";
    case "gap":
      return "缺口切分";
    case "device_lost":
      return "设备丢失";
  }
}

const LIVE_MARKER_KINDS: ReadonlySet<TimelineEventKind> = new Set([
  "gap",
  "pause",
  "resume",
  "hard_split",
  "session_interrupted",
  "session_error",
]);

export function isStreamMarker(entry: TimelineEntry): boolean {
  return LIVE_MARKER_KINDS.has(entry.kind);
}

export function timelineMarkerLabel(kind: TimelineEventKind): string | null {
  switch (kind) {
    case "gap":
      return "音频缺口";
    case "pause":
      return "暂停转写";
    case "resume":
      return "继续转写";
    case "hard_split":
      return "强制切分";
    case "session_interrupted":
      return "记录中断";
    case "session_error":
      return "记录出错";
    default:
      return null;
  }
}
