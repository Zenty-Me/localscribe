import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { closeTopOverlay } from "@/services/overlayEscape";
import { syncActionItemsFromMarkdown } from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import AiNotePanel from "@/components/AiNotePanel.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import HistoryView from "@/views/HistoryView.vue";
import type {
  AiConfig,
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

async function setupAi(): Promise<{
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

describe("round 12 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  it("R12-01 keeps an unsaved segment draft across navigation and deletes it when reverted", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const session = makeSession({ status: "completed", segment_count: 1, last_seq: "10" });
    const segment = makeSegment({
      segment_id: "seg-1",
      selected_rev: 1,
      selection_seq: "2",
      text: "第一段字幕",
    });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session, last_seq: "10", segments: [segment] }));
    const history = useHistoryStore();
    const first = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(first);
    await flushPromises();
    await flushPromises();

    await first.findAll("button").find((b) => b.text() === "编辑")!.trigger("click");
    const textarea = first.find("textarea.segment-editor");
    await textarea.setValue("跨页草稿");
    await nextTick();
    expect(history.getSegmentDraft(SESSION_ID, "seg-1")?.text).toBe("跨页草稿");

    first.unmount();
    wrappers.splice(wrappers.indexOf(first), 1);

    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    const second = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(second);
    await flushPromises();
    await flushPromises();

    const restored = second.find("textarea.segment-editor");
    expect(restored.exists()).toBe(true);
    expect((restored.element as HTMLTextAreaElement).value).toBe("跨页草稿");

    await restored.setValue(segment.text);
    await nextTick();
    expect(history.getSegmentDraft(SESSION_ID, "seg-1")).toBeNull();
  });

  it("R12-02 restores edit drafts with their original base revision and skips drafts already saved", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const session = makeSession({ status: "completed", segment_count: 1, last_seq: "10" });
    const segment = makeSegment({
      segment_id: "seg-1",
      selected_rev: 1,
      selection_seq: "2",
      text: "第一段字幕",
    });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session, last_seq: "10", segments: [segment] }));
    const history = useHistoryStore();
    const first = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(first);
    await flushPromises();
    await flushPromises();

    await first.findAll("button").find((b) => b.text() === "编辑")!.trigger("click");
    await first.find("textarea.segment-editor").setValue("草稿内容");
    await nextTick();
    first.unmount();
    wrappers.splice(wrappers.indexOf(first), 1);

    const newerSegment = { ...segment, selected_rev: 3, selection_seq: "5" };
    transport.snapshotQueue.push(
      makeSnapshot({ session, last_seq: "10", segments: [newerSegment] }),
    );
    await history.selectSession(SESSION_ID);
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.editSegmentImpl = async (req) => ({
      outcome: "updated",
      segment: { ...newerSegment, selected_rev: 4, selection_seq: "6", text: req.text },
      revision: makeRevision({ rev: 4, text: req.text, base_rev: 3, created_seq: "6" }),
      last_seq: "6",
    });

    const second = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(second);
    await flushPromises();
    await flushPromises();

    const restored = second.find("textarea.segment-editor");
    expect(restored.exists()).toBe(true);
    expect((restored.element as HTMLTextAreaElement).value).toBe("草稿内容");
    await second.findAll("button").find((b) => b.text() === "保存")!.trigger("click");
    await flushPromises();
    expect(transport.editSegmentRequests).toHaveLength(1);
    expect(transport.editSegmentRequests[0]).toMatchObject({
      session_id: SESSION_ID,
      segment_id: "seg-1",
      base_rev: 1,
      expected_selection_seq: "2",
      text: "草稿内容",
    });
    second.unmount();
    wrappers.splice(wrappers.indexOf(second), 1);

    // A draft whose text already matches the saved segment is silently dropped.
    await history.selectSession(SESSION_ID);
    const refirst = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(refirst);
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({
        session,
        last_seq: "10",
        segments: [{ ...newerSegment, text: "已保存文本" }],
      }),
    );
    await flushPromises();
    await history.selectSession(SESSION_ID);
    refirst.unmount();
    wrappers.splice(wrappers.indexOf(refirst), 1);
    history.setSegmentDraft(SESSION_ID, { ...newerSegment, text: "原始内容" }, "已保存文本");
    transport.snapshotQueue.push(
      makeSnapshot({
        session,
        last_seq: "10",
        segments: [{ ...newerSegment, text: "已保存文本" }],
      }),
    );
    await history.selectSession(SESSION_ID);
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    const third = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(third);
    await flushPromises();
    await flushPromises();
    expect(history.getSegmentDraft(SESSION_ID, "seg-1")).toBeNull();
    expect(third.find("textarea.segment-editor").exists()).toBe(false);
  });

  it("R12-04 keeps the export failure dialog and latest error when retrying fails", async () => {
    localStorage.clear();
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

    const grant: PathGrant = { grant_id: "grant-1", display_name: "会议记录.md", exists: true };
    const secondGrant: PathGrant = {
      grant_id: "grant-2",
      display_name: "会议记录-副本.md",
      exists: true,
    };
    transport.exportTargetQueue.push(grant, secondGrant);
    transport.exportSessionImpl = async (req) => {
      if (!req.overwrite_confirmed) {
        if (req.grant_id === "grant-1") {
          throw makeAppError("export_target_exists", "export", "目标文件已存在");
        }
        throw makeAppError("export_failed", "export", "磁盘已满");
      }
      throw makeAppError("export_failed", "export", "文件被其他程序占用");
    };
    const first = await session.exportSession(SESSION_ID, "markdown", {
      title: "会议记录",
      expectedLastSeq: "20",
    });
    expect(first.status).toBe("needs_overwrite");
    await expect(session.confirmOverwrite()).rejects.toMatchObject({ code: "export_failed" });
    await flushPromises();
    expect(session.exportFailure?.fileName).toBe("会议记录.md");
    expect(session.exportFailureError?.message).toBe("文件被其他程序占用");

    const dialog = mount(ConfirmOverwriteDialog, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    wrappers.push(dialog);
    await flushPromises();
    expect(dialog.text()).toContain("会议记录.md");
    expect(dialog.text()).toContain("重新选择位置");

    const retry = () => dialog.findAll("button").find((b) => b.text() === "重新选择位置")!;
    await retry().trigger("click");
    await flushPromises();
    await nextTick();
    expect(session.pendingOverwrite).toBeNull();
    expect(session.exportFailure?.fileName).toBe("会议记录-副本.md");
    expect(session.exportFailureError?.message).toBe("磁盘已满");
    expect(dialog.text()).toContain("会议记录-副本.md");
    expect(dialog.text()).toContain("磁盘已满");
    expect(dialog.text()).toContain("重新选择位置");
    expect(transport.exportSessionRequests).toHaveLength(3);

    transport.pickExportTarget = async () => {
      throw makeAppError("storage_io_failed", "storage", "无法访问目录");
    };
    await retry().trigger("click");
    await flushPromises();
    await nextTick();
    expect(session.exportFailure?.fileName).toBe("会议记录-副本.md");
    expect(session.exportFailureError?.message).toBe("无法访问目录");
    expect(dialog.text()).toContain("会议记录-副本.md");
    expect(dialog.text()).toContain("无法访问目录");
    expect(dialog.text()).toContain("重新选择位置");
  });

  it("R12-05 prefers explicit body timestamps and maps reordered overview tasks to the body", async () => {
    expect(
      syncActionItemsFromMarkdown("- [ ] 补齐测试 [00:30]", [
        { text: "补齐测试", owner: "张三", done: false, timestamp_ms: 10_000 },
      ]),
    ).toEqual([
      { text: "补齐测试", owner: "张三", done: false, timestamp_ms: 30_000 },
    ]);
    expect(
      syncActionItemsFromMarkdown("- [ ] 补齐测试", [
        { text: "补齐测试", owner: "张三", done: false, timestamp_ms: 10_000 },
      ]),
    ).toEqual([
      { text: "补齐测试", owner: "张三", done: false, timestamp_ms: 10_000 },
    ]);

    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["- [ ] 任务A [00:10]", "- [ ] 任务B [00:20]"].join("\n"),
      structured: {
        scene: null,
        tags: [],
        highlights: [],
        terms: [],
        action_items: [
          { text: "任务B", owner: null, done: false, timestamp_ms: 20_000 },
          { text: "任务A", owner: null, done: false, timestamp_ms: 10_000 },
        ],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
    const overview = wrapper.findAll(".intel-tasks input[type='checkbox']");
    expect(overview).toHaveLength(2);
    await overview[0].setValue(true);
    await flushPromises();
    await nextTick();

    expect(transport.updateNoteRequests).toHaveLength(1);
    const markdown = transport.updateNoteRequests[0].markdown;
    expect(markdown).toContain("- [ ] 任务A");
    expect(markdown).toContain("- [x] 任务B");
  });

  it("R12-06/07 locks task checkboxes for dirty source drafts and active asset capture", async () => {
    const { pinia, transport, ai } = await setupAi();
    const app = useAppStore();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find(".ai-source-textarea").setValue(`${note.markdown}\n- [ ] 新草稿`);
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "阅读")!.trigger("click");
    await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
    await nextTick();
    await nextTick();

    expect(wrapper.find(".ai-task-lock-hint").text()).toContain("未保存的源码修改");
    const overview = wrapper.findAll(".intel-tasks input[type='checkbox']")[0];
    expect(overview.attributes("disabled")).toBeDefined();
    expect(wrapper.find("input.md-task-check").attributes("disabled")).toBeDefined();
    (overview.element as HTMLInputElement).dispatchEvent(new Event("change"));
    await nextTick();
    expect(transport.updateNoteRequests).toHaveLength(0);
    expect(app.toasts.at(-1)?.message).toContain("未保存的源码修改");

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "取消")!.trigger("click");
    await nextTick();
    if (!wrapper.find(".intel-tasks").exists()) {
      await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
      await nextTick();
    }
    ai.capturingAssetTask = { noteId: note.note_id, kind: "frame" };
    await nextTick();
    await nextTick();
    expect(wrapper.find(".ai-task-lock-hint").text()).toContain("当前笔记补图");
    const lockedOverview = wrapper.findAll(".intel-tasks input[type='checkbox']")[0];
    expect(lockedOverview.attributes("disabled")).toBeDefined();
    expect(wrapper.find("input.md-task-check").attributes("disabled")).toBeDefined();
    expect(
      wrapper.findAll("button").find((b) => b.text() === "源码")!.attributes("disabled"),
    ).toBeDefined();
    (lockedOverview.element as HTMLInputElement).dispatchEvent(new Event("change"));
    await nextTick();
    expect(transport.updateNoteRequests).toHaveLength(0);
    expect(app.toasts.at(-1)?.message).toContain("补图");
    ai.capturingAssetTask = null;
  });

  it("R12-08 clears only the submitted version draft after saving while switching versions", async () => {
    const { pinia, transport, ai } = await setupAi();
    const app = useAppStore();
    const note1 = makeNote();
    const note2 = makeNote({
      note_id: "note-2",
      markdown: ["# 第二份", "", "- [ ] 另一任务 [00:30]"].join("\n"),
      structured: {
        scene: null,
        tags: [],
        highlights: [],
        terms: [],
        action_items: [
          { text: "另一任务", owner: null, done: false, timestamp_ms: 30_000 },
        ],
      },
    });
    transport.notesBySession["sess-1"] = [note1, note2];
    await ai.loadNotes("sess-1");
    ai.selectedNoteId = note1.note_id;
    ai.setNoteDraft(note2.note_id, "# 第二份草稿");
    const originalUpdate = transport.updateNote.bind(transport);
    let releaseUpdate!: () => void;
    transport.updateNote = async (req) => {
      await new Promise<void>((resolve) => {
        releaseUpdate = resolve;
      });
      return originalUpdate(req);
    };

    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find(".ai-source-textarea").setValue("# 第一份修改后\n\n- [ ] 新任务");
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "保存修改")!.trigger("click");
    await flushPromises();
    expect(ai.savingNote).toBe(true);

    const select = wrapper.find('select[aria-label="切换笔记版本"]');
    await select.setValue(note2.note_id);
    await nextTick();
    await flushPromises();
    expect(ai.selectedNoteId).toBe(note2.note_id);
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 第二份草稿",
    );

    releaseUpdate();
    await flushPromises();
    await nextTick();
    expect(ai.draftForNote(note1.note_id)).toBeNull();
    expect(ai.draftForNote(note2.note_id)?.markdown).toBe("# 第二份草稿");
    expect(ai.selectedNoteId).toBe(note2.note_id);
    expect(wrapper.find(".ai-source-textarea").exists()).toBe(true);
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 第二份草稿",
    );
    expect(app.toasts.some((toast) => toast.message === "笔记修改已保存")).toBe(false);
  });

  it("R12-10 toggles and collapses the regenerate shelf while preserving its settings", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();

    const moreButton = wrapper.findAll("button").find((b) => b.text().includes("更多"))!;
    await moreButton.trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "重新整理")!.trigger("click");
    await nextTick();
    expect(wrapper.find(".ai-regen-shelf").exists()).toBe(true);
    const input = wrapper.find(".ai-regen-input");
    await input.setValue("保留术语");
    await wrapper.findAll("button").find((b) => b.text() === "收起")!.trigger("click");
    await nextTick();
    expect(wrapper.find(".ai-regen-shelf").exists()).toBe(false);

    await moreButton.trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "重新整理")!.trigger("click");
    await nextTick();
    expect((wrapper.find(".ai-regen-input").element as HTMLInputElement).value).toBe("保留术语");

    closeTopOverlay();
    await nextTick();
    await nextTick();
    expect(wrapper.find(".ai-regen-shelf").exists()).toBe(false);
    expect(document.activeElement).toBe(moreButton.element);
  });

  it("R12-09 restores focus to the note area after cancelling delete", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote();
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    const moreButton = wrapper.findAll("button").find((b) => b.text().includes("更多"))!;
    await moreButton.trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "删除此版本")!.trigger("click");
    await flushPromises();
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(true);
    await wrapper
      .findAll('[role="alertdialog"] button')
      .find((b) => b.text() === "取消")!
      .trigger("click");
    await nextTick();
    await nextTick();
    expect(wrapper.find('[role="alertdialog"]').exists()).toBe(false);
    expect(document.activeElement).toBe(moreButton.element);
  });

  it("R12-11 moves focus through preset categories, back navigation, and the first required field", async () => {
    const { pinia, transport, ai } = await setupAi();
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
    await nextTick();
    const category = modal.find('.preset-category-card[data-category="common"]');
    await category.trigger("click");
    await nextTick();
    const firstPreset = modal.find(".preset-grid .preset-card");
    expect(document.activeElement).toBe(firstPreset.element);

    await modal.findAll("button").find((b) => b.text() === "返回分类")!.trigger("click");
    await nextTick();
    expect(document.activeElement).toBe(
      modal.find('.preset-category-card[data-category="common"]').element,
    );

    await modal.find('.preset-category-card[data-category="common"]').trigger("click");
    await nextTick();
    await modal.find(".preset-grid .preset-card").trigger("click");
    await nextTick();
    await flushPromises();
    expect(document.activeElement?.id).toBe("ai-name");
  });
});
