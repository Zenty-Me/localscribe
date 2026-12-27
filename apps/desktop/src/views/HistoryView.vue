<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import { useAiStore } from "@/stores/ai";
import { toAppError } from "@/services/errors";
import {
  backendDisplayLabel,
  cutReasonLabel,
  formatDateTime,
  formatDurationShort,
  formatTimestamp,
  precisionLabel,
  sessionStatusBadgeClass,
  sessionStatusLabel,
  shortModelName,
} from "@/services/format";
import type { ExportFormat, SegmentRow, SessionRow } from "@/types/protocol";
import AiNotePanel from "@/components/AiNotePanel.vue";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import EditConflictDialog from "@/components/EditConflictDialog.vue";
import RevisionDrawer from "@/components/RevisionDrawer.vue";

const app = useAppStore();
const history = useHistoryStore();
const session = useSessionStore();
const ai = useAiStore();

const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: "markdown", label: "Markdown" },
  { format: "txt", label: "TXT" },
  { format: "json", label: "JSON" },
  { format: "srt", label: "SRT" },
];

type ListFilter = "all" | "non_empty" | "empty";
type DetailMode = "transcript" | "ai" | "split";

const searchInput = ref(history.searchQuery);
const filterMode = ref<ListFilter>("all");
const detailMode = ref<DetailMode>("transcript");
const highlightedSegmentId = ref<string | null>(null);
const batchMode = ref(false);
const selectedBatchIds = ref<string[]>([]);
const batchDeleteConfirm = ref<{ ids: string[]; label: string } | null>(null);

const renamingTitle = ref(false);
const titleDraft = ref("");
const titleError = ref<string | null>(null);
const titleInputEl = ref<HTMLInputElement | null>(null);

const detailSearch = ref("");
const editingId = ref<string | null>(null);
const editText = ref("");
const editError = ref<string | null>(null);
const switchingRev = ref<number | null>(null);
const deleteTarget = ref<SessionRow | null>(null);
const deleteBusy = ref(false);
const exportingFormat = ref<ExportFormat | null>(null);

let searchTimer: number | null = null;
let highlightTimer: number | null = null;

const sessionNotes = computed(() =>
  history.selectedSessionId ? ai.notesForSession(history.selectedSessionId) : [],
);

const isGeneratingSelected = computed(
  () =>
    ai.generating &&
    history.selectedSessionId !== null &&
    ai.generatingSessionId === history.selectedSessionId,
);

function isSessionActive(entry: SessionRow): boolean {
  return (
    entry.status === "loading" ||
    entry.status === "live" ||
    entry.status === "pausing" ||
    entry.status === "paused" ||
    entry.status === "stopping"
  );
}

const emptySessions = computed(() =>
  history.sessions.filter((s) => s.segment_count === 0 && !isSessionActive(s)),
);

const nonEmptyCount = computed(
  () => history.sessions.filter((s) => s.segment_count > 0).length,
);

const filteredSessions = computed(() => {
  switch (filterMode.value) {
    case "non_empty":
      return history.sessions.filter((s) => s.segment_count > 0);
    case "empty":
      return history.sessions.filter((s) => s.segment_count === 0);
    default:
      return history.sessions;
  }
});

const selectableBatchIds = computed(() =>
  filteredSessions.value.filter((s) => !isSessionActive(s)).map((s) => s.id),
);

const allVisibleSelected = computed(
  () =>
    selectableBatchIds.value.length > 0 &&
    selectableBatchIds.value.every((id) => selectedBatchIds.value.includes(id)),
);

const filteredSegments = computed(() => {
  const q = detailSearch.value.trim().toLowerCase();
  if (!q) return history.segments;
  return history.segments.filter((seg) => seg.text.toLowerCase().includes(q));
});

const revisionSegment = computed<SegmentRow | null>(() => {
  const id = history.revisionsSegmentId;
  if (!id) return null;
  return history.segments.find((segment) => segment.segment_id === id) ?? null;
});

watch(searchInput, (value) => {
  if (searchTimer !== null) window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    void runSearch(value);
  }, 220);
});

watch(
  () => history.selectedSessionId,
  (id) => {
    renamingTitle.value = false;
    titleError.value = null;
    detailSearch.value = "";
    highlightedSegmentId.value = null;
    cancelEdit();
    if (id) {
      void ai.loadNotes(id);
    }
  },
  { immediate: true },
);

onMounted(async () => {
  if (!ai.configLoaded) {
    void ai.loadConfig().catch(() => {});
  }
  await history.loadSessions(true);
  autoSelectIfNeeded();
});

onUnmounted(() => {
  if (searchTimer !== null) window.clearTimeout(searchTimer);
  if (highlightTimer !== null) window.clearTimeout(highlightTimer);
});

async function jumpToTimestamp(ms: number): Promise<void> {
  const list = history.segments;
  if (list.length === 0) return;
  let target =
    list.find((seg) => seg.start_ms <= ms && ms <= seg.end_ms) ?? null;
  if (!target) {
    let best: SegmentRow = list[0];
    let bestDiff = Math.abs(list[0].start_ms - ms);
    for (const seg of list) {
      const diff = Math.abs(seg.start_ms - ms);
      if (diff < bestDiff) {
        best = seg;
        bestDiff = diff;
      }
    }
    target = best;
  }

  detailSearch.value = "";
  if (detailMode.value === "ai") {
    detailMode.value = window.innerWidth >= 1120 ? "split" : "transcript";
  }

  highlightedSegmentId.value = target.segment_id;
  if (highlightTimer !== null) window.clearTimeout(highlightTimer);
  highlightTimer = window.setTimeout(() => {
    highlightedSegmentId.value = null;
  }, 2400);

  await nextTick();
  const el = document.querySelector<HTMLElement>(
    `[data-segment-id="${CSS.escape(target.segment_id)}"]`,
  );
  el?.scrollIntoView({ behavior: "smooth", block: "center" });
}

async function syncTitleFromAi(title: string): Promise<void> {
  const current = history.snapshotSession;
  const trimmed = title.trim();
  if (!current || !trimmed || current.title === trimmed) return;
  try {
    await history.renameSession(current.id, trimmed);
  } catch (e) {
    app.pushToast(`同步标题失败：${toAppError(e).message}`, "error");
  }
}

function toggleSplitMode(): void {
  detailMode.value = detailMode.value === "split" ? "ai" : "split";
}

function autoSelectIfNeeded(): void {
  const list = filteredSessions.value;
  if (list.length === 0) return;
  const currentStillPresent =
    history.selectedSessionId !== null &&
    history.sessions.some((s) => s.id === history.selectedSessionId);
  if (!currentStillPresent) {
    void history.selectSession(list[0].id);
  }
}

async function runSearch(value: string): Promise<void> {
  await history.setSearchQuery(value);
  selectedBatchIds.value = selectedBatchIds.value.filter((id) =>
    history.sessions.some((s) => s.id === id),
  );
  autoSelectIfNeeded();
}

function clearSearch(): void {
  searchInput.value = "";
  if (searchTimer !== null) {
    window.clearTimeout(searchTimer);
    searchTimer = null;
  }
  void runSearch("");
}

async function refreshList(): Promise<void> {
  await history.loadSessions(true);
  autoSelectIfNeeded();
}

function toggleBatchMode(): void {
  batchMode.value = !batchMode.value;
  if (!batchMode.value) selectedBatchIds.value = [];
}

function toggleBatchItem(id: string): void {
  if (selectedBatchIds.value.includes(id)) {
    selectedBatchIds.value = selectedBatchIds.value.filter((x) => x !== id);
  } else {
    selectedBatchIds.value = [...selectedBatchIds.value, id];
  }
}

function toggleSelectAllVisible(): void {
  if (allVisibleSelected.value) {
    selectedBatchIds.value = [];
  } else {
    selectedBatchIds.value = [...selectableBatchIds.value];
  }
}

function askBatchDeleteSelected(): void {
  if (selectedBatchIds.value.length === 0) return;
  batchDeleteConfirm.value = {
    ids: [...selectedBatchIds.value],
    label: `确定批量删除所选的 ${selectedBatchIds.value.length} 条历史会话及其全部字幕与修订记录？此操作不可恢复。`,
  };
}

function askCleanupEmpty(): void {
  const ids = emptySessions.value.map((s) => s.id);
  if (ids.length === 0) return;
  batchDeleteConfirm.value = {
    ids,
    label: `确定清理全部 ${ids.length} 条无字幕的空会话（0 段）？此操作不可恢复。`,
  };
}

function cancelBatchDelete(): void {
  if (!deleteBusy.value) batchDeleteConfirm.value = null;
}

async function confirmBatchDelete(): Promise<void> {
  const target = batchDeleteConfirm.value;
  if (!target) return;
  deleteBusy.value = true;
  try {
    await history.deleteSessionsBatch(target.ids);
    selectedBatchIds.value = selectedBatchIds.value.filter((id) => !target.ids.includes(id));
    batchDeleteConfirm.value = null;
    if (selectedBatchIds.value.length === 0) batchMode.value = false;
    autoSelectIfNeeded();
  } finally {
    deleteBusy.value = false;
  }
}

function onCardClick(entry: SessionRow): void {
  if (batchMode.value) {
    if (!isSessionActive(entry)) toggleBatchItem(entry.id);
    return;
  }
  void history.selectSession(entry.id);
}

async function startRename(): Promise<void> {
  const current = history.snapshotSession;
  if (!current) return;
  titleDraft.value = current.title === "未命名会话" ? "" : current.title;
  titleError.value = null;
  renamingTitle.value = true;
  await nextTick();
  titleInputEl.value?.focus();
  titleInputEl.value?.select();
}

function cancelRename(): void {
  renamingTitle.value = false;
  titleDraft.value = "";
  titleError.value = null;
}

async function saveRename(): Promise<void> {
  const current = history.snapshotSession;
  if (!current || history.renaming) return;
  const trimmed = titleDraft.value.trim();
  if (!trimmed) {
    titleError.value = "标题不能为空";
    return;
  }
  if (trimmed.length > 120) {
    titleError.value = "标题不能超过 120 个字符";
    return;
  }
  titleError.value = null;
  try {
    await history.renameSession(current.id, trimmed);
    renamingTitle.value = false;
  } catch (e) {
    titleError.value = toAppError(e).message;
  }
}

async function copyText(text: string, successMessage: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
    app.pushToast(successMessage, "success");
  } catch {
    app.pushToast("复制到剪贴板失败，请手动选中复制", "error");
  }
}

function copyFullTranscript(): void {
  const list = history.segments;
  if (list.length === 0) {
    app.pushToast("当前会话暂无可复制的字幕内容", "info");
    return;
  }
  const full = list.map((s) => s.text).join("\n");
  void copyText(full, `已复制全部 ${list.length} 段字幕`);
}

function copySingleSegment(segment: SegmentRow): void {
  void copyText(segment.text, "已复制该段字幕");
}

function retryDetail(): void {
  const id = history.selectedSessionId;
  if (id) void history.selectSession(id);
}

function startEdit(segment: SegmentRow): void {
  editingId.value = segment.segment_id;
  editText.value = segment.text;
  editError.value = null;
  history.clearActionError();
}

function cancelEdit(): void {
  editingId.value = null;
  editText.value = "";
  editError.value = null;
}

async function saveEdit(segment: SegmentRow): Promise<void> {
  const text = editText.value.trim();
  if (!text) {
    editError.value = "字幕内容不能为空";
    return;
  }
  editError.value = null;
  try {
    const outcome = await history.editSegment(segment, text);
    if (outcome.outcome === "updated") {
      cancelEdit();
      app.pushToast("段落已保存", "success");
    }
  } catch (e) {
    editError.value = toAppError(e).message;
    app.pushToast(`保存失败：${editError.value}`, "error");
  }
}

async function saveFromLatest(): Promise<void> {
  try {
    const outcome = await history.saveEditFromLatest();
    if (outcome && outcome.outcome === "updated") {
      cancelEdit();
      app.pushToast("已基于最新版本保存", "success");
    }
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function adoptLatest(): void {
  const draft = history.editDraft;
  history.adoptLatestEdit();
  if (draft && editingId.value === draft.segment.segment_id) cancelEdit();
  app.pushToast("已采用最新版本，草稿已丢弃", "info");
}

function dismissConflict(): void {
  history.dismissEditConflict();
}

async function exportFormat(format: ExportFormat): Promise<void> {
  const id = history.selectedSessionId;
  if (!id) return;
  exportingFormat.value = format;
  try {
    await session.exportSession(id, format, {
      title: history.snapshotSession?.title ?? null,
      expectedLastSeq: history.detailLastSeq.toString(),
    });
  } catch (e) {
    app.pushToast(`导出失败：${toAppError(e).message}`, "error");
  } finally {
    exportingFormat.value = null;
  }
}

function openRevisions(segment: SegmentRow): void {
  switchingRev.value = null;
  void history.openRevisions(segment);
}

function closeRevisions(): void {
  switchingRev.value = null;
  history.closeRevisions();
}

async function selectRevision(rev: number): Promise<void> {
  const segment = revisionSegment.value;
  if (!segment || switchingRev.value !== null) return;
  switchingRev.value = rev;
  try {
    const outcome = await history.selectRevision(segment.segment_id, rev);
    if (outcome && outcome.outcome === "updated") {
      app.pushToast(`已切换到修订 #${outcome.segment.selected_rev}`, "success");
      const updated = history.segments.find((s) => s.segment_id === segment.segment_id);
      if (updated) void history.openRevisions(updated);
    }
  } finally {
    switchingRev.value = null;
  }
}

function askDelete(entry: SessionRow): void {
  if (isSessionActive(entry)) {
    app.pushToast("进行中的会话不能删除，请先停止转写", "info");
    return;
  }
  deleteTarget.value = entry;
}

function cancelDelete(): void {
  if (!deleteBusy.value) deleteTarget.value = null;
}

async function confirmDelete(): Promise<void> {
  const target = deleteTarget.value;
  if (!target) return;
  deleteBusy.value = true;
  const expected =
    history.selectedSessionId === target.id ? history.detailLastSeq.toString() : null;
  try {
    await history.deleteSession(target.id, expected);
    deleteTarget.value = null;
    autoSelectIfNeeded();
  } catch {
    // 错误已由 store 写入 actionError 并弹出 Toast
  } finally {
    deleteBusy.value = false;
  }
}
</script>

<template>
  <section class="view history-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">历史记录</h1>
        <p class="view-subtitle">
          搜索、重命名、清理与批量管理历史转写会话，支持全文复制、段落修订与多格式导出。
        </p>
      </div>
      <div class="view-actions">
        <button
          class="btn btn-ghost btn-small"
          type="button"
          @click="ai.openConfigModal()"
        >
          配置 AI 模型
        </button>
        <button
          v-if="emptySessions.length > 0"
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="history.deleting"
          @click="askCleanupEmpty"
        >
          清理空会话（{{ emptySessions.length }}）
        </button>
        <button
          class="btn btn-small"
          :class="batchMode ? 'btn-primary' : 'btn-ghost'"
          type="button"
          :disabled="history.sessions.length === 0"
          @click="toggleBatchMode"
        >
          {{ batchMode ? "退出批量管理" : "批量管理" }}
        </button>
        <button
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="history.loadingList"
          @click="refreshList"
        >
          {{ history.loadingList ? "正在刷新…" : "刷新" }}
        </button>
      </div>
    </header>

    <div class="history-layout">
      <aside class="panel session-list-panel" aria-label="历史会话列表">
        <header class="panel-header">
          <h2 class="panel-title">历史会话</h2>
          <span class="badge badge-neutral num">
            {{ filteredSessions.length }} / {{ history.sessions.length }}
          </span>
        </header>

        <div class="history-list-controls">
          <div class="search-box">
            <input
              v-model="searchInput"
              class="input search-input"
              type="search"
              placeholder="搜索标题或字幕关键词…"
              aria-label="搜索历史会话"
            />
            <button
              v-if="searchInput"
              class="search-clear"
              type="button"
              aria-label="清空搜索"
              @click="clearSearch"
            >
              ×
            </button>
          </div>

          <div class="segmented filter-pills" role="group" aria-label="会话筛选">
            <button
              type="button"
              class="segmented-item"
              :class="{ active: filterMode === 'all' }"
              :aria-pressed="filterMode === 'all'"
              @click="filterMode = 'all'"
            >
              全部 <span class="num">{{ history.sessions.length }}</span>
            </button>
            <button
              type="button"
              class="segmented-item"
              :class="{ active: filterMode === 'non_empty' }"
              :aria-pressed="filterMode === 'non_empty'"
              @click="filterMode = 'non_empty'"
            >
              有字幕 <span class="num">{{ nonEmptyCount }}</span>
            </button>
            <button
              type="button"
              class="segmented-item"
              :class="{ active: filterMode === 'empty' }"
              :aria-pressed="filterMode === 'empty'"
              @click="filterMode = 'empty'"
            >
              空会话 <span class="num">{{ emptySessions.length }}</span>
            </button>
          </div>

          <div v-if="batchMode" class="batch-toolbar">
            <label class="batch-check-all">
              <input
                type="checkbox"
                :checked="allVisibleSelected"
                :disabled="selectableBatchIds.length === 0"
                @change="toggleSelectAllVisible"
              />
              <span>全选（{{ selectedBatchIds.length }}）</span>
            </label>
            <button
              class="btn btn-danger btn-small"
              type="button"
              :disabled="selectedBatchIds.length === 0 || history.deleting"
              @click="askBatchDeleteSelected"
            >
              删除所选（{{ selectedBatchIds.length }}）
            </button>
          </div>
        </div>

        <div class="session-list-body">
          <div v-if="history.listError" class="banner banner-danger" role="alert">
            <span>{{ history.listError.message }} [{{ history.listError.code }}]</span>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              @click="history.loadSessions(history.sessions.length === 0)"
            >
              重试
            </button>
          </div>

          <div
            v-if="history.loadingList && history.sessions.length === 0"
            class="state-inline"
          >
            正在加载会话列表…
          </div>
          <div
            v-else-if="!history.loadingList && filteredSessions.length === 0"
            class="empty-inline"
          >
            <template v-if="searchInput.trim()">
              没有匹配「{{ searchInput.trim() }}」的历史会话。
            </template>
            <template v-else-if="filterMode === 'empty'">
              当前没有 0 段的空会话。
            </template>
            <template v-else-if="filterMode === 'non_empty'">
              当前没有包含字幕的会话。
            </template>
            <template v-else>
              暂无历史会话。完成一次实时转写后，会话会自动保存在这里。
            </template>
          </div>

          <ul v-else class="session-list">
            <li
              v-for="entry in filteredSessions"
              :key="entry.id"
              class="session-list-item"
            >
              <div
                class="session-card"
                :class="{
                  selected: !batchMode && entry.id === history.selectedSessionId,
                  checked: batchMode && selectedBatchIds.includes(entry.id),
                }"
                role="button"
                tabindex="0"
                @click="onCardClick(entry)"
                @keydown.enter.prevent="onCardClick(entry)"
                @keydown.space.prevent="onCardClick(entry)"
              >
                <div class="session-card-top">
                  <input
                    v-if="batchMode"
                    type="checkbox"
                    class="session-checkbox"
                    :checked="selectedBatchIds.includes(entry.id)"
                    :disabled="isSessionActive(entry)"
                    :aria-label="`选择会话 ${entry.title || '未命名会话'}`"
                    @click.stop
                    @change="toggleBatchItem(entry.id)"
                  />
                  <span class="session-card-title">{{ entry.title || "未命名会话" }}</span>
                  <button
                    v-if="!batchMode && !isSessionActive(entry)"
                    type="button"
                    class="session-quick-del"
                    title="删除此会话"
                    aria-label="删除此会话"
                    @click.stop="askDelete(entry)"
                  >
                    删除
                  </button>
                </div>

                <p class="session-card-preview" :class="{ muted: !entry.preview_text }">
                  {{ entry.preview_text || "（无转写字幕）" }}
                </p>

                <div class="session-card-meta-row num">
                  <span>{{ formatDateTime(entry.started_utc) }}</span>
                  <span v-if="entry.last_committed_ms > 0">
                    · {{ formatDurationShort(entry.last_committed_ms) }}
                  </span>
                </div>

                <div class="session-card-badges">
                  <span :class="sessionStatusBadgeClass(entry.status)">
                    {{ sessionStatusLabel(entry.status) }}
                  </span>
                  <span class="badge badge-neutral">
                    {{ shortModelName(entry.model_id) }}
                  </span>
                  <span class="badge badge-neutral num">
                    {{ entry.segment_count }} 段
                  </span>
                  <span v-if="entry.gap_count > 0" class="badge badge-warn num">
                    缺口 {{ entry.gap_count }}
                  </span>
                </div>
              </div>
            </li>
          </ul>

          <button
            v-if="history.listCursor"
            class="btn btn-ghost btn-block"
            type="button"
            :disabled="history.loadingList"
            @click="history.loadMoreSessions()"
          >
            {{ history.loadingList ? "正在加载更多…" : "加载更多会话" }}
          </button>
        </div>
      </aside>

      <section class="history-detail" aria-label="会话正文">
        <div v-if="!history.selectedSessionId" class="panel empty-panel">
          <h2 class="empty-title">选择一个历史会话</h2>
          <p class="empty-text">
            从左侧列表选择会话，即可重命名标题、检索段落、复制全文、对比修订或导出文件。
          </p>
        </div>

        <div v-else-if="history.loadingDetail" class="panel state-panel">正在加载会话内容…</div>

        <div
          v-else-if="history.detailError && !history.snapshotSession"
          class="panel empty-panel"
        >
          <h2 class="empty-title">会话加载失败</h2>
          <p class="empty-text">
            {{ history.detailError.message }} [{{ history.detailError.code }}]
          </p>
          <button class="btn btn-primary" type="button" @click="retryDetail">重试</button>
        </div>

        <template v-else-if="history.snapshotSession">
          <section class="panel detail-header-card">
            <div class="detail-heading">
              <div v-if="renamingTitle" class="rename-row">
                <input
                  ref="titleInputEl"
                  v-model="titleDraft"
                  class="input rename-input"
                  type="text"
                  maxlength="120"
                  placeholder="输入新的会话标题…"
                  aria-label="编辑会话标题"
                  @keydown.enter.prevent="saveRename"
                  @keydown.escape.prevent="cancelRename"
                />
                <button
                  class="btn btn-primary btn-small"
                  type="button"
                  :disabled="history.renaming"
                  @click="saveRename"
                >
                  {{ history.renaming ? "保存中…" : "保存" }}
                </button>
                <button
                  class="btn btn-ghost btn-small"
                  type="button"
                  :disabled="history.renaming"
                  @click="cancelRename"
                >
                  取消
                </button>
              </div>
              <div v-else class="detail-title-row">
                <h2 class="detail-title" @dblclick="startRename">
                  {{ history.snapshotSession.title || "未命名会话" }}
                </h2>
                <button
                  class="btn btn-ghost btn-small"
                  type="button"
                  @click="startRename"
                >
                  重命名
                </button>
              </div>
              <p v-if="titleError" class="field-hint field-hint-error">{{ titleError }}</p>

              <div class="badge-row">
                <span :class="sessionStatusBadgeClass(history.snapshotSession.status)">
                  {{ sessionStatusLabel(history.snapshotSession.status) }}
                </span>
                <span class="badge badge-teal">
                  {{ shortModelName(history.snapshotSession.model_id) }} ·
                  {{ precisionLabel(history.snapshotSession.precision) }}
                </span>
                <span class="badge badge-neutral">
                  {{ backendDisplayLabel(history.snapshotSession.backend) }}
                </span>
                <span class="badge badge-neutral num">
                  {{ history.snapshotSession.segment_count }} 段 · 时长
                  {{ formatDurationShort(history.snapshotSession.last_committed_ms) }}
                </span>
                <span v-if="history.snapshotSession.gap_count > 0" class="badge badge-warn num">
                  缺口 {{ history.snapshotSession.gap_count }}
                </span>
              </div>
              <p class="detail-meta num">
                开始于 {{ formatDateTime(history.snapshotSession.started_utc) }}
                <template v-if="history.snapshotSession.ended_utc">
                  · 结束于 {{ formatDateTime(history.snapshotSession.ended_utc) }}
                </template>
              </p>
            </div>

            <div class="detail-actions">
              <div class="export-group" role="group" aria-label="复制与导出会话">
                <button
                  class="btn btn-tinted btn-small"
                  type="button"
                  :disabled="history.segments.length === 0"
                  @click="copyFullTranscript"
                >
                  复制全文
                </button>
                <button
                  v-for="item in EXPORT_FORMATS"
                  :key="item.format"
                  class="btn btn-ghost btn-small"
                  type="button"
                  :disabled="exportingFormat !== null"
                  @click="exportFormat(item.format)"
                >
                  {{ exportingFormat === item.format ? "导出中…" : `导出 ${item.label}` }}
                </button>
              </div>
              <button
                class="btn btn-danger btn-small"
                type="button"
                :disabled="history.deleting || isSessionActive(history.snapshotSession)"
                @click="askDelete(history.snapshotSession)"
              >
                删除会话
              </button>
            </div>
          </section>

          <div class="detail-mode-bar">
            <div class="segmented" role="tablist" aria-label="详情内容视图">
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'transcript' }"
                :aria-selected="detailMode === 'transcript'"
                @click="detailMode = 'transcript'"
              >
                <span>原始字幕</span>
                <span class="badge badge-neutral num">{{ history.snapshotSession.segment_count }}</span>
              </button>
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'ai' }"
                :aria-selected="detailMode === 'ai'"
                @click="detailMode = 'ai'"
              >
                <span v-if="isGeneratingSelected" class="status-dot dot-live" aria-hidden="true"></span>
                <svg
                  v-else
                  class="icon-svg"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.8"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                  aria-hidden="true"
                >
                  <path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2L12 3z" />
                </svg>
                <span>AI 结构化笔记</span>
                <span v-if="sessionNotes.length > 0" class="badge badge-teal num">
                  {{ sessionNotes.length }}
                </span>
              </button>
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'split' }"
                :aria-selected="detailMode === 'split'"
                @click="detailMode = 'split'"
              >
                <span>分栏对照</span>
              </button>
            </div>
          </div>

          <div v-if="history.actionError" class="banner banner-danger" role="alert">
            <span>{{ history.actionError.message }} [{{ history.actionError.code }}]</span>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              @click="history.clearActionError()"
            >
              关闭
            </button>
          </div>
          <div v-if="history.detailError" class="banner banner-danger" role="alert">
            <span>{{ history.detailError.message }} [{{ history.detailError.code }}]</span>
            <button class="btn btn-ghost btn-small" type="button" @click="retryDetail">
              重新加载
            </button>
          </div>

          <div :class="{ 'detail-split-layout': detailMode === 'split' }">
            <section
              v-if="detailMode === 'transcript' || detailMode === 'split'"
              class="panel caption-panel"
            >
              <header class="caption-toolbar">
                <div class="toolbar-left">
                  <h3 class="caption-heading">已确认段落</h3>
                  <span class="badge badge-neutral num">
                    <template v-if="detailSearch.trim()">
                      匹配 {{ filteredSegments.length }} / {{ history.segments.length }} 段
                    </template>
                    <template v-else>
                      {{ history.segments.length }} 段已加载
                    </template>
                  </span>
                </div>
                <div class="toolbar-right">
                  <input
                    v-if="history.segments.length > 0"
                    v-model="detailSearch"
                    class="input detail-search-input"
                    type="search"
                    placeholder="在当前会话内查找…"
                    aria-label="在当前会话内搜索字幕段落"
                  />
                  <button
                    v-if="history.segmentCursor"
                    class="btn btn-ghost btn-small"
                    type="button"
                    :disabled="history.loadingOlderSegments"
                    @click="history.loadOlderSegments()"
                  >
                    {{ history.loadingOlderSegments ? "正在加载更早段落…" : "加载更早段落" }}
                  </button>
                </div>
              </header>

              <div v-if="history.segments.length === 0" class="state-inline">
                该会话暂无已确认段落
              </div>
              <div v-else-if="filteredSegments.length === 0" class="state-inline">
                未找到包含「{{ detailSearch.trim() }}」的字幕段落
              </div>
              <ol v-else class="segment-list">
                <li
                  v-for="segment in filteredSegments"
                  :key="segment.segment_id"
                  :data-segment-id="segment.segment_id"
                  class="segment-row"
                  :class="{
                    editing: editingId === segment.segment_id,
                    highlighted: highlightedSegmentId === segment.segment_id,
                  }"
                >
                  <template v-if="editingId === segment.segment_id">
                    <div class="segment-row-head">
                      <span class="segment-time num">
                        [{{ formatTimestamp(segment.start_ms) }}]
                      </span>
                      <span class="badge badge-neutral num">
                        基于修订 #{{ segment.selected_rev }}
                      </span>
                    </div>
                    <textarea
                      v-model="editText"
                      class="textarea segment-editor"
                      rows="3"
                      aria-label="编辑字幕段落"
                    ></textarea>
                    <p v-if="editError" class="field-hint field-hint-error">{{ editError }}</p>
                    <div class="segment-actions">
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        :disabled="history.editSaving"
                        @click="cancelEdit"
                      >
                        取消
                      </button>
                      <button
                        class="btn btn-primary btn-small"
                        type="button"
                        :disabled="history.editSaving"
                        @click="saveEdit(segment)"
                      >
                        {{ history.editSaving ? "正在保存…" : "保存修改" }}
                      </button>
                    </div>
                  </template>
                  <template v-else>
                    <div class="segment-row-head">
                      <span class="segment-time num">
                        [{{ formatTimestamp(segment.start_ms) }}]
                      </span>
                      <span class="badge badge-neutral num">
                        修订 {{ segment.revision_count }}
                      </span>
                      <span v-if="segment.estimated" class="badge badge-warn">估算</span>
                      <span v-if="segment.cut_reason !== 'silence'" class="segment-cut">
                        {{ cutReasonLabel(segment.cut_reason) }}
                      </span>
                    </div>
                    <p class="segment-text">{{ segment.text }}</p>
                    <div class="segment-actions">
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        @click="copySingleSegment(segment)"
                      >
                        复制
                      </button>
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        :disabled="history.editSaving"
                        @click="startEdit(segment)"
                      >
                        编辑
                      </button>
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        @click="openRevisions(segment)"
                      >
                        修订历史（{{ segment.revision_count }}）
                      </button>
                    </div>
                  </template>
                </li>
              </ol>
            </section>

            <AiNotePanel
              v-if="detailMode === 'ai' || detailMode === 'split'"
              :session-id="history.snapshotSession.id"
              :session-title="history.snapshotSession.title || '未命名会话'"
              :segment-count="history.snapshotSession.segment_count"
              :split-mode="detailMode === 'split'"
              @jump-timestamp="jumpToTimestamp"
              @sync-title="syncTitleFromAi"
              @toggle-split="toggleSplitMode"
            />
          </div>
        </template>
      </section>
    </div>

    <ConfirmOverwriteDialog />
    <EditConflictDialog
      :draft="history.editDraft"
      :saving="history.editSaving"
      @save-from-latest="saveFromLatest"
      @adopt-latest="adoptLatest"
      @dismiss="dismissConflict"
    />
    <ConfirmDialog
      v-if="deleteTarget"
      title="删除会话"
      :message="`确定删除会话「${deleteTarget.title || '未命名会话'}」及其全部字幕与修订记录？此操作不可恢复。`"
      confirm-label="删除会话"
      danger
      :busy="deleteBusy"
      @confirm="confirmDelete"
      @cancel="cancelDelete"
    />
    <ConfirmDialog
      v-if="batchDeleteConfirm"
      title="批量删除历史会话"
      :message="batchDeleteConfirm.label"
      confirm-label="确认删除"
      danger
      :busy="deleteBusy"
      @confirm="confirmBatchDelete"
      @cancel="cancelBatchDelete"
    />
    <template v-if="revisionSegment">
      <RevisionDrawer
        :segment="revisionSegment"
        :revisions="history.revisions"
        :loading="history.revisionsLoading"
        :error="history.revisionsError"
        :switching-rev="switchingRev"
        @close="closeRevisions"
        @select="selectRevision"
      />
    </template>
  </section>
</template>
