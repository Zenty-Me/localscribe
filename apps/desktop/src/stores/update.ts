import { computed, ref } from "vue";
import { defineStore } from "pinia";
import { ipc } from "@/services/ipc";
import type { UpdateInfo, UpdateProgressEvent } from "@/services/ipc";
import { toAppError } from "@/services/errors";
import type { AppError } from "@/types/protocol";
import { useAiStore } from "./ai";
import { useAppStore } from "./app";
import { useHistoryStore } from "./history";
import { useModelsStore } from "./models";
import { useSessionStore } from "./session";

export const useUpdateStore = defineStore("update", () => {
  const app = useAppStore();
  const ai = useAiStore();
  const history = useHistoryStore();
  const models = useModelsStore();
  const session = useSessionStore();

  const checking = ref(false);
  const busy = ref(false);
  const checked = ref(false);
  const info = ref<UpdateInfo | null>(null);
  const error = ref<AppError | null>(null);
  const failedAction = ref<"check" | "install" | null>(null);
  const downloaded = ref(0);
  const contentLength = ref<number | null>(null);
  const installMessage = ref("");
  const installStarted = ref(false);

  const dirtyCount = computed(
    () =>
      ai.dirtySourceDraftCount +
      history.dirtySegmentDraftCount +
      (session.hasDirtyEditDraft ? 1 : 0),
  );
  const blockers = computed(() => {
    const reasons: string[] = [];
    if (dirtyCount.value > 0) reasons.push(`${dirtyCount.value} 处未保存的修改`);
    if (session.editSaving || history.editSaving) reasons.push("正在保存编辑内容");
    if (session.state !== "idle") reasons.push("录音转写正在进行");
    if (session.unsavedCount > 0) reasons.push(`${session.unsavedCount} 条未保存的转录`);
    if (ai.configModalOpen || ai.importModalOpen) reasons.push("有打开中的编辑弹窗，请先关闭");
    if (ai.hasActiveWork) reasons.push("AI 笔记整理正在进行");
    if (
      models.installing ||
      models.submitting ||
      models.cancellingJobId !== null ||
      models.activatingKey !== null
    ) {
      reasons.push("语音模型任务正在进行");
    }
    if (app.hasExternalBackgroundJobs) reasons.push("后台 Agent 任务正在运行");
    return reasons;
  });
  const progressPercent = computed(() => {
    if (!contentLength.value || contentLength.value <= 0) return null;
    return Math.min(100, Math.round((downloaded.value / contentLength.value) * 100));
  });
  const canCheck = computed(() => !checking.value && !busy.value && !installStarted.value);
  const canInstall = computed(
    () =>
      info.value !== null &&
      !checking.value &&
      !busy.value &&
      !installStarted.value &&
      blockers.value.length === 0,
  );

  function applyProgress(event: UpdateProgressEvent): void {
    if (event.event === "started") {
      contentLength.value = event.content_length;
      downloaded.value = 0;
      installMessage.value = "正在下载更新…";
    } else if (event.event === "progress") {
      downloaded.value = event.downloaded;
      if (event.content_length !== null) contentLength.value = event.content_length;
      installMessage.value = "正在下载更新…";
    } else if (event.event === "finished") {
      installMessage.value = "下载完成，正在准备安装…";
    } else {
      installStarted.value = true;
      installMessage.value = "正在启动安装程序，应用即将自动重启…";
    }
  }

  async function checkForUpdate(): Promise<void> {
    if (!canCheck.value) return;
    checking.value = true;
    error.value = null;
    failedAction.value = null;
    info.value = null;
    checked.value = false;
    installStarted.value = false;
    installMessage.value = "";
    try {
      info.value = await ipc().checkUpdate();
      checked.value = true;
    } catch (e) {
      error.value = toAppError(e);
      failedAction.value = "check";
    } finally {
      checking.value = false;
    }
  }

  async function downloadAndInstall(): Promise<void> {
    if (busy.value || info.value === null || installStarted.value) return;
    busy.value = true;
    error.value = null;
    failedAction.value = null;
    installStarted.value = false;
    downloaded.value = 0;
    contentLength.value = null;
    installMessage.value = "正在准备下载…";
    try {
      await app.refreshBackgroundJobsLatest();
      if (blockers.value.length > 0) {
        installMessage.value = "";
        return;
      }
      await ipc().downloadAndInstallUpdate(applyProgress);
      installMessage.value = "安装程序已启动，请按照系统提示完成更新。";
    } catch (e) {
      error.value = toAppError(e);
      failedAction.value = "install";
      installStarted.value = false;
      installMessage.value = "";
    } finally {
      busy.value = false;
    }
  }

  async function retryFailed(): Promise<void> {
    if (failedAction.value === "install") {
      await downloadAndInstall();
      return;
    }
    await checkForUpdate();
  }

  return {
    checking,
    busy,
    checked,
    info,
    error,
    failedAction,
    downloaded,
    contentLength,
    installMessage,
    installStarted,
    dirtyCount,
    blockers,
    progressPercent,
    canCheck,
    canInstall,
    checkForUpdate,
    downloadAndInstall,
    retryFailed,
  };
});
