<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useAppStore } from "@/stores/app";
import { useModelsStore } from "@/stores/models";
import { formatBytes } from "@/services/format";
import ModelCard from "@/components/ModelCard.vue";
import { summarizeError } from "@/services/errors";

const app = useAppStore();
const models = useModelsStore();
const refreshing = ref(false);
const errorSummary = computed(() =>
  models.error ? summarizeError(models.error) : null,
);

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
      <div>
        <span>{{ errorSummary?.title ?? models.error.message }}</span>
        <details v-if="errorSummary?.detail" class="error-details">
          <summary>查看详情</summary>
          <span>{{ errorSummary.detail }}</span>
        </details>
      </div>
      <button class="btn btn-ghost btn-small" type="button" @click="models.clearError()">
        关闭
      </button>
    </div>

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
