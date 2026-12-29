import { computed, ref } from "vue";
import { defineStore } from "pinia";
import {
  ipc,
} from "@/services/ipc";
import { toAppError } from "@/services/errors";
import type {
  AgentJobSummary,
  AppError,
  BootstrapPayload,
  DeviceInfo,
  ModelInfo,
  Precision,
  RuntimeStatus,
} from "@/types/protocol";

export type ViewId = "live" | "history" | "models" | "diagnostics" | "settings";
export type SettingsTab = "ai" | "models" | "diagnostics" | "update";
export type ToastKind = "info" | "success" | "warning" | "error";

export interface PendingOrganizeTarget {
  sessionId: string;
  autoGenerate: boolean;
  targetMode?: "ai" | "transcript";
}

export interface ToastItem {
  id: number;
  kind: ToastKind;
  message: string;
}

export interface Preferences {
  defaultPrecision: Precision;
  asrThreads: number;
  playbackSpeedX100: number;
}

const PREFS_KEY = "localscribe.preferences";
const RECOVERED_TOAST_KEY = "localscribe.recoveredToastIds";
const RECOVERED_TOAST_LIMIT = 20;

function readRecoveredToastIds(): string[] {
  if (typeof localStorage === "undefined") return [];
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(RECOVERED_TOAST_KEY) ?? "[]");
    if (!Array.isArray(parsed)) return [];
    return parsed
      .filter((item): item is string => typeof item === "string")
      .slice(-RECOVERED_TOAST_LIMIT);
  } catch {
    return [];
  }
}

function rememberRecoveredToastIds(ids: string[]): void {
  if (typeof localStorage === "undefined") return;
  const merged = [
    ...readRecoveredToastIds().filter((id) => !ids.includes(id)),
    ...ids,
  ].slice(-RECOVERED_TOAST_LIMIT);
  localStorage.setItem(RECOVERED_TOAST_KEY, JSON.stringify(merged));
}

function loadPreferences(): Preferences {
  const fallback: Preferences = { defaultPrecision: "int8", asrThreads: 4, playbackSpeedX100: 100 };
  if (typeof localStorage === "undefined") return fallback;
  const raw = localStorage.getItem(PREFS_KEY);
  if (!raw) return fallback;
  try {
    const parsed = JSON.parse(raw) as Partial<Preferences>;
    return {
      defaultPrecision: parsed.defaultPrecision === "fp32" ? "fp32" : "int8",
      asrThreads:
        typeof parsed.asrThreads === "number" && Number.isFinite(parsed.asrThreads)
          ? Math.min(8, Math.max(1, Math.round(parsed.asrThreads)))
          : fallback.asrThreads,
      playbackSpeedX100:
        typeof parsed.playbackSpeedX100 === "number" && Number.isFinite(parsed.playbackSpeedX100)
          ? Math.min(250, Math.max(100, Math.round(parsed.playbackSpeedX100)))
          : fallback.playbackSpeedX100,
    };
  } catch {
    // Corrupted local preference blob: fall back to documented defaults.
    return fallback;
  }
}

function savePreferences(prefs: Preferences): void {
  if (typeof localStorage === "undefined") return;
  localStorage.setItem(PREFS_KEY, JSON.stringify(prefs));
}

export const useAppStore = defineStore("app", () => {
  const bootstrap = ref<BootstrapPayload | null>(null);
  const clientId = ref("");
  const runtime = ref<RuntimeStatus | null>(null);
  const models = ref<ModelInfo[]>([]);
  const devices = ref<DeviceInfo[]>([]);
  const view = ref<ViewId>("live");
  const settingsTab = ref<SettingsTab>("ai");
  const pendingOrganize = ref<PendingOrganizeTarget | null>(null);
  const toasts = ref<ToastItem[]>([]);
  const initialized = ref(false);
  const loading = ref(false);
  const error = ref<AppError | null>(null);
  const runtimeError = ref<AppError | null>(null);
  const modelsError = ref<AppError | null>(null);
  const devicesError = ref<AppError | null>(null);
  const preferences = ref<Preferences>({
    defaultPrecision: "int8",
    asrThreads: 4,
    playbackSpeedX100: 100,
  });
  const firstRun = ref(false);
  const autostartEnabled = ref(false);
  const autostartLoading = ref(false);
  const backgroundJobs = ref<AgentJobSummary[]>([]);

  const externalBackgroundJobs = computed(() =>
    backgroundJobs.value.filter((job) => job.source === "agent"),
  );
  const hasExternalBackgroundJobs = computed(() => externalBackgroundJobs.value.length > 0);

  let toastSeq = 0;
  let jobsRefreshSeq = 0;
  let inFlightJobsRefresh: { promise: Promise<void> } | null = null;

  const hasInstalledModel = computed(() =>
    models.value.some((m) => m.variants.some((v) => v.installed)),
  );

  const runtimeReady = computed(() => runtime.value?.ready ?? false);

  const preferredPrecision = computed<Precision>(() => preferences.value.defaultPrecision);

  const activeModel = computed(() => {
    for (const model of models.value) {
      const variant = model.variants.find((v) => v.active);
      if (variant) return { model, variant };
    }
    return null;
  });

  const activeModelLabel = computed(() => {
    const active = activeModel.value;
    if (!active) return "未激活模型";
    return `${active.model.name} · ${active.variant.precision.toUpperCase()}`;
  });

  function dismissToast(id: number): void {
    toasts.value = toasts.value.filter((t) => t.id !== id);
  }

  function pushToast(message: string, kind: ToastKind = "info", durationMs = 4500): void {
    const id = ++toastSeq;
    toasts.value.push({ id, kind, message });
    if (durationMs > 0) {
      setTimeout(() => dismissToast(id), durationMs);
    }
  }

  function setView(next: ViewId): void {
    if (next === "models") {
      settingsTab.value = "models";
      view.value = "settings";
      return;
    }
    if (next === "diagnostics") {
      settingsTab.value = "diagnostics";
      view.value = "settings";
      return;
    }
    view.value = next;
  }

  function openSettings(tab: SettingsTab = "ai"): void {
    settingsTab.value = tab;
    view.value = "settings";
  }

  function openSessionForOrganize(
    sessionId: string,
    autoGenerate = true,
    targetMode?: "ai" | "transcript",
  ): void {
    pendingOrganize.value = targetMode ? { sessionId, autoGenerate, targetMode } : { sessionId, autoGenerate };
    view.value = "history";
  }

  function consumePendingOrganize(): PendingOrganizeTarget | null {
    const val = pendingOrganize.value;
    pendingOrganize.value = null;
    return val;
  }

  async function initialize(): Promise<void> {
    loading.value = true;
    error.value = null;
    try {
      const payload = await ipc().getBootstrap();
      bootstrap.value = payload;
      clientId.value = payload.client_id;
      runtime.value = payload.runtime;
      models.value = payload.models;
      preferences.value = loadPreferences();
      firstRun.value = !hasInstalledModel.value;
      if (firstRun.value) {
        settingsTab.value = "models";
        view.value = "settings";
      } else {
        view.value = "live";
      }
      initialized.value = true;
      void refreshDevices();
      if (payload.recovered_sessions.length > 0) {
        const seen = new Set(readRecoveredToastIds());
        const fresh = payload.recovered_sessions.filter((id) => !seen.has(id));
        if (fresh.length > 0) {
          rememberRecoveredToastIds(fresh);
          pushToast(`已恢复 ${fresh.length} 个未正常结束的记录`, "info");
        }
      }
    } catch (e) {
      error.value = toAppError(e);
    } finally {
      loading.value = false;
    }
  }

  async function refreshRuntime(): Promise<RuntimeStatus | null> {
    try {
      const status = await ipc().checkRuntime();
      runtime.value = status;
      runtimeError.value = null;
      return status;
    } catch (e) {
      runtimeError.value = toAppError(e);
      return null;
    }
  }

  async function refreshModels(): Promise<ModelInfo[]> {
    try {
      const list = await ipc().listModels();
      models.value = list;
      firstRun.value = !hasInstalledModel.value;
      modelsError.value = null;
      return list;
    } catch (e) {
      const err = toAppError(e);
      modelsError.value = err;
      throw err;
    }
  }

  async function refreshDevices(): Promise<void> {
    try {
      devices.value = await ipc().listDevices();
      devicesError.value = null;
    } catch (e) {
      devicesError.value = toAppError(e);
    }
  }

  function updatePreferences(patch: Partial<Preferences>): void {
    const next: Preferences = { ...preferences.value };
    if (patch.defaultPrecision === "int8" || patch.defaultPrecision === "fp32") {
      next.defaultPrecision = patch.defaultPrecision;
    }
    if (patch.asrThreads !== undefined && Number.isFinite(patch.asrThreads)) {
      next.asrThreads = Math.min(8, Math.max(1, Math.round(patch.asrThreads)));
    }
    if (patch.playbackSpeedX100 !== undefined && Number.isFinite(patch.playbackSpeedX100)) {
      next.playbackSpeedX100 = Math.min(250, Math.max(100, Math.round(patch.playbackSpeedX100)));
    }
    preferences.value = next;
    savePreferences(next);
  }

  async function loadAutostart(): Promise<void> {
    if (autostartLoading.value) return;
    autostartLoading.value = true;
    try {
      autostartEnabled.value = await ipc().getAutostart();
    } catch (e) {
      pushToast(`读取开机启动设置失败：${toAppError(e).message}`, "error");
    } finally {
      autostartLoading.value = false;
    }
  }

  async function toggleAutostart(enabled: boolean): Promise<void> {
    if (autostartLoading.value) return;
    const previous = autostartEnabled.value;
    autostartLoading.value = true;
    autostartEnabled.value = enabled;
    try {
      autostartEnabled.value = await ipc().setAutostart(enabled);
    } catch (e) {
      autostartEnabled.value = previous;
      pushToast(`更新开机启动设置失败：${toAppError(e).message}`, "error");
    } finally {
      autostartLoading.value = false;
    }
  }

  function refreshBackgroundJobs(): Promise<void> {
    const seq = ++jobsRefreshSeq;
    const refresh: { promise: Promise<void> } = { promise: Promise.resolve() };
    const run = (async () => {
      try {
        const snapshot = await ipc().getBackgroundJobs();
        if (seq !== jobsRefreshSeq) return;
        backgroundJobs.value = snapshot;
      } catch {
        // Background job refresh is advisory; keep the last known snapshot.
      }
    })().finally(() => {
      if (inFlightJobsRefresh === refresh) inFlightJobsRefresh = null;
    });
    refresh.promise = run;
    inFlightJobsRefresh = refresh;
    return run;
  }

  async function refreshBackgroundJobsLatest(): Promise<void> {
    await refreshBackgroundJobs();
    while (inFlightJobsRefresh) {
      await inFlightJobsRefresh.promise;
    }
  }

  function clearError(): void {
    error.value = null;
  }

  return {
    bootstrap,
    clientId,
    runtime,
    models,
    devices,
    view,
    settingsTab,
    pendingOrganize,
    toasts,
    initialized,
    loading,
    error,
    runtimeError,
    modelsError,
    devicesError,
    preferences,
    firstRun,
    autostartEnabled,
    autostartLoading,
    backgroundJobs,
    externalBackgroundJobs,
    hasExternalBackgroundJobs,
    refreshBackgroundJobs,
    refreshBackgroundJobsLatest,
    hasInstalledModel,
    runtimeReady,
    preferredPrecision,
    activeModel,
    activeModelLabel,
    dismissToast,
    pushToast,
    setView,
    openSettings,
    openSessionForOrganize,
    consumePendingOrganize,
    initialize,
    refreshRuntime,
    refreshModels,
    refreshDevices,
    loadAutostart,
    toggleAutostart,
    updatePreferences,
    clearError,
  };
});
