<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useAppStore } from "@/stores/app";
import { useAiStore } from "@/stores/ai";
import { backendDisplayLabel } from "@/services/format";
import { summarizeError } from "@/services/errors";

const app = useAppStore();
const ai = useAiStore();
const checking = ref(false);

const runtime = computed(() => app.runtime);
const ready = computed(() => app.runtimeReady && !app.runtimeError);
const statusBadge = computed(() => {
  if (app.runtimeError) return { cls: "badge-warn", label: "上次检查结果" };
  return ready.value
    ? { cls: "badge-ok", label: "运行时就绪" }
    : { cls: "badge-danger", label: "运行时缺失" };
});
const hasRuntimeBanner = computed(() => !app.runtimeError && runtime.value !== null);
const sherpaMismatch = computed(
  () =>
    runtime.value !== null &&
    runtime.value.sherpa_version !== runtime.value.expected_sherpa_version,
);
const ortMismatch = computed(
  () =>
    runtime.value !== null &&
    runtime.value.ort_version !== runtime.value.expected_ort_version,
);
const runtimeErrorSummary = computed(() =>
  app.runtimeError ? summarizeError(app.runtimeError) : null,
);
const configErrorSummary = computed(() =>
  ai.configError ? summarizeError(ai.configError) : null,
);
const failingFiles = computed(() => {
  const files = runtime.value?.files ?? [];
  return files.filter((file) => !file.present || !file.hash_ok);
});

async function reloadConfig(): Promise<void> {
  if (ai.loadingConfig) return;
  await ai.loadConfig().catch(() => {});
}

async function checkRuntime(): Promise<void> {
  if (checking.value) return;
  checking.value = true;
  try {
    const result = await app.refreshRuntime();
    if (result === null && app.runtimeError) {
      app.pushToast(`运行时检查失败：${summarizeError(app.runtimeError).title}`, "error");
    }
  } finally {
    checking.value = false;
  }
}

function onThreadsChange(event: Event): void {
  const target = event.target as HTMLInputElement;
  const parsed = Number(target.value);
  if (Number.isFinite(parsed)) app.updatePreferences({ asrThreads: parsed });
  target.value = String(app.preferences.asrThreads);
}

async function onAutostartChange(event: Event): Promise<void> {
  const target = event.target as HTMLInputElement;
  await app.toggleAutostart(target.checked);
  target.checked = app.autostartEnabled;
}

onMounted(() => {
  void checkRuntime();
  void app.loadAutostart();
  if (!ai.configLoaded) {
    void ai.loadConfig().catch(() => {});
  }
});
</script>

<template>
  <section class="view diagnostics-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">运行诊断</h1>
        <p class="view-subtitle">
          检查本地运行时文件完整性、引擎版本与参数偏好；所有检查仅在本机执行。
        </p>
      </div>
      <div class="view-actions">
        <button class="btn btn-primary" type="button" :disabled="checking" @click="checkRuntime">
          {{ checking ? "正在检查…" : "重新检查运行时" }}
        </button>
      </div>
    </header>

    <div v-if="app.runtimeError" class="banner banner-danger" role="alert">
      <div>
        <strong>检查失败，当前状态未知</strong>
        <p>{{ runtimeErrorSummary?.title }}</p>
        <details v-if="runtimeErrorSummary?.detail" class="error-details">
          <summary>查看详情</summary>
          <span>{{ runtimeErrorSummary.detail }}</span>
        </details>
      </div>
      <button
        class="btn btn-danger btn-small"
        type="button"
        :disabled="checking"
        @click="checkRuntime"
      >
        {{ checking ? "正在检查…" : "重试检查" }}
      </button>
    </div>

    <div v-if="hasRuntimeBanner && runtime && !ready" class="banner banner-warn" role="status">
      <div>
        <strong>运行时不完整</strong>
        <p>
          {{
            failingFiles.length > 0
              ? `有 ${failingFiles.length} 个运行时文件缺失或校验失败`
              : "运行时未通过就绪检查"
          }}，语音识别引擎暂时无法加载。请按下方修复指引处理。
        </p>
      </div>
    </div>

    <div v-if="hasRuntimeBanner && runtime && ready" class="banner banner-ok" role="status">
      <div>
        <strong>运行时就绪</strong>
        <p>全部运行时文件存在且 SHA-256 校验通过，版本与预期一致。</p>
      </div>
    </div>

    <section v-if="runtime" class="panel">
      <header class="panel-header">
        <div>
          <h2 class="panel-title">
            {{ app.runtimeError ? "运行时文件检查（上次检查结果）" : "运行时文件检查" }}
          </h2>
          <p class="panel-subtitle">
            {{
              app.runtimeError
                ? "以下为上次成功检查的结果，当前运行库状态尚未确认。"
                : "关键 DLL 与 VAD 模型文件的存在性、SHA-256 校验和版本信息。"
            }}
          </p>
        </div>
        <span class="badge" :class="statusBadge.cls">
          {{ statusBadge.label }}
        </span>
      </header>
      <div class="panel-body">
        <div class="kv-grid">
          <div class="kv">
            <span class="kv-label">后端标识</span>
            <span class="kv-value">
              {{ backendDisplayLabel(runtime.backend) }}
            </span>
          </div>
          <div class="kv kv-wide">
            <span class="kv-label">运行时目录</span>
            <code class="code-inline">{{ runtime.runtime_dir }}</code>
          </div>
          <div class="kv">
            <span class="kv-label">sherpa-onnx 版本</span>
            <span class="kv-value num">
              预期 {{ runtime.expected_sherpa_version || "—" }} · 实际
              {{ runtime.sherpa_version || "未检测到" }}
              <span v-if="sherpaMismatch" class="badge badge-warn">版本不一致</span>
            </span>
          </div>
          <div class="kv">
            <span class="kv-label">ONNX Runtime 版本</span>
            <span class="kv-value num">
              预期 {{ runtime.expected_ort_version || "—" }} · 实际
              {{ runtime.ort_version || "未检测到" }}
              <span v-if="ortMismatch" class="badge badge-warn">版本不一致</span>
            </span>
          </div>
          <div v-if="runtime.error" class="kv kv-wide">
            <span class="kv-label">错误信息</span>
            <span class="kv-value kv-error">{{ runtime.error }}</span>
          </div>
        </div>

        <div v-if="runtime.files.length > 0" class="table-wrap">
          <table class="data-table">
            <thead>
              <tr>
                <th>文件</th>
                <th>存在性</th>
                <th>SHA-256 校验</th>
                <th>路径</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="file in runtime.files" :key="file.name">
                <td><code class="code-inline">{{ file.name }}</code></td>
                <td>
                  <span class="badge" :class="file.present ? 'badge-ok' : 'badge-danger'">
                    {{ file.present ? "存在" : "缺失" }}
                  </span>
                </td>
                <td>
                  <span v-if="!file.present" class="muted">—</span>
                  <span
                    v-else
                    class="badge"
                    :class="file.hash_ok ? 'badge-ok' : 'badge-danger'"
                  >
                    {{ file.hash_ok ? "校验通过" : "校验失败" }}
                  </span>
                </td>
                <td><code class="code-inline code-path">{{ file.path || "—" }}</code></td>
              </tr>
            </tbody>
          </table>
        </div>
        <div v-else class="state-inline">尚未报告运行时文件状态</div>
      </div>
    </section>
    <div v-else-if="!checking" class="panel empty-panel">
      <h2 class="empty-title">尚未获取到运行时信息</h2>
      <p class="empty-text">请点击“重新检查运行时”重试。</p>
      <button class="btn btn-primary" type="button" @click="checkRuntime">
        重新检查运行时
      </button>
    </div>

    <section v-if="(runtime && !ready) || app.runtimeError" class="panel repair-panel">
      <header class="panel-header">
        <h2 class="panel-title">修复指引</h2>
      </header>
      <div class="panel-body">
        <ol class="repair-steps">
          <li>重新运行安装包并选择「修复」，以恢复缺失或损坏的文件。</li>
          <li>
            确认运行时目录下存在
            <code class="code-inline">sherpa-onnx-c-api.dll</code>、
            <code class="code-inline">onnxruntime.dll</code>、
            <code class="code-inline">onnxruntime_providers_shared.dll</code>、
            <code class="code-inline">silero_vad.onnx</code>，且版本与哈希均匹配预期。
          </li>
          <li>若仍失败，请查看上方错误信息，或重新检查运行时。</li>
          <li>
            开发环境可在项目根目录运行 <code class="code-inline">prepare-runtime</code> 脚本，准备运行时文件。
          </li>
        </ol>
      </div>
    </section>

    <section class="panel">
      <header class="panel-header">
        <div>
          <h2 class="panel-title">参数偏好</h2>
          <p class="panel-subtitle">保存在本机，用于新的实时转写与模型下载时的默认选项。</p>
        </div>
      </header>
      <div class="panel-body prefs-grid">
        <fieldset class="choice-group">
          <legend>默认模型精度</legend>
          <label class="choice">
            <input
              type="radio"
              name="default-precision"
              value="int8"
              :checked="app.preferences.defaultPrecision === 'int8'"
              @change="app.updatePreferences({ defaultPrecision: 'int8' })"
            />
            <span>
              INT8（推荐）
              <span class="choice-meta">体积小、延迟低，适合实时 CPU 转写</span>
            </span>
          </label>
          <label class="choice">
            <input
              type="radio"
              name="default-precision"
              value="fp32"
              :checked="app.preferences.defaultPrecision === 'fp32'"
              @change="app.updatePreferences({ defaultPrecision: 'fp32' })"
            />
            <span>
              FP32
              <span class="choice-meta">精度更高、占用体积与内存更大</span>
            </span>
          </label>
        </fieldset>

        <div class="field">
          <label class="field-label" for="asr-threads">CPU 推理线程数</label>
          <input
            id="asr-threads"
            class="input input-narrow num"
            type="number"
            min="1"
            max="8"
            step="1"
            :value="app.preferences.asrThreads"
            @change="onThreadsChange"
          />
          <p class="field-hint">默认 4，可调范围 1~8；数值超出范围会自动收敛到 1~8。</p>
        </div>

        <label class="choice">
          <input
            type="checkbox"
            :checked="app.autostartEnabled"
            :disabled="app.autostartLoading"
            @change="onAutostartChange"
          />
          <span>
            开机静默启动
            <span class="choice-meta">
              登录 Windows 时仅在后台托盘启动，不弹出主窗口、不占用浏览器内存
            </span>
          </span>
        </label>
      </div>
    </section>

    <section class="panel">
      <header class="panel-header">
        <div>
          <h2 class="panel-title">AI 整理模型</h2>
          <p class="panel-subtitle">
            配置用于将历史转写稿整理为结构化 Markdown 笔记的大模型（支持全部主流云端与本地 Ollama）。
          </p>
        </div>
        <button class="btn btn-primary btn-small" type="button" @click="ai.openConfigModal()">
          模型配置
        </button>
      </header>
      <div class="panel-body">
        <div v-if="ai.configError" class="banner banner-danger" role="alert">
          <div>
            <span>无法读取 AI 模型配置</span>
            <details v-if="configErrorSummary?.detail" class="error-details">
              <summary>查看详情</summary>
              <span>{{ configErrorSummary.detail }}</span>
            </details>
          </div>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="ai.loadingConfig"
            @click="reloadConfig"
          >
            {{ ai.loadingConfig ? "正在读取…" : "重新读取" }}
          </button>
        </div>
        <div v-else class="kv-grid">
          <div class="kv">
            <span class="kv-label">当前默认模型</span>
            <span class="kv-value">
              <template v-if="ai.activeProfile">
                {{ ai.activeProfile.name }}（{{ ai.activeProfile.model }}）
              </template>
              <template v-else>
                <span class="muted">尚未配置，可点击右上角按钮选择厂商预设</span>
              </template>
            </span>
          </div>
          <div class="kv">
            <span class="kv-label">已保存配置数</span>
            <span class="kv-value num">{{ ai.config.profiles.length }} 个</span>
          </div>
        </div>
      </div>
    </section>

    <section class="panel privacy-panel">
      <header class="panel-header">
        <h2 class="panel-title">本地隐私边界说明</h2>
      </header>
      <div class="panel-body">
        <ul class="privacy-list">
          <li>
            系统播放音频的采集、语音活动检测（VAD）、语音识别（ASR）与转写持久化全部在本机完成。
          </li>
          <li>仅保存识别文字与必要元数据，不保留原始音频；检测到本机 NVIDIA CUDA GPU 时自动启用 GPU 加速，否则回退 CPU。</li>
          <li>
            音频与转写文字默认不上传到任何服务器；仅在你主动下载模型、点击「生成 AI 笔记」、导入视频后自动 AI 整理或生成 AI 配图时，才会按你配置的接口访问对应模型服务与独立配图服务（使用本地 Ollama 或 Magpie 时相应流程全程离线）。
          </li>
          <li>导出仅写入你通过系统文件选择框授权的目标路径。</li>
        </ul>
      </div>
    </section>
  </section>
</template>
