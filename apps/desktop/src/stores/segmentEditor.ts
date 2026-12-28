import { ref } from "vue";
import { ipc } from "@/services/ipc";
import type {
  EditConflict,
  EditSegmentOutcome,
  SegmentRow,
} from "@/types/protocol";

export interface SegmentConflict extends EditConflict {
  baseRev: number;
}

export interface SegmentDraft {
  sessionId: string;
  segment: SegmentRow;
  text: string;
  conflict: SegmentConflict | null;
}

export function newOpId(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return `op-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

export function createSegmentEditor(
  applyUpdated: (segment: SegmentRow, lastSeq: string) => void,
  currentToken: () => number = () => 0,
) {
  const draft = ref<SegmentDraft | null>(null);
  const saving = ref(false);
  let opSeq = 0;

  async function editSegment(
    sessionId: string,
    segment: SegmentRow,
    text: string,
    base?: { baseRev: number; expectedSelectionSeq: string },
  ): Promise<EditSegmentOutcome | null> {
    const token = currentToken();
    const op = ++opSeq;
    saving.value = true;
    try {
      const outcome = await ipc().editSegment({
        session_id: sessionId,
        segment_id: segment.segment_id,
        base_rev: base?.baseRev ?? segment.selected_rev,
        expected_selection_seq: base?.expectedSelectionSeq ?? segment.selection_seq,
        text,
        op_id: newOpId(),
      });
      if (token !== currentToken()) return null;
      if (outcome.outcome === "conflict") {
        draft.value = {
          sessionId,
          segment: { ...segment },
          text,
          conflict: {
            ...outcome.conflict,
            baseRev: base?.baseRev ?? segment.selected_rev,
          },
        };
      } else {
        applyUpdated(outcome.segment, outcome.last_seq);
        draft.value = null;
      }
      return outcome;
    } finally {
      if (op === opSeq) saving.value = false;
    }
  }

  async function saveFromLatest(): Promise<EditSegmentOutcome | null> {
    const current = draft.value;
    if (!current || !current.conflict) return null;
    const token = currentToken();
    const op = ++opSeq;
    saving.value = true;
    try {
      const outcome = await ipc().editSegment({
        session_id: current.sessionId,
        segment_id: current.segment.segment_id,
        base_rev: current.conflict.current_rev,
        expected_selection_seq: current.conflict.selection_seq,
        text: current.text,
        op_id: newOpId(),
      });
      if (token !== currentToken()) return null;
      if (outcome.outcome === "conflict") {
        draft.value = {
          ...current,
          conflict: {
            ...outcome.conflict,
            baseRev: current.conflict.current_rev,
          },
        };
      } else {
        applyUpdated(outcome.segment, outcome.last_seq);
        draft.value = null;
      }
      return outcome;
    } finally {
      if (op === opSeq) saving.value = false;
    }
  }

  function adoptLatest(): void {
    const current = draft.value;
    if (!current || !current.conflict) return;
    const conflict = current.conflict;
    const merged: SegmentRow = {
      ...current.segment,
      selected_rev: conflict.current_rev,
      selection_seq: conflict.selection_seq,
      text: conflict.current_text,
      revision_count: Math.max(current.segment.revision_count, conflict.current_rev),
    };
    applyUpdated(merged, conflict.selection_seq);
    draft.value = null;
  }

  function dismissConflict(): void {
    draft.value = null;
  }

  return {
    draft,
    saving,
    editSegment,
    saveFromLatest,
    adoptLatest,
    dismissConflict,
  };
}
