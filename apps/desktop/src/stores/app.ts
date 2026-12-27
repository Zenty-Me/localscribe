import { computed, ref } from "vue";
import { defineStore } from "pinia";
import {
  ipc,
} from "@/services/ipc";
import { toAppError } from "@/services/errors";
import type {
  AppError,
  BootstrapPayload,
  DeviceInfo,
  ModelInfo,
  Precision,
  RuntimeStatus,
} from "@/types/protocol";

export type ViewId = "live" | "history" | "models" | "diagnostics" | "settings";
export type SettingsTab = "ai" | "models" | "diagnostics";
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

  let toastSeq = 0;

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
      await refreshDevices();
      if (payload.recovered_sessions.length > 0) {
        pushToast(`已恢复 ${payload.recovered_sessions.length} 个未正常结束的记录`, "info");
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
    updatePreferences,
    clearError,
  };
});
