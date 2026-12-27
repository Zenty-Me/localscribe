<script setup lang="ts">
import { onUnmounted, ref, watch } from "vue";
import { useSessionStore } from "@/stores/session";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { useAppStore } from "@/stores/app";
import { toAppError } from "@/services/errors";

const session = useSessionStore();
const app = useAppStore();
const busy = ref(false);
let unregisterOverlay: (() => void) | null = null;
watch(
  () => Boolean(session.pendingOverwrite),
  (open) => {
    if (open && unregisterOverlay === null) {
      unregisterOverlay = registerOverlayEscape(() => {
        session.cancelOverwrite();
        return true;
      });
    } else if (!open && unregisterOverlay !== null) {
      unregisterOverlay();
      unregisterOverlay = null;
    }
  },
  { immediate: true },
);

onUnmounted(() => {
  unregisterOverlay?.();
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
</script>

<template>
  <div
    v-if="session.pendingOverwrite"
    class="modal-backdrop"
    role="presentation"
    @click.self="session.cancelOverwrite()"
  >
    <div class="modal dialog" role="alertdialog" aria-modal="true" aria-label="确认覆盖导出文件">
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
          class="btn btn-ghost"
          type="button"
          :disabled="busy"
          @click="session.cancelOverwrite()"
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
