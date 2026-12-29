<script setup lang="ts">
import { computed, ref } from "vue";
import { ipc } from "@/services/ipc";
import type { UpdateInfo, UpdateProgressEvent } from "@/services/ipc";
import { toAppError } from "@/services/errors";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useModelsStore } from "@/stores/models";
import { useSessionStore } from "@/stores/session";
import type { AppError } from "@/types/protocol";

const app = useAppStore();
const ai = useAiStore();
const history = useHistoryStore();
const models = useModelsStore();
const session = useSessionStore();

const checking = ref(false);
const busy = ref(false);
const checked = ref(false);
const info = ref<UpdateInfo | null>(null);
const error = ref<AppError | null>(null);
const downloaded = ref(0);
const contentLength = ref<number | null>(null);
const installMessage = ref("");
const installStarted = ref(false);

const dirtyCount = computed(
  () =>
    ai.dirtySourceDraftCount +
    history.dirtySegmentDraftCount +
    (session.hasDirtyEditDraft ? 1 : 0),
);
const blockers = computed(() => {
  const reasons: string[] = [];
  if (dirtyCount.value > 0) reasons.push(`${dirtyCount.value} 处未保存的修改`);
  if (session.state !== "idle") reasons.push("录音转写正在进行");
  if (session.unsavedCount > 0) reasons.push(`${session.unsavedCount} 条未保存的转录`);
  if (ai.hasActiveWork) reasons.push("AI 笔记整理正在进行");
  if (
    models.installing ||
    models.submitting ||
    models.cancellingJobId !== null ||
    models.activatingKey !== null
  ) {
    reasons.push("语音模型任务正在进行");
  }
  if (app.hasExternalBackgroundJobs) reasons.push("后台 Agent 任务正在运行");
  return reasons;
});
const progressPercent = computed(() => {
  if (!contentLength.value || contentLength.value <= 0) return null;
  return Math.min(100, Math.round((downloaded.value / contentLength.value) * 100));
});
const canInstall = computed(
  () => info.value !== null && !checking.value && !busy.value && blockers.value.length === 0,
);

function applyProgress(event: UpdateProgressEvent): void {
  if (event.event === "started") {
    contentLength.value = event.content_length;
    downloaded.value = 0;
    installMessage.value = "正在下载更新…";
  } else if (event.event === "progress") {
    downloaded.value = event.downloaded;
    if (event.content_length !== null) contentLength.value = event.content_length;
    installMessage.value = "正在下载更新…";
  } else if (event.event === "finished") {
    installMessage.value = "下载完成，正在准备安装…";
  } else {
    installStarted.value = true;
    installMessage.value = "正在启动安装程序，应用即将自动重启…";
  }
}

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

async function checkForUpdate(): Promise<void> {
  if (checking.value || busy.value) return;
  checking.value = true;
  error.value = null;
  info.value = null;
  checked.value = false;
  installStarted.value = false;
  installMessage.value = "";
  try {
    info.value = await ipc().checkUpdate();
    checked.value = true;
  } catch (e) {
    error.value = toAppError(e);
  } finally {
    checking.value = false;
  }
}

async function downloadAndInstall(): Promise<void> {
  if (busy.value || info.value === null) return;
  error.value = null;
  await app.refreshBackgroundJobsLatest();
  if (blockers.value.length > 0) return;
  busy.value = true;
  installStarted.value = false;
  downloaded.value = 0;
  contentLength.value = null;
  installMessage.value = "正在准备下载…";
  try {
    await ipc().downloadAndInstallUpdate(applyProgress);
    installMessage.value = "安装程序已启动，请按照系统提示完成更新。";
  } catch (e) {
    error.value = toAppError(e);
    installMessage.value = "";
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <section class="view update-view">
    <header class="panel-header">
      <div>
        <h2 class="panel-title">软件更新</h2>
        <p class="panel-subtitle">
          从 GitHub Releases 检查 LocalScribe 新版本，下载并安装后会自动重启应用，本地数据与模型不受影响。
        </p>
      </div>
      <button
        class="btn btn-primary"
        type="button"
        :disabled="checking || busy"
        @click="checkForUpdate"
      >
        {{ checking ? "正在检查…" : "检查更新" }}
      </button>
    </header>

    <div class="panel-body">
      <div v-if="error" class="banner banner-danger" role="alert">
        <div>
          <strong>更新操作失败</strong>
          <p>{{ error.message }}</p>
        </div>
        <button
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="checking || busy"
          @click="checkForUpdate"
        >
          重试
        </button>
      </div>

      <div v-if="busy" class="update-progress" role="status">
        <p>{{ installMessage }}</p>
        <div class="update-progress-track">
          <div
            class="update-progress-bar"
            :class="{ indeterminate: progressPercent === null }"
            :style="progressPercent !== null ? { width: `${progressPercent}%` } : undefined"
          />
        </div>
        <span v-if="progressPercent !== null" class="field-hint num">
          {{ formatBytes(downloaded) }} / {{ formatBytes(contentLength ?? 0) }} · {{ progressPercent }}%
        </span>
        <span v-else class="field-hint">正在连接更新服务器…</span>
      </div>

      <div v-else-if="checked && info === null" class="banner banner-ok" role="status">
        <div>
          <strong>当前已是最新版本</strong>
          <p>没有发现可用的更新。</p>
        </div>
      </div>

      <section v-else-if="info" class="update-card">
        <header class="update-card-header">
          <div>
            <h3 class="panel-title">发现新版本 {{ info.version }}</h3>
            <p class="field-hint num">当前版本 {{ info.current_version }}</p>
          </div>
          <span class="badge badge-teal">可更新</span>
        </header>
        <p v-if="info.date" class="field-hint num">发布时间：{{ info.date }}</p>
        <pre v-if="info.body" class="update-notes">{{ info.body }}</pre>
        <div v-if="blockers.length > 0" class="banner banner-warn" role="status">
          <div>
            <strong>暂时无法安装更新</strong>
            <p>{{ blockers.join("；") }}。请先处理后再试。</p>
          </div>
        </div>
        <p v-else class="field-hint">
          安装过程会关闭当前窗口并由安装程序自动重启，未保存的修改不会被丢弃。
        </p>
        <p v-if="installMessage && !busy" class="banner banner-ok" role="status">
          {{ installMessage }}
        </p>
        <div class="view-actions">
          <button
            class="btn btn-primary"
            type="button"
            :disabled="!canInstall"
            @click="downloadAndInstall"
          >
            {{ installStarted ? "正在启动安装程序…" : "下载并安装更新" }}
          </button>
        </div>
      </section>

      <div v-else-if="!checking && !checked" class="empty-inline">
        点击右上角「检查更新」获取最新版本信息。
      </div>
    </div>
  </section>
</template>

<style scoped>
.update-view {
  display: grid;
  gap: 16px;
}

.update-progress {
  display: grid;
  gap: 10px;
}

.update-progress-track {
  height: 8px;
  overflow: hidden;
  border-radius: 999px;
  background: var(--surface-3, rgba(127, 127, 127, 0.16));
}

.update-progress-bar {
  height: 100%;
  border-radius: inherit;
  background: var(--accent, #2563eb);
  transition: width 0.2s ease;
}

.update-progress-bar.indeterminate {
  width: 35%;
  animation: update-indeterminate 1.2s ease-in-out infinite;
}

@keyframes update-indeterminate {
  from {
    transform: translateX(-100%);
  }
  to {
    transform: translateX(300%);
  }
}

.update-card {
  display: grid;
  gap: 12px;
  padding: 16px;
  border: 1px solid var(--border, rgba(127, 127, 127, 0.24));
  border-radius: 12px;
}

.update-card-header {
  display: flex;
  justify-content: space-between;
  align-items: flex-start;
  gap: 12px;
}

.update-notes {
  margin: 0;
  max-height: 240px;
  overflow: auto;
  padding: 12px;
  border-radius: 8px;
  background: var(--surface-2, rgba(127, 127, 127, 0.08));
  font: inherit;
  font-size: 0.9em;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-word;
}
</style>
