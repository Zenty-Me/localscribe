import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import HistoryView from "@/views/HistoryView.vue";
import type { AiConfig, SessionNoteRow } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import { makeSegment, makeSession, makeSnapshot } from "./support/fixtures";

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
};

function makeNote(): SessionNoteRow {
  return {
    note_id: "note-1",
    session_id: "sess-1",
    title: "AI 架构复盘",
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "核心摘要",
    markdown: "# AI 架构复盘\n\n## 正文",
    structured: {
      scene: "技术讨论",
      tags: [],
      highlights: ["要点"],
      action_items: [],
      terms: [],
    },
    custom_instruction: null,
    source_last_seq: "1",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
  };
}

async function mountHistoryView(): Promise<{
  wrapper: ReturnType<typeof mount>;
  transport: MockTransport;
  ai: ReturnType<typeof useAiStore>;
}> {
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  transport.aiConfig = CONFIG;
  const session = makeSession({ status: "completed", segment_count: 1 });
  transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
  transport.snapshotQueue.push(
    makeSnapshot({ session, segments: [makeSegment({ session_id: "sess-1" })] }),
  );
  transport.notesBySession["sess-1"] = [makeNote()];
  const wrapper = mount(HistoryView, {
    global: { plugins: [pinia], stubs: { teleport: true } },
  });
  await flushPromises();
  await flushPromises();
  return { wrapper, transport, ai: useAiStore() };
}

describe("HistoryView polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    setIpcTransport(null);
  });

  it("keeps unsaved markdown draft when switching between transcript and AI note views", async () => {
    const { wrapper } = await mountHistoryView();
    mounted = wrapper;
    expect(wrapper.find(".note-pane-scroll").exists()).toBe(true);
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    const textarea = wrapper.find(".ai-source-textarea");
    await textarea.setValue("# 未保存草稿");
    await wrapper.findAll("button").find((b) => b.text() === "原文")!.trigger("click");
    expect(wrapper.find(".transcript-pane").isVisible()).toBe(true);
    expect(wrapper.find(".ai-source-textarea").exists()).toBe(true);
    await wrapper.findAll("button").find((b) => b.text() === "AI 笔记")!.trigger("click");
    expect(wrapper.find(".note-pane-scroll").isVisible()).toBe(true);
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 未保存草稿",
    );
  });

  it("shows the overwrite confirmation in AI note and split views", async () => {
    const { wrapper, ai } = await mountHistoryView();
    mounted = wrapper;
    expect(wrapper.find(".note-pane-scroll").isVisible()).toBe(true);
    ai.pendingNoteOverwrite = {
      noteId: "note-1",
      grantId: "g-1",
      path: "C:\\exports\\note.md",
    };
    await flushPromises();
    expect(wrapper.find(".modal-title").text()).toContain("已存在，覆盖后无法恢复");
    expect(wrapper.find(".modal").text()).toContain("C:\\exports\\note.md");
    ai.cancelNoteOverwrite();
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "对照")!.trigger("click");
    ai.pendingNoteOverwrite = {
      noteId: "note-1",
      grantId: "g-1",
      path: "C:\\exports\\note.md",
    };
    await flushPromises();
    expect(wrapper.find(".modal-title").text()).toContain("已存在，覆盖后无法恢复");
    expect(wrapper.find(".modal").text()).toContain("C:\\exports\\note.md");
  });
});
