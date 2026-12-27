<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useAiStore } from "@/stores/ai";
import { toAppError } from "@/services/errors";
import {
  formatElapsed,
  formatTimestamp,
  isStreamMarker,
  sessionStateLabel,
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

const editingId = ref<string | null>(null);
const editText = ref("");
const editError = ref<string | null>(null);

const now = ref(Date.now());
const startedAt = ref<number | null>(null);
let ticker: number | null = null;

const defaultDevice = computed(() => app.devices.find((d) => d.is_default) ?? null);
const defaultDeviceLabel = computed(() => defaultDevice.value?.name ?? "系统默认输出");
const currentModel = computed(() => app.activeModel);

const startBlockedReason = computed<string | null>(() => {
  if (!app.activeModel) return "尚未安装语音模型，请先在「设置」中下载或导入";
  if (!app.runtimeReady) return "识别引擎未就绪，请先在「设置」中检查";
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
const speechActive = computed(() => session.level?.speech_active === true);

const visibleSegments = computed(() => session.segments.slice(-visibleCount.value));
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
  const metrics = session.metrics;
  if (metrics && metrics.elapsed_ms > 0) return metrics.elapsed_ms;
  if (
    startedAt.value !== null &&
    (session.isLive ||
      session.isPaused ||
      session.state === "pausing" ||
      session.state === "stopping")
  ) {
    return Math.max(0, now.value - startedAt.value);
  }
  return metrics?.elapsed_ms ?? 0;
});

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
    el.scrollTo({ top: el.scrollHeight, behavior: smooth ? "smooth" : "auto" });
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
    if (live && startedAt.value === null) startedAt.value = Date.now();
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
    editingId.value = null;
    editText.value = "";
    editError.value = null;
    visibleCount.value = PAGE_SIZE;
    autoScroll.value = true;
    startedAt.value = null;
    resumeDeviceDirty.value = false;
    confirmingDiscard.value = false;
    if (session.isLive) startedAt.value = Date.now();
    await nextTick();
    scrollToBottom();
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

onMounted(() => {
  ticker = window.setInterval(() => {
    now.value = Date.now();
  }, 250);
  window.addEventListener("click", closeMenusOnOutside);
});

onUnmounted(() => {
  if (ticker !== null) window.clearInterval(ticker);
  window.removeEventListener("click", closeMenusOnOutside);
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
  app.openSessionForOrganize(id, false);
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

async function exportLive(format: ExportFormat): Promise<void> {
  showExportMenu.value = false;
  const id = session.sessionId;
  if (!id) return;
  exportingFormat.value = format;
  try {
    await session.exportSession(id, format, {
      title: session.session?.title ?? null,
      expectedLastSeq: session.lastAppliedSeq,
    });
  } catch (e) {
    app.pushToast(`导出失败：${toAppError(e).message}`, "error");
  } finally {
    exportingFormat.value = null;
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

function startEdit(segment: SegmentRow): void {
  editingId.value = segment.segment_id;
  editText.value = segment.text;
  editError.value = null;
  session.clearLastError();
}

function cancelEdit(): void {
  editingId.value = null;
  editText.value = "";
  editError.value = null;
}

async function saveEdit(segment: SegmentRow): Promise<void> {
  const text = editText.value.trim();
  if (!text) {
    editError.value = "内容不能为空";
    return;
  }
  editError.value = null;
  try {
    const outcome = await session.editSegment(segment, text);
    if (outcome.outcome === "updated") {
      cancelEdit();
      app.pushToast("段落已保存", "success");
    }
  } catch (e) {
    editError.value = toAppError(e).message;
    app.pushToast(`保存失败：${editError.value}`, "error");
  }
}

async function saveEditFromLatest(): Promise<void> {
  try {
    const outcome = await session.saveEditFromLatest();
    if (outcome && outcome.outcome === "updated") {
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
            <div class="mini-meter" :class="{ active: speechActive }">
              <span class="mini-meter-dot" aria-hidden="true"></span>
              <div class="mini-meter-track" aria-hidden="true">
                <div class="mini-meter-fill" :style="{ width: `${meterPercent}%` }"></div>
              </div>
              <span class="mini-meter-status">
                {{ session.isLive ? (speechActive ? "正在收音" : "等待声音") : sessionStateLabel(session.state) }}
              </span>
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
          <label class="field-label" for="live-title">录音标题（可选）</label>
          <input
            id="live-title"
            v-model="sessionTitleInput"
            class="input"
            type="text"
            maxlength="120"
            :disabled="captureLocked"
            placeholder="留空则按首句或 AI 整理自动命名"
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
          class="btn btn-tinted btn-small"
          type="button"
          @click="app.openSettings(app.activeModel ? 'diagnostics' : 'models')"
        >
          前往设置
        </button>
      </p>
    </section>

    <!-- Contextual alerts only when needed -->
    <div v-if="showNoSignal" class="banner banner-warn" role="status">
      <span>
        未检测到声音信号（监听中：<strong>{{ listeningDeviceName }}</strong>），请确认音视频正在播放。
      </span>
    </div>

    <div v-if="session.lastError" class="banner banner-danger" role="alert">
      <span>{{ session.lastError.message }}</span>
      <button class="btn btn-ghost btn-small" type="button" @click="session.clearLastError()">
        关闭
      </button>
    </div>

    <div v-if="session.unsavedCount > 0" class="banner banner-danger unsaved-bar" role="alert">
      <div>
        <strong>有 {{ session.unsavedCount }} 段文字尚未保存到数据库</strong>
        <p v-if="session.saveError">
          保存错误：{{ session.saveError.message }} [{{ session.saveError.code }}]
        </p>
      </div>
      <div class="unsaved-actions">
        <button
          class="btn btn-primary btn-small"
          type="button"
          :disabled="session.retryingSave"
          @click="session.retrySave()"
        >
          {{ session.retryingSave ? "正在重试…" : "重试保存到数据库" }}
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
          {{ session.discarding ? "正在放弃…" : "放弃未保存内容" }}
        </button>
      </div>
    </div>

    <!-- Direct Bridge: Stop -> One-click AI Organize -->
    <div
      v-if="session.state === 'idle' && session.stoppedSummary && session.stoppedSummary.saved_count > 0"
      class="banner banner-ok complete-bridge"
      role="status"
    >
      <div>
        <strong>录音已保存（共 {{ session.stoppedSummary.saved_count }} 段）</strong>
        <p>可立即用 AI 整理成结构化 Markdown 笔记。</p>
      </div>
      <div class="unsaved-actions">
        <button class="btn btn-primary" type="button" @click="organizeRecordedSession">
          <svg
            class="icon-svg"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2L12 3z" />
          </svg>
          AI 整理为笔记
        </button>
        <button class="btn btn-ghost btn-small" type="button" @click="viewRecordedSession">
          查看原文
        </button>
      </div>
    </div>

    <!-- Clean Full-Height Reading Surface -->
    <section class="panel stream-panel stream-panel-hero">
      <header class="stream-toolbar">
        <div class="toolbar-left">
          <h2 class="panel-title">实时文字</h2>
          <span v-if="session.savedCount > 0" class="field-hint num">
            {{ session.savedCount }} 段
          </span>
          <span v-if="session.syncing" class="badge badge-warn">同步中…</span>
        </div>

        <div v-if="hasExportContent && session.sessionId" class="menu-anchor" @click.stop>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="exportingFormat !== null"
            @click="showExportMenu = !showExportMenu"
          >
            {{ exportingFormat ? "导出中…" : "导出 ▾" }}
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
            <h3 class="empty-title">准备开始录音</h3>
            <p class="empty-text">
              点击左上角「开始录音」，自动捕获系统播放声音并实时转为文字；录完一键 AI 整理为笔记。
            </p>
          </div>

          <div
            v-else-if="streamItems.length === 0 && !session.partial"
            class="state-inline"
          >
            {{
              session.isLive
                ? "正在聆听系统声音，等待第一句字幕…"
                : session.isPaused
                  ? "录音已暂停"
                  : "暂无转写文字"
            }}
          </div>

          <ol v-else class="transcript-clean-list">
            <template v-for="item in streamItems" :key="item.key">
              <li
                v-if="item.kind === 'segment'"
                class="transcript-row"
                :class="{ editing: editingId === item.segment.segment_id }"
              >
                <span class="transcript-ts num">{{ formatTimestamp(item.segment.start_ms) }}</span>
                <div class="transcript-body">
                  <template v-if="editingId === item.segment.segment_id">
                    <textarea
                      v-model="editText"
                      class="textarea segment-editor"
                      rows="3"
                      aria-label="编辑段落"
                    ></textarea>
                    <p v-if="editError" class="field-hint field-hint-error">{{ editError }}</p>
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
