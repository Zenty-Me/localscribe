import { afterEach, describe, expect, it } from "vitest";
import { createPinia, setActivePinia } from "pinia";
import { flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { setIpcTransport } from "@/services/ipc";
import { useAppStore } from "@/stores/app";
import { useModelsStore } from "@/stores/models";
import { useSessionStore } from "@/stores/session";
import ModelsView from "@/views/ModelsView.vue";
import LiveView from "@/views/LiveView.vue";
import type { InstallModelReq, ModelJobState, PathGrant } from "@/types/protocol";
import { MockTransport } from "./support/MockTransport";
import {
  MODEL_ID,
  SESSION_ID,
  makeActive,
  makeAppError,
  makeMetrics,
  makeModelInfo,
  makeProgress,
  makeSession,
  makeSnapshot,
  makeStatus,
} from "./support/fixtures";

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

afterEach(() => {
  setIpcTransport(null);
  localStorage.clear();
});

describe("models store job lifecycle", () => {
  it("tracks progress, cancels the active job, restores a remembered job and surfaces errors", async () => {
    const { transport } = await setupApp();
    const models = useModelsStore();

    const installReq: InstallModelReq = {
      model_id: MODEL_ID,
      precision: "int8",
      source: { kind: "hf_mirror" },
    };
    const downloading = makeProgress({
      job_id: "job-9",
      phase: "downloading",
      file: "model.int8.onnx",
      bytes: 10,
      total: 100,
      message: "下载中",
    });
    transport.installModelImpl = async (_req, onProgress) => {
      onProgress(downloading);
      return null;
    };

    await models.install(installReq);
    expect(transport.installModelRequests[0]).toEqual(installReq);
    expect(models.latestJob).toMatchObject({
      job_id: "job-9",
      phase: "downloading",
      file: "model.int8.onnx",
      bytes: 10,
      total: 100,
    });
    expect(models.installing).toBe(true);
    expect(localStorage.getItem("localscribe.activeModelJob")).toBe("job-9");

    transport.cancelModelJobImpl = async (req) =>
      makeProgress({ job_id: req.job_id, phase: "cancelled", message: "已取消" });
    await models.cancel();
    expect(transport.cancelModelJobRequests).toEqual([{ job_id: "job-9" }]);
    expect(models.latestJob?.phase).toBe("cancelled");
    expect(models.installing).toBe(false);
    expect(localStorage.getItem("localscribe.activeModelJob")).toBeNull();

    localStorage.setItem("localscribe.activeModelJob", "job-restore");
    transport.getModelJobImpl = async (req) =>
      makeProgress({
        job_id: req.job_id,
        phase: "verifying",
        file: "tokens.txt",
        bytes: 50,
        total: 100,
        message: "校验中",
      });
    const restored: ModelJobState | null = await models.restorePendingJob();
    expect(restored).toMatchObject({ job_id: "job-restore", phase: "verifying" });
    expect(transport.getModelJobRequests).toEqual([{ job_id: "job-restore" }]);
    expect(models.latestJob).toMatchObject({
      job_id: "job-restore",
      phase: "verifying",
      bytes: 50,
      total: 100,
    });
    expect(models.installing).toBe(true);

    transport.installModelImpl = async () => {
      throw makeAppError("model_download_failed", "网络中断导致下载失败", "models");
    };
    await expect(
      models.install({ model_id: MODEL_ID, precision: "fp32", source: { kind: "official" } }),
    ).rejects.toMatchObject({ code: "model_download_failed" });
    expect(models.error).toMatchObject({
      code: "model_download_failed",
      message: "网络中断导致下载失败",
    });
    expect(models.submitting).toBe(false);

    const folderGrant: PathGrant = {
      grant_id: "grant-folder",
      display_name: "D:\\models\\paraformer",
      exists: true,
    };
    transport.modelSourceQueue.push(folderGrant);
    const picked = await models.pickSource("folder");
    expect(picked).toEqual(folderGrant);
    expect(transport.pickModelSourceRequests).toEqual([{ kind: "folder" }]);
  });
});

describe("models view rendering", () => {
  it("renders job progress, cancel action and job failure message", async () => {
    const { pinia, transport, app } = await setupApp();
    const models = useModelsStore();
    // Completion refreshes models; ensure the response is stable.
    transport.modelsResponses.push([makeModelInfo()]);

    models.upsertJob(
      makeProgress({
        job_id: "job-render",
        phase: "downloading",
        file: "model.int8.onnx",
        bytes: 50,
        total: 100,
        message: "下载中",
      }),
    );
    const wrapper = mount(ModelsView, {
      global: { plugins: [pinia] },
    });
    await flushPromises();

    const jobPanel = wrapper.find(".job-panel");
    expect(jobPanel.exists()).toBe(true);
    expect(jobPanel.text()).toContain("模型任务：正在下载");
    expect(jobPanel.text()).toContain("model.int8.onnx");
    expect(jobPanel.text()).toContain("50%");
    expect(jobPanel.text()).toContain("取消任务");
    expect(wrapper.text()).toContain("Paraformer 流式中英双语");

    transport.cancelModelJobImpl = async (req) =>
      makeProgress({ job_id: req.job_id, phase: "cancelled" });
    const cancelButton = jobPanel.findAll("button").find((b) => b.text().includes("取消任务"));
    expect(cancelButton).toBeTruthy();
    await cancelButton!.trigger("click");
    await flushPromises();
    expect(transport.cancelModelJobRequests).toEqual([{ job_id: "job-render" }]);
    expect(models.latestJob?.phase).toBe("cancelled");
    expect(wrapper.find(".job-panel").text()).toContain("任务已取消");

    models.upsertJob(
      makeProgress({
        job_id: "job-failed",
        phase: "failed",
        file: "model.int8.onnx",
        bytes: 50,
        total: 100,
        error: "模型文件 SHA256 校验失败",
      }),
    );
    await nextTick();
    expect(wrapper.find(".job-panel").text()).toContain("模型任务：失败");
    expect(wrapper.find(".job-panel").text()).toContain("任务失败：模型文件 SHA256 校验失败");

    models.error = makeAppError("model_hash_mismatch", "离线包校验不一致", "models");
    await nextTick();
    expect(wrapper.text()).toContain("离线包校验不一致 [model_hash_mismatch]");
    void app;
    wrapper.unmount();
  });
});

describe("live view unsaved captions warning bar", () => {
  it("renders unsaved count, save error, and wires retry/discard actions", async () => {
    const { pinia, transport } = await setupApp();
    const session = useSessionStore();
    transport.snapshotQueue.push(
      makeSnapshot({
        session: makeSession({ last_seq: "10" }),
        last_seq: "10",
      }),
    );
    await session.attach(SESSION_ID);

    transport.statusPayload = makeStatus({
      state: "live",
      active: makeActive({ generation: 1 }),
      unsaved_count: 2,
      metrics: makeMetrics({ saved_segments: 1, unsaved_segments: 2 }),
    });
    const emit = transport.subscribeCallbacks[0];
    emit({
      type: "metrics",
      session_id: SESSION_ID,
      generation: 1,
      metrics: makeMetrics({ saved_segments: 1, unsaved_segments: 2 }),
    });
    emit({
      type: "error",
      session_id: SESSION_ID,
      generation: 1,
      error: makeAppError("storage_io_failed", "磁盘只读", "storage"),
    });
    await flushPromises();

    const wrapper = mount(LiveView, {
      global: { plugins: [pinia] },
    });
    await flushPromises();

    const bar = wrapper.find(".unsaved-bar");
    expect(bar.exists()).toBe(true);
    expect(bar.text()).toContain("已保存 1 段，另有 2 段未保存");
    expect(bar.text()).toContain("磁盘写入失败，请检查可用空间与目录权限");
    expect(bar.text()).toContain("磁盘只读 [storage_io_failed]");
    const labels = bar.findAll("button").map((b) => b.text());
    expect(labels).toEqual(
      expect.arrayContaining(["重试保存", "另存未保存文字", "放弃这 2 段文字"]),
    );

    const retryButton = bar.findAll("button").find((b) => b.text().includes("重试保存"));
    await retryButton!.trigger("click");
    await flushPromises();
    expect(transport.retrySaveCalls).toBe(1);
    expect(wrapper.find(".unsaved-bar").exists()).toBe(true);
    expect(wrapper.find(".unsaved-bar").text()).toContain("已保存 1 段，另有 2 段未保存");
    expect(wrapper.find(".unsaved-bar").text()).not.toContain("磁盘只读 [storage_io_failed]");

    const discardButton = wrapper
      .find(".unsaved-bar")
      .findAll("button")
      .find((b) => b.text().includes("放弃这 2 段文字"));
    await discardButton!.trigger("click");
    await flushPromises();
    expect(transport.discardUnsavedCalls).toBe(0);

    const confirmDiscardButton = wrapper
      .find(".unsaved-bar")
      .findAll("button")
      .find((b) => b.text().includes("确认放弃"));
    expect(confirmDiscardButton).toBeTruthy();
    await confirmDiscardButton!.trigger("click");
    await flushPromises();
    expect(transport.discardUnsavedCalls).toBe(1);
    expect(wrapper.find(".unsaved-bar").exists()).toBe(false);
    wrapper.unmount();
  });
});
