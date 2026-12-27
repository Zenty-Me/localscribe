<script setup lang="ts">
import { nextTick, onUnmounted, ref, watch } from "vue";
import { useSessionStore } from "@/stores/session";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { useAppStore } from "@/stores/app";
import { toAppError } from "@/services/errors";

const session = useSessionStore();
const app = useAppStore();
const busy = ref(false);
const dialogEl = ref<HTMLElement | null>(null);
const cancelButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

function requestCancel(): void {
  if (busy.value) return;
  session.cancelOverwrite();
}

watch(
  () => Boolean(session.pendingOverwrite),
  (open) => {
    if (open) {
      previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      if (unregisterOverlay === null) {
        unregisterOverlay = registerOverlayEscape(() => {
          requestCancel();
          return true;
        });
      }
      void nextTick(() => cancelButtonEl.value?.focus());
    } else {
      if (unregisterOverlay !== null) {
        unregisterOverlay();
        unregisterOverlay = null;
      }
      if (previouslyFocused?.isConnected) previouslyFocused.focus();
      previouslyFocused = null;
    }
  },
  { immediate: true },
);

onUnmounted(() => {
  unregisterOverlay?.();
  if (previouslyFocused?.isConnected) previouslyFocused.focus();
});

async function confirm(): Promise<void> {
  if (busy.value) return;
  busy.value = true;
  try {
    await session.confirmOverwrite();
  } catch (e) {
    app.pushToast(`覆盖导出失败：${toAppError(e).message}`, "error");
  } finally {
    busy.value = false;
  }
}

function onTab(event: KeyboardEvent): void {
  trapFocus(event, dialogEl.value);
}
</script>

<template>
  <div
    v-if="session.pendingOverwrite"
    class="modal-backdrop"
    role="presentation"
    @click.self="requestCancel"
  >
    <div
      ref="dialogEl"
      class="modal dialog"
      role="alertdialog"
      aria-modal="true"
      aria-label="确认覆盖导出文件"
      @keydown.tab="onTab"
    >
      <h3 class="modal-title">文件已存在，是否确认覆盖？</h3>
      <p class="modal-message">
        目标文件
        <code class="code-inline">{{ session.pendingOverwrite.grant.display_name }}</code>
        已存在。确认后将原子替换该文件，旧内容无法恢复。
      </p>
      <p v-if="session.pendingOverwrite.expectedLastSeq" class="modal-hint num">
        导出基准序号：{{ session.pendingOverwrite.expectedLastSeq }}
      </p>
      <div class="modal-actions">
        <button
          ref="cancelButtonEl"
          class="btn btn-ghost"
          type="button"
          :disabled="busy"
          @click="requestCancel"
        >
          取消
        </button>
        <button class="btn btn-primary" type="button" :disabled="busy" @click="confirm">
          {{ busy ? "正在覆盖…" : "确认覆盖" }}
        </button>
      </div>
    </div>
  </div>
</template>
