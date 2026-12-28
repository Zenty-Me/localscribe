import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useModelsStore } from "@/stores/models";
import { useSessionStore } from "@/stores/session";
import App from "@/App.vue";
import DiagnosticsView from "@/views/DiagnosticsView.vue";
import LiveView from "@/views/LiveView.vue";
import type { SessionListPage, SubscribeReq, SubscriptionAck, WireEvent } from "@/types/protocol";
import { SESSION_ID, makeProgress, makeSnapshot, makeStatus, makeSubscriptionAck } from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";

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

describe("daemon lifecycle, tray release and autostart", () => {
  const wrappers: Array<ReturnType<typeof mount>> = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
    for (const wrapper of wrappers.splice(0)) wrapper.unmount();
    setIpcTransport(null);
    delete (document as unknown as { visibilityState?: string }).visibilityState;
    document.body.innerHTML = "";
  });

  async function mountApp(): Promise<{
    wrapper: ReturnType<typeof mount>;
    transport: MockTransport;
    app: ReturnType<typeof useAppStore>;
    session: ReturnType<typeof useSessionStore>;
    ai: ReturnType<typeof useAiStore>;
    models: ReturnType<typeof useModelsStore>;
  }> {
    const { pinia, transport } = setupPiniaAndTransport();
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
      app: useAppStore(),
      session: useSessionStore(),
      ai: useAiStore(),
      models: useModelsStore(),
    };
  }

  it("registers all lifecycle listeners before bootstrap and releases an idle window", async () => {
    const { pinia, transport } = setupPiniaAndTransport();
    const originalGetBootstrap = transport.getBootstrap.bind(transport);
    const handlerCounts: number[] = [];
    transport.getBootstrap = async () => {
      handlerCounts.push(
        transport.closeRequestHandlers.size,
        transport.prepareReleaseHandlers.size,
        transport.exitFailedHandlers.size,
        transport.autostartChangedHandlers.size,
      );
      return originalGetBootstrap();
    };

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

    expect(handlerCounts).toEqual([1, 1, 1, 1]);
    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(1);

    wrapper.unmount();
    expect(transport.closeRequestHandlers.size).toBe(0);
    expect(transport.prepareReleaseHandlers.size).toBe(0);
    expect(transport.exitFailedHandlers.size).toBe(0);
    expect(transport.autostartChangedHandlers.size).toBe(0);
  });

  it("blocks window release while drafts, recording, model install or modals are active", async () => {
    const { transport, ai, session, models } = await mountApp();

    ai.setNoteDraft("note-1", "# 草稿");
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    ai.clearNoteDraft("note-1");
    await nextTick();

    session.state = "live";
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    session.state = "idle";
    await nextTick();

    session.unsavedCount = 1;
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    session.unsavedCount = 0;
    await nextTick();

    models.upsertJob(makeProgress({ job_id: "job-install", phase: "downloading" }));
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    models.upsertJob(makeProgress({ job_id: "job-install", phase: "completed" }));
    await flushPromises();
    await nextTick();

    ai.configModalOpen = true;
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    ai.configModalOpen = false;

    ai.importModalOpen = true;
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);
    ai.importModalOpen = false;
    await nextTick();

    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(1);
  });

  it("holds the release gate during the background video import auto-organize handoff", async () => {
    const { transport, ai } = await mountApp();
    let resolveList!: (page: SessionListPage) => void;
    transport.listSessions = () =>
      new Promise<SessionListPage>((resolve) => {
        resolveList = resolve;
      });

    ai.startBackgroundVideoImport({ url: "https://example.com/video", autoOrganize: true });
    await nextTick();
    expect(ai.pendingAutoOrganize).toBe(true);
    expect(ai.hasActiveWork).toBe(true);
    expect(ai.importingVideo).toBe(false);

    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(0);

    resolveList({ sessions: [], next_cursor: null });
    await flushPromises();
    await nextTick();
    expect(ai.pendingAutoOrganize).toBe(false);
    expect(ai.hasActiveWork).toBe(false);

    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(1);
  });

  it("asks before closing during background work and blocks release while the dialog is open", async () => {
    const { wrapper, transport, ai } = await mountApp();

    ai.importingVideo = true;
    await nextTick();
    transport.emitCloseRequested();
    await nextTick();
    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(wrapper.find(".modal").text()).toContain("视频正在后台导入");
    expect(wrapper.find(".modal").text()).toContain("返回编辑");
    expect(wrapper.find(".modal").text()).toContain("放弃并退出");

    ai.importingVideo = false;
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);

    await wrapper.findAll(".modal button").find((b) => b.text() === "返回编辑")!.trigger("click");
    await nextTick();
    expect(wrapper.find(".modal").exists()).toBe(false);
    expect(transport.confirmWindowCloseCalls).toBe(0);

    ai.setNoteDraft("note-1", "# 草稿");
    await nextTick();
    transport.emitCloseRequested();
    await nextTick();
    expect(wrapper.find(".modal").text()).toContain("有 1 份 AI 笔记修改尚未保存");
    expect(transport.confirmWindowCloseCalls).toBe(0);

    await wrapper.findAll(".modal button").find((b) => b.text() === "放弃并退出")!.trigger("click");
    await flushPromises();
    expect(wrapper.find(".modal").exists()).toBe(false);
    expect(transport.confirmWindowCloseCalls).toBe(1);

    ai.clearNoteDraft("note-1");
    await nextTick();
    transport.emitCloseRequested();
    await flushPromises();
    expect(transport.confirmWindowCloseCalls).toBe(2);
    expect(wrapper.find(".modal").exists()).toBe(false);
  });

  it("shows exit failure feedback and restores unsaved transcript state", async () => {
    const { transport, app, session } = await mountApp();
    transport.statusPayload = makeStatus({ unsaved_count: 2 });
    session.sessionId = SESSION_ID;
    transport.emitExitFailed({ message: "退出失败：还有未保存的转写", unsaved_count: 2 });
    await flushPromises();

    expect(app.toasts.some((t) => t.kind === "error" && t.message.includes("退出失败"))).toBe(true);
    expect(app.view).toBe("live");
    expect(session.unsavedCount).toBe(2);
  });

  it("loads, toggles, rolls back autostart and syncs external changes", async () => {
    const { transport, app } = await mountApp();
    transport.autostartEnabled = true;
    await app.loadAutostart();
    expect(transport.autostartGetCalls).toBe(1);
    expect(app.autostartEnabled).toBe(true);

    await app.toggleAutostart(false);
    expect(transport.autostartSetRequests).toEqual([false]);
    expect(app.autostartEnabled).toBe(false);
    expect(app.autostartLoading).toBe(false);

    transport.autostartSetImpl = async () => {
      throw new Error("注册表拒绝写入");
    };
    await app.toggleAutostart(true);
    expect(app.autostartEnabled).toBe(false);
    expect(app.autostartLoading).toBe(false);
    expect(app.toasts.some((t) => t.kind === "error" && t.message.includes("注册表拒绝写入"))).toBe(true);

    transport.emitAutostartChanged(true);
    await nextTick();
    expect(app.autostartEnabled).toBe(true);
    transport.emitAutostartChanged(false);
    await nextTick();
    expect(app.autostartEnabled).toBe(false);
  });

  it("renders the autostart checkbox in preferences and toggles via IPC", async () => {
    const { pinia, transport } = setupPiniaAndTransport();
    transport.autostartEnabled = true;
    const wrapper = mount(DiagnosticsView, { global: { plugins: [pinia] } });
    wrappers.push(wrapper);
    await flushPromises();

    const checkbox = wrapper.find('input[type="checkbox"]');
    expect(checkbox.exists()).toBe(true);
    expect(wrapper.text()).toContain("开机静默启动");
    expect(wrapper.text()).toContain(
      "登录 Windows 时仅在后台托盘启动，不弹出主窗口、不占用浏览器内存",
    );
    expect((checkbox.element as HTMLInputElement).checked).toBe(true);

    await checkbox.setValue(false);
    await flushPromises();
    expect(transport.autostartSetRequests).toEqual([false]);
    expect((checkbox.element as HTMLInputElement).checked).toBe(false);
  });

  it("runs the LiveView timer only while recording or paused and visible", async () => {
    const { pinia } = setupPiniaAndTransport();
    await useAppStore().initialize();
    const session = useSessionStore();
    const setIntervalSpy = vi.spyOn(window, "setInterval");
    const clearIntervalSpy = vi.spyOn(window, "clearInterval");
    const timerCalls = () => setIntervalSpy.mock.calls.filter((call) => call[1] === 250);

    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    wrappers.push(wrapper);
    await flushPromises();
    expect(timerCalls()).toHaveLength(0);

    session.state = "live";
    await nextTick();
    expect(timerCalls()).toHaveLength(1);
    const firstIndex = setIntervalSpy.mock.calls.findIndex((call) => call[1] === 250);
    const firstTimer = setIntervalSpy.mock.results[firstIndex]!.value as number;

    session.state = "paused";
    await nextTick();
    expect(timerCalls()).toHaveLength(1);

    session.state = "idle";
    await nextTick();
    expect(clearIntervalSpy).toHaveBeenCalledWith(firstTimer);
    expect(timerCalls()).toHaveLength(1);

    session.state = "live";
    await nextTick();
    expect(timerCalls()).toHaveLength(2);
    const secondIndex = setIntervalSpy.mock.calls.map((call) => call[1]).lastIndexOf(250);
    const secondTimer = setIntervalSpy.mock.results[secondIndex]!.value as number;

    Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
    document.dispatchEvent(new Event("visibilitychange"));
    await nextTick();
    expect(clearIntervalSpy).toHaveBeenCalledWith(secondTimer);
    expect(timerCalls()).toHaveLength(2);

    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await nextTick();
    expect(timerCalls()).toHaveLength(3);
    const thirdIndex = setIntervalSpy.mock.calls.map((call) => call[1]).lastIndexOf(250);
    const thirdTimer = setIntervalSpy.mock.results[thirdIndex]!.value as number;

    wrapper.unmount();
    expect(clearIntervalSpy).toHaveBeenCalledWith(thirdTimer);
  });

  it("unsubscribes a stale attach response after a newer attach wins", async () => {
    const { transport } = setupPiniaAndTransport();
    await useAppStore().initialize();
    const session = useSessionStore();
    let resolveFirst!: (ack: SubscriptionAck) => void;
    let subscribeCount = 0;
    transport.subscribe = (_req: SubscribeReq, _onEvent: (ev: WireEvent) => void) => {
      subscribeCount += 1;
      if (subscribeCount === 1) {
        return new Promise<SubscriptionAck>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve(
        makeSubscriptionAck({
          subscription_id: "sub-fresh",
          state: "loading",
          active: null,
          last_seq: "0",
        }),
      );
    };

    const firstAttach = session.attach("sess-stale");
    await flushPromises();
    const secondAttach = session.attach("sess-fresh");
    await flushPromises();
    await secondAttach;
    expect(session.sessionId).toBe("sess-fresh");
    expect(session.subscriptionId).toBe("sub-fresh");

    resolveFirst(
      makeSubscriptionAck({
        subscription_id: "sub-stale",
        state: "loading",
        active: null,
        last_seq: "0",
      }),
    );
    await firstAttach;

    expect(transport.unsubscribeRequests).toContainEqual({ subscription_id: "sub-stale" });
    expect(session.sessionId).toBe("sess-fresh");
    expect(session.subscriptionId).toBe("sub-fresh");
  });

  it("shows silence-timeout toast and banner on LiveView for empty and non-empty recordings", async () => {
    const { pinia, transport } = setupPiniaAndTransport();
    const app = useAppStore();
    await app.initialize();
    const session = useSessionStore();
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "0", segments: [] }));
    await session.attach(SESSION_ID);
    const emit = transport.subscribeCallbacks[0];
    const wrapper = mount(LiveView, { global: { plugins: [pinia] } });
    wrappers.push(wrapper);
    await flushPromises();

    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "0",
        saved_count: 0,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 0,
        end_reason: "silence_timeout",
      },
    });
    await flushPromises();
    await nextTick();

    expect(app.toasts.some((t) => t.kind === "info" && t.message.includes("长时间未检测到声音"))).toBe(true);
    expect(wrapper.find(".banner-info").text()).toContain("长时间未检测到声音，已自动停止录音");
    expect(wrapper.find(".complete-bridge").exists()).toBe(false);

    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "5",
        saved_count: 2,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 0,
        end_reason: "silence_timeout",
      },
    });
    await flushPromises();
    await nextTick();

    expect(wrapper.find(".complete-bridge").text()).toContain("长时间未检测到声音，已自动停止录音（已保存 2 段）");
    expect(app.toasts.some((t) => t.message.includes("已保存 2 段"))).toBe(true);
  });
});
