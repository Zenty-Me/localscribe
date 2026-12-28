import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import {
  matchActionItemsToMarkdownTasks,
  extractMarkdownTasks,
  reconcileActionItemsForSourceSave,
} from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import AiNotePanel from "@/components/AiNotePanel.vue";
import LiveView from "@/views/LiveView.vue";
import type { AiConfig, SessionNoteRow } from "@/types/protocol";
import {
  SESSION_ID,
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

describe("round 13 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  it("R13-01 sends the original editing base revision after version switches and replay sync", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const app = useAppStore();
    await app.initialize();
    const session = useSessionStore();
    const segment = makeSegment({
      session_id: SESSION_ID,
      segment_id: "seg-1",
      selected_rev: 2,
      selection_seq: "2",
      revision_count: 2,
      text: "修订二内容",
      start_ms: 0,
      end_ms: 1000,
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10", segment_count: 1, status: "completed" }),
        last_seq: "10",
        segments: [segment],
      }),
    );
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    wrappers.push(wrapper);
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text() === "编辑")!.trigger("click");
    const textarea = wrapper.find("textarea.segment-editor");
    await textarea.setValue("我的草稿");

    emit({
      type: "revision",
      session_id: SESSION_ID,
      seq: "11",
      change: {
        segment_id: "seg-1",
        rev: 1,
        selected_rev: 1,
        selection_seq: "1",
        kind: "manual",
        text: "修订一内容",
        base_rev: null,
      },
    });
    await flushPromises();
    emit({
      type: "revision",
      session_id: SESSION_ID,
      seq: "12",
      change: {
        segment_id: "seg-1",
        rev: 2,
        selected_rev: 2,
        selection_seq: "2",
        kind: "manual",
        text: "修订二内容",
        base_rev: 1,
      },
    });
    await flushPromises();
    expect((wrapper.find("textarea.segment-editor").element as HTMLTextAreaElement).value).toBe("我的草稿");

    transport.editSegmentImpl = async () => ({
      outcome: "conflict",
      conflict: {
        session_id: SESSION_ID,
        segment_id: "seg-1",
        current_rev: 3,
        current_text: "最新版本三",
        selection_seq: "13",
      },
    });
    await wrapper.findAll("button").find((b) => b.text() === "保存")!.trigger("click");
    await flushPromises();

    expect(transport.editSegmentRequests[0]).toMatchObject({
      session_id: SESSION_ID,
      segment_id: "seg-1",
      base_rev: 2,
      expected_selection_seq: "2",
      text: "我的草稿",
    });
    const dialogText = wrapper.find(".modal-hint").text();
    expect(dialogText).toContain("草稿基于修订 #2");
    expect(dialogText).toContain("最新为修订 #3");
  });

  it("R13-02 keeps overview-only action items through toggles and title-only source edits", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 旧标题", "", "- [ ] 任务甲 [00:10]", "- [ ] 任务乙 [00:20]"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "任务甲", owner: "张三", done: false, timestamp_ms: 10_000 },
          { text: "任务乙", owner: null, done: false, timestamp_ms: 20_000 },
          { text: "仅在概览的独有任务", owner: "李四", done: false, timestamp_ms: null },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");

    const toggled = await ai.toggleTaskInNote(note, 1);
    expect(toggled.structured?.action_items).toEqual([
      { text: "任务甲", owner: "张三", done: false, timestamp_ms: 10_000 },
      { text: "任务乙", owner: null, done: true, timestamp_ms: 20_000 },
      { text: "仅在概览的独有任务", owner: "李四", done: false, timestamp_ms: null },
    ]);

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    const current = ai.notesForSession("sess-1")[0];
    await wrapper.find("textarea.ai-source-textarea").setValue(
      ["# 新标题", "", "- [ ] 任务甲 [00:10]", "- [x] 任务乙 [00:20]"].join("\n"),
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();

    const saved = transport.updateNoteRequests.at(-1)!;
    expect(saved.markdown).toContain("# 新标题");
    expect(saved.structured?.action_items).toEqual(current.structured?.action_items);

    const noTasksNote = makeNote({
      note_id: "note-2",
      markdown: "# 只有标题\n\n没有待办",
      structured: {
        scene: null,
        tags: [],
        highlights: [],
        action_items: [
          { text: "概览项一", owner: "甲", done: true, timestamp_ms: null },
          { text: "概览项二", owner: null, done: false, timestamp_ms: 30_000 },
        ],
        terms: [],
      },
    });
    const reconciled = reconcileActionItemsForSourceSave(
      noTasksNote.markdown,
      "# 改后的标题\n\n依然没有待办",
      noTasksNote.structured!.action_items,
    );
    expect(reconciled).toEqual(noTasksNote.structured!.action_items);
  });

  it("R13-03 matches same-text tasks by timestamp without swapping owners", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 跟进", "", "- [ ] 跟进 [00:11]", "- [ ] 跟进 [00:22]"].join("\n"),
      structured: {
        scene: null,
        tags: [],
        highlights: [],
        action_items: [
          { text: "跟进", owner: "甲", done: false, timestamp_ms: 11_000 },
          { text: "跟进", owner: "乙", done: false, timestamp_ms: 22_000 },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const mapping = matchActionItemsToMarkdownTasks(
      note.structured!.action_items,
      extractMarkdownTasks(note.markdown),
    );
    expect(mapping).toEqual([0, 1]);

    const updated = await ai.toggleActionItemInNote(note, 1);
    expect(updated.markdown).toContain("- [ ] 跟进 [00:11]");
    expect(updated.markdown).toContain("- [x] 跟进 [00:22]");
    expect(updated.structured?.action_items).toEqual([
      { text: "跟进", owner: "甲", done: false, timestamp_ms: 11_000 },
      { text: "跟进", owner: "乙", done: true, timestamp_ms: 22_000 },
    ]);

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue(
      ["# 跟进标题", "", "- [x] 跟进 [00:11]", "- [x] 跟进 [00:22]"].join("\n"),
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    const saved = transport.updateNoteRequests.at(-1)!;
    expect(saved.structured?.action_items.map((item) => item.owner)).toEqual(["甲", "乙"]);
    expect(saved.structured?.action_items.map((item) => item.timestamp_ms)).toEqual([11_000, 22_000]);
  });

  it("R13-04 keeps reversed overview order and native checkbox state after toggles", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 会议纪要", "", "- [ ] 任务甲 [00:10]", "- [ ] 任务乙 [00:20]"].join("\n"),
      structured: {
        scene: null,
        tags: [],
        highlights: [],
        action_items: [
          { text: "任务乙", owner: "乙", done: false, timestamp_ms: 20_000 },
          { text: "任务甲", owner: "甲", done: false, timestamp_ms: 10_000 },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试记录", segmentCount: 2, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
    await nextTick();

    const overviewBoxes = () =>
      wrapper.findAll(".intel-tasks input[type='checkbox']").map(
        (box) => (box.element as HTMLInputElement).checked,
      );
    const bodyBoxes = () =>
      wrapper.findAll("input.md-task-check").map(
        (box) => (box.element as HTMLInputElement).checked,
      );
    expect(overviewBoxes()).toEqual([false, false]);
    expect(bodyBoxes()).toEqual([false, false]);

    await wrapper.findAll(".intel-tasks input[type='checkbox']")[0].setValue(true);
    await flushPromises();
    await nextTick();
    expect(overviewBoxes()).toEqual([true, false]);
    expect(bodyBoxes()).toEqual([false, true]);
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("1/2");
    expect(ai.notesForSession("sess-1")[0].structured?.action_items.map((i) => i.text)).toEqual([
      "任务乙",
      "任务甲",
    ]);

    await wrapper.findAll(".intel-tasks input[type='checkbox']")[1].setValue(true);
    await flushPromises();
    await nextTick();
    expect(overviewBoxes()).toEqual([true, true]);
    expect(bodyBoxes()).toEqual([true, true]);
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("2/2");
    expect(ai.notesForSession("sess-1")[0].markdown).toContain("- [x] 任务甲 [00:10]");
    expect(ai.notesForSession("sess-1")[0].markdown).toContain("- [x] 任务乙 [00:20]");
  });
});
