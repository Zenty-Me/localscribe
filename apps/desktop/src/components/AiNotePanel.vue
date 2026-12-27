<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { AI_TEMPLATE_OPTIONS, useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import { renderMarkdown } from "@/services/markdown";
import { formatDateTime, formatTimestamp } from "@/services/format";
import { toAppError } from "@/services/errors";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import type { AiNoteTemplate, SessionNoteRow } from "@/types/protocol";

const props = defineProps<{
  sessionId: string;
  sessionTitle: string;
  segmentCount: number;
  splitMode?: boolean;
}>();

const emit = defineEmits<{
  (e: "jump-timestamp", ms: number): void;
  (e: "sync-title", title: string): void;
  (e: "toggle-split"): void;
}>();

const ai = useAiStore();
const app = useAppStore();

const selectedTemplate = ref<AiNoteTemplate>(ai.config.default_template ?? "auto");
const selectedProfileId = ref<string>(ai.activeProfile?.id ?? "");
const customInstruction = ref("");
const showInstruction = ref(false);

const noteViewMode = ref<"smart" | "source">("smart");
const sourceDraft = ref("");
const sourceDirty = ref(false);
const deleteNoteConfirm = ref<SessionNoteRow | null>(null);
const termsExpanded = ref(true);

const notes = computed(() => ai.notesForSession(props.sessionId));
const currentNote = computed<SessionNoteRow | null>(() => {
  const list = notes.value;
  if (list.length === 0) return null;
  return list.find((n) => n.note_id === ai.selectedNoteId) ?? list[0];
});

const isGeneratingHere = computed(
  () => ai.generating && ai.generatingSessionId === props.sessionId,
);

const rendered = computed(() => {
  const src = isGeneratingHere.value
    ? ai.streamingMarkdown.replace(/```localscribe-meta[\s\S]*$/i, "").trimEnd()
    : currentNote.value?.markdown ?? "";
  return renderMarkdown(src);
});

const structured = computed(() => currentNote.value?.structured ?? null);
const doneTaskCount = computed(
  () => structured.value?.action_items.filter((item) => item.done).length ?? 0,
);

watch(
  () => ai.activeProfile?.id,
  (id) => {
    if (id && !selectedProfileId.value) selectedProfileId.value = id;
  },
  { immediate: true },
);

watch(
  () => currentNote.value?.note_id,
  () => {
    sourceDraft.value = currentNote.value?.markdown ?? "";
    sourceDirty.value = false;
    noteViewMode.value = "smart";
  },
  { immediate: true },
);

watch(
  () => currentNote.value?.markdown,
  (md) => {
    if (!sourceDirty.value) {
      sourceDraft.value = md ?? "";
    }
  },
);

function templateLabel(t: AiNoteTemplate): string {
  return AI_TEMPLATE_OPTIONS.find((o) => o.value === t)?.label ?? t;
}

async function startGenerate(): Promise<void> {
  if (props.segmentCount === 0) {
    app.pushToast("当前会话暂无转写字幕，无法整理", "info");
    return;
  }
  await ai.generateNote({
    sessionId: props.sessionId,
    profileId: selectedProfileId.value || ai.activeProfile?.id || null,
    template: selectedTemplate.value,
    customInstruction: customInstruction.value,
    onCompleted: (note) => {
      if (props.sessionTitle === "未命名会话" && note.title) {
        emit("sync-title", note.title);
      }
    },
  });
}

async function copyMarkdown(): Promise<void> {
  const md = currentNote.value?.markdown;
  if (!md) return;
  try {
    await navigator.clipboard.writeText(md);
    app.pushToast("已复制纯净 Markdown 笔记（可直接粘贴至 Notion / Obsidian / 飞书）", "success");
  } catch {
    app.pushToast("复制失败，请切换到源码视图手动复制", "error");
  }
}

async function saveSourceEdits(): Promise<void> {
  const note = currentNote.value;
  if (!note) return;
  const trimmed = sourceDraft.value.trim();
  if (!trimmed) {
    app.pushToast("笔记内容不能为空", "error");
    return;
  }
  try {
    await ai.updateNote(note, { markdown: sourceDraft.value });
    sourceDirty.value = false;
    noteViewMode.value = "smart";
    app.pushToast("Markdown 笔记修改已保存", "success");
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function discardSourceEdits(): void {
  sourceDraft.value = currentNote.value?.markdown ?? "";
  sourceDirty.value = false;
  noteViewMode.value = "smart";
}

function onMarkdownClick(event: MouseEvent): void {
  const target = event.target as HTMLElement | null;
  if (!target) return;
  const tsBtn = target.closest<HTMLElement>("[data-ts-ms]");
  if (tsBtn) {
    const ms = Number.parseInt(tsBtn.dataset.tsMs ?? "", 10);
    if (!Number.isNaN(ms)) {
      emit("jump-timestamp", ms);
    }
  }
}

async function onMarkdownChange(event: Event): Promise<void> {
  const target = event.target as HTMLInputElement | null;
  if (!target || !target.matches("[data-task-index]") || !currentNote.value) return;
  const idx = Number.parseInt(target.dataset.taskIndex ?? "", 10);
  if (Number.isNaN(idx)) return;
  try {
    await ai.toggleTaskInNote(currentNote.value, idx);
  } catch (e) {
    app.pushToast(`更新待办状态失败：${toAppError(e).message}`, "error");
  }
}

async function toggleStructuredAction(index: number): Promise<void> {
  if (!currentNote.value) return;
  try {
    await ai.toggleTaskInNote(currentNote.value, index);
  } catch (e) {
    app.pushToast(`更新待办状态失败：${toAppError(e).message}`, "error");
  }
}

function scrollToHeading(id: string): void {
  const el = document.getElementById(id);
  el?.scrollIntoView({ behavior: "smooth", block: "start" });
}

async function confirmDeleteNote(): Promise<void> {
  const target = deleteNoteConfirm.value;
  if (!target) return;
  try {
    await ai.deleteNote(target);
    deleteNoteConfirm.value = null;
  } catch (e) {
    app.pushToast(`删除笔记失败：${toAppError(e).message}`, "error");
  }
}
</script>

<template>
  <section class="panel ai-note-panel" aria-label="AI 结构化笔记">
    <header class="ai-generator-bar">
      <div class="ai-gen-controls">
        <div class="ai-control-group">
          <label class="ai-mini-label" for="ai-tpl-select">整理模板</label>
          <select
            id="ai-tpl-select"
            v-model="selectedTemplate"
            class="select select-compact"
            :disabled="isGeneratingHere"
          >
            <option
              v-for="opt in AI_TEMPLATE_OPTIONS"
              :key="opt.value"
              :value="opt.value"
            >
              {{ opt.label }}
            </option>
          </select>
        </div>

        <div class="ai-control-group">
          <label class="ai-mini-label" for="ai-model-select">AI 模型</label>
          <select
            v-if="ai.config.profiles.length > 0"
            id="ai-model-select"
            v-model="selectedProfileId"
            class="select select-compact"
            :disabled="isGeneratingHere"
          >
            <option
              v-for="p in ai.config.profiles"
              :key="p.id"
              :value="p.id"
            >
              {{ p.name }}（{{ p.model }}）
            </option>
          </select>
          <button
            v-else
            class="btn btn-ghost btn-small"
            type="button"
            @click="ai.openConfigModal()"
          >
            未配置，点此设置模型
          </button>
        </div>

        <button
          class="btn btn-ghost btn-small"
          type="button"
          :disabled="isGeneratingHere"
          @click="showInstruction = !showInstruction"
        >
          {{ showInstruction ? "收起补充要求" : "+ 补充要求" }}
        </button>

        <button
          class="btn btn-ghost btn-small"
          type="button"
          @click="ai.openConfigModal()"
        >
          配置 AI 模型
        </button>
      </div>

      <div class="ai-gen-primary">
        <button
          class="btn btn-ghost btn-small"
          type="button"
          :title="props.splitMode ? '切回单栏 AI 笔记' : '左原文 + 右 AI 笔记对照'"
          @click="emit('toggle-split')"
        >
          {{ props.splitMode ? "退出分栏对照" : "分栏对照" }}
        </button>
        <button
          v-if="isGeneratingHere"
          class="btn btn-danger btn-small"
          type="button"
          @click="ai.cancelGeneration()"
        >
          停止生成
        </button>
        <button
          v-else
          class="btn btn-tinted btn-small"
          type="button"
          :disabled="props.segmentCount === 0 || ai.generating"
          @click="startGenerate"
        >
          <svg
            class="icon-svg"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            <path d="M12 3l2.2 5.8L20 11l-5.8 2.2L12 19l-2.2-5.8L4 11l5.8-2.2L12 3z" />
          </svg>
          {{ notes.length > 0 ? "重新整理新版本" : "生成 Markdown 笔记" }}
        </button>
      </div>
    </header>

    <div v-if="showInstruction" class="ai-instruction-row">
      <input
        v-model="customInstruction"
        class="input"
        type="text"
        placeholder="可选补充要求，例如：重点提炼命令行与报错排查、用表格对比优缺点、保留英文技术术语…"
        :disabled="isGeneratingHere"
      />
    </div>

    <div v-if="ai.generateError && !isGeneratingHere" class="banner banner-danger ai-banner" role="alert">
      <span>{{ ai.generateError.message }}</span>
      <button class="btn btn-ghost btn-small" type="button" @click="ai.openConfigModal()">
        检查 AI 配置
      </button>
    </div>

    <!-- Streaming live output -->
    <div v-if="isGeneratingHere" class="ai-streaming-area">
      <div class="ai-streaming-status">
        <span class="status-dot dot-live" aria-hidden="true"></span>
        <span>{{ ai.progressMessage || "AI 正在流式整理结构化笔记…" }}</span>
      </div>
      <div
        v-if="ai.streamingMarkdown"
        class="md-body ai-streaming-body"
        v-html="rendered.html"
      ></div>
    </div>

    <!-- Loading existing notes -->
    <div v-else-if="ai.loadingNotes && notes.length === 0" class="state-inline">
      正在读取该会话的 AI 笔记…
    </div>

    <!-- Empty state -->
    <div v-else-if="!currentNote" class="ai-empty-state">
      <h3 class="empty-title">把口语转写稿整理成一篇结构化 Markdown 笔记</h3>
      <p class="empty-text">
        支持 DeepSeek、OpenAI、Claude、Gemini、通义千问、Kimi、智谱 GLM、豆包、OpenRouter、本地 Ollama 等全部主流模型。
        自动提炼核心摘要、章节大纲、术语速查、可勾选行动项，并保留可点击直跳原文的
        <code class="code-inline">[mm:ss]</code> 时间戳。
      </p>
      <div class="ai-empty-actions">
        <button
          v-if="!ai.hasConfiguredProvider"
          class="btn btn-primary"
          type="button"
          @click="ai.openConfigModal()"
        >
          先配置 AI 模型（30 秒完成）
        </button>
        <button
          v-else
          class="btn btn-primary"
          type="button"
          :disabled="props.segmentCount === 0"
          @click="startGenerate"
        >
          立即生成 AI 结构化笔记
        </button>
      </div>
    </div>

    <!-- Loaded note: Markdown + Intelligent UI -->
    <div v-else class="ai-note-content">
      <div class="ai-note-toolbar">
        <div class="ai-version-group">
          <select
            v-if="notes.length > 1"
            class="select select-compact"
            :value="currentNote.note_id"
            aria-label="切换 AI 笔记版本"
            @change="ai.selectedNoteId = ($event.target as HTMLSelectElement).value"
          >
            <option
              v-for="(item, idx) in notes"
              :key="item.note_id"
              :value="item.note_id"
            >
              版本 {{ notes.length - idx }} · {{ templateLabel(item.template) }} · {{ item.model }} ·
              {{ formatDateTime(item.updated_utc) }}
            </option>
          </select>
          <span v-else class="badge badge-neutral">
            {{ templateLabel(currentNote.template) }} · {{ currentNote.model }}
          </span>
          <span class="ai-note-time num">更新于 {{ formatDateTime(currentNote.updated_utc) }}</span>
        </div>

        <div class="ai-note-actions">
          <div class="segmented" role="group" aria-label="笔记视图模式">
            <button
              type="button"
              class="segmented-item"
              :class="{ active: noteViewMode === 'smart' }"
              :aria-pressed="noteViewMode === 'smart'"
              @click="noteViewMode = 'smart'"
            >
              智能视图
            </button>
            <button
              type="button"
              class="segmented-item"
              :class="{ active: noteViewMode === 'source' }"
              :aria-pressed="noteViewMode === 'source'"
              @click="noteViewMode = 'source'"
            >
              Markdown 源码
            </button>
          </div>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            title="将此 AI 笔记标题同步为当前会话标题"
            @click="emit('sync-title', currentNote.title)"
          >
            同步标题
          </button>
          <button
            class="btn btn-primary btn-small"
            type="button"
            @click="copyMarkdown"
          >
            复制 Markdown
          </button>
          <button
            class="btn btn-ghost btn-small"
            type="button"
            :disabled="ai.exportingNote"
            @click="ai.exportNote(currentNote)"
          >
            {{ ai.exportingNote ? "导出中…" : "导出 .md" }}
          </button>
          <button
            class="btn btn-danger btn-small"
            type="button"
            @click="deleteNoteConfirm = currentNote"
          >
            删除笔记
          </button>
        </div>
      </div>

      <!-- Intelligent UI Cards + Rendered Markdown -->
      <template v-if="noteViewMode === 'smart'">
        <div class="intel-dashboard">
          <div v-if="structured?.scene || (structured?.tags?.length ?? 0) > 0" class="intel-tag-bar">
            <span v-if="structured?.scene" class="badge badge-teal">{{ structured.scene }}</span>
            <span v-for="tag in structured?.tags ?? []" :key="tag" class="intel-tag">
              #{{ tag }}
            </span>
          </div>

          <div v-if="currentNote.summary" class="intel-tldr">
            <span class="intel-card-label">核心摘要 · TL;DR</span>
            <p class="intel-tldr-text">{{ currentNote.summary }}</p>
          </div>

          <div
            v-if="(structured?.highlights?.length ?? 0) > 0 || (structured?.action_items?.length ?? 0) > 0"
            class="intel-cards-grid"
          >
            <div v-if="(structured?.highlights?.length ?? 0) > 0" class="intel-card">
              <div class="intel-card-head">
                <span class="intel-card-label">关键要点</span>
                <span class="badge badge-neutral num">{{ structured!.highlights.length }}</span>
              </div>
              <ul class="intel-bullets">
                <li v-for="(hl, idx) in structured!.highlights" :key="idx">{{ hl }}</li>
              </ul>
            </div>

            <div v-if="(structured?.action_items?.length ?? 0) > 0" class="intel-card">
              <div class="intel-card-head">
                <span class="intel-card-label">行动项与待办</span>
                <span class="badge badge-teal num">
                  {{ doneTaskCount }} / {{ structured!.action_items.length }}
                </span>
              </div>
              <ul class="intel-tasks">
                <li
                  v-for="(item, idx) in structured!.action_items"
                  :key="idx"
                  class="intel-task-row"
                  :class="{ done: item.done }"
                >
                  <label class="intel-task-label">
                    <input
                      type="checkbox"
                      :checked="item.done"
                      @change="toggleStructuredAction(idx)"
                    />
                    <span>{{ item.text }}</span>
                  </label>
                  <button
                    v-if="item.timestamp_ms !== null && item.timestamp_ms !== undefined"
                    type="button"
                    class="md-ts-pill num"
                    @click="emit('jump-timestamp', item.timestamp_ms)"
                  >
                    {{ formatTimestamp(item.timestamp_ms) }}
                  </button>
                </li>
              </ul>
            </div>
          </div>

          <div v-if="(structured?.terms?.length ?? 0) > 0" class="intel-card intel-terms-card">
            <div class="intel-card-head">
              <span class="intel-card-label">
                关键术语速查（{{ structured!.terms.length }}）
              </span>
              <button
                class="btn btn-ghost btn-small"
                type="button"
                @click="termsExpanded = !termsExpanded"
              >
                {{ termsExpanded ? "收起" : "展开" }}
              </button>
            </div>
            <dl v-if="termsExpanded" class="intel-terms-grid">
              <div v-for="(t, idx) in structured!.terms" :key="idx" class="intel-term-item">
                <dt>{{ t.term }}</dt>
                <dd>{{ t.definition }}</dd>
              </div>
            </dl>
          </div>

          <nav
            v-if="rendered.outline.length >= 2"
            class="intel-outline"
            aria-label="笔记章节大纲"
          >
            <span class="intel-outline-label">目录</span>
            <button
              v-for="h in rendered.outline"
              :key="h.id"
              type="button"
              class="outline-pill"
              :class="{ sub: h.level === 3 }"
              @click="scrollToHeading(h.id)"
            >
              {{ h.text }}
            </button>
          </nav>
        </div>

        <article
          class="md-body"
          @click="onMarkdownClick"
          @change="onMarkdownChange"
          v-html="rendered.html"
        ></article>

        <footer class="ai-disclaimer">
          <span>内容由 AI 基于转写文本整理生成，可能存在遗漏或偏差；点击正文中的时间戳可快速定位原文核对。</span>
          <span class="num">{{ currentNote.model }}</span>
        </footer>
      </template>

      <!-- Editable Markdown Source Mode -->
      <div v-else class="ai-source-editor">
        <textarea
          v-model="sourceDraft"
          class="textarea ai-source-textarea"
          rows="22"
          aria-label="编辑 Markdown 笔记源码"
          @input="sourceDirty = true"
        ></textarea>
        <div class="ai-source-foot">
          <span class="field-hint">
            {{ sourceDirty ? "有未保存的修改" : "支持标准 GFM Markdown 及 [mm:ss] 跳转时间戳" }}
          </span>
          <div class="ai-source-actions">
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :disabled="ai.savingNote"
              @click="discardSourceEdits"
            >
              取消
            </button>
            <button
              class="btn btn-primary btn-small"
              type="button"
              :disabled="ai.savingNote || !sourceDirty"
              @click="saveSourceEdits"
            >
              {{ ai.savingNote ? "保存中…" : "保存修改" }}
            </button>
          </div>
        </div>
      </div>
    </div>

    <ConfirmDialog
      v-if="deleteNoteConfirm"
      title="删除 AI 笔记"
      :message="`确定删除 AI 笔记「${deleteNoteConfirm.title}」？原转写字幕不会受影响。`"
      confirm-label="删除笔记"
      danger
      @confirm="confirmDeleteNote"
      @cancel="deleteNoteConfirm = null"
    />
    <ConfirmDialog
      v-if="ai.pendingNoteOverwrite"
      title="目标文件已存在"
      :message="`文件 ${ai.pendingNoteOverwrite.path} 已存在，是否覆盖写入？`"
      confirm-label="覆盖导出"
      danger
      :busy="ai.exportingNote"
      @confirm="ai.confirmNoteOverwrite()"
      @cancel="ai.cancelNoteOverwrite()"
    />
  </section>
</template>
