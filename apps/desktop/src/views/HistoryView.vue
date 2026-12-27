<script setup lang="ts">
import { computed, onMounted, ref } from "vue";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import { useSessionStore } from "@/stores/session";
import { toAppError } from "@/services/errors";
import {
  cutReasonLabel,
  formatDateTime,
  formatTimestamp,
  precisionLabel,
  sessionStatusBadgeClass,
  sessionStatusLabel,
} from "@/services/format";
import type { ExportFormat, SegmentRow, SessionRow } from "@/types/protocol";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import ConfirmOverwriteDialog from "@/components/ConfirmOverwriteDialog.vue";
import EditConflictDialog from "@/components/EditConflictDialog.vue";
import RevisionDrawer from "@/components/RevisionDrawer.vue";

const app = useAppStore();
const history = useHistoryStore();
const session = useSessionStore();

const EXPORT_FORMATS: ReadonlyArray<{ format: ExportFormat; label: string }> = [
  { format: "markdown", label: "Markdown" },
  { format: "txt", label: "TXT" },
  { format: "json", label: "JSON" },
  { format: "srt", label: "SRT" },
];

const editingId = ref<string | null>(null);
const editText = ref("");
const editError = ref<string | null>(null);
const switchingRev = ref<number | null>(null);
const deleteTarget = ref<SessionRow | null>(null);
const deleteBusy = ref(false);
const exportingFormat = ref<ExportFormat | null>(null);

const revisionSegment = computed<SegmentRow | null>(() => {
  const id = history.revisionsSegmentId;
  if (!id) return null;
  return history.segments.find((segment) => segment.segment_id === id) ?? null;
});

onMounted(() => {
  void history.loadSessions(true);
});

function retryDetail(): void {
  const id = history.selectedSessionId;
  if (id) void history.selectSession(id);
}

function startEdit(segment: SegmentRow): void {
  editingId.value = segment.segment_id;
  editText.value = segment.text;
  editError.value = null;
  history.clearActionError();
}

function cancelEdit(): void {
  editingId.value = null;
  editText.value = "";
  editError.value = null;
}

async function saveEdit(segment: SegmentRow): Promise<void> {
  const text = editText.value.trim();
  if (!text) {
    editError.value = "字幕内容不能为空";
    return;
  }
  editError.value = null;
  try {
    const outcome = await history.editSegment(segment, text);
    if (outcome.outcome === "updated") {
      cancelEdit();
      app.pushToast("段落已保存", "success");
    }
  } catch (e) {
    editError.value = toAppError(e).message;
    app.pushToast(`保存失败：${editError.value}`, "error");
  }
}

async function saveFromLatest(): Promise<void> {
  try {
    const outcome = await history.saveEditFromLatest();
    if (outcome && outcome.outcome === "updated") {
      cancelEdit();
      app.pushToast("已基于最新版本保存", "success");
    }
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function adoptLatest(): void {
  const draft = history.editDraft;
  history.adoptLatestEdit();
  if (draft && editingId.value === draft.segment.segment_id) cancelEdit();
  app.pushToast("已采用最新版本，草稿已丢弃", "info");
}

function dismissConflict(): void {
  history.dismissEditConflict();
}

async function exportFormat(format: ExportFormat): Promise<void> {
  const id = history.selectedSessionId;
  if (!id) return;
  exportingFormat.value = format;
  try {
    await session.exportSession(id, format, {
      title: history.snapshotSession?.title ?? null,
      expectedLastSeq: history.detailLastSeq.toString(),
    });
  } catch (e) {
    app.pushToast(`导出失败：${toAppError(e).message}`, "error");
  } finally {
    exportingFormat.value = null;
  }
}

function openRevisions(segment: SegmentRow): void {
  switchingRev.value = null;
  void history.openRevisions(segment);
}

function closeRevisions(): void {
  switchingRev.value = null;
  history.closeRevisions();
}

async function selectRevision(rev: number): Promise<void> {
  const segment = revisionSegment.value;
  if (!segment || switchingRev.value !== null) return;
  switchingRev.value = rev;
  try {
    const outcome = await history.selectRevision(segment.segment_id, rev);
    if (outcome && outcome.outcome === "updated") {
      app.pushToast(`已切换到修订 #${outcome.segment.selected_rev}`, "success");
      const updated = history.segments.find((s) => s.segment_id === segment.segment_id);
      if (updated) void history.openRevisions(updated);
    }
  } finally {
    switchingRev.value = null;
  }
}

function askDelete(entry: SessionRow): void {
  deleteTarget.value = entry;
}

function cancelDelete(): void {
  if (!deleteBusy.value) deleteTarget.value = null;
}

async function confirmDelete(): Promise<void> {
  const target = deleteTarget.value;
  if (!target) return;
  deleteBusy.value = true;
  const expected =
    history.selectedSessionId === target.id ? history.detailLastSeq.toString() : null;
  try {
    await history.deleteSession(target.id, expected);
    deleteTarget.value = null;
  } catch {
    // 错误已由 store 写入 actionError 并弹出 Toast
  } finally {
    deleteBusy.value = false;
  }
}
</script>

<template>
  <section class="view history-view">
    <header class="view-header">
      <div>
        <h1 class="view-title">历史记录</h1>
        <p class="view-subtitle">
          浏览已保存的转写会话，分页加载完整字幕，编辑段落、对比修订并导出。
        </p>
      </div>
      <div class="view-actions">
        <button
          class="btn btn-ghost"
          type="button"
          :disabled="history.loadingList"
          @click="history.loadSessions(true)"
        >
          {{ history.loadingList ? "正在刷新…" : "刷新会话列表" }}
        </button>
      </div>
    </header>

    <div class="history-layout">
      <aside class="panel session-list-panel" aria-label="历史会话列表">
        <header class="panel-header">
          <h2 class="panel-title">历史会话</h2>
          <span class="badge badge-neutral num">{{ history.sessions.length }} 条已加载</span>
        </header>
        <div class="session-list-body">
          <div v-if="history.listError" class="banner banner-danger" role="alert">
            <span>{{ history.listError.message }} [{{ history.listError.code }}]</span>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              @click="history.loadSessions(history.sessions.length === 0)"
            >
              重试
            </button>
          </div>

          <div
            v-if="history.loadingList && history.sessions.length === 0"
            class="state-inline"
          >
            正在加载会话列表…
          </div>
          <div
            v-else-if="!history.loadingList && history.sessions.length === 0"
            class="empty-inline"
          >
            暂无历史会话。完成一次实时转写后，会话会出现在这里。
          </div>
          <ul v-else class="session-list">
            <li v-for="entry in history.sessions" :key="entry.id">
              <button
                type="button"
                class="session-card"
                :class="{ selected: entry.id === history.selectedSessionId }"
                :aria-pressed="entry.id === history.selectedSessionId"
                @click="history.selectSession(entry.id)"
              >
                <span class="session-card-title">{{ entry.title || "未命名会话" }}</span>
                <span class="session-card-meta num">{{ formatDateTime(entry.started_utc) }}</span>
                <span class="session-card-badges">
                  <span :class="sessionStatusBadgeClass(entry.status)">
                    {{ sessionStatusLabel(entry.status) }}
                  </span>
                  <span class="badge badge-neutral">{{ precisionLabel(entry.precision) }}</span>
                </span>
                <span class="session-card-stats num">
                  {{ entry.segment_count }} 段 · 缺口 {{ entry.gap_count }}
                </span>
              </button>
            </li>
          </ul>

          <button
            v-if="history.listCursor"
            class="btn btn-ghost btn-block"
            type="button"
            :disabled="history.loadingList"
            @click="history.loadMoreSessions()"
          >
            {{ history.loadingList ? "正在加载更多…" : "加载更多会话" }}
          </button>
        </div>
      </aside>

      <section class="history-detail" aria-label="会话正文">
        <div v-if="!history.selectedSessionId" class="panel empty-panel">
          <h2 class="empty-title">选择一个历史会话</h2>
          <p class="empty-text">
            从左侧列表选择会话，查看已确认字幕、修订历史与导出选项。
          </p>
        </div>

        <div v-else-if="history.loadingDetail" class="panel state-panel">正在加载会话内容…</div>

        <div
          v-else-if="history.detailError && !history.snapshotSession"
          class="panel empty-panel"
        >
          <h2 class="empty-title">会话加载失败</h2>
          <p class="empty-text">
            {{ history.detailError.message }} [{{ history.detailError.code }}]
          </p>
          <button class="btn btn-primary" type="button" @click="retryDetail">重试</button>
        </div>

        <template v-else-if="history.snapshotSession">
          <section class="panel detail-header-card">
            <div class="detail-heading">
              <h2 class="detail-title">
                {{ history.snapshotSession.title || "未命名会话" }}
              </h2>
              <div class="badge-row">
                <span :class="sessionStatusBadgeClass(history.snapshotSession.status)">
                  {{ sessionStatusLabel(history.snapshotSession.status) }}
                </span>
                <span class="badge badge-neutral">
                  {{ precisionLabel(history.snapshotSession.precision) }}
                </span>
                <span class="badge badge-neutral">
                  {{
                    history.snapshotSession.backend === "cpu"
                      ? "CPU · 仅存文字"
                      : "Mock · 仅存文字"
                  }}
                </span>
                <span class="badge badge-neutral num">
                  {{ history.snapshotSession.segment_count }} 段 · 缺口
                  {{ history.snapshotSession.gap_count }}
                </span>
              </div>
              <p class="detail-meta num">
                开始于 {{ formatDateTime(history.snapshotSession.started_utc) }}
                <template v-if="history.snapshotSession.ended_utc">
                  · 结束于 {{ formatDateTime(history.snapshotSession.ended_utc) }}
                </template>
                · 模型 {{ history.snapshotSession.model_id }}
              </p>
            </div>
            <div class="detail-actions">
              <div class="export-group" role="group" aria-label="导出会话">
                <button
                  v-for="item in EXPORT_FORMATS"
                  :key="item.format"
                  class="btn btn-ghost btn-small"
                  type="button"
                  :disabled="exportingFormat !== null"
                  @click="exportFormat(item.format)"
                >
                  {{ exportingFormat === item.format ? "导出中…" : `导出 ${item.label}` }}
                </button>
              </div>
              <button
                class="btn btn-danger btn-small"
                type="button"
                :disabled="history.deleting"
                @click="askDelete(history.snapshotSession)"
              >
                删除会话
              </button>
            </div>
          </section>

          <div v-if="history.actionError" class="banner banner-danger" role="alert">
            <span>{{ history.actionError.message }} [{{ history.actionError.code }}]</span>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              @click="history.clearActionError()"
            >
              关闭
            </button>
          </div>
          <div v-if="history.detailError" class="banner banner-danger" role="alert">
            <span>{{ history.detailError.message }} [{{ history.detailError.code }}]</span>
            <button class="btn btn-ghost btn-small" type="button" @click="retryDetail">
              重新加载
            </button>
          </div>

          <section class="panel caption-panel">
            <header class="caption-toolbar">
              <div class="toolbar-left">
                <h3 class="caption-heading">已确认段落</h3>
                <span class="badge badge-neutral num">
                  {{ history.segments.length }} 段已加载
                </span>
              </div>
              <button
                v-if="history.segmentCursor"
                class="btn btn-ghost btn-small"
                type="button"
                :disabled="history.loadingOlderSegments"
                @click="history.loadOlderSegments()"
              >
                {{ history.loadingOlderSegments ? "正在加载更早段落…" : "加载更早段落" }}
              </button>
            </header>

            <div v-if="history.segments.length === 0" class="state-inline">
              该会话暂无已确认段落
            </div>
            <ol v-else class="segment-list">
              <li
                v-for="segment in history.segments"
                :key="segment.segment_id"
                class="segment-row"
                :class="{ editing: editingId === segment.segment_id }"
              >
                <template v-if="editingId === segment.segment_id">
                  <div class="segment-row-head">
                    <span class="segment-time num">
                      [{{ formatTimestamp(segment.start_ms) }}]
                    </span>
                    <span class="badge badge-neutral num">
                      基于修订 #{{ segment.selected_rev }}
                    </span>
                  </div>
                  <textarea
                    v-model="editText"
                    class="textarea segment-editor"
                    rows="3"
                    aria-label="编辑字幕段落"
                  ></textarea>
                  <p v-if="editError" class="field-hint field-hint-error">{{ editError }}</p>
                  <div class="segment-actions">
                    <button
                      class="btn btn-ghost btn-small"
                      type="button"
                      :disabled="history.editSaving"
                      @click="cancelEdit"
                    >
                      取消
                    </button>
                    <button
                      class="btn btn-primary btn-small"
                      type="button"
                      :disabled="history.editSaving"
                      @click="saveEdit(segment)"
                    >
                      {{ history.editSaving ? "正在保存…" : "保存修改" }}
                    </button>
                  </div>
                </template>
                <template v-else>
                  <div class="segment-row-head">
                    <span class="segment-time num">
                      [{{ formatTimestamp(segment.start_ms) }}]
                    </span>
                    <span class="badge badge-neutral num">
                      修订 {{ segment.revision_count }}
                    </span>
                    <span v-if="segment.estimated" class="badge badge-warn">估算</span>
                    <span v-if="segment.cut_reason !== 'silence'" class="segment-cut">
                      {{ cutReasonLabel(segment.cut_reason) }}
                    </span>
                  </div>
                  <p class="segment-text">{{ segment.text }}</p>
                  <div class="segment-actions">
                    <button
                      class="btn btn-ghost btn-small"
                      type="button"
                      :disabled="history.editSaving"
                      @click="startEdit(segment)"
                    >
                      编辑
                    </button>
                    <button
                      class="btn btn-ghost btn-small"
                      type="button"
                      @click="openRevisions(segment)"
                    >
                      修订历史（{{ segment.revision_count }}）
                    </button>
                  </div>
                </template>
              </li>
            </ol>
          </section>
        </template>
      </section>
    </div>

    <ConfirmOverwriteDialog />
    <EditConflictDialog
      :draft="history.editDraft"
      :saving="history.editSaving"
      @save-from-latest="saveFromLatest"
      @adopt-latest="adoptLatest"
      @dismiss="dismissConflict"
    />
    <ConfirmDialog
      v-if="deleteTarget"
      title="删除会话"
      :message="`确定删除会话「${deleteTarget.title || '未命名会话'}」及其全部字幕与修订记录？此操作不可恢复。`"
      confirm-label="删除会话"
      danger
      :busy="deleteBusy"
      @confirm="confirmDelete"
      @cancel="cancelDelete"
    />
    <template v-if="revisionSegment">
      <RevisionDrawer
        :segment="revisionSegment"
        :revisions="history.revisions"
        :loading="history.revisionsLoading"
        :error="history.revisionsError"
        :switching-rev="switchingRev"
        @close="closeRevisions"
        @select="selectRevision"
      />
    </template>
  </section>
</template>
