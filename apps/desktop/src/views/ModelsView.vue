<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useAppStore } from "@/stores/app";
import { isBusyModelPhase, useModelsStore } from "@/stores/models";
import { toAppError } from "@/services/errors";
import {
  formatBytes,
  formatProgressPercent,
  modelPhaseLabel,
  precisionLabel,
} from "@/services/format";
import ModelCard from "@/components/ModelCard.vue";

const app = useAppStore();
const models = useModelsStore();
const refreshing = ref(false);

const job = computed(() => models.latestJob);
const jobIndeterminate = computed(
  () =>
    job.value !== null &&
    isBusyModelPhase(job.value.phase) &&
    (job.value.total === null || job.value.total <= 0),
);
const jobPercent = computed(() => {
  const current = job.value;
  if (!current) return 0;
  if (current.phase === "completed") return 100;
  return formatProgressPercent(current.bytes, current.total);
});

const int8Size = computed(() => {
  for (const model of models.models) {
    const variant = model.variants.find((v) => v.precision === "int8");
    if (variant) return formatBytes(variant.total_bytes);
  }
  return "237 MB";
});

async function refresh(): Promise<void> {
  if (refreshing.value) return;
  refreshing.value = true;
  try {
    await models.refreshModels();
  } catch {
    // models.error 已记录并在页面顶部展示
  } finally {
    refreshing.value = false;
  }
}

async function cancelJob(): Promise<void> {
  try {
    await models.cancel();
  } catch (e) {
    app.pushToast(`取消模型任务失败：${toAppError(e).message}`, "error");
  }
}

onMounted(() => {
  void refresh();
});
</script>

<template>
  <section class="view models-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">模型管理</h1>
        <p class="view-subtitle">
          管理本地语音识别模型（Qwen3-ASR 0.6B、SenseVoice、Paraformer 等）：查看版本与变体、在线下载、离线导入及精度切换。
        </p>
      </div>
      <div class="view-actions">
        <button class="btn btn-ghost" type="button" :disabled="refreshing" @click="refresh">
          {{ refreshing ? "正在刷新…" : "刷新模型列表" }}
        </button>
      </div>
    </header>

    <div v-if="app.firstRun" class="banner banner-info" role="status">
      <div>
        <strong>首次使用引导</strong>
        <p>
          尚未安装任何语音识别模型。请先在线下载或离线导入语音模型（推荐 GPU 用户选择 Qwen3-ASR 0.6B，CPU 用户选择 SenseVoice / Paraformer INT8，约 {{ int8Size }}）；安装完成后即可切回实时转写。
        </p>
      </div>
    </div>

    <div v-if="!app.runtimeReady" class="banner banner-warn" role="status">
      <div>
        <strong>运行时尚未就绪</strong>
        <p>模型安装后需要就绪的运行库才能加载识别引擎，请先检查并修复运行时。</p>
      </div>
      <button
        class="btn btn-ghost btn-small"
        type="button"
        @click="app.setView('diagnostics')"
      >
        前往运行诊断
      </button>
    </div>

    <div v-if="models.error" class="banner banner-danger" role="alert">
      <span>{{ models.error.message }} [{{ models.error.code }}]</span>
      <button class="btn btn-ghost btn-small" type="button" @click="models.clearError()">
        关闭
      </button>
    </div>

    <section v-if="job" class="panel job-panel" aria-label="模型任务进度">
      <header class="job-header">
        <div>
          <h2 class="job-title">模型任务：{{ modelPhaseLabel(job.phase) }}</h2>
          <p class="job-meta num">
            {{ job.model_id }} · {{ precisionLabel(job.precision) }} · 任务 {{ job.job_id }}
          </p>
        </div>
        <button
          v-if="isBusyModelPhase(job.phase)"
          class="btn btn-danger btn-small"
          type="button"
          :disabled="models.cancellingJobId !== null"
          @click="cancelJob"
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
            :style="{ width: jobIndeterminate ? undefined : `${jobPercent}%` }"
          ></div>
        </div>
        <div class="progress-meta">
          <span v-if="job.file">
            当前文件：<code class="code-inline">{{ job.file }}</code>
          </span>
          <span v-else-if="job.message">{{ job.message }}</span>
          <span v-else>等待任务回报…</span>
          <span class="num">
            {{ formatBytes(job.bytes) }} /
            {{ job.total !== null ? formatBytes(job.total) : "未知" }}（{{
              jobIndeterminate ? "进行中" : `${jobPercent}%`
            }}）
          </span>
        </div>
        <p v-if="job.phase === 'failed' && job.error" class="banner banner-danger" role="alert">
          任务失败：{{ job.error }}
        </p>
        <p v-else-if="job.phase === 'completed'" class="field-hint">
          模型已安装并激活，可前往「实时转写」开始使用。
        </p>
        <p v-else-if="job.phase === 'cancelled'" class="field-hint">
          任务已取消，未完成的临时文件不会被激活。
        </p>
      </div>
    </section>

    <div v-if="models.models.length > 0" class="model-list">
      <ModelCard v-for="model in models.models" :key="model.id" :model="model" />
    </div>
    <div v-else class="panel empty-panel">
      <h2 class="empty-title">尚未获取到模型配置信息</h2>
      <p class="empty-text">请刷新模型列表；若仍为空，请检查安装包内的模型清单是否完整。</p>
      <button class="btn btn-primary" type="button" :disabled="refreshing" @click="refresh">
        {{ refreshing ? "正在刷新…" : "重新加载模型列表" }}
      </button>
    </div>
  </section>
</template>
