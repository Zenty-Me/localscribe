import { afterEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import { MockTransport } from "./support/MockTransport";
import {
  SESSION_ID,
  makeRevision,
  makeSegment,
  makeSession,
  makeSnapshot,
} from "./support/fixtures";

function setup(): {
  transport: MockTransport;
  history: ReturnType<typeof useHistoryStore>;
} {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  useAppStore().clientId = "client-1";
  const history = useHistoryStore();
  return { transport, history };
}

afterEach(() => {
  setIpcTransport(null);
  localStorage.clear();
});

describe("pagination merge uses fixed as_of_seq without overwriting newer segments", () => {
  it("history store keeps a locally updated segment when an older page has stale data", async () => {
    const { transport, history } = setup();
    const segA = makeSegment({
      segment_id: "seg-a",
      start_ms: 1_000,
      created_seq: "10",
      selection_seq: "10",
      text: "原始 A",
    });
    const segB = makeSegment({
      segment_id: "seg-b",
      start_ms: 2_000,
      created_seq: "12",
      selection_seq: "12",
      text: "原始 B",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "20", segment_count: 2 }),
        last_seq: "20",
        segments: [segA, segB],
        next_cursor: "older-cursor",
      }),
    );
    await history.selectSession(SESSION_ID);
    expect(history.asOfSeq).toBe(20n);
    expect(history.detailLastSeq).toBe(20n);

    // Simulate an edit that advances seg-a to selection_seq 25 (newer than page high-water 20).
    transport.editSegmentImpl = async (req) => ({
      outcome: "updated",
      segment: {
        ...segA,
        selected_rev: 2,
        selection_seq: "25",
        text: req.text,
        revision_count: 2,
      },
      revision: makeRevision({ rev: 2, kind: "manual", text: req.text, created_seq: "25" }),
      last_seq: "25",
    });
    const edited = await history.editSegment(segA, "新版 A");
    expect(edited!.outcome).toBe("updated");
    expect(history.segments.find((s) => s.segment_id === "seg-a")?.text).toBe("新版 A");
    expect(history.detailLastSeq).toBe(25n);
    expect(history.segmentSeq["seg-a"]).toBe(25n);

    // Older page is computed at as_of_seq = 20 and still carries the stale seg-a text.
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "20", segment_count: 3 }),
        last_seq: "20",
        segments: [
          { ...segA, text: "旧版 A（来自旧页）" },
          makeSegment({
            segment_id: "seg-c",
            start_ms: 500,
            created_seq: "5",
            selection_seq: "5",
            text: "更早 C",
          }),
        ],
        next_cursor: null,
      }),
    );
    await history.loadOlderSegments();

    expect(transport.getSnapshotRequests[1]).toEqual({
      session_id: SESSION_ID,
      before_cursor: "older-cursor",
      limit: 200,
      as_of_seq: "20",
    });
    expect(history.segments.map((s) => s.segment_id)).toEqual(["seg-c", "seg-a", "seg-b"]);
    const mergedA = history.segments.find((s) => s.segment_id === "seg-a");
    expect(mergedA?.text).toBe("新版 A");
    expect(mergedA?.selection_seq).toBe("25");
    expect(history.segmentSeq["seg-a"]).toBe(25n);
    expect(history.segments.find((s) => s.segment_id === "seg-c")?.text).toBe("更早 C");
    expect(history.segmentSeq["seg-c"]).toBe(20n);
    expect(history.detailLastSeq).toBe(25n);
  });

  it("session store loadOlderHistory uses as_of_seq and does not overwrite newer edited segments", async () => {
    localStorage.clear();
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    useAppStore().clientId = "client-1";
    const session = useSessionStore();

    const segA = makeSegment({
      segment_id: "seg-a",
      start_ms: 1_000,
      created_seq: "10",
      selection_seq: "10",
      text: "原始 A",
    });
    const segB = makeSegment({
      segment_id: "seg-b",
      start_ms: 2_000,
      created_seq: "12",
      selection_seq: "12",
      text: "原始 B",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "20", segment_count: 2 }),
        last_seq: "20",
        segments: [segA, segB],
        next_cursor: "older-cursor",
      }),
    );
    await session.attach(SESSION_ID);
    expect(session.historyHighWater).toBe(20n);
    expect(session.nextCursor).toBe("older-cursor");

    transport.editSegmentImpl = async (req) => ({
      outcome: "updated",
      segment: {
        ...segA,
        selected_rev: 2,
        selection_seq: "25",
        text: req.text,
        revision_count: 2,
      },
      revision: makeRevision({ rev: 2, kind: "manual", text: req.text, created_seq: "25" }),
      last_seq: "25",
    });
    const edited = await session.editSegment(segA, "新版 A");
    expect(edited!.outcome).toBe("updated");
    expect(session.segments.find((s) => s.segment_id === "seg-a")?.text).toBe("新版 A");
    expect(session.segmentSeq["seg-a"]).toBe(25n);
    expect(session.historyHighWater).toBe(20n);

    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "20", segment_count: 3 }),
        last_seq: "20",
        segments: [
          { ...segA, text: "旧版 A（来自旧页）" },
          makeSegment({
            segment_id: "seg-c",
            start_ms: 500,
            created_seq: "5",
            selection_seq: "5",
            text: "更早 C",
          }),
        ],
        next_cursor: null,
      }),
    );
    const loaded = await session.loadOlderHistory();
    expect(loaded).toBe(true);
    expect(transport.getSnapshotRequests[1]).toEqual({
      session_id: SESSION_ID,
      before_cursor: "older-cursor",
      limit: 200,
      as_of_seq: "20",
    });
    expect(session.segments.map((s) => s.segment_id)).toEqual(["seg-c", "seg-a", "seg-b"]);
    const mergedA = session.segments.find((s) => s.segment_id === "seg-a");
    expect(mergedA?.text).toBe("新版 A");
    expect(mergedA?.selection_seq).toBe("25");
    expect(session.segmentSeq["seg-a"]).toBe(25n);
    expect(session.segments.find((s) => s.segment_id === "seg-c")?.text).toBe("更早 C");
    expect(session.segmentSeq["seg-c"]).toBe(20n);
    expect(session.nextCursor).toBeNull();
    // Loading older pages must not advance the live lastSeq beyond the snapshot high-water.
    expect(session.lastSeq).toBe(20n);
  });
});
