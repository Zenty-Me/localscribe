import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { summarizeError } from "@/services/errors";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import AiNotePanel from "@/components/AiNotePanel.vue";
import HistoryView from "@/views/HistoryView.vue";
import type {
  AiConfig,
  CaptureVideoFrameReq,
  GenerateAiNoteReq,
  ImportVideoReq,
  PathGrant,
  SessionNoteRow,
} from "@/types/protocol";
import { SESSION_ID } from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";
import { makeAppError, makeSession, makeSnapshot } from "./support/fixtures";

const CONFIG: AiConfig = {
  active_profile_id: "p1",
  default_template: "auto",
  auto_rename_unnamed: false,
  profiles: [
    {
      id: "p1",
      name: "模型一",
      protocol: "openai_compatible",
      base_url: "https://api.example.com/v1",
      api_key: "sk-1",
      model: "m1",
      temperature: 0.3,
    },
  ],
};

function makeNote(sessionId: string, overrides: Partial<SessionNoteRow> = {}): SessionNoteRow {
  return {
    note_id: `note-${sessionId}`,
    session_id: sessionId,
    title: "新笔记标题",
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "摘要",
    markdown: "# 新笔记标题\n\n正文",
    structured: null,
    custom_instruction: null,
    source_last_seq: "1",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
    ...overrides,
  };
}

function setup(transport = new MockTransport()): { transport: MockTransport; pinia: ReturnType<typeof createPinia> } {
  const pinia = createPinia();
  setActivePinia(pinia);
  setIpcTransport(transport);
  transport.aiConfig = structuredClone(CONFIG);
  return { transport, pinia };
}

describe("round 8 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    vi.restoreAllMocks();
  });

  it("R8-01 invalidates the empty-record cleanup confirmation when records change", async () => {
    const { transport, pinia } = setup();
    const empty = makeSession({
      id: "sess-empty",
      title: "未命名会话",
      status: "completed",
      segment_count: 0,
      last_seq: "5",
    });
    transport.sessionListQueue.push({ sessions: [empty], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session: empty, segments: [] }));
    const wrapper = mount(HistoryView, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();

    await wrapper.find('button[aria-label="管理列表"]').trigger("click");
    await wrapper.findAll("button").find((b) => b.text().includes("清理空记录"))!.trigger("click");
    await nextTick();
    expect(wrapper.find(".modal").text()).toContain(
      "删除当前列表中已加载的 1 条空记录及其笔记？删除后无法恢复",
    );

    const history = useHistoryStore();
    const app = useAppStore();
    const changed = { ...empty, last_seq: "6" };
    transport.sessionListQueue.push({ sessions: [changed], next_cursor: null });
    await history.loadSessions(true);
    await flushPromises();
    await nextTick();
    expect(wrapper.find(".modal").exists()).toBe(false);
    expect(app.toasts.some((t) => t.message.includes("记录内容已更新，请重新核对"))).toBe(true);

    transport.snapshotQueue.push(makeSnapshot({ session: changed, segments: [] }));
    await wrapper.find('button[aria-label="管理列表"]').trigger("click");
    await wrapper.findAll("button").find((b) => b.text().includes("清理空记录"))!.trigger("click");
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "删除空记录")!.trigger("click");
    await flushPromises();
    expect(transport.deleteSessionRequests).toContainEqual({
      session_id: "sess-empty",
      expected_last_seq: "6",
    });
  });

  it("R8-02 scopes imported cookies to the single import and its follow-up work", async () => {
    const { transport } = setup();
    const ai = useAiStore();
    await ai.loadConfig();

    const importRequests: ImportVideoReq[] = [];
    const generateRequests: GenerateAiNoteReq[] = [];
    transport.importVideo = async (req, onEvent) => {
      importRequests.push(req);
      const sessionId = req.url.includes("one") ? "sess-one" : "sess-two";
      const session = makeSession({
        id: sessionId,
        title: "导入视频",
        status: "completed",
        segment_count: 1,
      });
      onEvent({
        type: "completed",
        job_id: `vid-${sessionId}`,
        session,
        used_subtitles: true,
      });
      return { job_id: `vid-${sessionId}` };
    };
    transport.generateAiNoteImpl = async (req, onEvent) => {
      generateRequests.push(req);
      const note = makeNote(req.session_id);
      onEvent({ type: "started", job_id: "ai-1", session_id: req.session_id, model: "m1", template: "auto" });
      onEvent({ type: "completed", job_id: "ai-1", note });
      return { job_id: "ai-1" };
    };

    ai.startBackgroundVideoImport({
      url: "https://example.com/one",
      cookiesBrowser: "chrome",
      autoOrganize: true,
    });
    await flushPromises();
    await flushPromises();
    await flushPromises();
    expect(importRequests[0].cookies_browser).toBe("chrome");
    expect(generateRequests[0].cookies_browser).toBe("chrome");

    await ai.importVideo({ url: "https://example.com/two" });
    expect(importRequests[1].cookies_browser).toBeNull();

    const captures: CaptureVideoFrameReq[] = [];
    transport.captureVideoFrame = async (req) => {
      captures.push(req);
      return {
        asset_url: `localscribe-asset://${req.session_id}/frame.jpg`,
        local_path: "frame.jpg",
        caption: req.caption ?? "视频关键帧",
      };
    };
    const noteOne = makeNote("sess-one");
    const noteTwo = makeNote("sess-two");
    transport.notesBySession["sess-one"] = [noteOne];
    transport.notesBySession["sess-two"] = [noteTwo];
    ai.notesBySession["sess-one"] = [noteOne];
    ai.notesBySession["sess-two"] = [noteTwo];

    await ai.captureFrameAndAppend(noteOne, 1000);
    await ai.captureFrameAndAppend(noteTwo, 2000);
    expect(captures.map((c) => c.cookies_browser)).toEqual(["chrome", null]);
  });

  it("R8-04 refreshes sessions instead of force-renaming when auto_rename_unnamed is false", async () => {
    const { transport, pinia } = setup();
    const ai = useAiStore();
    await ai.loadConfig();
    const note = makeNote("sess-rename");
    transport.generateAiNoteImpl = async (req, onEvent) => {
      onEvent({ type: "started", job_id: "j1", session_id: req.session_id, model: "m1", template: "auto" });
      onEvent({ type: "completed", job_id: "j1", note });
      return { job_id: "j1" };
    };
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: "sess-rename",
        sessionTitle: "未命名会话",
        segmentCount: 2,
        hasVideoSource: false,
        autoStartTrigger: 0,
      },
      global: { plugins: [pinia] },
    });
    mounted = wrapper;
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text() === "生成 AI 笔记")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(transport.renameSessionRequests).toHaveLength(0);
    expect(wrapper.emitted("sync-title")).toBeUndefined();
    expect(wrapper.emitted("refresh-sessions")).toHaveLength(1);

    await wrapper.findAll("button").find((b) => b.text().includes("用笔记标题命名记录"))!.trigger("click");
    expect(wrapper.emitted("sync-title")).toHaveLength(1);
  });

  it("R8-05 shows a note read failure with retry instead of a generate prompt", async () => {
    const { transport, pinia } = setup();
    const ai = useAiStore();
    await ai.loadConfig();
    transport.listNotes = async () => {
      throw makeAppError("storage_io_failed", "笔记文件读取失败");
    };
    await ai.loadNotes(SESSION_ID).catch(() => {});
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: SESSION_ID,
        sessionTitle: "测试记录",
        segmentCount: 2,
        hasVideoSource: false,
        autoStartTrigger: 0,
      },
      global: { plugins: [pinia] },
    });
    mounted = wrapper;
    await flushPromises();
    expect(wrapper.text()).toContain("未能读取这条记录的 AI 笔记");
    expect(wrapper.text()).not.toContain("生成 AI 笔记");

    transport.listNotes = async () => [];
    await wrapper.findAll("button").find((b) => b.text() === "重新读取")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).not.toContain("未能读取这条记录的 AI 笔记");
    expect(wrapper.text()).toContain("生成 AI 笔记");
  });

  it("R8-06 isolates generation errors by record and explains auth failures", async () => {
    const { transport, pinia } = setup();
    const ai = useAiStore();
    await ai.loadConfig();
    transport.generateAiNoteImpl = async (_req, onEvent) => {
      onEvent({
        type: "error",
        job_id: "j-auth",
        error: makeAppError("internal", "HTTP 401 unauthorized"),
      });
      return { job_id: "j-auth" };
    };
    await ai.generateNote({ sessionId: "sess-a", template: "auto" });
    expect(ai.generateErrorSessionId).toBe("sess-a");
    expect(summarizeError(ai.generateError!).title).toBe("模型鉴权失败，请检查密钥与权限");

    const other = mount(AiNotePanel, {
      props: {
        sessionId: "sess-b",
        sessionTitle: "另一条记录",
        segmentCount: 2,
        hasVideoSource: false,
        autoStartTrigger: 0,
      },
      global: { plugins: [pinia] },
    });
    mounted = other;
    await flushPromises();
    expect(other.text()).not.toContain("模型鉴权失败");
    other.unmount();
    mounted = null;

    const failing = mount(AiNotePanel, {
      props: {
        sessionId: "sess-a",
        sessionTitle: "出错记录",
        segmentCount: 2,
        hasVideoSource: false,
        autoStartTrigger: 0,
      },
      global: { plugins: [pinia] },
    });
    mounted = failing;
    await flushPromises();
    expect(failing.text()).toContain("模型鉴权失败，请检查密钥与权限");
    expect(failing.findAll("button").some((b) => b.text() === "打开模型配置")).toBe(true);
  });

  it("R8-08 drops a consumed overwrite grant and asks to pick a new location", async () => {
    const { transport } = setup();
    const session = useSessionStore();
    const first: PathGrant = {
      grant_id: "grant-1",
      display_name: "会议记录.md",
      exists: true,
    };
    const second: PathGrant = {
      grant_id: "grant-2",
      display_name: "会议记录.md",
      exists: true,
    };
    transport.exportTargetQueue.push(first, second);
    let calls = 0;
    transport.exportSessionImpl = async (req) => {
      calls += 1;
      if (calls === 1) throw makeAppError("export_target_exists", "目标文件已存在", "export");
      if (calls === 2) throw makeAppError("export_failed", "文件被其他程序占用", "export");
      return {
        path: "C:\\exports\\会议记录.md",
        format: req.format,
        last_seq: req.expected_last_seq ?? "0",
        segment_count: 3,
      };
    };
    const outcome = await session.exportSession(SESSION_ID, "markdown", {
      title: "会议记录",
      expectedLastSeq: "20",
    });
    expect(outcome.status).toBe("needs_overwrite");
    expect(session.pendingOverwrite?.fileName).toBe("会议记录.md");

    await expect(session.confirmOverwrite()).rejects.toThrow("文件被其他程序占用");
    expect(session.pendingOverwrite).toBeNull();
    expect(session.exportFailure?.grant.grant_id).toBe("grant-1");
    expect(transport.exportSessionRequests).toHaveLength(2);
    const before = transport.exportSessionRequests.length;
    await expect(session.confirmOverwrite()).rejects.toThrow();
    expect(transport.exportSessionRequests).toHaveLength(before);

    await session.retryChooseExportLocation();
    await flushPromises();
    expect(transport.pickExportTargetRequests).toHaveLength(2);
    expect(transport.exportSessionRequests.at(-1)?.grant_id).toBe("grant-2");
    expect(session.exportFailure).toBeNull();
    expect(session.pendingOverwrite).toBeNull();
  });
});
