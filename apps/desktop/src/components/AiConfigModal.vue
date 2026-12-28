<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import { trapFocus } from "@/services/focusTrap";
import { summarizeError } from "@/services/errors";
import { AI_PROVIDER_PRESETS, AI_TEMPLATE_OPTIONS, useAiStore } from "@/stores/ai";
import type { AiProviderPreset } from "@/stores/ai";
import AppIcon from "@/components/AppIcon.vue";
import type {
  AiConfig,
  AiNoteTemplate,
  AiProviderProfile,
  AiProviderProtocol,
  ImageGenConfig,
} from "@/types/protocol";

const ai = useAiStore();

const draftProfiles = ref<AiProviderProfile[]>([]);
const activeProfileId = ref<string | null>(null);
const defaultTemplate = ref<AiNoteTemplate>("auto");
const autoRenameUnnamed = ref(true);
const editingId = ref<string | null>(null);
const editingImageGen = ref(false);
const draftImageGen = ref<ImageGenConfig>({
  enabled: true,
  protocol: "magpie_cli",
  base_url: "",
  api_key: "",
  model: "",
  size: "16:9",
});
const showKey = ref(false);
const pickingPreset = ref(false);
type PresetCategoryKey = "common" | "international" | "aggregator" | "local";
const activePresetCategory = ref<PresetCategoryKey | null>(null);
const PRESET_CATEGORIES: ReadonlyArray<{
  key: PresetCategoryKey;
  label: string;
  presetKeys: ReadonlyArray<string>;
}> = [
  { key: "common", label: "常用云模型", presetKeys: ["deepseek", "qwen", "kimi", "glm"] },
  {
    key: "international",
    label: "国际主流云",
    presetKeys: ["openai", "anthropic", "gemini", "doubao"],
  },
  { key: "aggregator", label: "聚合与自定义", presetKeys: ["siliconflow", "openrouter", "custom"] },
  { key: "local", label: "本地模型", presetKeys: ["ollama", "lmstudio"] },
];
const activePresets = computed<ReadonlyArray<AiProviderPreset>>(() => {
  const category = PRESET_CATEGORIES.find((item) => item.key === activePresetCategory.value);
  if (!category) return [];
  return category.presetKeys
    .map((key) => AI_PROVIDER_PRESETS.find((preset) => preset.key === key))
    .filter((preset): preset is AiProviderPreset => Boolean(preset));
});
const confirmRemoveLastId = ref<string | null>(null);
const confirmDiscardOpen = ref(false);
const baselineSignature = ref<string | null>(null);
interface ProfileFieldErrors {
  name?: string;
  model?: string;
  base_url?: string;
}
const validationErrors = ref<Record<string, ProfileFieldErrors>>({});
const modalEl = ref<HTMLElement | null>(null);
const closeButtonEl = ref<HTMLButtonElement | null>(null);
const presetCategoryGridEl = ref<HTMLElement | null>(null);
const presetGridEl = ref<HTMLElement | null>(null);
let previouslyFocused: HTMLElement | null = null;
let unregisterOverlay: (() => void) | null = null;

const canEdit = computed(() => ai.configLoaded && !ai.configError && !ai.loadingConfig);
const loadingInitial = computed(() => ai.loadingConfig && !ai.configLoaded);
const showLoadError = computed(
  () => !ai.configLoaded && Boolean(ai.configError) && !ai.loadingConfig,
);
const configErrorSummary = computed(() =>
  ai.configError ? summarizeError(ai.configError) : null,
);

function draftSignature(): string {
  return JSON.stringify({
    activeProfileId: activeProfileId.value,
    defaultTemplate: defaultTemplate.value,
    autoRenameUnnamed: autoRenameUnnamed.value,
    profiles: draftProfiles.value,
    imageGen: draftImageGen.value,
  });
}

const currentSignature = computed(draftSignature);
const hasUnsavedChanges = computed(
  () =>
    canEdit.value &&
    baselineSignature.value !== null &&
    currentSignature.value !== baselineSignature.value,
);

function attemptClose(): void {
  if (ai.configSaving) return;
  if (hasUnsavedChanges.value) {
    confirmDiscardOpen.value = true;
    return;
  }
  ai.closeConfigModal();
}

function discardAndClose(): void {
  confirmDiscardOpen.value = false;
  ai.closeConfigModal();
}

function continueEditing(): void {
  confirmDiscardOpen.value = false;
}

function onTab(event: KeyboardEvent): void {
  trapFocus(event, modalEl.value);
}

watch(
  () => ai.configModalOpen,
  (open) => {
    if (open) {
      previouslyFocused =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      if (unregisterOverlay === null) {
        unregisterOverlay = registerOverlayEscape(() => {
          attemptClose();
          return true;
        });
      }
      void nextTick(() => closeButtonEl.value?.focus());
    } else {
      if (unregisterOverlay !== null) {
        unregisterOverlay();
        unregisterOverlay = null;
      }
      if (previouslyFocused?.isConnected) previouslyFocused.focus();
      previouslyFocused = null;
      confirmDiscardOpen.value = false;
      baselineSignature.value = null;
    }
  },
  { immediate: true },
);
onUnmounted(() => {
  unregisterOverlay?.();
  if (previouslyFocused?.isConnected) previouslyFocused.focus();
});

const OPENAI_IMAGE_SIZES = ["1536x1024", "1024x1024", "1024x1536", "auto"];
const RATIO_IMAGE_SIZES = ["16:9", "4:3", "1:1", "9:16"];

function isHttpUrl(value: string): boolean {
  try {
    const url = new URL(value.trim());
    return (url.protocol === "http:" || url.protocol === "https:") && Boolean(url.hostname);
  } catch {
    return false;
  }
}

const imageSizeOptions = computed(() =>
  draftImageGen.value.protocol === "openai_compatible"
    ? OPENAI_IMAGE_SIZES
    : RATIO_IMAGE_SIZES,
);

function onImageProtocolChange(event: Event): void {
  if (ai.configSaving) return;
  const select = event.target as HTMLSelectElement;
  const protocol = select.value as ImageGenConfig["protocol"];
  draftImageGen.value.protocol = protocol;
  const cfg = draftImageGen.value;
  cfg.api_key = "";
  if (protocol === "magpie_cli") {
    cfg.base_url = ai.videoTools?.magpie_path || "D:\\magpie\\magpie.exe";
    cfg.model = "";
    cfg.size = "16:9";
    return;
  }
  if (protocol === "openai_compatible") {
    cfg.base_url = "https://api.openai.com/v1";
    cfg.model = "gpt-image-1";
    cfg.size = "1536x1024";
    return;
  }
  cfg.base_url = "https://generativelanguage.googleapis.com";
  cfg.model = "gemini-2.5-flash-image";
  cfg.size = "16:9";
}

const editingProfile = computed<AiProviderProfile | null>(
  () => draftProfiles.value.find((p) => p.id === editingId.value) ?? null,
);

const matchedPreset = computed<AiProviderPreset | null>(() => {
  const cur = editingProfile.value;
  if (!cur) return null;
  return (
    AI_PROVIDER_PRESETS.find(
      (preset) =>
        cur.id.startsWith(`${preset.key}-`) ||
        (preset.baseUrl !== "https://" && cur.base_url.startsWith(preset.baseUrl)),
    ) ?? null
  );
});

const testResultVisible = computed(
  () =>
    Boolean(ai.lastTestResult) &&
    ai.configModalOpen &&
    ai.testTargetProfileId === editingId.value &&
    editingProfile.value !== null &&
    ai.testTargetSignature === ai.profileSignature(editingProfile.value),
);

function initializeDraft(): void {
  draftProfiles.value = ai.config.profiles.map((p) => ({ ...p }));
  activeProfileId.value = ai.config.active_profile_id ?? draftProfiles.value[0]?.id ?? null;
  defaultTemplate.value = ai.config.default_template ?? "auto";
  autoRenameUnnamed.value = ai.config.auto_rename_unnamed ?? true;
  draftImageGen.value = ai.config.image_gen
    ? { ...ai.config.image_gen }
    : {
        enabled: Boolean(ai.videoTools?.magpie_path),
        protocol: "magpie_cli",
        base_url: ai.videoTools?.magpie_path ?? "",
        api_key: "",
        model: "",
        size: "16:9",
      };
  const requestedId = ai.configModalInitialProfileId;
  const targetId =
    requestedId && draftProfiles.value.some((p) => p.id === requestedId)
      ? requestedId
      : (activeProfileId.value ?? draftProfiles.value[0]?.id ?? null);
  editingId.value = targetId;
  const openOnImageTab = ai.configModalInitialTab === "image" && !requestedId;
  editingImageGen.value = openOnImageTab;
  pickingPreset.value = !openOnImageTab && draftProfiles.value.length === 0;
  activePresetCategory.value = null;
  showKey.value = false;
  confirmRemoveLastId.value = null;
  validationErrors.value = {};
  confirmDiscardOpen.value = false;
  ai.clearTestResult();
  baselineSignature.value = draftSignature();
}

watch(
  () => ai.configModalOpen,
  async (open) => {
    if (!open) return;
    if (!ai.configLoaded) {
      await ai.loadConfig().catch(() => {});
    }
    if (!ai.configModalOpen) return;
    if (!ai.configLoaded) return;
    if (!ai.videoTools) {
      void ai.loadVideoTools().catch(() => {});
    }
    initializeDraft();
    await nextTick();
    closeButtonEl.value?.focus();
  },
  { immediate: true },
);

async function retryLoad(): Promise<void> {
  if (ai.loadingConfig) return;
  await ai.loadConfig().catch(() => {});
  if (ai.configLoaded) initializeDraft();
}

watch(editingId, () => {
  showKey.value = false;
  confirmRemoveLastId.value = null;
  validationErrors.value = {};
  ai.clearTestResult();
});

watch(
  () => {
    const cur = editingProfile.value;
    return cur ? [cur.protocol, cur.base_url, cur.model, cur.api_key] as const : null;
  },
  () => {
    if (!editingProfile.value) return;
    const id = editingProfile.value.id;
    const errors = validationErrors.value[id];
    if (errors) {
      const next = { ...errors };
      delete next.base_url;
      delete next.model;
      if (Object.keys(next).length === 0) {
        const all = { ...validationErrors.value };
        delete all[id];
        validationErrors.value = all;
      } else {
        validationErrors.value = { ...validationErrors.value, [id]: next };
      }
    }
    if (ai.testingConnection || ai.lastTestResult) ai.clearTestResult();
  },
  { flush: "sync" },
);

function protocolLabel(protocol: AiProviderProtocol): string {
  switch (protocol) {
    case "anthropic":
      return "Anthropic Claude 原生";
    case "gemini":
      return "Google Gemini 原生";
    default:
      return "OpenAI 兼容接口";
  }
}

function beginAddProfile(): void {
  if (ai.configSaving || !canEdit.value) return;
  editingImageGen.value = false;
  pickingPreset.value = true;
  activePresetCategory.value = null;
  editingId.value = null;
  showKey.value = false;
  confirmRemoveLastId.value = null;
  ai.clearTestResult();
}

async function enterPresetCategory(key: PresetCategoryKey): Promise<void> {
  activePresetCategory.value = key;
  await nextTick();
  presetGridEl.value?.querySelector<HTMLElement>(".preset-card")?.focus();
}

async function backToPresetCategories(): Promise<void> {
  const previous = activePresetCategory.value;
  activePresetCategory.value = null;
  await nextTick();
  if (!previous) return;
  presetCategoryGridEl.value
    ?.querySelector<HTMLElement>(`[data-category="${previous}"]`)
    ?.focus();
}

async function addFromPreset(preset: AiProviderPreset): Promise<void> {
  if (ai.configSaving || !canEdit.value) return;
  const id = `${preset.key}-${Date.now().toString(36)}`;
  const profile: AiProviderProfile = {
    id,
    name: preset.name,
    protocol: preset.protocol,
    base_url: preset.baseUrl,
    api_key: "",
    model: preset.defaultModel,
    temperature: 0.3,
  };
  draftProfiles.value = [...draftProfiles.value, profile];
  editingImageGen.value = false;
  editingId.value = id;
  if (!activeProfileId.value) activeProfileId.value = id;
  pickingPreset.value = false;
  activePresetCategory.value = null;
  showKey.value = false;
  ai.clearTestResult();
  await nextTick();
  modalEl.value?.querySelector<HTMLInputElement>("#ai-name")?.focus();
}

function selectProfile(id: string): void {
  if (ai.configSaving) return;
  editingId.value = id;
  editingImageGen.value = false;
  pickingPreset.value = false;
  showKey.value = false;
  ai.clearTestResult();
}

function selectImageGenPanel(): void {
  if (ai.configSaving) return;
  editingImageGen.value = true;
  pickingPreset.value = false;
  showKey.value = false;
  confirmRemoveLastId.value = null;
  ai.clearTestResult();
}

function setAsActive(id: string): void {
  if (ai.configSaving) return;
  activeProfileId.value = id;
}

function performRemoveProfile(id: string): void {
  draftProfiles.value = draftProfiles.value.filter((p) => p.id !== id);
  if (activeProfileId.value === id) {
    activeProfileId.value = draftProfiles.value[0]?.id ?? null;
  }
  if (editingId.value === id) {
    editingId.value = draftProfiles.value[0]?.id ?? null;
    if (!editingId.value) pickingPreset.value = true;
  }
  showKey.value = false;
  confirmRemoveLastId.value = null;
  ai.clearTestResult();
}

function removeProfile(id: string): void {
  if (ai.configSaving) return;
  if (draftProfiles.value.length <= 1) {
    confirmRemoveLastId.value = id;
    return;
  }
  performRemoveProfile(id);
}

function confirmRemoveLast(): void {
  if (!confirmRemoveLastId.value) return;
  performRemoveProfile(confirmRemoveLastId.value);
}

function cancelRemoveLast(): void {
  confirmRemoveLastId.value = null;
}

function clearProfileFieldError(id: string | undefined, field: keyof ProfileFieldErrors): void {
  if (!id) return;
  const errors = validationErrors.value[id];
  if (!errors || !(field in errors)) return;
  const next = { ...errors };
  delete next[field];
  const all = { ...validationErrors.value };
  if (Object.keys(next).length === 0) delete all[id];
  else all[id] = next;
  validationErrors.value = all;
}

function validateProfiles(): boolean {
  const errors: Record<string, ProfileFieldErrors> = {};
  for (const p of draftProfiles.value) {
    const e: ProfileFieldErrors = {};
    if (!p.name.trim()) e.name = "请填写配置名称";
    if (!p.model.trim()) e.model = "请填写模型 ID";
    if (!isHttpUrl(p.base_url)) e.base_url = "请输入完整的 http(s) 接口地址";
    if (Object.keys(e).length > 0) errors[p.id] = e;
  }
  validationErrors.value = errors;
  const firstInvalid = Object.keys(errors)[0];
  if (firstInvalid) {
    editingImageGen.value = false;
    pickingPreset.value = false;
    editingId.value = firstInvalid;
  }
  return Object.keys(errors).length === 0;
}

async function runTest(): Promise<void> {
  const cur = editingProfile.value;
  if (!cur || ai.testingConnection || ai.configSaving) return;
  await ai.testConnection({ ...cur });
}

async function saveAll(): Promise<void> {
  if (!canEdit.value || ai.configSaving) return;
  if (!validateProfiles()) return;
  const next: AiConfig = {
    active_profile_id: activeProfileId.value ?? draftProfiles.value[0]?.id ?? null,
    default_template: defaultTemplate.value,
    auto_rename_unnamed: autoRenameUnnamed.value,
    profiles: draftProfiles.value.map((p) => ({
      ...p,
      name: p.name.trim(),
      base_url: p.base_url.trim(),
      api_key: p.api_key.trim(),
      model: p.model.trim(),
    })),
    image_gen: {
      ...draftImageGen.value,
      base_url: draftImageGen.value.base_url.trim(),
      api_key: draftImageGen.value.api_key.trim(),
      model: draftImageGen.value.model.trim(),
      size: draftImageGen.value.size.trim() || "16:9",
    },
  };
  try {
    await ai.saveConfig(next);
    ai.closeConfigModal();
  } catch {
    // Toast already pushed by store
  }
}
</script>

<template>
  <Teleport to="body">
    <div
      v-if="ai.configModalOpen"
      class="modal-backdrop"
      role="presentation"
      @click.self="attemptClose"
    >
      <section
        ref="modalEl"
        class="modal ai-config-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="ai-config-title"
        @keydown.tab="onTab"
      >
        <header class="ai-modal-head">
          <div>
            <h2 id="ai-config-title" class="modal-title">配置 AI 整理模型</h2>
            <p class="field-hint">
              支持所有主流云端与本地大模型（OpenAI 兼容 / Anthropic Claude / Google Gemini / Ollama），API Key 仅保存在本机。
            </p>
          </div>
          <button
            ref="closeButtonEl"
            class="btn btn-ghost btn-small"
            type="button"
            aria-label="关闭"
            :disabled="ai.configSaving"
            @click="attemptClose"
          >
            关闭
          </button>
        </header>

        <div class="ai-modal-body ai-config-body">
          <div v-if="loadingInitial" class="ai-config-state" role="status">
            <p class="field-hint">正在读取 AI 模型配置…</p>
          </div>

          <div v-else-if="showLoadError" class="ai-config-state">
            <div class="banner banner-danger" role="alert">
              <span>无法读取 AI 模型配置</span>
              <details v-if="configErrorSummary?.detail" class="error-details">
                <summary>查看详情</summary>
                <span>{{ configErrorSummary.detail }}</span>
              </details>
            </div>
            <button
              class="btn btn-ghost"
              type="button"
              :disabled="ai.loadingConfig"
              @click="retryLoad"
            >
              {{ ai.loadingConfig ? "正在重新读取…" : "重新读取" }}
            </button>
          </div>

          <fieldset
            v-else
            class="ai-config-lock"
            :disabled="ai.configSaving || !canEdit"
          >
            <aside class="ai-profile-sidebar">
              <div class="ai-profile-sidebar-head">
                <span class="field-label">文字模型（{{ draftProfiles.length }}）</span>
                <button
                  class="btn btn-primary btn-small"
                  type="button"
                  @click="beginAddProfile"
                >
                  <AppIcon name="plus" :size="14" />
                  添加
                </button>
              </div>

              <ul v-if="draftProfiles.length > 0" class="ai-profile-list">
                <li v-for="item in draftProfiles" :key="item.id">
                  <button
                    type="button"
                    class="ai-profile-item"
                    :class="{
                      selected: !editingImageGen && !pickingPreset && editingId === item.id,
                      active: activeProfileId === item.id,
                    }"
                    @click="selectProfile(item.id)"
                  >
                    <span class="ai-profile-name">{{ item.name || "未命名配置" }}</span>
                    <span class="ai-profile-sub num">{{ item.model || "未填模型" }}</span>
                    <span v-if="activeProfileId === item.id" class="badge badge-teal">默认</span>
                  </button>
                </li>
              </ul>
              <p v-else class="empty-inline">尚未添加模型，请从右侧选择厂商一键预设。</p>

              <div class="ai-image-gen-nav">
                <span class="field-label">AI 配图模型（文生图）</span>
                <button
                  type="button"
                  class="ai-profile-item"
                  :class="{ selected: editingImageGen }"
                  @click="selectImageGenPanel"
                >
                  <span class="ai-profile-name">AI 概念配图</span>
                  <span class="ai-profile-sub">
                    {{
                      draftImageGen.enabled
                        ? draftImageGen.protocol === "magpie_cli"
                          ? "Magpie 本地客户端"
                          : draftImageGen.model || draftImageGen.protocol
                        : "未启用"
                    }}
                  </span>
                  <span
                    class="badge"
                    :class="draftImageGen.enabled ? 'badge-ok' : 'badge-neutral'"
                  >
                    {{ draftImageGen.enabled ? "已启用" : "已关闭" }}
                  </span>
                </button>
              </div>

              <div class="ai-global-prefs">
                <label class="field-label" for="ai-default-tpl">默认整理模板</label>
                <select id="ai-default-tpl" v-model="defaultTemplate" class="select">
                  <option
                    v-for="tpl in AI_TEMPLATE_OPTIONS"
                    :key="tpl.value"
                    :value="tpl.value"
                  >
                    {{ tpl.label }}
                  </option>
                </select>
                <label class="ai-check-row">
                  <input v-model="autoRenameUnnamed" type="checkbox" />
                  <span>仅当记录还没有标题时，用 AI 笔记标题命名</span>
                </label>
              </div>
            </aside>

            <div class="ai-profile-editor">
              <template v-if="editingImageGen">
                <div class="editor-head-row">
                  <h3 class="section-title">AI 概念配图模型（文生图）</h3>
                  <label class="ai-check-row">
                    <input v-model="draftImageGen.enabled" type="checkbox" />
                    <span><strong>启用 AI 配图</strong></span>
                  </label>
                </div>
                <p class="field-hint">
                  支持直接调用本机 Magpie 客户端（复用 Magpie 里配好的图像模型，无需重复填 Key），也支持 OpenAI 兼容或 Gemini 生图接口。
                </p>

                <div class="ai-form-grid">
                  <div class="field field-span-2">
                    <label class="field-label" for="img-proto">生图方式</label>
                    <select
                      id="img-proto"
                      class="select"
                      :value="draftImageGen.protocol"
                      @change="onImageProtocolChange"
                    >
                      <option value="magpie_cli">Magpie 本地客户端（推荐 · 免填 Key）</option>
                      <option value="openai_compatible">OpenAI 兼容接口（/images/generations）</option>
                      <option value="gemini">Google Gemini 原生生图</option>
                    </select>
                  </div>

                  <div class="field field-span-2">
                    <label class="field-label" for="img-base">
                      {{ draftImageGen.protocol === "magpie_cli" ? "Magpie 可执行文件路径（留空自动检测）" : "API Base URL" }}
                    </label>
                    <input
                      id="img-base"
                      v-model="draftImageGen.base_url"
                      class="input"
                      type="text"
                      :placeholder="
                        draftImageGen.protocol === 'magpie_cli'
                          ? ai.videoTools?.magpie_path || 'D:\\magpie\\magpie.exe'
                          : draftImageGen.protocol === 'gemini'
                            ? 'https://generativelanguage.googleapis.com'
                            : 'https://api.openai.com/v1'
                      "
                    />
                  </div>

                  <div class="field">
                    <label class="field-label" for="img-model">
                      {{ draftImageGen.protocol === "magpie_cli" ? "指定模型（留空用 Magpie 默认）" : "生图模型 ID" }}
                    </label>
                    <input
                      id="img-model"
                      v-model="draftImageGen.model"
                      class="input"
                      type="text"
                      :placeholder="
                        draftImageGen.protocol === 'magpie_cli'
                          ? '留空使用 Magpie 默认生图模型'
                          : draftImageGen.protocol === 'gemini'
                            ? 'gemini-2.5-flash-image'
                            : 'gpt-image-1 / black-forest-labs/FLUX.1-schnell'
                      "
                    />
                  </div>

                  <div class="field">
                    <label class="field-label" for="img-size">画面比例 / 尺寸</label>
                    <select id="img-size" v-model="draftImageGen.size" class="select">
                      <option v-for="size in imageSizeOptions" :key="size" :value="size">
                        {{ size }}
                      </option>
                    </select>
                  </div>

                  <div v-if="draftImageGen.protocol !== 'magpie_cli'" class="field field-span-2">
                    <label class="field-label" for="img-key">API Key</label>
                    <div class="key-input-row">
                      <input
                        id="img-key"
                        v-model="draftImageGen.api_key"
                        class="input"
                        :type="showKey ? 'text' : 'password'"
                        placeholder="sk-..."
                        autocomplete="off"
                      />
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        :aria-label="showKey ? '隐藏 API Key' : '显示 API Key'"
                        @click="showKey = !showKey"
                      >
                        {{ showKey ? "隐藏" : "显示" }}
                      </button>
                    </div>
                  </div>
                </div>
              </template>

              <template v-else-if="pickingPreset || !editingProfile">
                <template v-if="activePresetCategory === null">
                  <h3 class="section-title">选择模型分类</h3>
                  <p class="field-hint">
                    先选分类再挑预设，添加后自动填好接口地址与协议，只需填入 API Key（本地模型无需 Key）。
                  </p>
                  <div ref="presetCategoryGridEl" class="preset-category-grid">
                    <button
                      v-for="category in PRESET_CATEGORIES"
                      :key="category.key"
                      type="button"
                      class="preset-card preset-category-card"
                      :data-category="category.key"
                      @click="enterPresetCategory(category.key)"
                    >
                      <span class="preset-name">{{ category.label }} ({{ category.presetKeys.length }})</span>
                      <AppIcon name="chevron-right" :size="16" />
                    </button>
                  </div>
                </template>
                <template v-else>
                  <div class="editor-head-row">
                    <h3 class="section-title">
                      {{ PRESET_CATEGORIES.find((c) => c.key === activePresetCategory)?.label }}
                    </h3>
                    <button
                      class="btn btn-ghost btn-small"
                      type="button"
                      @click="backToPresetCategories"
                    >
                      返回分类
                    </button>
                  </div>
                  <div ref="presetGridEl" class="preset-grid">
                    <button
                      v-for="preset in activePresets"
                      :key="preset.key"
                      type="button"
                      class="preset-card"
                      @click="addFromPreset(preset)"
                    >
                      <div class="preset-card-top">
                        <span class="preset-name">{{ preset.name }}</span>
                        <span class="badge badge-neutral">
                          {{
                            preset.protocol === "anthropic"
                              ? "Claude"
                              : preset.protocol === "gemini"
                                ? "Gemini"
                                : preset.needsKey
                                  ? "OpenAI 兼容"
                                  : "本地离线"
                          }}
                        </span>
                      </div>
                      <p class="preset-hint">{{ preset.hint }}</p>
                    </button>
                  </div>
                </template>
              </template>

              <template v-else>
                <div class="editor-head-row">
                  <h3 class="section-title">{{ editingProfile.name || "编辑模型配置" }}</h3>
                  <div class="editor-head-actions">
                    <button
                      v-if="activeProfileId !== editingProfile.id"
                      class="btn btn-ghost btn-small"
                      type="button"
                      @click="setAsActive(editingProfile.id)"
                    >
                      设为默认模型
                    </button>
                    <span v-else class="badge badge-ok">当前默认模型</span>
                    <button
                      class="btn btn-danger btn-small"
                      type="button"
                      @click="removeProfile(editingProfile.id)"
                    >
                      删除
                    </button>
                  </div>
                </div>

                <div
                  v-if="confirmRemoveLastId === editingProfile.id"
                  class="banner banner-warn delete-last-confirm"
                  role="alert"
                >
                  <span>删除最后一个配置将停用 AI 整理，可稍后重新配置。确定删除吗？</span>
                  <div class="delete-last-actions">
                    <button class="btn btn-ghost btn-small" type="button" @click="cancelRemoveLast">
                      取消
                    </button>
                    <button class="btn btn-danger btn-small" type="button" @click="confirmRemoveLast">
                      确认删除
                    </button>
                  </div>
                </div>

                <div class="ai-form-grid">
                  <div class="field">
                    <label class="field-label" for="ai-name">显示名称</label>
                    <input
                      id="ai-name"
                      v-model="editingProfile.name"
                      class="input"
                      type="text"
                      placeholder="例如：DeepSeek Chat"
                      :aria-invalid="Boolean(validationErrors[editingProfile.id]?.name)"
                      @input="clearProfileFieldError(editingProfile.id, 'name')"
                    />
                    <p
                      v-if="validationErrors[editingProfile.id]?.name"
                      class="field-error"
                      role="alert"
                    >
                      {{ validationErrors[editingProfile.id]?.name }}
                    </p>
                  </div>

                  <div class="field">
                    <label class="field-label" for="ai-proto">接口协议</label>
                    <select id="ai-proto" v-model="editingProfile.protocol" class="select">
                      <option value="openai_compatible">
                        {{ protocolLabel("openai_compatible") }}
                      </option>
                      <option value="anthropic">{{ protocolLabel("anthropic") }}</option>
                      <option value="gemini">{{ protocolLabel("gemini") }}</option>
                    </select>
                  </div>

                  <div class="field field-span-2">
                    <label class="field-label" for="ai-base-url">API Base URL</label>
                    <input
                      id="ai-base-url"
                      v-model="editingProfile.base_url"
                      class="input"
                      type="url"
                      placeholder="https://api.deepseek.com/v1"
                      autocomplete="off"
                      :aria-invalid="Boolean(validationErrors[editingProfile.id]?.base_url)"
                      @input="clearProfileFieldError(editingProfile.id, 'base_url')"
                    />
                    <p
                      v-if="validationErrors[editingProfile.id]?.base_url"
                      class="field-error"
                      role="alert"
                    >
                      {{ validationErrors[editingProfile.id]?.base_url }}
                    </p>
                    <p class="field-hint">
                      支持所有官方地址、第三方中转站（https://）以及本地 Ollama / LM Studio（http://localhost）。
                    </p>
                  </div>

                  <div class="field field-span-2">
                    <label class="field-label" for="ai-model">模型 ID</label>
                    <input
                      id="ai-model"
                      v-model="editingProfile.model"
                      class="input"
                      type="text"
                      placeholder="例如：deepseek-chat / gpt-4.1-mini / claude-sonnet-4-5 / gemini-2.5-flash"
                      autocomplete="off"
                      :aria-invalid="Boolean(validationErrors[editingProfile.id]?.model)"
                      @input="clearProfileFieldError(editingProfile.id, 'model')"
                    />
                    <p
                      v-if="validationErrors[editingProfile.id]?.model"
                      class="field-error"
                      role="alert"
                    >
                      {{ validationErrors[editingProfile.id]?.model }}
                    </p>
                    <div
                      v-if="matchedPreset && matchedPreset.modelExamples.length > 0"
                      class="model-chip-row"
                    >
                      <span class="field-hint">常用模型：</span>
                      <button
                        v-for="m in matchedPreset.modelExamples"
                        :key="m"
                        type="button"
                        class="model-chip"
                        @click="editingProfile.model = m"
                      >
                        {{ m }}
                      </button>
                    </div>
                  </div>

                  <div class="field field-span-2">
                    <label class="field-label" for="ai-key">
                      API Key
                      <span class="field-hint">（本地 Ollama / LM Studio 可留空）</span>
                    </label>
                    <div class="key-input-row">
                      <input
                        id="ai-key"
                        v-model="editingProfile.api_key"
                        class="input"
                        :type="showKey ? 'text' : 'password'"
                        placeholder="sk-..."
                        autocomplete="off"
                      />
                      <button
                        class="btn btn-ghost btn-small"
                        type="button"
                        :aria-label="showKey ? '隐藏 API Key' : '显示 API Key'"
                        @click="showKey = !showKey"
                      >
                        {{ showKey ? "隐藏" : "显示" }}
                      </button>
                    </div>
                  </div>

                  <div class="field">
                    <label class="field-label" for="ai-temp">
                      温度（Temperature）：<span class="num">{{ editingProfile.temperature.toFixed(1) }}</span>
                    </label>
                    <input
                      id="ai-temp"
                      v-model.number="editingProfile.temperature"
                      type="range"
                      min="0"
                      max="1"
                      step="0.1"
                    />
                    <p class="field-hint">推荐 0.2–0.4，事实更严谨、结构更稳定。</p>
                  </div>
                </div>

                <div class="test-conn-row">
                  <button
                    class="btn btn-ghost"
                    type="button"
                    :disabled="ai.testingConnection || ai.configSaving"
                    @click="runTest"
                  >
                    {{ ai.testingConnection ? "正在测试连通性…" : "测试连接" }}
                  </button>
                  <span
                    v-if="testResultVisible && ai.lastTestResult"
                    class="test-result-pill"
                    :class="ai.lastTestResult.ok ? 'ok' : 'fail'"
                  >
                    {{ ai.lastTestResult.message }}
                  </span>
                </div>
              </template>
            </div>
          </fieldset>
        </div>

        <div
          v-if="confirmDiscardOpen"
          class="banner banner-warn ai-discard-confirm"
          role="alert"
        >
          <span>放弃未保存的配置修改？</span>
          <div class="ai-discard-actions">
            <button class="btn btn-ghost btn-small" type="button" @click="continueEditing">
              继续编辑
            </button>
            <button class="btn btn-danger btn-small" type="button" @click="discardAndClose">
              放弃修改
            </button>
          </div>
        </div>
        <footer class="ai-modal-foot">
          <button
            class="btn btn-ghost"
            type="button"
            :disabled="ai.configSaving"
            @click="attemptClose"
          >
            取消
          </button>
          <button
            class="btn btn-primary"
            type="button"
            :disabled="ai.configSaving || !canEdit"
            @click="saveAll"
          >
            {{ ai.configSaving ? "保存中…" : "保存配置" }}
          </button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>
