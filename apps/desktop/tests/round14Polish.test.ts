import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import {
  extractMarkdownTasks,
  matchActionItemsToMarkdownTasks,
  setMarkdownTask,
} from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import AiNotePanel from "@/components/AiNotePanel.vue";
import type { AiConfig, SessionNoteRow } from "@/types/protocol";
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
    markdown: "# 会议纪要",
    structured: {
      scene: "技术讨论",
      tags: [],
      highlights: [],
      action_items: [],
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

async function openTasksTab(wrapper: ReturnType<typeof mount>): Promise<void> {
  await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
  await nextTick();
}

describe("round 14 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  it("R14-01 keeps duplicate same-name tasks at two items through toggles and title edits", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "发送周报", owner: "甲", done: false, timestamp_ms: null },
          { text: "发送周报", owner: "乙", done: false, timestamp_ms: null },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    expect(
      matchActionItemsToMarkdownTasks(
        note.structured!.action_items,
        extractMarkdownTasks(note.markdown),
      ),
    ).toEqual([null, null]);

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "周会", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await openTasksTab(wrapper);
    const overviewBoxes = wrapper.findAll(".intel-tasks input[type='checkbox']");
    expect(overviewBoxes.map((box) => box.attributes("disabled"))).toEqual([
      expect.any(String),
      expect.any(String),
    ]);

    const bodyBoxes = () => wrapper.findAll("input.md-task-check");
    await bodyBoxes()[0].setValue(true);
    await flushPromises();
    await nextTick();
    let req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([true, false]);
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([true, false]);
    expect(req.structured?.action_items).toHaveLength(2);

    await bodyBoxes()[1].setValue(true);
    await flushPromises();
    await nextTick();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([true, true]);
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([true, true]);
    expect(req.structured?.action_items).toHaveLength(2);

    await bodyBoxes()[0].setValue(false);
    await flushPromises();
    await nextTick();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([false, true]);
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([false, true]);
    expect(req.structured?.action_items).toHaveLength(2);

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue(
      ["# 周报跟进", "", "- [ ] 发送周报", "- [x] 发送周报"].join("\n"),
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toHaveLength(2);
    expect(req.structured?.action_items.map((item) => item.owner)).toEqual(["甲", "乙"]);
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([false, true]);
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([false, true]);
  });

  it("R14-01 converts an overview-only item into the new source task without duplicating the owner", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "发送周报", owner: "甲", done: false, timestamp_ms: null },
          { text: "发送周报", owner: "乙", done: false, timestamp_ms: null },
          { text: "签合同", owner: "丙", done: false, timestamp_ms: 44_000 },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "周会", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue(
      ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报", "- [ ] 签合同 [00:44]"].join("\n"),
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    const req = transport.updateNoteRequests.at(-1)!;
    const items = req.structured?.action_items ?? [];
    expect(items).toHaveLength(3);
    expect(items.filter((item) => item.owner === "丙")).toHaveLength(1);
    const contract = items.find((item) => item.text === "签合同");
    expect(contract).toEqual({
      text: "签合同",
      owner: "丙",
      done: false,
      timestamp_ms: 44_000,
    });
    expect(items.filter((item) => item.text === "发送周报")).toHaveLength(2);
    const mapping = matchActionItemsToMarkdownTasks(items, extractMarkdownTasks(req.markdown));
    expect(mapping.slice(0, 2)).toEqual([null, null]);
    expect(mapping[2]).toBe(2);
  });

  it("R14-02 normalizes legacy timestamp-in-text action items for toggling and source deletion", async () => {
    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 旧笔记", "", "- [ ] Follow up [00:11]"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "Follow up [00:11]", owner: "张三", done: false, timestamp_ms: null },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "旧笔记", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await openTasksTab(wrapper);
    const overviewBox = wrapper.find(".intel-tasks input[type='checkbox']");
    expect(overviewBox.attributes("disabled")).toBeUndefined();
    expect((overviewBox.element as HTMLInputElement).checked).toBe(false);

    await overviewBox.setValue(true);
    await flushPromises();
    await nextTick();
    let req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([
      { text: "Follow up", owner: "张三", done: true, timestamp_ms: 11_000 },
    ]);
    expect(req.markdown).toContain("- [x] Follow up [00:11]");
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("1/1");

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue("# 旧笔记\n\n");
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toHaveLength(0);
  });

  it("R14-03 respects explicit targetDone and only changes the clicked item", async () => {
    const { pinia, transport, ai } = await setupAi();
    expect(setMarkdownTask("- [ ] A\n- [x] B", 0, true)).toBe("- [x] A\n- [x] B");
    expect(setMarkdownTask("- [x] A\n- [x] B", 0, false)).toBe("- [ ] A\n- [x] B");

    const checkedNote = makeNote({
      markdown: ["# 取消勾选", "", "- [ ] 已勾概览任务"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "已勾概览任务", owner: null, done: true, timestamp_ms: null },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [checkedNote];
    await ai.loadNotes("sess-1");
    const first = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(first);
    await flushPromises();
    await openTasksTab(first);
    const checkedOverview = first.find(".intel-tasks input[type='checkbox']");
    expect((checkedOverview.element as HTMLInputElement).checked).toBe(true);
    await checkedOverview.setValue(false);
    await flushPromises();
    await nextTick();
    let req = transport.updateNoteRequests.at(-1)!;
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([false]);
    expect(req.markdown).toContain("- [ ] 已勾概览任务");
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([false]);
    expect((first.find(".intel-tasks input[type='checkbox']").element as HTMLInputElement).checked).toBe(false);
    expect((first.find("input.md-task-check").element as HTMLInputElement).checked).toBe(false);

    const twoTaskNote = makeNote({
      note_id: "note-2",
      markdown: ["# 第二项", "", "- [ ] 第一项", "- [ ] 第二项"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "第一项", owner: null, done: false, timestamp_ms: null },
          { text: "第二项", owner: "乙", done: true, timestamp_ms: null },
        ],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [checkedNote, twoTaskNote];
    await ai.loadNotes("sess-1");
    ai.selectedNoteId = twoTaskNote.note_id;
    const second = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "测试", segmentCount: 1, hasVideoSource: false },
      global: { plugins: [pinia] },
    });
    wrappers.push(second);
    await flushPromises();
    await openTasksTab(second);
    const secondBoxes = second.findAll(".intel-tasks input[type='checkbox']");
    expect((secondBoxes[0].element as HTMLInputElement).checked).toBe(false);
    expect((secondBoxes[1].element as HTMLInputElement).checked).toBe(true);
    await secondBoxes[0].setValue(true);
    await flushPromises();
    await nextTick();
    req = transport.updateNoteRequests.at(-1)!;
    expect(extractMarkdownTasks(req.markdown).map((task) => task.done)).toEqual([true, false]);
    expect(req.structured?.action_items.map((item) => item.done)).toEqual([true, true]);
    expect(req.structured?.action_items[1]).toEqual({
      text: "第二项",
      owner: "乙",
      done: true,
      timestamp_ms: null,
    });
  });
});
