import { computed, ref } from "vue";
import { defineStore } from "pinia";
import { ipc } from "@/services/ipc";
import { makeAppError, summarizeError, toAppError } from "@/services/errors";
import { useAppStore } from "@/stores/app";
import { createSegmentEditor, newOpId } from "@/stores/segmentEditor";
import type {
  ActiveSessionInfo,
  AppError,
  AudioLevel,
  BootstrapPayload,
  DeviceChoice,
  EditSegmentOutcome,
  ExportFormat,
  ExportReceipt,
  OpReceipt,
  PartialCaption,
  PathGrant,
  Precision,
  ResumeSessionReq,
  SegmentRow,
  SessionMetrics,
  SessionRow,
  SessionState,
  SnapshotPage,
  StartSessionReq,
  StatusPayload,
  StoppedSummary,
  TimelineEntry,
  WireEvent,
} from "@/types/protocol";

type DurableEvent = Extract<WireEvent, { seq: string }>;
type NonDurableEvent = Exclude<WireEvent, DurableEvent>;

export interface StartSessionOptions {
  device: DeviceChoice;
  modelId: string;
  precision: Precision;
  asrThreads?: number;
  playbackSpeedX100?: number;
  title?: string | null;
}

export interface LiveEditingDraft {
  sessionId: string;
  segmentId: string;
  text: string;
  baseRev: number;
  expectedSelectionSeq: string;
}

export interface PendingOverwrite {
  kind: "session" | "unsaved";
  format: ExportFormat;
  grant: PathGrant;
  sessionId: string | null;
  expectedLastSeq: string | null;
  title: string;
  fileName: string;
}

function fileNameOf(path: string): string {
  return path.split(/[\\/]/).pop() || path;
}

export type ExportOutcome =
  | { status: "exported"; receipt: ExportReceipt }
  | { status: "needs_overwrite"; grant: PathGrant }
  | { status: "cancelled" };

const SNAPSHOT_LIMIT = 200;
const CHANGES_LIMIT = 200;
const MAX_GAP_PAGES = 20;
const EXPORT_EXTENSIONS: Record<ExportFormat, string> = {
  markdown: "md",
  txt: "txt",
  json: "json",
  srt: "srt",
};

function hasSeq(ev: WireEvent): ev is DurableEvent {
  return "seq" in ev;
}

function compareSegments(a: SegmentRow, b: SegmentRow): number {
  if (a.start_ms !== b.start_ms) return a.start_ms - b.start_ms;
  const ca = BigInt(a.created_seq);
  const cb = BigInt(b.created_seq);
  if (ca !== cb) return ca < cb ? -1 : 1;
  return a.segment_id.localeCompare(b.segment_id);
}

function compareDurable(a: DurableEvent, b: DurableEvent): number {
  const sa = BigInt(a.seq);
  const sb = BigInt(b.seq);
  if (sa === sb) return 0;
  return sa < sb ? -1 : 1;
}

function safeFileTitle(title: string | null | undefined): string {
  const cleaned = (title ?? "").replace(/[\\/:*?"<>|]/g, " ").trim();
  return cleaned.length > 0 ? cleaned : "转写文本";
}

export const useSessionStore = defineStore("session", () => {
  const sessionId = ref<string | null>(null);
  const active = ref<ActiveSessionInfo | null>(null);
  const state = ref<SessionState>("idle");
  const session = ref<SessionRow | null>(null);
  const segments = ref<SegmentRow[]>([]);
  const segmentSeq = ref<Record<string, bigint>>({});
  const timeline = ref<TimelineEntry[]>([]);
  const partial = ref<PartialCaption | null>(null);
  const level = ref<AudioLevel | null>(null);
  const metrics = ref<SessionMetrics | null>(null);
  const lastSeq = ref<bigint>(0n);
  const nextCursor = ref<string | null>(null);
  const historyHighWater = ref<bigint | null>(null);
  const savedCount = ref(0);
  const gapCount = ref(0);
  const unsavedCount = ref(0);
  const saveError = ref<AppError | null>(null);
  const lastError = ref<AppError | null>(null);
  const stoppedSummary = ref<StoppedSummary | null>(null);
  const subscriptionId = ref<string | null>(null);
  const attaching = ref(false);
  const currentGeneration = ref<number | null>(null);
  const loadingOlder = ref(false);
  const syncing = ref(false);
  const resyncing = ref(false);
  const retryingSave = ref(false);
  const saveStatusRefreshing = ref(false);
  const discarding = ref(false);
  const exporting = ref(false);
  const pendingOverwrite = ref<PendingOverwrite | null>(null);
  const exportFailure = ref<PendingOverwrite | null>(null);
  const exportFailureError = ref<AppError | null>(null);
  const retrySaveNotice = ref<string | null>(null);
  const snapshotSyncPending = ref(false);
  const editingDraft = ref<LiveEditingDraft | null>(null);
  const editError = ref<string | null>(null);

  let attachToken = 0;
  let buffering = false;
  let buffer: WireEvent[] = [];
  let pendingDurable: DurableEvent[] = [];
  let syncRunning = false;
  let resyncInFlight: Promise<void> | null = null;
  let resyncQueued = false;
  let dataEpoch = 0;
  let statusEpoch = 0;
  let unsavedVersion = 0;
  let lastRecoveryVersion = 0;
  let attachStartUnsavedVersion = 0;
  let replayingBuffered = false;
  let stateVersion = 0;
  let stateEventVersion = 0;
  let committedSegments = new Set<string>();
  let clearedPartials = new Map<string, number>();
  let pendingAck: PartialCaption | null = null;
  let ackScheduled = false;

  const editor = createSegmentEditor((segment, seq) => applyEditedSegment(segment, seq));

  const editedSelectionSeq = ref(0n);
  const lastAppliedSeq = computed(() =>
    (editedSelectionSeq.value > lastSeq.value ? editedSelectionSeq.value : lastSeq.value).toString(),
  );
  const isLive = computed(() => state.value === "live");
  const isPaused = computed(() => state.value === "paused");
  const hasDirtyEditDraft = computed(() => {
    const draft = editingDraft.value;
    if (!draft) return false;
    const segment =
      draft.sessionId === sessionId.value
        ? segments.value.find((item) => item.segment_id === draft.segmentId)
        : undefined;
    if (!segment) return true;
    return draft.text !== segment.text;
  });

  function resetSessionData(): void {
    active.value = null;
    state.value = "idle";
    session.value = null;
    segments.value = [];
    segmentSeq.value = {};
    timeline.value = [];
    partial.value = null;
    level.value = null;
    metrics.value = null;
    lastSeq.value = 0n;
    nextCursor.value = null;
    historyHighWater.value = null;
    savedCount.value = 0;
    gapCount.value = 0;
    lastError.value = null;
    stoppedSummary.value = null;
    currentGeneration.value = null;
    pendingOverwrite.value = null;
    exportFailure.value = null;
    exportFailureError.value = null;
    retrySaveNotice.value = null;
    snapshotSyncPending.value = false;
    resyncQueued = false;
    stateVersion = 0;
    stateEventVersion = 0;
    editedSelectionSeq.value = 0n;
    committedSegments = new Set();
    clearedPartials = new Map();
    pendingAck = null;
    ackScheduled = false;
    buffer = [];
    pendingDurable = [];
    editor.dismissConflict();
  }

  function applySnapshotReplace(page: SnapshotPage): boolean {
    const snapshotSeq = BigInt(page.last_seq);
    if (session.value?.id === page.session.id && snapshotSeq < lastSeq.value) {
      if (page.session.id === sessionId.value) snapshotSyncPending.value = false;
      return false;
    }
    if (page.session.id === sessionId.value) {
      snapshotSyncPending.value = false;
    }
    dataEpoch += 1;
    segments.value = [...page.segments].sort(compareSegments);
    const seqMap: Record<string, bigint> = {};
    for (const seg of segments.value) seqMap[seg.segment_id] = snapshotSeq;
    segmentSeq.value = seqMap;
    timeline.value = [...page.timeline];
    nextCursor.value = page.next_cursor;
    lastSeq.value = snapshotSeq;
    editedSelectionSeq.value = 0n;
    historyHighWater.value = snapshotSeq;
    session.value = page.session;
    savedCount.value = page.session.segment_count;
    gapCount.value = page.session.gap_count;
    committedSegments = new Set(segments.value.map((s) => s.segment_id));
    partial.value = null;
    return true;
  }

  function mergeOlderSnapshot(page: SnapshotPage): void {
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
    nextCursor.value = page.next_cursor;
  }

  function applySegment(segment: SegmentRow, seq: bigint): void {
    const index = segments.value.findIndex((s) => s.segment_id === segment.segment_id);
    const copy = [...segments.value];
    if (index >= 0) copy[index] = { ...segment };
    else copy.push({ ...segment });
    copy.sort(compareSegments);
    segments.value = copy;
    const previous = segmentSeq.value[segment.segment_id];
    segmentSeq.value = {
      ...segmentSeq.value,
      [segment.segment_id]: previous !== undefined && previous > seq ? previous : seq,
    };
  }

  function applyEditedSegment(segment: SegmentRow, lastSeqStr: string): void {
    const seq = BigInt(lastSeqStr);
    applySegment(segment, seq);
    const selectionSeq = BigInt(segment.selection_seq);
    const exportSeq = selectionSeq > seq ? selectionSeq : seq;
    if (exportSeq > editedSelectionSeq.value) {
      editedSelectionSeq.value = exportSeq;
    }
  }

  function acceptPartial(incoming: PartialCaption): void {
    if (incoming.session_id !== sessionId.value) return;
    if (currentGeneration.value !== null && incoming.generation < currentGeneration.value) return;
    if (active.value && incoming.generation < active.value.generation) return;
    if (committedSegments.has(incoming.segment_id)) return;
    const cleared = clearedPartials.get(incoming.segment_id);
    if (cleared !== undefined && incoming.generation <= cleared) return;
    const current = partial.value;
    if (current) {
      if (incoming.generation < current.generation) return;
      if (incoming.generation === current.generation && incoming.update <= current.update) return;
    }
    if (currentGeneration.value === null || incoming.generation > currentGeneration.value) {
      currentGeneration.value = incoming.generation;
    }
    const caption: PartialCaption = {
      session_id: incoming.session_id,
      epoch: incoming.epoch,
      generation: incoming.generation,
      segment_id: incoming.segment_id,
      update: incoming.update,
      start_ms: incoming.start_ms,
      text: incoming.text,
    };
    partial.value = caption;
    scheduleRenderAck(caption);
  }

  function scheduleRenderAck(caption: PartialCaption): void {
    pendingAck = caption;
    if (ackScheduled) return;
    ackScheduled = true;
    const flush = () => {
      ackScheduled = false;
      const latest = pendingAck;
      pendingAck = null;
      if (!latest || latest.session_id !== sessionId.value) return;
      void ipc()
        .ackRender({
          session_id: latest.session_id,
          generation: latest.generation,
          segment_id: latest.segment_id,
          update: latest.update,
        })
        .catch(() => {
          // Rendering back-pressure ack is best-effort; a dropped frame is superseded by the next partial.
        });
    };
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(flush);
    else setTimeout(flush, 16);
  }

  function applyDurable(ev: DurableEvent): void {
    const seq = BigInt(ev.seq);
    switch (ev.type) {
      case "committed": {
        const existed = segments.value.some((s) => s.segment_id === ev.segment.segment_id);
        applySegment(ev.segment, seq);
        committedSegments.add(ev.segment.segment_id);
        clearedPartials.delete(ev.segment.segment_id);
        if (partial.value && partial.value.segment_id === ev.segment.segment_id) {
          partial.value = null;
        }
        if (!existed) savedCount.value += 1;
        break;
      }
      case "revision": {
        const change = ev.change;
        const index = segments.value.findIndex((s) => s.segment_id === change.segment_id);
        if (index < 0) break;
        const current = segments.value[index];
        const updated: SegmentRow = {
          ...current,
          text: change.text,
          selected_rev: change.selected_rev,
          selection_seq: change.selection_seq,
          revision_count: Math.max(current.revision_count, change.rev),
        };
        const copy = [...segments.value];
        copy[index] = updated;
        segments.value = copy;
        segmentSeq.value = { ...segmentSeq.value, [change.segment_id]: seq };
        break;
      }
      case "session_changed": {
        session.value = ev.session;
        savedCount.value = ev.session.segment_count;
        gapCount.value = ev.session.gap_count;
        break;
      }
      case "timeline": {
        const entry = ev.entry;
        if (!timeline.value.some((t) => t.seq === entry.seq)) {
          timeline.value = [...timeline.value, entry];
        }
        break;
      }
      case "gap": {
        gapCount.value += 1;
        if (!timeline.value.some((t) => t.seq === ev.seq)) {
          const entry: TimelineEntry = {
            session_id: ev.session_id,
            seq: ev.seq,
            kind: "gap",
            epoch: ev.epoch,
            segment_id: null,
            rev: null,
            start_ms: ev.gap.start_ms,
            end_ms: ev.gap.end_ms,
            reason: ev.gap.reason,
          };
          timeline.value = [...timeline.value, entry];
        }
        break;
      }
    }
  }

  function applyStateEvent(ev: Extract<WireEvent, { type: "state" }>): void {
    if (ev.version < stateVersion) return;
    stateVersion = ev.version;
    statusEpoch += 1;
    stateEventVersion += 1;
    const isCurrentSession =
      ev.session_id === null || sessionId.value === null || ev.session_id === sessionId.value;
    if (!isCurrentSession) return;
    state.value = ev.state;
    if (ev.generation !== null) {
      if (currentGeneration.value === null || ev.generation >= currentGeneration.value) {
        currentGeneration.value = ev.generation;
      }
      if (active.value && ev.session_id === sessionId.value) {
        active.value = { ...active.value, generation: ev.generation, state: ev.state };
      }
    } else if (active.value && ev.session_id === sessionId.value) {
      active.value = { ...active.value, state: ev.state };
    }
    if (ev.device_name && active.value && ev.session_id === sessionId.value) {
      active.value = { ...active.value, device_name: ev.device_name };
    }
    if (ev.state === "idle") {
      active.value = null;
      partial.value = null;
      level.value = null;
    }
  }

  function handleStopped(summary: StoppedSummary): void {
    statusEpoch += 1;
    if (sessionId.value !== null && summary.session_id !== sessionId.value) return;
    stateEventVersion += 1;
    const recoveredAfterAttach = lastRecoveryVersion > attachStartUnsavedVersion;
    const finalSeq = BigInt(summary.last_seq);
    if (recoveredAfterAttach && lastSeq.value > finalSeq) {
      if (stoppedSummary.value && stoppedSummary.value.session_id === summary.session_id) {
        stoppedSummary.value = {
          ...stoppedSummary.value,
          unsaved_count: unsavedCount.value,
        };
      } else {
        stoppedSummary.value = {
          ...summary,
          last_seq: lastSeq.value.toString(),
          saved_count: savedCount.value,
          gap_count: gapCount.value,
          unsaved_count: unsavedCount.value,
        };
      }
      void syncUnsavedCount();
    } else {
      stoppedSummary.value = recoveredAfterAttach
        ? { ...summary, unsaved_count: unsavedCount.value }
        : summary;
      savedCount.value = summary.saved_count;
      gapCount.value = summary.gap_count;
      if (recoveredAfterAttach) {
        void syncUnsavedCount();
      } else {
        unsavedVersion += 1;
        unsavedCount.value = summary.unsaved_count;
      }
      if (finalSeq > lastSeq.value) lastSeq.value = finalSeq;
      if (session.value) {
        session.value = {
          ...session.value,
          last_seq: summary.last_seq,
          segment_count: summary.saved_count,
          gap_count: summary.gap_count,
        };
      }
    }
    active.value = null;
    state.value = "idle";
    partial.value = null;
    level.value = null;
    if (summary.end_reason === "silence_timeout") {
      useAppStore().pushToast(
        summary.saved_count > 0
          ? `长时间未检测到声音，已自动停止录音（已保存 ${summary.saved_count} 段）`
          : "长时间未检测到声音，已自动停止录音",
        "info",
        6000,
      );
    }
    void unsubscribeQuietly();
  }

  function handleNonDurable(ev: NonDurableEvent): void {
    switch (ev.type) {
      case "partial": {
        acceptPartial({
          session_id: ev.session_id,
          epoch: ev.epoch,
          generation: ev.generation,
          segment_id: ev.segment_id,
          update: ev.update,
          start_ms: ev.start_ms,
          text: ev.text,
        });
        break;
      }
      case "partial_cleared": {
        if (ev.session_id !== sessionId.value) break;
        const previous = clearedPartials.get(ev.segment_id);
        if (previous === undefined || ev.generation > previous) {
          clearedPartials.set(ev.segment_id, ev.generation);
        }
        if (
          partial.value &&
          partial.value.segment_id === ev.segment_id &&
          partial.value.generation <= ev.generation
        ) {
          partial.value = null;
        }
        break;
      }
      case "state": {
        applyStateEvent(ev);
        break;
      }
      case "stopped": {
        handleStopped(ev.summary);
        break;
      }
      case "meter": {
        if (ev.session_id !== sessionId.value) break;
        if (currentGeneration.value !== null && ev.generation < currentGeneration.value) break;
        level.value = ev.level;
        break;
      }
      case "metrics": {
        if (ev.session_id !== sessionId.value) break;
        if (currentGeneration.value !== null && ev.generation < currentGeneration.value) break;
        metrics.value = ev.metrics;
        savedCount.value = ev.metrics.saved_segments;
        gapCount.value = ev.metrics.gap_count;
        if (!replayingBuffered || lastRecoveryVersion <= attachStartUnsavedVersion) {
          unsavedVersion += 1;
          unsavedCount.value = ev.metrics.unsaved_segments;
          if (ev.metrics.unsaved_segments === 0) saveError.value = null;
        }
        break;
      }
      case "session_deleted": {
        if (ev.session_id === sessionId.value) {
          void detach();
        }
        break;
      }
      case "error": {
        if (ev.session_id !== null && sessionId.value !== null && ev.session_id !== sessionId.value) break;
        if (
          ev.generation !== null &&
          currentGeneration.value !== null &&
          ev.generation < currentGeneration.value
        ) {
          break;
        }
        lastError.value = ev.error;
        if (ev.error.stage === "storage") {
          saveError.value = ev.error;
          void refreshStatus();
        }
        break;
      }
      case "resync_required": {
        if (ev.session_id !== null && sessionId.value !== null && ev.session_id !== sessionId.value) break;
        void resync();
        break;
      }
    }
  }

  function ingest(ev: WireEvent): void {
    if (buffering) {
      buffer.push(ev);
      return;
    }
    if (hasSeq(ev)) {
      pendingDurable.push(ev);
      void drainDurable();
    } else {
      handleNonDurable(ev);
    }
  }

  async function fillChangesUntilContiguous(targetSeq: bigint): Promise<boolean> {
    const id = sessionId.value;
    if (!id) return false;
    const epoch = dataEpoch;
    for (let page = 0; page < MAX_GAP_PAGES; page += 1) {
      const changes = await ipc().getChanges({
        session_id: id,
        after_seq: lastSeq.value.toString(),
        limit: CHANGES_LIMIT,
      });
      if (epoch !== dataEpoch || id !== sessionId.value) return true;
      let progressed = false;
      for (const change of changes) {
        if (!hasSeq(change)) continue;
        const seq = BigInt(change.seq);
        if (seq <= lastSeq.value) continue;
        if (seq === lastSeq.value + 1n) {
          applyDurable(change);
          lastSeq.value = seq;
          progressed = true;
          if (seq >= targetSeq) return true;
        } else {
          break;
        }
      }
      if (!progressed) return false;
    }
    return lastSeq.value >= targetSeq;
  }

  async function drainDurable(): Promise<void> {
    if (syncRunning) return;
    syncRunning = true;
    syncing.value = true;
    let needResync = false;
    try {
      while (pendingDurable.length > 0) {
        pendingDurable.sort(compareDurable);
        const ev = pendingDurable[0];
        const seq = BigInt(ev.seq);
        if (seq <= lastSeq.value) {
          pendingDurable.shift();
          continue;
        }
        if (seq === lastSeq.value + 1n) {
          pendingDurable.shift();
          applyDurable(ev);
          lastSeq.value = seq;
          continue;
        }
        const filled = await fillChangesUntilContiguous(seq);
        if (!filled) {
          needResync = true;
          break;
        }
      }
    } finally {
      syncRunning = false;
      syncing.value = false;
    }
    if (needResync) {
      await resync();
    }
  }

  function maybeRestoreStoppedSummary(id: string, unsaved: number): void {
    if (
      state.value === "idle" &&
      !stoppedSummary.value &&
      session.value?.id === id &&
      session.value.segment_count > 0 &&
      unsaved === 0 &&
      (session.value.status === "completed" || session.value.status === "error")
    ) {
      stoppedSummary.value = {
        session_id: id,
        generation: currentGeneration.value ?? 0,
        last_seq: session.value.last_seq,
        saved_count: session.value.segment_count,
        gap_count: session.value.gap_count,
        gap_ms: 0,
        unsaved_count: unsaved,
      };
    }
  }

  async function resync(): Promise<void> {
    const id = sessionId.value;
    if (!id) return;
    if (resyncInFlight) {
      resyncQueued = true;
      return resyncInFlight;
    }
    const token = attachToken;
    resyncing.value = true;
    const run = (async () => {
      do {
        resyncQueued = false;
        buffering = true;
        buffer = [];
        pendingDurable = [];
        let snapshotFailed = false;
        try {
          const page = await ipc().getSnapshot({ session_id: id, limit: SNAPSHOT_LIMIT });
          if (token !== attachToken || sessionId.value !== id) return;
          applySnapshotReplace(page);
        } catch (e) {
          snapshotFailed = true;
          if (token === attachToken) lastError.value = toAppError(e);
        }
        buffering = false;
        const buffered = buffer;
        buffer = [];
        if (snapshotFailed) {
          for (const ev of buffered) {
            if (ev.type === "stopped" || ev.type === "state") ingest(ev);
          }
        } else {
          replayingBuffered = true;
          try {
            for (const ev of buffered) ingest(ev);
          } finally {
            replayingBuffered = false;
          }
        }
        if (token === attachToken && sessionId.value === id) {
          let status = await refreshStatus(true);
          if (token === attachToken && sessionId.value === id && status === null) {
            status = await refreshStatus(true);
          }
          if (
            token === attachToken &&
            status &&
            (!status.active || status.active.session_id !== id)
          ) {
            await unsubscribeQuietly();
            if (token === attachToken && sessionId.value === id) {
              state.value = "idle";
              active.value = null;
              stateEventVersion += 1;
              maybeRestoreStoppedSummary(id, status.unsaved_count);
            }
          }
        }
      } while (resyncQueued && token === attachToken && sessionId.value === id);
    })();
    resyncInFlight = run;
    try {
      await run;
    } finally {
      if (resyncInFlight === run) {
        resyncInFlight = null;
        resyncing.value = false;
        const shouldRerun = resyncQueued && token === attachToken && sessionId.value === id;
        resyncQueued = false;
        if (shouldRerun) void resync();
      }
    }
  }

  async function unsubscribeQuietly(): Promise<void> {
    const sub = subscriptionId.value;
    subscriptionId.value = null;
    if (!sub) return;
    try {
      await ipc().unsubscribe({ subscription_id: sub });
    } catch {
      // The backend may already have dropped the channel (stop/delete); nothing to recover.
    }
  }

  async function detach(): Promise<void> {
    attachToken += 1;
    attaching.value = false;
    buffering = false;
    buffer = [];
    pendingDurable = [];
    await unsubscribeQuietly();
    sessionId.value = null;
    resetSessionData();
  }

  async function attach(
    id: string,
    initial?: { active?: ActiveSessionInfo | null; state?: SessionState; generation?: number | null },
  ): Promise<void> {
    const token = ++attachToken;
    statusEpoch += 1;
    attachStartUnsavedVersion = unsavedVersion;
    attaching.value = true;
    try {
      await unsubscribeQuietly();
      if (token !== attachToken) return;
      resetSessionData();
      sessionId.value = id;
      if (initial?.active) {
        active.value = initial.active;
        currentGeneration.value = initial.active.generation;
        state.value = initial.state ?? initial.active.state;
      } else {
        if (initial?.state) state.value = initial.state;
        if (initial?.generation !== undefined && initial.generation !== null) {
          currentGeneration.value = initial.generation;
        }
      }
      buffering = true;
      buffer = [];
      const app = useAppStore();
      try {
        const ack = await ipc().subscribe(
          { client_id: app.clientId, session_id: id },
          (ev) => {
            if (token !== attachToken) return;
            ingest(ev);
          },
        );
        if (token !== attachToken) {
          void ipc().unsubscribe({ subscription_id: ack.subscription_id }).catch(() => {});
          return;
        }
        subscriptionId.value = ack.subscription_id;
        if (ack.state === "idle" || (ack.active && ack.active.session_id !== id)) {
          await unsubscribeQuietly();
          if (token !== attachToken) return;
          buffering = false;
          buffer = [];
          sessionId.value = null;
          resetSessionData();
          return;
        }
        state.value = ack.state;
        if (ack.active) {
          active.value = ack.active;
          currentGeneration.value = ack.active.generation;
          if (ack.state === "error" && ack.active.unsaved_count > unsavedCount.value) {
            unsavedVersion += 1;
            unsavedCount.value = ack.active.unsaved_count;
          }
        } else {
          active.value = null;
        }
        // A brand-new session in `loading` with `last_seq === "0"` has not yet
        // written its SQLite `sessions` row (that happens after model warmup &
        // device open). Skip or tolerate `not_found` so live events flow in from seq=1.
        const needsSnapshot =
          BigInt(ack.last_seq) > 0n || (ack.state !== "loading" && ack.state !== "error");
        if (needsSnapshot) {
          try {
            const page = await ipc().getSnapshot({ session_id: id, limit: SNAPSHOT_LIMIT });
            if (token !== attachToken) return;
            applySnapshotReplace(page);
          } catch (snapshotErr) {
            const parsed = toAppError(snapshotErr);
            const tolerable =
              parsed.code === "not_found" &&
              (ack.state === "loading" ||
                ack.state === "error" ||
                state.value === "loading" ||
                state.value === "error") &&
              BigInt(ack.last_seq) === 0n;
            if (!tolerable) {
              throw snapshotErr;
            }
            lastSeq.value = 0n;
          }
        } else {
          lastSeq.value = 0n;
        }
        if (ack.current_partial) acceptPartial(ack.current_partial);
        buffering = false;
        const buffered = buffer;
        buffer = [];
        replayingBuffered = true;
        try {
          for (const ev of buffered) ingest(ev);
        } finally {
          replayingBuffered = false;
        }
      } catch (e) {
        if (token === attachToken) {
          buffering = false;
          buffer = [];
          await unsubscribeQuietly();
          if (token === attachToken) {
            sessionId.value = null;
            resetSessionData();
            lastError.value = toAppError(e);
          }
        }
        throw e;
      }
    } finally {
      if (token === attachToken) attaching.value = false;
    }
  }

  async function hydrate(bootstrap: BootstrapPayload): Promise<void> {
    if (bootstrap.active) {
      await attach(bootstrap.active.session_id, {
        active: bootstrap.active,
        state: bootstrap.state,
      });
      return;
    }
    if (sessionId.value === null) {
      state.value = bootstrap.state;
      await refreshStatus(true);
    }
  }

  async function loadOlderHistory(): Promise<boolean> {
    const id = sessionId.value;
    const cursor = nextCursor.value;
    if (!id || !cursor || loadingOlder.value) return false;
    loadingOlder.value = true;
    try {
      const asOf = historyHighWater.value ?? lastSeq.value;
      const page = await ipc().getSnapshot({
        session_id: id,
        before_cursor: cursor,
        limit: SNAPSHOT_LIMIT,
        as_of_seq: asOf.toString(),
      });
      if (id !== sessionId.value) return false;
      mergeOlderSnapshot(page);
      return true;
    } catch (e) {
      lastError.value = toAppError(e);
      throw e;
    } finally {
      loadingOlder.value = false;
    }
  }

  function applyGlobalUnsaved(count: number, version?: number): void {
    if (version === undefined || version === unsavedVersion) {
      unsavedCount.value = count;
      if (count === 0) saveError.value = null;
      if (stoppedSummary.value && sessionId.value === stoppedSummary.value.session_id) {
        stoppedSummary.value = {
          ...stoppedSummary.value,
          unsaved_count: count,
        };
      }
    }
  }

  function applyStatus(status: StatusPayload, unsavedVer?: number): void {
    applyGlobalUnsaved(status.unsaved_count, unsavedVer);
    const id = sessionId.value;
    if (!id) return;
    if (status.active && status.active.session_id !== id) return;
    state.value = status.state;
    active.value = status.active;
    if (status.active) currentGeneration.value = status.active.generation;
    if (status.current_partial) acceptPartial(status.current_partial);
    if (status.state !== "live" && status.current_partial === null) partial.value = null;
    if (status.metrics) {
      metrics.value = status.metrics;
      savedCount.value = status.metrics.saved_segments;
      gapCount.value = status.metrics.gap_count;
    }
    if (stoppedSummary.value) {
      const nextSaved = status.metrics?.saved_segments ?? stoppedSummary.value.saved_count;
      const nextGap = status.metrics?.gap_count ?? stoppedSummary.value.gap_count;
      stoppedSummary.value = {
        ...stoppedSummary.value,
        saved_count: nextSaved,
        gap_count: nextGap,
        unsaved_count: unsavedCount.value,
      };
      if (session.value) {
        session.value = {
          ...session.value,
          segment_count: nextSaved,
          gap_count: nextGap,
        };
      }
    }
  }

  async function refreshStatus(quiet = false): Promise<StatusPayload | null> {
    const id = sessionId.value;
    const epoch = ++statusEpoch;
    const unsavedVer = ++unsavedVersion;
    try {
      const status = await ipc().getStatus();
      if (unsavedVer === unsavedVersion) {
        unsavedCount.value = status.unsaved_count;
        if (status.unsaved_count === 0) saveError.value = null;
      }
      if (epoch !== statusEpoch) return null;
      if (sessionId.value !== id) return null;
      applyStatus(status, unsavedVer);
      return status;
    } catch (e) {
      if (!quiet) lastError.value = toAppError(e);
      return null;
    }
  }

  async function syncUnsavedCount(): Promise<void> {
    const unsavedVer = ++unsavedVersion;
    try {
      const status = await ipc().getStatus();
      if (unsavedVer !== unsavedVersion) return;
      unsavedCount.value = status.unsaved_count;
      if (status.unsaved_count === 0) saveError.value = null;
      if (stoppedSummary.value) {
        stoppedSummary.value = {
          ...stoppedSummary.value,
          unsaved_count: status.unsaved_count,
        };
      }
    } catch {
      // Advisory refresh; keep the last known count.
    }
  }

  function getStatusEpoch(): number {
    return statusEpoch;
  }

  function captureUnsavedVersion(): number {
    return ++unsavedVersion;
  }

  async function startSession(options: StartSessionOptions): Promise<OpReceipt> {
    const app = useAppStore();
    if (!app.clientId) {
      throw makeAppError("invalid_state", "session", "应用尚未初始化，无法开始转写");
    }
    const req: StartSessionReq = {
      client_id: app.clientId,
      request_id: newOpId(),
      device: options.device,
      model_id: options.modelId,
      precision: options.precision,
      asr_threads: options.asrThreads,
      playback_speed_x100: options.playbackSpeedX100 ?? 100,
      title: options.title ?? null,
    };
    const receipt = await ipc().startSession(req);
    await attach(receipt.session_id, {
      state: receipt.state,
      generation: receipt.generation,
    });
    return receipt;
  }

  function requireOpContext(): { clientId: string; sessionId: string; generation: number } {
    const app = useAppStore();
    const id = sessionId.value;
    const gen = active.value?.generation ?? currentGeneration.value;
    if (!app.clientId || !id || gen === null) {
      throw makeAppError("invalid_state", "session", "当前没有可操作的转写会话");
    }
    return { clientId: app.clientId, sessionId: id, generation: gen };
  }

  function applyOpReceipt(
    receipt: OpReceipt,
    beforeSessionId: string,
    beforeStateEventVersion: number,
  ): void {
    if (sessionId.value !== beforeSessionId || stateEventVersion !== beforeStateEventVersion) {
      return;
    }
    statusEpoch += 1;
    state.value = receipt.state;
    stateEventVersion += 1;
  }

  async function pauseSession(): Promise<OpReceipt> {
    const ctx = requireOpContext();
    const beforeStateEventVersion = stateEventVersion;
    const receipt = await ipc().pauseSession({
      client_id: ctx.clientId,
      request_id: newOpId(),
      session_id: ctx.sessionId,
      generation: ctx.generation,
    });
    applyOpReceipt(receipt, ctx.sessionId, beforeStateEventVersion);
    return receipt;
  }

  async function resumeSession(device?: DeviceChoice | null): Promise<OpReceipt> {
    const ctx = requireOpContext();
    const beforeStateEventVersion = stateEventVersion;
    const req: ResumeSessionReq = {
      client_id: ctx.clientId,
      request_id: newOpId(),
      session_id: ctx.sessionId,
      generation: ctx.generation,
      device: device ?? null,
    };
    const receipt = await ipc().resumeSession(req);
    applyOpReceipt(receipt, ctx.sessionId, beforeStateEventVersion);
    return receipt;
  }

  async function stopSession(): Promise<OpReceipt> {
    const ctx = requireOpContext();
    const beforeStateEventVersion = stateEventVersion;
    const receipt = await ipc().stopSession({
      client_id: ctx.clientId,
      request_id: newOpId(),
      session_id: ctx.sessionId,
      generation: ctx.generation,
    });
    applyOpReceipt(receipt, ctx.sessionId, beforeStateEventVersion);
    return receipt;
  }

  async function retrySave(): Promise<void> {
    retryingSave.value = true;
    retrySaveNotice.value = null;
    const before = unsavedCount.value;
    const targetId = sessionId.value;
    const token = attachToken;
    const isCurrent = (): boolean =>
      Boolean(targetId && token === attachToken && sessionId.value === targetId);
    try {
      await ipc().retrySave();
      unsavedVersion += 1;
      lastRecoveryVersion = unsavedVersion;
      saveError.value = null;
      let status = await refreshStatus(true);
      if (!status) {
        status = await refreshStatus(true);
      }
      if (!isCurrent()) return;
      let snapshotSynced = true;
      try {
        const page = await ipc().getSnapshot({
          session_id: targetId!,
          limit: SNAPSHOT_LIMIT,
        });
        if (token === attachToken && page.session.id === sessionId.value) {
          const applied = applySnapshotReplace(page);
          if (applied) {
            const nextUnsaved = status?.unsaved_count ?? unsavedCount.value;
            if (stoppedSummary.value && stoppedSummary.value.session_id === page.session.id) {
              stoppedSummary.value = {
                ...stoppedSummary.value,
                last_seq: page.last_seq,
                saved_count: page.session.segment_count,
                gap_count: page.session.gap_count,
                unsaved_count: nextUnsaved,
              };
            } else {
              maybeRestoreStoppedSummary(page.session.id, nextUnsaved);
            }
          }
        }
      } catch {
        snapshotSynced = false;
        if (isCurrent()) snapshotSyncPending.value = true;
      }
      if (!isCurrent()) return;
      if (!status) {
        saveError.value = null;
        retrySaveNotice.value = "暂时无法确认保存结果";
        return;
      }
      if (!snapshotSynced) {
        retrySaveNotice.value = "已保存，但界面尚未同步最新文字，请重试刷新后再导出";
        return;
      }
      if (status.unsaved_count === 0) {
        useAppStore().pushToast(`转写文字已保存，共 ${savedCount.value} 段`, "success");
        return;
      }
      const added = Math.max(0, before - status.unsaved_count);
      retrySaveNotice.value =
        added > 0
          ? `已补存 ${added} 段，仍有 ${status.unsaved_count} 段未保存`
          : `仍有 ${status.unsaved_count} 段未保存`;
    } catch (e) {
      const err = toAppError(e);
      if (isCurrent()) {
        saveError.value = err;
        useAppStore().pushToast(`重试保存失败：${summarizeError(err).title}`, "error");
      }
    } finally {
      retryingSave.value = false;
    }
  }

  async function refreshSaveStatus(): Promise<void> {
    const targetId = sessionId.value;
    const token = attachToken;
    const isCurrent = (): boolean =>
      Boolean(targetId && token === attachToken && sessionId.value === targetId);
    saveStatusRefreshing.value = true;
    try {
      const status = await refreshStatus(true);
      if (!isCurrent()) return;
      if (!status) {
        saveError.value = null;
        retrySaveNotice.value = "暂时无法确认保存结果";
        return;
      }
      saveError.value = null;
      if (snapshotSyncPending.value && targetId) {
        try {
          const page = await ipc().getSnapshot({
            session_id: targetId,
            limit: SNAPSHOT_LIMIT,
          });
          if (!isCurrent()) return;
          if (page.session.id === sessionId.value) {
            const applied = applySnapshotReplace(page);
            if (applied) {
              if (stoppedSummary.value && stoppedSummary.value.session_id === page.session.id) {
                stoppedSummary.value = {
                  ...stoppedSummary.value,
                  last_seq: page.last_seq,
                  saved_count: page.session.segment_count,
                  gap_count: page.session.gap_count,
                  unsaved_count: status.unsaved_count,
                };
              } else {
                maybeRestoreStoppedSummary(page.session.id, status.unsaved_count);
              }
            }
          }
        } catch {
          if (isCurrent()) {
            retrySaveNotice.value = "已保存，但界面尚未同步最新文字，请重试刷新后再导出";
          }
          return;
        }
      }
      if (status.unsaved_count === 0) {
        retrySaveNotice.value = null;
        if (isCurrent()) {
          useAppStore().pushToast(`转写文字已保存，共 ${savedCount.value} 段`, "success");
        }
        return;
      }
      retrySaveNotice.value = `仍有 ${status.unsaved_count} 段未保存`;
    } finally {
      saveStatusRefreshing.value = false;
    }
  }

  async function discardUnsaved(): Promise<void> {
    discarding.value = true;
    try {
      await ipc().discardUnsaved();
      unsavedVersion += 1;
      lastRecoveryVersion = unsavedVersion;
      unsavedCount.value = 0;
      saveError.value = null;
      retrySaveNotice.value = null;
      snapshotSyncPending.value = false;
      if (metrics.value) {
        metrics.value = { ...metrics.value, unsaved_segments: 0 };
      }
      if (stoppedSummary.value) {
        stoppedSummary.value = {
          ...stoppedSummary.value,
          saved_count: savedCount.value,
          unsaved_count: 0,
        };
      }
      useAppStore().pushToast("已放弃未保存内容", "info");
    } catch (e) {
      const err = toAppError(e);
      saveError.value = err;
      useAppStore().pushToast(`放弃未保存内容失败：${err.message}`, "error");
    } finally {
      discarding.value = false;
    }
  }

  async function exportUnsaved(options?: {
    preserveFailure?: PendingOverwrite;
  }): Promise<ExportOutcome> {
    const previousFailure = options?.preserveFailure ?? null;
    exporting.value = true;
    if (!previousFailure) {
      exportFailure.value = null;
      exportFailureError.value = null;
    }
    let grant: PathGrant | null = null;
    try {
      try {
        grant = await ipc().pickExportTarget({ format: "txt", default_name: "未保存转写.txt" });
      } catch (e) {
        const err = toAppError(e);
        if (err.code === "cancelled") {
          exportFailure.value = null;
          exportFailureError.value = null;
          return { status: "cancelled" };
        }
        if (previousFailure) {
          exportFailure.value = previousFailure;
          exportFailureError.value = err;
        }
        throw err;
      }
      if (!grant) {
        exportFailure.value = null;
        exportFailureError.value = null;
        return { status: "cancelled" };
      }
      try {
        const receipt = await ipc().exportUnsaved({
          grant_id: grant.grant_id,
          overwrite_confirmed: false,
        });
        exportFailure.value = null;
        exportFailureError.value = null;
        useAppStore().pushToast(`未保存文字已导出：${receipt.path}`, "success");
        return { status: "exported", receipt };
      } catch (e) {
        const err = toAppError(e);
        if (err.code === "export_target_exists") {
          exportFailure.value = null;
          exportFailureError.value = null;
          pendingOverwrite.value = {
            kind: "unsaved",
            format: "txt",
            grant,
            sessionId: null,
            expectedLastSeq: null,
            title: "未保存转写",
            fileName: fileNameOf(grant.display_name),
          };
          return { status: "needs_overwrite", grant };
        }
        if (previousFailure) {
          exportFailure.value = {
            kind: "unsaved",
            format: "txt",
            grant,
            sessionId: null,
            expectedLastSeq: null,
            title: "未保存转写",
            fileName: fileNameOf(grant.display_name),
          };
          exportFailureError.value = err;
        }
        throw err;
      }
    } finally {
      exporting.value = false;
    }
  }

  async function exportSession(
    targetSessionId: string,
    format: ExportFormat,
    options?: {
      title?: string | null;
      expectedLastSeq?: string | null;
      followLiveSeq?: boolean;
      preserveFailure?: PendingOverwrite;
    },
  ): Promise<ExportOutcome> {
    const previousFailure = options?.preserveFailure ?? null;
    exporting.value = true;
    if (!previousFailure) {
      exportFailure.value = null;
      exportFailureError.value = null;
    }
    const title = safeFileTitle(
      options?.title ?? (sessionId.value === targetSessionId ? session.value?.title : null),
    );
    const expectedLastSeq = options?.expectedLastSeq ?? null;
    let grant: PathGrant | null = null;
    try {
      try {
        grant = await ipc().pickExportTarget({
          format,
          default_name: `${title}.${EXPORT_EXTENSIONS[format]}`,
        });
      } catch (e) {
        const err = toAppError(e);
        if (err.code === "cancelled") {
          exportFailure.value = null;
          exportFailureError.value = null;
          return { status: "cancelled" };
        }
        if (previousFailure) {
          exportFailure.value = previousFailure;
          exportFailureError.value = err;
        }
        throw err;
      }
      if (!grant) {
        exportFailure.value = null;
        exportFailureError.value = null;
        return { status: "cancelled" };
      }
      const effectiveExpectedLastSeq =
        options?.followLiveSeq &&
        sessionId.value === targetSessionId &&
        expectedLastSeq !== null
          ? BigInt(lastAppliedSeq.value) > BigInt(expectedLastSeq)
            ? lastAppliedSeq.value
            : expectedLastSeq
          : expectedLastSeq;
      try {
        const receipt = await ipc().exportSession({
          session_id: targetSessionId,
          format,
          grant_id: grant.grant_id,
          expected_last_seq: effectiveExpectedLastSeq,
          overwrite_confirmed: false,
        });
        exportFailure.value = null;
        exportFailureError.value = null;
        useAppStore().pushToast(`已导出到 ${receipt.path}`, "success");
        return { status: "exported", receipt };
      } catch (e) {
        const err = toAppError(e);
        if (err.code === "export_target_exists") {
          exportFailure.value = null;
          exportFailureError.value = null;
          pendingOverwrite.value = {
            kind: "session",
            format,
            grant,
            sessionId: targetSessionId,
            expectedLastSeq: effectiveExpectedLastSeq,
            title,
            fileName: fileNameOf(grant.display_name),
          };
          return { status: "needs_overwrite", grant };
        }
        if (previousFailure) {
          exportFailure.value = {
            kind: "session",
            format,
            grant,
            sessionId: targetSessionId,
            expectedLastSeq: effectiveExpectedLastSeq,
            title,
            fileName: fileNameOf(grant.display_name),
          };
          exportFailureError.value = err;
        }
        throw err;
      }
    } finally {
      exporting.value = false;
    }
  }

  async function confirmOverwrite(): Promise<ExportReceipt> {
    const pending = pendingOverwrite.value;
    if (!pending) {
      throw makeAppError("invalid_state", "export", "没有待确认的导出目标");
    }
    exporting.value = true;
    exportFailure.value = null;
    exportFailureError.value = null;
    try {
      let receipt: ExportReceipt;
      if (pending.kind === "session") {
        if (!pending.sessionId) {
          throw makeAppError("invalid_state", "export", "待确认的导出缺少会话标识");
        }
        receipt = await ipc().exportSession({
          session_id: pending.sessionId,
          format: pending.format,
          grant_id: pending.grant.grant_id,
          expected_last_seq: pending.expectedLastSeq,
          overwrite_confirmed: true,
        });
      } else {
        receipt = await ipc().exportUnsaved({
          grant_id: pending.grant.grant_id,
          overwrite_confirmed: true,
        });
      }
      if (pendingOverwrite.value?.grant.grant_id === pending.grant.grant_id) {
        pendingOverwrite.value = null;
      }
      useAppStore().pushToast(`已导出到 ${receipt.path}`, "success");
      return receipt;
    } catch (e) {
      const err = toAppError(e);
      if (pendingOverwrite.value?.grant.grant_id === pending.grant.grant_id) {
        pendingOverwrite.value = null;
      }
      exportFailure.value = pending;
      exportFailureError.value = err;
      throw err;
    } finally {
      exporting.value = false;
    }
  }

  async function retryChooseExportLocation(): Promise<void> {
    const failed = exportFailure.value;
    if (!failed || exporting.value) return;
    try {
      if (failed.kind === "session" && failed.sessionId) {
        await exportSession(failed.sessionId, failed.format, {
          title: failed.title,
          expectedLastSeq: failed.expectedLastSeq,
          preserveFailure: failed,
        });
      } else {
        await exportUnsaved({ preserveFailure: failed });
      }
    } catch {
      // Export helpers record the latest failure for the retry dialog.
    }
  }

  function cancelOverwrite(): void {
    if (exporting.value) return;
    pendingOverwrite.value = null;
    exportFailure.value = null;
    exportFailureError.value = null;
  }

  async function editSegment(
    segment: SegmentRow,
    text: string,
    base?: { baseRev: number; expectedSelectionSeq: string },
  ): Promise<EditSegmentOutcome | null> {
    if (!sessionId.value) {
      throw makeAppError("invalid_state", "session", "当前没有打开的会话");
    }
    return editor.editSegment(sessionId.value, segment, text, base);
  }

  function startEditingSegment(segment: SegmentRow): void {
    const id = sessionId.value;
    if (!id) return;
    editingDraft.value = {
      sessionId: id,
      segmentId: segment.segment_id,
      text: segment.text,
      baseRev: segment.selected_rev,
      expectedSelectionSeq: segment.selection_seq,
    };
    editError.value = null;
  }

  function updateEditingText(text: string): void {
    const draft = editingDraft.value;
    if (!draft) return;
    editingDraft.value = { ...draft, text };
  }

  function cancelEditingSegment(): void {
    editingDraft.value = null;
    editError.value = null;
  }

  function clearLastError(): void {
    lastError.value = null;
  }

  return {
    sessionId,
    active,
    state,
    session,
    segments,
    segmentSeq,
    timeline,
    partial,
    level,
    metrics,
    lastSeq,
    lastAppliedSeq,
    nextCursor,
    historyHighWater,
    savedCount,
    gapCount,
    unsavedCount,
    saveError,
    lastError,
    stoppedSummary,
    subscriptionId,
    attaching,
    currentGeneration,
    loadingOlder,
    syncing,
    resyncing,
    retryingSave,
    saveStatusRefreshing,
    discarding,
    exporting,
    pendingOverwrite,
    exportFailure,
    exportFailureError,
    retrySaveNotice,
    snapshotSyncPending,
    editingDraft,
    editError,
    isLive,
    isPaused,
    hasDirtyEditDraft,
    editDraft: editor.draft,
    editSaving: editor.saving,
    attach,
    detach,
    unsubscribeQuietly,
    hydrate,
    loadOlderHistory,
    applyStatus,
    applyGlobalUnsaved,
    refreshStatus,
    syncUnsavedCount,
    getStatusEpoch,
    captureUnsavedVersion,
    refreshSaveStatus,
    retryChooseExportLocation,
    startSession,
    pauseSession,
    resumeSession,
    stopSession,
    retrySave,
    discardUnsaved,
    exportUnsaved,
    exportSession,
    confirmOverwrite,
    cancelOverwrite,
    editSegment,
    startEditingSegment,
    updateEditingText,
    cancelEditingSegment,
    saveEditFromLatest: editor.saveFromLatest,
    adoptLatestEdit: editor.adoptLatest,
    dismissEditConflict: editor.dismissConflict,
    clearLastError,
  };
});
