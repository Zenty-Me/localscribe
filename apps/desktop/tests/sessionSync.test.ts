import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import type { GetSnapshotReq, OpReceipt, SnapshotPage, WireEvent } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import {
  SESSION_ID,
  makeActive,
  makeRevision,
  makeSegment,
  makeSession,
  makeSnapshot,
  makeSubscriptionAck,
} from "./support/fixtures";

interface Stores {
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  session: ReturnType<typeof useSessionStore>;
}

function setupStores(): Stores {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  const app = useAppStore();
  app.clientId = "client-sync";
  const session = useSessionStore();
  return { pinia, transport, session };
}

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();
}

describe("session store synchronization", () => {
  beforeEach(() => {
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => {
      cb(0);
      return 1;
    });
  });

  afterEach(() => {
    setIpcTransport(null);
    localStorage.clear();
    vi.unstubAllGlobals();
  });

  it("subscribes before snapshot, buffers events, drops seq <= H and compares BigInt seq", async () => {
    const { transport, session } = setupStores();
    const calls: string[] = [];

    const originalSubscribe = transport.subscribe.bind(transport);
    vi.spyOn(transport, "subscribe").mockImplementation(async (req, onEvent) => {
      calls.push("subscribe");
      return originalSubscribe(req, onEvent);
    });

    let resolveSnapshot!: (page: SnapshotPage) => void;
    const snapshotPromise = new Promise<SnapshotPage>((resolve) => {
      resolveSnapshot = resolve;
    });
    vi.spyOn(transport, "getSnapshot").mockImplementation((req: GetSnapshotReq) => {
      calls.push("getSnapshot");
      transport.getSnapshotRequests.push(req);
      return snapshotPromise;
    });

    const attachPromise = session.attach(SESSION_ID);
    await flushMicrotasks();
    expect(calls).toEqual(["subscribe", "getSnapshot"]);
    expect(transport.subscribeRequests).toEqual([
      { client_id: "client-sync", session_id: SESSION_ID },
    ]);
    expect(transport.getSnapshotRequests[0]).toEqual({
      session_id: SESSION_ID,
      limit: 200,
    });

    const emit: (ev: WireEvent) => void = transport.subscribeCallbacks[0];
    const bigH = "9007199254740993"; // 2^53 + 1: Number() would round this down
    const segSnapshot = makeSegment({
      segment_id: "seg-snapshot",
      created_seq: bigH,
      text: "快照内段落",
    });
    const segDup = makeSegment({
      segment_id: "seg-dup",
      created_seq: "9007199254740992",
      text: "应被丢弃的重复段",
    });
    const segAfter = makeSegment({
      segment_id: "seg-after",
      created_seq: "9007199254740994",
      text: "快照后新段",
    });

    // Events emitted while the snapshot request is still in flight must be buffered.
    emit({
      type: "committed",
      session_id: SESSION_ID,
      epoch: 1,
      seq: "9007199254740992",
      segment: segDup,
    });
    emit({
      type: "committed",
      session_id: SESSION_ID,
      epoch: 1,
      seq: "9007199254740994",
      segment: segAfter,
    });
    emit({
      type: "partial",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 1,
      segment_id: "seg-partial",
      update: 1,
      start_ms: 9_500,
      text: "临时字幕",
    });

    resolveSnapshot(
      makeSnapshot({
        session: makeSession({ last_seq: bigH }),
        last_seq: bigH,
        segments: [segSnapshot],
      }),
    );
    await attachPromise;

    expect(session.lastSeq).toBe(9007199254740994n);
    expect(session.lastAppliedSeq).toBe("9007199254740994");
    expect(session.segments.map((s) => s.segment_id)).toEqual(["seg-snapshot", "seg-after"]);
    expect(session.segments.find((s) => s.segment_id === "seg-dup")).toBeUndefined();
    expect(session.partial?.text).toBe("临时字幕");
    expect(transport.ackRenderRequests.at(-1)).toMatchObject({
      session_id: SESSION_ID,
      generation: 1,
      segment_id: "seg-partial",
      update: 1,
    });
  });

  it("fills a sequence gap via get_changes(after_seq, 200) and applies contiguous changes", async () => {
    const { transport, session } = setupStores();
    const startSeq = "9007199254740993";
    const seq1 = "9007199254740994";
    const seq2 = "9007199254740995";
    const seq3 = "9007199254740996";

    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ generation: 1 }),
      last_seq: startSeq,
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: startSeq }),
        last_seq: startSeq,
        segments: [makeSegment({ segment_id: "seg-base", created_seq: startSeq })],
      }),
    );
    await session.attach(SESSION_ID);

    const seg1 = makeSegment({ segment_id: "seg-1", created_seq: seq1, text: "补一段" });
    const seg2 = makeSegment({ segment_id: "seg-2", created_seq: seq2, text: "补二段" });
    const seg3 = makeSegment({ segment_id: "seg-3", created_seq: seq3, text: "跳号段" });
    transport.changesResponses.push([
      { type: "committed", session_id: SESSION_ID, epoch: 1, seq: seq1, segment: seg1 },
      { type: "committed", session_id: SESSION_ID, epoch: 1, seq: seq2, segment: seg2 },
      { type: "committed", session_id: SESSION_ID, epoch: 1, seq: seq3, segment: seg3 },
    ]);

    const emit = transport.subscribeCallbacks[0];
    emit({ type: "committed", session_id: SESSION_ID, epoch: 1, seq: seq3, segment: seg3 });

    await vi.waitFor(() => {
      expect(session.lastAppliedSeq).toBe(seq3);
    });
    expect(transport.getChangesRequests[0]).toEqual({
      session_id: SESSION_ID,
      after_seq: startSeq,
      limit: 200,
    });
    expect(session.segments.map((s) => s.segment_id)).toEqual([
      "seg-base",
      "seg-1",
      "seg-2",
      "seg-3",
    ]);
    expect(session.segments.find((s) => s.segment_id === "seg-3")?.text).toBe("跳号段");
  });

  it("refetches a consistent snapshot on resync_required and replays buffered events", async () => {
    const { transport, session } = setupStores();
    const segOld = makeSegment({ segment_id: "seg-old", created_seq: "9", text: "旧快照段落" });
    const snap1 = makeSnapshot({
      session: makeSession({ last_seq: "10" }),
      last_seq: "10",
      segments: [segOld],
    });
    const segNew = makeSegment({ segment_id: "seg-new", created_seq: "11", text: "新快照段落" });
    const snap2 = makeSnapshot({
      session: makeSession({ last_seq: "12" }),
      last_seq: "12",
      segments: [segNew],
    });

    let resolveSecond!: (page: SnapshotPage) => void;
    const secondPromise = new Promise<SnapshotPage>((resolve) => {
      resolveSecond = resolve;
    });
    const snapshots: Array<SnapshotPage | Promise<SnapshotPage>> = [snap1, secondPromise];
    vi.spyOn(transport, "getSnapshot").mockImplementation((req: GetSnapshotReq) => {
      transport.getSnapshotRequests.push(req);
      const next = snapshots.shift();
      if (!next) throw new Error("unexpected extra snapshot request");
      return Promise.resolve(next);
    });

    await session.attach(SESSION_ID);
    expect(session.segments.map((s) => s.segment_id)).toEqual(["seg-old"]);

    const emit = transport.subscribeCallbacks[0];
    emit({ type: "resync_required", session_id: SESSION_ID });
    await vi.waitFor(() => {
      expect(transport.getSnapshotRequests.length).toBe(2);
    });

    // Emitted while the resync snapshot is in flight: buffered, then applied after replacement.
    const segAfter = makeSegment({ segment_id: "seg-after", created_seq: "13", text: "重同步后事件" });
    emit({ type: "committed", session_id: SESSION_ID, epoch: 1, seq: "13", segment: segAfter });

    resolveSecond(snap2);
    await vi.waitFor(() => {
      expect(session.lastAppliedSeq).toBe("13");
    });

    expect(transport.getSnapshotRequests[1]).toEqual({
      session_id: SESSION_ID,
      limit: 200,
    });
    expect(session.segments.map((s) => s.segment_id)).toEqual(["seg-new", "seg-after"]);
    expect(session.segments.find((s) => s.segment_id === "seg-old")).toBeUndefined();
  });

  it("rejects stale, out-of-order and expired-generation partial captions", async () => {
    const { transport, session } = setupStores();
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ generation: 2 }),
      last_seq: "10",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10" }),
        last_seq: "10",
      }),
    );
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    const sendPartial = (generation: number, update: number, text: string, segmentId = "seg-partial") => {
      emit({
        type: "partial",
        session_id: SESSION_ID,
        epoch: 1,
        generation,
        segment_id: segmentId,
        update,
        start_ms: 1_000,
        text,
      });
    };

    sendPartial(2, 2, "二代更新2");
    expect(session.partial?.text).toBe("二代更新2");

    sendPartial(2, 1, "过期更新1");
    expect(session.partial?.text).toBe("二代更新2");

    sendPartial(2, 2, "重复更新2");
    expect(session.partial?.text).toBe("二代更新2");

    sendPartial(1, 9, "旧世代更新");
    expect(session.partial?.text).toBe("二代更新2");

    sendPartial(2, 3, "二代更新3");
    expect(session.partial?.text).toBe("二代更新3");

    // A higher generation is accepted and supersedes previous-generation partials.
    sendPartial(3, 1, "三代更新1", "seg-partial-3");
    expect(session.partial?.text).toBe("三代更新1");

    sendPartial(2, 4, "旧世代迟到更新");
    expect(session.partial?.text).toBe("三代更新1");

    // partial_cleared from an older generation must not clear the newer partial.
    emit({
      type: "partial_cleared",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 2,
      segment_id: "seg-partial-3",
    });
    expect(session.partial?.text).toBe("三代更新1");

    emit({
      type: "partial_cleared",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 3,
      segment_id: "seg-partial-3",
    });
    expect(session.partial).toBeNull();

    // Late partial for a cleared segment is rejected.
    sendPartial(3, 2, "清理后的迟到临时行", "seg-partial-3");
    expect(session.partial).toBeNull();

    // A committed segment clears its partial and rejects late partials for the same segment.
    sendPartial(3, 3, "即将确认的临时行", "seg-commit");
    expect(session.partial?.text).toBe("即将确认的临时行");
    const committedSegment = makeSegment({
      segment_id: "seg-commit",
      created_seq: "11",
      selected_rev: 1,
      selection_seq: "11",
      text: "已确认段落",
    });
    emit({
      type: "committed",
      session_id: SESSION_ID,
      epoch: 1,
      seq: "11",
      segment: committedSegment,
    });
    expect(session.partial).toBeNull();
    sendPartial(3, 4, "确认后的迟到临时行", "seg-commit");
    expect(session.partial).toBeNull();
    expect(session.segments.map((s) => s.segment_id)).toContain("seg-commit");

    const acked = transport.ackRenderRequests.map((r) => `${r.generation}:${r.update}`);
    expect(acked).toEqual(
      expect.arrayContaining(["2:2", "2:3", "3:1", "3:3"]),
    );
    expect(acked).not.toContain("1:9");
    expect(acked).not.toContain("2:1");
  });

  it("advances lastAppliedSeq after editing a completed session segment", async () => {
    const { transport, session } = setupStores();
    const original = makeSegment({
      segment_id: "seg-edit",
      selected_rev: 1,
      selection_seq: "5",
      text: "旧文本",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ status: "completed", last_seq: "5" }),
        last_seq: "5",
        segments: [original],
      }),
    );
    transport.editSegmentImpl = async (req) => ({
      outcome: "updated",
      segment: { ...original, selected_rev: 2, selection_seq: "8", text: "新文本" },
      revision: makeRevision({ rev: 2, kind: "manual", text: req.text, base_rev: 1 }),
      last_seq: "8",
    });

    await session.attach(SESSION_ID);
    const result = await session.editSegment(original, "新文本");

    expect(result!.outcome).toBe("updated");
    expect(session.lastSeq).toBe(5n);
    expect(session.lastAppliedSeq).toBe("8");
  });

  it("ignores a late op receipt after a newer state event", async () => {
    const { transport, session } = setupStores();
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10" }));
    await session.attach(SESSION_ID);
    let resolveReceipt!: (receipt: OpReceipt) => void;
    const receiptPromise = new Promise<OpReceipt>((resolve) => {
      resolveReceipt = resolve;
    });
    vi.spyOn(transport, "pauseSession").mockImplementation((req) => {
      transport.pauseSessionRequests.push(req);
      return receiptPromise;
    });

    const pending = session.pauseSession();
    const req = transport.pauseSessionRequests[0];
    const emit = transport.subscribeCallbacks[0];
    emit({
      type: "state",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 1,
      version: 5,
      state: "stopping",
      device_name: null,
      reason: null,
    });
    resolveReceipt({
      request_id: req.request_id,
      session_id: SESSION_ID,
      generation: req.generation,
      state: "paused",
    });
    await pending;

    expect(session.state).toBe("stopping");
  });

  it("ignores a late op receipt after switching sessions", async () => {
    const { transport, session } = setupStores();
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10" }));
    await session.attach(SESSION_ID);
    let resolveReceipt!: (receipt: OpReceipt) => void;
    const receiptPromise = new Promise<OpReceipt>((resolve) => {
      resolveReceipt = resolve;
    });
    vi.spyOn(transport, "pauseSession").mockImplementation((req) => {
      transport.pauseSessionRequests.push(req);
      return receiptPromise;
    });

    const pending = session.pauseSession();
    const req = transport.pauseSessionRequests[0];
    transport.subscriptionAck = makeSubscriptionAck({
      state: "loading",
      active: makeActive({ session_id: "sess-2", state: "loading" }),
      last_seq: "5",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ id: "sess-2", status: "completed", last_seq: "5" }),
        last_seq: "5",
      }),
    );
    await session.attach("sess-2");
    resolveReceipt({
      request_id: req.request_id,
      session_id: SESSION_ID,
      generation: req.generation,
      state: "paused",
    });
    await pending;

    expect(session.sessionId).toBe("sess-2");
    expect(session.state).toBe("loading");
  });

  it("attaches cleanly to a newly started loading session before SQLite row exists and ingests live events from seq 1", async () => {
    const { transport, session } = setupStores();
    transport.subscriptionAck = makeSubscriptionAck({
      state: "loading",
      active: makeActive({ state: "loading", generation: 1, last_seq: "0" }),
      last_seq: "0",
    });
    vi.spyOn(transport, "getSnapshot").mockRejectedValue({
      code: "not_found",
      stage: "storage",
      message: `session not found: ${SESSION_ID}`,
      retryable: false,
      native_code: null,
    });

    await session.attach(SESSION_ID, { state: "loading", generation: 1 });
    expect(session.lastError).toBeNull();
    expect(session.state).toBe("loading");
    expect(transport.getSnapshotRequests).toHaveLength(0);

    const emit = transport.subscribeCallbacks[0];
    emit({
      type: "session_changed",
      session_id: SESSION_ID,
      seq: "1",
      session: makeSession({ status: "live", last_seq: "1", segment_count: 0 }),
    });
    emit({
      type: "state",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 1,
      version: 2,
      state: "live",
      device_name: "扬声器 (Realtek(R) Audio)",
      reason: null,
    });
    emit({
      type: "committed",
      session_id: SESSION_ID,
      epoch: 1,
      seq: "2",
      segment: makeSegment({ segment_id: "e1-seg-1", created_seq: "2", text: "首句实测字幕" }),
    });

    await vi.waitFor(() => {
      expect(session.lastAppliedSeq).toBe("2");
    });
    expect(session.state).toBe("live");
    expect(session.segments.map((s) => s.text)).toEqual(["首句实测字幕"]);
  });
});
