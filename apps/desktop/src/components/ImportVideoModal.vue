<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";

const ai = useAiStore();
const app = useAppStore();
const history = useHistoryStore();

const url = ref("");
const cookiesBrowser = ref("");
const autoOrganize = ref(true);
const includeKeyframes = ref(true);
const includeMermaid = ref(true);
const includeAiImages = ref(false);
const cancelledByUser = ref(false);

const hasTools = computed(() => Boolean(ai.videoTools?.yt_dlp_path));
const canSubmit = computed(
  () => url.value.trim().length > 0 && !ai.importingVideo && hasTools.value,
);

watch(
  () => ai.importModalOpen,
  async (open) => {
    if (!open) return;
    ai.importError = null;
    if (!ai.videoTools) {
      await ai.loadVideoTools().catch(() => {});
    }
    if (!ai.configLoaded) {
      await ai.loadConfig().catch(() => {});
    }
    ai.syncImageGenDefault(Boolean(ai.config.image_gen?.enabled));
    includeAiImages.value = ai.visualOptions.include_ai_images;
  },
);

function onAiImagesChange(event: Event): void {
  const checked = (event.target as HTMLInputElement).checked;
  includeAiImages.value = checked;
  ai.setVisualOptions({ include_ai_images: checked });
}

async function submit(): Promise<void> {
  if (!canSubmit.value) return;
  cancelledByUser.value = false;
  const browser = cookiesBrowser.value || null;
  ai.preferredCookiesBrowser = browser;
  ai.setVisualOptions({
    include_keyframes: includeKeyframes.value,
    include_mermaid: includeMermaid.value,
    include_ai_images: includeAiImages.value,
    max_keyframes: 4,
    max_ai_images: 2,
  });
  await ai.importVideo({
    url: url.value.trim(),
    cookiesBrowser: browser,
    onCompleted: async (session, usedSubtitles) => {
      if (cancelledByUser.value) return;
      url.value = "";
      ai.closeImportModal();
      await history.loadSessions(true);
      app.pushToast(
        usedSubtitles
          ? `已提取字幕并导入「${session.title}」`
          : `已离线转写并导入「${session.title}」`,
        "success",
      );
      app.openSessionForOrganize(session.id, autoOrganize.value && ai.hasConfiguredProvider);
    },
  });
}

function close(): void {
  if (ai.importingVideo) {
    cancelledByUser.value = true;
    void ai.cancelVideoImport();
  }
  ai.closeImportModal();
}
</script>

<template>
  <Teleport to="body">
    <div
      v-if="ai.importModalOpen"
      class="modal-backdrop"
      role="presentation"
      @click.self="close"
    >
      <section
        class="modal import-video-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="import-video-title"
      >
        <header class="import-modal-head">
          <div>
            <h2 id="import-video-title" class="modal-title">导入在线视频</h2>
            <p class="field-hint">
              支持 YouTube、B 站等链接：优先秒提字幕；无字幕时自动走本机 GPU 离线转写。
            </p>
          </div>
          <button class="icon-btn" type="button" aria-label="关闭" @click="close">×</button>
        </header>

        <div v-if="ai.videoTools && !ai.videoTools.yt_dlp_path" class="banner banner-warn">
          <span>未检测到 <code class="code-inline">yt-dlp</code>，请安装后重启或放入 PATH。</span>
        </div>

        <div class="field">
          <label class="field-label" for="video-url-input">视频链接</label>
          <input
            id="video-url-input"
            v-model="url"
            class="input"
            type="url"
            :disabled="ai.importingVideo"
            placeholder="https://www.youtube.com/watch?v=... 或 https://www.bilibili.com/video/BV..."
            @keydown.enter.prevent="submit"
          />
        </div>

        <div class="import-options-row">
          <div class="field">
            <label class="field-label" for="cookie-browser">浏览器 Cookie（可选）</label>
            <select
              id="cookie-browser"
              v-model="cookiesBrowser"
              class="select"
              :disabled="ai.importingVideo"
            >
              <option value="">不使用（默认）</option>
              <option value="edge">Microsoft Edge（推荐解锁 B 站 AI 字幕）</option>
              <option value="chrome">Google Chrome</option>
              <option value="firefox">Firefox</option>
            </select>
          </div>
        </div>

        <div class="import-visual-box">
          <label class="ai-check-row">
            <input v-model="autoOrganize" type="checkbox" :disabled="ai.importingVideo" />
            <span><strong>导入后自动 AI 整理为图文 Markdown 笔记</strong></span>
          </label>
          <div v-if="autoOrganize" class="visual-chips-row">
            <label class="visual-chip" :class="{ active: includeKeyframes }">
              <input v-model="includeKeyframes" type="checkbox" :disabled="ai.importingVideo" />
              <span>视频原画关键帧</span>
            </label>
            <label class="visual-chip" :class="{ active: includeMermaid }">
              <input v-model="includeMermaid" type="checkbox" :disabled="ai.importingVideo" />
              <span>矢量流程图</span>
            </label>
            <label class="visual-chip" :class="{ active: includeAiImages }">
              <input
                :checked="includeAiImages"
                type="checkbox"
                :disabled="ai.importingVideo"
                @change="onAiImagesChange"
              />
              <span>AI 文生配图{{ ai.config.image_gen?.enabled ? "（Magpie）" : "" }}</span>
            </label>
          </div>
        </div>

        <div v-if="ai.importingVideo" class="import-progress-box">
          <div class="import-progress-head">
            <span class="engine-row">
              <span class="status-dot dot-live" aria-hidden="true"></span>
              <span>{{ ai.importProgressMessage || "正在导入…" }}</span>
            </span>
            <span v-if="ai.importProgressPercent !== null" class="num field-hint">
              {{ ai.importProgressPercent }}%
            </span>
          </div>
          <div class="progress-track">
            <div
              class="progress-fill"
              :class="{ indeterminate: ai.importProgressPercent === null }"
              :style="{
                width:
                  ai.importProgressPercent !== null ? `${ai.importProgressPercent}%` : undefined,
              }"
            ></div>
          </div>
        </div>

        <div v-if="ai.importError" class="banner banner-danger" role="alert">
          <span>{{ ai.importError.message }}</span>
        </div>

        <footer class="modal-actions">
          <button class="btn btn-ghost" type="button" @click="close">
            {{ ai.importingVideo ? "取消导入" : "取消" }}
          </button>
          <button
            class="btn btn-primary"
            type="button"
            :disabled="!canSubmit"
            @click="submit"
          >
            {{ ai.importingVideo ? "导入中…" : "开始导入" }}
          </button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>
