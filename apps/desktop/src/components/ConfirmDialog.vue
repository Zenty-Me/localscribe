<script setup lang="ts">
import { nextTick, onMounted, onUnmounted, ref } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";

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

const dialogEl = ref<HTMLElement | null>(null);
const cancelButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

onMounted(() => {
  previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  unregisterOverlay = registerOverlayEscape(() => {
    emit("cancel");
    return true;
  });
  void nextTick(() => cancelButtonEl.value?.focus());
});
onUnmounted(() => {
  unregisterOverlay?.();
  if (previouslyFocused?.isConnected) previouslyFocused.focus();
});

function onTab(event: KeyboardEvent): void {
  trapFocus(event, dialogEl.value);
}
</script>

<template>
  <div class="modal-backdrop" role="presentation" @click.self="$emit('cancel')">
    <div
      ref="dialogEl"
      class="modal dialog"
      role="alertdialog"
      aria-modal="true"
      :aria-label="title"
      @keydown.tab="onTab"
    >
      <h3 class="modal-title">{{ title }}</h3>
      <p class="modal-message">{{ message }}</p>
      <div class="modal-actions">
        <button
          ref="cancelButtonEl"
          class="btn btn-ghost"
          type="button"
          :disabled="busy"
          @click="$emit('cancel')"
        >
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
