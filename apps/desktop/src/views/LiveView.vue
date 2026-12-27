<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { toAppError } from "@/services/errors";
import {
  backendDisplayLabel,
  cutReasonLabel,
  formatElapsed,
  formatTimestamp,
  isStreamMarker,
  precisionLabel,
  sessionStateBadgeClass,
  sessionStateLabel,
  timelineMarkerLabel,
} from "@/services/format";
import type {
  DeviceChoice,
  ExportFormat,
  SegmentRow,
  TimelineEntry,
} from "@/types/protocol";
import AudioLevelMeter from "@/components/AudioLevelMeter.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import EditConflictDialog from "@/components/EditConflictDialog.vue";

type StreamItem =
  | { key: string; kind: "segment"; segment: SegmentRow; seqValue: bigint }
  | { key: string; kind: "marker"; entry: TimelineEntry; seqValue: bigint };

const PAGE_SIZE = 80;
const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: "markdown", label: "Markdown" },
  { format: "txt", label: "TXT" },
  { format: "json", label: "JSON" },
  { format: "srt", label: "SRT" },
];

const app = useAppStore();
const session = useSessionStore();

const selectedDeviceValue = ref<string>("default");
const starting = ref(false);
const actionKind = ref<"pause" | "resume" | "stop" | null>(null);
const refreshingDevices = ref(false);
const exportingFormat = ref<ExportFormat | null>(null);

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
const defaultDeviceLabel = computed(() => defaultDevice.value?.name ?? "系统当前默认输出");
const currentModel = computed(() => app.activeModel);
const precisionText = computed(() =>
  precisionLabel(
    session.active?.precision ??
      app.activeModel?.variant.precision ??
      app.preferences.defaultPrecision,
  ),
);
const backendLabel = computed(() =>
  backendDisplayLabel(session.active?.backend ?? app.runtime?.backend),
);
const startBlockedReason = computed<string | null>(() => {
  if (!app.activeModel) return "尚未激活模型，请先前往模型管理安装并激活模型";
  if (!app.runtimeReady) return "运行时尚未就绪，请先前往运行诊断修复";
  return null;
});
const captureLocked = computed(
  () =>
    session.isLive ||
    session.isPaused ||
    session.state === "pausing" ||
    session.state === "stopping",
);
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
    (session.state === "idle" || session.state === "error"),
);
const showNoSignal = computed(
  () => session.isLive && session.level?.no_signal === true,
);
const showStalled = computed(
  () =>
    session.isLive &&
    session.level !== null &&
    !session.level.no_signal &&
    session.segments.length === 0 &&
    session.partial === null,
);
const vadsStatus = computed(() => {
  const level = session.level;
  if (!level) return "无音频数据";
  return level.speech_active
    ? `检测到语音（概率 ${level.speech_prob.toFixed(2)}）`
    : `未检测到语音（概率 ${level.speech_prob.toFixed(2)}）`;
});
const queueBacklog = computed(() => {
  const metrics = session.metrics;
  if (!metrics) return "等待指标上报";
  return `原始队列 ${metrics.raw_queue_ms} ms / PCM 队列 ${metrics.pcm_queue_ms} ms / 丢弃帧 ${metrics.dropped_frames}`;
});
const listeningDeviceName = computed(
  () =>
    session.active?.device_name ??
    defaultDevice.value?.name ??
    "默认输出设备",
);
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

watch(
  () => session.isLive,
  (live) => {
    if (live && startedAt.value === null) startedAt.value = Date.now();
  },
  { immediate: true },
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
});

onUnmounted(() => {
  if (ticker !== null) window.clearInterval(ticker);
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

const SPEED_OPTIONS = [
  { label: "1.0×", value: 100 },
  { label: "1.25×", value: 125 },
  { label: "1.5×", value: 150 },
  { label: "1.75×", value: 175 },
  { label: "2.0×", value: 200 },
] as const;

const sessionTitleInput = ref("");

async function start(): Promise<void> {
  if (!canStart.value) return;
  const active = app.activeModel;
  if (!active) return;
  starting.value = true;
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
  } catch (e) {
    app.pushToast(`开始转写失败：${toAppError(e).message}`, "error");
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
    await session.resumeSession(deviceChoice());
  } catch (e) {
    app.pushToast(`继续转写失败：${toAppError(e).message}`, "error");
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
    app.pushToast(`停止转写失败：${toAppError(e).message}`, "error");
  } finally {
    actionKind.value = null;
  }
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
    app.pushToast(`加载更早字幕失败：${toAppError(e).message}`, "error");
  } finally {
    earlierBusy.value = false;
  }
}

async function exportLive(format: ExportFormat): Promise<void> {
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
    editError.value = "字幕内容不能为空";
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
  app.pushToast("已采用最新版本，草稿已丢弃", "info");
}

function dismissConflict(): void {
  session.dismissEditConflict();
}
</script>

<template>
  <section class="view live-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">实时转写</h1>
        <p class="view-subtitle">
          捕获系统播放音频 · 无需麦克风；本地离线识别，仅在本机保存文字。
        </p>
      </div>
    </header>

    <section class="panel control-panel" aria-label="转写控制条">
      <div class="control-grid">
        <div class="control-block device-block">
          <label class="field-label" for="live-device">输出设备（系统播放）</label>
          <div class="device-row">
            <select
              id="live-device"
              v-model="selectedDeviceValue"
              class="select"
              :disabled="captureLocked"
            >
              <option value="default">
                默认输出设备（{{ defaultDeviceLabel }}）
              </option>
              <option
                v-for="device in app.devices"
                :key="device.id"
                :value="device.id"
              >
                {{ device.name }}{{ device.is_default ? " · 系统默认" : "" }}
              </option>
            </select>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="refreshingDevices"
              @click="refreshDevices"
            >
              {{ refreshingDevices ? "刷新中…" : "刷新设备" }}
            </button>
          </div>
          <p class="field-hint">捕获系统播放音频 · 无需麦克风</p>
          <p v-if="app.devicesError" class="field-hint field-hint-error">
            设备列表刷新失败：{{ app.devicesError.message }}
          </p>
          <div class="live-title-row">
            <label class="field-label" for="live-title">会话标题（可选）</label>
            <input
              id="live-title"
              v-model="sessionTitleInput"
              class="input live-title-input"
              type="text"
              maxlength="120"
              :disabled="captureLocked"
              placeholder="留空则按第一句字幕自动命名"
            />
          </div>
        </div>

        <div class="control-block model-block">
          <span class="field-label">当前模型与精度</span>
          <div class="model-line">
            <span class="model-name">
              {{ currentModel ? currentModel.model.name : "未激活模型" }}
            </span>
            <span class="badge badge-teal num">精度 {{ precisionText }}</span>
          </div>
          <div class="badge-row">
            <span class="badge badge-neutral">{{ backendLabel }}</span>
            <span v-if="!app.runtimeReady" class="badge badge-danger">运行时未就绪</span>
          </div>
          <button
            v-if="!currentModel"
            class="btn btn-ghost btn-small"
            type="button"
            @click="app.setView('models')"
          >
            前往模型管理
          </button>
          <button
            v-else-if="!app.runtimeReady"
            class="btn btn-ghost btn-small"
            type="button"
            @click="app.setView('diagnostics')"
          >
            前往运行诊断
          </button>
          <div class="speed-control-row">
            <span class="field-label">倍速播放补偿</span>
            <div class="segmented speed-segmented" role="group" aria-label="倍速播放补偿">
              <button
                v-for="opt in SPEED_OPTIONS"
                :key="opt.value"
                type="button"
                class="segmented-item num"
                :class="{ active: app.preferences.playbackSpeedX100 === opt.value }"
                :aria-pressed="app.preferences.playbackSpeedX100 === opt.value"
                :disabled="session.isLive || session.state === 'loading'"
                @click="app.updatePreferences({ playbackSpeedX100: opt.value })"
              >
                {{ opt.label }}
              </button>
            </div>
          </div>
        </div>

        <div class="control-block transport-block">
          <div class="transport-buttons">
            <template
              v-if="
                session.state === 'idle' ||
                session.state === 'error' ||
                session.state === 'loading'
              "
            >
              <button
                class="btn btn-primary btn-large"
                type="button"
                :disabled="!canStart"
                @click="start"
              >
                {{ starting || session.state === "loading" ? "正在开始…" : "开始转写" }}
              </button>
            </template>
            <template v-else>
              <button
                v-if="session.isLive"
                class="btn btn-primary"
                type="button"
                :disabled="controlsLocked"
                @click="pause"
              >
                {{ actionKind === "pause" ? "正在暂停…" : "暂停" }}
              </button>
              <button
                v-if="session.isPaused"
                class="btn btn-primary"
                type="button"
                :disabled="controlsLocked"
                @click="resume"
              >
                {{ actionKind === "resume" ? "正在继续…" : "继续" }}
              </button>
              <button
                class="btn btn-danger"
                type="button"
                :disabled="controlsLocked"
                @click="stop"
              >
                {{ actionKind === "stop" || session.state === "stopping" ? "正在停止…" : "停止" }}
              </button>
            </template>
          </div>
          <div class="status-line">
            <span class="badge" :class="sessionStateBadgeClass(session.state)">
              {{ sessionStateLabel(session.state) }}
            </span>
            <span class="timer num" aria-label="实时运行时长">{{ formatElapsed(elapsedMs) }}</span>
          </div>
          <p v-if="startBlockedReason" class="field-hint field-hint-error">
            {{ startBlockedReason }}
          </p>
        </div>
      </div>

      <div class="meter-row-wrap">
        <AudioLevelMeter :level="session.level" />
        <div class="stat-chips num">
          <span class="stat-chip">已保存 {{ session.savedCount }} 段</span>
          <span class="stat-chip">缺口 {{ session.gapCount }}</span>
          <span class="stat-chip">{{ backendLabel }}</span>
        </div>
      </div>
    </section>

    <div v-if="showNoSignal" class="banner banner-warn" role="status">
      <div>
        <strong>未检测到音频信号</strong>
        <p>
          当前正在监听设备：<span class="device-name">{{ listeningDeviceName }}</span>。
          请核对播放器是否正在播放，并确认它没有输出到另一副耳机或扬声器。
        </p>
      </div>
    </div>

    <div v-if="showStalled" class="banner banner-info stall-banner" role="status">
      <div>
        <strong>电平正常但尚未产生字幕</strong>
        <p>可查看以下指标判断是 VAD 未触发，还是模型未就绪或队列积压：</p>
        <div class="stall-metrics">
          <span class="stat-chip">语音检测 (VAD) 状态：{{ vadsStatus }}</span>
          <span class="stat-chip">
            模型就绪：{{ session.metrics?.model_ready ? "已就绪" : "未就绪" }}
          </span>
          <span class="stat-chip">队列积压：{{ queueBacklog }}</span>
        </div>
      </div>
    </div>

    <div v-if="session.lastError" class="banner banner-danger" role="alert">
      <span>会话错误：{{ session.lastError.message }} [{{ session.lastError.code }}]</span>
      <button
        class="btn btn-ghost btn-small"
        type="button"
        @click="session.clearLastError()"
      >
        关闭
      </button>
    </div>

    <div v-if="session.unsavedCount > 0" class="banner banner-danger unsaved-bar" role="alert">
      <div>
        <strong>有 {{ session.unsavedCount }} 段文字尚未保存到数据库</strong>
        <p v-if="session.saveError">
          保存错误：{{ session.saveError.message }} [{{ session.saveError.code }}]
        </p>
        <p v-else>请先重试保存，或另存为本地文件；内容保存完成前请勿直接退出应用。</p>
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
        <button
          class="btn btn-danger btn-small"
          type="button"
          :disabled="session.discarding"
          @click="session.discardUnsaved()"
        >
          {{ session.discarding ? "正在放弃…" : "放弃未保存内容" }}
        </button>
      </div>
    </div>

    <section
      v-if="session.state === 'idle' && session.stoppedSummary"
      class="panel summary-panel"
    >
      <header class="panel-header">
        <h2 class="panel-title">本次转写已保存</h2>
        <span class="badge badge-ok">已完成</span>
      </header>
      <div class="panel-body">
        <div class="summary-stats num">
          <span class="stat-chip">已保存 {{ session.stoppedSummary.saved_count }} 段</span>
          <span class="stat-chip">
            缺口 {{ session.stoppedSummary.gap_count }} 处 ·
            {{ session.stoppedSummary.gap_ms }} ms
          </span>
          <span class="stat-chip">未保存 {{ session.stoppedSummary.unsaved_count }} 段</span>
          <span class="stat-chip">最后序号 {{ session.stoppedSummary.last_seq }}</span>
        </div>
        <div class="summary-actions">
          <button class="btn btn-primary" type="button" @click="app.setView('history')">
            查看历史记录
          </button>
        </div>
      </div>
    </section>

    <section class="panel stream-panel">
      <header class="stream-toolbar">
        <div class="toolbar-left">
          <h2 class="panel-title">字幕流</h2>
          <span v-if="session.syncing" class="badge badge-warn">正在补齐同步…</span>
          <span v-if="session.loadingOlder" class="badge badge-neutral">加载更早字幕…</span>
        </div>
        <div
          v-if="hasExportContent && session.sessionId"
          class="export-bar"
          role="group"
          aria-label="快捷导出"
        >
          <span class="export-label">快捷导出</span>
          <button
            v-for="item in EXPORT_FORMATS"
            :key="item.format"
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="exportingFormat !== null"
            @click="exportLive(item.format)"
          >
            {{ exportingFormat === item.format ? "导出中…" : item.label }}
          </button>
        </div>
      </header>

      <div class="stream-stage">
        <div
          ref="streamScroll"
          class="stream-scroll"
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
                  ? "正在加载更早字幕…"
                  : hiddenSegmentCount > 0
                    ? `显示更早字幕（还有 ${hiddenSegmentCount} 段）`
                    : "加载更早字幕"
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
            <template v-if="!currentModel">
              <h3 class="empty-title">尚未激活语音识别模型</h3>
              <p class="empty-text">
                请先在模型管理中下载或导入语音识别模型（如 Qwen3-ASR 0.6B、SenseVoice 或 Paraformer），然后回到这里开始转写。
              </p>
              <button
                class="btn btn-primary"
                type="button"
                @click="app.setView('models')"
              >
                前往模型管理
              </button>
            </template>
            <template v-else-if="!app.runtimeReady">
              <h3 class="empty-title">运行时尚未就绪</h3>
              <p class="empty-text">请先在运行诊断中检查并修复运行时文件。</p>
              <button
                class="btn btn-primary"
                type="button"
                @click="app.setView('diagnostics')"
              >
                前往运行诊断
              </button>
            </template>
            <template v-else>
              <h3 class="empty-title">准备就绪</h3>
              <p class="empty-text">
                选择上方输出设备并点击「开始转写」。捕获系统播放音频 · 无需麦克风。
              </p>
            </template>
          </div>

          <div
            v-else-if="streamItems.length === 0 && !session.partial"
            class="state-inline"
          >
            {{
              session.isLive
                ? "正在聆听，等待第一段字幕…"
                : session.isPaused
                  ? "转写已暂停"
                  : "本次会话暂无已确认段落"
            }}
          </div>

          <ol v-else class="segment-list live-segment-list">
            <template v-for="item in streamItems" :key="item.key">
              <li
                v-if="item.kind === 'segment'"
                class="segment-row"
                :class="{ editing: editingId === item.segment.segment_id }"
              >
                <template v-if="editingId === item.segment.segment_id">
                  <div class="segment-row-head">
                    <span class="segment-time num">
                      [{{ formatTimestamp(item.segment.start_ms) }}]
                    </span>
                    <span class="badge badge-neutral num">
                      基于修订 #{{ item.segment.selected_rev }}
                    </span>
                  </div>
                  <textarea
                    v-model="editText"
                    class="textarea segment-editor"
                    rows="3"
                    aria-label="编辑字幕段落"
                  ></textarea>
                  <p v-if="editError" class="field-hint field-hint-error">
                    {{ editError }}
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
                      {{ session.editSaving ? "正在保存…" : "保存修改" }}
                    </button>
                  </div>
                </template>
                <template v-else>
                  <div class="segment-row-head">
                    <span class="segment-time num">
                      [{{ formatTimestamp(item.segment.start_ms) }}]
                    </span>
                    <span class="badge badge-neutral num">
                      修订 {{ item.segment.revision_count }}
                    </span>
                    <span v-if="item.segment.estimated" class="badge badge-warn">估算</span>
                    <span
                      v-if="item.segment.cut_reason !== 'silence'"
                      class="segment-cut"
                    >
                      {{ cutReasonLabel(item.segment.cut_reason) }}
                    </span>
                  </div>
                  <p class="segment-text">{{ item.segment.text }}</p>
                  <div class="segment-actions">
                    <button
                      class="btn btn-ghost btn-small"
                      type="button"
                      :disabled="session.editSaving"
                      @click="startEdit(item.segment)"
                    >
                      编辑
                    </button>
                  </div>
                </template>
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
          class="btn btn-primary btn-small back-to-latest"
          type="button"
          @click="jumpToLatest"
        >
          回到最新字幕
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
