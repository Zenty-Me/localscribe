import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import AiConfigModal from "@/components/AiConfigModal.vue";
import ImportVideoModal from "@/components/ImportVideoModal.vue";
import SettingsView from "@/views/SettingsView.vue";
import HistoryView from "@/views/HistoryView.vue";
import type {
  AiConfig,
  AiConnectionTestResult,
  GenerateAiNoteReq,
  SessionNoteRow,
  SessionRow,
  VideoImportEvent,
} from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import { makeAppError, makeSegment, makeSession, makeSnapshot } from "./support/fixtures";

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
    {
      id: "p2",
      name: "模型二",
      protocol: "openai_compatible",
      base_url: "https://api.example.com/v2",
      api_key: "sk-2",
      model: "m2",
      temperature: 0.3,
    },
  ],
};

function makeNote(sessionId: string): SessionNoteRow {
  return {
    note_id: "note-video-1",
    session_id: sessionId,
    title: "视频笔记",
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "摘要",
    markdown: "# 视频笔记\n\n正文",
    structured: null,
    custom_instruction: null,
    source_last_seq: "1",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
  };
}

function makeVideoSession(id: string): SessionRow {
  return makeSession({
    id,
    title: "导入的视频",
    status: "completed",
    source_platform: "youtube",
    source_url: "https://example.com/video",
  });
}

describe("round 7 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    vi.restoreAllMocks();
  });

  it("R7-01 prunes batch selections live and closes an invalidated delete confirmation", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = structuredClone(CONFIG);
    const youtube = makeSession({
      id: "sess-1",
      title: "YouTube 视频",
      status: "completed",
      source_platform: "youtube",
      segment_count: 1,
    });
    const bilibili = makeSession({
      id: "sess-2",
      title: "B 站视频",
      status: "completed",
      source_platform: "bilibili",
      segment_count: 1,
    });
    transport.sessionListQueue.push({ sessions: [youtube, bilibili], next_cursor: null });
    transport.snapshotQueue.push(
      makeSnapshot({ session: youtube, segments: [makeSegment({ session_id: "sess-1" })] }),
    );
    const wrapper = mount(HistoryView, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();

    await wrapper.find('button[aria-label="管理列表"]').trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "批量删除…")!.trigger("click");
    await nextTick();
    await wrapper.find('input[aria-label="选择 YouTube 视频"]').setValue(true);
    await wrapper.find('input[aria-label="选择 B 站视频"]').setValue(true);
    await nextTick();
    expect(wrapper.find(".notes-batch-bar").text()).toContain("已选 2");

    await wrapper.find(".notes-batch-actions button").trigger("click");
    await nextTick();
    expect(wrapper.find(".modal-backdrop").exists()).toBe(true);

    const history = useHistoryStore();
    const app = useAppStore();
    transport.sessionListQueue.push({ sessions: [youtube], next_cursor: null });
    await history.loadSessions(true);
    await flushPromises();
    await nextTick();

    expect(history.sessions.map((s) => s.id)).toEqual(["sess-1"]);
    expect(wrapper.find(".modal-backdrop").exists()).toBe(false);
    expect(app.toasts.some((t) => t.message.includes("历史记录列表已更新，请重新核对"))).toBe(
      true,
    );
    expect(wrapper.find(".notes-batch-bar").text()).toContain("已选 1");
  });

  it("R7-02 surfaces config load failures and retries without overwriting saved config", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = structuredClone(CONFIG);
    const app = useAppStore();
    app.settingsTab = "ai";
    let failuresLeft = 2;
    vi.spyOn(transport, "getAiConfig").mockImplementation(async () => {
      if (failuresLeft > 0) {
        failuresLeft -= 1;
        throw makeAppError("internal", "配置文件读取失败");
      }
      return structuredClone(transport.aiConfig);
    });
    const ai = useAiStore();
    const saveSpy = vi.spyOn(transport, "saveAiConfig");

    const settings = mount(SettingsView, { global: { plugins: [pinia] } });
    mounted = settings;
    await flushPromises();
    expect(ai.configLoaded).toBe(false);
    expect(ai.configError?.message).toBe("配置文件读取失败");
    expect(settings.text()).toContain("无法读取 AI 模型配置");
    expect(settings.text()).toContain("查看详情");
    expect(settings.text()).toContain("重新读取");
    const manageButton = settings
      .findAll("button")
      .find((b) => b.text().includes("管理模型配置"))!;
    expect(manageButton.attributes("disabled")).toBeDefined();

    ai.openConfigModal();
    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    await flushPromises();
    expect(modal.text()).toContain("无法读取 AI 模型配置");
    expect(modal.find("#ai-name").exists()).toBe(false);
    expect(modal.text()).toContain("重新读取");
    expect(saveSpy).not.toHaveBeenCalled();

    await modal.findAll("button").find((b) => b.text() === "重新读取")!.trigger("click");
    await flushPromises();
    expect(ai.configLoaded).toBe(true);
    expect(ai.configError).toBeNull();
    expect(ai.config.profiles.map((p) => p.id)).toEqual(["p1", "p2"]);
    expect((modal.find("#ai-name").element as HTMLInputElement).value).toBe("模型一");
    expect(settings.text()).toContain("模型二");
    modal.unmount();
  });

  it("R7-02 validates profile fields inline while allowing an empty local API key", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = {
      ...structuredClone(CONFIG),
      profiles: [structuredClone(CONFIG.profiles[0])],
    };
    const ai = useAiStore();
    await ai.loadConfig();
    const saveSpy = vi.spyOn(transport, "saveAiConfig");
    ai.openConfigModal();
    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();

    await modal.find("#ai-name").setValue("");
    await modal.findAll("button").find((b) => b.text() === "保存配置")!.trigger("click");
    await nextTick();
    expect(modal.text()).toContain("请填写配置名称");
    expect(saveSpy).not.toHaveBeenCalled();

    await modal.find("#ai-name").setValue("本地 Ollama");
    await modal.find("#ai-base-url").setValue("ftp://localhost:11434/v1");
    await modal.findAll("button").find((b) => b.text() === "保存配置")!.trigger("click");
    await nextTick();
    expect(modal.text()).toContain("请输入完整的 http(s) 接口地址");
    expect(saveSpy).not.toHaveBeenCalled();

    await modal.find("#ai-base-url").setValue("http://localhost:11434/v1");
    await modal.find("#ai-model").setValue("llama3");
    await modal.find("#ai-key").setValue("");
    await modal.findAll("button").find((b) => b.text() === "保存配置")!.trigger("click");
    await flushPromises();
    expect(saveSpy).toHaveBeenCalledTimes(1);
    expect(transport.aiConfig.profiles[0]?.name).toBe("本地 Ollama");
    expect(transport.aiConfig.profiles[0]?.api_key).toBe("");
  });

  it("R7-03 opens the requested profile and ignores stale connection test results", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = structuredClone(CONFIG);
    const app = useAppStore();
    app.settingsTab = "ai";
    const ai = useAiStore();
    await ai.loadConfig();
    const settings = mount(SettingsView, { global: { plugins: [pinia] } });
    await flushPromises();
    const editButtons = settings.findAll(".settings-profile-row button");
    await editButtons[1].trigger("click");
    expect(ai.configModalOpen).toBe(true);
    expect(ai.configModalInitialProfileId).toBe("p2");
    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();
    expect((modal.find("#ai-name").element as HTMLInputElement).value).toBe("模型二");

    let resolveFirst!: (result: AiConnectionTestResult) => void;
    let testCall = 0;
    vi.spyOn(transport, "testAiConnection").mockImplementation((profile) => {
      testCall += 1;
      if (testCall === 1) {
        return new Promise<AiConnectionTestResult>((resolve) => {
          resolveFirst = resolve;
        });
      }
      return Promise.resolve({
        ok: true,
        latency_ms: 10,
        model: profile.model,
        message: "最新结果",
      });
    });

    await modal.findAll("button").find((b) => b.text() === "测试连接")!.trigger("click");
    await flushPromises();
    expect(ai.testingConnection).toBe(true);
    await modal.find("#ai-model").setValue("m2-changed");
    resolveFirst({ ok: true, latency_ms: 5, model: "m2", message: "过期结果" });
    await flushPromises();
    expect(modal.text()).not.toContain("过期结果");
    expect(ai.lastTestResult).toBeNull();

    await modal.findAll("button").find((b) => b.text() === "测试连接")!.trigger("click");
    await flushPromises();
    expect(modal.find(".test-result-pill").text()).toContain("最新结果");

    await modal.find('button[aria-label="显示 API Key"]').trigger("click");
    expect(modal.find("#ai-key").attributes("type")).toBe("text");
    await modal.findAll(".ai-profile-item")[0].trigger("click");
    await nextTick();
    expect(modal.find("#ai-key").attributes("type")).toBe("password");
    expect(modal.find(".test-result-pill").exists()).toBe(false);
    settings.unmount();
  });

  it("R7-03 asks for confirmation before deleting the last AI profile", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = {
      ...structuredClone(CONFIG),
      profiles: [structuredClone(CONFIG.profiles[0])],
    };
    const ai = useAiStore();
    await ai.loadConfig();
    ai.openConfigModal();
    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();

    await modal.findAll("button").find((b) => b.text() === "删除")!.trigger("click");
    await nextTick();
    expect(modal.text()).toContain("将停用 AI 整理");
    await modal.findAll("button").find((b) => b.text() === "取消")!.trigger("click");
    await nextTick();
    expect(modal.findAll(".ai-profile-item").length).toBeGreaterThan(1);
    expect((modal.find("#ai-name").element as HTMLInputElement).value).toBe("模型一");

    await modal.findAll("button").find((b) => b.text() === "删除")!.trigger("click");
    await nextTick();
    await modal.findAll("button").find((b) => b.text() === "确认删除")!.trigger("click");
    await nextTick();
    expect(modal.find(".preset-card").exists()).toBe(true);
    expect(modal.find("#ai-name").exists()).toBe(false);
  });

  it("R7-04 preserves saved custom image settings and isolates protocol switches", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = {
      ...structuredClone(CONFIG),
      image_gen: {
        enabled: true,
        protocol: "openai_compatible",
        base_url: "https://custom.example/v1",
        api_key: "sk-old",
        model: "custom-img",
        size: "1024x1024",
      },
    };
    const ai = useAiStore();
    await ai.loadConfig();
    ai.openConfigModal("image");
    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();

    expect((modal.find("#img-base").element as HTMLInputElement).value).toBe(
      "https://custom.example/v1",
    );
    expect((modal.find("#img-model").element as HTMLInputElement).value).toBe("custom-img");
    expect((modal.find("#img-size").element as HTMLSelectElement).value).toBe("1024x1024");
    expect(modal.find("#img-key").attributes("type")).toBe("password");
    await modal.findAll("button").find((b) => b.attributes("aria-label") === "显示 API Key")!.trigger("click");
    expect(modal.find("#img-key").attributes("type")).toBe("text");

    await modal.find("#img-proto").setValue("gemini");
    await nextTick();
    expect((modal.find("#img-base").element as HTMLInputElement).value).toBe(
      "https://generativelanguage.googleapis.com",
    );
    expect((modal.find("#img-model").element as HTMLInputElement).value).toBe(
      "gemini-2.5-flash-image",
    );
    expect((modal.find("#img-key").element as HTMLInputElement).value).toBe("");

    await modal.find("#img-proto").setValue("magpie_cli");
    await nextTick();
    expect((modal.find("#img-base").element as HTMLInputElement).value).toBe("magpie");
    expect((modal.find("#img-model").element as HTMLInputElement).value).toBe("");
  });

  it("R7-06 validates video URLs, remembers a failed URL, and exposes cookie/default-model hints", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = structuredClone(CONFIG);
    const ai = useAiStore();
    await ai.loadConfig();
    await ai.loadVideoTools();
    transport.importVideo = async (_req, onEvent) => {
      onEvent({
        type: "error",
        job_id: "vid-err",
        error: makeAppError("internal", "视频解析失败：网络不可达"),
      });
      return { job_id: "vid-err" };
    };
    ai.openImportModal();
    const modal = mount(ImportVideoModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();

    expect(modal.find("details.import-cookie-details").exists()).toBe(true);
    expect(modal.find("details.import-cookie-details").attributes("open")).toBeUndefined();
    expect(modal.text()).toContain("需要登录态的字幕（可选）");
    expect(modal.find(".import-auto-model-hint").text()).toContain("模型一");

    await modal.find("#video-url-input").setValue("ftp://example.com/video");
    await modal.find("#video-url-input").trigger("keydown.enter");
    await nextTick();
    expect(modal.text()).toContain("请输入完整的 http(s) 视频链接");
    expect(ai.importingVideo).toBe(false);
    expect(modal.find(".import-video-modal").exists()).toBe(true);

    await modal.find("#video-url-input").setValue("https://example.com/video");
    await modal.findAll("button").find((b) => b.text() === "开始导入")!.trigger("click");
    await flushPromises();
    expect(modal.find(".import-video-modal").exists()).toBe(false);
    expect(ai.importingVideo).toBe(false);
    expect(ai.lastFailedImportUrl).toBe("https://example.com/video");

    ai.openImportModal();
    await nextTick();
    await flushPromises();
    expect((modal.find("#video-url-input").element as HTMLInputElement).value).toBe(
      "https://example.com/video",
    );
  });

  it("R7-06 shows progress while importing and snapshots visual options for auto-organization", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = structuredClone(CONFIG);
    const ai = useAiStore();
    await ai.loadConfig();
    await ai.loadVideoTools();
    let importOnEvent: ((ev: VideoImportEvent) => void) | null = null;
    transport.importVideo = async (_req, onEvent) => {
      importOnEvent = onEvent;
      return { job_id: "vid-snapshot" };
    };
    const generationRequests: GenerateAiNoteReq[] = [];
    transport.generateAiNoteImpl = async (req, onEvent) => {
      generationRequests.push(req);
      const note = makeNote(req.session_id);
      transport.notesBySession[req.session_id] = [note];
      onEvent({
        type: "started",
        job_id: "ai-snap",
        session_id: req.session_id,
        model: "m1",
        template: req.template ?? "auto",
      });
      onEvent({ type: "completed", job_id: "ai-snap", note });
      return { job_id: "ai-snap" };
    };
    ai.openImportModal();
    const modal = mount(ImportVideoModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = modal;
    await flushPromises();

    const chips = modal.findAll(".visual-chip");
    for (const label of chips) {
      const text = label.text();
      const checkbox = label.find('input[type="checkbox"]');
      if (text.includes("视频原画关键帧") || text.includes("矢量流程图")) {
        await checkbox.setValue(false);
      }
    }
    await modal.find("#video-url-input").setValue("https://example.com/video");
    await modal.findAll("button").find((b) => b.text() === "开始导入")!.trigger("click");
    await flushPromises();
    expect(ai.importingVideo).toBe(true);
    expect(modal.find(".import-video-modal").exists()).toBe(false);

    ai.setVisualOptions({
      include_keyframes: true,
      include_mermaid: true,
      include_ai_images: true,
      max_keyframes: 4,
      max_ai_images: 2,
    });
    ai.openImportModal();
    await nextTick();
    await flushPromises();
    expect(modal.find(".import-running-box").exists()).toBe(true);
    expect(modal.find("#video-url-input").exists()).toBe(false);
    expect(modal.text()).toContain("取消导入");
    expect(modal.text()).toContain("关闭，后台继续");

    importOnEvent!({
      type: "completed",
      job_id: "vid-snapshot",
      session: makeVideoSession("sess-video-snap"),
      used_subtitles: true,
    });
    await flushPromises();
    expect(generationRequests).toHaveLength(1);
    expect(generationRequests[0]?.visuals).toEqual({
      include_keyframes: false,
      include_mermaid: false,
      include_ai_images: false,
      max_keyframes: 4,
      max_ai_images: 2,
    });
  });
});
