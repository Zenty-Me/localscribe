import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { trapFocus } from "@/services/focusTrap";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import App from "@/App.vue";
import AiNotePanel from "@/components/AiNotePanel.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import type { ExportReceipt, PathGrant, SessionNoteRow } from "@/types/protocol";
import { SESSION_ID, makeSession, makeSnapshot } from "./support/fixtures";
import { MockTransport } from "./support/MockTransport";

function makeNote(sessionId: string, overrides: Partial<SessionNoteRow> = {}): SessionNoteRow {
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
    ...overrides,
  };
}

async function setupExportSession(): Promise<{
  pinia: ReturnType<typeof createPinia>;
  transport: MockTransport;
  app: ReturnType<typeof useAppStore>;
  session: ReturnType<typeof useSessionStore>;
}> {
  localStorage.clear();
  const pinia = createPinia();
  setActivePinia(pinia);
  const transport = new MockTransport();
  setIpcTransport(transport);
  const app = useAppStore();
  app.clientId = "client-1";
  const session = useSessionStore();
  transport.snapshotQueue.push(
    makeSnapshot({
      session: makeSession({ last_seq: "20", segment_count: 2 }),
      last_seq: "20",
    }),
  );
  await session.attach(SESSION_ID);
  return { pinia, transport, app, session };
}

describe("round 9 polish regressions", () => {
  let mounted: ReturnType<typeof mount> | null = null;
  const extraElements: HTMLElement[] = [];

  beforeEach(() => {
    localStorage.clear();
  });

  afterEach(() => {
    mounted?.unmount();
    mounted = null;
    for (const el of extraElements.splice(0)) el.remove();
    vi.restoreAllMocks();
  });

  it("R9-01 moves focus to the failure action and keeps summary inside the tab cycle", async () => {
    const { pinia, transport, session } = await setupExportSession();
    const grant: PathGrant = {
      grant_id: "grant-r9",
      display_name: "会议记录.md",
      exists: true,
    };
    transport.exportTargetQueue.push(grant);
    transport.exportSessionImpl = async () => {
      throw makeAppError("export_target_exists", "export", "目标文件已存在");
    };
    await session.exportSession(SESSION_ID, "markdown", {
      title: "会议记录",
      expectedLastSeq: "20",
    });

    let release!: () => void;
    let calls = 0;
    transport.exportSessionImpl = async (req): Promise<ExportReceipt> => {
      calls += 1;
      if (calls === 1) {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        throw makeAppError("export_failed", "export", "文件被其他程序占用");
      }
      return {
        path: "C:\\exports\\会议记录.md",
        format: req.format,
        last_seq: req.expected_last_seq ?? "0",
        segment_count: 2,
      };
    };

    const wrapper = mount(ConfirmOverwriteDialog, {
      attachTo: document.body,
      global: { plugins: [pinia] },
    });
    mounted = wrapper;
    await nextTick();
    await flushPromises();

    const confirmButton = wrapper.findAll("button").find((b) => b.text().includes("覆盖文件"))!;
    await confirmButton.trigger("click");
    await nextTick();
    expect(document.activeElement).toBe(wrapper.find(".modal").element);

    release();
    await flushPromises();
    await nextTick();
    expect(session.pendingOverwrite).toBeNull();
    expect(session.exportFailure).not.toBeNull();
    expect(wrapper.text()).toContain("未能写入文件");
    const closeButton = wrapper.findAll("button").find((b) => b.text() === "关闭")!;
    expect(document.activeElement).toBe(closeButton.element);

    const panel = document.createElement("div");
    panel.innerHTML =
      '<details open><summary>查看详情</summary><span>错误信息</span></details><button type="button">关闭</button>';
    document.body.appendChild(panel);
    extraElements.push(panel);
    const button = panel.querySelector("button")!;
    button.focus();
    const tab = new KeyboardEvent("keydown", {
      key: "Tab",
      bubbles: true,
      cancelable: true,
    });
    trapFocus(tab, panel);
    expect(tab.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(panel.querySelector("summary"));
  });

  it("R9-02 keeps the latest record loading and avoids a premature generate prompt when notes race", async () => {
    localStorage.clear();
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    const app = useAppStore();
    app.clientId = "client-1";
    const ai = useAiStore();
    transport.aiConfig = {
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
    await ai.loadConfig();

    const history = useHistoryStore();
    history.selectedSessionId = "sess-5";
    const resolvers: Record<string, (notes: SessionNoteRow[]) => void> = {};
    transport.listNotes = (req) =>
      new Promise<SessionNoteRow[]>((resolve) => {
        resolvers[req.session_id] = resolve;
      });

    const first = ai.loadNotes("sess-1");
    const latest = ai.loadNotes("sess-5");
    const wrapper = mount(AiNotePanel, {
      props: {
        sessionId: "sess-5",
        sessionTitle: "第五条记录",
        segmentCount: 2,
        hasVideoSource: false,
        autoStartTrigger: 0,
      },
      global: { plugins: [pinia] },
    });
    mounted = wrapper;
    await nextTick();
    expect(wrapper.find('[aria-busy="true"]').exists()).toBe(true);
    expect(wrapper.text()).not.toContain("生成 AI 笔记");

    resolvers["sess-1"]([makeNote("sess-1", { note_id: "note-1", title: "旧记录笔记" })]);
    await first;
    await flushPromises();
    await nextTick();
    expect(ai.notesBySession["sess-1"]).toHaveLength(1);
    expect(ai.loadingNotesBySession["sess-1"]).toBe(false);
    expect(ai.loadingNotesBySession["sess-5"]).toBe(true);
    expect(ai.selectedNoteId).toBeNull();
    expect(wrapper.find('[aria-busy="true"]').exists()).toBe(true);
    expect(wrapper.text()).not.toContain("生成 AI 笔记");

    resolvers["sess-5"]([]);
    await latest;
    await flushPromises();
    await nextTick();
    expect(ai.loadingNotesBySession["sess-5"]).toBe(false);
    expect(ai.selectedNoteId).toBeNull();
    expect(wrapper.text()).toContain("生成 AI 笔记");
  });

  it("R9-04 shows retry and cancelling states on the sidebar task card", async () => {
    localStorage.clear();
    const pinia = createPinia();
    setActivePinia(pinia);
    const transport = new MockTransport();
    setIpcTransport(transport);
    await useAppStore().initialize();
    const ai = useAiStore();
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

    let rejectFirst = true;
    transport.importVideo = async () => ({ job_id: "job-cancel" });
    transport.cancelVideoImport = async () => {
      if (rejectFirst) {
        rejectFirst = false;
        throw new Error("cancel timed out");
      }
    };
    ai.startBackgroundVideoImport({ url: "https://example.com/video", autoOrganize: false });
    await flushPromises();
    await nextTick();
    expect(ai.importingVideo).toBe(true);

    const cancel = () => wrapper.find(".sidebar-task-card .sidebar-task-foot button");
    expect(cancel().text()).toBe("取消");
    await cancel().trigger("click");
    await flushPromises();
    expect(ai.cancellingVideoImport).toBe(false);
    expect(ai.cancelImportError).toBe("未能取消，仍在等待导入结果");
    expect(wrapper.find(".sidebar-task-card").text()).toContain("未能取消，仍在等待导入结果");
    expect(cancel().text()).toBe("重试取消");

    await cancel().trigger("click");
    await flushPromises();
    expect(ai.cancellingVideoImport).toBe(true);
    expect(cancel().text()).toBe("正在取消…");
    expect(cancel().attributes("disabled")).toBeDefined();
  });
});
