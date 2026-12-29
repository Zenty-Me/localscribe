import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import App from "@/App.vue";
import type {
  AgentJobSummary,
  BootstrapPayload,
  OpReceipt,
  SessionNoteRow,
  SnapshotPage,
  StatusPayload,
  SubscriptionAck,
} from "@/types/protocol";
import {
  SESSION_ID,
  makeActive,
  makeAppError,
  makeMetrics,
  makeSegment,
  makeSession,
  makeSnapshot,
  makeStatus,
  makeSubscriptionAck,
} from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";

function makeNote(overrides: Partial<SessionNoteRow> = {}): SessionNoteRow {
  return {
    note_id: "note-1",
    session_id: SESSION_ID,
    title: "外部笔记",
    template: "auto",
    provider_id: "p1",
    model: "model",
    summary: "摘要",
    markdown: "# 外部笔记",
    structured: null,
    custom_instruction: null,
    source_last_seq: "10",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
    ...overrides,
  };
}

describe("external agent sync and exit protection", () => {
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

  async function mountApp() {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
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
      history: useHistoryStore(),
    };
  }

  it("shows external agent background jobs and refreshes them on agent_changed", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    transport.backgroundJobs = [
      { job_id: "agent-ai-1", kind: "ai_note", source: "agent", session_id: SESSION_ID },
    ];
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

    expect(wrapper.find('[data-testid="external-agent-jobs"]').text()).toContain("AI 笔记整理");
    expect(useAppStore().externalBackgroundJobs).toHaveLength(1);
    expect(useAppStore().hasExternalBackgroundJobs).toBe(true);

    transport.backgroundJobs = [];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    await nextTick();
    expect(useAppStore().hasExternalBackgroundJobs).toBe(false);
    expect(wrapper.find('[data-testid="external-agent-jobs"]').exists()).toBe(false);
  });

  it("blocks close and release while external agent jobs run, then allows release", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    transport.backgroundJobs = [
      { job_id: "agent-video-1", kind: "video_import", source: "agent" },
    ];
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

    transport.emitCloseRequested();
    await flushPromises();
    expect(wrapper.find(".modal").exists()).toBe(false);
    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(
      useAppStore().toasts.some(
        (toast) => toast.kind === "warning" && toast.message.includes("后台 Agent 任务"),
      ),
    ).toBe(true);

    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(0);

    transport.backgroundJobs = [];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    await nextTick();
    transport.emitPrepareRelease();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(1);
  });

  it("attaches to external recording only when idle without drafts", async () => {
    const { transport, app, session, ai } = await mountApp();
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));

    transport.emitAgentChanged({ kind: "recording_started", session_id: SESSION_ID });
    await flushPromises();
    await nextTick();
    expect(session.sessionId).toBe(SESSION_ID);
    expect(transport.subscribeRequests).toHaveLength(1);

    session.state = "idle";
    session.sessionId = null;
    ai.setNoteDraft("note-x", "# 草稿");
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: "sess-2" }),
    });
    transport.emitAgentChanged({ kind: "recording_started", session_id: "sess-2" });
    await flushPromises();
    await nextTick();
    expect(session.sessionId).toBeNull();
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(true);
  });

  it("reloads notes on note_changed without overwriting local drafts", async () => {
    const { transport, ai, session } = await mountApp();
    session.sessionId = SESSION_ID;
    await ai.loadNotes(SESSION_ID);
    ai.setNoteDraft("note-1", "# 本地草稿");

    transport.notesBySession[SESSION_ID] = [makeNote()];
    transport.emitAgentChanged({ kind: "note_changed", session_id: SESSION_ID });
    await flushPromises();
    await nextTick();
    expect(ai.notesForSession(SESSION_ID)).toHaveLength(1);
    expect(ai.notesForSession(SESSION_ID)[0]!.note_id).toBe("note-1");
    expect(ai.drafts["note-1"]?.markdown).toBe("# 本地草稿");
  });

  it("refreshes history and session status on recording_stopped and video_imported", async () => {
    const { transport, session, history } = await mountApp();
    session.sessionId = SESSION_ID;
    const beforeListCalls = transport.listSessionsRequests.length;
    transport.statusPayload = makeStatus({ state: "idle", active: null });
    transport.emitAgentChanged({ kind: "recording_stopped", session_id: SESSION_ID });
    await flushPromises();
    expect(transport.listSessionsRequests.length).toBe(beforeListCalls + 1);
    expect(session.state).toBe("idle");

    const beforeVideoCalls = transport.listSessionsRequests.length;
    transport.emitAgentChanged({ kind: "video_imported", session_id: "sess-new" });
    await flushPromises();
    expect(transport.listSessionsRequests.length).toBe(beforeVideoCalls + 1);
    expect(history.sessions.length).toBe(0);
  });

  it("rechecks drafts after a delayed background job refresh before closing", async () => {
    const { wrapper, transport, app, ai } = await mountApp();
    transport.backgroundJobs = [
      { job_id: "agent-ai-1", kind: "ai_note", source: "agent", session_id: SESSION_ID },
    ];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    expect(app.hasExternalBackgroundJobs).toBe(true);

    let resolveJobs!: (jobs: AgentJobSummary[]) => void;
    transport.backgroundJobsImpl = () =>
      new Promise<AgentJobSummary[]>((resolve) => {
        resolveJobs = resolve;
      });
    transport.emitCloseRequested({ source: "gui" });
    await flushPromises();
    ai.setNoteDraft("note-x", "# 草稿");
    await nextTick();
    resolveJobs([...transport.backgroundJobs]);
    await flushPromises();
    await nextTick();

    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(wrapper.find(".modal").exists()).toBe(true);
  });

  it("forwards close confirmation source and request id and cancels pending agent confirmation", async () => {
    const { wrapper, transport, ai } = await mountApp();
    ai.setNoteDraft("note-x", "# 草稿");
    transport.emitCloseRequested({ source: "agent", request_id: "req-1" });
    await flushPromises();
    await nextTick();
    expect(wrapper.find(".modal").exists()).toBe(true);

    await wrapper.find(".modal .btn-ghost").trigger("click");
    await flushPromises();
    expect(transport.cancelWindowCloseRequests).toEqual([{ request_id: "req-1" }]);
    expect(transport.confirmWindowCloseCalls).toBe(0);

    transport.emitCloseRequested({ source: "agent", request_id: "req-2" });
    await flushPromises();
    await nextTick();
    await wrapper.find(".modal .btn-danger").trigger("click");
    await flushPromises();
    expect(transport.confirmWindowCloseRequests).toEqual([
      { source: "agent", request_id: "req-2" },
    ]);
  });

  it("refreshes global unsaved count when another session stops", async () => {
    const { transport, session } = await mountApp();
    transport.statusPayload = makeStatus({ state: "idle", active: null, unsaved_count: 2 });
    transport.emitAgentChanged({ kind: "recording_stopped", session_id: "sess-other" });
    await flushPromises();
    expect(session.unsavedCount).toBe(2);
  });

  it("waits for bootstrap before syncing or subscribing after visibilitychange", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    let resolveBootstrap!: (payload: BootstrapPayload) => void;
    transport.bootstrapImpl = () =>
      new Promise<BootstrapPayload>((resolve) => {
        resolveBootstrap = resolve;
      });
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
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
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();
    expect(transport.subscribeRequests).toHaveLength(0);
    expect(useSessionStore().sessionId).toBeNull();

    resolveBootstrap(transport.bootstrapPayload);
    await flushPromises();
    await nextTick();
    expect(transport.subscribeRequests).toHaveLength(1);
    expect(transport.subscribeRequests[0]!.client_id).toBe("client-1");
    expect(useSessionStore().sessionId).toBe(SESSION_ID);
  });

  it("releases subscription when ack is idle or mismatched", async () => {
    const { transport, session } = await mountApp();
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-idle",
      state: "idle",
      active: null,
    });
    await session.attach(SESSION_ID, { state: "loading" });
    expect(session.sessionId).toBeNull();
    expect(session.subscriptionId).toBeNull();
    expect(
      transport.unsubscribeRequests.some((req) => req.subscription_id === "sub-idle"),
    ).toBe(true);

    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-other",
      state: "live",
      active: makeActive({ session_id: "sess-other" }),
    });
    await session.attach(SESSION_ID, { state: "loading" });
    expect(session.sessionId).toBeNull();
    expect(
      transport.unsubscribeRequests.some((req) => req.subscription_id === "sub-other"),
    ).toBe(true);
  });

  it("discards a stale idle status once a live session attaches", async () => {
    const { transport, session } = await mountApp();
    let resolveStatus!: (status: StatusPayload) => void;
    transport.statusImpl = () =>
      new Promise<StatusPayload>((resolve) => {
        resolveStatus = resolve;
      });
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();

    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, {
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    expect(session.state).toBe("live");

    resolveStatus(makeStatus({ state: "idle", active: null, unsaved_count: 0 }));
    await flushPromises();
    expect(session.state).toBe("live");
    expect(session.sessionId).toBe(SESSION_ID);
  });

  it("keeps live state and only updates unsaved count for stale refreshStatus", async () => {
    const { transport, session } = await mountApp();
    let resolveStatus!: (status: StatusPayload) => void;
    transport.statusImpl = () =>
      new Promise<StatusPayload>((resolve) => {
        resolveStatus = resolve;
      });
    const pending = session.refreshStatus(true);
    await flushPromises();

    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, {
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    resolveStatus(makeStatus({ state: "idle", active: null, unsaved_count: 3 }));
    await pending;
    expect(session.state).toBe("live");
    expect(session.sessionId).toBe(SESSION_ID);
    expect(session.unsavedCount).toBe(3);
  });

  it("preserves global unsaved state across stale ack cleanup and stale status responses", async () => {
    const { transport, session } = await mountApp();
    session.unsavedCount = 4;
    session.saveError = makeAppError("storage_io_failed", "磁盘只读", "storage");

    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-idle",
      state: "idle",
      active: null,
    });
    await session.attach(SESSION_ID, { state: "loading" });
    expect(session.sessionId).toBeNull();
    expect(session.unsavedCount).toBe(4);
    expect(session.saveError?.message).toBe("磁盘只读");

    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-other",
      state: "live",
      active: makeActive({ session_id: "sess-other" }),
    });
    await session.attach(SESSION_ID, { state: "loading" });
    expect(session.sessionId).toBeNull();
    expect(session.unsavedCount).toBe(4);
    expect(session.saveError?.message).toBe("磁盘只读");

    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, {
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });

    let resolveStatus!: (status: StatusPayload) => void;
    transport.statusImpl = () =>
      new Promise<StatusPayload>((resolve) => {
        resolveStatus = resolve;
      });
    const pending = session.refreshStatus(true);
    await flushPromises();
    const emit = transport.subscribeCallbacks[transport.subscribeCallbacks.length - 1]!;
    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "10",
        saved_count: 0,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 5,
        end_reason: "stop",
      },
    });
    resolveStatus(makeStatus({ state: "idle", active: null, unsaved_count: 0 }));
    await pending;
    expect(session.unsavedCount).toBe(5);
    expect(session.saveError?.message).toBe("磁盘只读");
  });

  it("queues external recording_started while attaching and attaches after cleanup", async () => {
    const { transport, app, session } = await mountApp();
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));

    const originalSubscribe = transport.subscribe.bind(transport);
    let firstSubscribe!: (ack: SubscriptionAck) => void;
    let subscribeCount = 0;
    transport.subscribe = (req, onEvent) => {
      subscribeCount += 1;
      if (subscribeCount === 1) {
        transport.subscribeRequests.push(req);
        transport.subscribeCallbacks.push(onEvent);
        return new Promise<SubscriptionAck>((resolve) => {
          firstSubscribe = resolve;
        });
      }
      return originalSubscribe(req, onEvent);
    };

    const firstAttach = session.attach(SESSION_ID, { state: "loading" });
    await flushPromises();
    expect(session.attaching).toBe(true);
    transport.emitAgentChanged({ kind: "recording_started", session_id: SESSION_ID });
    await flushPromises();
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);

    firstSubscribe(
      makeSubscriptionAck({ subscription_id: "sub-stale", state: "idle", active: null }),
    );
    await firstAttach;
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(transport.subscribeRequests).toHaveLength(2);
    expect(session.sessionId).toBe(SESSION_ID);
    expect(session.subscriptionId).toBe("sub-1");
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);
  });

  it("keeps an error session with last_seq zero attached without a snapshot", async () => {
    const { transport, session } = await mountApp();
    const errorActive = makeActive({
      session_id: SESSION_ID,
      state: "error",
      last_seq: "0",
    });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-error",
      state: "error",
      active: errorActive,
      last_seq: "0",
    });
    await session.attach(SESSION_ID, { state: "error", active: errorActive });
    expect(transport.getSnapshotRequests).toHaveLength(0);
    expect(session.sessionId).toBe(SESSION_ID);
    expect(session.state).toBe("error");
    expect(session.active?.session_id).toBe(SESSION_ID);
    expect(session.subscriptionId).toBe("sub-error");
  });

  it("swallows non-tolerable snapshot errors when syncing external recordings", async () => {
    const { transport, app, session } = await mountApp();
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: "sess-bad" }),
    });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: "sess-bad" }),
      last_seq: "10",
    });
    transport.getSnapshot = async (req) => {
      transport.getSnapshotRequests.push(req);
      throw makeAppError("not_found", "快照不存在", "session");
    };
    transport.emitAgentChanged({ kind: "recording_started", session_id: "sess-bad" });
    await flushPromises();
    expect(session.sessionId).toBeNull();
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);
  });

  it("releases a hidden window after a pending release is unblocked by stop", async () => {
    const { transport, session } = await mountApp();
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, {
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    transport.statusPayload = makeStatus({ state: "idle", active: null });
    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(0);

    const emit = transport.subscribeCallbacks[transport.subscribeCallbacks.length - 1]!;
    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "10",
        saved_count: 1,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 0,
        end_reason: "silence_timeout",
      },
    });
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(1);
  });

  it("does not sync with an empty client id after initialization failure", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    transport.bootstrapImpl = () => Promise.reject(new Error("bootstrap failed"));
    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ session_id: SESSION_ID }),
    });
    let statusCalls = 0;
    transport.statusImpl = async () => {
      statusCalls += 1;
      return transport.statusPayload;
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
    expect(useAppStore().initialized).toBe(false);
    expect(useAppStore().clientId).toBe("");

    transport.emitAgentChanged({ kind: "recording_started", session_id: SESSION_ID });
    await flushPromises();
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();
    expect(statusCalls).toBe(0);
    expect(transport.subscribeRequests).toHaveLength(0);
    expect(
      useAppStore().toasts.some((toast) => toast.message.includes("后台已开始录音")),
    ).toBe(false);
  });

  it("waits for the latest background job query before releasing the window", async () => {
    const { transport } = await mountApp();
    const pendingJobs: Array<(jobs: AgentJobSummary[]) => void> = [];
    transport.backgroundJobsImpl = () =>
      new Promise<AgentJobSummary[]>((resolve) => {
        pendingJobs.push(resolve);
      });
    transport.emitPrepareRelease();
    await nextTick();
    await flushPromises();
    expect(pendingJobs).toHaveLength(1);
    expect(transport.releaseWindowCalls).toBe(0);

    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    expect(pendingJobs).toHaveLength(2);

    pendingJobs[0]!([
      { job_id: "agent-ai-old", kind: "ai_note", source: "agent", session_id: SESSION_ID },
    ]);
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(0);

    pendingJobs[1]!([]);
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(1);
  });

  it("catches external recording started during an active session resync after delayed stop", async () => {
    const { transport, app, session } = await mountApp();
    const activeA = makeActive({ session_id: SESSION_ID, state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: activeA });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-a",
      state: "live",
      active: activeA,
      last_seq: "10",
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, { state: "live", active: activeA });
    const emitA = transport.subscribeCallbacks[0]!;

    let resolveResync!: (page: SnapshotPage) => void;
    transport.getSnapshot = (req) => {
      transport.getSnapshotRequests.push(req);
      return new Promise<SnapshotPage>((resolve) => {
        resolveResync = resolve;
      });
    };
    emitA({ type: "resync_required", session_id: SESSION_ID });
    await flushPromises();
    expect(resolveResync).toBeDefined();

    const activeB = makeActive({ session_id: "sess-b", state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: activeB });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-b",
      state: "live",
      active: activeB,
      last_seq: "10",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: { ...makeSnapshot().session, id: "sess-b" },
        last_seq: "10",
        segments: [],
      }),
    );
    transport.emitAgentChanged({ kind: "recording_started", session_id: "sess-b" });
    await flushPromises();
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);
    expect(session.sessionId).toBe(SESSION_ID);
    expect(transport.subscribeRequests).toHaveLength(1);

    resolveResync(makeSnapshot({ last_seq: "10", segments: [] }));
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(session.sessionId).toBe("sess-b");
    expect(transport.subscribeRequests).toHaveLength(2);
    expect(transport.subscribeRequests[1]!.session_id).toBe("sess-b");
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);
  });

  it("attaches to an errored external recording with one unsaved segment after becoming visible", async () => {
    const { transport, app, session } = await mountApp();
    const errored = makeActive({
      session_id: "sess-error",
      state: "error",
      last_seq: "0",
      unsaved_count: 1,
    });
    transport.statusPayload = makeStatus({
      state: "error",
      active: errored,
      unsaved_count: 1,
    });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-error",
      state: "error",
      active: errored,
      last_seq: "0",
    });
    Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
    await flushPromises();
    await nextTick();
    await flushPromises();

    expect(transport.subscribeRequests).toHaveLength(1);
    expect(transport.subscribeRequests[0]!.session_id).toBe("sess-error");
    expect(session.sessionId).toBe("sess-error");
    expect(session.state).toBe("error");
    expect(session.unsavedCount).toBe(1);
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(false);
  });

  it("retries release after releaseWindow returns false and background jobs clear", async () => {
    const { transport } = await mountApp();
    transport.releaseWindowResult = false;
    transport.emitPrepareRelease();
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(1);

    transport.backgroundJobs = [
      { job_id: "agent-ai-1", kind: "ai_note", source: "agent", session_id: SESSION_ID },
    ];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    await nextTick();
    expect(transport.releaseWindowCalls).toBe(1);

    transport.backgroundJobs = [];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(transport.releaseWindowCalls).toBe(2);
  });

  it("does not restore unsaved count from a buffered stopped event after discard", async () => {
    const { transport, session } = await mountApp();
    transport.statusPayload = makeStatus({ state: "idle", active: null, unsaved_count: 0 });
    let resolveSubscribe!: (ack: SubscriptionAck) => void;
    transport.subscribe = (req, onEvent) => {
      transport.subscribeRequests.push(req);
      transport.subscribeCallbacks.push(onEvent);
      return new Promise<SubscriptionAck>((resolve) => {
        resolveSubscribe = resolve;
      });
    };
    let resolveStatus!: (status: StatusPayload) => void;
    transport.statusImpl = () =>
      new Promise<StatusPayload>((resolve) => {
        resolveStatus = resolve;
      });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));

    const attaching = session.attach(SESSION_ID, {
      state: "live",
      active: makeActive({ session_id: SESSION_ID, state: "live" }),
    });
    await flushPromises();
    const emit = transport.subscribeCallbacks[0]!;
    emit({
      type: "stopped",
      summary: {
        session_id: SESSION_ID,
        generation: 1,
        last_seq: "10",
        saved_count: 0,
        gap_count: 0,
        gap_ms: 0,
        unsaved_count: 1,
        end_reason: "stop",
      },
    });
    await session.discardUnsaved();
    expect(session.unsavedCount).toBe(0);

    resolveSubscribe(
      makeSubscriptionAck({
        subscription_id: "sub-1",
        state: "live",
        active: makeActive({ session_id: SESSION_ID, state: "live" }),
        last_seq: "10",
      }),
    );
    await attaching;
    await flushPromises();
    expect(resolveStatus).toBeDefined();
    expect(session.unsavedCount).toBe(0);

    resolveStatus(makeStatus({ state: "idle", active: null, unsaved_count: 0 }));
    await flushPromises();
    expect(session.unsavedCount).toBe(0);
  });

  it("cancels a pending agent exit request when refresh finds background jobs", async () => {
    const { transport, app } = await mountApp();
    transport.backgroundJobs = [
      { job_id: "agent-ai-1", kind: "ai_note", source: "agent", session_id: SESSION_ID },
    ];
    transport.emitAgentChanged({ kind: "jobs_changed" });
    await flushPromises();
    expect(app.hasExternalBackgroundJobs).toBe(true);

    transport.emitCloseRequested({ source: "agent", request_id: "req-agent-job" });
    await flushPromises();
    await nextTick();
    expect(transport.confirmWindowCloseCalls).toBe(0);
    expect(transport.cancelWindowCloseRequests).toEqual([{ request_id: "req-agent-job" }]);
    expect(
      app.toasts.some(
        (toast) => toast.kind === "warning" && toast.message.includes("后台 Agent 任务"),
      ),
    ).toBe(true);
  });

  it("reruns a resync queued while another resync is in flight", async () => {
    const { transport, session } = await mountApp();
    const live = makeActive({ session_id: SESSION_ID, state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: live, unsaved_count: 0 });
    transport.subscriptionAck = makeSubscriptionAck({ state: "live", active: live });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, { state: "live", active: live });

    let release!: () => void;
    let calls = 0;
    transport.getSnapshot = async (req) => {
      transport.getSnapshotRequests.push(req);
      calls += 1;
      if (calls === 1) {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
      }
      const seq = calls === 1 ? "10" : "12";
      return makeSnapshot({
        session: makeSession({ last_seq: seq }),
        last_seq: seq,
        segments: [],
      });
    };

    const emit = transport.subscribeCallbacks.at(-1)!;
    emit({ type: "resync_required", session_id: SESSION_ID });
    await flushPromises();
    emit({ type: "resync_required", session_id: SESSION_ID });
    release();
    await vi.waitFor(() => expect(calls).toBe(2));
    await flushPromises();

    expect(session.lastSeq.toString()).toBe("12");
  });

  it("ignores a late stop receipt after resync cleanup marks the session idle", async () => {
    const { transport, session } = await mountApp();
    const live = makeActive({ session_id: SESSION_ID, state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: live, unsaved_count: 0 });
    transport.subscriptionAck = makeSubscriptionAck({ state: "live", active: live });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, { state: "live", active: live });

    let resolveStop!: (receipt: OpReceipt) => void;
    vi.spyOn(transport, "stopSession").mockImplementation(
      () =>
        new Promise<OpReceipt>((resolve) => {
          resolveStop = resolve;
        }),
    );
    const pendingStop = session.stopSession();
    await flushPromises();

    transport.statusPayload = makeStatus({ state: "idle", active: null, unsaved_count: 0 });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    const emit = transport.subscribeCallbacks.at(-1)!;
    emit({ type: "resync_required", session_id: SESSION_ID });
    await vi.waitFor(() => expect(session.state).toBe("idle"));

    resolveStop({
      request_id: "req-stop",
      session_id: SESSION_ID,
      generation: 1,
      state: "stopping",
    });
    await pendingStop;
    expect(session.state).toBe("idle");
  });

  it("ignores a late retrySave after switching to another session", async () => {
    const { transport, app, session } = await mountApp();
    const liveA = makeActive({ session_id: "sess-a", state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: liveA, unsaved_count: 2 });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: liveA,
      last_seq: "10",
    });
    transport.snapshotQueue.push(
      makeSnapshot({ session: makeSession({ id: "sess-a", last_seq: "10" }), last_seq: "10" }),
    );
    await session.attach("sess-a", { state: "live", active: liveA });
    session.unsavedCount = 2;

    let resolveRetry!: (value: number) => void;
    vi.spyOn(transport, "retrySave").mockImplementation(
      () =>
        new Promise<number>((resolve) => {
          resolveRetry = resolve;
        }),
    );
    const pending = session.retrySave();
    await flushPromises();

    const liveB = makeActive({ session_id: "sess-b", state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: liveB, unsaved_count: 0 });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: liveB,
      last_seq: "0",
    });
    transport.snapshotQueue.push(
      makeSnapshot({ session: makeSession({ id: "sess-b", last_seq: "0" }), last_seq: "0" }),
    );
    await session.attach("sess-b", { state: "live", active: liveB });
    const snapshotCalls = transport.getSnapshotRequests.length;
    const toastCount = app.toasts.length;

    resolveRetry(1);
    await pending;
    await flushPromises();

    expect(session.sessionId).toBe("sess-b");
    expect(transport.getSnapshotRequests.length).toBe(snapshotCalls);
    expect(app.toasts.slice(toastCount).some((toast) => toast.message.includes("转写文字已保存"))).toBe(
      false,
    );
  });

  it("follows live sequence only when requested and keeps it in overwrite confirmation", async () => {
    const { transport, session } = await mountApp();
    const live = makeActive({ session_id: SESSION_ID, state: "live" });
    transport.statusPayload = makeStatus({ state: "live", active: live });
    transport.subscriptionAck = makeSubscriptionAck({
      state: "live",
      active: live,
      last_seq: "10",
    });
    transport.snapshotQueue.push(
      makeSnapshot({ session: makeSession({ last_seq: "10" }), last_seq: "10", segments: [] }),
    );
    await session.attach(SESSION_ID, { state: "live", active: live });
    const emit = transport.subscribeCallbacks.at(-1)!;
    emit({
      type: "committed",
      session_id: SESSION_ID,
      epoch: 1,
      seq: "11",
      segment: makeSegment({ segment_id: "seg-11", created_seq: "11" }),
    });
    await vi.waitFor(() => expect(session.lastAppliedSeq).toBe("11"));

    transport.exportTargetQueue.push(
      { grant_id: "g-live", display_name: "live.md", exists: true },
      { grant_id: "g-hist", display_name: "hist.md", exists: true },
      { grant_id: "g-over", display_name: "over.md", exists: true },
    );
    await session.exportSession(SESSION_ID, "markdown", {
      expectedLastSeq: "10",
      followLiveSeq: true,
    });
    expect(transport.exportSessionRequests.at(-1)?.expected_last_seq).toBe("11");

    await session.exportSession(SESSION_ID, "markdown", { expectedLastSeq: "10" });
    expect(transport.exportSessionRequests.at(-1)?.expected_last_seq).toBe("10");

    transport.exportSessionImpl = async (req) => {
      if (!req.overwrite_confirmed) {
        throw makeAppError("export_target_exists", "目标已存在", "export");
      }
      return {
        path: "C:\\exports\\over.md",
        format: req.format,
        last_seq: req.expected_last_seq ?? "0",
        segment_count: 0,
      };
    };
    const outcome = await session.exportSession(SESSION_ID, "markdown", {
      expectedLastSeq: "10",
      followLiveSeq: true,
    });
    expect(outcome.status).toBe("needs_overwrite");
    expect(session.pendingOverwrite?.expectedLastSeq).toBe("11");
    await session.confirmOverwrite();
    expect(transport.exportSessionRequests.at(-1)?.expected_last_seq).toBe("11");
    expect(transport.exportSessionRequests.at(-1)?.overwrite_confirmed).toBe(true);
  });

  it("queues an external recording while unsaved content exists and attaches once cleared", async () => {
    const { transport, app, session } = await mountApp();
    const external = makeActive({ session_id: "sess-ext" });
    transport.statusPayload = makeStatus({
      state: "live",
      active: external,
      unsaved_count: 1,
    });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-ext",
      state: "live",
      active: external,
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ id: "sess-ext" }),
        last_seq: "10",
        segments: [],
      }),
    );
    transport.emitAgentChanged({ kind: "recording_started", session_id: "sess-ext" });
    await flushPromises();
    await nextTick();
    expect(session.sessionId).toBeNull();
    expect(transport.subscribeRequests).toHaveLength(0);
    expect(app.toasts.some((toast) => toast.message.includes("后台已开始录音"))).toBe(true);

    transport.statusPayload = makeStatus({ state: "live", active: external, unsaved_count: 0 });
    session.unsavedCount = 0;
    await flushPromises();
    await nextTick();
    await flushPromises();
    expect(transport.subscribeRequests).toHaveLength(1);
    expect(session.sessionId).toBe("sess-ext");
  });

  it("applies live metrics again after a recovery within the same attach", async () => {
    const { transport, session } = await mountApp();
    const live = makeActive({ session_id: SESSION_ID });
    transport.statusPayload = makeStatus({ state: "live", active: live, unsaved_count: 1 });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-live",
      state: "live",
      active: live,
    });
    transport.snapshotQueue.push(makeSnapshot({ last_seq: "10", segments: [] }));
    await session.attach(SESSION_ID, { state: "live", active: live });
    const emit = transport.subscribeCallbacks.at(-1)!;
    emit({
      type: "metrics",
      session_id: SESSION_ID,
      generation: 1,
      metrics: makeMetrics({ unsaved_segments: 1 }),
    });
    await nextTick();
    expect(session.unsavedCount).toBe(1);

    await session.discardUnsaved();
    expect(session.unsavedCount).toBe(0);
    emit({
      type: "metrics",
      session_id: SESSION_ID,
      generation: 1,
      metrics: makeMetrics({ unsaved_segments: 2 }),
    });
    await nextTick();
    expect(session.unsavedCount).toBe(2);
  });

  it("tracks save status refresh busy state until the request resolves", async () => {
    const { transport, session } = await mountApp();
    let resolveStatus!: (status: StatusPayload) => void;
    transport.statusImpl = () =>
      new Promise<StatusPayload>((resolve) => {
        resolveStatus = resolve;
      });
    const pending = session.refreshSaveStatus();
    await nextTick();
    expect(session.saveStatusRefreshing).toBe(true);
    resolveStatus(makeStatus({ state: "idle", active: null, unsaved_count: 0 }));
    await pending;
    expect(session.saveStatusRefreshing).toBe(false);
  });

  it("restores the complete bridge for an errored-ended session after retrySave", async () => {
    const { transport, session } = await mountApp();
    const errored = makeActive({ session_id: SESSION_ID, state: "error", last_seq: "5" });
    transport.statusPayload = makeStatus({ state: "error", active: errored, unsaved_count: 1 });
    transport.subscriptionAck = makeSubscriptionAck({
      subscription_id: "sub-err",
      state: "error",
      active: errored,
      last_seq: "5",
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({
          status: "error",
          end_reason: "error",
          last_seq: "5",
          segment_count: 2,
        }),
        last_seq: "5",
        segments: [],
      }),
    );
    await session.attach(SESSION_ID, { state: "error", active: errored });
    expect(session.stoppedSummary).toBeNull();

    transport.statusPayload = makeStatus({
      state: "idle",
      active: null,
      unsaved_count: 0,
      metrics: makeMetrics({ saved_segments: 2, unsaved_segments: 0, gap_count: 0 }),
    });
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({
          status: "error",
          end_reason: "error",
          last_seq: "5",
          segment_count: 2,
        }),
        last_seq: "5",
        segments: [],
      }),
    );
    await session.retrySave();
    expect(session.stoppedSummary?.saved_count).toBe(2);
    expect(session.stoppedSummary?.unsaved_count).toBe(0);
  });
});
