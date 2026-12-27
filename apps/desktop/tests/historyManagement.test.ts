import { beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { useHistoryStore } from "@/stores/history";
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
