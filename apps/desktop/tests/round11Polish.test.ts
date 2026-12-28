import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { closeTopOverlay } from "@/services/overlayEscape";
import { extractMarkdownTasks } from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import AiNotePanel from "@/components/AiNotePanel.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import type {
  AiConfig,
  AiNoteStreamEvent,
  EditSegmentOutcome,
  ExportReceipt,
  PathGrant,
  SessionNoteRow,
} from "@/types/protocol";
import {
  SESSION_ID,
  makeRevision,
  makeSegment,
  makeSession,
  makeSnapshot,
} from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";

const CONFIG: AiConfig = {
  active_profile_id: "p1",
  default_template: "auto",
  auto_rename_unnamed: true,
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
  image_gen: {
    enabled: false,
    protocol: "magpie_cli",
    base_url: "magpie",
    api_key: "",
    model: "",
    size: "16:9",
  },
};

function makeNote(overrides: Partial<SessionNoteRow> = {}): SessionNoteRow {
  return {
    note_id: "note-1",
    session_id: "sess-1",
    title: "会议纪要",
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "摘要",
    markdown: [
      "# 会议纪要",
      "",
      "- [ ] 补齐单元测试 [00:10]",
      "- [x] 完成数据库迁移 [00:20]",
    ].join("\n"),
    structured: {
      scene: "技术讨论",
      tags: [],
      highlights: [],
      action_items: [
        { text: "补齐单元测试", owner: "张三", done: false, timestamp_ms: 10_000 },
        { text: "完成数据库迁移", owner: null, done: true, timestamp_ms: 20_000 },
      ],
      terms: [],
    },
    custom_instruction: null,
    source_last_seq: "10",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
    ...overrides,
  };
}

async function setupAiPanel(): Promise<{
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  ai: ReturnType<typeof useAiStore>;
}> {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  const ai = useAiStore();
  await ai.saveConfig(CONFIG);
  return { pinia, transport, ai };
}

describe("round 11 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  it("R11-01 discards a stale edit result after switching records", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const sessA = makeSession({ id: "sess-a", status: "completed", segment_count: 1, last_seq: "5" });
    const sessB = makeSession({ id: "sess-b", status: "completed", segment_count: 1, last_seq: "7" });
    const segA = makeSegment({
      session_id: "sess-a",
      segment_id: "seg-a",
      text: "A 原文",
      selected_rev: 1,
      selection_seq: "2",
      revision_count: 1,
    });
    const segB = makeSegment({
      session_id: "sess-b",
      segment_id: "seg-b",
      text: "B 原文",
      selected_rev: 1,
      selection_seq: "3",
      revision_count: 1,
    });
    transport.sessionListQueue.push({ sessions: [sessA, sessB], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({ session: sessA, last_seq: "5", segments: [segA] }),
      makeSnapshot({ session: sessB, last_seq: "7", segments: [segB] }),
    );
    const history = useHistoryStore();
    await history.loadSessions(true);
    await history.selectSession("sess-a");

    let resolveEdit!: (outcome: EditSegmentOutcome) => void;
    transport.editSegmentImpl = () =>
      new Promise<EditSegmentOutcome>((resolve) => {
        resolveEdit = resolve;
      });
    const pending = history.editSegment(segA, "A 草稿");
    await flushPromises();
    await history.selectSession("sess-b");
    resolveEdit({
      outcome: "updated",
      segment: { ...segA, selected_rev: 2, selection_seq: "6", text: "A 草稿" },
      revision: makeRevision({ rev: 2, kind: "manual", text: "A 草稿", base_rev: 1, created_seq: "6" }),
      last_seq: "6",
    });
    const outcome = await pending;

    expect(outcome).toBeNull();
    expect(history.selectedSessionId).toBe("sess-b");
    expect(history.segments).toHaveLength(1);
    expect(history.segments[0]).toMatchObject({ segment_id: "seg-b", text: "B 原文" });
    expect(history.detailLastSeq).toBe(7n);
    expect(history.actionError).toBeNull();
  });

  it("R11-03 marks the source editor readonly while saving and keeps newly appended draft text", async () => {
    const { pinia, transport, ai } = await setupAiPanel();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");

    let resolveNote!: (note: SessionNoteRow) => void;
    transport.updateNote = (req) =>
      new Promise<SessionNoteRow>((resolve) => {
        resolveNote = resolve;
        expect(req.markdown).toContain("第一版");
      });

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    const textarea = wrapper.find("textarea.ai-source-textarea");
    await textarea.setValue("# 第一版\n\n- [ ] 新待办");

    const saveButton = wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!;
    await saveButton.trigger("click");
    await nextTick();
    expect(textarea.attributes("readonly")).toBeDefined();
    expect(textarea.attributes("aria-busy")).toBe("true");

    ai.setNoteDraft(note.note_id, "# 第一版\n\n- [ ] 新待办\n追加内容");
    resolveNote({ ...note, markdown: "# 第一版\n\n- [ ] 新待办" });
    await flushPromises();
    await nextTick();

    expect(wrapper.find(".ai-note-panel").classes()).toContain("is-source-mode");
    expect((wrapper.find("textarea.ai-source-textarea").element as HTMLTextAreaElement).value).toContain("追加内容");
    expect(ai.draftForNote(note.note_id)?.markdown).toContain("追加内容");
  });

  it("R11-05 rebuilds structured action items from reordered source markdown", async () => {
    const { pinia, transport, ai } = await setupAiPanel();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue(
      [
        "# 会议纪要",
        "",
        "- [x] 完成数据库迁移 [00:20]",
        "- [ ] 补齐单元测试 [00:10]",
        "- [ ] 新增待办 [00:30]",
      ].join("\n"),
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();

    const req = transport.updateNoteRequests[0];
    expect(req.structured?.action_items).toEqual([
      { text: "完成数据库迁移", owner: null, done: true, timestamp_ms: 20_000 },
      { text: "补齐单元测试", owner: "张三", done: false, timestamp_ms: 10_000 },
      { text: "新增待办", owner: null, done: false, timestamp_ms: 30_000 },
    ]);
    expect(extractMarkdownTasks("```md\n- [ ] 代码块内\n```\n- [x] 正文 [00:05]")).toEqual([
      {
        text: "正文",
        done: true,
        timestampMs: 5000,
        firstLineText: "正文",
        plainText: "正文",
        plainFirstLineText: "正文",
      },
    ]);
  });

  it("R11-06 disables task toggles while saving and rolls back a failed checkbox change", async () => {
    const { pinia, transport, ai } = await setupAiPanel();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");

    let rejectNote!: (err: unknown) => void;
    transport.updateNote = () =>
      new Promise<SessionNoteRow>((_resolve, reject) => {
        rejectNote = reject;
      });

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
    const overviewCheckbox = wrapper.findAll(".intel-tasks input[type='checkbox']")[0];
    expect((overviewCheckbox.element as HTMLInputElement).checked).toBe(false);

    await overviewCheckbox.setValue(true);
    await nextTick();
    expect(ai.savingNote).toBe(true);
    expect(overviewCheckbox.attributes("disabled")).toBeDefined();
    expect(wrapper.find("input.md-task-check").attributes("disabled")).toBeDefined();

    rejectNote(makeAppError("storage_io_failed", "storage", "磁盘只读"));
    await flushPromises();
    await nextTick();

    expect(ai.savingNote).toBe(false);
    expect((overviewCheckbox.element as HTMLInputElement).checked).toBe(false);
    expect(overviewCheckbox.attributes("disabled")).toBeUndefined();
    expect(wrapper.find("input.md-task-check").attributes("disabled")).toBeUndefined();
  });

  it("R11-07 clears a pending AI target when the user manually selects the transcript tab", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const session = makeSession({
      id: "sess-a",
      title: "第一条记录",
      status: "completed",
      segment_count: 1,
      last_seq: "1",
    });
    const segment = makeSegment({
      session_id: "sess-a",
      segment_id: "seg-1",
      text: "第一段原文",
      start_ms: 0,
      end_ms: 1200,
    });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({ session, segments: [segment] }),
      makeSnapshot({ session, segments: [segment] }),
    );
    const noteResolvers: Array<() => void> = [];
    transport.listNotes = (req) =>
      new Promise<SessionNoteRow[]>((resolve) => {
        noteResolvers.push(() => resolve([makeNote({ session_id: req.session_id, note_id: "note-a" })]));
      });
    const app = useAppStore();

    const HistoryView = (await import("@/views/HistoryView.vue")).default;
    const wrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await flushPromises();
    expect(noteResolvers.length).toBeGreaterThan(0);

    app.openSessionForOrganize("sess-a", false, "ai");
    await flushPromises();
    await nextTick();
    const transcriptTab = wrapper.findAll('[role="tab"]').find((b) => b.text() === "原文")!;
    await transcriptTab.trigger("click");
    for (const resolve of noteResolvers.splice(0)) resolve();
    await flushPromises();
    await nextTick();

    expect(wrapper.find('[role="tab"][aria-selected="true"]').text()).toBe("原文");
  });

  it("R11-08 queues a cancel before the job receipt arrives and sends it once", async () => {
    const { transport, ai } = await setupAiPanel();
    let captureEvent: ((ev: AiNoteStreamEvent) => void) | null = null;
    let resolveReceipt: (() => void) | null = null;
    transport.generateAiNoteImpl = (_req, onEvent) =>
      new Promise((resolve) => {
        captureEvent = onEvent;
        resolveReceipt = () => resolve({ job_id: "job-r11" });
      });

    const generation = ai.generateNote({ sessionId: "sess-1" });
    await flushPromises();
    expect(resolveReceipt).not.toBeNull();
    await ai.cancelGeneration();
    expect(ai.cancellingGeneration).toBe(true);
    expect(ai.pendingCancelGenerationBeforeReceipt).toBe(true);
    expect(transport.cancelAiNoteRequests).toHaveLength(0);

    resolveReceipt!();
    await flushPromises();
    expect(transport.cancelAiNoteRequests).toHaveLength(1);
    expect(transport.cancelAiNoteRequests[0]).toMatchObject({ job_id: "job-r11" });

    captureEvent!({ type: "cancelled", job_id: "job-r11" });
    await generation;
    expect(ai.generating).toBe(false);
    expect(ai.cancellingGeneration).toBe(false);
    expect(ai.pendingCancelGenerationBeforeReceipt).toBe(false);
  });

  it("R11-10 keeps a real recording error intact when a history export fails", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const app = useAppStore();
    app.clientId = "client-1";
    const session = useSessionStore();
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "20", segment_count: 2 }),
        last_seq: "20",
      }),
    );
    await session.attach(SESSION_ID);
    const realError = makeAppError("storage_io_failed", "storage", "真实录音写入失败");
    session.lastError = realError;

    const grant: PathGrant = { grant_id: "grant-r11", display_name: "会议记录.md", exists: true };
    transport.exportTargetQueue.push(grant, { ...grant, grant_id: "grant-r11-b" });
    transport.exportSessionImpl = async (req): Promise<ExportReceipt> => {
      if (!req.overwrite_confirmed) {
        throw makeAppError("export_target_exists", "export", "目标文件已存在");
      }
      throw makeAppError("export_failed", "export", "文件被其他程序占用");
    };
    const first = await session.exportSession(SESSION_ID, "markdown", {
      title: "会议记录",
      expectedLastSeq: "20",
    });
    expect(first.status).toBe("needs_overwrite");
    await expect(session.confirmOverwrite()).rejects.toMatchObject({ code: "export_failed" });

    expect(session.lastError).toEqual(realError);
    expect(session.exportFailureError?.code).toBe("export_failed");
    expect(session.exportFailure?.fileName).toBe("会议记录.md");
  });

  it("R11-12 groups provider presets into categories and returns focus after closing the more menu", async () => {
    const { pinia, transport, ai } = await setupAiPanel();
    transport.aiConfig = structuredClone(CONFIG);
    await ai.loadConfig();
    ai.openConfigModal();
    const modal = mount(AiConfigModal, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(modal);
    await flushPromises();
    await modal.findAll("button").find((b) => b.text().includes("添加"))!.trigger("click");
    const categories = modal.findAll(".preset-category-card").map((b) => b.text());
    expect(categories).toEqual([
      "常用云模型 (4)",
      "国际主流云 (4)",
      "聚合与自定义 (3)",
      "本地模型 (2)",
    ]);
    await modal.findAll(".preset-category-card").find((b) => b.text().includes("本地模型"))!.trigger("click");
    expect(modal.findAll(".preset-grid .preset-card")).toHaveLength(2);
    await modal.findAll("button").find((b) => b.text() === "返回分类")!.trigger("click");
    expect(modal.findAll(".preset-category-card")).toHaveLength(4);
    modal.unmount();

    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const panel = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(panel);
    await flushPromises();
    const moreButton = panel.findAll("button").find((b) => b.text().includes("更多"))!;
    await moreButton.trigger("click");
    expect(panel.find(".dropdown-menu").exists()).toBe(true);
    closeTopOverlay();
    await nextTick();
    expect(panel.find(".dropdown-menu").exists()).toBe(false);
    expect(document.activeElement).toBe(moreButton.element);
  });
});
