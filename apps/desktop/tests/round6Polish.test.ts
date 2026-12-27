import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { parseStrictTimestampMs, renderMarkdown } from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useHistoryStore } from "@/stores/history";
import AiNotePanel from "@/components/AiNotePanel.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import HistoryView from "@/views/HistoryView.vue";
import type { AiConfig, AssetCaptureResult, SessionNoteRow } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import { SESSION_ID, makeSegment, makeSession, makeSnapshot } from "./support/fixtures";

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

const CONFIG_WITH_IMAGE: AiConfig = {
  ...CONFIG,
  image_gen: {
    enabled: true,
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
    ...overrides,
  };
}

async function setupNotePanel(
  config: AiConfig,
  noteOverrides: Partial<SessionNoteRow> = {},
): Promise<{ pinia: ReturnType<typeof createPinia>; transport: MockTransport; ai: ReturnType<typeof useAiStore> }> {
  const transport = new MockTransport();
  const pinia = createPinia();
  setActivePinia(pinia);
  setIpcTransport(transport);
  const ai = useAiStore();
  transport.aiConfig = config;
  await ai.loadConfig();
  const note = makeNote(noteOverrides);
  transport.notesBySession[SESSION_ID] = [note];
  await ai.loadNotes(SESSION_ID);
  ai.selectedNoteId = note.note_id;
  return { pinia, transport, ai };
}

describe("round 6 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    setIpcTransport(null);
    document.body.innerHTML = "";
    localStorage.clear();
  });

  it("R6-05 parses strict timestamps and keeps invalid ones as plain text", () => {
    expect(parseStrictTimestampMs("01:23")).toBe(83_000);
    expect(parseStrictTimestampMs("1:23")).toBe(83_000);
    expect(parseStrictTimestampMs("001:05")).toBe(65_000);
    expect(parseStrictTimestampMs("01:02:03")).toBe(3_723_000);
    expect(parseStrictTimestampMs("00:00")).toBe(0);
    expect(parseStrictTimestampMs("01:75")).toBeNull();
    expect(parseStrictTimestampMs("01:75abc")).toBeNull();
    expect(parseStrictTimestampMs("00:85")).toBeNull();
    expect(parseStrictTimestampMs("01:02:60")).toBeNull();
    expect(parseStrictTimestampMs("1:2")).toBeNull();
    expect(parseStrictTimestampMs("1234:00")).toBeNull();

    const { html } = renderMarkdown("无效 [00:85]，有效 [01:23]。");
    expect(html).not.toContain('data-ts-ms="85000"');
    expect(html).toContain("[00:85]");
    expect(html).toContain('data-ts-ms="83000"');

    const { html: mermaidHtml } = renderMarkdown("```mermaid\ngraph TD\nA-->B\n```");
    expect(mermaidHtml).toContain('data-state="loading"');
    expect(mermaidHtml).toContain("正在绘图…");
    expect(mermaidHtml).toMatch(/data-mermaid-export="[^"]+" disabled/);
  });

  it("R6-06/R6-07 handles image failure and only opens the lightbox after load", async () => {
    const { pinia } = await setupNotePanel(CONFIG_WITH_IMAGE, {
      markdown: "# 图文\n\n![长图注 [01:23]](localscribe-asset://sess-1/a.png)",
    });
    const wrapper = mount(AiNotePanel, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
      props: {
        sessionId: SESSION_ID,
        sessionTitle: "测试会话",
        segmentCount: 2,
        hasVideoSource: true,
      },
    });
    mounted = wrapper;
    await flushPromises();
    expect(wrapper.find(".md-figure-media").classes()).toContain("is-loading");
    expect(wrapper.find("figcaption").find('button[data-ts-ms="83000"]').exists()).toBe(true);

    await wrapper.find(".md-img-trigger").trigger("click");
    expect(wrapper.find(".image-lightbox").exists()).toBe(false);

    await wrapper.find("img.md-img").trigger("error");
    await nextTick();
    expect(wrapper.find(".md-figure-media").classes()).toContain("is-error");
    const failed = wrapper.find(".md-img-failed");
    expect((failed.element as HTMLElement).hidden).toBe(false);
    expect(failed.text()).toContain("图片加载失败");
    expect(failed.text()).toContain("重试");
    expect(wrapper.find("figcaption").find('button[data-ts-ms="83000"]').exists()).toBe(true);

    await wrapper.find("[data-img-retry]").trigger("click");
    expect(wrapper.find(".md-figure-media").classes()).toContain("is-loading");
    await wrapper.find("img.md-img").trigger("load");
    await nextTick();
    expect(wrapper.find(".md-figure-media").classes()).toContain("is-loaded");

    const trigger = wrapper.find(".md-img-trigger");
    await trigger.trigger("click");
    await nextTick();
    await nextTick();
    expect(wrapper.find(".lightbox-figure").exists()).toBe(true);
    expect(wrapper.find(".lightbox-caption-text").text()).toContain("长图注");
    const closeBtn = wrapper.find(".lightbox-caption button");
    expect(document.activeElement).toBe(closeBtn.element);
    await wrapper.find(".lightbox-figure").trigger("keydown", { key: "Tab" });
    expect(document.activeElement).toBe(closeBtn.element);
    await closeBtn.trigger("click");
    await nextTick();
    expect(wrapper.find(".lightbox-figure").exists()).toBe(false);
    expect(document.activeElement).toBe(trigger.element);
  });

  it("R6-01 locks source and capture actions while a frame capture is in flight", async () => {
    const { pinia, transport, ai } = await setupNotePanel(CONFIG_WITH_IMAGE);
    let resolveFrame: (() => void) | null = null;
    let frameCalls = 0;
    transport.captureVideoFrame = () =>
      new Promise<AssetCaptureResult>((resolve) => {
        frameCalls += 1;
        resolveFrame = () =>
          resolve({
            asset_url: `localscribe-asset://${SESSION_ID}/frame_83000.jpg`,
            local_path: "frame_83000.jpg",
            caption: "视频画面 [01:23]",
          });
      });

    const wrapper = mount(AiNotePanel, {
      global: { plugins: [pinia], stubs: { teleport: true } },
      props: {
        sessionId: SESSION_ID,
        sessionTitle: "测试会话",
        segmentCount: 2,
        hasVideoSource: true,
      },
    });
    mounted = wrapper;
    await flushPromises();

    await wrapper.findAll("button").find((b) => b.text() === "补图")!.trigger("click");
    await nextTick();
    const tsInput = wrapper.find('input[aria-label="截取视频时间戳"]');
    await tsInput.setValue("00:85");
    await nextTick();
    expect(wrapper.find("#frame-ts-hint").text()).toContain("格式应为");
    expect(
      wrapper.findAll("button").find((b) => b.text() === "截取该帧")!.attributes("disabled"),
    ).toBeDefined();

    await tsInput.setValue("01:23");
    await nextTick();
    expect(wrapper.find("#frame-ts-hint").text()).not.toContain("格式应为");
    const captureButton = wrapper.findAll("button").find((b) => b.text() === "截取该帧")!;
    expect(captureButton.attributes("disabled")).toBeUndefined();
    await captureButton.trigger("click");
    await nextTick();

    expect(frameCalls).toBe(1);
    expect(ai.capturingAssetTask).toEqual({ noteId: "note-1", kind: "frame" });
    expect(wrapper.findAll("button").find((b) => b.text() === "源码")!.attributes("disabled")).toBeDefined();
    expect(wrapper.findAll("button").find((b) => b.text() === "截取中…")!.attributes("disabled")).toBeDefined();

    resolveFrame!();
    await flushPromises();
    await nextTick();
    expect(ai.capturingAssetTask).toBeNull();
    expect(wrapper.findAll("button").find((b) => b.text() === "源码")!.attributes("disabled")).toBeUndefined();

    ai.savingNote = true;
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "补图")!.trigger("click");
    await nextTick();
    expect(
      wrapper.findAll("button").find((b) => b.text() === "截取该帧")!.attributes("disabled"),
    ).toBeDefined();
    expect(
      wrapper.findAll("button").find((b) => b.text() === "生成配图")!.attributes("disabled"),
    ).toBeDefined();
    await expect(ai.captureFrameAndAppend(makeNote(), 1000)).rejects.toThrow("正在为当前笔记补图");
    ai.savingNote = false;
  });

  it("R6-03 guards duplicate image generation on Enter and shows progress only on the active action", async () => {
    const { pinia, transport, ai } = await setupNotePanel(CONFIG_WITH_IMAGE);
    let resolveImage: (() => void) | null = null;
    let imageCalls = 0;
    transport.generateNoteImage = () =>
      new Promise<AssetCaptureResult>((resolve) => {
        imageCalls += 1;
        resolveImage = () =>
          resolve({
            asset_url: `localscribe-asset://${SESSION_ID}/ai_mock.png`,
            local_path: "ai_mock.png",
            caption: "AI 概念配图",
          });
      });

    const wrapper = mount(AiNotePanel, {
      global: { plugins: [pinia], stubs: { teleport: true } },
      props: {
        sessionId: SESSION_ID,
        sessionTitle: "测试会话",
        segmentCount: 2,
        hasVideoSource: true,
      },
    });
    mounted = wrapper;
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "补图")!.trigger("click");
    await nextTick();
    const promptInput = wrapper.find(".ai-regen-input");
    await promptInput.setValue("架构示意图");
    await promptInput.trigger("keydown.enter");
    await promptInput.trigger("keydown.enter");
    await nextTick();

    expect(imageCalls).toBe(1);
    expect(ai.capturingAssetTask).toEqual({ noteId: "note-1", kind: "image" });
    expect(wrapper.findAll("button").find((b) => b.text() === "生成中…")!.attributes("disabled")).toBeDefined();
    const frameButton = wrapper.findAll("button").find((b) => b.text() === "截取该帧")!;
    expect(frameButton.attributes("disabled")).toBeDefined();
    expect(wrapper.findAll("button").some((b) => b.text() === "截取中…")).toBe(false);

    resolveImage!();
    await flushPromises();
    await nextTick();
    expect(ai.capturingAssetTask).toBeNull();
  });

  it("R6-03 opens image generation config directly when image generation is not configured", async () => {
    const { pinia, ai } = await setupNotePanel(CONFIG);
    const wrapper = mount(AiNotePanel, {
      global: { plugins: [pinia], stubs: { teleport: true } },
      props: {
        sessionId: SESSION_ID,
        sessionTitle: "测试会话",
        segmentCount: 2,
        hasVideoSource: true,
      },
    });
    mounted = wrapper;
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "补图")!.trigger("click");
    await nextTick();
    const promptInput = wrapper.find(".ai-regen-input");
    await promptInput.setValue("保留这段描述");
    const configButton = wrapper.findAll("button").find((b) => b.text() === "配置 AI 配图")!;
    expect(configButton).toBeTruthy();
    await configButton.trigger("click");
    await nextTick();

    expect(ai.configModalOpen).toBe(true);
    expect(ai.configModalInitialTab).toBe("image");
    expect((promptInput.element as HTMLInputElement).value).toBe("保留这段描述");

    const modal = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    await flushPromises();
    expect(modal.find("#img-proto").exists()).toBe(true);
    modal.unmount();
  });

  it("R6-02 prunes hidden batch selections on refresh and keeps failed deletions selected with source tags", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = CONFIG;
    const youtube = makeSession({
      id: "sess-1",
      title: "YouTube 视频",
      status: "completed",
      source_platform: "youtube",
      last_committed_ms: 61_000,
      segment_count: 1,
    });
    const bilibili = makeSession({
      id: "sess-2",
      title: "B 站视频",
      status: "completed",
      source_platform: "bilibili",
      last_committed_ms: 120_000,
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
    expect(wrapper.find(".note-list-meta").text()).toContain("YouTube");

    const listButton = wrapper.find('button[aria-label="管理列表"]');
    await listButton.trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "批量删除…")!.trigger("click");
    await nextTick();
    const checkYoutube = wrapper.find('input[aria-label="选择 YouTube 视频"]');
    const checkBilibili = wrapper.find('input[aria-label="选择 B 站视频"]');
    await checkYoutube.setValue(true);
    await checkBilibili.setValue(true);
    await nextTick();
    expect(wrapper.find(".notes-batch-bar").text()).toContain("已选 2");

    transport.sessionListQueue.push({ sessions: [youtube], next_cursor: null });
    await wrapper.find('button[aria-label="管理列表"]').trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "刷新列表")!.trigger("click");
    await flushPromises();
    await flushPromises();
    expect(wrapper.find(".notes-batch-bar").text()).toContain("已选 1");
    expect(
      (wrapper.find('input[aria-label="选择 YouTube 视频"]').element as HTMLInputElement).checked,
    ).toBe(true);
    expect(wrapper.find('input[aria-label="选择 B 站视频"]').exists()).toBe(false);
  });

  it("R6-02 keeps failed batch deletions selected for retry and renders source short labels", async () => {
    const transport = new MockTransport();
    const pinia = createPinia();
    setActivePinia(pinia);
    setIpcTransport(transport);
    transport.aiConfig = CONFIG;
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
    transport.snapshotQueue.push(
      makeSnapshot({ session: bilibili, segments: [makeSegment({ session_id: "sess-2" })] }),
    );
    transport.deleteSession = async (req) => {
      if (req.session_id === "sess-2") throw new Error("disk busy");
    };
    const wrapper = mount(HistoryView, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    mounted = wrapper;
    await flushPromises();
    await flushPromises();
    expect(wrapper.findAll(".note-list-meta").some((el) => el.text().includes("B 站"))).toBe(true);

    await wrapper.find('button[aria-label="管理列表"]').trigger("click");
    await wrapper.findAll("button").find((b) => b.text() === "批量删除…")!.trigger("click");
    await nextTick();
    await wrapper.find('input[aria-label="选择 YouTube 视频"]').setValue(true);
    await wrapper.find('input[aria-label="选择 B 站视频"]').setValue(true);
    await nextTick();
    await wrapper.find(".notes-batch-actions button").trigger("click");
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "确认删除")!.trigger("click");
    await flushPromises();
    await flushPromises();

    const history = useHistoryStore();
    expect(history.sessions.map((s) => s.id)).toEqual(["sess-2"]);
    expect(wrapper.find(".notes-batch-bar").text()).toContain("已选 1");
    expect(
      (wrapper.find('input[aria-label="选择 B 站视频"]').element as HTMLInputElement).checked,
    ).toBe(true);
  });
});
