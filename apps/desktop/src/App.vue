<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import type { Component } from "vue";
import { useAppStore } from "@/stores/app";
import type { ViewId } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useModelsStore } from "@/stores/models";
import { useAiStore } from "@/stores/ai";
import LiveView from "@/views/LiveView.vue";
import HistoryView from "@/views/HistoryView.vue";
import SettingsView from "@/views/SettingsView.vue";
import AppToastStack from "@/components/AppToastStack.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import ImportVideoModal from "@/components/ImportVideoModal.vue";

const app = useAppStore();
const session = useSessionStore();
const models = useModelsStore();
const ai = useAiStore();

const booting = ref(true);
const sidebarCollapsed = ref(false);

const PRIMARY_NAV: ReadonlyArray<{
  id: "live" | "history";
  label: string;
  icon: string;
}> = [
  {
    id: "live",
    label: "录音转写",
    icon: "M12 15a3 3 0 0 0 3-3V6a3 3 0 1 0-6 0v6a3 3 0 0 0 3 3ZM5 11a7 7 0 0 0 14 0M12 18v3M8 21h8",
  },
  {
    id: "history",
    label: "笔记与记录",
    icon: "M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8ZM14 2v6h6M8 13h8M8 17h5",
  },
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

const backgroundOrganizing = computed(
  () => ai.generating && Boolean(ai.backgroundOrganizingSessionId),
);

const backgroundTaskPercent = computed<number | null>(() =>
  ai.importingVideo ? ai.importProgressPercent : null,
);

const backgroundTaskTitle = computed(() =>
  ai.importingVideo ? "正在后台导入视频" : "正在后台整理 AI 笔记",
);

const backgroundTaskMessage = computed(() =>
  ai.importingVideo
    ? (ai.importProgressMessage ?? "正在解析视频…")
    : (ai.progressMessage ?? "正在生成笔记…"),
);

function cancelBackgroundTask(): void {
  if (ai.importingVideo) {
    void ai.cancelVideoImport();
  } else if (ai.generating) {
    void ai.cancelGeneration();
  }
}

function openReadyNotification(): void {
  const ready = ai.readyNotification;
  if (!ready) return;
  ai.dismissReadyNotification();
  app.openSessionForOrganize(ready.sessionId, false);
}

const engineBrief = computed(() => {
  if (!app.runtimeReady) return "引擎需检查";
  if (!app.activeModel) return "未安装语音模型";
  const isGpu = (app.runtime?.backend ?? "").toLowerCase().includes("cuda");
  return isGpu ? "GPU 就绪" : "CPU 就绪";
});

async function boot(): Promise<void> {
  booting.value = true;
  try {
    await app.initialize();
    if (app.initialized && app.bootstrap) {
      session.hydrate(app.bootstrap);
      await models.restorePendingJob();
      void ai.loadConfig().catch(() => {});
    }
  } finally {
    booting.value = false;
  }
}

function handleGlobalKeydown(event: KeyboardEvent): void {
  if (event.key === "Escape") {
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
    if (event.key === "\\") {
      event.preventDefault();
      sidebarCollapsed.value = !sidebarCollapsed.value;
    } else if (event.key === "1") {
      event.preventDefault();
      app.setView("live");
    } else if (event.key === "2") {
      event.preventDefault();
      app.setView("history");
    } else if (event.key === ",") {
      event.preventDefault();
      app.openSettings("ai");
    }
  }
}

onMounted(() => {
  void boot();
  window.addEventListener("keydown", handleGlobalKeydown);
});

onUnmounted(() => {
  window.removeEventListener("keydown", handleGlobalKeydown);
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

  <div v-else class="app-shell" :class="{ 'sidebar-collapsed': sidebarCollapsed }">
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
          class="sidebar-toggle"
          type="button"
          :title="sidebarCollapsed ? '展开侧边栏 (Ctrl+\\)' : '收起侧边栏 (Ctrl+\\)'"
          :aria-label="sidebarCollapsed ? '展开侧边栏' : '收起侧边栏'"
          :aria-expanded="!sidebarCollapsed"
          @click="sidebarCollapsed = !sidebarCollapsed"
        >
          <svg
            width="16"
            height="16"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <rect x="3" y="4" width="18" height="16" rx="3" />
            <line x1="9" y1="4" x2="9" y2="20" />
          </svg>
        </button>
      </div>

      <nav class="nav" aria-label="主导航">
        <button
          v-for="item in PRIMARY_NAV"
          :key="item.id"
          class="nav-item"
          :class="{ active: app.view === item.id }"
          type="button"
          :title="sidebarCollapsed ? item.label : undefined"
          :aria-label="sidebarCollapsed ? item.label : undefined"
          :aria-current="app.view === item.id ? 'page' : undefined"
          @click="app.setView(item.id)"
        >
          <svg
            class="nav-icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path :d="item.icon" />
          </svg>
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
          v-if="ai.importingVideo || backgroundOrganizing"
          class="sidebar-task-card"
          role="status"
          aria-live="polite"
        >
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
                width:
                  backgroundTaskPercent !== null ? `${backgroundTaskPercent}%` : undefined,
              }"
            ></div>
          </div>
          <div class="sidebar-task-foot">
            <span class="sidebar-task-message">{{ backgroundTaskMessage }}</span>
            <button class="btn-link-inline" type="button" @click="cancelBackgroundTask">
              取消
            </button>
          </div>
        </div>
        <button
          class="nav-item sidebar-settings-btn"
          :class="{ active: isSettingsActive }"
          type="button"
          :title="`设置 · ${engineBrief} (Ctrl+,)`"
          :aria-current="isSettingsActive ? 'page' : undefined"
          @click="app.openSettings(app.runtimeReady && app.activeModel ? 'ai' : 'models')"
        >
          <svg
            class="nav-icon"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <circle cx="12" cy="12" r="3" />
            <path
              d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z"
            />
          </svg>
          <span class="nav-text">
            <span class="nav-label">设置</span>
            <span class="nav-hint settings-status-hint">
              <span
                class="status-dot"
                :class="app.runtimeReady && app.activeModel ? 'dot-ok' : 'dot-danger'"
                aria-hidden="true"
              ></span>
              {{ engineBrief }}
            </span>
          </span>
        </button>
      </footer>
    </aside>

    <main class="workspace" :class="{ 'workspace-flush': app.view === 'history' }">
      <div class="workspace-alert-strip">
        <div v-if="ai.readyNotification" class="banner banner-ok ready-notification" role="status">
          <span>{{ ai.readyNotification.message }}</span>
          <div class="ready-notification-actions">
            <button class="btn btn-tinted btn-small" type="button" @click="openReadyNotification">
              立即查看
            </button>
            <button
              class="icon-btn icon-btn-small"
              type="button"
              aria-label="关闭通知"
              @click="ai.dismissReadyNotification()"
            >
              ×
            </button>
          </div>
        </div>
        <div
          v-if="app.view !== 'live' && (session.unsavedCount > 0 || transcribingLabel)"
          class="banner banner-danger"
          role="alert"
        >
          <span v-if="session.unsavedCount > 0 && transcribingLabel">
            {{ transcribingLabel }}，且有 {{ session.unsavedCount }} 段文字尚未保存
          </span>
          <span v-else-if="session.unsavedCount > 0">
            <strong>有 {{ session.unsavedCount }} 段文字尚未保存</strong>，请返回「录音转写」处理。
          </span>
          <span v-else class="engine-row">
            <span class="status-dot dot-live" aria-hidden="true"></span>
            <span>{{ transcribingLabel }}</span>
          </span>
          <button class="btn btn-danger btn-small" type="button" @click="app.setView('live')">
            返回录音处理
          </button>
        </div>
      </div>
      <component :is="currentView" />
    </main>
  </div>

  <AppToastStack />
  <AiConfigModal />
  <ImportVideoModal />
</template>
