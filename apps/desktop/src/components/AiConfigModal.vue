<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { AI_PROVIDER_PRESETS, AI_TEMPLATE_OPTIONS, useAiStore } from "@/stores/ai";
import type { AiProviderPreset } from "@/stores/ai";
import type { AiConfig, AiNoteTemplate, AiProviderProfile, AiProviderProtocol } from "@/types/protocol";

const ai = useAiStore();

const draftProfiles = ref<AiProviderProfile[]>([]);
const activeProfileId = ref<string | null>(null);
const defaultTemplate = ref<AiNoteTemplate>("auto");
const autoRenameUnnamed = ref(true);
const editingId = ref<string | null>(null);
const showKey = ref(false);
const pickingPreset = ref(false);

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
    draftProfiles.value = ai.config.profiles.map((p) => ({ ...p }));
    activeProfileId.value = ai.config.active_profile_id ?? draftProfiles.value[0]?.id ?? null;
    defaultTemplate.value = ai.config.default_template ?? "auto";
    autoRenameUnnamed.value = ai.config.auto_rename_unnamed ?? true;
    editingId.value = activeProfileId.value ?? draftProfiles.value[0]?.id ?? null;
    pickingPreset.value = draftProfiles.value.length === 0;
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
  pickingPreset.value = false;
  showKey.value = false;
  ai.lastTestResult = null;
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
              <span class="field-label">已保存模型（{{ draftProfiles.length }}）</span>
              <button
                class="btn btn-primary btn-small"
                type="button"
                @click="pickingPreset = true"
              >
                + 添加模型
              </button>
            </div>

            <ul v-if="draftProfiles.length > 0" class="ai-profile-list">
              <li v-for="item in draftProfiles" :key="item.id">
                <button
                  type="button"
                  class="ai-profile-item"
                  :class="{
                    selected: !pickingPreset && editingId === item.id,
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
            <p v-else class="empty-inline">尚未添加模型，请从右侧选择任意主流厂商一键预设。</p>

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
            <template v-if="pickingPreset || !editingProfile">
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
