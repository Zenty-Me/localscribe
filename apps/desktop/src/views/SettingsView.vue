<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from "vue";
import { useAppStore } from "@/stores/app";
import type { SettingsTab } from "@/stores/app";
import { useAiStore } from "@/stores/ai";
import ModelsView from "@/views/ModelsView.vue";
import DiagnosticsView from "@/views/DiagnosticsView.vue";
import UpdateView from "@/views/UpdateView.vue";
import { summarizeError } from "@/services/errors";

const app = useAppStore();
const ai = useAiStore();
const configErrorSummary = computed(() =>
  ai.configError ? summarizeError(ai.configError) : null,
);

const TABS: ReadonlyArray<{ id: SettingsTab; label: string }> = [
  { id: "ai", label: "AI 整理模型" },
  { id: "models", label: "语音识别模型" },
  { id: "diagnostics", label: "引擎与偏好" },
  { id: "update", label: "软件更新" },
];

const tabRefs = ref<HTMLButtonElement[]>([]);

function setTabRef(el: unknown, index: number): void {
  if (el instanceof HTMLButtonElement) tabRefs.value[index] = el;
}

function onTabKeydown(event: KeyboardEvent, index: number): void {
  let next = index;
  if (event.key === "ArrowRight") next = (index + 1) % TABS.length;
  else if (event.key === "ArrowLeft") next = (index - 1 + TABS.length) % TABS.length;
  else if (event.key === "Home") next = 0;
  else if (event.key === "End") next = TABS.length - 1;
  else return;
  event.preventDefault();
  const tab = TABS[next];
  if (!tab) return;
  app.settingsTab = tab.id;
  void nextTick(() => tabRefs.value[next]?.focus());
}

async function retryLoad(): Promise<void> {
  if (ai.loadingConfig) return;
  await ai.loadConfig().catch(() => {});
}

onMounted(() => {
  if (!ai.configLoaded) {
    void ai.loadConfig().catch(() => {});
  }
});
</script>

<template>
  <section class="view settings-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">设置</h1>
        <p class="view-subtitle">管理 AI 笔记模型、本地语音识别模型与运行环境。</p>
      </div>
      <div class="segmented" role="tablist" aria-label="设置分类">
        <button
          v-for="(tab, index) in TABS"
          :id="`settings-tab-${tab.id}`"
          :key="tab.id"
          :ref="(el) => setTabRef(el, index)"
          type="button"
          role="tab"
          class="segmented-item"
          :class="{ active: app.settingsTab === tab.id }"
          :aria-selected="app.settingsTab === tab.id"
          :aria-controls="`settings-panel-${tab.id}`"
          :tabindex="app.settingsTab === tab.id ? 0 : -1"
          @click="app.settingsTab = tab.id"
          @keydown="onTabKeydown($event, index)"
        >
          {{ tab.label }}
        </button>
      </div>
    </header>

    <section
      v-if="app.settingsTab === 'ai'"
      id="settings-panel-ai"
      class="panel"
      role="tabpanel"
      aria-labelledby="settings-tab-ai"
      tabindex="0"
    >
      <header class="panel-header">
        <div>
          <h2 class="panel-title">AI 笔记大模型</h2>
          <p class="panel-subtitle">
            用于将录音转写稿一键整理为结构化 Markdown 笔记，支持全部主流云端与本地 Ollama 模型。
          </p>
        </div>
        <button
          class="btn btn-primary btn-small"
          type="button"
          :disabled="ai.loadingConfig || (!ai.configLoaded && Boolean(ai.configError))"
          @click="ai.openConfigModal()"
        >
          管理模型配置
        </button>
      </header>
      <div class="panel-body">
        <div v-if="ai.loadingConfig && !ai.configLoaded" class="state-inline" role="status">
          正在读取 AI 模型配置…
        </div>
        <div v-else-if="!ai.configLoaded && ai.configError" class="settings-config-error">
          <div class="banner banner-danger" role="alert">
            <div>
              <span>无法读取 AI 模型配置</span>
              <details v-if="configErrorSummary?.detail" class="error-details">
                <summary>查看详情</summary>
                <span>{{ configErrorSummary.detail }}</span>
              </details>
            </div>
          </div>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="ai.loadingConfig"
            @click="retryLoad"
          >
            {{ ai.loadingConfig ? "正在重新读取…" : "重新读取" }}
          </button>
        </div>
        <div v-else-if="ai.config.profiles.length > 0" class="settings-profile-list">
          <div
            v-for="profile in ai.config.profiles"
            :key="profile.id"
            class="settings-profile-row"
            :class="{ active: ai.activeProfile?.id === profile.id }"
          >
            <div class="settings-profile-info">
              <div class="settings-profile-name">
                <span>{{ profile.name }}</span>
                <span v-if="ai.activeProfile?.id === profile.id" class="badge badge-teal">默认</span>
              </div>
              <span class="field-hint num">{{ profile.model }} · {{ profile.base_url }}</span>
            </div>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="!ai.configLoaded || ai.loadingConfig"
              @click="ai.openConfigModal({ profileId: profile.id })"
            >
              编辑
            </button>
          </div>
        </div>
        <div v-else class="empty-inline">
          尚未配置 AI 整理模型，点击右上角「管理模型配置」可一键选择 DeepSeek、OpenAI、Claude、Gemini 或本地 Ollama。
        </div>
      </div>
    </section>

    <div
      v-else-if="app.settingsTab === 'models'"
      id="settings-panel-models"
      class="settings-subview"
      role="tabpanel"
      aria-labelledby="settings-tab-models"
      tabindex="0"
    >
      <ModelsView />
    </div>

    <div
      v-else-if="app.settingsTab === 'diagnostics'"
      id="settings-panel-diagnostics"
      class="settings-subview"
      role="tabpanel"
      aria-labelledby="settings-tab-diagnostics"
      tabindex="0"
    >
      <DiagnosticsView />
    </div>

    <div
      v-else
      id="settings-panel-update"
      class="settings-subview"
      role="tabpanel"
      aria-labelledby="settings-tab-update"
      tabindex="0"
    >
      <UpdateView />
    </div>
  </section>
</template>
