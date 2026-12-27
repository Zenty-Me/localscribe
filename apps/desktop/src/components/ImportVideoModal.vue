<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { useAiStore } from "@/stores/ai";
import AppIcon from "@/components/AppIcon.vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";

const ai = useAiStore();

const url = ref("");
const cookiesBrowser = ref("");
const autoOrganize = ref(true);
const includeKeyframes = ref(true);
const includeMermaid = ref(true);
const includeAiImages = ref(false);
const urlInputEl = ref<HTMLInputElement | null>(null);
const modalEl = ref<HTMLElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

const hasTools = computed(() => Boolean(ai.videoTools?.yt_dlp_path));
const canSubmit = computed(
  () => url.value.trim().length > 0 && !ai.importingVideo && hasTools.value,
);

watch(
  () => ai.importModalOpen,
  (open) => {
    if (!open) {
      unregisterOverlay?.();
      unregisterOverlay = null;
      const target = previouslyFocused;
      previouslyFocused = null;
      if (target && target.isConnected) target.focus();
      return;
    }
    previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    unregisterOverlay?.();
    unregisterOverlay = registerOverlayEscape(() => {
      close();
      return true;
    });
    ai.importError = null;
    focusUrlInput();
    void hydrateModal();
  },
  { flush: "post" },
);

function focusUrlInput(): void {
  const input = urlInputEl.value ?? document.querySelector<HTMLInputElement>("#video-url-input");
  input?.focus();
  input?.select();
}

async function hydrateModal(): Promise<void> {
  if (!ai.videoTools) {
    await ai.loadVideoTools().catch(() => {});
  }
  if (!ai.configLoaded) {
    await ai.loadConfig().catch(() => {});
  }
  ai.syncImageGenDefault(Boolean(ai.config.image_gen?.enabled));
  includeAiImages.value = ai.visualOptions.include_ai_images;
  // Hydration can re-render the modal before the user interacts; restore focus if it fell back to body.
  if (ai.importModalOpen && document.activeElement === document.body) {
    focusUrlInput();
  }
}

onUnmounted(() => {
  unregisterOverlay?.();
});

function onAiImagesChange(event: Event): void {
  const checked = (event.target as HTMLInputElement).checked;
  includeAiImages.value = checked;
  ai.setVisualOptions({ include_ai_images: checked });
}

function submit(): void {
  if (!canSubmit.value) return;
  const browser = cookiesBrowser.value || null;
  ai.preferredCookiesBrowser = browser;
  ai.setVisualOptions({
    include_keyframes: includeKeyframes.value,
    include_mermaid: includeMermaid.value,
    include_ai_images: includeAiImages.value,
    max_keyframes: 4,
    max_ai_images: 2,
  });
  const targetUrl = url.value.trim();
  url.value = "";
  ai.closeImportModal();
  ai.startBackgroundVideoImport({
    url: targetUrl,
    cookiesBrowser: browser,
    autoOrganize: autoOrganize.value,
  });
}

function close(): void {
  ai.closeImportModal();
}

function onModalTab(event: KeyboardEvent): void {
  trapFocus(event, modalEl.value);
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
        ref="modalEl"
        class="modal import-video-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="import-video-title"
        @keydown.tab="onModalTab"
      >
        <header class="import-modal-head">
          <div>
            <h2 id="import-video-title" class="modal-title">导入在线视频</h2>
            <p class="field-hint">
              支持 YouTube、B 站等链接：优先秒提字幕；无字幕时自动走本机 GPU 离线转写。
            </p>
          </div>
          <button class="icon-btn" type="button" aria-label="关闭" @click="close">
            <AppIcon name="x" :size="16" />
          </button>
        </header>

        <div v-if="ai.videoTools && !ai.videoTools.yt_dlp_path" class="banner banner-warn">
          <span>未检测到 <code class="code-inline">yt-dlp</code>，请安装后重启或放入 PATH。</span>
        </div>

        <div class="field">
          <label class="field-label" for="video-url-input">视频链接</label>
          <input
            ref="urlInputEl"
            id="video-url-input"
            v-model="url"
            class="input"
            type="url"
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
            <input v-model="autoOrganize" type="checkbox" />
            <span><strong>导入后自动 AI 整理为图文 Markdown 笔记</strong></span>
          </label>
          <div v-if="autoOrganize" class="visual-chips-row">
            <label class="visual-chip" :class="{ active: includeKeyframes }">
              <input v-model="includeKeyframes" type="checkbox" />
              <span>视频原画关键帧</span>
            </label>
            <label class="visual-chip" :class="{ active: includeMermaid }">
              <input v-model="includeMermaid" type="checkbox" />
              <span>矢量流程图</span>
            </label>
            <label class="visual-chip" :class="{ active: includeAiImages }">
              <input
                :checked="includeAiImages"
                type="checkbox"
                @change="onAiImagesChange"
              />
              <span>AI 文生配图{{ ai.config.image_gen?.enabled ? "（Magpie）" : "" }}</span>
            </label>
          </div>
        </div>

        <div v-if="ai.importingVideo" class="banner banner-info">
          <span>已有视频在后台导入中，请在侧边栏任务卡查看进度或取消。</span>
        </div>

        <footer class="modal-actions">
          <button class="btn btn-ghost" type="button" @click="close">取消</button>
          <button
            class="btn btn-primary"
            type="button"
            :disabled="!canSubmit"
            @click="submit"
          >开始导入</button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>
