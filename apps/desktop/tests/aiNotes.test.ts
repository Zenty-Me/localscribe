import { beforeEach, describe, expect, it } from "vitest";
import { nextTick } from "vue";
import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { renderMarkdown, resolveAssetUrl, toggleMarkdownTask } from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import AiNotePanel from "@/components/AiNotePanel.vue";
import AiConfigModal from "@/components/AiConfigModal.vue";
import ImportVideoModal from "@/components/ImportVideoModal.vue";
import { MockTransport } from "./support/MockTransport";
import type { AiConfig, SessionNoteRow, SessionRow, VideoImportEvent } from "@/types/protocol";

function makeNote(overrides: Partial<SessionNoteRow> = {}): SessionNoteRow {
  return {
    note_id: "note-1",
    session_id: "sess-1",
    title: "AI 架构复盘",
    template: "auto",
    provider_id: "deepseek-1",
    model: "deepseek-chat",
    summary: "核心摘要：完成 GPU 推理迁移并实现 AI 笔记。",
    markdown: [
      "# AI 架构复盘",
      "",
      "## 行动项与待办",
      "- [ ] 补齐单元测试 [01:23]",
      "- [x] 完成数据库迁移 [02:05]",
    ].join("\n"),
    structured: {
      scene: "技术讨论",
      tags: ["Rust", "Tauri"],
      highlights: ["吞吐提升 2.3x"],
      action_items: [
        { text: "补齐单元测试", owner: null, done: false, timestamp_ms: 83_000 },
        { text: "完成数据库迁移", owner: null, done: true, timestamp_ms: 125_000 },
      ],
      terms: [{ term: "WASAPI", definition: "Windows 底层音频采集接口" }],
    },
    custom_instruction: null,
    source_last_seq: "10",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
    ...overrides,
  };
}

describe("markdown renderer & task toggler", () => {
  it("escapes raw HTML, extracts heading outline, renders GFM tables, code, tasks and clickable timestamps", () => {
    const src = [
      "# 标题 <script>alert(1)</script>",
      "",
      "## 核心结论",
      "在 [01:23] 提到 `Qwen3-ASR` 性能翻倍，见 [文档](https://example.com)。",
      "",
      "### 对比表",
      "| 方案 | 精度 |",
      "| --- | --- |",
      "| CPU | 一般 |",
      "| CUDA | 极高 |",
      "",
      "- [ ] 待办一 [00:15]",
      "- [x] 已完成",
      "",
      "```rust",
      "fn main() { println!(\"ok\"); }",
      "```",
    ].join("\n");

    const { html, outline } = renderMarkdown(src);
    expect(html).not.toContain("<script>");
    expect(html).toContain("&lt;script&gt;");
    expect(outline.map((h) => [h.level, h.text])).toEqual([
      [2, "核心结论"],
      [3, "对比表"],
    ]);
    expect(html).toContain('data-ts-ms="83000"');
    expect(html).toContain('data-ts-ms="15000"');
    expect(html).toContain("<table class=\"md-table\">");
    expect(html).toContain('data-task-index="0"');
    expect(html).toContain('data-task-index="1" checked');
    expect(html).toContain("<code class=\"md-inline-code\">Qwen3-ASR</code>");
    expect(html).toContain('<span class="md-code-lang">rust</span>');
  });

  it("parses escaped pipes, column alignment and numeric columns in GFM tables", () => {
    const src = [
      "| 项目 | 数量 | 金额 | 比例 | 备注 |",
      "| :--- | --- | ---: | :---: | --- |",
      "| A \\| B | 12 | ¥1,200 | -90% | 说明 |",
      "| C | 3 | 300 | 12.5% | 普通文本 |",
    ].join("\n");

    const { html } = renderMarkdown(src);
    expect(html).toContain("A | B");
    expect(html).toContain('<th class="md-align-left">项目</th>');
    expect(html).toContain('<th class="md-col-num md-align-right">数量</th>');
    expect(html).toContain('<td class="md-col-num md-align-right">12</td>');
    expect(html).toContain('<th class="md-col-num md-align-right">金额</th>');
    expect(html).toContain('<td class="md-col-num md-align-right">¥1,200</td>');
    expect(html).toContain('<th class="md-col-num md-align-center">比例</th>');
    expect(html).toContain('<td class="md-col-num md-align-center">-90%</td>');
    expect(html).toContain('<th>备注</th>');
    expect(html).toContain('<td>说明</td>');
  });

  it("renders nested sublists, joins continuation lines and keeps task indices in source order", () => {
    const md = [
      "- [ ] parent task",
      "  continued line",
      "  - [x] child task",
      "    child continued line",
      "  - plain child",
      "- [ ] second top",
    ].join("\n");

    const { html } = renderMarkdown(md);
    expect(html).toContain("parent task continued line");
    expect(html).toContain("child task child continued line");
    const parentIdx = html.indexOf('data-task-index="0"');
    const childIdx = html.indexOf('data-task-index="1"');
    const topIdx = html.indexOf('data-task-index="2"');
    expect(parentIdx).toBeGreaterThan(-1);
    expect(childIdx).toBeGreaterThan(parentIdx);
    expect(topIdx).toBeGreaterThan(childIdx);
    expect(html).toMatch(
      /data-task-index="0"[\s\S]*<ul class="md-list">[\s\S]*data-task-index="1"/,
    );
    expect(html).toContain("plain child");
    expect(toggleMarkdownTask(md, 1)).toContain("  - [ ] child task");
  });

  it("splits blockquotes into paragraphs on blank lines and joins soft-wrapped English lines", () => {
    const md = ["> First line", "> wraps here", ">", "> Second paragraph"].join("\n");

    expect(renderMarkdown(md).html).toBe(
      '<blockquote class="md-quote"><p>First line wraps here</p><p>Second paragraph</p></blockquote>',
    );
  });

  it("toggles only the target markdown checkbox index", () => {
    const md = "- [ ] A\n- [x] B\n- [ ] C";
    expect(toggleMarkdownTask(md, 0)).toBe("- [x] A\n- [x] B\n- [ ] C");
    expect(toggleMarkdownTask(md, 1)).toBe("- [ ] A\n- [ ] B\n- [ ] C");
    expect(toggleMarkdownTask(md, 2)).toBe("- [ ] A\n- [x] B\n- [x] C");
  });

  it("never loops infinitely on incomplete streaming prefixes (#, ##, #####, hashtags, partial fences/tables)", () => {
    const sample = [
      "# 标题",
      "#tag 无空格",
      "##### 五级标题",
      "| A | B |",
      "|---|---|",
      "| 1 | 2 |",
      "```ts",
      "const x = 1;",
    ].join("\n");
    for (let k = 1; k <= sample.length; k += 1) {
      const res = renderMarkdown(sample.slice(0, k));
      expect(typeof res.html).toBe("string");
    }
  });

  it("renders localscribe-asset figures, mermaid diagram cards, and hides visual marker comments", () => {
    expect(resolveAssetUrl("localscribe-asset://sess-1/frame_1000.jpg")).toBe(
      "http://localscribe-asset.localhost/sess-1/frame_1000.jpg",
    );
    expect(resolveAssetUrl("https://example.com/a.png")).toBe("https://example.com/a.png");

    const src = [
      "<!-- FRAME: 01:23 | 核心架构页 -->",
      "![核心架构页 [01:23]](localscribe-asset://sess-1/frame_83000.jpg)",
      "",
      "```mermaid",
      "flowchart LR",
      "  A[视频链接] --> B[提取字幕]",
      "```",
    ].join("\n");

    const { html } = renderMarkdown(src);
    expect(html).not.toContain("<!-- FRAME:");
    expect(html).toContain('class="md-figure"');
    expect(html).toContain('src="http://localscribe-asset.localhost/sess-1/frame_83000.jpg"');
    expect(html).toContain('data-zoom-src="http://localscribe-asset.localhost/sess-1/frame_83000.jpg"');
    expect(html).toContain('data-ts-ms="83000"');
    expect(html).toContain('class="md-mermaid-card"');
    expect(html).toContain('data-mermaid-export="md-mermaid-1"');
    expect(html).toContain('data-mermaid-copy="');
  });
});

const BASE_CONFIG: AiConfig = {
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
      base_url: "https://api.example.com/v1",
      api_key: "sk-2",
      model: "m2",
      temperature: 0.3,
    },
  ],
  image_gen: {
    enabled: true,
    protocol: "magpie_cli",
    base_url: "magpie",
    api_key: "",
    model: "",
    size: "16:9",
  },
};

function makeVideoSession(id: string, sourceUrl: string): SessionRow {
  return {
    id,
    title: `视频 ${id}`,
    started_utc: "2026-12-27T12:00:00Z",
    ended_utc: "2026-12-27T12:05:00Z",
    status: "completed",
    model_id: "video-subtitle-import",
    model_version: "yt-dlp",
    precision: "int8",
    backend: "cpu",
    last_seq: "1",
    last_committed_ms: 1000,
    segment_count: 1,
    gap_count: 0,
    end_reason: "video_subtitle",
    preview_text: "预览",
    source_url: sourceUrl,
    source_platform: "youtube",
  };
}

describe("useAiStore", () => {
  let transport: MockTransport;
  let pinia: ReturnType<typeof createPinia>;

  beforeEach(() => {
    pinia = createPinia();
    setActivePinia(pinia);
    transport = new MockTransport();
    setIpcTransport(transport);
  });

  it("loads/saves provider config and resolves activeProfile", async () => {
    const ai = useAiStore();
    await ai.loadConfig();
    expect(ai.hasConfiguredProvider).toBe(false);

    await ai.saveConfig({
      active_profile_id: "deepseek-1",
      default_template: "meeting",
      auto_rename_unnamed: true,
      profiles: [
        {
          id: "deepseek-1",
          name: "DeepSeek",
          protocol: "openai_compatible",
          base_url: "https://api.deepseek.com/v1",
          api_key: "sk-test",
          model: "deepseek-chat",
          temperature: 0.3,
        },
      ],
    });

    expect(ai.hasConfiguredProvider).toBe(true);
    expect(ai.activeProfile?.model).toBe("deepseek-chat");
  });

  it("streams AI note generation, toggles action items in sync, deletes and handles export overwrite", async () => {
    const ai = useAiStore();
    await ai.saveConfig({
      active_profile_id: "claude-1",
      default_template: "auto",
      auto_rename_unnamed: true,
      profiles: [
        {
          id: "claude-1",
          name: "Anthropic Claude",
          protocol: "anthropic",
          base_url: "https://api.anthropic.com",
          api_key: "sk-ant-test",
          model: "claude-sonnet-4-5",
          temperature: 0.3,
        },
      ],
    });

    const completedNote = makeNote();
    transport.generateAiNoteImpl = async (_req, onEvent) => {
      onEvent({
        type: "started",
        job_id: "job-1",
        session_id: "sess-1",
        model: "claude-sonnet-4-5",
        template: "auto",
      });
      onEvent({ type: "chunk", job_id: "job-1", delta: "# AI 架构复盘\n\n" });
      onEvent({
        type: "completed",
        job_id: "job-1",
        note: completedNote,
      });
      transport.notesBySession["sess-1"] = [completedNote];
      return { job_id: "job-1" };
    };

    let callbackTitle = "";
    await ai.generateNote({
      sessionId: "sess-1",
      template: "auto",
      onCompleted: (n) => {
        callbackTitle = n.title;
      },
    });

    expect(callbackTitle).toBe("AI 架构复盘");
    expect(ai.generating).toBe(false);
    expect(ai.notesForSession("sess-1")).toHaveLength(1);
    expect(ai.selectedNoteId).toBe("note-1");

    // Toggle task #0 -> updates both markdown and structured.action_items
    await ai.toggleTaskInNote(completedNote, 0);
    const updated = ai.notesForSession("sess-1")[0];
    expect(updated.markdown).toContain("- [x] 补齐单元测试 [01:23]");
    expect(updated.structured?.action_items[0]?.done).toBe(true);

    // Export overwrite flow
    transport.exportTargetQueue.push({
      grant_id: "g-1",
      display_name: "AI架构复盘-AI笔记.md",
      exists: true,
    });
    let exportCalls = 0;
    transport.exportNoteImpl = async (req) => {
      exportCalls += 1;
      if (!req.overwrite_confirmed) {
        throw {
          code: "export_target_exists",
          stage: "export",
          message: "目标文件已存在",
          retryable: false,
          native_code: null,
        };
      }
      return {
        path: "C:\\exports\\AI架构复盘-AI笔记.md",
        format: "markdown",
        last_seq: "1",
        segment_count: 1,
      };
    };

    const firstAttempt = await ai.exportNote(updated);
    expect(firstAttempt).toBeNull();
    expect(ai.pendingNoteOverwrite?.grantId).toBe("g-1");

    const confirmed = await ai.confirmNoteOverwrite();
    expect(exportCalls).toBe(2);
    expect(confirmed?.path).toBe("C:\\exports\\AI架构复盘-AI笔记.md");
    expect(ai.pendingNoteOverwrite).toBeNull();

    // Delete note
    await ai.deleteNote(updated);
    expect(ai.notesForSession("sess-1")).toHaveLength(0);
  });

  it("imports video sessions and appends on-demand captured frames and generated images", async () => {
    const ai = useAiStore();
    const baseNote = makeNote({ session_id: "sess-vid-1" });
    transport.notesBySession["sess-vid-1"] = [baseNote];
    await ai.loadNotes("sess-vid-1");

    let importedId: string | null = null;
    await ai.importVideo({
      url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      cookiesBrowser: "edge",
      onCompleted: (session, usedSubtitles) => {
        importedId = usedSubtitles ? session.id : null;
      },
    });
    expect(importedId).toBe("sess-video-mock");
    expect(ai.importingVideo).toBe(false);
    expect(ai.importError).toBeNull();

    const frameAsset = await ai.captureFrameAndAppend(baseNote, 83_000, "关键架构图 [01:23]");
    expect(frameAsset.asset_url).toBe("localscribe-asset://sess-vid-1/frame_83000.jpg");
    expect(ai.notesForSession("sess-vid-1")[0].markdown).toContain(
      "![关键架构图 [01:23]](localscribe-asset://sess-vid-1/frame_83000.jpg)",
    );

    const imgAsset = await ai.generateImageAndAppend(
      ai.notesForSession("sess-vid-1")[0],
      "flat vector architecture diagram",
      "流程示意",
    );
    expect(imgAsset.asset_url).toBe("localscribe-asset://sess-vid-1/ai_mock.png");
    expect(ai.notesForSession("sess-vid-1")[0].markdown).toContain("![流程示意](localscribe-asset://sess-vid-1/ai_mock.png)");
  });

  it("keeps concurrent edits made while a frame capture is in flight", async () => {
    const ai = useAiStore();
    let resolveCapture!: () => void;
    transport.captureVideoFrame = (req) =>
      new Promise((resolve) => {
        resolveCapture = () =>
          resolve({
            asset_url: `localscribe-asset://${req.session_id}/frame_${req.timestamp_ms}.jpg`,
            local_path: "frame.jpg",
            caption: req.caption ?? "视频关键帧",
          });
      });
    const original = makeNote({ markdown: "初始正文" });
    transport.notesBySession["sess-1"] = [original];
    await ai.loadNotes("sess-1");
    const pending = ai.captureFrameAndAppend(original, 10_000, "关键帧");
    await flushPromises();
    const latest = ai.notesForSession("sess-1")[0];
    await ai.updateNote(latest, { markdown: "用户刚保存的新正文" });
    resolveCapture();
    await pending;
    const finalMarkdown = ai.notesForSession("sess-1")[0].markdown;
    expect(finalMarkdown).toContain("用户刚保存的新正文");
    expect(finalMarkdown).toContain(
      "![关键帧](localscribe-asset://sess-1/frame_10000.jpg)",
    );
  });

  it("handles consecutive generateNote runs when completed arrives before the receipt", async () => {
    const ai = useAiStore();
    await ai.saveConfig(BASE_CONFIG);
    let seq = 0;
    transport.generateAiNoteImpl = async (_req, onEvent) => {
      seq += 1;
      const jobId = `job-${seq}`;
      const note = makeNote({ note_id: `note-${seq}`, title: `笔记 ${seq}` });
      onEvent({
        type: "started",
        job_id: jobId,
        session_id: "sess-1",
        model: "m1",
        template: "auto",
      });
      onEvent({ type: "completed", job_id: jobId, note });
      transport.notesBySession["sess-1"] = [note];
      return { job_id: jobId };
    };
    const completedTitles: string[] = [];
    const onCompleted = (n: SessionNoteRow) => {
      completedTitles.push(n.title);
    };
    await ai.generateNote({ sessionId: "sess-1", template: "auto", onCompleted });
    expect(ai.currentJobId).toBeNull();
    await ai.generateNote({ sessionId: "sess-1", template: "auto", onCompleted });
    expect(completedTitles).toEqual(["笔记 1", "笔记 2"]);
    expect(ai.generating).toBe(false);
    expect(ai.currentJobId).toBeNull();
  });

  it("handles consecutive importVideo runs when completed arrives before the receipt", async () => {
    const ai = useAiStore();
    let seq = 0;
    transport.importVideo = async (req, onEvent) => {
      seq += 1;
      const jobId = `vid-${seq}`;
      onEvent({
        type: "progress",
        job_id: jobId,
        stage: "extracting",
        message: "解析中",
        percent: 50,
      });
      onEvent({
        type: "completed",
        job_id: jobId,
        session: makeVideoSession(`sess-v-${seq}`, req.url),
        used_subtitles: true,
      });
      return { job_id: jobId };
    };
    const completedIds: string[] = [];
    const onCompleted = (session: SessionRow) => {
      completedIds.push(session.id);
    };
    await ai.importVideo({ url: "https://example.com/1", cookiesBrowser: null, onCompleted });
    expect(ai.importingVideo).toBe(false);
    await ai.importVideo({ url: "https://example.com/2", cookiesBrowser: null, onCompleted });
    expect(completedIds).toEqual(["sess-v-1", "sess-v-2"]);
    expect(ai.importingVideo).toBe(false);
  });

  it("shows a completion warning toast instead of success when generation degrades", async () => {
    const ai = useAiStore();
    const app = useAppStore();
    await ai.saveConfig(BASE_CONFIG);
    transport.generateAiNoteImpl = async (_req, onEvent) => {
      onEvent({
        type: "started",
        job_id: "job-warn",
        session_id: "sess-1",
        model: "m1",
        template: "auto",
      });
      onEvent({
        type: "progress",
        job_id: "job-warn",
        message: "⚠️ 配图生成失败，已跳过配图：timeout",
      });
      onEvent({ type: "completed", job_id: "job-warn", note: makeNote() });
      return { job_id: "job-warn" };
    };
    await ai.generateNote({ sessionId: "sess-1", template: "auto" });
    expect(app.toasts[app.toasts.length - 1]).toMatchObject({
      kind: "warning",
      message: "⚠️ 配图生成失败，已跳过配图：timeout",
    });
    expect(app.toasts.some((t) => t.message === "AI 结构化笔记已生成并保存")).toBe(false);
  });

  it("keeps an explicit AI image opt-out across default changes", () => {
    const ai = useAiStore();
    ai.setVisualOptions({ include_ai_images: false });
    expect(ai.visualOptionsTouched).toBe(true);
    ai.syncImageGenDefault(true);
    expect(ai.visualOptions.include_ai_images).toBe(false);
  });
});

describe("AI note and config components", () => {
  let transport: MockTransport;
  let pinia: ReturnType<typeof createPinia>;

  beforeEach(() => {
    pinia = createPinia();
    setActivePinia(pinia);
    transport = new MockTransport();
    setIpcTransport(transport);
  });

  it("switches source editing actions into the subbar and hides image/regenerate/delete controls", async () => {
    const ai = useAiStore();
    await ai.saveConfig(BASE_CONFIG);
    transport.notesBySession["sess-1"] = [makeNote()];
    await ai.loadNotes("sess-1");
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: "sess-1",
        sessionTitle: "测试会话",
        segmentCount: 3,
        hasVideoSource: true,
      },
      global: { plugins: [pinia] },
    });
    await flushPromises();
    expect(wrapper.findAll("button").some((b) => b.text().includes("补图"))).toBe(true);
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    expect(wrapper.find(".ai-note-panel").classes()).toContain("is-source-mode");
    const textarea = wrapper.find(".ai-source-textarea");
    await textarea.setValue("# 未保存源码");
    const labels = wrapper.findAll(".ai-note-actions button").map((b) => b.text());
    expect(labels.some((t) => t.includes("补图"))).toBe(false);
    expect(labels.some((t) => t.includes("重新整理"))).toBe(false);
    expect(labels.some((t) => t.includes("删除"))).toBe(false);
    expect(labels).toContain("取消");
    expect(labels.some((t) => t.includes("保存修改"))).toBe(true);
    expect(wrapper.text()).toContain("有未保存修改");
    expect((textarea.element as HTMLTextAreaElement).value).toBe("# 未保存源码");
    wrapper.unmount();
  });

  it("respects an explicit AI image opt-out in AiNotePanel when image config toggles", async () => {
    const ai = useAiStore();
    await ai.saveConfig(BASE_CONFIG);
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: "sess-1",
        sessionTitle: "测试会话",
        segmentCount: 3,
        hasVideoSource: false,
      },
      global: { plugins: [pinia] },
    });
    await flushPromises();
    expect(wrapper.findAll(".visual-chip")).toHaveLength(0);
    await wrapper
      .findAll("button")
      .find((b) => b.text().includes("整理选项"))!
      .trigger("click");
    const chip = wrapper.findAll(".visual-chip").find((l) => l.text().includes("AI 文生配图"))!;
    const checkbox = chip.find('input[type="checkbox"]');
    expect((checkbox.element as HTMLInputElement).checked).toBe(true);
    await checkbox.setValue(false);
    expect(ai.visualOptions.include_ai_images).toBe(false);
    ai.config.image_gen = { ...ai.config.image_gen!, enabled: false };
    await nextTick();
    ai.config.image_gen = { ...ai.config.image_gen!, enabled: true };
    await nextTick();
    expect((checkbox.element as HTMLInputElement).checked).toBe(false);
    expect(ai.visualOptions.include_ai_images).toBe(false);
    wrapper.unmount();
  });

  it("uses the selected model override when regenerating and leaves overwrite dialogs to another view", async () => {
    const ai = useAiStore();
    await ai.saveConfig(BASE_CONFIG);
    transport.notesBySession["sess-1"] = [makeNote()];
    await ai.loadNotes("sess-1");
    ai.pendingNoteOverwrite = {
      noteId: "note-1",
      grantId: "g-1",
      path: "C:\\exports\\note.md",
    };
    let requestedProfileId: string | null | undefined = null;
    transport.generateAiNoteImpl = async (req, onEvent) => {
      requestedProfileId = req.profile_id;
      const note = makeNote({ note_id: "note-2", model: "m2" });
      onEvent({
        type: "started",
        job_id: "job-p2",
        session_id: "sess-1",
        model: "m2",
        template: "auto",
      });
      onEvent({ type: "completed", job_id: "job-p2", note });
      transport.notesBySession["sess-1"] = [note, makeNote()];
      return { job_id: "job-p2" };
    };
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: "sess-1",
        sessionTitle: "测试会话",
        segmentCount: 3,
        hasVideoSource: false,
      },
      global: { plugins: [pinia] },
    });
    await flushPromises();
    expect(wrapper.text()).not.toContain("文件已存在");
    await wrapper.findAll("button").find((b) => b.text().includes("更多"))!.trigger("click");
    await wrapper.findAll(".dropdown-menu button").find((b) => b.text() === "重新整理")!.trigger("click");
    await wrapper.find('select[aria-label="选择 AI 模型"]').setValue("p2");
    await wrapper.findAll("button").find((b) => b.text() === "生成新版本")!.trigger("click");
    await flushPromises();
    expect(requestedProfileId).toBe("p2");
    wrapper.unmount();
  });

  it("switches image-generation defaults and size options with the selected protocol", async () => {
    const ai = useAiStore();
    await ai.loadConfig();
    await ai.loadVideoTools();
    ai.openConfigModal();
    const wrapper = mount(AiConfigModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    await flushPromises();
    await wrapper.find(".ai-image-gen-nav button").trigger("click");
    await wrapper.find("#img-proto").setValue("openai_compatible");
    expect((wrapper.find("#img-base").element as HTMLInputElement).value).toBe(
      "https://api.openai.com/v1",
    );
    expect((wrapper.find("#img-model").element as HTMLInputElement).value).toBe("gpt-image-1");
    expect((wrapper.find("#img-size").element as HTMLSelectElement).value).toBe("1536x1024");
    expect(
      wrapper.findAll("#img-size option").map((o) => (o.element as HTMLOptionElement).value),
    ).toEqual(["1536x1024", "1024x1024", "1024x1536", "auto"]);

    await wrapper.find("#img-proto").setValue("magpie_cli");
    expect((wrapper.find("#img-base").element as HTMLInputElement).value).toBe("magpie");
    expect((wrapper.find("#img-size").element as HTMLSelectElement).value).toBe("16:9");

    await wrapper.find("#img-proto").setValue("gemini");
    expect((wrapper.find("#img-base").element as HTMLInputElement).value).toBe(
      "https://generativelanguage.googleapis.com",
    );
    expect((wrapper.find("#img-model").element as HTMLInputElement).value).toBe(
      "gemini-2.5-flash-image",
    );
    expect(
      wrapper.findAll("#img-size option").map((o) => (o.element as HTMLOptionElement).value),
    ).toEqual(["16:9", "4:3", "1:1", "9:16"]);
    wrapper.unmount();
  });

  it("closes the import dialog immediately and cancels an in-flight background import", async () => {
    const ai = useAiStore();
    const app = useAppStore();
    const history = useHistoryStore();
    await ai.loadConfig();
    await ai.loadVideoTools();
    let onEvent: ((ev: VideoImportEvent) => void) | null = null;
    transport.importVideo = async (_req, cb) => {
      onEvent = cb;
      return { job_id: "cancel-job" };
    };
    const cancelledJobs: string[] = [];
    transport.cancelVideoImport = async (req) => {
      cancelledJobs.push(req.job_id);
    };
    let loadSessionsCalls = 0;
    history.loadSessions = async () => {
      loadSessionsCalls += 1;
    };
    ai.openImportModal();
    const wrapper = mount(ImportVideoModal, {
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    await flushPromises();
    await wrapper.find("#video-url-input").setValue("https://example.com/video");
    await wrapper.findAll("button").find((b) => b.text() === "开始导入")!.trigger("click");
    expect(wrapper.find(".import-video-modal").exists()).toBe(false);
    await flushPromises();
    expect(ai.importingVideo).toBe(true);
    await ai.cancelVideoImport();
    await flushPromises();
    expect(cancelledJobs).toEqual(["cancel-job"]);
    expect(ai.importingVideo).toBe(true);
    expect(ai.cancellingVideoImport).toBe(true);
    onEvent!({
      type: "cancelled",
      job_id: "cancel-job",
    });
    await flushPromises();
    expect(ai.importingVideo).toBe(false);
    expect(app.toasts.some((t) => t.message === "已取消视频导入")).toBe(true);
    expect(loadSessionsCalls).toBe(0);
    expect(ai.readyNotification).toBeNull();
    wrapper.unmount();
  });

  it("runs background import and auto-organization without leaving the current view", async () => {
    const ai = useAiStore();
    const app = useAppStore();
    const history = useHistoryStore();
    await ai.saveConfig(BASE_CONFIG);
    await ai.loadVideoTools();
    let onEvent: ((ev: VideoImportEvent) => void) | null = null;
    transport.importVideo = async (_req, cb) => {
      onEvent = cb;
      return { job_id: "bg-import" };
    };
    let finishGeneration: (() => void) | null = null;
    let generateSessionId: string | null = null;
    transport.generateAiNoteImpl = async (req, cb) => {
      generateSessionId = req.session_id;
      cb({
        type: "started",
        job_id: "bg-ai",
        session_id: req.session_id,
        model: "m1",
        template: req.template ?? "auto",
      });
      return new Promise((resolve) => {
        finishGeneration = () => {
          const note = makeNote({ note_id: "note-bg", session_id: req.session_id });
          transport.notesBySession[req.session_id] = [note];
          cb({ type: "completed", job_id: "bg-ai", note });
          resolve({ job_id: "bg-ai" });
        };
      });
    };
    let loadSessionsCalls = 0;
    history.loadSessions = async () => {
      loadSessionsCalls += 1;
    };
    app.view = "models";
    ai.startBackgroundVideoImport({
      url: "https://example.com/video",
      autoOrganize: true,
    });
    await flushPromises();
    expect(ai.importingVideo).toBe(true);
    expect(app.view).toBe("models");
    onEvent!({
      type: "completed",
      job_id: "bg-import",
      session: makeVideoSession("sess-bg", "https://example.com/video"),
      used_subtitles: false,
    });
    await flushPromises();
    expect(loadSessionsCalls).toBe(1);
    expect(ai.importingVideo).toBe(false);
    expect(ai.backgroundOrganizingSessionId).toBe("sess-bg");
    expect(generateSessionId).toBe("sess-bg");
    expect(app.view).toBe("models");
    finishGeneration!();
    await flushPromises();
    expect(ai.backgroundOrganizingSessionId).toBeNull();
    expect(ai.readyNotification?.sessionId).toBe("sess-bg");
    expect(ai.readyNotification?.message).toContain("图文笔记已整理完成");
    expect(app.view).toBe("models");
    ai.dismissReadyNotification();
    expect(ai.readyNotification).toBeNull();
  });
});
