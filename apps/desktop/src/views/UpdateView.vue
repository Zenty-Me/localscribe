<script setup lang="ts">
import { useUpdateStore } from "@/stores/update";

const update = useUpdateStore();

function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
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
        :disabled="!update.canCheck"
        @click="update.checkForUpdate"
      >
        {{ update.checking ? "正在检查…" : "检查更新" }}
      </button>
    </header>

    <div class="panel-body">
      <div v-if="update.error" class="banner banner-danger" role="alert">
        <div>
          <strong>更新操作失败</strong>
          <p>{{ update.error.message }}</p>
        </div>
        <button
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="update.busy || update.checking"
          @click="update.retryFailed"
        >
          重试
        </button>
      </div>

      <div v-if="update.busy" class="update-progress" role="status">
        <p>{{ update.installMessage }}</p>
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
            :style="
              update.progressPercent !== null ? { width: `${update.progressPercent}%` } : undefined
            "
            aria-hidden="true"
          />
        </div>
        <span v-if="update.progressPercent !== null" class="field-hint num">
          {{ formatBytes(update.downloaded) }} /
          {{ formatBytes(update.contentLength ?? 0) }} · {{ update.progressPercent }}%
        </span>
        <span v-else class="field-hint">正在连接更新服务器…</span>
      </div>

      <div
        v-else-if="!update.error && update.checked && update.info === null"
        class="banner banner-ok"
        role="status"
      >
        <div>
          <strong>当前已是最新版本</strong>
          <p>没有发现可用的更新。</p>
        </div>
      </div>

      <section v-else-if="update.info" class="update-card">
        <header class="update-card-header">
          <div>
            <h3 class="panel-title">发现新版本 {{ update.info.version }}</h3>
            <p class="field-hint num">当前版本 {{ update.info.current_version }}</p>
          </div>
          <span class="badge badge-teal">可更新</span>
        </header>
        <p v-if="update.info.date" class="field-hint num">发布时间：{{ update.info.date }}</p>
        <pre v-if="update.info.body" class="update-notes">{{ update.info.body }}</pre>
        <div v-if="update.blockers.length > 0" class="banner banner-warn" role="status">
          <div>
            <strong>暂时无法安装更新</strong>
            <p>{{ update.blockers.join("；") }}。请先处理后再试。</p>
          </div>
        </div>
        <p v-else class="field-hint">
          安装前会再次检查未保存内容与后台任务，安装完成后应用会自动重启。
        </p>
        <p
          v-if="update.installMessage && !update.busy"
          class="banner banner-ok"
          role="status"
        >
          {{ update.installMessage }}
        </p>
        <div class="view-actions">
          <button
            class="btn btn-primary"
            type="button"
            :disabled="!update.canInstall"
            @click="update.downloadAndInstall()"
          >
            {{ update.installStarted ? "正在启动安装程序…" : "下载并安装更新" }}
          </button>
        </div>
      </section>

      <div
        v-else-if="!update.checking && !update.checked && !update.error"
        class="empty-inline"
      >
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
