<script setup lang="ts">
import { onMounted, onUnmounted } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";

withDefaults(
  defineProps<{
    title: string;
    message: string;
    confirmLabel?: string;
    cancelLabel?: string;
    danger?: boolean;
    busy?: boolean;
  }>(),
  {
    confirmLabel: "确认",
    cancelLabel: "取消",
    danger: false,
    busy: false,
  },
);

const emit = defineEmits<{
  (e: "confirm"): void;
  (e: "cancel"): void;
}>();

let unregisterOverlay: (() => void) | null = null;
onMounted(() => {
  unregisterOverlay = registerOverlayEscape(() => {
    emit("cancel");
    return true;
  });
});
onUnmounted(() => {
  unregisterOverlay?.();
});
</script>

<template>
  <div class="modal-backdrop" role="presentation" @click.self="$emit('cancel')">
    <div class="modal dialog" role="alertdialog" aria-modal="true" :aria-label="title">
      <h3 class="modal-title">{{ title }}</h3>
      <p class="modal-message">{{ message }}</p>
      <div class="modal-actions">
        <button class="btn btn-ghost" type="button" :disabled="busy" @click="$emit('cancel')">
          {{ cancelLabel }}
        </button>
        <button
          class="btn"
          :class="danger ? 'btn-danger' : 'btn-primary'"
          type="button"
          :disabled="busy"
          @click="$emit('confirm')"
        >
          {{ busy ? "处理中…" : confirmLabel }}
        </button>
      </div>
    </div>
  </div>
</template>
