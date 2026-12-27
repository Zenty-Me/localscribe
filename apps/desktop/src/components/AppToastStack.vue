<script setup lang="ts">
import AppIcon from "@/components/AppIcon.vue";
import { useAppStore } from "@/stores/app";
import type { ToastItem } from "@/stores/app";

const app = useAppStore();

function displayKind(toast: ToastItem): ToastItem["kind"] {
  return toast.message.startsWith("⚠️") ? "warning" : toast.kind;
}

function toastIcon(kind: ToastItem["kind"]) {
  switch (kind) {
    case "success":
      return "circle-check";
    case "error":
      return "circle-alert";
    case "warning":
      return "triangle-alert";
    default:
      return "info";
  }
}

function displayMessage(message: string): string {
  return message.replace(/^⚠️\s*/u, "");
}
</script>

<template>
  <div class="toast-stack" aria-live="polite">
    <div
      v-for="toast in app.toasts"
      :key="toast.id"
      class="toast"
      :class="`toast-${displayKind(toast)}`"
      role="status"
    >
      <AppIcon class="toast-icon" :name="toastIcon(displayKind(toast))" :size="16" />
      <span class="toast-text">{{ displayMessage(toast.message) }}</span>
      <button
        class="toast-close"
        type="button"
        aria-label="关闭提示"
        @click="app.dismissToast(toast.id)"
      >
        <AppIcon name="x" :size="14" />
      </button>
    </div>
  </div>
</template>
