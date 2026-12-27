<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import type { Component } from "vue";
import { useAppStore } from "@/stores/app";
import type { ViewId } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useModelsStore } from "@/stores/models";
import { useAiStore } from "@/stores/ai";
import { backendDisplayLabel } from "@/services/format";
import LiveView from "@/views/LiveView.vue";
import HistoryView from "@/views/HistoryView.vue";
import ModelsView from "@/views/ModelsView.vue";
import DiagnosticsView from "@/views/DiagnosticsView.vue";
import AppToastStack from "@/components/AppToastStack.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";

const app = useAppStore();
const session = useSessionStore();
const models = useModelsStore();
const ai = useAiStore();

const booting = ref(true);

const NAV_ITEMS: ReadonlyArray<{
  id: ViewId;
  label: string;
  hint: string;
  icon: string;
}> = [
  {
    id: "live",
    label: "实时转写",
    hint: "捕获系统播放音频",
    icon: "M12 15a3 3 0 0 0 3-3V6a3 3 0 1 0-6 0v6a3 3 0 0 0 3 3ZM5 11a7 7 0 0 0 14 0M12 18v3M8 21h8",
  },
  {
    id: "history",
    label: "历史记录",
    hint: "回看、编辑与导出",
    icon: "M12 8v4l3 2M3 12a9 9 0 1 0 3-6.7L3 8M3 3v5h5",
  },
  {
    id: "models",
    label: "模型管理",
    hint: "下载、导入与激活",
    icon: "M12 3 3 7.5 12 12l9-4.5L12 3ZM3 12l9 4.5 9-4.5M3 16.5 12 21l9-4.5",
  },
  {
    id: "diagnostics",
    label: "运行诊断",
    hint: "文件校验与偏好",
    icon: "M3 12h4l3-7 4 14 3-7h4",
  },
];

const views: Record<ViewId, Component> = {
  live: LiveView,
  history: HistoryView,
  models: ModelsView,
  diagnostics: DiagnosticsView,
};

const currentView = computed<Component>(() => views[app.view]);

const transcribingLabel = computed<string | null>(() => {
  if (session.isLive) return "正在转写";
  if (session.isPaused) return "转写已暂停";
  if (session.state === "pausing") return "正在暂停…";
  if (session.state === "stopping") return "正在停止…";
  if (session.state === "loading") return "正在连接会话…";
  return null;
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

onMounted(() => {
  void boot();
});
</script>

<template>
  <div v-if="booting || (app.loading && !app.initialized)" class="boot-screen">
    <div class="boot-card">
      <div class="brand-mark" aria-hidden="true">
        <span></span><span></span><span></span><span></span>
      </div>
      <p class="boot-text">正在初始化本地转写工作台…</p>
    </div>
  </div>

  <div v-else-if="app.error && !app.initialized" class="boot-screen">
    <div class="boot-card panel">
      <h1 class="empty-title">初始化失败</h1>
      <p class="boot-error">{{ app.error.message }} [{{ app.error.code }}]</p>
      <button class="btn btn-primary" type="button" @click="boot">重试</button>
    </div>
  </div>

  <div v-else class="app-shell">
    <aside class="sidebar">
      <div class="brand">
        <div class="brand-mark" aria-hidden="true">
          <span></span><span></span><span></span><span></span>
        </div>
        <div>
          <div class="brand-name">LocalScribe</div>
          <div class="brand-tag">本地转写工作台</div>
        </div>
      </div>

      <nav class="nav" aria-label="主导航">
        <button
          v-for="item in NAV_ITEMS"
          :key="item.id"
          class="nav-item"
          :class="{ active: app.view === item.id }"
          type="button"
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
            <span class="nav-hint">{{ item.hint }}</span>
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
          v-if="session.unsavedCount > 0"
          class="sidebar-status sidebar-status-danger"
          role="status"
        >
          <span class="status-dot dot-danger" aria-hidden="true"></span>
          {{ session.unsavedCount }} 段文字未保存
        </div>
        <div v-if="transcribingLabel" class="sidebar-status sidebar-status-teal" role="status">
          <span class="status-dot dot-live" aria-hidden="true"></span>
          {{ transcribingLabel }}
        </div>

        <button
          class="sidebar-engine"
          type="button"
          @click="app.setView('diagnostics')"
        >
          <span class="engine-row">
            <span
              class="status-dot"
              :class="app.runtimeReady ? 'dot-ok' : 'dot-danger'"
              aria-hidden="true"
            ></span>
            <span>{{ app.runtimeReady ? "引擎就绪" : "引擎未就绪" }}</span>
          </span>
          <span class="engine-hint">{{ backendDisplayLabel(app.runtime?.backend) }}</span>
        </button>

        <div class="sidebar-model">
          <span class="sidebar-label">当前模型</span>
          <span class="sidebar-model-name">{{ app.activeModelLabel }}</span>
        </div>
      </footer>
    </aside>

    <main class="workspace">
      <component :is="currentView" />
    </main>
  </div>

  <AppToastStack />
  <AiConfigModal />
</template>
