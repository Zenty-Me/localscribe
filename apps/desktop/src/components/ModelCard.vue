<script setup lang="ts">
import { computed, ref } from "vue";
import { useModelsStore } from "@/stores/models";
import { useAppStore } from "@/stores/app";
import { toAppError } from "@/services/errors";
import { formatBytes, precisionLabel } from "@/services/format";
import type {
  InstallModelSourceInput,
  ModelInfo,
  ModelPrecisionInfo,
  Precision,
} from "@/types/protocol";

const props = defineProps<{ model: ModelInfo }>();

const app = useAppStore();
const models = useModelsStore();

const recommended = computed<ModelPrecisionInfo | null>(
  () => props.model.variants.find((v) => v.recommended) ?? props.model.variants[0] ?? null,
);
const precision = ref<Precision>(
  recommended.value?.precision ?? app.preferences.defaultPrecision,
);
const selectedVariant = computed<ModelPrecisionInfo | null>(
  () => props.model.variants.find((v) => v.precision === precision.value) ?? null,
);

const onlineSource = ref<"hf_mirror" | "official" | "custom_https">("hf_mirror");
const customUrl = ref("");
const customUrlValid = computed(() => /^https:\/\/[^\s/]+/i.test(customUrl.value.trim()));
const sourceValid = computed(() => onlineSource.value !== "custom_https" || customUrlValid.value);

const picking = ref<"folder" | "archive" | null>(null);
const busy = computed(() => models.installing || models.submitting || picking.value !== null);
const canDownload = computed(() => !busy.value && sourceValid.value && selectedVariant.value !== null);

const activatingPrecision = computed<Precision | null>(() => {
  const key = models.activatingKey;
  if (!key) return null;
  const match = props.model.variants.find(
    (v) => key === `${props.model.id}@${props.model.version}@${v.precision}`,
  );
  return match ? match.precision : null;
});

async function startDownload(): Promise<void> {
  if (!canDownload.value) return;
  const source: InstallModelSourceInput =
    onlineSource.value === "custom_https"
      ? { kind: "custom_https", base_url: customUrl.value.trim() }
      : { kind: onlineSource.value };
  try {
    await models.install({
      model_id: props.model.id,
      precision: precision.value,
      source,
    });
  } catch (e) {
    app.pushToast(`模型下载失败：${toAppError(e).message}`, "error");
  }
}

async function importOffline(kind: "folder" | "archive"): Promise<void> {
  if (busy.value) return;
  picking.value = kind;
  try {
    const grant = await models.pickSource(kind);
    if (!grant) return;
    await models.install({
      model_id: props.model.id,
      precision: precision.value,
      source: { kind: "grant", grant_id: grant.grant_id },
    });
  } catch (e) {
    app.pushToast(`离线导入失败：${toAppError(e).message}`, "error");
  } finally {
    picking.value = null;
  }
}

async function activate(variant: ModelPrecisionInfo): Promise<void> {
  try {
    await models.activate(props.model.id, props.model.version, variant.precision);
  } catch (e) {
    app.pushToast(`切换模型失败：${toAppError(e).message}`, "error");
  }
}

function variantNote(variant: ModelPrecisionInfo): string {
  return variant.precision === "int8"
    ? "体积小、速度优先，适合 CPU 实时转写"
    : "精度更高，占用体积与内存更大";
}
</script>

<template>
  <article class="panel model-card">
    <header class="model-card-header">
      <div class="model-card-title">
        <h2>{{ props.model.name }}</h2>
        <div class="badge-row">
          <span class="badge badge-teal">版本 {{ props.model.version }}</span>
          <span class="badge badge-neutral">许可证 {{ props.model.license }}</span>
          <span class="badge badge-neutral">语言 {{ props.model.languages.join(" / ") }}</span>
          <span class="badge badge-neutral num">{{ props.model.sample_rate / 1000 }} kHz</span>
        </div>
        <p class="model-description">{{ props.model.description }}</p>
      </div>
      <div class="model-meta">
        <div class="meta-item">
          <span class="meta-label">模型 ID</span>
          <code class="code-inline">{{ props.model.id }}</code>
        </div>
        <div class="meta-item">
          <span class="meta-label">本地目录</span>
          <code class="code-inline">{{ props.model.install_dir }}</code>
        </div>
      </div>
    </header>

    <section class="model-section">
      <h3 class="section-title">已安装变体</h3>
      <div class="variant-grid">
        <div
          v-for="variant in props.model.variants"
          :key="variant.precision"
          class="variant-card"
          :class="{ active: variant.active, installed: variant.installed }"
        >
          <div class="variant-head">
            <span class="variant-precision">{{ precisionLabel(variant.precision) }}</span>
            <span v-if="variant.recommended" class="badge badge-teal">推荐</span>
            <span v-if="variant.active" class="badge badge-ok">当前使用中</span>
            <span v-else-if="variant.installed" class="badge badge-neutral">已安装</span>
            <span v-else class="badge badge-neutral">未安装</span>
          </div>
          <p class="variant-size num">{{ formatBytes(variant.total_bytes) }}</p>
          <p class="variant-note">{{ variantNote(variant) }}</p>
          <button
            v-if="variant.installed && !variant.active"
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="activatingPrecision !== null"
            @click="activate(variant)"
          >
            {{
              activatingPrecision === variant.precision
                ? "正在切换…"
                : `设为激活 ${precisionLabel(variant.precision)}`
            }}
          </button>
        </div>
      </div>
    </section>

    <section class="model-section">
      <h3 class="section-title">在线下载安装</h3>
      <div class="form-row">
        <fieldset class="choice-group">
          <legend>安装精度</legend>
          <label
            v-for="variant in props.model.variants"
            :key="variant.precision"
            class="choice"
          >
            <input v-model="precision" type="radio" :value="variant.precision" />
            <span>
              {{ precisionLabel(variant.precision) }}
              <span v-if="variant.recommended" class="choice-tag">推荐</span>
              <span class="choice-meta num">{{ formatBytes(variant.total_bytes) }}</span>
            </span>
          </label>
        </fieldset>

        <fieldset class="choice-group">
          <legend>下载来源</legend>
          <label class="choice">
            <input v-model="onlineSource" type="radio" value="hf_mirror" />
            <span>HF Mirror 国内加速</span>
          </label>
          <label class="choice">
            <input v-model="onlineSource" type="radio" value="official" />
            <span>HuggingFace 官方</span>
          </label>
          <label class="choice">
            <input v-model="onlineSource" type="radio" value="custom_https" />
            <span>自定义 HTTPS 镜像</span>
          </label>
        </fieldset>
      </div>

      <div v-if="onlineSource === 'custom_https'" class="field">
        <label class="field-label" :for="`custom-url-${props.model.id}`">自定义镜像地址</label>
        <input
          :id="`custom-url-${props.model.id}`"
          v-model="customUrl"
          class="input"
          type="url"
          placeholder="https://mirror.example.com/models"
          autocomplete="off"
        />
        <p v-if="customUrl.length > 0 && !customUrlValid" class="field-hint field-hint-error">
          请输入以 https:// 开头的有效镜像地址
        </p>
      </div>

      <div class="download-action">
        <button
          class="btn btn-primary"
          type="button"
          :disabled="!canDownload"
          @click="startDownload"
        >
          {{
            busy
              ? models.installing
                ? "正在处理模型任务…"
                : "请稍候…"
              : selectedVariant
                ? `确认并开始下载 ${precisionLabel(precision)} · ${formatBytes(selectedVariant.total_bytes)}`
                : "确认并开始下载"
          }}
        </button>
        <p class="field-hint">
          只有点击确认按钮后才会发起网络请求；下载、校验与激活进度可在本页实时查看并随时取消。
        </p>
      </div>
    </section>

    <section class="model-section">
      <h3 class="section-title">离线导入</h3>
      <p class="field-hint">
        适用于无网络环境：通过系统文件选择框授权本地模型目录或 <code class="code-inline">.tar.bz2</code> 离线包，导入时使用上方选择的精度（{{ precisionLabel(precision) }}）。
      </p>
      <div class="offline-actions">
        <button
          class="btn"
          type="button"
          :disabled="busy"
          @click="importOffline('folder')"
        >
          {{ picking === "folder" ? "正在选择目录…" : "选择本地模型目录导入" }}
        </button>
        <button
          class="btn"
          type="button"
          :disabled="busy"
          @click="importOffline('archive')"
        >
          {{ picking === "archive" ? "正在选择离线包…" : "选择 .tar.bz2 离线包导入" }}
        </button>
      </div>
    </section>
  </article>
</template>
