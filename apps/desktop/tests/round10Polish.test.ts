import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import App from "@/App.vue";
import HistoryView from "@/views/HistoryView.vue";
import type { SessionNoteRow } from "@/types/protocol";
import { makeSegment, makeSession, makeSnapshot } from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";

function makeNote(sessionId: string): SessionNoteRow {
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
  };
}

function setupDelayedHistory(): {
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  resolveNotes: () => void;
  resolveLoad: { fn: (() => void) | null };
} {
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
  transport.snapshotQueue.push(makeSnapshot({ session, segments: [segment] }));
  const resolveLoad: { fn: (() => void) | null } = { fn: null };
  transport.listNotes = (req) =>
    new Promise<SessionNoteRow[]>((resolve) => {
      resolveLoad.fn = () => resolve([makeNote(req.session_id)]);
    });
  return {
    pinia,
    transport,
    resolveNotes: () => resolveLoad.fn?.(),
    resolveLoad,
  };
}

describe("round 10 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
  });

  it("R10-01 keeps an in-progress transcript edit when delayed notes arrive", async () => {
    const { pinia, resolveNotes, resolveLoad } = setupDelayedHistory();
    const wrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    await nextTick();
    expect(resolveLoad.fn).not.toBeNull();

    const editButton = wrapper.findAll("button").find((b) => b.text() === "编辑")!;
    await editButton.trigger("click");
    await nextTick();
    const textarea = wrapper.find("textarea.segment-editor");
    expect(textarea.exists()).toBe(true);
    (textarea.element as HTMLTextAreaElement).focus();

    resolveNotes();
    await flushPromises();
    await nextTick();

    expect(wrapper.find('[role="tab"][aria-selected="true"]').text()).toBe("原文");
    expect(wrapper.find("textarea.segment-editor").exists()).toBe(true);
    expect(document.activeElement).toBe(textarea.element);
  });

  it("R10-01 keeps an explicit transcript tab when delayed notes arrive", async () => {
    const { pinia, resolveNotes, resolveLoad } = setupDelayedHistory();
    const wrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    await nextTick();
    expect(resolveLoad.fn).not.toBeNull();

    const transcriptTab = wrapper
      .findAll('[role="tab"]')
      .find((b) => b.text() === "原文")!;
    await transcriptTab.trigger("click");

    resolveNotes();
    await flushPromises();
    await nextTick();

    expect(wrapper.find('[role="tab"][aria-selected="true"]').text()).toBe("原文");
  });

  it("R10-02 returns focus to the export button after closing the overwrite flow", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const session = makeSession({
      id: "sess-b",
      title: "导出测试",
      status: "completed",
      segment_count: 1,
      last_seq: "1",
    });
    const segment = makeSegment({
      session_id: "sess-b",
      segment_id: "seg-b",
      text: "第一段原文",
      start_ms: 0,
      end_ms: 1200,
    });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session, segments: [segment] }));
    transport.exportTargetQueue.push({
      grant_id: "grant-export",
      display_name: "导出测试.txt",
      exists: true,
    });
    transport.exportSessionImpl = async () => {
      throw makeAppError("export_target_exists", "export", "目标文件已存在");
    };
    const wrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    await nextTick();

    const exportButton = wrapper
      .findAll("button")
      .find((b) => b.text().replace(/\s+/g, "").startsWith("导出"))!;
    await exportButton.trigger("click");
    await nextTick();
    await wrapper
      .findAll("button")
      .find((b) => b.text().includes("导出原文（Markdown / TXT / JSON / SRT）"))!
      .trigger("click");
    await nextTick();
    await wrapper
      .findAll("button")
      .find((b) => b.text() === "原文纯文本 (.txt)")!
      .trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.find(".modal").text()).toContain("已存在，覆盖后无法恢复原文件");

    const cancel = wrapper.findAll(".modal button").find((b) => b.text() === "取消")!;
    await cancel.trigger("click");
    await flushPromises();
    await nextTick();
    await nextTick();
    expect(document.activeElement).toBe(exportButton.element);
  });

  it("R10-02 returns focus to the more button after cancelling delete", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const session = makeSession({
      id: "sess-c",
      title: "删除测试",
      status: "completed",
      segment_count: 1,
      last_seq: "1",
    });
    const segment = makeSegment({
      session_id: "sess-c",
      segment_id: "seg-c",
      text: "第一段原文",
      start_ms: 0,
      end_ms: 1200,
    });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(makeSnapshot({ session, segments: [segment] }));
    const wrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    await nextTick();

    const moreButton = wrapper.find('button[aria-label="更多操作"]');
    await moreButton.trigger("click");
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "删除记录")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.find(".modal").text()).toContain("删除记录");
    await wrapper.findAll(".modal button").find((b) => b.text() === "取消")!.trigger("click");
    await flushPromises();
    await nextTick();
    await nextTick();
    expect(document.activeElement).toBe(moreButton.element);
  });

  it("R10-04 uses the visible cancel label as the sidebar button accessible name", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    await useAppStore().initialize();
    const ai = useAiStore();
    ai.importingVideo = true;
    ai.importProgressMessage = "正在解析视频…";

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
    mounted = wrapper;
    await nextTick();
    await flushPromises();
    await nextTick();
    const button = () => wrapper.find(".sidebar-task-foot button");
    expect(button().text()).toBe("取消");
    expect(button().attributes("aria-label")).toBeUndefined();

    ai.cancelImportError = "未能取消，仍在等待导入结果";
    await nextTick();
    expect(button().text()).toBe("重试取消");
    expect(button().attributes("aria-label")).toBeUndefined();

    ai.cancelImportError = null;
    ai.cancellingVideoImport = true;
    await nextTick();
    expect(button().text()).toBe("正在取消…");
    expect(button().attributes("aria-label")).toBeUndefined();
    expect(button().attributes("disabled")).toBeDefined();
  });
});
