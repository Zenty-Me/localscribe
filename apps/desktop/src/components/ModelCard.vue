<script setup lang="ts">
import { computed, ref } from "vue";
import { isBusyModelPhase, useModelsStore } from "@/stores/models";
import { useAppStore } from "@/stores/app";
import { makeAppError, summarizeError, toAppError } from "@/services/errors";
import {
  formatBytes,
  formatProgressPercent,
  modelPhaseLabel,
  precisionLabel,
} from "@/services/format";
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
const initialPrecision = computed<Precision>(() => {
  const preferred = app.preferredPrecision;
  return props.model.variants.some((v) => v.precision === preferred)
    ? preferred
    : (recommended.value?.precision ?? preferred);
});
const precision = ref<Precision>(initialPrecision.value);
const selectedVariant = computed<ModelPrecisionInfo | null>(
  () => props.model.variants.find((v) => v.precision === precision.value) ?? null,
);

const onlineSource = ref<"hf_mirror" | "official" | "custom_https">("hf_mirror");
const customUrl = ref("");
const customUrlValid = computed(() => /^https:\/\/[^\s/]+/i.test(customUrl.value.trim()));
const sourceValid = computed(() => onlineSource.value !== "custom_https" || customUrlValid.value);

const picking = ref<"folder" | "archive" | null>(null);
const downloadFailure = ref<string | null>(null);
const downloadFailureDetail = ref<string | null>(null);
const busy = computed(() => models.installing || models.submitting || picking.value !== null);
const canDownload = computed(() => !busy.value && sourceValid.value && selectedVariant.value !== null);

const activationLocked = computed(() => models.activatingKey !== null);

const modelJob = computed(() => {
  for (let i = models.jobs.length - 1; i >= 0; i -= 1) {
    const job = models.jobs[i];
    if (job.model_id === props.model.id) return job;
  }
  return null;
});
const jobIndeterminate = computed(
  () =>
    modelJob.value !== null &&
    isBusyModelPhase(modelJob.value.phase) &&
    (modelJob.value.total === null || modelJob.value.total <= 0),
);
const jobPercent = computed(() => {
  const current = modelJob.value;
  if (!current) return 0;
  if (current.phase === "completed") return 100;
  return formatProgressPercent(current.bytes, current.total);
});

const modelJobSummary = computed(() =>
  modelJob.value?.error
    ? summarizeError(makeAppError("internal", "models", modelJob.value.error))
    : null,
);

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
  downloadFailure.value = null;
  downloadFailureDetail.value = null;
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
    const summary = summarizeError(toAppError(e));
    downloadFailure.value =
      summary.kind === "network" ? "下载超时，请重试或切换下载来源" : summary.title;
    downloadFailureDetail.value = summary.detail;
    app.pushToast(`模型下载失败：${downloadFailure.value}`, "error");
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
    const summary = summarizeError(toAppError(e));
    app.pushToast(`离线导入失败：${summary.title}`, "error");
  } finally {
    picking.value = null;
  }
}

async function activate(variant: ModelPrecisionInfo): Promise<void> {
  if (activationLocked.value) return;
  try {
    await models.activate(props.model.id, props.model.version, variant.precision);
  } catch (e) {
    app.pushToast(`切换模型失败：${summarizeError(toAppError(e)).title}`, "error");
  }
}

async function cancelModelJob(): Promise<void> {
  const current = modelJob.value;
  if (!current) return;
  try {
    await models.cancel(current.job_id);
  } catch (e) {
    app.pushToast(`取消模型任务失败：${summarizeError(toAppError(e)).title}`, "error");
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

    <section
      v-if="modelJob"
      class="job-panel model-job-inline"
      aria-label="模型任务进度"
    >
      <header class="job-header">
        <div>
          <h2 class="job-title">模型任务：{{ modelPhaseLabel(modelJob.phase) }}</h2>
          <p class="job-meta num">
            {{ modelJob.model_id }} · {{ precisionLabel(modelJob.precision) }} · 任务 {{ modelJob.job_id }}
          </p>
        </div>
        <button
          v-if="isBusyModelPhase(modelJob.phase)"
          class="btn btn-danger btn-small"
          type="button"
          :disabled="models.cancellingJobId !== null"
          @click="cancelModelJob"
        >
          {{ models.cancellingJobId !== null ? "正在取消…" : "取消任务" }}
        </button>
      </header>
      <div class="progress-block">
        <div
          class="progress-track"
          role="progressbar"
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="jobIndeterminate ? undefined : jobPercent"
        >
          <div
            class="progress-fill"
            :class="{ indeterminate: jobIndeterminate }"
            :style="{
              transform: jobIndeterminate ? undefined : `scaleX(${(jobPercent / 100).toFixed(4)})`,
            }"
          ></div>
        </div>
        <div class="progress-meta">
          <span v-if="modelJob.file">
            当前文件：<code class="code-inline">{{ modelJob.file }}</code>
          </span>
          <span v-else-if="modelJob.message">{{ modelJob.message }}</span>
          <span v-else>等待任务回报…</span>
          <span class="num">
            {{ formatBytes(modelJob.bytes) }} /
            {{ modelJob.total !== null ? formatBytes(modelJob.total) : "未知" }}（{{
              jobIndeterminate ? "进行中" : `${jobPercent}%`
            }}）
          </span>
        </div>
        <div
          v-if="modelJob.phase === 'failed' && modelJob.error"
          class="banner banner-danger"
          role="alert"
        >
          <span>
            任务失败：{{
              modelJobSummary?.kind === "network"
                ? "下载超时，请重试或切换下载来源"
                : (modelJobSummary?.title ?? modelJob.error)
            }}
          </span>
          <details v-if="modelJobSummary?.detail" class="error-details">
            <summary>查看详情</summary>
            <span>{{ modelJobSummary.detail }}</span>
          </details>
          <div class="offline-actions">
            <button class="btn btn-ghost btn-small" type="button" :disabled="busy" @click="startDownload">
              重试下载
            </button>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="busy"
              @click="importOffline('folder')"
            >
              从本机导入
            </button>
          </div>
        </div>
        <p v-else-if="modelJob.phase === 'completed'" class="field-hint">
          模型已安装并激活，可前往「实时转写」开始使用。
        </p>
        <p v-else-if="modelJob.phase === 'cancelled'" class="field-hint">
          任务已取消，未完成的临时文件不会被激活。
        </p>
      </div>
    </section>

    <section class="model-section">
      <h3 class="section-title">可用版本</h3>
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
            :disabled="activationLocked"
            @click="activate(variant)"
          >
            {{
              activatingPrecision === variant.precision
                ? "正在切换…"
                : `切换到 ${precisionLabel(variant.precision)}`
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
      <div v-if="downloadFailure" class="banner banner-danger" role="alert">
        <span>{{ downloadFailure }}</span>
        <details v-if="downloadFailureDetail" class="error-details">
          <summary>查看详情</summary>
          <span>{{ downloadFailureDetail }}</span>
        </details>
        <div class="offline-actions">
          <button class="btn btn-ghost btn-small" type="button" @click="startDownload">
            重试下载
          </button>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="busy"
            @click="importOffline('folder')"
          >
            从本机导入
          </button>
        </div>
      </div>
    </section>

    <details class="model-section model-offline-details">
      <summary class="section-title">离线导入</summary>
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
    </details>
  </article>
</template>
