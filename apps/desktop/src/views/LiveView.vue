<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useAiStore } from "@/stores/ai";
import { summarizeError, toAppError } from "@/services/errors";
import {
  formatElapsed,
  formatTimestamp,
  isStreamMarker,
  shortModelName,
  timelineMarkerLabel,
} from "@/services/format";
import type {
  DeviceChoice,
  ExportFormat,
  SegmentRow,
  TimelineEntry,
} from "@/types/protocol";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import EditConflictDialog from "@/components/EditConflictDialog.vue";
import AppIcon from "@/components/AppIcon.vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { preferredScrollBehavior } from "@/services/motion";

type StreamItem =
  | { key: string; kind: "segment"; segment: SegmentRow; seqValue: bigint }
  | { key: string; kind: "marker"; entry: TimelineEntry; seqValue: bigint };

const PAGE_SIZE = 80;
const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: "markdown", label: "Markdown (.md)" },
  { format: "txt", label: "纯文本 (.txt)" },
  { format: "srt", label: "字幕 (.srt)" },
  { format: "json", label: "JSON (.json)" },
];
const SPEED_OPTIONS = [
  { label: "1×", value: 100 },
  { label: "1.25×", value: 125 },
  { label: "1.5×", value: 150 },
  { label: "1.75×", value: 175 },
  { label: "2×", value: 200 },
] as const;

const app = useAppStore();
const session = useSessionStore();
const ai = useAiStore();

const selectedDeviceValue = ref<string>("default");
const sessionTitleInput = ref("");
const showOptions = ref(false);
const showExportMenu = ref(false);
const exportButtonEl = ref<HTMLButtonElement | null>(null);
const starting = ref(false);
const actionKind = ref<"pause" | "resume" | "stop" | null>(null);
const refreshingDevices = ref(false);
const exportingFormat = ref<ExportFormat | null>(null);
const confirmingDiscard = ref(false);
const resumeDeviceDirty = ref(false);

const visibleCount = ref(PAGE_SIZE);
const earlierBusy = ref(false);
const autoScroll = ref(true);
const streamScroll = ref<HTMLElement | null>(null);

const editTextareaEl = ref<HTMLTextAreaElement | null>(null);
const activeEditingDraft = computed(() =>
  session.editingDraft && session.editingDraft.sessionId === session.sessionId
    ? session.editingDraft
    : null,
);
const editingId = computed(() => activeEditingDraft.value?.segmentId ?? null);

const now = ref(Date.now());
const accumulatedMs = ref(0);
const liveStartedAt = ref<number | null>(null);
let ticker: number | null = null;
let unregisterOverlay: (() => void) | null = null;

const defaultDevice = computed(() => app.devices.find((d) => d.is_default) ?? null);
const defaultDeviceLabel = computed(() => defaultDevice.value?.name ?? "系统默认输出");
const currentModel = computed(() => app.activeModel);

const setupTarget = computed<"diagnostics" | "models">(() =>
  app.runtimeReady ? "models" : "diagnostics",
);
const startBlockedReason = computed<string | null>(() => {
  if (session.unsavedCount > 0) {
    return `请先处理未保存的 ${session.unsavedCount} 段文字后再开始新录音`;
  }
  if (!app.runtimeReady) return "识别运行库尚未就绪，请先在「设置」中检查";
  if (!app.hasInstalledModel) return "尚未安装语音模型，请先在「设置」中下载或导入模型";
  if (!app.activeModel) return "语音模型尚未激活，请先在「设置」中启用模型";
  return null;
});

const captureLocked = computed(
  () =>
    session.isLive ||
    session.isPaused ||
    session.state === "pausing" ||
    session.state === "stopping",
);
const deviceLocked = computed(
  () =>
    starting.value ||
    session.isLive ||
    session.state === "loading" ||
    session.state === "pausing" ||
    session.state === "stopping",
);
const speedLocked = computed(
  () =>
    starting.value ||
    session.isLive ||
    session.isPaused ||
    session.state === "loading" ||
    session.state === "pausing" ||
    session.state === "stopping",
);
const currentSpeedLabel = computed(
  () => SPEED_OPTIONS.find((opt) => opt.value === app.preferences.playbackSpeedX100)?.label ?? "1×",
);

function onSpeedChange(event: Event): void {
  const value = Number((event.target as HTMLSelectElement).value);
  if (Number.isFinite(value)) {
    app.updatePreferences({ playbackSpeedX100: value });
  }
}

const controlsLocked = computed(
  () =>
    actionKind.value !== null ||
    session.state === "pausing" ||
    session.state === "stopping",
);
const canStart = computed(
  () =>
    startBlockedReason.value === null &&
    !starting.value &&
    (session.state === "idle" || (session.state === "error" && session.sessionId === null)),
);
const showNoSignal = computed(
  () => session.isLive && session.level?.no_signal === true,
);
const listeningDeviceName = computed(
  () => session.active?.device_name ?? defaultDevice.value?.name ?? "默认输出设备",
);
const meterPercent = computed(() => {
  const rms = session.level?.rms ?? 0;
  return Math.min(100, Math.round(Math.pow(Math.max(0, Math.min(1, rms)), 0.55) * 140));
});
const meterScale = computed(() =>
  `scaleX(${((session.isLive ? meterPercent.value : 0) / 100).toFixed(4)})`,
);
const speechActive = computed(() => session.level?.speech_active === true);
const meterActive = computed(() => session.isLive && speechActive.value);
const meterStatus = computed(() => {
  if (!session.isLive) return "等待音频";
  const level = session.level;
  if (level?.no_signal === true) return "无输入信号";
  if (level?.speech_active === true) return "检测到语音";
  if ((level?.rms ?? 0) > 0) return "有声音，等待语音";
  return "等待音频";
});

const visibleSegments = computed(() => {
  const tail = session.segments.slice(-visibleCount.value);
  const draft = activeEditingDraft.value;
  if (!draft) return tail;
  const editingSegment = session.segments.find((segment) => segment.segment_id === draft.segmentId);
  if (!editingSegment) return tail;
  if (tail.some((segment) => segment.segment_id === editingSegment.segment_id)) return tail;
  return [editingSegment, ...tail];
});
const hiddenSegmentCount = computed(() =>
  Math.max(0, session.segments.length - visibleSegments.value.length),
);
const canLoadEarlier = computed(
  () => hiddenSegmentCount.value > 0 || session.nextCursor !== null,
);
const hasExportContent = computed(
  () =>
    session.segments.length > 0 ||
    session.savedCount > 0 ||
    session.stoppedSummary !== null,
);
const elapsedMs = computed(() => {
  const backendElapsed = session.metrics?.elapsed_ms ?? 0;
  if (backendElapsed > 0) return backendElapsed;
  if (liveStartedAt.value !== null) {
    return accumulatedMs.value + Math.max(0, now.value - liveStartedAt.value);
  }
  return accumulatedMs.value;
});
const transcriptEmptyText = computed(() => {
  if (session.isLive) return "正在实时转写，等待第一段文字…";
  if (session.isPaused) return "实时转写已暂停";
  if (session.state === "loading") return "正在加载转写内容…";
  if (session.state === "pausing" || session.state === "stopping") return "正在保存当前内容…";
  return "暂无转写文字";
});
const generatingThisSession = computed(
  () => ai.generating && ai.generatingSessionId === session.sessionId,
);
const lastErrorSummary = computed(() =>
  session.lastError ? summarizeError(session.lastError) : null,
);
const saveErrorSummary = computed(() =>
  session.saveError ? summarizeError(session.saveError) : null,
);

async function refreshSaveStatus(): Promise<void> {
  if (session.saveStatusRefreshing) return;
  await session.refreshSaveStatus();
}

const streamItems = computed<StreamItem[]>(() => {
  const items: StreamItem[] = [];
  const firstVisible = visibleSegments.value[0];
  const firstSeq = firstVisible ? BigInt(firstVisible.created_seq) : null;
  for (const segment of visibleSegments.value) {
    items.push({
      key: `segment:${segment.segment_id}`,
      kind: "segment",
      segment,
      seqValue: BigInt(segment.created_seq),
    });
  }
  const seen = new Set<string>();
  for (const entry of session.timeline) {
    if (!isStreamMarker(entry)) continue;
    if (!timelineMarkerLabel(entry.kind)) continue;
    const seq = BigInt(entry.seq);
    if (firstSeq !== null && seq < firstSeq) continue;
    const key = `marker:${entry.seq}:${entry.kind}`;
    if (seen.has(key)) continue;
    seen.add(key);
    items.push({ key, kind: "marker", entry, seqValue: seq });
  }
  items.sort((a, b) => {
    if (a.seqValue !== b.seqValue) return a.seqValue < b.seqValue ? -1 : 1;
    if (a.kind !== b.kind) return a.kind === "marker" ? -1 : 1;
    return a.key.localeCompare(b.key);
  });
  return items;
});

function deviceChoice(): DeviceChoice {
  return selectedDeviceValue.value === "default"
    ? { kind: "default_multimedia" }
    : { kind: "endpoint", id: selectedDeviceValue.value };
}

function scrollToBottom(smooth = false): void {
  const el = streamScroll.value;
  if (!el) return;
  if (typeof el.scrollTo === "function") {
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? preferredScrollBehavior() : "auto" });
  } else {
    el.scrollTop = el.scrollHeight;
  }
}

function handleStreamScroll(): void {
  const el = streamScroll.value;
  if (!el) return;
  const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
  autoScroll.value = distance <= 48;
}

async function jumpToLatest(): Promise<void> {
  autoScroll.value = true;
  await nextTick();
  scrollToBottom(true);
}

function closeMenusOnOutside(): void {
  showExportMenu.value = false;
}

watch(
  () => session.isLive,
  (live) => {
    if (live) {
      if (liveStartedAt.value === null) liveStartedAt.value = Date.now();
    } else if (liveStartedAt.value !== null) {
      accumulatedMs.value += Math.max(0, Date.now() - liveStartedAt.value);
      liveStartedAt.value = null;
    }
  },
  { immediate: true },
);

function stopTicker(): void {
  if (ticker !== null) {
    window.clearInterval(ticker);
    ticker = null;
  }
}

function syncTicker(): void {
  const active = session.isLive || session.isPaused;
  const visible =
    typeof document === "undefined" || document.visibilityState === "visible";
  if (active && visible) {
    now.value = Date.now();
    if (ticker === null) {
      ticker = window.setInterval(() => {
        now.value = Date.now();
      }, 250);
    }
    return;
  }
  stopTicker();
}

function handleVisibilityChange(): void {
  if (typeof document !== "undefined" && document.visibilityState === "visible") {
    now.value = Date.now();
  }
  syncTicker();
}

watch(
  () => session.isLive || session.isPaused,
  () => {
    syncTicker();
  },
  { immediate: true },
);

watch(selectedDeviceValue, () => {
  if (session.isPaused) resumeDeviceDirty.value = true;
});

watch(
  () => session.isPaused,
  (paused) => {
    if (!paused) resumeDeviceDirty.value = false;
  },
);

watch(
  () => session.unsavedCount,
  (count) => {
    if (count === 0) confirmingDiscard.value = false;
  },
);

watch(
  () => session.sessionId,
  async () => {
    visibleCount.value = PAGE_SIZE;
    autoScroll.value = true;
    accumulatedMs.value = 0;
    liveStartedAt.value = session.isLive ? Date.now() : null;
    now.value = Date.now();
    resumeDeviceDirty.value = false;
    confirmingDiscard.value = false;
    await nextTick();
    if (activeEditingDraft.value) {
      autoScroll.value = false;
      await nextTick();
      focusEditor();
    } else if (session.segments.length > 0) {
      scrollToBottom();
    }
  },
);

watch(
  () => [
    session.segments.length,
    session.partial?.segment_id ?? "",
    session.partial?.update ?? -1,
    session.timeline.length,
    visibleCount.value,
    editingId.value,
  ],
  async () => {
    if (!autoScroll.value) return;
    await nextTick();
    scrollToBottom();
  },
);

onMounted(async () => {
  document.addEventListener("visibilitychange", handleVisibilityChange);
  window.addEventListener("click", closeMenusOnOutside);
  unregisterOverlay = registerOverlayEscape(() => {
    if (document.querySelector('[aria-modal="true"]')) return false;
    if (showExportMenu.value) {
      showExportMenu.value = false;
      void nextTick(() => exportButtonEl.value?.focus());
      return true;
    }
    return false;
  });
  await nextTick();
  if (activeEditingDraft.value) {
    autoScroll.value = false;
    await nextTick();
    focusEditor();
  } else if (session.segments.length > 0 && autoScroll.value) {
    scrollToBottom();
  }
});

onUnmounted(() => {
  stopTicker();
  document.removeEventListener("visibilitychange", handleVisibilityChange);
  window.removeEventListener("click", closeMenusOnOutside);
  unregisterOverlay?.();
});

async function refreshDevices(): Promise<void> {
  if (refreshingDevices.value) return;
  refreshingDevices.value = true;
  try {
    await app.refreshDevices();
  } catch (e) {
    app.pushToast(`刷新设备失败：${toAppError(e).message}`, "error");
  } finally {
    refreshingDevices.value = false;
  }
}

async function start(): Promise<void> {
  if (!canStart.value) return;
  const active = app.activeModel;
  if (!active) return;
  starting.value = true;
  resumeDeviceDirty.value = false;
  const customTitle = sessionTitleInput.value.trim();
  try {
    await session.startSession({
      device: deviceChoice(),
      modelId: active.model.id,
      precision: active.variant.precision,
      asrThreads: app.preferences.asrThreads,
      playbackSpeedX100: app.preferences.playbackSpeedX100,
      title: customTitle || null,
    });
    sessionTitleInput.value = "";
    showOptions.value = false;
  } catch (e) {
    app.pushToast(`开始录音失败：${toAppError(e).message}`, "error");
  } finally {
    starting.value = false;
  }
}

async function pause(): Promise<void> {
  if (controlsLocked.value) return;
  actionKind.value = "pause";
  try {
    await session.pauseSession();
  } catch (e) {
    app.pushToast(`暂停失败：${toAppError(e).message}`, "error");
  } finally {
    actionKind.value = null;
  }
}

async function resume(): Promise<void> {
  if (controlsLocked.value) return;
  actionKind.value = "resume";
  try {
    await session.resumeSession(resumeDeviceDirty.value ? deviceChoice() : null);
    resumeDeviceDirty.value = false;
  } catch (e) {
    app.pushToast(`继续录音失败：${toAppError(e).message}`, "error");
  } finally {
    actionKind.value = null;
  }
}

async function stop(): Promise<void> {
  if (controlsLocked.value) return;
  actionKind.value = "stop";
  try {
    await session.stopSession();
  } catch (e) {
    app.pushToast(`停止录音失败：${toAppError(e).message}`, "error");
  } finally {
    actionKind.value = null;
  }
}

function organizeRecordedSession(): void {
  const id = session.sessionId;
  if (!id) {
    app.setView("history");
    return;
  }
  app.openSessionForOrganize(id, true);
}

function viewRecordedSession(): void {
  const id = session.sessionId;
  if (!id) {
    app.setView("history");
    return;
  }
  app.openSessionForOrganize(id, false, "transcript");
}

function openGeneratingProgress(): void {
  const id = session.sessionId;
  if (!id) return;
  app.openSessionForOrganize(id, false, "ai");
}

async function loadEarlier(): Promise<void> {
  if (hiddenSegmentCount.value > 0) {
    visibleCount.value += PAGE_SIZE;
    return;
  }
  if (!session.nextCursor || earlierBusy.value) return;
  earlierBusy.value = true;
  try {
    await session.loadOlderHistory();
  } catch (e) {
    app.pushToast(`加载更早内容失败：${toAppError(e).message}`, "error");
  } finally {
    earlierBusy.value = false;
  }
}

const overwriteFlowOpen = computed(() =>
  Boolean(session.pendingOverwrite || session.exportFailure),
);
let exportFocusCandidate: HTMLButtonElement | null = null;
let overwriteOpenedFromExport = false;
watch(overwriteFlowOpen, (open) => {
  if (open) {
    if (exportFocusCandidate) overwriteOpenedFromExport = true;
    return;
  }
  if (!overwriteOpenedFromExport) return;
  void nextTick(() => {
    if (overwriteFlowOpen.value) return;
    overwriteOpenedFromExport = false;
    exportFocusCandidate = null;
    const el = exportButtonEl.value;
    if (el && el.isConnected && !el.disabled) el.focus();
  });
});

function disarmExportFocusIfNoDialog(): void {
  if (!overwriteFlowOpen.value && !overwriteOpenedFromExport) {
    exportFocusCandidate = null;
  }
}

async function exportLive(format: ExportFormat): Promise<void> {
  if (session.snapshotSyncPending || session.retryingSave) return;
  exportFocusCandidate = exportButtonEl.value;
  overwriteOpenedFromExport = false;
  showExportMenu.value = false;
  const id = session.sessionId;
  if (!id) {
    disarmExportFocusIfNoDialog();
    return;
  }
  exportingFormat.value = format;
  try {
    await session.exportSession(id, format, {
      title: session.session?.title ?? null,
      expectedLastSeq: session.lastAppliedSeq,
      followLiveSeq: true,
    });
  } catch (e) {
    app.pushToast(`导出失败：${toAppError(e).message}`, "error");
  } finally {
    exportingFormat.value = null;
    disarmExportFocusIfNoDialog();
  }
}

async function saveUnsavedCopy(): Promise<void> {
  try {
    await session.exportUnsaved();
  } catch (e) {
    app.pushToast(`另存未保存文字失败：${toAppError(e).message}`, "error");
  }
}

async function confirmDiscardUnsaved(): Promise<void> {
  confirmingDiscard.value = false;
  await session.discardUnsaved();
}

function setEditorEl(el: unknown): void {
  editTextareaEl.value = el instanceof HTMLTextAreaElement ? el : null;
}

function focusEditor(): void {
  const el = editTextareaEl.value;
  if (!el) return;
  el.focus();
  const end = el.value.length;
  el.setSelectionRange(end, end);
}

function activeEditIsDirty(): boolean {
  const draft = activeEditingDraft.value;
  if (!draft) return false;
  const segment = session.segments.find((item) => item.segment_id === draft.segmentId);
  return !segment || draft.text !== segment.text;
}

async function startEdit(segment: SegmentRow): Promise<void> {
  const draft = activeEditingDraft.value;
  if (draft && draft.segmentId === segment.segment_id) {
    autoScroll.value = false;
    await nextTick();
    focusEditor();
    return;
  }
  if (draft && activeEditIsDirty()) {
    app.pushToast("当前段落有未保存修改，请先保存或取消后再编辑其他段落", "warning");
    return;
  }
  session.startEditingSegment(segment);
  session.clearLastError();
  autoScroll.value = false;
  await nextTick();
  focusEditor();
}

function onEditInput(event: Event): void {
  session.updateEditingText((event.target as HTMLTextAreaElement).value);
}

function cancelEdit(): void {
  session.cancelEditingSegment();
}

async function saveEdit(segment: SegmentRow): Promise<void> {
  const text = (activeEditingDraft.value?.text ?? "").trim();
  if (!text) {
    session.editError = "内容不能为空";
    return;
  }
  session.editError = null;
  const draft = activeEditingDraft.value;
  const base = draft
    ? { baseRev: draft.baseRev, expectedSelectionSeq: draft.expectedSelectionSeq }
    : undefined;
  try {
    const outcome = await session.editSegment(segment, text, base);
    if (outcome?.outcome === "updated") {
      const current = activeEditingDraft.value;
      if (current && current.segmentId === segment.segment_id && current.text.trim() !== text) {
        session.editError = "保存期间内容有新的修改，请再次保存";
        app.pushToast(session.editError, "warning");
        return;
      }
      cancelEdit();
      app.pushToast("段落已保存", "success");
    }
  } catch (e) {
    session.editError = toAppError(e).message;
    app.pushToast(`保存失败：${session.editError}`, "error");
  }
}

async function saveEditFromLatest(): Promise<void> {
  const submitted = activeEditingDraft.value?.text ?? "";
  try {
    const outcome = await session.saveEditFromLatest();
    if (outcome && outcome.outcome === "updated") {
      const current = activeEditingDraft.value;
      if (current && current.text !== submitted) {
        session.editError = "保存期间内容有新的修改，请再次保存";
        app.pushToast(session.editError, "warning");
        return;
      }
      cancelEdit();
      app.pushToast("已基于最新版本保存", "success");
    }
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function adoptLatestEdit(): void {
  const draft = session.editDraft;
  session.adoptLatestEdit();
  if (draft && editingId.value === draft.segment.segment_id) cancelEdit();
  app.pushToast("已采用最新版本", "info");
}

function dismissConflict(): void {
  session.dismissEditConflict();
}
</script>

<template>
  <section class="view live-view-clean">
    <!-- Hero Recorder Bar: ONE primary focus -->
    <section class="panel recorder-bar" aria-label="录音控制">
      <div class="recorder-main-row">
        <div class="recorder-left">
          <template
            v-if="
              session.state === 'idle' ||
              (session.state === 'error' && session.sessionId === null)
            "
          >
            <button
              class="btn btn-primary btn-record"
              type="button"
              :disabled="!canStart"
              @click="start"
            >
              <span class="record-dot" aria-hidden="true"></span>
              {{ starting ? "准备中…" : "开始录音" }}
            </button>
          </template>
          <template v-else-if="session.state === 'loading'">
            <button
              class="btn btn-danger btn-large"
              type="button"
              :disabled="controlsLocked"
              @click="stop"
            >
              {{ actionKind === "stop" ? "取消中…" : "取消" }}
            </button>
          </template>
          <template v-else>
            <button
              v-if="session.isLive"
              class="btn btn-tinted btn-large"
              type="button"
              :disabled="controlsLocked"
              @click="pause"
            >
              {{ actionKind === "pause" ? "暂停中…" : "暂停" }}
            </button>
            <button
              v-if="session.isPaused"
              class="btn btn-primary btn-large"
              type="button"
              :disabled="controlsLocked"
              @click="resume"
            >
              {{ actionKind === "resume" ? "继续中…" : "继续" }}
            </button>
            <button
              class="btn btn-danger btn-large"
              type="button"
              :disabled="controlsLocked"
              @click="stop"
            >
              {{ actionKind === "stop" || session.state === "stopping" ? "保存中…" : "停止" }}
            </button>
          </template>

          <div class="recorder-clock-group">
            <span class="timer num" aria-label="录音时长">{{ formatElapsed(elapsedMs) }}</span>
            <div class="mini-meter" :class="{ active: meterActive }">
              <span class="mini-meter-dot" aria-hidden="true"></span>
              <div class="mini-meter-track" aria-hidden="true">
                <div
                  class="mini-meter-fill"
                  :style="{ transform: meterScale }"
                ></div>
              </div>
              <span class="mini-meter-status">{{ meterStatus }}</span>
            </div>
          </div>
        </div>

        <div class="recorder-right">
          <div class="speed-inline">
            <span
              v-if="speedLocked"
              class="ai-mini-label speed-readonly"
              title="倍速补偿仅可在开始录音前调整，下次录音生效"
            >
              <span class="num">{{ currentSpeedLabel }}</span> 补偿
            </span>
            <label v-else class="speed-select-field">
              <span class="ai-mini-label">倍速补偿</span>
              <select
                class="select select-compact speed-select"
                aria-label="倍速播放补偿"
                :value="app.preferences.playbackSpeedX100"
                title="倍速补偿仅对下次开始录音生效"
                @change="onSpeedChange"
              >
                <option
                  v-for="opt in SPEED_OPTIONS"
                  :key="opt.value"
                  :value="opt.value"
                >
                  {{ opt.label }}
                </option>
              </select>
            </label>
          </div>

          <button
            class="btn btn-tinted btn-small"
            type="button"
            @click="ai.openImportModal()"
          >
            导入视频
          </button>

          <button
            class="btn btn-ghost btn-small"
            type="button"
            :aria-expanded="showOptions"
            @click="showOptions = !showOptions"
          >
            {{ showOptions ? "收起选项" : "设备与标题" }}
          </button>
        </div>
      </div>

      <!-- Quiet collapsible options drawer -->
      <div v-if="showOptions" class="recorder-options-shelf">
        <div class="field">
          <label class="field-label" for="live-device">系统音频输出设备（无需麦克风）</label>
          <div class="device-row">
            <select
              id="live-device"
              v-model="selectedDeviceValue"
              class="select"
              :disabled="deviceLocked"
            >
              <option value="default">默认输出（{{ defaultDeviceLabel }}）</option>
              <option
                v-for="device in app.devices"
                :key="device.id"
                :value="device.id"
              >
                {{ device.name }}{{ device.is_default ? " · 默认" : "" }}
              </option>
            </select>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="refreshingDevices"
              @click="refreshDevices"
            >
              {{ refreshingDevices ? "刷新中…" : "刷新" }}
            </button>
          </div>
        </div>

        <div class="field">
          <label class="field-label" for="live-title">记录标题（可选）</label>
          <input
            id="live-title"
            v-model="sessionTitleInput"
            class="input"
            type="text"
            maxlength="120"
            :disabled="captureLocked"
            placeholder="留空则按首句或生成 AI 笔记时自动命名"
          />
        </div>

        <div class="recorder-model-foot">
          <span class="field-hint">
            当前语音模型：{{ currentModel ? shortModelName(currentModel.model.id) : "未安装" }}
          </span>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            @click="app.openSettings('models')"
          >
            切换模型
          </button>
        </div>
      </div>

      <p v-if="startBlockedReason" class="field-hint field-hint-error recorder-blocked">
        {{ startBlockedReason }}
        <button
          v-if="session.unsavedCount === 0"
          class="btn btn-tinted btn-small"
          type="button"
          @click="app.openSettings(setupTarget)"
        >
          前往设置
        </button>
      </p>
    </section>

    <!-- Contextual alerts only when needed -->
    <div v-if="showNoSignal" class="banner banner-warn" role="status">
      <span>
        无输入信号（监听中：<strong>{{ listeningDeviceName }}</strong>），请确认音视频正在播放。
      </span>
    </div>

    <div v-if="session.lastError" class="banner banner-danger" role="alert">
      <div>
        <span>{{ lastErrorSummary?.title ?? session.lastError.message }}</span>
        <details v-if="lastErrorSummary?.detail" class="error-details">
          <summary>查看详情</summary>
          <span>{{ lastErrorSummary.detail }}</span>
        </details>
      </div>
      <button class="btn btn-ghost btn-small" type="button" @click="session.clearLastError()">
        关闭
      </button>
    </div>

    <div v-if="session.unsavedCount > 0" class="banner banner-danger unsaved-bar" role="alert">
      <div>
        <strong>
          已保存 {{ session.savedCount }} 段，另有 {{ session.unsavedCount }} 段未保存
        </strong>
        <p v-if="session.saveError">
          {{ saveErrorSummary?.title ?? session.saveError.message }}
          <details v-if="saveErrorSummary?.detail" class="error-details">
            <summary>查看详情</summary>
            <span>{{ saveErrorSummary.detail }}</span>
          </details>
        </p>
        <p v-else-if="session.retrySaveNotice" class="field-hint">{{ session.retrySaveNotice }}</p>
      </div>
      <div class="unsaved-actions">
        <button
          class="btn btn-primary btn-small"
          type="button"
          :disabled="session.retryingSave"
          @click="session.retrySave()"
        >
          {{ session.retryingSave ? "正在重试…" : "重试保存" }}
        </button>
        <button
          v-if="session.retrySaveNotice"
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="session.saveStatusRefreshing"
          @click="refreshSaveStatus"
        >
          {{ session.saveStatusRefreshing ? "正在刷新…" : "刷新状态" }}
        </button>
        <button
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="session.exporting"
          @click="saveUnsavedCopy"
        >
          {{ session.exporting ? "正在导出…" : "另存未保存文字" }}
        </button>
        <template v-if="confirmingDiscard">
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="session.discarding"
            @click="confirmingDiscard = false"
          >
            取消
          </button>
          <button
            class="btn btn-danger btn-small"
            type="button"
            :disabled="session.discarding"
            @click="confirmDiscardUnsaved"
          >
            {{ session.discarding ? "正在放弃…" : "确认放弃" }}
          </button>
        </template>
        <button
          v-else
          class="btn btn-danger btn-small"
          type="button"
          :disabled="session.discarding"
          @click="confirmingDiscard = true"
        >
          {{ session.discarding ? "正在放弃…" : `放弃这 ${session.unsavedCount} 段文字` }}
        </button>
      </div>
    </div>

    <div
      v-if="session.unsavedCount === 0 && session.snapshotSyncPending"
      class="banner banner-warn snapshot-sync-bar"
      role="status"
    >
      <div>
        <strong>转写文字已保存，等待同步最新内容</strong>
        <p class="field-hint">
          {{ session.retrySaveNotice ?? "界面尚未同步最新文字，请刷新后再导出。" }}
        </p>
      </div>
      <div class="unsaved-actions">
        <button
          class="btn btn-primary btn-small"
          type="button"
          :disabled="session.saveStatusRefreshing"
          @click="refreshSaveStatus"
        >
          {{ session.saveStatusRefreshing ? "正在刷新…" : "刷新状态" }}
        </button>
      </div>
    </div>

    <!-- Direct Bridge: Stop -> One-click AI Organize -->
    <div
      v-if="
        session.state === 'idle' &&
        session.unsavedCount === 0 &&
        !session.snapshotSyncPending &&
        session.stoppedSummary &&
        session.stoppedSummary.saved_count > 0 &&
        (session.stoppedSummary.unsaved_count ?? 0) === 0
      "
      class="banner banner-ok complete-bridge"
      role="status"
    >
      <div>
        <strong>
          {{
            session.stoppedSummary.end_reason === "silence_timeout"
              ? `长时间未检测到声音，已自动停止录音（已保存 ${session.stoppedSummary.saved_count} 段）`
              : `转写文字已保存，共 ${session.stoppedSummary.saved_count} 段`
          }}
        </strong>
        <p>
          {{
            ai.generating
              ? "另一份笔记正在整理中。"
              : "可立即生成结构化 Markdown 笔记。"
          }}
        </p>
      </div>
      <div class="unsaved-actions">
        <button
          v-if="ai.generating && generatingThisSession"
          class="btn btn-primary"
          type="button"
          @click="openGeneratingProgress"
        >
          查看整理进度
        </button>
        <button v-else-if="ai.generating" class="btn btn-primary" type="button" disabled>
          另一份笔记正在整理中
        </button>
        <button v-else class="btn btn-primary" type="button" @click="organizeRecordedSession">
          <AppIcon name="sparkles" :size="16" />
          生成 AI 笔记
        </button>
        <button class="btn btn-ghost btn-small" type="button" @click="viewRecordedSession">
          查看原文
        </button>
      </div>
    </div>

    <div
      v-else-if="
        session.state === 'idle' &&
        session.unsavedCount === 0 &&
        session.stoppedSummary?.end_reason === 'silence_timeout'
      "
      class="banner banner-info"
      role="status"
    >
      <div>
        <strong>长时间未检测到声音，已自动停止录音</strong>
        <p>本次录音未捕获到有效语音，重新开始即可继续转写。</p>
      </div>
    </div>

    <!-- Clean Full-Height Reading Surface -->
    <section class="panel stream-panel stream-panel-hero">
      <header class="stream-toolbar">
        <div class="toolbar-left">
          <h2 class="panel-title">实时转写</h2>
          <span v-if="session.savedCount > 0" class="field-hint num">
            {{ session.savedCount }} 段
          </span>
          <span v-if="session.syncing" class="badge badge-warn">同步中…</span>
        </div>

        <div v-if="hasExportContent && session.sessionId" class="menu-anchor" @click.stop>
          <button
            ref="exportButtonEl"
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="exportingFormat !== null || session.retryingSave || session.snapshotSyncPending"
            :aria-expanded="showExportMenu"
            @click="showExportMenu = !showExportMenu"
          >
            {{ exportingFormat ? "导出中…" : "导出" }}
            <AppIcon v-if="exportingFormat === null" name="chevron-down" :size="14" />
          </button>
          <div v-if="showExportMenu" class="dropdown-menu dropdown-right" role="menu">
            <button
              v-for="item in EXPORT_FORMATS"
              :key="item.format"
              class="dropdown-item"
              type="button"
              role="menuitem"
              @click="exportLive(item.format)"
            >
              {{ item.label }}
            </button>
          </div>
        </div>
      </header>

      <div class="stream-stage">
        <div
          ref="streamScroll"
          class="stream-scroll stream-scroll-tall"
          @scroll.passive="handleStreamScroll"
        >
          <div v-if="canLoadEarlier" class="load-earlier-wrap">
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="earlierBusy || session.loadingOlder"
              @click="loadEarlier"
            >
              {{
                earlierBusy || session.loadingOlder
                  ? "加载中…"
                  : hiddenSegmentCount > 0
                    ? `显示更早 ${hiddenSegmentCount} 段`
                    : "加载更早内容"
              }}
            </button>
          </div>

          <div
            v-if="
              !session.isLive &&
              !session.isPaused &&
              session.state === 'idle' &&
              !session.stoppedSummary &&
              session.segments.length === 0
            "
            class="stream-empty"
          >
            <div class="empty-wave-mark" aria-hidden="true">
              <span></span><span></span><span></span><span></span><span></span>
            </div>
            <h3 class="empty-title">开始录音</h3>
            <p class="empty-text">
              播放系统声音即可实时转写，也可点击右上角「导入视频」直接解析 YouTube / B 站链接。
            </p>
          </div>

          <div
            v-else-if="streamItems.length === 0 && !session.partial"
            class="state-inline"
          >
            {{ transcriptEmptyText }}
          </div>

          <ol v-else class="transcript-clean-list">
            <template v-for="item in streamItems" :key="item.key">
              <li
                v-if="item.kind === 'segment'"
                class="transcript-row live-transcript-row"
                :class="{ editing: editingId === item.segment.segment_id }"
              >
                <span class="transcript-ts num">{{ formatTimestamp(item.segment.start_ms) }}</span>
                <div class="transcript-body">
                  <template v-if="editingId === item.segment.segment_id">
                    <textarea
                      :ref="setEditorEl"
                      :value="session.editingDraft?.text ?? ''"
                      class="textarea segment-editor"
                      rows="3"
                      aria-label="编辑段落"
                      :readonly="session.editSaving"
                      :aria-busy="session.editSaving"
                      @input="onEditInput"
                    ></textarea>
                    <p v-if="session.editError" class="field-hint field-hint-error">
                      {{ session.editError }}
                    </p>
                    <div class="segment-actions">
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        :disabled="session.editSaving"
                        @click="cancelEdit"
                      >
                        取消
                      </button>
                      <button
                        class="btn btn-primary btn-small"
                        type="button"
                        :disabled="session.editSaving"
                        @click="saveEdit(item.segment)"
                      >
                        {{ session.editSaving ? "保存中…" : "保存" }}
                      </button>
                    </div>
                  </template>
                  <template v-else>
                    <p class="segment-text">{{ item.segment.text }}</p>
                  </template>
                </div>
                <button
                  v-if="editingId !== item.segment.segment_id"
                  class="row-subtle-action"
                  type="button"
                  :disabled="session.editSaving"
                  @click="startEdit(item.segment)"
                >
                  编辑
                </button>
              </li>
              <li v-else class="stream-marker" :class="`marker-${item.entry.kind}`">
                <span class="marker-rule" aria-hidden="true"></span>
                <span class="marker-label">
                  {{ timelineMarkerLabel(item.entry.kind) }}
                  <template v-if="item.entry.kind === 'gap'">
                    · {{ formatTimestamp(item.entry.start_ms) }}–{{
                      formatTimestamp(item.entry.end_ms)
                    }}
                  </template>
                </span>
                <span class="marker-rule" aria-hidden="true"></span>
              </li>
            </template>
          </ol>

          <div v-if="session.partial" class="partial-caption" aria-live="polite">
            <span class="partial-dot" aria-hidden="true"></span>
            <span class="partial-text">{{ session.partial.text }}</span>
          </div>
        </div>

        <button
          v-if="!autoScroll"
          class="btn btn-tinted btn-small back-to-latest"
          type="button"
          @click="jumpToLatest"
        >
          回到最新
        </button>
      </div>
    </section>

    <ConfirmOverwriteDialog />
    <EditConflictDialog
      :draft="session.editDraft"
      :saving="session.editSaving"
      @save-from-latest="saveEditFromLatest"
      @adopt-latest="adoptLatestEdit"
      @dismiss="dismissConflict"
    />
  </section>
</template>
