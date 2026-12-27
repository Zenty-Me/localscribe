<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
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
let unregisterOverlay: (() => void) | null = null;
watch(
  () => ai.configModalOpen,
  (open) => {
    if (open && unregisterOverlay === null) {
      unregisterOverlay = registerOverlayEscape(() => {
        ai.closeConfigModal();
        return true;
      });
    } else if (!open && unregisterOverlay !== null) {
      unregisterOverlay();
      unregisterOverlay = null;
    }
  },
  { immediate: true },
);
onUnmounted(() => {
  unregisterOverlay?.();
});

const OPENAI_IMAGE_SIZES = ["1536x1024", "1024x1024", "1024x1536", "auto"];
const RATIO_IMAGE_SIZES = ["16:9", "4:3", "1:1", "9:16"];

function isHttpUrl(value: string): boolean {
  return /^https?:\/\//i.test(value.trim());
}

const imageSizeOptions = computed(() =>
  draftImageGen.value.protocol === "openai_compatible"
    ? OPENAI_IMAGE_SIZES
    : RATIO_IMAGE_SIZES,
);

watch(
  () => draftImageGen.value.protocol,
  (protocol) => {
    if (!editingImageGen.value) return;
    const cfg = draftImageGen.value;
    if (protocol === "magpie_cli") {
      if (!cfg.base_url.trim() || isHttpUrl(cfg.base_url)) {
        cfg.base_url = ai.videoTools?.magpie_path || "D:\\magpie\\magpie.exe";
      }
      cfg.size = "16:9";
      return;
    }
    if (protocol === "openai_compatible") {
      if (!isHttpUrl(cfg.base_url)) {
        cfg.base_url = "https://api.openai.com/v1";
      }
      cfg.model = "gpt-image-1";
      if (!OPENAI_IMAGE_SIZES.includes(cfg.size)) {
        cfg.size = "1536x1024";
      }
      return;
    }
    if (!isHttpUrl(cfg.base_url)) {
      cfg.base_url = "https://generativelanguage.googleapis.com";
    }
    cfg.model = "gemini-2.5-flash-image";
    if (!RATIO_IMAGE_SIZES.includes(cfg.size)) {
      cfg.size = "16:9";
    }
  },
);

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

watch(
  () => ai.configModalOpen,
  async (open) => {
    if (!open) return;
    if (!ai.configLoaded) {
      await ai.loadConfig().catch(() => {});
    }
    if (!ai.videoTools) {
      void ai.loadVideoTools().catch(() => {});
    }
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
    editingId.value = activeProfileId.value ?? draftProfiles.value[0]?.id ?? null;
    const openOnImageTab = ai.configModalInitialTab === "image";
    editingImageGen.value = openOnImageTab;
    pickingPreset.value = !openOnImageTab && draftProfiles.value.length === 0;
    showKey.value = false;
  },
  { immediate: true },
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

function addFromPreset(preset: AiProviderPreset): void {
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
  editingId.value = id;
  if (!activeProfileId.value) activeProfileId.value = id;
  pickingPreset.value = false;
  ai.lastTestResult = null;
}

function selectProfile(id: string): void {
  editingId.value = id;
  editingImageGen.value = false;
  pickingPreset.value = false;
  showKey.value = false;
  ai.lastTestResult = null;
}

function selectImageGenPanel(): void {
  editingImageGen.value = true;
  pickingPreset.value = false;
  showKey.value = false;
}

function setAsActive(id: string): void {
  activeProfileId.value = id;
}

function removeProfile(id: string): void {
  draftProfiles.value = draftProfiles.value.filter((p) => p.id !== id);
  if (activeProfileId.value === id) {
    activeProfileId.value = draftProfiles.value[0]?.id ?? null;
  }
  if (editingId.value === id) {
    editingId.value = draftProfiles.value[0]?.id ?? null;
    if (!editingId.value) pickingPreset.value = true;
  }
}

async function runTest(): Promise<void> {
  const cur = editingProfile.value;
  if (!cur || ai.testingConnection) return;
  await ai.testConnection({ ...cur });
}

async function saveAll(): Promise<void> {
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
      @click.self="ai.closeConfigModal()"
    >
      <section
        class="modal ai-config-modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="ai-config-title"
      >
        <header class="ai-modal-head">
          <div>
            <h2 id="ai-config-title" class="modal-title">配置 AI 整理模型</h2>
            <p class="field-hint">
              支持所有主流云端与本地大模型（OpenAI 兼容 / Anthropic Claude / Google Gemini / Ollama），API Key 仅保存在本机。
            </p>
          </div>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            aria-label="关闭"
            @click="ai.closeConfigModal()"
          >
            关闭
          </button>
        </header>

        <div class="ai-modal-body">
          <aside class="ai-profile-sidebar">
            <div class="ai-profile-sidebar-head">
              <span class="field-label">文字模型（{{ draftProfiles.length }}）</span>
              <button
                class="btn btn-primary btn-small"
                type="button"
                @click="editingImageGen = false; pickingPreset = true"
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
              <span class="field-label">配图模型（文生图）</span>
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
                <span>整理时自动为「未命名会话」填入 AI 标题</span>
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
                  <select id="img-proto" v-model="draftImageGen.protocol" class="select">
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
                  <input
                    id="img-key"
                    v-model="draftImageGen.api_key"
                    class="input"
                    :type="showKey ? 'text' : 'password'"
                    placeholder="sk-..."
                  />
                </div>
              </div>
            </template>

            <template v-else-if="pickingPreset || !editingProfile">
              <h3 class="section-title">选择主流模型一键预设</h3>
              <p class="field-hint">
                覆盖全球全部主流 LLM 协议，选择后自动填好接口地址与协议，只需填入 API Key（本地 Ollama 无需 Key）。
              </p>
              <div class="preset-grid">
                <button
                  v-for="preset in AI_PROVIDER_PRESETS"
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

              <div class="ai-form-grid">
                <div class="field">
                  <label class="field-label" for="ai-name">显示名称</label>
                  <input
                    id="ai-name"
                    v-model="editingProfile.name"
                    class="input"
                    type="text"
                    placeholder="例如：DeepSeek Chat"
                  />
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
                  />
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
                  />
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
                  :disabled="ai.testingConnection"
                  @click="runTest"
                >
                  {{ ai.testingConnection ? "正在测试连通性…" : "测试连接" }}
                </button>
                <span
                  v-if="ai.lastTestResult"
                  class="test-result-pill"
                  :class="ai.lastTestResult.ok ? 'ok' : 'fail'"
                >
                  {{ ai.lastTestResult.message }}
                </span>
              </div>
            </template>
          </div>
        </div>

        <footer class="ai-modal-foot">
          <button
            class="btn btn-ghost"
            type="button"
            :disabled="ai.configSaving"
            @click="ai.closeConfigModal()"
          >
            取消
          </button>
          <button
            class="btn btn-primary"
            type="button"
            :disabled="ai.configSaving"
            @click="saveAll"
          >
            {{ ai.configSaving ? "保存中…" : "保存配置" }}
          </button>
        </footer>
      </section>
    </div>
  </Teleport>
</template>
