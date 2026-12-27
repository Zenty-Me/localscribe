<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import type { SegmentDraft } from "@/stores/segmentEditor";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { formatTimestamp } from "@/services/format";

const props = withDefaults(
  defineProps<{
    draft: SegmentDraft | null;
    saving?: boolean;
  }>(),
  { saving: false },
);

const emit = defineEmits<{
  (e: "save-from-latest"): void;
  (e: "adopt-latest"): void;
  (e: "dismiss"): void;
}>();

const view = computed(() => {
  const current = props.draft;
  if (!current || !current.conflict) return null;
  return {
    segment: current.segment,
    text: current.text,
    conflict: current.conflict,
  };
});

const dialogEl = ref<HTMLElement | null>(null);
const dismissButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;
watch(
  () => view.value !== null,
  (open) => {
    if (open) {
      previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
      if (unregisterOverlay === null) {
        unregisterOverlay = registerOverlayEscape(() => {
          emit("dismiss");
          return true;
        });
      }
      void nextTick(() => dismissButtonEl.value?.focus());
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
function onTab(event: KeyboardEvent): void {
  trapFocus(event, dialogEl.value);
}
</script>

<template>
  <div v-if="view" class="modal-backdrop" role="presentation">
    <div
      ref="dialogEl"
      class="modal dialog dialog-wide"
      role="alertdialog"
      aria-modal="true"
      aria-label="编辑冲突"
      @keydown.tab="onTab"
    >
      <h3 class="modal-title">该段落已在别处更新</h3>
      <p class="modal-message">
        你的编辑基于旧版本。请对比「我的草稿」与「最新版本」后选择：基于最新版重新保存，或放弃草稿采用最新版。
      </p>
      <p class="modal-hint num">
        段落 [{{ formatTimestamp(view.segment.start_ms) }}] · 草稿基于修订 #{{
          view.segment.selected_rev
        }}
        · 最新为修订 #{{ view.conflict.current_rev }}
      </p>
      <div class="conflict-grid">
        <section class="conflict-col">
          <h4 class="conflict-heading">我的草稿</h4>
          <p class="conflict-text">{{ view.text }}</p>
        </section>
        <section class="conflict-col conflict-col-latest">
          <h4 class="conflict-heading">
            最新版本
            <span class="badge badge-teal">修订 #{{ view.conflict.current_rev }}</span>
          </h4>
          <p class="conflict-text">{{ view.conflict.current_text }}</p>
        </section>
      </div>
      <div class="modal-actions">
        <button
          ref="dismissButtonEl"
          class="btn btn-ghost"
          type="button"
          :disabled="props.saving"
          @click="$emit('dismiss')"
        >
          暂不处理
        </button>
        <button
          class="btn btn-ghost"
          type="button"
          :disabled="props.saving"
          @click="$emit('adopt-latest')"
        >
          放弃草稿采用最新版
        </button>
        <button
          class="btn btn-primary"
          type="button"
          :disabled="props.saving"
          @click="$emit('save-from-latest')"
        >
          {{ props.saving ? "正在保存…" : "基于最新版重新保存" }}
        </button>
      </div>
    </div>
  </div>
</template>
