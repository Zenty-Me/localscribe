import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import {
  extractMarkdownTasks,
  matchActionItemsToMarkdownTasks,
  stripInlineEmphasis,
} from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import App from "@/App.vue";
import AiNotePanel from "@/components/AiNotePanel.vue";
import type { AiConfig, SessionNoteRow } from "@/types/protocol";
import { SESSION_ID, makeSegment } from "./support/fixtures";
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

function setupPiniaAndTransport(): {
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
} {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  return { pinia, transport };
}

async function setupAi(): Promise<{
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  ai: ReturnType<typeof useAiStore>;
}> {
  const { pinia, transport } = setupPiniaAndTransport();
  const ai = useAiStore();
  await ai.saveConfig(CONFIG);
  return { pinia, transport, ai };
}

async function openTasksTab(wrapper: ReturnType<typeof mount>): Promise<void> {
  if (wrapper.find(".intel-tasks").exists()) return;
  await wrapper.findAll("button").find((b) => b.text().includes("待办"))!.trigger("click");
  await nextTick();
}

async function saveSource(
  wrapper: ReturnType<typeof mount>,
  markdown: string,
): Promise<void> {
  await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
  await wrapper.find("textarea.ai-source-textarea").setValue(markdown);
  await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
  await flushPromises();
}

describe("round 16 polish regressions", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    document.body.innerHTML = "";
  });

  async function mountApp(): Promise<{
    wrapper: ReturnType<typeof mount>;
    transport: MockTransport;
    ai: ReturnType<typeof useAiStore>;
    history: ReturnType<typeof useHistoryStore>;
    session: ReturnType<typeof useSessionStore>;
  }> {
    const { pinia, transport } = setupPiniaAndTransport();
    await useAppStore().initialize();
    const wrapper = mount(App, {
      attachTo: document.body,
      global: {
        plugins: [pinia],
        stubs: {
          HistoryView: true,
          LiveView: true,
          SettingsView: true,
          AiConfigModal: true,
          ImportVideoModal: true,
          teleport: true,
        },
      },
    });
    wrappers.push(wrapper);
    await flushPromises();
    await nextTick();
    return {
      wrapper,
      transport,
      ai: useAiStore(),
      history: useHistoryStore(),
      session: useSessionStore(),
    };
  }

  it("R16-01 closes silently when no unsaved edits exist", async () => {
    const { transport, wrapper } = await mountApp();
    expect(transport.closeRequestHandlers.size).toBe(1);
    transport.emitCloseRequested();
    await flushPromises();
    expect(transport.confirmWindowCloseCalls).toBe(1);
    expect(wrapper.find(".modal").exists()).toBe(false);
  });

  it("R16-01 blocks close with a summary dialog for non-current drafts and keeps them on cancel", async () => {
    const { transport, wrapper, ai, history } = await mountApp();
    ai.setNoteDraft("note-other", "# 修改后的笔记");
    history.setSegmentDraft(
      "sess-other",
      makeSegment({ session_id: "sess-other", segment_id: "seg-other", text: "原文内容" }),
      "修改后的原文",
    );
    expect(ai.dirtySourceDraftCount).toBe(1);
    expect(history.dirtySegmentDraftCount).toBe(1);
    await nextTick();

    transport.emitCloseRequested();
    await nextTick();
    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(wrapper.findAll(".modal")).toHaveLength(1);
    expect(wrapper.find(".modal").text()).toContain(
      "有 1 份 AI 笔记修改、1 处原文修改尚未保存，退出将丢失这些修改。",
    );
    expect(wrapper.find(".modal").text()).toContain("返回编辑");
    expect(wrapper.find(".modal").text()).toContain("放弃并退出");

    transport.emitCloseRequested();
    await nextTick();
    expect(wrapper.findAll(".modal")).toHaveLength(1);
    expect(transport.confirmWindowCloseCalls).toBe(0);

    await wrapper.findAll(".modal button").find((b) => b.text() === "返回编辑")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.find(".modal").exists()).toBe(false);
    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(ai.hasUnsavedDraft("note-other")).toBe(true);
    expect(history.getSegmentDraft("sess-other", "seg-other")?.text).toBe("修改后的原文");

    transport.emitCloseRequested();
    await nextTick();
    await wrapper.findAll(".modal button").find((b) => b.text() === "放弃并退出")!.trigger("click");
    await flushPromises();
    expect(transport.confirmWindowCloseCalls).toBe(1);
    expect(wrapper.find(".modal").exists()).toBe(false);
  });

  it("R16-01 counts only actually modified live transcript drafts", async () => {
    const { transport, wrapper, session } = await mountApp();
    const segment = makeSegment({ session_id: SESSION_ID, segment_id: "seg-live", text: "原文" });
    session.sessionId = SESSION_ID;
    session.segments = [segment];
    session.startEditingSegment(segment);
    expect(session.hasDirtyEditDraft).toBe(false);

    session.updateEditingText("改后的原文");
    expect(session.hasDirtyEditDraft).toBe(true);
    transport.emitCloseRequested();
    await nextTick();
    expect(wrapper.find(".modal").text()).toContain("有 1 处原文修改尚未保存");
    expect(transport.confirmWindowCloseCalls).toBe(0);
    await wrapper.findAll(".modal button").find((b) => b.text() === "返回编辑")!.trigger("click");
    await nextTick();

    session.updateEditingText(segment.text);
    expect(session.hasDirtyEditDraft).toBe(false);
    transport.emitCloseRequested();
    await flushPromises();
    expect(transport.confirmWindowCloseCalls).toBe(1);
  });

  it("R16-02 matches legacy continuation tasks through title edit, toggle and source deletion", async () => {
    const { pinia, transport, ai } = await setupAi();
    const markdown = ["# 复核", "", "- [ ] 复核合同 [00:11]", "  补齐附件"].join("\n");
    expect(extractMarkdownTasks(markdown)[0]).toMatchObject({
      text: "复核合同 补齐附件",
      timestampMs: 11_000,
      firstLineText: "复核合同",
      plainText: "复核合同 补齐附件",
      plainFirstLineText: "复核合同",
    });
    const note = makeNote({
      markdown,
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "复核合同", owner: "王五", done: false, timestamp_ms: 11_000 },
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

    await saveSource(wrapper, ["# 新标题", "", "- [ ] 复核合同 [00:11]", "  补齐附件"].join("\n"));
    let req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([
      { text: "复核合同 补齐附件", owner: "王五", done: false, timestamp_ms: 11_000 },
    ]);

    await openTasksTab(wrapper);
    await wrapper.find(".intel-tasks input[type='checkbox']").setValue(true);
    await flushPromises();
    await nextTick();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([
      { text: "复核合同 补齐附件", owner: "王五", done: true, timestamp_ms: 11_000 },
    ]);
    expect(req.markdown).toContain("- [x] 复核合同 [00:11]");
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("1/1");

    await saveSource(wrapper, "# 新标题\n\n");
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([]);
  });

  it("R16-02 matches bold tasks through title edit, toggle and source deletion", async () => {
    expect(stripInlineEmphasis("**复核合同**")).toBe("复核合同");
    expect(stripInlineEmphasis("__复核合同__")).toBe("复核合同");
    expect(stripInlineEmphasis("*复核合同*")).toBe("复核合同");
    expect(stripInlineEmphasis("~~复核合同~~")).toBe("复核合同");
    expect(stripInlineEmphasis("`复核合同`")).toBe("复核合同");
    expect(stripInlineEmphasis("**复核合同**，补齐附件")).toBe("复核合同，补齐附件");

    const { pinia, transport, ai } = await setupAi();
    const markdown = ["# 复核", "", "- [ ] **复核合同** [00:11]"].join("\n");
    expect(extractMarkdownTasks(markdown)[0]).toMatchObject({
      text: "**复核合同**",
      timestampMs: 11_000,
      firstLineText: "**复核合同**",
      plainText: "复核合同",
      plainFirstLineText: "复核合同",
    });
    const note = makeNote({
      markdown,
      structured: {
        scene: "技术讨论",
        tags: [],
        highlights: [],
        action_items: [
          { text: "复核合同", owner: "李四", done: false, timestamp_ms: 11_000 },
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
    expect(wrapper.find(".intel-tasks input[type='checkbox']").attributes("disabled")).toBeUndefined();

    await saveSource(wrapper, ["# 新标题", "", "- [ ] **复核合同** [00:11]"].join("\n"));
    let req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([
      { text: "复核合同", owner: "李四", done: false, timestamp_ms: 11_000 },
    ]);

    await openTasksTab(wrapper);
    await wrapper.find(".intel-tasks input[type='checkbox']").setValue(true);
    await flushPromises();
    await nextTick();
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([
      { text: "复核合同", owner: "李四", done: true, timestamp_ms: 11_000 },
    ]);
    expect(req.markdown).toContain("- [x] **复核合同** [00:11]");
    expect(wrapper.find(".intel-pill.active .num").text()).toBe("1/1");

    await saveSource(wrapper, "# 新标题\n\n");
    req = transport.updateNoteRequests.at(-1)!;
    expect(req.structured?.action_items).toEqual([]);
  });

  it("R16-02 never merges fallback matching across timestamps or ambiguous candidates", () => {
    const item = { text: "复核合同", owner: "王五", done: false, timestamp_ms: 11_000 };
    expect(
      matchActionItemsToMarkdownTasks([item], extractMarkdownTasks("- [ ] **复核合同** [00:22]")),
    ).toEqual([null]);
    expect(
      matchActionItemsToMarkdownTasks(
        [item],
        extractMarkdownTasks(
          ["- [ ] 复核合同 [00:11]", "  补齐附件", "- [ ] 复核合同 [00:11]", "  另一附件"].join("\n"),
        ),
      ),
    ).toEqual([null]);
  });
});
