<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import type { Component } from "vue";
import { useAppStore } from "@/stores/app";
import type { ViewId } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useModelsStore } from "@/stores/models";
import { useAiStore } from "@/stores/ai";
import { useHistoryStore } from "@/stores/history";
import { useUpdateStore } from "@/stores/update";
import { ipc } from "@/services/ipc";
import type { ExitFailedPayload } from "@/services/ipc";
import type { AgentChangedPayload, CloseRequestedPayload, StatusPayload } from "@/types/protocol";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import LiveView from "@/views/LiveView.vue";
import HistoryView from "@/views/HistoryView.vue";
import SettingsView from "@/views/SettingsView.vue";
import AppToastStack from "@/components/AppToastStack.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import ImportVideoModal from "@/components/ImportVideoModal.vue";
import AppIcon from "@/components/AppIcon.vue";
import type { AppIconName } from "@/components/AppIcon.vue";
import { closeTopOverlay } from "@/services/overlayEscape";

const app = useAppStore();
const session = useSessionStore();
const models = useModelsStore();
const ai = useAiStore();
const history = useHistoryStore();
const update = useUpdateStore();

const booting = ref(true);
const sidebarCollapsed = ref(false);
const sidebarToggle = ref<HTMLButtonElement | null>(null);
const closeConfirmOpen = ref(false);
const pendingWindowRelease = ref(false);
let closeCheckInFlight = false;
let prepareReleaseInFlight = false;
let windowReleaseRequested = false;
let releaseRetryPending = false;
let externalSyncQueued = false;
let pendingCloseSource: "gui" | "agent" = "gui";
let pendingCloseRequestId: string | null = null;
let unlistenCloseRequested: (() => void) | null = null;
let unlistenPrepareRelease: (() => void) | null = null;
let unlistenExitFailed: (() => void) | null = null;
let unlistenAutostartChanged: (() => void) | null = null;
let unlistenAgentChanged: (() => void) | null = null;
let unmounted = false;
let bootComplete = false;
let pendingExternalSync = false;

const closeDirtyNoteCount = computed(() => ai.dirtySourceDraftCount);
const closeDirtySourceCount = computed(
  () => history.dirtySegmentDraftCount + (session.hasDirtyEditDraft ? 1 : 0),
);
const hasUnsavedDrafts = computed(
  () => closeDirtyNoteCount.value > 0 || closeDirtySourceCount.value > 0,
);
const closeTaskDetails = computed<string[]>(() => {
  const details: string[] = [];
  if (ai.importingVideo || ai.cancellingVideoImport) details.push("视频正在后台导入");
  if (
    ai.generating ||
    ai.backgroundOrganizingSessionId !== null ||
    ai.pendingAutoOrganize ||
    ai.cancellingGeneration
  ) {
    details.push("AI 笔记整理正在进行");
  }
  if (ai.savingNote || ai.configSaving) details.push("笔记或配置正在保存");
  if (
    models.installing ||
    models.submitting ||
    models.cancellingJobId !== null ||
    models.activatingKey !== null
  ) {
    details.push("语音模型正在安装或切换");
  }
  return details;
});
const externalJobLabels = computed(() =>
  app.externalBackgroundJobs
    .map((job) => {
      if (job.kind === "video_import") return "视频导入";
      if (job.kind === "ai_note") return "AI 笔记整理";
      if (job.kind === "model_install") return "模型安装";
      return "后台任务";
    })
    .join("、"),
);
const closeConfirmTitle = computed(() =>
  hasUnsavedDrafts.value ? "有未保存的修改" : "后台任务仍在进行",
);
const closeConfirmMessage = computed(() => {
  const parts: string[] = [];
  if (closeDirtyNoteCount.value > 0) parts.push(`${closeDirtyNoteCount.value} 份 AI 笔记修改`);
  if (closeDirtySourceCount.value > 0) parts.push(`${closeDirtySourceCount.value} 处原文修改`);
  const draftMessage =
    parts.length > 0 ? `有 ${parts.join("、")}尚未保存，退出将丢失这些修改。` : "";
  const taskParts = [...closeTaskDetails.value];
  if (app.hasExternalBackgroundJobs) {
    taskParts.push(`外部 Agent 任务（${externalJobLabels.value}）正在运行，请先等待完成或取消`);
  }
  const taskMessage = taskParts.length > 0 ? `${taskParts.join("；")}。` : "";
  return `${draftMessage}${taskMessage}`;
});

async function handleCloseRequested(payload?: CloseRequestedPayload): Promise<void> {
  if (unmounted || update.busy) return;
  if (closeConfirmOpen.value || closeCheckInFlight) {
    if (closeCheckInFlight && !closeConfirmOpen.value && payload?.source === "agent" && payload.request_id) {
      void ipc().cancelWindowClose({ request_id: payload.request_id });
    }
    return;
  }
  closeCheckInFlight = true;
  pendingCloseSource = payload?.source === "agent" ? "agent" : "gui";
  pendingCloseRequestId = payload?.request_id ?? null;
  try {
    if (!hasUnsavedDrafts.value && closeTaskDetails.value.length === 0) {
      if (app.hasExternalBackgroundJobs) {
        await app.refreshBackgroundJobs();
        if (unmounted || closeConfirmOpen.value) return;
        if (hasUnsavedDrafts.value || closeTaskDetails.value.length > 0) {
          pendingWindowRelease.value = false;
          windowReleaseRequested = false;
          closeConfirmOpen.value = true;
          return;
        }
        if (app.hasExternalBackgroundJobs) {
          app.pushToast("后台 Agent 任务正在运行，请等待任务完成或先取消任务后再退出", "warning");
          if (pendingCloseSource === "agent" && pendingCloseRequestId) {
            void ipc().cancelWindowClose({ request_id: pendingCloseRequestId });
            pendingCloseSource = "gui";
            pendingCloseRequestId = null;
          }
          return;
        }
      }
      void ipc().confirmWindowClose({
        source: pendingCloseSource,
        request_id: pendingCloseRequestId,
      });
      return;
    }
    pendingWindowRelease.value = false;
    windowReleaseRequested = false;
    closeConfirmOpen.value = true;
  } finally {
    closeCheckInFlight = false;
  }
}

async function handlePrepareRelease(): Promise<void> {
  if (update.busy) return;
  pendingWindowRelease.value = true;
  if (windowReleaseRequested || prepareReleaseInFlight) {
    releaseRetryPending = true;
    return;
  }
  prepareReleaseInFlight = true;
  try {
    await nextTick();
    if (unmounted) return;
    await app.refreshBackgroundJobsLatest();
    if (unmounted) return;
    const canReleaseWindow =
      !hasUnsavedDrafts.value &&
      session.state === "idle" &&
      session.unsavedCount === 0 &&
      !session.editSaving &&
      !ai.hasActiveWork &&
      !models.installing &&
      !models.submitting &&
      models.cancellingJobId === null &&
      models.activatingKey === null &&
      !app.hasExternalBackgroundJobs &&
      !ai.configModalOpen &&
      !ai.importModalOpen &&
      !closeConfirmOpen.value &&
      !update.busy;
    if (canReleaseWindow) {
      if (windowReleaseRequested) {
        releaseRetryPending = true;
        return;
      }
      windowReleaseRequested = true;
      releaseRetryPending = false;
      void ipc()
        .releaseWindow()
        .then((released) => {
          if (released) {
            pendingWindowRelease.value = false;
            releaseRetryPending = false;
          } else {
            pendingWindowRelease.value = true;
            windowReleaseRequested = false;
            if (releaseRetryPending && !unmounted && document.visibilityState !== "visible") {
              releaseRetryPending = false;
              void handlePrepareRelease();
            }
          }
        })
        .catch(() => {
          pendingWindowRelease.value = true;
          windowReleaseRequested = false;
          if (releaseRetryPending && !unmounted && document.visibilityState !== "visible") {
            releaseRetryPending = false;
            void handlePrepareRelease();
          }
        });
    }
  } finally {
    prepareReleaseInFlight = false;
    if (releaseRetryPending && !windowReleaseRequested && !unmounted && document.visibilityState !== "visible") {
      releaseRetryPending = false;
      void handlePrepareRelease();
    }
  }
}

function handleExitFailed(payload: ExitFailedPayload): void {
  app.pushToast(payload.message, "error");
  if (payload.unsaved_count > 0) {
    session.unsavedCount = Math.max(session.unsavedCount, payload.unsaved_count);
    app.setView("live");
    if (session.sessionId) {
      void session.refreshStatus(true);
    }
  }
}

function cancelCloseConfirm(): void {
  closeConfirmOpen.value = false;
  const requestId = pendingCloseRequestId;
  pendingCloseSource = "gui";
  pendingCloseRequestId = null;
  void ipc().cancelWindowClose(requestId ? { request_id: requestId } : undefined);
}

function confirmCloseDiscard(): void {
  closeConfirmOpen.value = false;
  const req = {
    source: pendingCloseSource,
    request_id: pendingCloseRequestId,
  };
  pendingCloseSource = "gui";
  pendingCloseRequestId = null;
  void ipc().confirmWindowClose(req);
}

const PRIMARY_NAV: ReadonlyArray<{
  id: "live" | "history";
  label: string;
  icon: AppIconName;
}> = [
  { id: "live", label: "录音转写", icon: "mic" },
  { id: "history", label: "笔记与记录", icon: "notes" },
];

const views: Record<ViewId, Component> = {
  live: LiveView,
  history: HistoryView,
  models: SettingsView,
  diagnostics: SettingsView,
  settings: SettingsView,
};

const currentView = computed<Component>(() => views[app.view]);
const isSettingsActive = computed(
  () => app.view === "settings" || app.view === "models" || app.view === "diagnostics",
);

const transcribingLabel = computed<string | null>(() => {
  if (session.isLive) return "正在录音转写";
  if (session.isPaused) return "录音已暂停";
  if (session.state === "pausing") return "正在暂停…";
  if (session.state === "stopping") return "正在保存…";
  if (session.state === "loading") return "正在准备引擎…";
  return null;
});

const backgroundTaskPercent = computed<number | null>(() =>
  ai.importingVideo ? ai.importProgressPercent : null,
);

const backgroundTaskTitle = computed(() => {
  if (ai.importingVideo) return "正在后台导入视频";
  return ai.backgroundOrganizingSessionId ? "正在后台整理 AI 笔记" : "正在整理 AI 笔记";
});

const backgroundTaskMessage = computed(() => {
  if (ai.importingVideo) {
    if (ai.cancelImportError) return ai.cancelImportError;
    if (ai.cancellingVideoImport) return "正在取消…";
    return ai.importProgressMessage ?? "正在解析视频…";
  }
  if (ai.cancelGenerationError) return ai.cancelGenerationError;
  if (ai.cancellingGeneration) return "正在取消…";
  return ai.progressMessage ?? "正在生成笔记…";
});
const taskCancelFailed = computed(() =>
  ai.importingVideo
    ? Boolean(ai.cancelImportError)
    : ai.generating && Boolean(ai.cancelGenerationError),
);
const taskCancelling = computed(() =>
  ai.importingVideo ? ai.cancellingVideoImport : ai.generating && ai.cancellingGeneration,
);
const taskCancelLabel = computed(() =>
  taskCancelling.value ? "正在取消…" : taskCancelFailed.value ? "重试取消" : "取消",
);

function cancelBackgroundTask(): void {
  if (ai.importingVideo) {
    void ai.cancelVideoImport();
  } else if (ai.generating) {
    void ai.cancelGeneration();
  }
}

function expandSidebarFromTask(): void {
  sidebarCollapsed.value = false;
  void nextTick(() => {
    sidebarToggle.value?.focus();
  });
}

const hasAlertStrip = computed(
  () =>
    Boolean(ai.readyNotification) ||
    (app.view !== "live" && (session.unsavedCount > 0 || Boolean(transcribingLabel.value))),
);

const readyActionLabel = computed(() =>
  ai.readyNotification?.targetMode === "transcript" ? "查看原文" : "立即查看",
);

function openReadyNotification(): void {
  const ready = ai.readyNotification;
  if (!ready) return;
  ai.dismissReadyNotification();
  app.openSessionForOrganize(ready.sessionId, false, ready.targetMode);
}

const engineBrief = computed(() => {
  if (app.runtimeError) return "运行库未确认";
  if (!app.runtimeReady) return "运行库需检查";
  if (!app.hasInstalledModel) return "未安装语音模型";
  if (!app.activeModel) return "语音模型未激活";
  const isGpu = (app.runtime?.backend ?? "").toLowerCase().includes("cuda");
  return isGpu ? "GPU 就绪" : "CPU 就绪";
});

const settingsTarget = computed<"ai" | "models" | "diagnostics">(() => {
  if (app.runtimeError || !app.runtimeReady) return "diagnostics";
  if (!app.activeModel) return "models";
  return "ai";
});

function openSettingsFromSidebar(): void {
  app.openSettings(settingsTarget.value);
}

async function syncExternalRecordingStatus(
  status: StatusPayload,
  unsavedVer: number,
): Promise<void> {
  session.applyGlobalUnsaved(status.unsaved_count, unsavedVer);
  const active = status.active;
  if (!active) return;
  if (session.sessionId === active.session_id && !session.attaching) {
    await session.refreshStatus(true);
    return;
  }
  const canAttach =
    !hasUnsavedDrafts.value &&
    session.state === "idle" &&
    !session.subscriptionId &&
    !session.attaching &&
    (status.unsaved_count === 0 || status.state === "error");
  if (canAttach) {
    try {
      await session.attach(active.session_id, {
        active,
        state: status.state,
      });
    } catch {
      // attach records the error; the next external sync event retries.
    }
    return;
  }
  if (
    !hasUnsavedDrafts.value &&
    (session.attaching ||
      session.syncing ||
      session.resyncing ||
      session.subscriptionId !== null ||
      session.state !== "idle")
  ) {
    if (
      session.state === "idle" &&
      session.subscriptionId !== null &&
      !session.attaching &&
      !session.resyncing &&
      session.sessionId !== active.session_id
    ) {
      await session.detach();
      await syncExternalRecordingStatus(status, unsavedVer);
      return;
    }
    externalSyncQueued = true;
    return;
  }
  externalSyncQueued = true;
  app.pushToast("后台已开始录音，请先处理当前未保存内容", "warning");
}

async function handleAgentChanged(payload: AgentChangedPayload): Promise<void> {
  if (!bootComplete) {
    pendingExternalSync = true;
    return;
  }
  if (
    payload.kind === "note_changed" &&
    payload.session_id &&
    (history.selectedSessionId === payload.session_id || session.sessionId === payload.session_id)
  ) {
    void ai.loadNotes(payload.session_id).catch(() => {});
  }
  if (payload.kind === "recording_stopped") {
    if (session.sessionId && session.sessionId === payload.session_id) {
      await session.refreshStatus(true);
    } else {
      await session.syncUnsavedCount();
    }
    await history.loadSessions(true);
  }
  if (payload.kind === "video_imported") {
    await history.loadSessions(true);
  }
  await app.refreshBackgroundJobs();
  if (payload.kind === "recording_started") {
    const unsavedVer = session.captureUnsavedVersion();
    let status: StatusPayload | null = null;
    try {
      status = await ipc().getStatus();
    } catch {
      status = null;
    }
    if (!status) return;
    await syncExternalRecordingStatus(status, unsavedVer);
  }
}

async function refreshExternalState(): Promise<void> {
  if (!bootComplete) {
    pendingExternalSync = true;
    return;
  }
  await app.refreshBackgroundJobs();
  if (!app.clientId) return;
  const epoch = session.getStatusEpoch();
  const unsavedVer = session.captureUnsavedVersion();
  let status: StatusPayload | null = null;
  try {
    status = await ipc().getStatus();
  } catch {
    status = null;
  }
  if (!status) return;
  session.applyGlobalUnsaved(status.unsaved_count, unsavedVer);
  if (session.getStatusEpoch() !== epoch) return;
  await syncExternalRecordingStatus(status, unsavedVer);
}

function handleVisibilityChange(): void {
  if (document.visibilityState !== "visible") return;
  pendingWindowRelease.value = false;
  windowReleaseRequested = false;
  if (!bootComplete) {
    pendingExternalSync = true;
    return;
  }
  void refreshExternalState();
}

async function registerLifecycleListeners(): Promise<void> {
  if (unmounted) return;
  const tasks: Promise<void>[] = [];
  if (!unlistenCloseRequested) {
    const pending = ipc().onCloseRequested?.((payload) => {
      void handleCloseRequested(payload);
    });
    if (pending) {
      tasks.push(
        pending
          .then((dispose) => {
            if (unmounted || unlistenCloseRequested) dispose();
            else unlistenCloseRequested = dispose;
          })
          .catch(() => {}),
      );
    }
  }
  if (!unlistenPrepareRelease) {
    const pending = ipc().onPrepareRelease?.(() => {
      void handlePrepareRelease();
    });
    if (pending) {
      tasks.push(
        pending
          .then((dispose) => {
            if (unmounted || unlistenPrepareRelease) dispose();
            else unlistenPrepareRelease = dispose;
          })
          .catch(() => {}),
      );
    }
  }
  if (!unlistenExitFailed) {
    const pending = ipc().onExitFailed?.(handleExitFailed);
    if (pending) {
      tasks.push(
        pending
          .then((dispose) => {
            if (unmounted || unlistenExitFailed) dispose();
            else unlistenExitFailed = dispose;
          })
          .catch(() => {}),
      );
    }
  }
  if (!unlistenAutostartChanged) {
    const pending = ipc().onAutostartChanged?.((enabled) => {
      app.autostartEnabled = enabled;
    });
    if (pending) {
      tasks.push(
        pending
          .then((dispose) => {
            if (unmounted || unlistenAutostartChanged) dispose();
            else unlistenAutostartChanged = dispose;
          })
          .catch(() => {}),
      );
    }
  }
  if (!unlistenAgentChanged) {
    const pending = ipc().onAgentChanged?.((payload) => {
      void handleAgentChanged(payload);
    });
    if (pending) {
      tasks.push(
        pending
          .then((dispose) => {
            if (unmounted || unlistenAgentChanged) dispose();
            else unlistenAgentChanged = dispose;
          })
          .catch(() => {}),
      );
    }
  }
  await Promise.all(tasks);
}

async function boot(): Promise<void> {
  booting.value = true;
  bootComplete = false;
  try {
    await registerLifecycleListeners();
    if (unmounted) return;
    await app.initialize();
    if (app.initialized && app.clientId) {
      if (app.bootstrap) {
        try {
          await session.hydrate(app.bootstrap);
        } catch {
          // Recovery must not block boot.
        }
      }
      pendingExternalSync = false;
      bootComplete = true;
      await Promise.all([models.restorePendingJob(), refreshExternalState()]);
      if (pendingExternalSync) {
        pendingExternalSync = false;
        await refreshExternalState();
      }
      void ai.loadConfig().catch(() => {});
    }
  } finally {
    booting.value = false;
  }
}

function handleGlobalKeydown(event: KeyboardEvent): void {
  if (update.busy) return;
  if (event.key === "Escape") {
    if (closeTopOverlay()) return;
    if (ai.configModalOpen) {
      ai.closeConfigModal();
      return;
    }
    if (ai.importModalOpen) {
      ai.closeImportModal();
      return;
    }
  }
  if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey) {
    if (event.defaultPrevented || event.isComposing) return;
    const target = event.target instanceof HTMLElement ? event.target : null;
    const active = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const editableSelector = "input, textarea, select, [contenteditable='true'], [contenteditable='']";
    const editable = [target, active].some(
      (el) => el !== null && typeof el.closest === "function" && el.closest(editableSelector) !== null,
    );
    const modalOpen =
      document.querySelector('[aria-modal="true"]') !== null ||
      ai.configModalOpen ||
      ai.importModalOpen;
    if (event.key === "\\") {
      event.preventDefault();
      sidebarCollapsed.value = !sidebarCollapsed.value;
    } else if (event.key === "1" || event.key === "2" || event.key === ",") {
      if (editable || modalOpen) return;
      event.preventDefault();
      if (event.key === "1") app.setView("live");
      else if (event.key === "2") app.setView("history");
      else app.openSettings("ai");
    }
  }
}

watch(
  () =>
    [
      session.state,
      session.subscriptionId,
      session.attaching,
      session.syncing,
      session.resyncing,
      hasUnsavedDrafts.value,
      session.unsavedCount,
    ] as const,
  ([state, subscriptionId, attaching, syncing, resyncing, drafts, unsaved]) => {
    if (!externalSyncQueued || attaching || syncing || resyncing || !bootComplete) return;
    if (state !== "idle" || subscriptionId !== null || drafts || unsaved > 0) return;
    externalSyncQueued = false;
    void refreshExternalState();
  },
);

watch(
  () => session.state,
  (state) => {
    if (state === "idle" && pendingWindowRelease.value && !prepareReleaseInFlight) {
      void handlePrepareRelease();
    }
  },
);

watch(
  () => app.hasExternalBackgroundJobs,
  (has) => {
    if (!has && pendingWindowRelease.value && !prepareReleaseInFlight) {
      void handlePrepareRelease();
    }
  },
);

onMounted(() => {
  void boot();
  window.addEventListener("keydown", handleGlobalKeydown);
  document.addEventListener("visibilitychange", handleVisibilityChange);
});

onUnmounted(() => {
  unmounted = true;
  unlistenCloseRequested?.();
  unlistenCloseRequested = null;
  unlistenPrepareRelease?.();
  unlistenPrepareRelease = null;
  unlistenExitFailed?.();
  unlistenExitFailed = null;
  unlistenAutostartChanged?.();
  unlistenAutostartChanged = null;
  unlistenAgentChanged?.();
  unlistenAgentChanged = null;
  window.removeEventListener("keydown", handleGlobalKeydown);
  document.removeEventListener("visibilitychange", handleVisibilityChange);
});
</script>

<template>
  <div v-if="booting || (app.loading && !app.initialized)" class="boot-screen">
    <div class="boot-card">
      <div class="brand-mark" aria-hidden="true">
        <span></span><span></span><span></span><span></span>
      </div>
      <p class="boot-text">正在启动 LocalScribe…</p>
    </div>
  </div>

  <div v-else-if="app.error && !app.initialized" class="boot-screen">
    <div class="boot-card panel">
      <h1 class="empty-title">初始化失败</h1>
      <p class="boot-error">{{ app.error.message }} [{{ app.error.code }}]</p>
      <button class="btn btn-primary" type="button" @click="boot">重试</button>
    </div>
  </div>

  <div
    v-else
    class="app-shell"
    :class="{ 'sidebar-collapsed': sidebarCollapsed }"
    :inert="update.busy ? true : undefined"
  >
    <aside class="sidebar" aria-label="侧边栏">
      <div class="sidebar-top">
        <div class="brand">
          <div class="brand-mark" aria-hidden="true">
            <span></span><span></span><span></span><span></span>
          </div>
          <div class="brand-text">
            <div class="brand-name">LocalScribe</div>
          </div>
        </div>
        <button
          ref="sidebarToggle"
          class="sidebar-toggle"
          type="button"
          :title="sidebarCollapsed ? '展开侧边栏 (Ctrl+\\)' : '收起侧边栏 (Ctrl+\\)'"
          :aria-label="sidebarCollapsed ? '展开侧边栏' : '收起侧边栏'"
          :aria-expanded="!sidebarCollapsed"
          @click="sidebarCollapsed = !sidebarCollapsed"
        >
          <AppIcon name="sidebar" :size="18" />
        </button>
      </div>

      <nav class="nav" aria-label="主导航">
        <button
          v-for="item in PRIMARY_NAV"
          :key="item.id"
          class="nav-item"
          :class="{ active: app.view === item.id }"
          type="button"
          :title="`${item.label} (Ctrl+${PRIMARY_NAV.findIndex((nav) => nav.id === item.id) + 1})`"
          :aria-label="sidebarCollapsed ? item.label : undefined"
          :aria-keyshortcuts="`Control+${PRIMARY_NAV.findIndex((nav) => nav.id === item.id) + 1}`"
          :aria-current="app.view === item.id ? 'page' : undefined"
          @click="app.setView(item.id)"
        >
          <AppIcon class="nav-icon" :name="item.icon" :size="18" />
          <span class="nav-text">
            <span class="nav-label">{{ item.label }}</span>
          </span>
          <span
            v-if="item.id === 'live' && (session.isLive || session.isPaused)"
            class="nav-live-dot"
            aria-hidden="true"
          ></span>
        </button>
      </nav>

      <footer class="sidebar-footer">
        <div
          v-if="ai.importingVideo || ai.generating"
          class="sidebar-task-card"
          role="status"
          aria-live="polite"
        >
          <button
            v-if="sidebarCollapsed"
            class="sidebar-task-expand"
            type="button"
            :aria-label="`${backgroundTaskTitle}：${backgroundTaskMessage}，点击展开侧边栏`"
            :title="`${backgroundTaskTitle}：${backgroundTaskMessage}`"
            @click="expandSidebarFromTask"
          >
            <AppIcon name="waveform" :size="18" />
            <span class="sidebar-task-expand-dot" aria-hidden="true"></span>
          </button>
          <template v-else>
            <div class="sidebar-task-head">
              <span class="sidebar-task-title">{{ backgroundTaskTitle }}</span>
              <span
                v-if="backgroundTaskPercent !== null"
                class="sidebar-task-percent num"
              >{{ backgroundTaskPercent }}%</span>
            </div>
            <div class="progress-track sidebar-task-progress">
              <div
                class="progress-fill"
                :class="{ indeterminate: backgroundTaskPercent === null }"
                :style="{
                  transform:
                    backgroundTaskPercent !== null
                      ? `scaleX(${(backgroundTaskPercent / 100).toFixed(4)})`
                      : undefined,
                }"
              ></div>
            </div>
            <div class="sidebar-task-foot">
              <span class="sidebar-task-message">{{ backgroundTaskMessage }}</span>
              <button
                class="btn-link-inline"
                type="button"
                :disabled="taskCancelling"
                @click="cancelBackgroundTask"
              >
                {{ taskCancelLabel }}
              </button>
            </div>
          </template>
        </div>
        <div
          v-if="app.hasExternalBackgroundJobs"
          class="sidebar-task-card"
          role="status"
          aria-live="polite"
          data-testid="external-agent-jobs"
        >
          <button
            v-if="sidebarCollapsed"
            class="sidebar-task-expand"
            type="button"
            :aria-label="`后台 Agent 任务：${externalJobLabels}，点击展开侧边栏`"
            :title="`后台 Agent 任务：${externalJobLabels}`"
            @click="expandSidebarFromTask"
          >
            <AppIcon name="waveform" :size="18" />
            <span class="sidebar-task-expand-dot" aria-hidden="true"></span>
          </button>
          <template v-else>
            <div class="sidebar-task-head">
              <span class="sidebar-task-title">后台 Agent 任务</span>
            </div>
            <div class="sidebar-task-foot">
              <span class="sidebar-task-message">{{ externalJobLabels }}正在运行</span>
            </div>
          </template>
        </div>
        <button
          class="nav-item sidebar-settings-btn"
          :class="{ active: isSettingsActive }"
          type="button"
          :title="`设置 · ${engineBrief} (Ctrl+,)`"
          :aria-current="isSettingsActive ? 'page' : undefined"
          @click="openSettingsFromSidebar"
        >
          <AppIcon class="nav-icon" name="settings" :size="18" />
          <span class="nav-text">
            <span class="nav-label">设置</span>
            <span class="nav-hint settings-status-hint">
              <span
                class="status-dot"
                :class="
                  app.runtimeError
                    ? 'dot-warn'
                    : app.runtimeReady && app.activeModel
                      ? 'dot-ok'
                      : 'dot-danger'
                "
                aria-hidden="true"
              ></span>
              {{ engineBrief }}
            </span>
          </span>
        </button>
      </footer>
    </aside>

    <main class="workspace" :class="{ 'workspace-flush': app.view === 'history' }">
      <div v-if="hasAlertStrip" class="workspace-alert-strip">
        <div
          v-if="ai.readyNotification"
          class="banner ready-notification"
          :class="ai.readyNotification.tone === 'warning' ? 'banner-warn' : 'banner-ok'"
          role="status"
        >
          <span class="banner-message">
            <AppIcon
              :name="ai.readyNotification.tone === 'warning' ? 'triangle-alert' : 'circle-check'"
              :size="16"
            />
            <span>{{ ai.readyNotification.message }}</span>
          </span>
          <div class="ready-notification-actions">
            <button class="btn btn-tinted btn-small" type="button" @click="openReadyNotification">
              {{ readyActionLabel }}
            </button>
            <button
              class="icon-btn icon-btn-small"
              type="button"
              aria-label="关闭通知"
              @click="ai.dismissReadyNotification()"
            >
              <AppIcon name="x" :size="14" />
            </button>
          </div>
        </div>
        <template v-if="app.view !== 'live' && (session.unsavedCount > 0 || transcribingLabel)">
          <div v-if="session.unsavedCount > 0" class="banner banner-danger" role="alert">
            <span v-if="transcribingLabel">
              {{ transcribingLabel }}，且有 {{ session.unsavedCount }} 段文字尚未保存
            </span>
            <span v-else>
              <strong>有 {{ session.unsavedCount }} 段文字尚未保存</strong>，请返回「录音转写」处理。
            </span>
            <button class="btn btn-danger btn-small" type="button" @click="app.setView('live')">
              返回录音处理
            </button>
          </div>
          <div v-else class="banner banner-info" role="status">
            <span class="engine-row">
              <span class="status-dot dot-live" aria-hidden="true"></span>
              <span>{{ transcribingLabel }}</span>
            </span>
            <button class="btn btn-ghost btn-small" type="button" @click="app.setView('live')">
              返回录音
            </button>
          </div>
        </template>
      </div>
      <component :is="currentView" />
    </main>
  </div>

  <AppToastStack />
  <AiConfigModal />
  <ImportVideoModal />
  <ConfirmDialog
    v-if="closeConfirmOpen"
    :title="closeConfirmTitle"
    :message="closeConfirmMessage"
    cancel-label="返回编辑"
    confirm-label="放弃并退出"
    danger
    @cancel="cancelCloseConfirm"
    @confirm="confirmCloseDiscard"
  />
  <div
    v-if="update.busy"
    class="modal-backdrop"
    role="presentation"
  >
    <div
      class="modal update-progress-modal"
      role="dialog"
      aria-modal="true"
      aria-labelledby="update-progress-title"
    >
      <h3 id="update-progress-title" class="modal-title">正在更新 LocalScribe</h3>
      <p class="modal-message" role="status">{{ update.installMessage || "正在准备更新…" }}</p>
      <div
        class="update-progress-track"
        role="progressbar"
        aria-label="更新下载进度"
        aria-valuemin="0"
        :aria-valuemax="update.progressPercent !== null ? 100 : undefined"
        :aria-valuenow="update.progressPercent ?? undefined"
        :aria-valuetext="
          update.progressPercent !== null ? `已下载 ${update.progressPercent}%` : '正在连接更新服务器'
        "
      >
        <div
          class="update-progress-bar"
          :class="{ indeterminate: update.progressPercent === null }"
          :style="update.progressPercent !== null ? { width: `${update.progressPercent}%` } : undefined"
          aria-hidden="true"
        ></div>
      </div>
      <p v-if="update.progressPercent !== null" class="modal-hint num">
        {{ update.progressPercent }}% · 请勿关闭窗口，安装完成后会自动重启，本地数据不受影响。
      </p>
      <p v-else class="modal-hint">
        正在连接更新服务器，请勿关闭窗口，安装完成后会自动重启，本地数据不受影响。
      </p>
    </div>
  </div>
</template>
