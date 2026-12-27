import { computed, ref } from "vue";
import { defineStore } from "pinia";
import { ipc } from "@/services/ipc";
import { makeAppError, toAppError } from "@/services/errors";
import { useAppStore } from "@/stores/app";
import type {
  AppError,
  InstallModelReq,
  ModelInfo,
  ModelJobPhase,
  ModelJobState,
  PathGrant,
  Precision,
} from "@/types/protocol";

const JOB_KEY = "localscribe.activeModelJob";

const BUSY_PHASES: ReadonlySet<ModelJobPhase> = new Set([
  "queued",
  "downloading",
  "extracting",
  "verifying",
  "probing",
  "activating",
]);

export function isBusyModelPhase(phase: ModelJobPhase): boolean {
  return BUSY_PHASES.has(phase);
}

function rememberJob(jobId: string | null): void {
  if (typeof localStorage === "undefined") return;
  if (jobId) localStorage.setItem(JOB_KEY, jobId);
  else localStorage.removeItem(JOB_KEY);
}

function readRememberedJob(): string | null {
  if (typeof localStorage === "undefined") return null;
  return localStorage.getItem(JOB_KEY);
}

export const useModelsStore = defineStore("models", () => {
  const app = useAppStore();
  const jobs = ref<ModelJobState[]>([]);
  const submitting = ref(false);
  const cancellingJobId = ref<string | null>(null);
  const activatingKey = ref<string | null>(null);
  const error = ref<AppError | null>(null);
  const restored = ref(false);

  const completedJobs = new Set<string>();

  const models = computed<ModelInfo[]>(() => app.models);
  const latestJob = computed<ModelJobState | null>(
    () => jobs.value[jobs.value.length - 1] ?? null,
  );
  const installing = computed(() => {
    const job = latestJob.value;
    return job ? isBusyModelPhase(job.phase) : false;
  });

  function upsertJob(progress: ModelJobState): void {
    const index = jobs.value.findIndex((j) => j.job_id === progress.job_id);
    if (index >= 0) {
      const copy = [...jobs.value];
      copy[index] = { ...progress };
      jobs.value = copy;
    } else {
      jobs.value = [...jobs.value, { ...progress }];
    }
    if (isBusyModelPhase(progress.phase)) {
      rememberJob(progress.job_id);
    } else {
      rememberJob(null);
      if (progress.phase === "completed" && !completedJobs.has(progress.job_id)) {
        completedJobs.add(progress.job_id);
        app.pushToast("模型安装完成", "success");
        app.refreshModels().catch((e: unknown) => {
          error.value = toAppError(e);
        });
      }
    }
  }

  async function refreshModels(): Promise<ModelInfo[]> {
    try {
      const list = await app.refreshModels();
      error.value = null;
      return list;
    } catch (e) {
      error.value = toAppError(e);
      throw e;
    }
  }

  async function install(req: InstallModelReq): Promise<ModelJobState | null> {
    submitting.value = true;
    error.value = null;
    try {
      const state = await ipc().installModel(req, (progress) => upsertJob(progress));
      if (state) upsertJob(state);
      return state;
    } catch (e) {
      error.value = toAppError(e);
      throw e;
    } finally {
      submitting.value = false;
    }
  }

  async function pickSource(kind: "archive" | "folder"): Promise<PathGrant | null> {
    error.value = null;
    try {
      return await ipc().pickModelSource({ kind });
    } catch (e) {
      const err = toAppError(e);
      if (err.code === "cancelled") return null;
      error.value = err;
      throw e;
    }
  }

  async function restoreJob(jobId: string): Promise<ModelJobState | null> {
    try {
      const state = await ipc().getModelJob({ job_id: jobId });
      upsertJob(state);
      error.value = null;
      return state;
    } catch (e) {
      const err = toAppError(e);
      error.value = err;
      if (err.code === "not_found") rememberJob(null);
      return null;
    }
  }

  async function restorePendingJob(): Promise<ModelJobState | null> {
    if (restored.value) return latestJob.value;
    restored.value = true;
    const remembered = readRememberedJob();
    if (!remembered) return null;
    return restoreJob(remembered);
  }

  async function cancel(jobId?: string): Promise<void> {
    const targetId = jobId ?? latestJob.value?.job_id;
    if (!targetId) {
      throw makeAppError("invalid_state", "models", "当前没有可取消的模型任务");
    }
    cancellingJobId.value = targetId;
    error.value = null;
    try {
      const state = await ipc().cancelModelJob({ job_id: targetId });
      if (state) {
        upsertJob(state);
      } else {
        const existing = jobs.value.find((j) => j.job_id === targetId);
        if (existing) upsertJob({ ...existing, phase: "cancelled" });
      }
    } catch (e) {
      error.value = toAppError(e);
      throw e;
    } finally {
      cancellingJobId.value = null;
    }
  }

  async function activate(modelId: string, version: string, precision: Precision): Promise<void> {
    const key = `${modelId}@${version}@${precision}`;
    activatingKey.value = key;
    error.value = null;
    try {
      await ipc().activateModel({ model_id: modelId, version, precision });
      await app.refreshModels();
      app.pushToast(`已切换至 ${precision.toUpperCase()} 模型`, "success");
    } catch (e) {
      error.value = toAppError(e);
      throw e;
    } finally {
      activatingKey.value = null;
    }
  }

  function clearError(): void {
    error.value = null;
  }

  return {
    models,
    jobs,
    latestJob,
    installing,
    submitting,
    cancellingJobId,
    activatingKey,
    error,
    restored,
    upsertJob,
    refreshModels,
    install,
    pickSource,
    restoreJob,
    restorePendingJob,
    cancel,
    activate,
    clearError,
  };
});
