<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import { useAiStore } from "@/stores/ai";
import { summarizeError, toAppError } from "@/services/errors";
import { preferredScrollBehavior } from "@/services/motion";
import {
  formatDateTime,
  formatDurationShort,
  formatTimestamp,
  recordDisplayTitle,
} from "@/services/format";
import type { ExportFormat, SegmentRow, SessionNoteRow, SessionRow } from "@/types/protocol";
import AiNotePanel from "@/components/AiNotePanel.vue";
import AppIcon from "@/components/AppIcon.vue";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import EditConflictDialog from "@/components/EditConflictDialog.vue";
import RevisionDrawer from "@/components/RevisionDrawer.vue";

const app = useAppStore();
const history = useHistoryStore();
const session = useSessionStore();
const ai = useAiStore();

const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: "markdown", label: "原文 Markdown (.md)" },
  { format: "txt", label: "原文纯文本 (.txt)" },
  { format: "srt", label: "原文时间轴字幕 (.srt)" },
  { format: "json", label: "原文 JSON (.json)" },
];

type DetailMode = "ai" | "transcript" | "split";

const searchInput = ref(history.searchQuery);
const searchInputEl = ref<HTMLInputElement | null>(null);
const detailMode = ref<DetailMode>("transcript");
let pendingTargetMode: DetailMode | null = null;
let pendingTargetSessionId: string | null = null;
let autoSelectModeAllowed = true;
let unregisterMenuEscape: (() => void) | null = null;
const autoStartCounter = ref(0);
const highlightedSegmentId = ref<string | null>(null);

const showListMenu = ref(false);
const listMenuButtonEl = ref<HTMLButtonElement | null>(null);
const showExportMenu = ref(false);
const exportButtonEl = ref<HTMLButtonElement | null>(null);
const moreButtonEl = ref<HTMLButtonElement | null>(null);
const showExportOriginal = ref(false);
const showMoreMenu = ref(false);

const batchMode = ref(false);
const selectedBatchIds = ref<string[]>([]);
const batchDeleteConfirm = ref<{ ids: string[]; label: string } | null>(null);
const emptyCleanupConfirm = ref<{
  items: Array<{ id: string; title: string; lastSeq: string }>;
  label: string;
  signature: string;
} | null>(null);

const renamingTitle = ref(false);
const titleDraft = ref("");
const titleError = ref<string | null>(null);
const titleInputEl = ref<HTMLInputElement | null>(null);

const detailSearch = ref("");
const editingId = ref<string | null>(null);
const editText = ref("");
const editOriginalText = ref("");
const editError = ref<string | null>(null);
let editSessionId: string | null = null;
const switchingRev = ref<number | null>(null);
const deleteTarget = ref<SessionRow | null>(null);
const deleteBusy = ref(false);
const exportingFormat = ref<ExportFormat | null>(null);

let searchTimer: number | null = null;
let highlightTimer: number | null = null;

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

const emptySignature = computed(() =>
  emptySessions.value.map((s) => `${s.id}:${s.last_seq}:${s.title}`).join("|"),
);

const actionErrorSummary = computed(() =>
  history.actionError ? summarizeError(history.actionError) : null,
);
const listErrorSummary = computed(() =>
  history.listError ? summarizeError(history.listError) : null,
);
const detailErrorSummary = computed(() =>
  history.detailError ? summarizeError(history.detailError) : null,
);

const selectableBatchIds = computed(() =>
  history.sessions.filter((s) => !isSessionActive(s)).map((s) => s.id),
);

const effectiveSelectedBatchIds = computed(() =>
  selectedBatchIds.value.filter((id) => selectableBatchIds.value.includes(id)),
);

const allVisibleSelected = computed(
  () =>
    selectableBatchIds.value.length > 0 &&
    selectableBatchIds.value.every((id) => effectiveSelectedBatchIds.value.includes(id)),
);

watch(
  () => history.sessions,
  () => {
    const valid = new Set(selectableBatchIds.value);
    const next = selectedBatchIds.value.filter((id) => valid.has(id));
    if (next.length !== selectedBatchIds.value.length) {
      selectedBatchIds.value = next;
      if (next.length === 0) batchMode.value = false;
    }
    const confirm = batchDeleteConfirm.value;
    if (confirm) {
      const remaining = confirm.ids.filter((id) => valid.has(id));
      if (remaining.length !== confirm.ids.length && !deleteBusy.value) {
        batchDeleteConfirm.value = null;
        app.pushToast("历史记录列表已更新，请重新核对批量删除范围", "info");
      }
    }
    const emptyConfirm = emptyCleanupConfirm.value;
    if (
      emptyConfirm &&
      !deleteBusy.value &&
      emptyConfirm.signature !== emptySignature.value
    ) {
      emptyCleanupConfirm.value = null;
      app.pushToast("记录内容已更新，请重新核对", "info");
    }
  },
  { deep: true },
);

watch(
  () => emptyCleanupConfirm.value,
  (current, previous) => {
    if (previous && !current) restoreListMenuFocus();
  },
);

const sessionNotes = computed(() =>
  history.selectedSessionId ? ai.notesForSession(history.selectedSessionId) : [],
);

const activeNote = computed(() => {
  const list = sessionNotes.value;
  if (list.length === 0) return null;
  return list.find((n) => n.note_id === ai.selectedNoteId) ?? list[0];
});

const isGeneratingSelected = computed(
  () =>
    ai.generating &&
    history.selectedSessionId !== null &&
    ai.generatingSessionId === history.selectedSessionId,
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

function closeAllMenus(): void {
  showListMenu.value = false;
  showExportMenu.value = false;
  showExportOriginal.value = false;
  showMoreMenu.value = false;
}

watch(searchInput, (value) => {
  if (searchTimer !== null) window.clearTimeout(searchTimer);
  searchTimer = window.setTimeout(() => {
    void runSearch(value);
  }, 220);
});

watch(
  () => history.selectedSessionId,
  (id, previousId) => {
    if (id !== previousId) autoSelectModeAllowed = true;
    if (pendingTargetSessionId !== null && id !== pendingTargetSessionId) {
      pendingTargetMode = null;
      pendingTargetSessionId = null;
    }
    renamingTitle.value = false;
    titleError.value = null;
    detailSearch.value = "";
    highlightedSegmentId.value = null;
    closeAllMenus();
    if (id !== previousId) {
      stashActiveEdit();
      clearActiveEdit();
    }
  },
  { immediate: true },
);

watch(
  () => [history.selectedSessionId, history.snapshotSession?.id ?? null, history.loadingDetail] as const,
  async ([id, snapshotId, loading], _previous, onCleanup) => {
    let cancelled = false;
    onCleanup(() => {
      cancelled = true;
    });
    if (!id || loading || snapshotId !== id) return;
    let loaded: SessionNoteRow[] = [];
    try {
      loaded = await ai.loadNotes(id);
    } catch {
      loaded = ai.notesForSession(id);
    }
    if (
      cancelled ||
      history.selectedSessionId !== id ||
      history.snapshotSession?.id !== id
    ) {
      return;
    }
    if (pendingTargetMode !== null && pendingTargetSessionId === id) {
      detailMode.value = pendingTargetMode;
      pendingTargetMode = null;
      pendingTargetSessionId = null;
      return;
    }
    // Smart default only when the user has not chosen a tab or started editing.
    if (autoSelectModeAllowed && detailMode.value !== "split") {
      const notesFailed = Boolean(ai.notesErrorBySession[id]);
      detailMode.value = !notesFailed && (loaded.length > 0 || isGeneratingSelected.value) ? "ai" : "transcript";
    }
  },
);

watch(
  () => [history.selectedSessionId, history.loadingDetail, history.snapshotSession?.id ?? null, history.segments.length] as const,
  ([id, loading, snapshotId]) => {
    if (!id || loading || snapshotId !== id || editingId.value) return;
    const prefix = `${id}:`;
    for (const [key, draft] of Object.entries(history.segmentDrafts)) {
      if (!key.startsWith(prefix)) continue;
      const segmentId = key.slice(prefix.length);
      const segment = history.segments.find((s) => s.segment_id === segmentId);
      if (!segment) continue;
      if (segment.text === draft.text) {
        history.deleteSegmentDraft(id, segmentId);
        continue;
      }
      autoSelectModeAllowed = false;
      if (detailMode.value === "ai") detailMode.value = "transcript";
      editingId.value = segmentId;
      editSessionId = id;
      editOriginalText.value = segment.text;
      editText.value = draft.text;
      editError.value = null;
      break;
    }
  },
  { immediate: true },
);

watch(editText, (text) => {
  if (!editingId.value || !editSessionId) return;
  const segment = history.segments.find((s) => s.segment_id === editingId.value);
  if (!segment) return;
  history.setSegmentDraft(editSessionId, segment, text);
});

const overwriteFlowOpen = computed(() =>
  Boolean(
    session.pendingOverwrite ||
      session.exportFailure ||
      ai.pendingNoteOverwrite ||
      ai.noteExportFailure,
  ),
);
let exportFocusCandidate: HTMLButtonElement | null = null;
let overwriteOpenedFromExport = false;
watch(overwriteFlowOpen, (open) => {
  if (open) {
    if (exportFocusCandidate) overwriteOpenedFromExport = true;
    return;
  }
  if (!overwriteOpenedFromExport) return;
  void nextTick(() => {
    if (overwriteFlowOpen.value) return;
    overwriteOpenedFromExport = false;
    exportFocusCandidate = null;
    const el = exportButtonEl.value;
    if (el && el.isConnected && !el.disabled) el.focus();
  });
});

let deleteFocusCandidate: HTMLButtonElement | null = null;
let deleteOpenedFromMenu = false;
watch(
  () => Boolean(deleteTarget.value),
  (open) => {
    if (open) {
      if (deleteFocusCandidate) deleteOpenedFromMenu = true;
      return;
    }
    if (!deleteOpenedFromMenu) return;
    void nextTick(() => {
      if (deleteTarget.value) return;
      deleteOpenedFromMenu = false;
      deleteFocusCandidate = null;
      const el = moreButtonEl.value;
      if (el && el.isConnected && !el.disabled) el.focus();
    });
  },
);

function chooseDetailMode(mode: DetailMode): void {
  autoSelectModeAllowed = false;
  pendingTargetMode = null;
  pendingTargetSessionId = null;
  detailMode.value = mode;
}

function armExportFocusReturn(): void {
  exportFocusCandidate = exportButtonEl.value;
  overwriteOpenedFromExport = false;
}

function disarmExportFocusIfNoDialog(): void {
  if (!overwriteFlowOpen.value && !overwriteOpenedFromExport) {
    exportFocusCandidate = null;
  }
}

watch(
  () => showListMenu.value || showExportMenu.value || showMoreMenu.value,
  (open) => {
    if (open && unregisterMenuEscape === null) {
      unregisterMenuEscape = registerOverlayEscape(() => {
        if (document.querySelector('[aria-modal="true"]')) return false;
        const exportWasOpen = showExportMenu.value;
        closeAllMenus();
        if (exportWasOpen) void nextTick(() => exportButtonEl.value?.focus());
        return true;
      });
    } else if (!open && unregisterMenuEscape !== null) {
      unregisterMenuEscape();
      unregisterMenuEscape = null;
    }
  },
);

async function consumePendingOrganize(): Promise<boolean> {
  const pending = app.consumePendingOrganize();
  if (!pending) return false;
  pendingTargetMode = pending.autoGenerate ? "ai" : (pending.targetMode ?? null);
  pendingTargetSessionId = pendingTargetMode !== null ? pending.sessionId : null;
  await history.selectSession(pending.sessionId);
  if (pending.autoGenerate) {
    detailMode.value = "ai";
    await nextTick();
    autoStartCounter.value += 1;
  }
  return true;
}

watch(
  () => app.pendingOrganize,
  (pending) => {
    if (pending) void consumePendingOrganize();
  },
);

function handleWindowKeydown(event: KeyboardEvent): void {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) return;
  if (event.key.toLowerCase() !== "f") return;
  if (event.defaultPrevented || event.isComposing) return;
  if (document.querySelector('[aria-modal="true"]')) return;
  event.preventDefault();
  searchInputEl.value?.focus();
  searchInputEl.value?.select();
}

onMounted(async () => {
  window.addEventListener("click", closeAllMenus);
  window.addEventListener("keydown", handleWindowKeydown);
  if (!ai.configLoaded) {
    void ai.loadConfig().catch(() => {});
  }
  await history.loadSessions(true);

  if (await consumePendingOrganize()) return;

  autoSelectIfNeeded();
});

onUnmounted(() => {
  stashActiveEdit();
  window.removeEventListener("click", closeAllMenus);
  window.removeEventListener("keydown", handleWindowKeydown);
  unregisterMenuEscape?.();
  if (searchTimer !== null) window.clearTimeout(searchTimer);
  if (highlightTimer !== null) window.clearTimeout(highlightTimer);
});

function autoSelectIfNeeded(): void {
  const list = history.sessions;
  if (list.length === 0) return;
  const currentStillPresent =
    history.selectedSessionId !== null &&
    list.some((s) => s.id === history.selectedSessionId);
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
  closeAllMenus();
  await history.loadSessions(true);
  selectedBatchIds.value = selectedBatchIds.value.filter((id) =>
    selectableBatchIds.value.includes(id),
  );
  if (selectedBatchIds.value.length === 0) batchMode.value = false;
  autoSelectIfNeeded();
}

function sourceShortLabel(platform: string | null | undefined): string | null {
  if (platform === "youtube") return "YouTube";
  if (platform === "bilibili") return "B 站";
  return null;
}

function toggleBatchMode(): void {
  closeAllMenus();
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
  const ids = [...effectiveSelectedBatchIds.value];
  if (ids.length === 0) return;
  batchDeleteConfirm.value = {
    ids,
    label: `确定删除所选的 ${ids.length} 条记录及其笔记？此操作不可恢复。`,
  };
}

function askCleanupEmpty(): void {
  closeAllMenus();
  const items = emptySessions.value.map((s) => ({
    id: s.id,
    title: s.title,
    lastSeq: s.last_seq,
  }));
  if (items.length === 0) return;
  emptyCleanupConfirm.value = {
    items,
    label: `删除当前列表中已加载的 ${items.length} 条空记录及其笔记？删除后无法恢复`,
    signature: emptySignature.value,
  };
}

function restoreListMenuFocus(): void {
  void nextTick(() => {
    const el = listMenuButtonEl.value;
    if (el && el.isConnected && !el.disabled) el.focus();
  });
}

function cancelEmptyCleanup(): void {
  if (deleteBusy.value) return;
  emptyCleanupConfirm.value = null;
}

async function confirmEmptyCleanup(): Promise<void> {
  const target = emptyCleanupConfirm.value;
  if (!target) return;
  if (target.signature !== emptySignature.value) {
    emptyCleanupConfirm.value = null;
    app.pushToast("记录内容已更新，请重新核对", "info");
    return;
  }
  deleteBusy.value = true;
  try {
    await history.deleteSessionsBatch(
      target.items.map((item) => ({ id: item.id, expectedLastSeq: item.lastSeq })),
    );
    emptyCleanupConfirm.value = null;
    autoSelectIfNeeded();
  } catch {
    app.pushToast("删除空记录失败", "error");
  } finally {
    deleteBusy.value = false;
  }
}

function cancelBatchDelete(): void {
  if (!deleteBusy.value) batchDeleteConfirm.value = null;
}

async function confirmBatchDelete(): Promise<void> {
  const target = batchDeleteConfirm.value;
  if (!target) return;
  const idsToDelete = target.ids.filter((id) => selectableBatchIds.value.includes(id));
  if (idsToDelete.length === 0) {
    batchDeleteConfirm.value = null;
    app.pushToast("历史记录列表已更新，请重新核对批量删除范围", "info");
    return;
  }
  deleteBusy.value = true;
  try {
    await history.deleteSessionsBatch(idsToDelete);
    const remainingIds = new Set(history.sessions.map((s) => s.id));
    selectedBatchIds.value = selectedBatchIds.value.filter((id) => remainingIds.has(id));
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
  pendingTargetMode = null;
  pendingTargetSessionId = null;
  void history.selectSession(entry.id);
}

async function startRename(): Promise<void> {
  closeAllMenus();
  const current = history.snapshotSession;
  if (!current) return;
  titleDraft.value =
    current.title === "未命名会话" || current.title === "未命名录音" ? "" : current.title;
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
    app.pushToast("复制失败，请手动选中复制", "error");
  }
}

async function copyFullTranscript(): Promise<void> {
  closeAllMenus();
  try {
    const list = await history.loadAllSegmentsForSelected();
    if (list.length === 0) {
      app.pushToast("当前记录暂无文字", "info");
      return;
    }
    await copyText(list.map((s) => s.text).join("\n"), `已复制原文（${list.length} 段）`);
  } catch (e) {
    app.pushToast(`加载全部原文失败：${toAppError(e).message}`, "error");
  }
}

function copySingleSegment(segment: SegmentRow): void {
  void copyText(segment.text, "已复制该段文字");
}

const selectedNotesLoaded = computed(() => {
  const id = history.selectedSessionId;
  return id ? Object.prototype.hasOwnProperty.call(ai.notesBySession, id) : false;
});
const selectedNotesLoading = computed(() => {
  const id = history.selectedSessionId;
  return id ? Boolean(ai.loadingNotesBySession[id]) : false;
});
const firstGenerateReady = computed(
  () =>
    selectedNotesLoaded.value &&
    !selectedNotesLoading.value &&
    !ai.notesErrorBySession[history.selectedSessionId ?? ""] &&
    ai.notesForSession(history.selectedSessionId).length === 0,
);

function handleTopPrimaryAction(): void {
  if (activeNote.value || detailMode.value !== "transcript") return;
  if (isGeneratingSelected.value) {
    detailMode.value = "ai";
    return;
  }
  if (ai.generating) return;
  if (!firstGenerateReady.value) return;
  if (!ai.hasConfiguredProvider) {
    ai.openConfigModal();
    return;
  }
  detailMode.value = "ai";
  void nextTick(() => {
    if (!isGeneratingSelected.value && !ai.generating) autoStartCounter.value += 1;
  });
}

function copyActiveNoteMarkdown(): void {
  closeAllMenus();
  const note = activeNote.value;
  if (!note) return;
  if (ai.hasUnsavedDraft(note.note_id)) {
    app.pushToast("有未保存的源码修改，请先保存或取消后再复制笔记", "warning");
    return;
  }
  void copyText(note.markdown, "已复制 AI 笔记 Markdown");
}

async function exportActiveNoteFile(): Promise<void> {
  armExportFocusReturn();
  closeAllMenus();
  const note = activeNote.value;
  if (!note) {
    disarmExportFocusIfNoDialog();
    return;
  }
  if (ai.hasUnsavedDraft(note.note_id)) {
    disarmExportFocusIfNoDialog();
    app.pushToast("有未保存的源码修改，请先保存或取消后再导出笔记", "warning");
    return;
  }
  try {
    await ai.exportNote(note);
  } finally {
    disarmExportFocusIfNoDialog();
  }
}

async function exportFormat(format: ExportFormat): Promise<void> {
  armExportFocusReturn();
  closeAllMenus();
  const id = history.selectedSessionId;
  if (!id) {
    disarmExportFocusIfNoDialog();
    return;
  }
  exportingFormat.value = format;
  try {
    await session.exportSession(id, format, {
      title: history.snapshotSession?.title ?? null,
      expectedLastSeq: history.detailLastSeq.toString(),
    });
  } catch (e) {
    const summary = summarizeError(toAppError(e));
    app.pushToast(`导出失败：${summary.title}`, "error");
  } finally {
    exportingFormat.value = null;
    disarmExportFocusIfNoDialog();
  }
}

async function jumpToTimestamp(ms: number): Promise<void> {
  const sessionIdAtStart = history.selectedSessionId;
  if (!sessionIdAtStart) return;
  while (history.segmentCursor !== null) {
    const earliest = history.segments.reduce(
      (min, seg) => (seg.start_ms < min ? seg.start_ms : min),
      Number.POSITIVE_INFINITY,
    );
    if (earliest <= ms) break;
    const cursor = history.segmentCursor;
    await history.loadOlderSegments();
    if (history.selectedSessionId !== sessionIdAtStart) return;
    if (history.segmentCursor === cursor) break;
  }
  const list = history.segments;
  if (history.selectedSessionId !== sessionIdAtStart || list.length === 0) return;
  const exact = list.find((seg) => seg.start_ms <= ms && ms <= seg.end_ms) ?? null;
  let target = exact;
  if (!target) {
    let best: SegmentRow = list[0];
    let bestDiff = Math.abs(list[0].start_ms - ms);
    let maxEnd = list[0].end_ms;
    for (const seg of list) {
      if (seg.end_ms > maxEnd) maxEnd = seg.end_ms;
      const diff = Math.abs(seg.start_ms - ms);
      if (diff < bestDiff) {
        best = seg;
        bestDiff = diff;
      }
    }
    const totalDuration = Math.max(maxEnd, history.snapshotSession?.last_committed_ms ?? 0);
    if (ms < 0 || ms > totalDuration) {
      app.pushToast("未匹配到原文时间点：超出当前记录时长范围", "info");
      return;
    }
    target = best;
    app.pushToast(`已定位到附近原文（${formatTimestamp(best.start_ms)}）`, "info");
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
  el?.scrollIntoView({ behavior: preferredScrollBehavior(), block: "center" });
}

async function syncTitleFromAi(title: string): Promise<void> {
  const current = history.snapshotSession;
  const trimmed = title.trim();
  if (!current || !trimmed || current.title === trimmed) return;
  try {
    await history.renameSession(current.id, trimmed);
  } catch (e) {
    app.pushToast(`更新标题失败：${toAppError(e).message}`, "error");
  }
}

async function refreshAfterOrganize(): Promise<void> {
  await refreshList();
  const id = history.selectedSessionId;
  const listed = history.sessions.find((s) => s.id === id);
  if (id && listed && history.snapshotSession?.title !== listed.title) {
    await history.selectSession(id);
  }
}

function exportFileName(path: string): string {
  const parts = path.split(/[\\/]/);
  return parts[parts.length - 1] || path;
}

function retryDetail(): void {
  const id = history.selectedSessionId;
  if (id) void history.selectSession(id);
}

function stashActiveEdit(): void {
  if (!editingId.value || !editSessionId) return;
  const segment = history.segments.find((s) => s.segment_id === editingId.value);
  if (!segment) return;
  history.setSegmentDraft(editSessionId, segment, editText.value);
}

function clearActiveEdit(): void {
  editingId.value = null;
  editSessionId = null;
  editText.value = "";
  editOriginalText.value = "";
  editError.value = null;
}

function startEdit(segment: SegmentRow): void {
  const sid = history.selectedSessionId;
  if (!sid) return;
  autoSelectModeAllowed = false;
  pendingTargetMode = null;
  pendingTargetSessionId = null;
  if (editingId.value === segment.segment_id && editSessionId === sid) return;
  stashActiveEdit();
  const draft = history.getSegmentDraft(sid, segment.segment_id);
  editingId.value = segment.segment_id;
  editSessionId = sid;
  editOriginalText.value = segment.text;
  editText.value = draft?.text ?? segment.text;
  editError.value = null;
  history.clearActionError();
}

function cancelEdit(): void {
  if (editingId.value && editSessionId) {
    history.deleteSegmentDraft(editSessionId, editingId.value);
  }
  clearActiveEdit();
}

async function saveEdit(segment: SegmentRow): Promise<void> {
  const text = editText.value.trim();
  if (!text) {
    editError.value = "内容不能为空";
    return;
  }
  editError.value = null;
  const targetSessionId = editSessionId;
  const draft =
    targetSessionId && editingId.value
      ? history.getSegmentDraft(targetSessionId, editingId.value)
      : null;
  try {
    const outcome = await history.editSegment(
      segment,
      text,
      draft
        ? { baseRev: draft.baseRev, expectedSelectionSeq: draft.expectedSelectionSeq }
        : undefined,
    );
    if (outcome?.outcome === "updated") {
      if (editingId.value === segment.segment_id && editText.value.trim() !== text) {
        if (targetSessionId) {
          history.deleteSegmentDraft(targetSessionId, segment.segment_id);
          history.setSegmentDraft(targetSessionId, outcome.segment, editText.value);
        }
        editError.value = "保存期间内容有新的修改，请再次保存";
        app.pushToast(editError.value, "warning");
        return;
      }
      if (targetSessionId) history.deleteSegmentDraft(targetSessionId, segment.segment_id);
      clearActiveEdit();
      app.pushToast("段落已保存", "success");
    }
  } catch (e) {
    editError.value = toAppError(e).message;
    app.pushToast(`保存失败：${editError.value}`, "error");
  }
}

async function saveFromLatest(): Promise<void> {
  const submitted = history.editDraft?.text ?? editText.value;
  try {
    const outcome = await history.saveEditFromLatest();
    if (outcome && outcome.outcome === "updated") {
      if (editingId.value && editText.value.trim() !== submitted.trim()) {
        editError.value = "保存期间内容有新的修改，请再次保存";
        app.pushToast(editError.value, "warning");
        return;
      }
      if (editingId.value && editSessionId) {
        history.deleteSegmentDraft(editSessionId, editingId.value);
      }
      clearActiveEdit();
      app.pushToast("已基于最新版本保存", "success");
    }
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function adoptLatest(): void {
  const draft = history.editDraft;
  history.adoptLatestEdit();
  if (draft && editingId.value === draft.segment.segment_id) {
    if (editSessionId) history.deleteSegmentDraft(editSessionId, editingId.value);
    clearActiveEdit();
  }
  app.pushToast("已采用最新版本", "info");
}

function dismissConflict(): void {
  history.dismissEditConflict();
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
      if (history.revisionsSegmentId === segment.segment_id) {
        const updated = history.segments.find((s) => s.segment_id === segment.segment_id);
        if (updated) void history.openRevisions(updated);
      }
    }
  } finally {
    switchingRev.value = null;
  }
}

function askDelete(entry: SessionRow): void {
  const anchor = moreButtonEl.value;
  closeAllMenus();
  if (isSessionActive(entry)) {
    app.pushToast("正在录音的记录不能删除，请先停止录音", "info");
    return;
  }
  deleteFocusCandidate = anchor;
  deleteOpenedFromMenu = false;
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
    // Store reports error
  } finally {
    deleteBusy.value = false;
  }
}
</script>

<template>
  <section class="notes-shell">
    <!-- Left Column: Clean Recording List -->
    <aside class="notes-list-pane" aria-label="记录列表">
      <div class="notes-list-head">
        <div class="search-box">
          <input
            ref="searchInputEl"
            v-model="searchInput"
            class="input search-input"
            type="search"
            placeholder="搜索标题或内容…"
            aria-label="搜索记录"
          />
          <button
            v-if="searchInput"
            class="search-clear"
            type="button"
            aria-label="清空搜索"
            @click="clearSearch"
          >
            <AppIcon name="x" :size="14" />
          </button>
        </div>

        <button
          class="icon-btn"
          type="button"
          title="导入 YouTube / B 站视频"
          aria-label="导入视频"
          @click="ai.openImportModal()"
        >
          <AppIcon name="video" :size="16" />
        </button>

        <div class="menu-anchor" @click.stop>
          <button
            ref="listMenuButtonEl"
            class="icon-btn"
            type="button"
            title="管理列表"
            aria-label="管理列表"
            :aria-expanded="showListMenu"
            @click="showListMenu = !showListMenu; showExportMenu = false; showMoreMenu = false"
          >
            <AppIcon name="ellipsis" :size="16" />
          </button>
          <div v-if="showListMenu" class="dropdown-menu dropdown-right" role="menu">
            <button class="dropdown-item" type="button" role="menuitem" @click="toggleBatchMode">
              {{ batchMode ? "退出批量管理" : "批量删除…" }}
            </button>
            <button
              v-if="emptySessions.length > 0"
              class="dropdown-item"
              type="button"
              role="menuitem"
              @click="askCleanupEmpty"
            >
              清理空记录（{{ emptySessions.length }}）
            </button>
            <button class="dropdown-item" type="button" role="menuitem" @click="refreshList">
              刷新列表
            </button>
          </div>
        </div>
      </div>

      <div v-if="batchMode" class="notes-batch-bar">
        <label class="batch-check-all">
          <input
            type="checkbox"
            :checked="allVisibleSelected"
            :disabled="selectableBatchIds.length === 0"
            @change="toggleSelectAllVisible"
          />
          <span>已选 {{ effectiveSelectedBatchIds.length }}</span>
        </label>
        <div class="notes-batch-actions">
          <button
            class="btn btn-danger btn-small"
            type="button"
            :disabled="effectiveSelectedBatchIds.length === 0 || history.deleting"
            @click="askBatchDeleteSelected"
          >
            删除
          </button>
          <button class="btn btn-ghost btn-small" type="button" @click="toggleBatchMode">
            完成
          </button>
        </div>
      </div>

      <div class="notes-list-scroll">
        <div v-if="listErrorSummary" class="banner banner-danger" role="alert">
          <span>{{ listErrorSummary.title }}</span>
          <details v-if="listErrorSummary.detail" class="error-details">
            <summary>查看详情</summary>
            <span>{{ listErrorSummary.detail }}</span>
          </details>
          <button class="btn btn-ghost btn-small" type="button" @click="refreshList">重试</button>
        </div>

        <div
          v-else-if="history.loadingList && history.sessions.length === 0"
          class="state-inline notes-loading"
          aria-busy="true"
          aria-label="正在加载记录列表…"
        >
          <span class="notes-skeleton-line" aria-hidden="true"></span>
          <span class="notes-skeleton-line notes-skeleton-line-short" aria-hidden="true"></span>
        </div>

        <div
          v-else-if="!history.loadingList && history.sessions.length === 0"
          class="empty-inline"
        >
          <template v-if="searchInput.trim()">
            未找到匹配「{{ searchInput.trim() }}」的记录。
          </template>
          <template v-else>
            还没有记录。去「实时转写」录一段试试。
          </template>
        </div>

        <ul v-else class="session-list">
          <li v-for="entry in history.sessions" :key="entry.id">
            <div
              class="note-list-item"
              :class="{
                selected: !batchMode && entry.id === history.selectedSessionId,
                checked: batchMode && effectiveSelectedBatchIds.includes(entry.id),
              }"
              role="button"
              tabindex="0"
              :aria-current="!batchMode && entry.id === history.selectedSessionId ? 'true' : undefined"
              @click="onCardClick(entry)"
              @keydown.enter.prevent="onCardClick(entry)"
              @keydown.space.prevent="onCardClick(entry)"
            >
              <div class="session-card-top">
                <input
                  v-if="batchMode"
                  type="checkbox"
                  class="session-checkbox"
                  :checked="effectiveSelectedBatchIds.includes(entry.id)"
                  :disabled="isSessionActive(entry)"
                  :aria-label="`选择 ${recordDisplayTitle(entry.title)}`"
                  @click.stop
                  @change="toggleBatchItem(entry.id)"
                />
                <span class="session-card-title">{{ recordDisplayTitle(entry.title) }}</span>
              </div>
              <p class="session-card-preview" :class="{ muted: !entry.preview_text }">
                {{ entry.preview_text || "无文字内容" }}
              </p>
              <div class="note-list-meta num">
                <span>{{ formatDateTime(entry.started_utc) }}</span>
                <span v-if="entry.last_committed_ms > 0">
                  · {{ formatDurationShort(entry.last_committed_ms) }}
                </span>
                <span v-if="sourceShortLabel(entry.source_platform)" class="source-tag">
                  {{ sourceShortLabel(entry.source_platform) }}
                </span>
                <span v-if="entry.segment_count === 0">· 空</span>
              </div>
            </div>
          </li>
        </ul>

        <button
          v-if="history.listCursor"
          class="btn btn-ghost btn-block btn-small"
          type="button"
          :disabled="history.loadingList"
          @click="history.loadMoreSessions()"
        >
          {{ history.loadingList ? "加载中…" : "加载更多" }}
        </button>
      </div>
    </aside>

    <!-- Right Column: Pure Reading & Organizing Canvas -->
    <section class="notes-detail-pane" aria-label="记录详情与 AI 笔记">
      <div v-if="!history.selectedSessionId" class="notes-empty-stage">
        <h2 class="empty-title">选择一条记录</h2>
        <p class="empty-text">查看原文或一键生成 AI 笔记。</p>
      </div>

      <div
        v-else-if="history.loadingDetail"
        class="notes-empty-stage notes-loading notes-detail-loading"
        aria-busy="true"
        aria-label="正在加载记录详情…"
      >
        <span class="notes-skeleton-line" aria-hidden="true"></span>
        <span class="notes-skeleton-line notes-skeleton-line-short" aria-hidden="true"></span>
      </div>

      <div
        v-else-if="history.detailError && !history.snapshotSession"
        class="notes-empty-stage"
      >
        <h2 class="empty-title">加载失败</h2>
        <p class="empty-text">{{ detailErrorSummary?.title }}</p>
        <details v-if="detailErrorSummary?.detail" class="error-details">
          <summary>查看详情</summary>
          <span>{{ detailErrorSummary.detail }}</span>
        </details>
        <button class="btn btn-primary" type="button" @click="retryDetail">重试</button>
      </div>

      <template v-else-if="history.snapshotSession">
        <!-- ONE Slim Unified Topbar -->
        <header class="detail-topbar">
          <div class="detail-topbar-title">
            <div v-if="renamingTitle" class="rename-row">
              <input
                ref="titleInputEl"
                v-model="titleDraft"
                class="input rename-input"
                type="text"
                maxlength="120"
                placeholder="输入标题…"
                aria-label="编辑标题"
                @keydown.enter.prevent="saveRename"
                @keydown.escape.prevent="cancelRename"
              />
              <button
                class="btn btn-primary btn-small"
                type="button"
                :disabled="history.renaming"
                @click="saveRename"
              >
                保存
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
            <template v-else>
              <h1
                class="detail-topbar-h1"
                :title="`${recordDisplayTitle(history.snapshotSession.title)} · 双击重命名`"
                @dblclick="startRename"
              >
                {{ recordDisplayTitle(history.snapshotSession.title) }}
              </h1>
              <span class="detail-topbar-sub num">
                <template v-if="history.snapshotSession.source_platform === 'youtube'">
                  YouTube ·
                </template>
                <template v-else-if="history.snapshotSession.source_platform === 'bilibili'">
                  B 站 ·
                </template>
                {{ formatDateTime(history.snapshotSession.started_utc) }}
                · {{ formatDurationShort(history.snapshotSession.last_committed_ms) }}
                · {{ history.snapshotSession.segment_count }} 段
              </span>
            </template>
            <p v-if="titleError" class="field-hint field-hint-error">{{ titleError }}</p>
          </div>

          <div class="detail-topbar-center">
            <div class="segmented" role="tablist" aria-label="内容视图">
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'ai' }"
                :aria-selected="detailMode === 'ai'"
                @click="chooseDetailMode('ai')"
              >
                <span v-if="isGeneratingSelected" class="status-dot dot-live" aria-hidden="true"></span>
                <span>AI 笔记</span>
              </button>
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'transcript' }"
                :aria-selected="detailMode === 'transcript'"
                @click="chooseDetailMode('transcript')"
              >
                <span>原文</span>
              </button>
              <button
                type="button"
                role="tab"
                class="segmented-item"
                :class="{ active: detailMode === 'split' }"
                :aria-selected="detailMode === 'split'"
                @click="chooseDetailMode('split')"
              >
                <span>对照</span>
              </button>
            </div>
          </div>

          <div class="detail-topbar-actions">
            <button
              v-if="!activeNote && detailMode === 'transcript' && (isGeneratingSelected || firstGenerateReady)"
              class="btn btn-primary btn-small"
              type="button"
              :disabled="history.segments.length === 0 || (ai.generating && !isGeneratingSelected)"
              @click="handleTopPrimaryAction"
            >
              {{ isGeneratingSelected ? "查看整理进度" : ai.generating ? "另一份笔记正在整理中" : "生成 AI 笔记" }}
            </button>

            <div class="menu-anchor" @click.stop>
              <button
                ref="exportButtonEl"
                class="btn btn-ghost btn-small"
                type="button"
                :disabled="exportingFormat !== null || ai.exportingNote"
                :aria-expanded="showExportMenu"
                @click="showExportMenu = !showExportMenu; showExportOriginal = false; showMoreMenu = false; showListMenu = false"
              >
                导出 <AppIcon name="chevron-down" :size="14" />
              </button>
              <div v-if="showExportMenu" class="dropdown-menu dropdown-right" role="menu">
                <button
                  v-if="activeNote"
                  class="dropdown-item dropdown-item-strong"
                  type="button"
                  role="menuitem"
                  @click="copyActiveNoteMarkdown"
                >
                  复制笔记 Markdown
                </button>
                <button
                  v-if="activeNote"
                  class="dropdown-item"
                  type="button"
                  role="menuitem"
                  @click="exportActiveNoteFile"
                >
                  导出 AI 笔记 (.md)
                </button>
                <button
                  class="dropdown-item"
                  type="button"
                  role="menuitem"
                  :disabled="history.selectedSessionId === null"
                  @click="copyFullTranscript"
                >
                  复制全部原文
                </button>
                <div class="dropdown-sep" role="separator"></div>
                <button
                  class="dropdown-item dropdown-item-toggle"
                  type="button"
                  role="menuitem"
                  :aria-expanded="showExportOriginal"
                  @click="showExportOriginal = !showExportOriginal"
                >
                  <span>导出原文（Markdown / TXT / JSON / SRT）</span>
                  <AppIcon
                    class="dropdown-caret"
                    :name="showExportOriginal ? 'chevron-down' : 'chevron-right'"
                    :size="14"
                  />
                </button>
                <div v-if="showExportOriginal" class="dropdown-subgroup" role="group">
                  <button
                    v-for="item in EXPORT_FORMATS"
                    :key="item.format"
                    class="dropdown-item"
                    type="button"
                    role="menuitem"
                    @click="exportFormat(item.format)"
                  >
                    {{ item.label }}
                  </button>
                </div>
              </div>
            </div>

            <div class="menu-anchor" @click.stop>
              <button
                ref="moreButtonEl"
                class="icon-btn"
                type="button"
                title="更多操作"
                aria-label="更多操作"
                :aria-expanded="showMoreMenu"
                @click="showMoreMenu = !showMoreMenu; showExportMenu = false; showListMenu = false"
              >
                <AppIcon name="ellipsis" :size="16" />
              </button>
              <div v-if="showMoreMenu" class="dropdown-menu dropdown-right" role="menu">
                <button class="dropdown-item" type="button" role="menuitem" @click="startRename">
                  重命名
                </button>
                <button
                  class="dropdown-item dropdown-item-danger"
                  type="button"
                  role="menuitem"
                  :disabled="history.deleting || isSessionActive(history.snapshotSession)"
                  @click="askDelete(history.snapshotSession)"
                >
                  删除记录
                </button>
              </div>
            </div>
          </div>
        </header>

        <div v-if="actionErrorSummary" class="banner banner-danger notes-inline-banner" role="alert">
          <span>{{ actionErrorSummary.title }}</span>
          <details v-if="actionErrorSummary.detail" class="error-details">
            <summary>查看详情</summary>
            <span>{{ actionErrorSummary.detail }}</span>
          </details>
          <button class="btn btn-ghost btn-small" type="button" @click="history.clearActionError()">
            关闭
          </button>
        </div>

        <!-- Main Reading Area -->
        <div
          class="notes-reading-body"
          :class="{ 'notes-split-body': detailMode === 'split' }"
        >
          <!-- Original Transcript -->
          <section
            v-show="detailMode === 'transcript' || detailMode === 'split'"
            class="transcript-pane"
            aria-label="原文"
          >
            <div class="transcript-pane-bar">
              <input
                v-if="history.segments.length > 0"
                v-model="detailSearch"
                class="input detail-search-input"
                type="search"
                placeholder="在原文中查找…"
                aria-label="在原文中搜索"
              />
              <button
                v-if="history.segmentCursor"
                class="btn btn-ghost btn-small"
                type="button"
                :disabled="history.loadingOlderSegments"
                @click="history.loadOlderSegments()"
              >
                {{ history.loadingOlderSegments ? "加载中…" : "加载更早段落" }}
              </button>
            </div>

            <div v-if="history.segments.length === 0" class="state-inline">
              暂无转写内容
            </div>
            <div v-else-if="filteredSegments.length === 0" class="state-inline">
              未找到包含「{{ detailSearch.trim() }}」的段落
            </div>
            <ol v-else class="transcript-clean-list">
              <li
                v-for="segment in filteredSegments"
                :key="segment.segment_id"
                :data-segment-id="segment.segment_id"
                class="transcript-row"
                :class="{
                  editing: editingId === segment.segment_id,
                  highlighted: highlightedSegmentId === segment.segment_id,
                }"
              >
                <div class="transcript-row-head">
                  <span class="transcript-ts num">{{ formatTimestamp(segment.start_ms) }}</span>
                  <div v-if="editingId !== segment.segment_id" class="row-subtle-group">
                    <button
                      class="row-subtle-action"
                      type="button"
                      @click="copySingleSegment(segment)"
                    >
                      复制
                    </button>
                    <button
                      class="row-subtle-action"
                      type="button"
                      :disabled="history.editSaving"
                      @click="startEdit(segment)"
                    >
                      编辑
                    </button>
                    <button
                      v-if="segment.revision_count > 1"
                      class="row-subtle-action num"
                      type="button"
                      @click="openRevisions(segment)"
                    >
                      修订({{ segment.revision_count }})
                    </button>
                  </div>
                </div>
                <div class="transcript-body">
                  <template v-if="editingId === segment.segment_id">
                    <textarea
                      v-model="editText"
                      class="textarea segment-editor"
                      rows="3"
                      aria-label="编辑段落"
                      :readonly="history.editSaving"
                      :aria-busy="history.editSaving"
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
                        {{ history.editSaving ? "保存中…" : "保存" }}
                      </button>
                    </div>
                  </template>
                  <template v-else>
                    <p class="segment-text">{{ segment.text }}</p>
                  </template>
                </div>
              </li>
            </ol>
          </section>

          <!-- AI Structured Note -->
          <div
            v-show="detailMode === 'ai' || detailMode === 'split'"
            class="note-pane-scroll"
          >
            <AiNotePanel
              :session-id="history.snapshotSession.id"
              :session-title="recordDisplayTitle(history.snapshotSession.title)"
              :segment-count="history.snapshotSession.segment_count"
              :has-video-source="Boolean(history.snapshotSession.source_url)"
              :auto-start-trigger="autoStartCounter"
              @jump-timestamp="jumpToTimestamp"
              @sync-title="syncTitleFromAi"
              @refresh-sessions="refreshAfterOrganize"
            />
          </div>
        </div>
      </template>
    </section>

    <ConfirmOverwriteDialog />
    <ConfirmDialog
      v-if="ai.pendingNoteOverwrite"
      :title="`「${exportFileName(ai.pendingNoteOverwrite.path)}」已存在，覆盖后无法恢复原文件。`"
      :message="`目标位置：${ai.pendingNoteOverwrite.path}`"
      confirm-label="覆盖文件"
      cancel-label="取消"
      danger
      :busy="ai.exportingNote"
      @confirm="ai.confirmNoteOverwrite()"
      @cancel="ai.cancelNoteOverwrite()"
    />
    <ConfirmDialog
      v-if="ai.noteExportFailure"
      title="未能写入文件"
      :message="`未能写入「${exportFileName(ai.noteExportFailure.path)}」。请关闭占用文件的程序，或换个位置保存`"
      confirm-label="重新选择位置"
      cancel-label="关闭"
      :busy="ai.exportingNote"
      @confirm="ai.retryChooseNoteExportLocation()"
      @cancel="ai.dismissNoteExportFailure()"
    />
    <EditConflictDialog
      :draft="history.editDraft"
      :saving="history.editSaving"
      @save-from-latest="saveFromLatest"
      @adopt-latest="adoptLatest"
      @dismiss="dismissConflict"
    />
    <ConfirmDialog
      v-if="deleteTarget"
      title="删除记录"
      :message="`确定删除「${recordDisplayTitle(deleteTarget.title)}」及其全部文字与 AI 笔记？此操作不可恢复。`"
      confirm-label="删除记录"
      danger
      :busy="deleteBusy"
      @confirm="confirmDelete"
      @cancel="cancelDelete"
    />
    <ConfirmDialog
      v-if="batchDeleteConfirm"
      title="批量删除记录"
      :message="batchDeleteConfirm.label"
      confirm-label="确认删除"
      danger
      :busy="deleteBusy"
      @confirm="confirmBatchDelete"
      @cancel="cancelBatchDelete"
    />
    <ConfirmDialog
      v-if="emptyCleanupConfirm"
      title="清理空记录"
      :message="emptyCleanupConfirm.label"
      confirm-label="删除空记录"
      danger
      :busy="deleteBusy"
      @confirm="confirmEmptyCleanup"
      @cancel="cancelEmptyCleanup"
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
