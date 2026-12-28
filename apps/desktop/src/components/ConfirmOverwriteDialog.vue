<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { useSessionStore } from "@/stores/session";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { summarizeError, toAppError } from "@/services/errors";
import type { ExportFormat } from "@/types/protocol";

const session = useSessionStore();
const busy = ref(false);
const activeTarget = computed(() => session.pendingOverwrite ?? session.exportFailure);
const FORMAT_LABELS: Record<ExportFormat, string> = {
  markdown: "Markdown (.md)",
  txt: "纯文本 (.txt)",
  srt: "字幕 (.srt)",
  json: "JSON (.json)",
};
const dialogEl = ref<HTMLElement | null>(null);
const cancelButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

function focusDialogPrimary(): void {
  void nextTick(() => {
    if (busy.value) {
      dialogEl.value?.focus();
      return;
    }
    const target = cancelButtonEl.value;
    if (target) {
      target.focus();
      return;
    }
    dialogEl.value?.focus();
  });
}

function requestCancel(): void {
  if (busy.value) return;
  session.cancelOverwrite();
}

watch(
  () => Boolean(activeTarget.value),
  (open) => {
    if (open) {
      previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      if (unregisterOverlay === null) {
        unregisterOverlay = registerOverlayEscape(() => {
          requestCancel();
          return true;
        });
      }
      focusDialogPrimary();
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

watch(
  () => [Boolean(session.pendingOverwrite), Boolean(session.exportFailure), busy.value] as const,
  () => {
    if (!activeTarget.value) return;
    focusDialogPrimary();
  },
  { flush: "post" },
);

onUnmounted(() => {
  unregisterOverlay?.();
  if (previouslyFocused?.isConnected) previouslyFocused.focus();
});

async function confirm(): Promise<void> {
  if (busy.value || !session.pendingOverwrite) return;
  busy.value = true;
  try {
    await session.confirmOverwrite();
  } catch {
    // Failure state stays in the dialog with a retry that picks a new target.
  } finally {
    busy.value = false;
  }
}

async function retryLocation(): Promise<void> {
  if (busy.value) return;
  busy.value = true;
  try {
    await session.retryChooseExportLocation();
  } catch {
    // Store keeps latest failure details.
  } finally {
    busy.value = false;
  }
}

const failureDetail = computed(() => {
  const err = session.exportFailureError ?? session.lastError;
  return err ? summarizeError(toAppError(err)).detail : "";
});

function onTab(event: KeyboardEvent): void {
  trapFocus(event, dialogEl.value);
}
</script>

<template>
  <div
    v-if="activeTarget"
    class="modal-backdrop"
    role="presentation"
    @click.self="requestCancel"
  >
    <div
      ref="dialogEl"
      class="modal dialog"
      role="alertdialog"
      aria-modal="true"
      :aria-label="session.exportFailure ? '写入文件失败' : '确认覆盖导出文件'"
      tabindex="-1"
      @keydown.tab="onTab"
    >
      <template v-if="session.pendingOverwrite">
        <h3 class="modal-title">「{{ session.pendingOverwrite.fileName }}」已存在，覆盖后无法恢复原文件。</h3>
        <p class="modal-message">
          目标位置：
          <code class="code-inline">{{ session.pendingOverwrite.grant.display_name }}</code>
        </p>
        <details class="error-details">
          <summary>查看详情</summary>
          <p>导出格式：{{ FORMAT_LABELS[session.pendingOverwrite.format] }}</p>
          <p v-if="session.pendingOverwrite.expectedLastSeq" class="num">
            导出基准序号：{{ session.pendingOverwrite.expectedLastSeq }}
          </p>
        </details>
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
            {{ busy ? "正在写入…" : "覆盖文件" }}
          </button>
        </div>
      </template>
      <template v-else-if="session.exportFailure">
        <h3 class="modal-title">未能写入文件</h3>
        <p class="modal-message">
          未能写入「{{ session.exportFailure.fileName }}」。请关闭占用文件的程序，或换个位置保存
        </p>
        <p class="modal-hint">导出格式：{{ FORMAT_LABELS[session.exportFailure.format] }}</p>
        <details class="error-details">
          <summary>查看详情</summary>
          <p>{{ failureDetail }}</p>
        </details>
        <div class="modal-actions">
          <button
            ref="cancelButtonEl"
            class="btn btn-ghost"
            type="button"
            :disabled="busy"
            @click="requestCancel"
          >
            关闭
          </button>
          <button class="btn btn-primary" type="button" :disabled="busy" @click="retryLocation">
            {{ busy ? "正在处理…" : "重新选择位置" }}
          </button>
        </div>
      </template>
    </div>
  </div>
</template>
