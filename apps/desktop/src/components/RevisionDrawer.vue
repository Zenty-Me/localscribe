<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import type { AppError, RevisionRow, SegmentRow } from "@/types/protocol";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { formatDateTime, formatTimestamp, revisionKindLabel } from "@/services/format";
import AppIcon from "@/components/AppIcon.vue";
import { summarizeError } from "@/services/errors";

const props = defineProps<{
  segment: SegmentRow;
  revisions: RevisionRow[];
  loading: boolean;
  error: AppError | null;
  switchingRev: number | null;
}>();

const errorSummary = computed(() =>
  props.error ? summarizeError(props.error) : null,
);

const emit = defineEmits<{
  (e: "close"): void;
  (e: "select", rev: number): void;
}>();

const previewRev = ref(props.segment.selected_rev);

watch(
  () => [props.segment.segment_id, props.segment.selected_rev] as const,
  () => {
    previewRev.value = props.segment.selected_rev;
  },
  { immediate: true },
);

const previewRevision = computed(
  () => props.revisions.find((r) => r.rev === previewRev.value) ?? null,
);
const previewText = computed(() => previewRevision.value?.text ?? props.segment.text);
const isCurrentPreview = computed(() => previewRev.value === props.segment.selected_rev);
const canAdopt = computed(() => !isCurrentPreview.value && props.switchingRev === null);

function adopt(): void {
  if (!canAdopt.value) return;
  emit("select", previewRev.value);
}

const drawerEl = ref<HTMLElement | null>(null);
const closeButtonEl = ref<HTMLButtonElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;
onMounted(() => {
  previouslyFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  unregisterOverlay = registerOverlayEscape(() => {
    emit("close");
    return true;
  });
  void nextTick(() => closeButtonEl.value?.focus());
});
onUnmounted(() => {
  unregisterOverlay?.();
  if (previouslyFocused?.isConnected) previouslyFocused.focus();
});
function onTab(event: KeyboardEvent): void {
  trapFocus(event, drawerEl.value);
}
</script>

<template>
  <div class="drawer-backdrop" role="presentation" @click.self="emit('close')">
    <aside
      ref="drawerEl"
      class="drawer"
      role="dialog"
      aria-modal="true"
      aria-label="修订历史"
      @keydown.tab="onTab"
    >
      <header class="drawer-header">
        <div>
          <h3 class="drawer-title">修订历史</h3>
          <p class="drawer-sub num">
            [{{ formatTimestamp(props.segment.start_ms) }}] · 共
            {{ props.segment.revision_count }} 个修订 · 当前 #{{
              props.segment.selected_rev
            }}
          </p>
        </div>
        <button
          ref="closeButtonEl"
          class="icon-btn"
          type="button"
          aria-label="关闭修订历史"
          @click="emit('close')"
        >
          <AppIcon name="x" :size="16" />
        </button>
      </header>

      <div class="drawer-body">
        <section class="revision-compare" aria-label="版本对比">
          <div class="compare-col">
            <h4 class="compare-heading">当前采用版本 #{{ props.segment.selected_rev }}</h4>
            <p class="compare-text">{{ props.segment.text }}</p>
          </div>
          <div class="compare-col compare-col-preview">
            <h4 class="compare-heading">
              预览版本 #{{ previewRev }}
              <span v-if="isCurrentPreview" class="badge badge-teal">当前采用</span>
            </h4>
            <p class="compare-text">{{ previewText }}</p>
            <div class="compare-actions">
              <span v-if="!previewRevision && !props.loading" class="field-hint">
                修订列表尚未包含该版本
              </span>
              <button
                class="btn btn-primary btn-small"
                type="button"
                :disabled="!canAdopt"
                @click="adopt"
              >
                {{ props.switchingRev !== null ? "正在切换…" : "采用此修订" }}
              </button>
            </div>
          </div>
        </section>

        <h4 class="section-label">全部修订</h4>
        <div v-if="props.loading" class="state-inline">正在加载修订记录…</div>
        <div v-else-if="props.error" class="banner banner-danger">
          <div>
            <span>{{ errorSummary?.title ?? props.error.message }}</span>
            <details v-if="errorSummary?.detail" class="error-details">
              <summary>查看详情</summary>
              <span>{{ errorSummary.detail }}</span>
            </details>
          </div>
        </div>
        <div v-else-if="props.revisions.length === 0" class="state-inline">暂无修订记录</div>
        <ul v-else class="revision-list">
          <li v-for="rev in props.revisions" :key="rev.rev">
            <button
              type="button"
              class="revision-card"
              :class="{
                selected: rev.rev === previewRev,
                current: rev.rev === props.segment.selected_rev,
              }"
              :aria-pressed="rev.rev === previewRev"
              @click="previewRev = rev.rev"
            >
              <span class="revision-card-head">
                <span class="revision-rev num">#{{ rev.rev }}</span>
                <span class="badge badge-neutral">{{ revisionKindLabel(rev.kind) }}</span>
                <span v-if="rev.rev === props.segment.selected_rev" class="badge badge-teal">
                  当前采用
                </span>
                <span v-if="rev.base_rev !== null" class="revision-base num">
                  基于 #{{ rev.base_rev }}
                </span>
                <span class="revision-time num">{{ formatDateTime(rev.created_utc) }}</span>
              </span>
              <span class="revision-text">{{ rev.text }}</span>
            </button>
          </li>
        </ul>
      </div>
    </aside>
  </div>
</template>
