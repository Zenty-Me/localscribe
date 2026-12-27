import { beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { useHistoryStore } from "@/stores/history";
import type { SessionListPage } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import { makeSegment, makeSession, makeSnapshot } from "./support/fixtures";

describe("history management (search, rename, batch delete)", () => {
  let transport: MockTransport;

  beforeEach(() => {
    setActivePinia(createPinia());
    transport = new MockTransport();
    setIpcTransport(transport);
  });

  it("forwards search queries to listSessions and resets list", async () => {
    const s1 = makeSession({ id: "s-1", title: "架构评审", status: "completed", segment_count: 3 });
    const s2 = makeSession({ id: "s-2", title: "产品周会", status: "completed", segment_count: 2 });
    transport.sessionListQueue.push(
      { sessions: [s1, s2], next_cursor: null },
      { sessions: [s1], next_cursor: null },
    );

    const history = useHistoryStore();
    await history.loadSessions(true);
    expect(history.sessions.map((s) => s.id)).toEqual(["s-1", "s-2"]);

    await history.setSearchQuery("架构");
    expect(transport.listSessionsRequests[1]?.query).toBe("架构");
    expect(history.sessions.map((s) => s.id)).toEqual(["s-1"]);
  });

  it("renames a session and updates both list and detail snapshot", async () => {
    const s1 = makeSession({
      id: "s-1",
      title: "未命名会话",
      status: "completed",
      last_seq: "4",
      segment_count: 1,
    });
    transport.sessionListQueue.push({ sessions: [s1], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: s1,
        last_seq: "4",
        segments: [makeSegment({ session_id: "s-1", text: "测试内容" })],
      }),
    );
    transport.renameSessionImpl = async (req) => ({
      ...s1,
      title: req.title,
      last_seq: "5",
    });

    const history = useHistoryStore();
    await history.loadSessions(true);
    await history.selectSession("s-1");
    await history.renameSession("s-1", "Q4 复盘会议");

    expect(transport.renameSessionRequests[0]?.title).toBe("Q4 复盘会议");
    expect(history.sessions[0]?.title).toBe("Q4 复盘会议");
    expect(history.snapshotSession?.title).toBe("Q4 复盘会议");
    expect(history.detailLastSeq).toBe(5n);
  });

  it("loads all remaining snapshot pages with the fixed as_of_seq for full copy", async () => {
    const s1 = makeSession({ id: "s-1", status: "completed", last_seq: "10", segment_count: 3 });
    const segOldest = makeSegment({
      session_id: "s-1",
      segment_id: "seg-1",
      start_ms: 1000,
      created_seq: "1",
      text: "最早",
    });
    const segMiddle = makeSegment({
      session_id: "s-1",
      segment_id: "seg-2",
      start_ms: 2000,
      created_seq: "2",
      text: "中间",
    });
    const segNewest = makeSegment({
      session_id: "s-1",
      segment_id: "seg-3",
      start_ms: 3000,
      created_seq: "3",
      text: "最新",
    });
    transport.snapshotQueue.push(
      makeSnapshot({ session: s1, last_seq: "10", segments: [segNewest], next_cursor: "c1" }),
      makeSnapshot({ session: s1, last_seq: "10", segments: [segMiddle], next_cursor: "c2" }),
      makeSnapshot({ session: s1, last_seq: "10", segments: [segOldest], next_cursor: null }),
    );

    const history = useHistoryStore();
    await history.selectSession("s-1");
    const all = await history.loadAllSegmentsForSelected();

    expect(transport.getSnapshotRequests.slice(1)).toEqual([
      { session_id: "s-1", before_cursor: "c1", limit: 200, as_of_seq: "10" },
      { session_id: "s-1", before_cursor: "c2", limit: 200, as_of_seq: "10" },
    ]);
    expect(all.map((s) => s.segment_id)).toEqual(["seg-1", "seg-2", "seg-3"]);
    expect(history.segmentCursor).toBeNull();
  });

  it("discards a stale listSessions response when a newer search is issued", async () => {
    const s1 = makeSession({ id: "s-1", title: "旧查询", status: "completed" });
    const s2 = makeSession({ id: "s-2", title: "新查询", status: "completed" });
    let resolveOld!: (page: SessionListPage) => void;
    let resolveNew!: (page: SessionListPage) => void;
    const oldPromise = new Promise<SessionListPage>((resolve) => {
      resolveOld = resolve;
    });
    const newPromise = new Promise<SessionListPage>((resolve) => {
      resolveNew = resolve;
    });
    const spy = vi
      .spyOn(transport, "listSessions")
      .mockImplementationOnce((req) => {
        transport.listSessionsRequests.push(req);
        return oldPromise;
      })
      .mockImplementationOnce((req) => {
        transport.listSessionsRequests.push(req);
        return newPromise;
      });

    const history = useHistoryStore();
    const oldRequest = history.setSearchQuery("旧");
    const newRequest = history.setSearchQuery("新");
    expect(spy).toHaveBeenCalledTimes(2);

    resolveNew({ sessions: [s2], next_cursor: null });
    await newRequest;
    expect(history.sessions.map((s) => s.id)).toEqual(["s-2"]);

    resolveOld({ sessions: [s1], next_cursor: "stale-cursor" });
    await oldRequest;
    expect(history.sessions.map((s) => s.id)).toEqual(["s-2"]);
    expect(history.listCursor).toBeNull();
    expect(history.loadingList).toBe(false);
  });

  it("batch deletes selected sessions and clears active selection when removed", async () => {
    const s1 = makeSession({ id: "s-1", title: "会话一", status: "completed", segment_count: 0 });
    const s2 = makeSession({ id: "s-2", title: "会话二", status: "completed", segment_count: 0 });
    const s3 = makeSession({ id: "s-3", title: "会话三", status: "completed", segment_count: 2 });
    transport.sessionListQueue.push({ sessions: [s1, s2, s3], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session: s1, last_seq: "2", segments: [] }));

    const history = useHistoryStore();
    await history.loadSessions(true);
    await history.selectSession("s-1");

    const res = await history.deleteSessionsBatch(["s-1", "s-2"]);
    expect(res).toEqual({ deleted: 2, failed: 0 });
    expect(transport.deleteSessionRequests.map((r) => r.session_id)).toEqual(["s-1", "s-2"]);
    expect(history.sessions.map((s) => s.id)).toEqual(["s-3"]);
    expect(history.selectedSessionId).toBeNull();
    expect(history.snapshotSession).toBeNull();
  });
});
