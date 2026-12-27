<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { useAiStore } from "@/stores/ai";
import AppIcon from "@/components/AppIcon.vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { summarizeError } from "@/services/errors";
import type { NoteVisualOptions } from "@/types/protocol";

const ai = useAiStore();

const url = ref("");
const cookiesBrowser = ref("");
const autoOrganize = ref(true);
const includeKeyframes = ref(true);
const includeMermaid = ref(true);
const includeAiImages = ref(false);
const submitAttempted = ref(false);
const urlInputEl = ref<HTMLInputElement | null>(null);
const modalEl = ref<HTMLElement | null>(null);
const closeButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

const hasTools = computed(() => Boolean(ai.videoTools?.yt_dlp_path));

function isValidVideoUrl(value: string): boolean {
  try {
    const parsed = new URL(value.trim());
    return (
      (parsed.protocol === "http:" || parsed.protocol === "https:") &&
      Boolean(parsed.hostname)
    );
  } catch {
    return false;
  }
}

const urlError = computed<string | null>(() => {
  const value = url.value.trim();
  if (!value) return submitAttempted.value ? "请输入完整的 http(s) 视频链接" : null;
  return isValidVideoUrl(value) ? null : "请输入完整的 http(s) 视频链接";
});

const canSubmit = computed(
  () =>
    url.value.trim().length > 0 &&
    isValidVideoUrl(url.value) &&
    !ai.importingVideo &&
    hasTools.value,
);

const defaultModelHint = computed(() => {
  if (ai.configError) return "无法读取 AI 模型配置";
  if (!ai.hasConfiguredProvider) return "未配置 AI 整理模型（仅导入字幕）";
  return ai.activeProfile?.name ?? "未配置 AI 整理模型（仅导入字幕）";
});

const imageGenProtocolLabel = computed(() => {
  const protocol = ai.config.image_gen?.protocol;
  if (protocol === "magpie_cli") return "Magpie";
  if (protocol === "openai_compatible") return "OpenAI 兼容";
  if (protocol === "gemini") return "Gemini";
  return "";
});

const importErrorSummary = computed(() =>
  ai.importError ? summarizeError(ai.importError) : null,
);
const configErrorSummary = computed(() =>
  ai.configError ? summarizeError(ai.configError) : null,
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
    previouslyFocused =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    unregisterOverlay?.();
    unregisterOverlay = registerOverlayEscape(() => {
      close();
      return true;
    });
    cookiesBrowser.value = "";
    submitAttempted.value = false;
    if (!ai.importingVideo && !url.value && ai.lastFailedImportUrl) {
      url.value = ai.lastFailedImportUrl;
    }
    if (ai.importingVideo) {
      void nextTick(() => closeButtonEl.value?.focus());
    } else {
      focusUrlInput();
    }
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
  if (ai.importModalOpen && !ai.importingVideo && document.activeElement === document.body) {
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
  submitAttempted.value = true;
  if (!canSubmit.value) return;
  const browser = cookiesBrowser.value || null;
  const visuals: NoteVisualOptions = {
    include_keyframes: includeKeyframes.value,
    include_mermaid: includeMermaid.value,
    include_ai_images: includeAiImages.value,
    max_keyframes: 4,
    max_ai_images: 2,
  };
  ai.setVisualOptions(visuals);
  const targetUrl = url.value.trim();
  url.value = "";
  cookiesBrowser.value = "";
  submitAttempted.value = false;
  ai.closeImportModal();
  ai.startBackgroundVideoImport({
    url: targetUrl,
    cookiesBrowser: browser,
    autoOrganize: autoOrganize.value,
    visuals,
  });
}

function cancelRunningImport(): void {
  void ai.cancelVideoImport();
}

async function reloadConfig(): Promise<void> {
  await ai.loadConfig().catch(() => {});
}

function submitOriginalOnly(): void {
  autoOrganize.value = false;
  submit();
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
              优先提取字幕；没有可用字幕时，尝试在本机转写音轨。
            </p>
          </div>
          <button
            ref="closeButtonEl"
            class="icon-btn"
            type="button"
            aria-label="关闭"
            @click="close"
          >
            <AppIcon name="x" :size="16" />
          </button>
        </header>

        <template v-if="ai.importingVideo">
          <div class="import-running-box" role="status" aria-live="polite">
            <div class="import-running-head">
              <strong>正在后台导入视频</strong>
              <span v-if="ai.importProgressPercent !== null" class="num">
                {{ ai.importProgressPercent }}%
              </span>
            </div>
            <div class="progress-track">
              <div
                class="progress-fill"
                :class="{ indeterminate: ai.importProgressPercent === null }"
                :style="{
                  transform:
                    ai.importProgressPercent !== null
                      ? `scaleX(${(ai.importProgressPercent / 100).toFixed(4)})`
                      : undefined,
                }"
              ></div>
            </div>
            <p class="field-hint">{{ ai.importProgressMessage ?? "正在解析视频…" }}</p>
            <div v-if="ai.cancelImportError" class="banner banner-danger" role="alert">
              <span>{{ ai.cancelImportError }}</span>
              <button
                class="btn btn-ghost btn-small"
                type="button"
                :disabled="ai.cancellingVideoImport"
                @click="cancelRunningImport"
              >
                重试取消
              </button>
            </div>
          </div>
          <footer class="modal-actions">
            <button class="btn btn-ghost" type="button" @click="close">关闭，后台继续</button>
            <button
              v-if="!ai.cancelImportError"
              class="btn btn-danger"
              type="button"
              :disabled="ai.cancellingVideoImport"
              @click="cancelRunningImport"
            >
              {{ ai.cancellingVideoImport ? "正在取消…" : "取消导入" }}
            </button>
          </footer>
        </template>

        <template v-else>
          <div v-if="ai.importError && importErrorSummary" class="banner banner-danger" role="alert">
            <span>{{ importErrorSummary.title }}</span>
            <details v-if="importErrorSummary.detail" class="error-details">
              <summary>查看详情</summary>
              <span>{{ importErrorSummary.detail }}</span>
            </details>
          </div>
          <div v-if="ai.configError && configErrorSummary" class="banner banner-danger" role="alert">
            <span>无法读取 AI 模型配置</span>
            <details class="error-details">
              <summary>查看详情</summary>
              <span>{{ configErrorSummary.detail }}</span>
            </details>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="ai.loadingConfig"
              @click="reloadConfig"
            >
              {{ ai.loadingConfig ? "正在读取…" : "重新读取" }}
            </button>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="!canSubmit"
              @click="submitOriginalOnly"
            >
              仅导入原文
            </button>
          </div>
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
              :aria-invalid="Boolean(urlError)"
              aria-describedby="video-url-error"
              @input="submitAttempted = false"
              @keydown.enter.prevent="submit"
            />
            <p v-if="urlError" id="video-url-error" class="field-error" role="alert">
              {{ urlError }}
            </p>
          </div>

          <details class="import-cookie-details">
            <summary>需要登录态的字幕（可选）</summary>
            <p class="field-hint">
              本次导入和截帧会使用所选浏览器的登录状态。
            </p>
            <div class="field">
              <label class="field-label" for="cookie-browser">浏览器 Cookie</label>
              <select id="cookie-browser" v-model="cookiesBrowser" class="select">
                <option value="">不使用（默认）</option>
                <option value="edge">Microsoft Edge（推荐解锁 B 站 AI 字幕）</option>
                <option value="chrome">Google Chrome</option>
                <option value="firefox">Firefox</option>
              </select>
            </div>
          </details>

          <div class="import-visual-box">
            <label class="ai-check-row">
              <input v-model="autoOrganize" type="checkbox" />
              <span><strong>导入后自动 AI 整理为图文 Markdown 笔记</strong></span>
            </label>
            <p v-if="autoOrganize" class="field-hint import-auto-model-hint">
              当前默认模型：{{ defaultModelHint }}
            </p>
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
                <span>AI 文生配图{{ ai.config.image_gen?.enabled && imageGenProtocolLabel ? `（${imageGenProtocolLabel}）` : "" }}</span>
              </label>
            </div>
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
        </template>
      </section>
    </div>
  </Teleport>
</template>
