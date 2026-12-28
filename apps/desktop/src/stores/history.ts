import { computed, ref } from "vue";
import { defineStore } from "pinia";
import { ipc } from "@/services/ipc";
import { makeAppError, toAppError } from "@/services/errors";
import { createSegmentEditor, newOpId } from "@/stores/segmentEditor";
import { useAppStore } from "@/stores/app";
import type {
  AppError,
  EditConflict,
  EditSegmentOutcome,
  RevisionRow,
  SegmentRow,
  SessionRow,
  SnapshotPage,
} from "@/types/protocol";

const LIST_LIMIT = 30;
const SNAPSHOT_LIMIT = 200;

export interface SegmentEditDraft {
  text: string;
  baseRev: number;
  expectedSelectionSeq: string;
}

export function segmentDraftKey(sessionId: string, segmentId: string): string {
  return `${sessionId}:${segmentId}`;
}

function compareSegments(a: SegmentRow, b: SegmentRow): number {
  if (a.start_ms !== b.start_ms) return a.start_ms - b.start_ms;
  const ca = BigInt(a.created_seq);
  const cb = BigInt(b.created_seq);
  if (ca !== cb) return ca < cb ? -1 : 1;
  return a.segment_id.localeCompare(b.segment_id);
}

function compareRevisions(a: RevisionRow, b: RevisionRow): number {
  return a.rev - b.rev;
}

export const useHistoryStore = defineStore("history", () => {
  const sessions = ref<SessionRow[]>([]);
  const searchQuery = ref("");
  const listCursor = ref<string | null>(null);
  const listLoaded = ref(false);
  const loadingList = ref(false);
  const listError = ref<AppError | null>(null);
  const renaming = ref(false);

  const selectedSessionId = ref<string | null>(null);
  const snapshotSession = ref<SessionRow | null>(null);
  const segments = ref<SegmentRow[]>([]);
  const segmentSeq = ref<Record<string, bigint>>({});
  const segmentCursor = ref<string | null>(null);
  const asOfSeq = ref<bigint>(0n);
  const detailLastSeq = ref<bigint>(0n);
  const loadingDetail = ref(false);
  const loadingOlderSegments = ref(false);
  const detailError = ref<AppError | null>(null);
  const actionError = ref<AppError | null>(null);
  const deleting = ref(false);
  const deletingSessionId = ref<string | null>(null);

  const segmentDrafts = ref<Record<string, SegmentEditDraft>>({});
  const dirtySegmentDraftCount = computed(() => {
    let count = 0;
    const activeId = selectedSessionId.value;
    for (const [key, draft] of Object.entries(segmentDrafts.value)) {
      const separator = key.indexOf(":");
      const sessionKey = separator >= 0 ? key.slice(0, separator) : "";
      const segmentKey = separator >= 0 ? key.slice(separator + 1) : "";
      const saved =
        sessionKey === activeId
          ? segments.value.find((segment) => segment.segment_id === segmentKey)
          : undefined;
      if (!saved || saved.text !== draft.text) count += 1;
    }
    return count;
  });
  const revisions = ref<RevisionRow[]>([]);
  const revisionsSegmentId = ref<string | null>(null);
  const revisionsLoading = ref(false);
  const revisionsError = ref<AppError | null>(null);

  let detailToken = 0;
  let listRequestVersion = 0;

  const editor = createSegmentEditor(
    (segment, seq) => applyEditedSegment(segment, seq),
    () => detailToken,
  );

  function clearDetail(): void {
    snapshotSession.value = null;
    segments.value = [];
    segmentSeq.value = {};
    segmentCursor.value = null;
    asOfSeq.value = 0n;
    detailLastSeq.value = 0n;
    detailError.value = null;
    revisions.value = [];
    revisionsSegmentId.value = null;
    revisionsError.value = null;
    editor.dismissConflict();
  }

  function applyEditedSegment(segment: SegmentRow, lastSeqStr: string): boolean {
    const activeSession = selectedSessionId.value;
    if (!activeSession || segment.session_id !== activeSession) return false;
    const index = segments.value.findIndex(
      (s) => s.segment_id === segment.segment_id && s.session_id === segment.session_id,
    );
    if (index < 0) return false;
    const seq = BigInt(lastSeqStr);
    const copy = [...segments.value];
    copy[index] = { ...segment };
    segments.value = copy.sort(compareSegments);
    const previous = segmentSeq.value[segment.segment_id];
    segmentSeq.value = {
      ...segmentSeq.value,
      [segment.segment_id]: previous !== undefined && previous > seq ? previous : seq,
    };
    if (seq > detailLastSeq.value) {
      detailLastSeq.value = seq;
    }
    return true;
  }

  async function loadSessions(reset = false): Promise<void> {
    if (!reset && listLoaded.value && !listCursor.value) return;
    const version = ++listRequestVersion;
    loadingList.value = true;
    listError.value = null;
    const query = searchQuery.value.trim() || null;
    try {
      const page = await ipc().listSessions({
        cursor: reset ? null : listCursor.value,
        limit: LIST_LIMIT,
        query,
      });
      if (version !== listRequestVersion) return;
      if (reset) {
        sessions.value = [...page.sessions];
      } else {
        const known = new Set(sessions.value.map((s) => s.id));
        sessions.value = [...sessions.value, ...page.sessions.filter((s) => !known.has(s.id))];
      }
      listCursor.value = page.next_cursor;
      listLoaded.value = true;
    } catch (e) {
      if (version !== listRequestVersion) return;
      listError.value = toAppError(e);
    } finally {
      if (version === listRequestVersion) loadingList.value = false;
    }
  }

  async function setSearchQuery(next: string): Promise<void> {
    searchQuery.value = next;
    await loadSessions(true);
  }

  async function renameSession(id: string, title: string): Promise<SessionRow> {
    const trimmed = title.trim();
    if (!trimmed) {
      throw makeAppError("invalid_argument", "session", "记录标题不能为空");
    }
    renaming.value = true;
    actionError.value = null;
    try {
      const updated = await ipc().renameSession({
        session_id: id,
        title: trimmed,
        op_id: newOpId(),
      });
      sessions.value = sessions.value.map((s) => (s.id === id ? { ...s, ...updated } : s));
      if (snapshotSession.value?.id === id) {
        snapshotSession.value = { ...snapshotSession.value, ...updated };
        const nextSeq = BigInt(updated.last_seq);
        if (nextSeq > detailLastSeq.value) detailLastSeq.value = nextSeq;
      }
      useAppStore().pushToast("记录标题已更新", "success");
      return updated;
    } catch (e) {
      actionError.value = toAppError(e);
      useAppStore().pushToast(`重命名失败：${actionError.value.message}`, "error");
      throw e;
    } finally {
      renaming.value = false;
    }
  }

  async function loadMoreSessions(): Promise<void> {
    await loadSessions(false);
  }

  async function selectSession(id: string): Promise<void> {
    const token = ++detailToken;
    selectedSessionId.value = id;
    clearDetail();
    actionError.value = null;
    loadingDetail.value = true;
    try {
      const page = await ipc().getSnapshot({ session_id: id, limit: SNAPSHOT_LIMIT });
      if (token !== detailToken || selectedSessionId.value !== id) return;
      const snapshotSeq = BigInt(page.last_seq);
      asOfSeq.value = snapshotSeq;
      detailLastSeq.value = snapshotSeq;
      snapshotSession.value = page.session;
      const sorted = [...page.segments].sort(compareSegments);
      segments.value = sorted;
      const seqMap: Record<string, bigint> = {};
      for (const seg of sorted) seqMap[seg.segment_id] = snapshotSeq;
      segmentSeq.value = seqMap;
      segmentCursor.value = page.next_cursor;
    } catch (e) {
      if (token === detailToken) detailError.value = toAppError(e);
    } finally {
      if (token === detailToken) loadingDetail.value = false;
    }
  }

  function mergeOlderPage(page: SnapshotPage): void {
    const pageSeq = BigInt(page.last_seq);
    const merged = [...segments.value];
    const indexById = new Map(merged.map((s, index) => [s.segment_id, index]));
    const nextMap = { ...segmentSeq.value };
    for (const incoming of page.segments) {
      const applied = nextMap[incoming.segment_id];
      if (applied !== undefined && applied > pageSeq) continue;
      const index = indexById.get(incoming.segment_id);
      if (index === undefined) {
        indexById.set(incoming.segment_id, merged.length);
        merged.push({ ...incoming });
      } else {
        merged[index] = { ...incoming };
      }
      nextMap[incoming.segment_id] = pageSeq;
    }
    segments.value = merged.sort(compareSegments);
    segmentSeq.value = nextMap;
    segmentCursor.value = page.next_cursor;
  }

  async function fetchOlderPage(id: string, cursor: string) {
    return ipc().getSnapshot({
      session_id: id,
      before_cursor: cursor,
      limit: SNAPSHOT_LIMIT,
      as_of_seq: asOfSeq.value.toString(),
    });
  }

  async function loadOlderSegments(): Promise<void> {
    const id = selectedSessionId.value;
    const cursor = segmentCursor.value;
    if (!id || !cursor || loadingOlderSegments.value) return;
    loadingOlderSegments.value = true;
    detailError.value = null;
    try {
      const page = await fetchOlderPage(id, cursor);
      if (selectedSessionId.value !== id) return;
      mergeOlderPage(page);
    } catch (e) {
      detailError.value = toAppError(e);
    } finally {
      loadingOlderSegments.value = false;
    }
  }

  async function loadAllSegmentsForSelected(): Promise<SegmentRow[]> {
    const id = selectedSessionId.value;
    if (!id) return segments.value;
    loadingOlderSegments.value = true;
    detailError.value = null;
    try {
      while (segmentCursor.value !== null) {
        const cursor = segmentCursor.value;
        const page = await fetchOlderPage(id, cursor);
        if (selectedSessionId.value !== id) {
          throw makeAppError("invalid_state", "session", "记录已切换，无法加载完整原文");
        }
        mergeOlderPage(page);
        if (page.next_cursor === cursor) break;
      }
      return segments.value;
    } catch (e) {
      detailError.value = toAppError(e);
      throw e;
    } finally {
      loadingOlderSegments.value = false;
    }
  }

  function getSegmentDraft(sessionId: string, segmentId: string): SegmentEditDraft | null {
    return segmentDrafts.value[segmentDraftKey(sessionId, segmentId)] ?? null;
  }

  function setSegmentDraft(sessionId: string, segment: SegmentRow, text: string): void {
    const key = segmentDraftKey(sessionId, segment.segment_id);
    if (text === segment.text) {
      if (key in segmentDrafts.value) {
        const next = { ...segmentDrafts.value };
        delete next[key];
        segmentDrafts.value = next;
      }
      return;
    }
    const existing = segmentDrafts.value[key];
    segmentDrafts.value = {
      ...segmentDrafts.value,
      [key]: {
        text,
        baseRev: existing?.baseRev ?? segment.selected_rev,
        expectedSelectionSeq: existing?.expectedSelectionSeq ?? segment.selection_seq,
      },
    };
  }

  function deleteSegmentDraft(sessionId: string, segmentId: string): void {
    const key = segmentDraftKey(sessionId, segmentId);
    if (!(key in segmentDrafts.value)) return;
    const next = { ...segmentDrafts.value };
    delete next[key];
    segmentDrafts.value = next;
  }

  function clearSessionSegmentDrafts(sessionId: string): void {
    const prefix = `${sessionId}:`;
    const next = Object.fromEntries(
      Object.entries(segmentDrafts.value).filter(([key]) => !key.startsWith(prefix)),
    );
    if (Object.keys(next).length !== Object.keys(segmentDrafts.value).length) {
      segmentDrafts.value = next;
    }
  }

  async function editSegment(
    segment: SegmentRow,
    text: string,
    base?: { baseRev: number; expectedSelectionSeq: string },
  ): Promise<EditSegmentOutcome | null> {
    const id = selectedSessionId.value;
    if (!id) throw makeAppError("invalid_state", "session", "当前没有选中的记录");
    actionError.value = null;
    return editor.editSegment(id, segment, text, base);
  }

  async function selectRevision(
    segmentId: string,
    targetRev: number,
  ): Promise<EditSegmentOutcome | null> {
    const id = selectedSessionId.value;
    if (!id) throw makeAppError("invalid_state", "session", "当前没有选中的记录");
    const targetToken = detailToken;
    const isStale = (): boolean => targetToken !== detailToken || selectedSessionId.value !== id;
    let segment = segments.value.find((s) => s.segment_id === segmentId);
    if (!segment) throw makeAppError("not_found", "session", "未找到要切换修订的段落");
    actionError.value = null;
    let conflict: EditConflict | null = null;
    for (let attempt = 0; attempt < 2; attempt += 1) {
      try {
        const outcome = await ipc().selectRevision({
          session_id: id,
          segment_id: segmentId,
          target_rev: targetRev,
          expected_selection_seq: segment.selection_seq,
          op_id: newOpId(),
        });
        if (isStale()) return null;
        if (outcome.outcome === "updated") {
          applyEditedSegment(outcome.segment, outcome.last_seq);
          return outcome;
        }
        conflict = outcome.conflict;
        segment = {
          ...segment,
          selected_rev: outcome.conflict.current_rev,
          selection_seq: outcome.conflict.selection_seq,
          text: outcome.conflict.current_text,
          revision_count: Math.max(segment.revision_count, outcome.conflict.current_rev),
        };
        applyEditedSegment(segment, outcome.conflict.selection_seq);
      } catch (e) {
        if (isStale()) return null;
        actionError.value = toAppError(e);
        useAppStore().pushToast(`切换修订失败：${actionError.value.message}`, "error");
        return null;
      }
    }
    if (isStale()) return null;
    actionError.value = makeAppError(
      "conflict",
      "session",
      "段落已被其他操作更新，切换修订未完成，请重试",
    );
    useAppStore().pushToast(actionError.value.message, "error");
    return conflict ? { outcome: "conflict", conflict } : null;
  }

  async function openRevisions(segment: SegmentRow): Promise<void> {
    const id = selectedSessionId.value;
    if (!id) return;
    revisionsSegmentId.value = segment.segment_id;
    revisions.value = [];
    revisionsError.value = null;
    revisionsLoading.value = true;
    try {
      const list = await ipc().listRevisions({ session_id: id, segment_id: segment.segment_id });
      if (revisionsSegmentId.value !== segment.segment_id) return;
      revisions.value = [...list].sort(compareRevisions);
    } catch (e) {
      if (revisionsSegmentId.value === segment.segment_id) {
        revisionsError.value = toAppError(e);
      }
    } finally {
      if (revisionsSegmentId.value === segment.segment_id) revisionsLoading.value = false;
    }
  }

  function closeRevisions(): void {
    revisionsSegmentId.value = null;
    revisions.value = [];
    revisionsError.value = null;
    revisionsLoading.value = false;
  }

  async function deleteSession(id: string, expectedLastSeq?: string | null): Promise<void> {
    deleting.value = true;
    deletingSessionId.value = id;
    actionError.value = null;
    try {
      await ipc().deleteSession({
        session_id: id,
        expected_last_seq: expectedLastSeq ?? null,
      });
      sessions.value = sessions.value.filter((s) => s.id !== id);
      clearSessionSegmentDrafts(id);
      if (selectedSessionId.value === id) {
        detailToken += 1;
        selectedSessionId.value = null;
        clearDetail();
      }
      useAppStore().pushToast("记录已删除", "info");
    } catch (e) {
      actionError.value = toAppError(e);
      useAppStore().pushToast(`删除记录失败：${actionError.value.message}`, "error");
      throw e;
    } finally {
      deleting.value = false;
      deletingSessionId.value = null;
    }
  }

  async function deleteSessionsBatch(
    items: Array<string | { id: string; expectedLastSeq?: string | null }>,
  ): Promise<{ deleted: number; failed: number }> {
    if (items.length === 0) return { deleted: 0, failed: 0 };
    deleting.value = true;
    actionError.value = null;
    let deleted = 0;
    let failed = 0;
    const deletedSet = new Set<string>();
    try {
      for (const item of items) {
        const id = typeof item === "string" ? item : item.id;
        const expectedLastSeq = typeof item === "string" ? null : (item.expectedLastSeq ?? null);
        deletingSessionId.value = id;
        try {
          await ipc().deleteSession({
            session_id: id,
            expected_last_seq: expectedLastSeq,
          });
          deletedSet.add(id);
          deleted += 1;
        } catch (e) {
          failed += 1;
          actionError.value = toAppError(e);
        }
      }
      if (deletedSet.size > 0) {
        sessions.value = sessions.value.filter((s) => !deletedSet.has(s.id));
        for (const id of deletedSet) clearSessionSegmentDrafts(id);
        if (selectedSessionId.value && deletedSet.has(selectedSessionId.value)) {
          detailToken += 1;
          selectedSessionId.value = null;
          clearDetail();
        }
      }
      if (failed === 0) {
        useAppStore().pushToast(`已删除 ${deleted} 条记录`, "info");
      } else {
        useAppStore().pushToast(`已删除 ${deleted} 条，${failed} 条删除失败`, "error");
      }
      return { deleted, failed };
    } finally {
      deleting.value = false;
      deletingSessionId.value = null;
    }
  }

  function clearActionError(): void {
    actionError.value = null;
  }

  return {
    sessions,
    searchQuery,
    listCursor,
    listLoaded,
    loadingList,
    listError,
    renaming,
    selectedSessionId,
    snapshotSession,
    segments,
    segmentSeq,
    segmentCursor,
    asOfSeq,
    detailLastSeq,
    loadingDetail,
    loadingOlderSegments,
    detailError,
    actionError,
    deleting,
    deletingSessionId,
    segmentDrafts,
    dirtySegmentDraftCount,
    revisions,
    revisionsSegmentId,
    revisionsLoading,
    revisionsError,
    editDraft: editor.draft,
    editSaving: editor.saving,
    loadSessions,
    loadMoreSessions,
    setSearchQuery,
    renameSession,
    selectSession,
    loadOlderSegments,
    loadAllSegmentsForSelected,
    editSegment,
    getSegmentDraft,
    setSegmentDraft,
    deleteSegmentDraft,
    saveEditFromLatest: editor.saveFromLatest,
    adoptLatestEdit: editor.adoptLatest,
    dismissEditConflict: editor.dismissConflict,
    selectRevision,
    openRevisions,
    closeRevisions,
    deleteSession,
    deleteSessionsBatch,
    clearActionError,
  };
});
