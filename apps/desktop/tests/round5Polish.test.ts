import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import HistoryView from "@/views/HistoryView.vue";
import LiveView from "@/views/LiveView.vue";
import App from "@/App.vue";
import type { AiConfig, EditSegmentOutcome, SessionNoteRow } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import {
  SESSION_ID,
  makeActive,
  makeLevel,
  makeMetrics,
  makeRevision,
  makeSegment,
  makeSession,
  makeSnapshot,
  makeStatus,
} from "./support/fixtures";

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
    session_id: SESSION_ID,
    title: "AI 架构复盘",
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "核心摘要",
    markdown: "# AI 架构复盘\n\n## 正文",
    structured: null,
    custom_instruction: null,
    source_last_seq: "1",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
  };
}

async function setupApp(): Promise<{
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  app: ReturnType<typeof useAppStore>;
}> {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  const app = useAppStore();
  await app.initialize();
  return { pinia, transport, app };
}

describe("round 5 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    setIpcTransport(null);
    localStorage.clear();
    document.body.innerHTML = "";
  });

  it("R5-01 blocks new recordings while unsaved captions exist and refreshes after retry save", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10", segment_count: 1 }),
        last_seq: "10",
        segments: [makeSegment()],
      }),
    );
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "10",
        saved_count: 1,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 2,
      },
    });
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    mounted = wrapper;
    await flushPromises();

    expect(wrapper.find(".complete-bridge").exists()).toBe(false);
    expect(wrapper.find(".recorder-blocked").text()).toContain(
      "请先处理未保存的 2 段文字后再开始新录音",
    );
    const startButton = wrapper
      .findAll("button")
      .find((button) => button.text().includes("开始录音"));
    expect(startButton).toBeTruthy();
    expect(startButton!.attributes("disabled")).toBeDefined();
    expect(wrapper.find(".unsaved-bar").text()).toContain("已保存 1 段，另有 2 段未保存");

    transport.statusPayload = makeStatus({
      state: "idle",
      unsaved_count: 1,
      metrics: makeMetrics({ saved_segments: 2, unsaved_segments: 1, gap_count: 0 }),
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "11", segment_count: 2 }),
        last_seq: "11",
        segments: [makeSegment(), makeSegment({ segment_id: "seg-2", created_seq: "3", text: "第二段字幕" })],
      }),
    );
    await wrapper
      .findAll("button")
      .find((button) => button.text().includes("重试保存"))!
      .trigger("click");
    await flushPromises();
    expect(wrapper.find(".unsaved-bar").text()).toContain("已保存 2 段，另有 1 段未保存");
    expect(wrapper.find(".complete-bridge").exists()).toBe(false);
    expect(wrapper.find(".recorder-blocked").text()).toContain("1 段文字");

    transport.statusPayload = makeStatus({
      state: "idle",
      unsaved_count: 0,
      metrics: makeMetrics({ saved_segments: 3, unsaved_segments: 0, gap_count: 0 }),
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "12", segment_count: 3 }),
        last_seq: "12",
        segments: [
          makeSegment(),
          makeSegment({ segment_id: "seg-2", created_seq: "3", text: "第二段字幕" }),
          makeSegment({ segment_id: "seg-3", created_seq: "4", text: "第三段字幕" }),
        ],
      }),
    );
    await wrapper
      .findAll("button")
      .find((button) => button.text().includes("重试保存"))!
      .trigger("click");
    await flushPromises();
    expect(wrapper.find(".unsaved-bar").exists()).toBe(false);
    expect(wrapper.find(".complete-bridge").text()).toContain("转写文字已保存，共 3 段");
    expect(wrapper.find(".recorder-blocked").exists()).toBe(false);
    expect(
      wrapper.findAll("button").find((button) => button.text().includes("开始录音"))!.attributes(
        "disabled",
      ),
    ).toBeUndefined();
  });

  it("R8-02 keeps export locked until a failed post-save snapshot is refreshed", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10", segment_count: 1 }),
        last_seq: "10",
        segments: [makeSegment()],
      }),
    );
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "10",
        saved_count: 1,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 1,
      },
    });
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    mounted = wrapper;
    await flushPromises();

    transport.statusPayload = makeStatus({
      state: "idle",
      unsaved_count: 0,
      metrics: makeMetrics({ saved_segments: 2, unsaved_segments: 0, gap_count: 0 }),
    });
    const originalGetSnapshot = transport.getSnapshot.bind(transport);
    transport.getSnapshot = async () => {
      throw new Error("snapshot unavailable");
    };
    await wrapper
      .findAll("button")
      .find((button) => button.text().includes("重试保存"))!
      .trigger("click");
    await flushPromises();

    expect(session.snapshotSyncPending).toBe(true);
    expect(wrapper.find(".snapshot-sync-bar").exists()).toBe(true);
    const exportButton = wrapper.findAll("button").find((button) => button.text().includes("导出"))!;
    expect(exportButton.attributes("disabled")).toBeDefined();

    transport.getSnapshot = originalGetSnapshot;
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "12", segment_count: 2 }),
        last_seq: "12",
        segments: [
          makeSegment(),
          makeSegment({ segment_id: "seg-2", created_seq: "3", text: "第二段字幕" }),
        ],
      }),
    );
    await wrapper
      .findAll("button")
      .find((button) => button.text().includes("刷新状态"))!
      .trigger("click");
    await flushPromises();

    expect(session.snapshotSyncPending).toBe(false);
    expect(wrapper.find(".snapshot-sync-bar").exists()).toBe(false);
    expect(wrapper.find(".complete-bridge").text()).toContain("转写文字已保存，共 2 段");
    const exportAfter = wrapper.findAll("button").find((button) => button.text().includes("导出"))!;
    expect(exportAfter.attributes("disabled")).toBeUndefined();
  });

  it("R5-02 keeps live editing drafts across remounts and protects dirty drafts from row switching", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    const segments = [1, 2, 3].map((index) =>
      makeSegment({
        segment_id: `seg-${index}`,
        start_ms: index * 1000,
        end_ms: index * 1000 + 900,
        created_seq: String(index + 1),
        selection_seq: String(index + 1),
        text: `第${index}段`,
      }),
    );
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "5", segment_count: 3 }),
        last_seq: "5",
        segments,
      }),
    );
    await session.attach(SESSION_ID);

    const first = mount(LiveView, { global: { plugins: [pinia] } });
    await flushPromises();
    const editButtons = first.findAll("button").filter((button) => button.text() === "编辑");
    await editButtons[0].trigger("click");
    await first.find("textarea[aria-label='编辑段落']").setValue("正在修改的第一段");
    expect(session.editingDraft).toMatchObject({
      sessionId: SESSION_ID,
      segmentId: "seg-1",
      text: "正在修改的第一段",
    });
    first.unmount();

    const remounted = mount(LiveView, { global: { plugins: [pinia] } });
    mounted = remounted;
    await flushPromises();
    const textarea = remounted.find("textarea[aria-label='编辑段落']");
    expect(textarea.exists()).toBe(true);
    expect((textarea.element as HTMLTextAreaElement).value).toBe("正在修改的第一段");

    const otherEdit = remounted
      .findAll("li.live-transcript-row")
      .find((row) => row.text().includes("第2段"))!
      .find("button");
    await otherEdit.trigger("click");
    await flushPromises();
    expect(session.editingDraft?.segmentId).toBe("seg-1");
    expect(useAppStore().toasts.at(-1)?.message).toContain("未保存修改");

    transport.editSegmentImpl = async (req): Promise<EditSegmentOutcome> => {
      const updated = makeSegment({
        segment_id: req.segment_id,
        text: req.text,
        selected_rev: 2,
        selection_seq: "9",
        revision_count: 2,
      });
      return {
        outcome: "updated",
        segment: updated,
        revision: makeRevision({ rev: 2, text: req.text }),
        last_seq: "9",
      };
    };
    await remounted
      .findAll("button")
      .find((button) => button.text() === "保存")!
      .trigger("click");
    await flushPromises();
    expect(session.editingDraft).toBeNull();
  });

  it("R5-02 keeps the edited segment visible after 81+ captions arrive", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    const segments = Array.from({ length: 85 }, (_, index) =>
      makeSegment({
        segment_id: `seg-${index + 1}`,
        start_ms: (index + 1) * 1000,
        end_ms: (index + 1) * 1000 + 900,
        created_seq: String(index + 2),
        selection_seq: String(index + 2),
        text: `第${index + 1}段字幕`,
      }),
    );
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "90", segment_count: 85 }),
        last_seq: "90",
        segments,
      }),
    );
    await session.attach(SESSION_ID);
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    mounted = wrapper;
    await flushPromises();

    const rows = wrapper.findAll("li.live-transcript-row");
    expect(rows).toHaveLength(80);
    await rows[0].find("button").trigger("click");
    await wrapper.find("textarea[aria-label='编辑段落']").setValue("最早一行的草稿");
    await nextTick();

    session.segments = [
      ...session.segments,
      makeSegment({
        segment_id: "seg-86",
        start_ms: 86000,
        end_ms: 86900,
        created_seq: "100",
        selection_seq: "100",
        text: "第86段字幕",
      }),
    ];
    await nextTick();
    const editingRow = wrapper.findAll("li.live-transcript-row")[0];
    expect(editingRow.text()).toContain("00:06");
    const textarea = editingRow.find("textarea[aria-label='编辑段落']");
    expect(textarea.exists()).toBe(true);
    expect((textarea.element as HTMLTextAreaElement).value).toBe("最早一行的草稿");
  });

  it("R5-04 applies explicit transcript navigation after snapshots and notes load", async () => {
    const { pinia, transport, app } = await setupApp();
    const ai = useAiStore();
    await ai.saveConfig(CONFIG);
    const session = makeSession({ status: "completed", segment_count: 1 });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({ session, segments: [makeSegment({ session_id: SESSION_ID })] }),
    );
    transport.notesBySession[SESSION_ID] = [makeNote()];
    app.openSessionForOrganize(SESSION_ID, false, "transcript");
    const wrapper = mount(HistoryView, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    expect(wrapper.find(".transcript-pane").isVisible()).toBe(true);
    expect(wrapper.find(".note-pane-scroll").isVisible()).toBe(false);
    expect(useHistoryStore().selectedSessionId).toBe(SESSION_ID);
  });

  it("R5-05 focuses import URL, restores trigger focus, blocks shortcuts behind modals and handles Ctrl+F", async () => {
    const { pinia, transport, app } = await setupApp();
    const ai = useAiStore();
    const trigger = document.createElement("button");
    trigger.textContent = "open import";
    document.body.appendChild(trigger);
    trigger.focus();
    const wrapper = mount(App, {
      attachTo: document.body,
      global: {
        plugins: [pinia],
        stubs: {
          HistoryView: true,
          LiveView: true,
          SettingsView: true,
          AiConfigModal: true,
          teleport: true,
        },
      },
    });
    mounted = wrapper;
    await flushPromises();
    app.view = "live";
    ai.importModalOpen = true;
    await nextTick();
    await flushPromises();
    await nextTick();
    await flushPromises();
    const urlInput = document.querySelector<HTMLInputElement>("#video-url-input");
    expect(urlInput).toBeTruthy();
    expect(document.activeElement).toBe(urlInput);

    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "2", ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(app.view).toBe("live");
    await flushPromises();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await nextTick();
    await flushPromises();
    expect(ai.importModalOpen).toBe(false);
    expect(document.activeElement).toBe(trigger);

    const editable = document.createElement("input");
    document.body.appendChild(editable);
    editable.focus();
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "2", ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(app.view).toBe("live");
    editable.blur();

    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "2", ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(app.view).toBe("history");
    wrapper.unmount();
    mounted = null;

    const session = makeSession({ status: "completed", segment_count: 1 });
    transport.sessionListQueue.push({ sessions: [session], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({ session, segments: [makeSegment({ session_id: SESSION_ID })] }),
    );
    transport.notesBySession[SESSION_ID] = [];
    const historyWrapper = mount(HistoryView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = historyWrapper;
    await flushPromises();
    await flushPromises();
    const search = historyWrapper.find<HTMLInputElement>('input[aria-label="搜索记录"]');
    expect(search.exists()).toBe(true);

    const blocker = document.createElement("div");
    blocker.setAttribute("role", "dialog");
    blocker.setAttribute("aria-modal", "true");
    document.body.appendChild(blocker);
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(document.activeElement).not.toBe(search.element);
    blocker.remove();
    window.dispatchEvent(
      new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true, cancelable: true }),
    );
    expect(document.activeElement).toBe(search.element);
  });

  it("R5-07 reports four meter states and clears active state outside live", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10" }),
        last_seq: "10",
        segments: [makeSegment()],
      }),
    );
    transport.subscriptionAck = {
      subscription_id: "sub-1",
      state: "live",
      active: makeActive({ generation: 1 }),
      current_partial: null,
      last_seq: "10",
    };
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    mounted = wrapper;
    await flushPromises();

    const status = () => wrapper.find(".mini-meter-status").text();
    expect(wrapper.find(".mini-meter").classes()).not.toContain("active");
    emit({
      type: "meter",
      session_id: SESSION_ID,
      generation: 1,
      level: makeLevel({ no_signal: true, speech_active: false, rms: 0 }),
    });
    await nextTick();
    expect(status()).toBe("无输入信号");
    emit({
      type: "meter",
      session_id: SESSION_ID,
      generation: 1,
      level: makeLevel({ no_signal: false, speech_active: false, rms: 0.2 }),
    });
    await nextTick();
    expect(status()).toBe("有声音，等待语音");
    emit({
      type: "meter",
      session_id: SESSION_ID,
      generation: 1,
      level: makeLevel({ no_signal: false, speech_active: true, rms: 0.2 }),
    });
    await nextTick();
    expect(status()).toBe("检测到语音");
    expect(wrapper.find(".mini-meter").classes()).toContain("active");
    emit({
      type: "state",
      session_id: SESSION_ID,
      epoch: 1,
      generation: 1,
      version: 2,
      state: "paused",
      device_name: "扬声器",
      reason: null,
    });
    await nextTick();
    expect(wrapper.find(".mini-meter").classes()).not.toContain("active");
    expect(status()).toBe("等待音频");
  });
});
