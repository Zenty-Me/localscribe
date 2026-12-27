import { beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { setIpcTransport } from "@/services/ipc";
import { renderMarkdown, resolveAssetUrl, toggleMarkdownTask } from "@/services/markdown";
import { useAiStore } from "@/stores/ai";
import { MockTransport } from "./support/MockTransport";
import type { SessionNoteRow } from "@/types/protocol";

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

describe("useAiStore", () => {
  let transport: MockTransport;

  beforeEach(() => {
    setActivePinia(createPinia());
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
});
