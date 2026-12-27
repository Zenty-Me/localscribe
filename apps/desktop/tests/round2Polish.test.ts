import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import AiNotePanel from "@/components/AiNotePanel.vue";
import App from "@/App.vue";
import type { AiConfig, SessionNoteRow } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";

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

function makeNote(noteId: string, markdown: string): SessionNoteRow {
  return {
    note_id: noteId,
    session_id: "sess-1",
    title: `笔记 ${noteId}`,
    template: "auto",
    provider_id: "p1",
    model: "m1",
    summary: "摘要",
    markdown,
    structured: null,
    custom_instruction: null,
    source_last_seq: "1",
    created_utc: "2026-12-27T17:00:00Z",
    updated_utc: "2026-12-27T17:00:00Z",
  };
}

describe("round 2 polish regressions", () => {
  let transport: MockTransport;
  let pinia: ReturnType<typeof createPinia>;

  beforeEach(() => {
    localStorage.clear();
    pinia = createPinia();
    setActivePinia(pinia);
    transport = new MockTransport();
    setIpcTransport(transport);
  });

  afterEach(() => {
    setIpcTransport(null);
    localStorage.clear();
  });

  it("keeps per-version markdown drafts and clears them only on save or cancel", async () => {
    const ai = useAiStore();
    await ai.saveConfig(CONFIG);
    transport.notesBySession["sess-1"] = [
      makeNote("note-a", "# A"),
      makeNote("note-b", "# B"),
    ];
    await ai.loadNotes("sess-1");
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

    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find(".ai-source-textarea").setValue("# 草稿 A");

    await wrapper.find('select[aria-label="切换笔记版本"]').setValue("note-b");
    await flushPromises();
    await wrapper.findAll("button").find((b) => b.text() === "源码")!.trigger("click");
    await wrapper.find(".ai-source-textarea").setValue("# 草稿 B");

    await wrapper.find('select[aria-label="切换笔记版本"]').setValue("note-a");
    await flushPromises();
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 草稿 A",
    );

    await wrapper.find('select[aria-label="切换笔记版本"]').setValue("note-b");
    await flushPromises();
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 草稿 B",
    );
    await wrapper.findAll("button").find((b) => b.text() === "取消")!.trigger("click");
    await flushPromises();
    expect(ai.hasUnsavedDraft("note-b")).toBe(false);
    expect(ai.hasUnsavedDraft("note-a")).toBe(true);

    await wrapper.find('select[aria-label="切换笔记版本"]').setValue("note-a");
    await flushPromises();
    expect((wrapper.find(".ai-source-textarea").element as HTMLTextAreaElement).value).toBe(
      "# 草稿 A",
    );
    await wrapper.findAll("button").find((b) => b.text().includes("保存修改"))!.trigger("click");
    await flushPromises();
    expect(ai.hasUnsavedDraft("note-a")).toBe(false);
    expect(transport.updateNoteRequests.at(-1)).toMatchObject({
      note_id: "note-a",
      markdown: "# 草稿 A",
    });
    wrapper.unmount();
  });

  it("does not switch the selected note when generation completes over a dirty draft or another session", async () => {
    const ai = useAiStore();
    const history = useHistoryStore();
    await ai.saveConfig(CONFIG);
    transport.notesBySession["sess-1"] = [makeNote("note-1", "# 原始")];
    await ai.loadNotes("sess-1");
    ai.setNoteDraft("note-1", "# 本地草稿");
    history.selectedSessionId = "sess-1";

    const generatedNote = makeNote("note-2", "# 新笔记");
    transport.generateAiNoteImpl = async (_req, onEvent) => {
      onEvent({
        type: "started",
        job_id: "job-2",
        session_id: "sess-1",
        model: "m1",
        template: "auto",
      });
      onEvent({ type: "completed", job_id: "job-2", note: generatedNote });
      return { job_id: "job-2" };
    };
    await ai.generateNote({ sessionId: "sess-1" });
    expect(ai.selectedNoteId).toBe("note-1");
    expect(ai.draftForNote("note-1")?.markdown).toBe("# 本地草稿");
    expect(ai.notesForSession("sess-1").map((n) => n.note_id)).toEqual(
      expect.arrayContaining(["note-1", "note-2"]),
    );

    ai.clearNoteDraft("note-1");
    history.selectedSessionId = "sess-other";
    await ai.generateNote({ sessionId: "sess-1" });
    expect(ai.selectedNoteId).toBe("note-1");
  });

  it("uses severity-correct alert banners and a compact collapsed background-task control", async () => {
    const app = useAppStore();
    await app.initialize();
    const ai = useAiStore();
    const session = useSessionStore();
    const wrapper = mount(App, {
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
    await flushPromises();
    await flushPromises();

    app.view = "history";
    session.state = "paused";
    session.unsavedCount = 0;
    await nextTick();
    let strip = wrapper.find(".workspace-alert-strip");
    expect(strip.find(".banner-info").attributes("role")).toBe("status");
    expect(strip.find(".banner-info button").text()).toBe("返回录音");
    expect(strip.find(".banner-danger").exists()).toBe(false);

    session.unsavedCount = 2;
    await nextTick();
    strip = wrapper.find(".workspace-alert-strip");
    expect(strip.findAll(".banner")).toHaveLength(1);
    expect(strip.find(".banner-danger").attributes("role")).toBe("alert");
    expect(strip.find(".banner-danger button").text()).toBe("返回录音处理");

    app.view = "live";
    await nextTick();
    expect(wrapper.find(".workspace-alert-strip").exists()).toBe(false);

    app.view = "settings";
    session.state = "idle";
    session.unsavedCount = 0;
    ai.readyNotification = {
      sessionId: "sess-b",
      title: "B",
      message: "《B》已导入，当前正忙于其他整理，可稍后手动整理",
      tone: "warning",
      targetMode: "transcript",
    };
    await nextTick();
    expect(wrapper.find(".ready-notification").classes()).toContain("banner-warn");
    await wrapper.find(".ready-notification .btn-tinted").trigger("click");
    expect(ai.readyNotification).toBeNull();
    expect(app.pendingOrganize).toEqual({
      sessionId: "sess-b",
      autoGenerate: false,
      targetMode: "transcript",
    });
    app.consumePendingOrganize();

    ai.importingVideo = true;
    ai.importProgressPercent = 42;
    ai.importProgressMessage = "解析中";
    await nextTick();
    expect(wrapper.find(".sidebar-task-progress").isVisible()).toBe(true);
    await wrapper.find(".sidebar-toggle").trigger("click");
    await nextTick();
    expect(wrapper.find(".sidebar-task-expand").exists()).toBe(true);
    expect(wrapper.find(".sidebar-task-progress").exists()).toBe(false);
    await wrapper.find(".sidebar-task-expand").trigger("click");
    await nextTick();
    expect(wrapper.find(".sidebar-task-progress").exists()).toBe(true);
    expect(wrapper.find(".sidebar-task-percent").text()).toBe("42%");
    wrapper.unmount();
  });
});
