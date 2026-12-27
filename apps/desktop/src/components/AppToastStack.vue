<script setup lang="ts">
import { useAppStore } from "@/stores/app";

const app = useAppStore();
</script>

<template>
  <div class="toast-stack" aria-live="polite">
    <div
      v-for="toast in app.toasts"
      :key="toast.id"
      class="toast"
      :class="`toast-${toast.kind}`"
      role="status"
    >
      <span class="toast-dot" aria-hidden="true"></span>
      <span class="toast-text">{{ toast.message }}</span>
      <button
        class="toast-close"
        type="button"
        aria-label="关闭提示"
        @click="app.dismissToast(toast.id)"
      >
        ×
      </button>
    </div>
  </div>
</template>
