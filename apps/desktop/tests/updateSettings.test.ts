import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { makeAppError } from "@/services/errors";
import { useAppStore } from "@/stores/app";
import { useSessionStore } from "@/stores/session";
import { useAiStore } from "@/stores/ai";
import { useUpdateStore } from "@/stores/update";
import SettingsView from "@/views/SettingsView.vue";
import { MockTransport } from "./support/MockTransport";

describe("software update settings", () => {
  let transport: MockTransport;
  let wrapper: ReturnType<typeof mount> | null = null;

  beforeEach(() => {
    localStorage.clear();
    setActivePinia(createPinia());
    transport = new MockTransport();
    setIpcTransport(transport);
  });

  afterEach(() => {
    wrapper?.unmount();
    wrapper = null;
  });

  async function mountUpdateSettings() {
    const pinia = createPinia();
    setActivePinia(pinia);
    const app = useAppStore();
    app.settingsTab = "update";
    wrapper = mount(SettingsView, {
      attachTo: document.body,
      global: { plugins: [pinia], stubs: { teleport: true } },
    });
    await flushPromises();
    await nextTick();
    return { app, wrapper };
  }

  it("shows the update tab and reports when already up to date", async () => {
    transport.updateInfo = null;
    const { wrapper } = await mountUpdateSettings();
    expect(wrapper.text()).toContain("软件更新");
    const checkButton = wrapper.findAll("button").find((b) => b.text() === "检查更新")!;
    await checkButton.trigger("click");
    await flushPromises();
    await nextTick();
    expect(transport.checkUpdateCalls).toBe(1);
    expect(wrapper.text()).toContain("当前已是最新版本");
  });

  it("shows update notes and streams download/install progress", async () => {
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: "修复若干问题",
      date: "2026-12-29 12:00:00 UTC",
    };
    let release: (() => void) | null = null;
    transport.downloadUpdateImpl = async (onProgress) => {
      onProgress({ event: "started", content_length: 1000 });
      onProgress({ event: "progress", downloaded: 500, content_length: 1000 });
      await new Promise<void>((resolve) => {
        release = resolve;
      });
      onProgress({ event: "finished" });
      onProgress({ event: "installing" });
    };
    const { wrapper } = await mountUpdateSettings();
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("发现新版本 0.2.0");
    expect(wrapper.text()).toContain("当前版本 0.1.0");
    expect(wrapper.text()).toContain("修复若干问题");

    const installButton = wrapper
      .findAll("button")
      .find((b) => b.text() === "下载并安装更新")!;
    expect(installButton.attributes("disabled")).toBeUndefined();
    await installButton.trigger("click");
    await flushPromises();
    await nextTick();
    expect(transport.downloadUpdateCalls).toBe(1);
    expect(wrapper.text()).toContain("正在下载更新…");
    expect(wrapper.text()).toContain("500 B / 1000 B");
    expect(wrapper.text()).toContain("50%");
    const progressbar = wrapper.find('[role="progressbar"]');
    expect(progressbar.attributes("aria-valuenow")).toBe("50");
    expect(progressbar.attributes("aria-valuemax")).toBe("100");

    release!();
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("安装程序已启动");
  });

  it("blocks installation while drafts or background jobs are pending", async () => {
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: "更新说明",
      date: null,
    };
    const { app, wrapper } = await mountUpdateSettings();
    useSessionStore().unsavedCount = 2;
    app.backgroundJobs = [{ job_id: "job-1", kind: "record_watch", source: "agent" }];
    await nextTick();
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    await nextTick();

    expect(wrapper.text()).toContain("2 条未保存的转录");
    expect(wrapper.text()).toContain("后台 Agent 任务正在运行");
    const installButton = wrapper
      .findAll("button")
      .find((b) => b.text() === "下载并安装更新")!;
    expect(installButton.attributes("disabled")).toBeDefined();
    await installButton.trigger("click");
    await flushPromises();
    expect(transport.downloadUpdateCalls).toBe(0);
  });

  it("shows check and install errors and recovers the button state", async () => {
    transport.checkUpdateImpl = async () => {
      throw makeAppError("internal", "bootstrap", "检查更新失败：连接超时");
    };
    const { wrapper } = await mountUpdateSettings();
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("更新操作失败");
    expect(wrapper.text()).toContain("检查更新失败：连接超时");
    expect(wrapper.text()).not.toContain("点击右上角「检查更新」");

    transport.checkUpdateImpl = null;
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: null,
      date: null,
    };
    await wrapper.findAll("button").find((b) => b.text() === "重试")!.trigger("click");
    await flushPromises();
    await nextTick();
    transport.downloadUpdateImpl = async () => {
      throw makeAppError("internal", "bootstrap", "启动安装程序失败：拒绝访问");
    };
    await wrapper
      .findAll("button")
      .find((b) => b.text() === "下载并安装更新")!
      .trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("启动安装程序失败：拒绝访问");
    const installButton = wrapper
      .findAll("button")
      .find((b) => b.text() === "下载并安装更新")!;
    expect(installButton.attributes("disabled")).toBeUndefined();
  });

  it("keeps update state across tab switches and supports tab keyboard navigation", async () => {
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: "更新说明",
      date: null,
    };
    const { app, wrapper } = await mountUpdateSettings();
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    expect(wrapper.text()).toContain("发现新版本 0.2.0");

    const tabs = wrapper.findAll('[role="tab"]');
    expect(tabs[3]!.attributes("id")).toBe("settings-tab-update");
    expect(tabs[3]!.attributes("aria-controls")).toBe("settings-panel-update");
    expect(tabs[3]!.attributes("tabindex")).toBe("0");
    expect(tabs[0]!.attributes("tabindex")).toBe("-1");

    await tabs[3]!.trigger("keydown", { key: "Home" });
    await nextTick();
    expect(app.settingsTab).toBe("ai");
    const aiPanel = wrapper.find("#settings-panel-ai");
    expect(aiPanel.attributes("role")).toBe("tabpanel");
    expect(aiPanel.attributes("aria-labelledby")).toBe("settings-tab-ai");

    const tabsAfter = wrapper.findAll('[role="tab"]');
    await tabsAfter[0]!.trigger("keydown", { key: "ArrowRight" });
    await nextTick();
    expect(app.settingsTab).toBe("models");
    await tabsAfter[1]!.trigger("keydown", { key: "End" });
    await flushPromises();
    expect(app.settingsTab).toBe("update");
    expect(transport.checkUpdateCalls).toBe(1);
    expect(wrapper.text()).toContain("发现新版本 0.2.0");
  });

  it("ignores concurrent installs while background jobs refresh and blocks dirty drafts", async () => {
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: null,
      date: null,
    };
    let releaseJobs: (() => void) | null = null;
    transport.backgroundJobsImpl = () =>
      new Promise((resolve) => {
        releaseJobs = () => resolve([]);
      });
    const { wrapper } = await mountUpdateSettings();
    const ai = useAiStore();
    ai.setNoteDraft("note-1", "未保存草稿");
    ai.configModalOpen = true;
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("1 处未保存的修改");
    expect(wrapper.text()).toContain("有打开中的编辑弹窗，请先关闭");
    const update = useUpdateStore();
    const first = update.downloadAndInstall();
    const second = update.downloadAndInstall();
    await Promise.resolve();
    expect(transport.downloadUpdateCalls).toBe(0);
    releaseJobs!();
    await Promise.all([first, second]);
    expect(transport.downloadUpdateCalls).toBe(0);
    expect(update.busy).toBe(false);

    ai.clearNoteDraft("note-1");
    ai.configModalOpen = false;
    transport.backgroundJobsImpl = null;
    await nextTick();
    await update.downloadAndInstall();
    expect(transport.downloadUpdateCalls).toBe(1);
  });

  it("resets generated install state after failure and retries the failed install", async () => {
    transport.updateInfo = {
      current_version: "0.1.0",
      version: "0.2.0",
      body: null,
      date: null,
    };
    transport.downloadUpdateImpl = async (onProgress) => {
      onProgress({ event: "installing" });
      throw makeAppError("internal", "bootstrap", "启动安装程序失败：拒绝访问");
    };
    const { wrapper } = await mountUpdateSettings();
    await wrapper.findAll("button").find((b) => b.text() === "检查更新")!.trigger("click");
    await flushPromises();
    await nextTick();
    await wrapper
      .findAll("button")
      .find((b) => b.text() === "下载并安装更新")!
      .trigger("click");
    await flushPromises();
    await nextTick();
    expect(wrapper.text()).toContain("启动安装程序失败：拒绝访问");
    const retryButton = wrapper.findAll("button").find((b) => b.text() === "重试")!;
    expect(retryButton.attributes("disabled")).toBeUndefined();

    transport.downloadUpdateImpl = async (onProgress) => {
      onProgress({ event: "started", content_length: null });
      onProgress({ event: "installing" });
    };
    await retryButton.trigger("click");
    await flushPromises();
    await nextTick();
    expect(transport.checkUpdateCalls).toBe(1);
    expect(transport.downloadUpdateCalls).toBe(2);
    expect(wrapper.text()).toContain("安装程序已启动");
  });
});
