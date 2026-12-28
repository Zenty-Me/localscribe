import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import {
  extractMarkdownTasks,
  matchActionItemsToMarkdownTasks,
  normalizeActionItemForMatch,
  reconcileActionItemsForSourceSave,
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

describe("round 15 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  it("R15-01 globally prioritizes exact (text, timestamp) matching over overview-only merging", () => {
    const previousItems = [
      { text: "跟进", owner: "甲", done: false, timestamp_ms: 11_000 },
      { text: "跟进", owner: "乙", done: true, timestamp_ms: 22_000 },
    ];
    const previousMarkdown = ["# 跟进", "", "- [ ] 跟进 [00:11]"].join("\n");

    const added = reconcileActionItemsForSourceSave(
      previousMarkdown,
      ["# 跟进", "", "- [ ] 跟进 [00:11]", "- [ ] 跟进 [00:33]"].join("\n"),
      previousItems,
    );
    expect(added).toHaveLength(3);
    expect(added).toEqual([
      { text: "跟进", owner: "甲", done: false, timestamp_ms: 11_000 },
      { text: "跟进", owner: null, done: false, timestamp_ms: 33_000 },
      { text: "跟进", owner: "乙", done: true, timestamp_ms: 22_000 },
    ]);

    const retimed = reconcileActionItemsForSourceSave(
      previousMarkdown,
      ["# 跟进", "", "- [ ] 跟进 [00:22]"].join("\n"),
      previousItems,
    );
    expect(retimed).toHaveLength(1);
    expect(retimed[0]).toMatchObject({
      text: "跟进",
      owner: "乙",
      timestamp_ms: 22_000,
    });

    const withDuplicates = reconcileActionItemsForSourceSave(
      ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报"].join("\n"),
      ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报", "- [ ] 签合同 [00:44]"].join("\n"),
      [
        { text: "发送周报", owner: "甲", done: false, timestamp_ms: null },
        { text: "发送周报", owner: "乙", done: false, timestamp_ms: null },
        { text: "签合同", owner: "丙", done: false, timestamp_ms: 44_000 },
      ],
    );
    expect(withDuplicates).toHaveLength(3);
    expect(withDuplicates.filter((item) => item.owner === "丙")).toEqual([
      { text: "签合同", owner: "丙", done: false, timestamp_ms: 44_000 },
    ]);
    expect(withDuplicates.filter((item) => item.text === "发送周报")).toHaveLength(2);
  });

  it("R15-02 toggleTaskInNote fills every unmatched body task in source order", async () => {
    const { transport, ai } = await setupAi();
    const note = makeNote({
      markdown: ["# 待办", "", "- [ ] A", "- [ ] B", "- [ ] C"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [{ text: "A", owner: "甲", done: false, timestamp_ms: null }],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [note];
    await ai.loadNotes("sess-1");

    const first = await ai.toggleTaskInNote(note, 0, true);
    expect(first.structured?.action_items).toEqual([
      { text: "A", owner: "甲", done: true, timestamp_ms: null },
      { text: "B", owner: null, done: false, timestamp_ms: null },
      { text: "C", owner: null, done: false, timestamp_ms: null },
    ]);
    expect(first.structured?.action_items.filter((item) => item.done)).toHaveLength(1);
    expect(first.structured?.action_items).toHaveLength(3);

    const duplicateNote = makeNote({
      note_id: "note-2",
      markdown: ["# 周报", "", "- [ ] 发送周报", "- [ ] 发送周报", "- [ ] 跟进"].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [{ text: "跟进", owner: "李四", done: false, timestamp_ms: null }],
        terms: [],
      },
    });
    transport.notesBySession["sess-1"] = [duplicateNote];
    await ai.loadNotes("sess-1");

    const toggledOn = await ai.toggleTaskInNote(duplicateNote, 1, true);
    expect(toggledOn.structured?.action_items).toHaveLength(3);
    expect(toggledOn.structured?.action_items.filter((item) => item.done)).toHaveLength(1);
    expect(
      toggledOn.structured?.action_items
        .filter((item) => item.text === "发送周报")
        .map((item) => item.done),
    ).toEqual([false, true]);
    expect(toggledOn.structured?.action_items.find((item) => item.text === "跟进")).toEqual({
      text: "跟进",
      owner: "李四",
      done: false,
      timestamp_ms: null,
    });

    const toggledOff = await ai.toggleTaskInNote(toggledOn, 1, false);
    expect(toggledOff.structured?.action_items).toHaveLength(3);
    expect(toggledOff.structured?.action_items.every((item) => !item.done)).toBe(true);
    expect(extractMarkdownTasks(toggledOff.markdown).every((task) => !task.done)).toBe(true);
  });

  it("R15-03 preserves structured done unless the source checkbox marker actually changes", () => {
    const previousItems = [
      { text: "A", owner: "甲", done: true, timestamp_ms: 10_000 },
      { text: "B", owner: "乙", done: true, timestamp_ms: 20_000 },
    ];
    const previousMarkdown = ["# 标题", "", "- [ ] A [00:10]", "- [ ] B [00:20]"].join("\n");

    const titleOnly = reconcileActionItemsForSourceSave(
      previousMarkdown,
      ["# 新标题", "", "- [ ] A [00:10]", "- [ ] B [00:20]"].join("\n"),
      previousItems,
    );
    expect(titleOnly.map((item) => item.done)).toEqual([true, true]);

    const explicitUncheck = reconcileActionItemsForSourceSave(
      ["# 标题", "", "- [x] A [00:10]", "- [x] B [00:20]"].join("\n"),
      ["# 标题", "", "- [x] A [00:10]", "- [ ] B [00:20]"].join("\n"),
      previousItems,
    );
    expect(explicitUncheck.map((item) => item.done)).toEqual([true, false]);

    const explicitCheck = reconcileActionItemsForSourceSave(
      ["# 标题", "", "- [ ] A", "- [ ] B"].join("\n"),
      ["# 标题", "", "- [ ] A", "- [x] B"].join("\n"),
      previousItems.map((item) => ({ ...item, done: false, timestamp_ms: null })),
    );
    expect(explicitCheck.map((item) => item.done)).toEqual([false, true]);
  });

  it("R15-04 strips residual timestamps from legacy structured items with timestamp_ms and keeps deletion working", async () => {
    expect(
      normalizeActionItemForMatch({
        text: "复核合同 [00:22]",
        owner: "王五",
        done: false,
        timestamp_ms: 11_000,
      }),
    ).toEqual({
      text: "复核合同",
      owner: "王五",
      done: false,
      timestamp_ms: 11_000,
    });

    const { pinia, transport, ai } = await setupAi();
    const note = makeNote({
      markdown: [
        "# 复核",
        "",
        "- [ ] 复核合同 [00:22]",
        "  补充条款 [00:33]",
      ].join("\n"),
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          {
            text: "复核合同 [00:22] 补充条款 [00:33]",
            owner: "王五",
            done: false,
            timestamp_ms: 11_000,
          },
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
    ).toEqual([0]);

    const wrapper = mount(AiNotePanel, {
      props: { sessionId: "sess-1", sessionTitle: "复核", segmentCount: 1, hasVideoSource: false },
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
      {
        text: "复核合同 补充条款",
        owner: "王五",
        done: true,
        timestamp_ms: 22_000,
      },
    ]);
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("1/1");

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find("textarea.ai-source-textarea").setValue("# 复核\n\n");
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([]);
  });
});
