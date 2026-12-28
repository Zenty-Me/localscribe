<script lang="ts">
type MermaidApi = typeof import("mermaid")["default"];

let mermaidLoadPromise: Promise<MermaidApi> | null = null;

function loadMermaid(): Promise<MermaidApi> {
  if (!mermaidLoadPromise) {
    mermaidLoadPromise = import("mermaid")
      .then(({ default: mermaid }) => {
        const dark =
          typeof window !== "undefined" &&
          typeof window.matchMedia === "function" &&
          window.matchMedia("(prefers-color-scheme: dark)").matches;
        mermaid.initialize({
          startOnLoad: false,
          theme: dark ? "dark" : "default",
          securityLevel: "strict",
          fontFamily:
            '-apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Microsoft YaHei UI", sans-serif',
        });
        return mermaid;
      })
      .catch((error: unknown) => {
        mermaidLoadPromise = null;
        throw error;
      });
  }
  return mermaidLoadPromise;
}
</script>

<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { registerOverlayEscape } from "@/services/overlayEscape";
import AppIcon from "@/components/AppIcon.vue";
import { AI_TEMPLATE_OPTIONS, useAiStore } from "@/stores/ai";
import { useAppStore } from "@/stores/app";
import {
  extractMarkdownTasks,
  matchActionItemsToMarkdownTasks,
  parseStrictTimestampMs,
  reconcileActionItemsForSourceSave,
  renderMarkdown,
} from "@/services/markdown";
import { trapFocus } from "@/services/focusTrap";
import { formatDateTime, formatTimestamp } from "@/services/format";
import { summarizeError, toAppError } from "@/services/errors";
import { preferredScrollBehavior } from "@/services/motion";
import ConfirmDialog from "@/components/ConfirmDialog.vue";
import type { AiNoteTemplate, SessionNoteRow } from "@/types/protocol";

const props = defineProps<{
  sessionId: string;
  sessionTitle: string;
  segmentCount: number;
  hasVideoSource?: boolean;
  autoStartTrigger?: number;
}>();

const emit = defineEmits<{
  (e: "jump-timestamp", ms: number): void;
  (e: "sync-title", title: string): void;
  (e: "refresh-sessions"): void;
}>();

const ai = useAiStore();
const app = useAppStore();

const selectedTemplate = ref<AiNoteTemplate>(ai.config.default_template ?? "auto");
const selectedProfileId = ref<string>("");
const customInstruction = ref("");
const showRegenerateDrawer = ref(false);
const showInsertDrawer = ref(false);
const showComposerOptions = ref(false);
const extraPrompt = ref("");
const extraFrameTs = ref("");

const includeKeyframes = ref(ai.visualOptions.include_keyframes);
const includeMermaid = ref(ai.visualOptions.include_mermaid);
const includeAiImages = ref(ai.visualOptions.include_ai_images);

const noteViewMode = ref<"smart" | "source">("smart");
const deleteNoteConfirm = ref<SessionNoteRow | null>(null);
const showMoreMenu = ref(false);
const moreMenuEl = ref<HTMLElement | null>(null);
const moreButtonEl = ref<HTMLButtonElement | null>(null);
const panelEl = ref<HTMLElement | null>(null);
const reuseSessionCookies = ref(true);
const insertError = ref<ReturnType<typeof toAppError> | null>(null);
const sessionCookie = computed<string | null>(
  () => ai.sessionCookiesBySessionId[props.sessionId] ?? null,
);
const sessionCookieLabel = computed<string>(() => {
  const map: Record<string, string> = {
    edge: "Microsoft Edge",
    chrome: "Google Chrome",
    firefox: "Firefox",
  };
  return map[sessionCookie.value ?? ""] ?? sessionCookie.value ?? "";
});
type IntelSection = "highlights" | "tasks" | "terms" | "outline";
const openIntelSection = ref<IntelSection | null>(null);
const articleEl = ref<HTMLElement | null>(null);
const overviewTasksEl = ref<HTMLElement | null>(null);
const lightboxImage = ref<{ src: string; alt: string } | null>(null);
const lightboxPanelEl = ref<HTMLElement | null>(null);
const lightboxCloseEl = ref<HTMLButtonElement | null>(null);
let lightboxTriggerEl: HTMLElement | null = null;

let unregisterOverlay: (() => void) | null = null;
watch(
  () =>
    Boolean(
      deleteNoteConfirm.value ||
        lightboxImage.value ||
        showMoreMenu.value ||
        showRegenerateDrawer.value,
    ),
  (open) => {
    if (open && unregisterOverlay === null) {
      unregisterOverlay = registerOverlayEscape(() => {
        if (lightboxImage.value) {
          lightboxImage.value = null;
          return true;
        }
        if (deleteNoteConfirm.value) {
          deleteNoteConfirm.value = null;
          return true;
        }
        if (showMoreMenu.value) {
          closeMoreMenu(true);
          return true;
        }
        if (showRegenerateDrawer.value) {
          closeRegenerateDrawer(true);
          return true;
        }
        return false;
      });
    } else if (!open && unregisterOverlay !== null) {
      unregisterOverlay();
      unregisterOverlay = null;
    }
  },
  { immediate: true },
);

function onDocumentPointerDown(event: PointerEvent): void {
  if (!showMoreMenu.value) return;
  const target = event.target as Node | null;
  if (target && moreMenuEl.value?.contains(target)) return;
  closeMoreMenu(false);
}

onMounted(() => {
  document.addEventListener("pointerdown", onDocumentPointerDown);
});
onUnmounted(() => {
  document.removeEventListener("pointerdown", onDocumentPointerDown);
});

watch(lightboxImage, async (open) => {
  if (open) {
    await nextTick();
    lightboxCloseEl.value?.focus();
  } else {
    const trigger = lightboxTriggerEl;
    lightboxTriggerEl = null;
    if (trigger && trigger.isConnected) trigger.focus();
  }
});

function onLightboxTab(event: KeyboardEvent): void {
  trapFocus(event, lightboxPanelEl.value);
}

onUnmounted(() => {
  unregisterOverlay?.();
});

function setMermaidState(el: HTMLElement, state: "loading" | "ready" | "error"): void {
  const card = el.closest<HTMLElement>(".md-mermaid-card");
  if (!card) return;
  card.dataset.state = state;
  const status = card.querySelector<HTMLElement>("[data-mermaid-status]");
  const error = card.querySelector<HTMLElement>("[data-mermaid-error]");
  const exportBtn = card.querySelector<HTMLButtonElement>("[data-mermaid-export]");
  if (status) status.hidden = state !== "loading";
  if (error) error.hidden = state !== "error";
  if (exportBtn) exportBtn.disabled = state !== "ready";
}

async function renderMermaidDiagrams(): Promise<void> {
  if (noteViewMode.value !== "smart" || isGeneratingHere.value) return;
  await nextTick();
  const root = articleEl.value;
  if (!root) return;
  const canvases = root.querySelectorAll<HTMLElement>(".md-mermaid-canvas[data-mermaid-code]");
  if (canvases.length === 0) return;
  for (let idx = 0; idx < canvases.length; idx += 1) {
    const el = canvases[idx];
    if (el.dataset.rendered === "1" || el.dataset.rendered === "err") continue;
    try {
      const rawCode = decodeURIComponent(el.dataset.mermaidCode ?? "").trim();
      if (!rawCode) throw new Error("empty mermaid source");
      setMermaidState(el, "loading");
      const renderId = `mmd-${Date.now()}-${idx}`;
      const mermaid = await loadMermaid();
      const { svg } = await mermaid.render(renderId, rawCode);
      const tpl = document.createElement("template");
      tpl.innerHTML = svg;
      const svgEl = tpl.content.querySelector("svg");
      if (svgEl) {
        const parts = (svgEl.getAttribute("viewBox") ?? "").trim().split(/[\s,]+/).map(Number);
        if (parts.length === 4 && parts.every((n) => Number.isFinite(n)) && parts[2] > 0 && parts[3] > 0) {
          svgEl.setAttribute("width", String(parts[2]));
          svgEl.setAttribute("height", String(parts[3]));
        }
        svgEl.removeAttribute("max-width");
        el.innerHTML = svgEl.outerHTML;
      } else {
        el.innerHTML = svg;
      }
      el.dataset.rendered = "1";
      setMermaidState(el, "ready");
    } catch {
      // Keep clean code fallback if LLM produced slightly malformed syntax.
      el.dataset.rendered = "err";
      setMermaidState(el, "error");
    }
  }
}

const notes = computed(() => ai.notesForSession(props.sessionId));
const currentNote = computed<SessionNoteRow | null>(() => {
  const list = notes.value;
  if (list.length === 0) return null;
  return list.find((n) => n.note_id === ai.selectedNoteId) ?? list[0];
});

const sourceDraft = computed<string>({
  get: () => {
    const note = currentNote.value;
    if (!note) return "";
    return ai.draftForNote(note.note_id)?.markdown ?? note.markdown;
  },
  set: (markdown: string) => {
    const note = currentNote.value;
    if (note) ai.setNoteDraft(note.note_id, markdown);
  },
});
const sourceDirty = computed(
  () => Boolean(currentNote.value && ai.hasUnsavedDraft(currentNote.value.note_id)),
);

function cleanWarning(message: string): string {
  return message.replace(/^⚠️\s*/u, "");
}

const isGeneratingHere = computed(
  () => ai.generating && ai.generatingSessionId === props.sessionId,
);
const notesError = computed(() => ai.notesErrorBySession[props.sessionId] ?? null);
const loadingNotesHere = computed(() => Boolean(ai.loadingNotesBySession[props.sessionId]));
const notesLoadedHere = computed(() =>
  Object.prototype.hasOwnProperty.call(ai.notesBySession, props.sessionId),
);
const notesEmptyConfirmed = computed(
  () =>
    notesLoadedHere.value &&
    !loadingNotesHere.value &&
    !notesError.value &&
    notes.value.length === 0,
);
const notesErrorSummary = computed(() =>
  notesError.value ? summarizeError(notesError.value) : null,
);
const visibleGenerateError = computed(() =>
  ai.generateError && ai.generateErrorSessionId === props.sessionId && !isGeneratingHere.value
    ? ai.generateError
    : null,
);
const generateErrorSummary = computed(() =>
  visibleGenerateError.value ? summarizeError(visibleGenerateError.value) : null,
);
const imageGenProtocolLabel = computed(() => {
  const protocol = ai.config.image_gen?.protocol;
  if (protocol === "magpie_cli") return "Magpie";
  if (protocol === "openai_compatible") return "OpenAI 兼容";
  if (protocol === "gemini") return "Gemini";
  return "";
});
const insertErrorSummary = computed(() => {
  const err = insertError.value;
  if (!err) return null;
  const summary = summarizeError(err);
  const isMagpie = ai.config.image_gen?.protocol === "magpie_cli";
  if (isMagpie && /magpie|refused|econnrefused|启动|端口|本地服务/i.test(summary.detail)) {
    return {
      title: "未能连接 Magpie，请打开 Magpie 后重试",
      detail: summary.detail,
      kind: summary.kind,
    };
  }
  return summary;
});
const deleteNoteMessage = computed(() => {
  const note = deleteNoteConfirm.value;
  if (!note) return "";
  return `确定删除此版本 AI 笔记「${note.title}」？模板：${templateLabel(note.template)}；模型：${note.model}；生成时间：${formatDateTime(note.created_utc)}。原文和其他版本会保留。`;
});
const isCapturingThisNote = computed(
  () => Boolean(currentNote.value && ai.capturingAssetTask?.noteId === currentNote.value.note_id),
);
const taskCheckLockReason = computed<string | null>(() => {
  if (sourceDirty.value) return "有未保存的源码修改，请先保存或取消后再勾选待办";
  if (isCapturingThisNote.value) return "正在为当前笔记补图，完成后可勾选待办";
  return null;
});
const taskCheckboxDisabled = computed(
  () => ai.savingNote || taskCheckLockReason.value !== null,
);
const actionTaskMapping = computed<Array<number | null>>(() => {
  const note = currentNote.value;
  if (!note?.structured) return [];
  return matchActionItemsToMarkdownTasks(
    note.structured.action_items,
    extractMarkdownTasks(note.markdown),
  );
});

const frameCapturing = computed(
  () => isCapturingThisNote.value && ai.capturingAssetTask?.kind === "frame",
);
const imageCapturing = computed(
  () => isCapturingThisNote.value && ai.capturingAssetTask?.kind === "image",
);
const frameTsError = computed<string | null>(() => {
  if (!extraFrameTs.value.trim()) return null;
  return parseStrictTimestampMs(extraFrameTs.value) === null
    ? "格式应为 mm:ss 或 hh:mm:ss，例如 01:23"
    : null;
});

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
const hasHighlights = computed(() => (structured.value?.highlights?.length ?? 0) > 0);
const hasTasks = computed(() => (structured.value?.action_items?.length ?? 0) > 0);
const hasTerms = computed(() => (structured.value?.terms?.length ?? 0) > 0);
const hasOutline = computed(() => rendered.value.outline.length >= 2);
const composerVisualSummary = computed(() => {
  const parts: string[] = [];
  if (props.hasVideoSource && includeKeyframes.value) parts.push("视频关键帧");
  if (includeMermaid.value) parts.push("流程图");
  if (includeAiImages.value) parts.push("AI 配图");
  return parts.length > 0
    ? `已开启视觉增强：${parts.join("、")}`
    : "未开启视觉增强，仅整理文字";
});

function toggleIntelSection(section: IntelSection): void {
  openIntelSection.value = openIntelSection.value === section ? null : section;
}
const activeProfileDisplay = computed(() => {
  const chosen =
    (selectedProfileId.value &&
      ai.config.profiles.find((p) => p.id === selectedProfileId.value)) ||
    ai.activeProfile;
  return chosen ? `${chosen.name}（${chosen.model}）` : "未配置 AI 整理模型";
});

watch(
  () => ai.config.profiles.map((p) => p.id),
  (ids) => {
    if (selectedProfileId.value && !ids.includes(selectedProfileId.value)) {
      selectedProfileId.value = ai.activeProfile?.id ?? "";
    }
  },
);

watch(
  () => currentNote.value?.note_id,
  () => {
    const noteId = currentNote.value?.note_id ?? null;
    noteViewMode.value = ai.hasUnsavedDraft(noteId) ? "source" : "smart";
    showRegenerateDrawer.value = false;
    showInsertDrawer.value = false;
    extraFrameTs.value = "";
    extraPrompt.value = "";
    openIntelSection.value = null;
    showMoreMenu.value = false;
  },
  { immediate: true },
);

watch(noteViewMode, (mode) => {
  if (mode === "source") {
    showInsertDrawer.value = false;
    showRegenerateDrawer.value = false;
  }
});

watch(
  () => props.autoStartTrigger,
  (val, prev) => {
    if (val && val !== prev && !ai.generating) {
      void startGenerate();
    }
  },
);

watch(
  () => [
    rendered.value.html,
    noteViewMode.value,
    isGeneratingHere.value,
    ai.savingNote,
    sourceDirty.value,
    isCapturingThisNote.value,
  ],
  async () => {
    await nextTick();
    syncTaskCheckboxDisabled();
    void renderMermaidDiagrams();
  },
);

watch(
  () => [
    structured.value?.action_items?.map((item) => `${item.done}`).join(",") ?? "",
    actionTaskMapping.value.map((index) => index ?? "none").join(","),
  ],
  async () => {
    await nextTick();
    syncTaskCheckboxDisabled();
  },
);

watch(
  () => ai.config.image_gen?.enabled,
  (enabled) => {
    ai.syncImageGenDefault(Boolean(enabled));
    includeAiImages.value = ai.visualOptions.include_ai_images;
  },
  { immediate: true },
);

function onAiImagesToggle(event: Event): void {
  const checked = (event.target as HTMLInputElement).checked;
  includeAiImages.value = checked;
  ai.setVisualOptions({ include_ai_images: checked });
}

function ensureNotesLoaded(): void {
  if (notesLoadedHere.value || loadingNotesHere.value || notesError.value) return;
  void ai.loadNotes(props.sessionId).catch(() => {});
}

onMounted(() => {
  articleEl.value?.querySelectorAll<HTMLImageElement>("img.md-img").forEach((img) => {
    if (img.complete && img.naturalWidth > 0) markImageLoaded(img);
  });
  void renderMermaidDiagrams();
  syncTaskCheckboxDisabled();
  ensureNotesLoaded();
});

watch(
  () => props.sessionId,
  () => {
    reuseSessionCookies.value = true;
    showMoreMenu.value = false;
    ensureNotesLoaded();
  },
);

function templateLabel(t: AiNoteTemplate): string {
  return AI_TEMPLATE_OPTIONS.find((o) => o.value === t)?.label ?? t;
}

async function startGenerate(): Promise<void> {
  if (props.segmentCount === 0) {
    app.pushToast("当前记录暂无转写文字，无法整理", "info");
    return;
  }
  if (ai.generating) {
    if (!isGeneratingHere.value) {
      app.pushToast("另一份笔记正在整理中，请完成后再开始", "warning");
    }
    return;
  }
  const isRegenerate = Boolean(currentNote.value);
  if (!isRegenerate && !notesEmptyConfirmed.value) return;
  if (!ai.configLoaded) {
    try {
      await ai.loadConfig();
    } catch (e) {
      app.pushToast(summarizeError(toAppError(e)).title, "error");
      return;
    }
  }
  showRegenerateDrawer.value = false;
  await ai.generateNote({
    sessionId: props.sessionId,
    profileId:
      isRegenerate && selectedProfileId.value
        ? selectedProfileId.value
        : ai.activeProfile?.id ?? null,
    template: selectedTemplate.value,
    customInstruction: customInstruction.value,
    cookiesBrowser:
      sessionCookie.value && reuseSessionCookies.value ? sessionCookie.value : null,
    visuals: {
      include_keyframes: includeKeyframes.value && Boolean(props.hasVideoSource),
      include_mermaid: includeMermaid.value,
      include_ai_images: includeAiImages.value,
      max_keyframes: 4,
      max_ai_images: 2,
    },
    onCompleted: () => {
      emit("refresh-sessions");
    },
  });
}

function switchToSmart(): void {
  noteViewMode.value = "smart";
}

function switchToSource(): void {
  if (isCapturingThisNote.value) {
    app.pushToast("正在为当前笔记补图，请稍后再切换到源码", "warning");
    return;
  }
  noteViewMode.value = "source";
}

function openImageGenConfig(): void {
  ai.openConfigModal("image");
}

async function retryLoadNotes(): Promise<void> {
  try {
    await ai.loadNotes(props.sessionId);
  } catch {
    // The store keeps the per-session error for this banner.
  }
}

async function insertExtraFrame(): Promise<void> {
  if (ai.capturingAssetTask || ai.savingNote) return;
  const note = currentNote.value;
  if (!note) return;
  insertError.value = null;
  if (sourceDirty.value) {
    app.pushToast("有未保存的源码修改，请先保存或取消后再补图", "warning");
    return;
  }
  const ms = parseStrictTimestampMs(extraFrameTs.value);
  if (ms === null) {
    app.pushToast("请输入有效时间戳，例如 01:23", "error");
    return;
  }
  try {
    await ai.captureFrameAndAppend(note, ms, `视频画面 [${extraFrameTs.value.trim()}]`);
    extraFrameTs.value = "";
    showInsertDrawer.value = false;
  } catch (e) {
    insertError.value = toAppError(e);
  }
}

async function insertExtraAiImage(): Promise<void> {
  if (ai.capturingAssetTask || ai.savingNote) return;
  if (!ai.hasImageGen) return;
  const note = currentNote.value;
  if (!note || !extraPrompt.value.trim()) return;
  insertError.value = null;
  if (sourceDirty.value) {
    app.pushToast("有未保存的源码修改，请先保存或取消后再补图", "warning");
    return;
  }
  try {
    await ai.generateImageAndAppend(note, extraPrompt.value.trim(), "AI 概念配图");
    extraPrompt.value = "";
    showInsertDrawer.value = false;
  } catch (e) {
    insertError.value = toAppError(e);
  }
}

async function saveSourceEdits(): Promise<void> {
  if (isCapturingThisNote.value) {
    app.pushToast("正在为当前笔记补图，请稍后再保存源码", "warning");
    return;
  }
  const note = currentNote.value;
  if (!note) return;
  const trimmed = sourceDraft.value.trim();
  if (!trimmed) {
    app.pushToast("笔记内容不能为空", "error");
    return;
  }
  const submittedNoteId = note.note_id;
  const submitted = sourceDraft.value;
  const taskItems = reconcileActionItemsForSourceSave(
    note.markdown,
    submitted,
    note.structured?.action_items ?? [],
  );
  const nextStructured = note.structured
    ? { ...note.structured, action_items: taskItems }
    : taskItems.length > 0
      ? { scene: null, tags: [], highlights: [], action_items: taskItems, terms: [] }
      : note.structured;
  try {
    await ai.updateNote(note, { markdown: submitted, structured: nextStructured });
    const latestDraft = ai.draftForNote(submittedNoteId);
    if (latestDraft && latestDraft.markdown !== submitted) {
      app.pushToast("保存期间内容有新的修改，请再次保存", "warning");
      return;
    }
    ai.clearNoteDraft(submittedNoteId);
    if (currentNote.value?.note_id === submittedNoteId) {
      noteViewMode.value = "smart";
      app.pushToast("笔记修改已保存", "success");
    }
  } catch (e) {
    app.pushToast(`保存失败：${toAppError(e).message}`, "error");
  }
}

function syncTaskCheckboxDisabled(): void {
  const disabled = taskCheckboxDisabled.value;
  articleEl.value
    ?.querySelectorAll<HTMLInputElement>('input.md-task-check[data-task-index]')
    .forEach((checkbox) => {
      checkbox.disabled = disabled;
    });
  const items = structured.value?.action_items ?? [];
  overviewTasksEl.value
    ?.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')
    .forEach((checkbox, index) => {
      const done = Boolean(items[index]?.done);
      if (checkbox.checked !== done) checkbox.checked = done;
      checkbox.disabled =
        disabled || actionTaskMapping.value[index] === null || actionTaskMapping.value[index] === undefined;
    });
}

function closeMoreMenu(restoreFocus: boolean): void {
  if (!showMoreMenu.value) return;
  showMoreMenu.value = false;
  if (restoreFocus) {
    void nextTick(() => {
      const el = moreButtonEl.value;
      if (el && el.isConnected && !el.disabled) el.focus();
    });
  }
}

function closeRegenerateDrawer(restoreFocus: boolean): void {
  if (!showRegenerateDrawer.value) return;
  showRegenerateDrawer.value = false;
  if (restoreFocus) {
    void nextTick(() => {
      const el = moreButtonEl.value;
      if (el && el.isConnected && !el.disabled) {
        el.focus();
      } else {
        panelEl.value?.focus();
      }
    });
  }
}

function openRegenerateFromMenu(): void {
  showMoreMenu.value = false;
  showInsertDrawer.value = false;
  showRegenerateDrawer.value = !showRegenerateDrawer.value;
}

function openDeleteFromMenu(): void {
  showMoreMenu.value = false;
  deleteNoteConfirm.value = currentNote.value;
}

watch(deleteNoteConfirm, (open, previous) => {
  if (!previous || open) return;
  void nextTick(() => {
    const el = moreButtonEl.value;
    if (el && el.isConnected && !el.disabled) {
      el.focus();
    } else {
      panelEl.value?.focus();
    }
  });
});

function discardSourceEdits(): void {
  if (currentNote.value) ai.clearNoteDraft(currentNote.value.note_id);
  noteViewMode.value = "smart";
}

function markImageLoaded(img: HTMLImageElement): void {
  const media = img.closest<HTMLElement>(".md-figure-media");
  if (!media) return;
  media.classList.remove("is-loading", "is-error");
  media.classList.add("is-loaded");
  const failed = media.querySelector<HTMLElement>(".md-img-failed");
  if (failed) failed.hidden = true;
  const trigger = media.querySelector<HTMLElement>(".md-img-trigger");
  if (trigger && img.src) trigger.dataset.zoomSrc = img.src;
}

function markImageFailed(img: HTMLImageElement): void {
  const media = img.closest<HTMLElement>(".md-figure-media");
  if (!media) return;
  media.classList.remove("is-loading", "is-loaded");
  media.classList.add("is-error");
  const failed = media.querySelector<HTMLElement>(".md-img-failed");
  if (failed) failed.hidden = false;
}

function retryMarkdownImage(button: HTMLElement): void {
  const media = button.closest<HTMLElement>(".md-figure-media");
  const img = media?.querySelector<HTMLImageElement>("img.md-img");
  if (!media || !img) return;
  media.classList.remove("is-error", "is-loaded");
  media.classList.add("is-loading");
  const failed = media.querySelector<HTMLElement>(".md-img-failed");
  if (failed) failed.hidden = true;
  const original = img.dataset.originalSrc ?? img.getAttribute("src") ?? "";
  img.removeAttribute("src");
  img.src = original;
}

function onMarkdownLoad(event: Event): void {
  const target = event.target;
  if (target instanceof HTMLImageElement && target.classList.contains("md-img")) {
    markImageLoaded(target);
  }
}

function onMarkdownError(event: Event): void {
  const target = event.target;
  if (target instanceof HTMLImageElement && target.classList.contains("md-img")) {
    markImageFailed(target);
  }
}

async function copyMermaidSource(code: string): Promise<void> {
  try {
    if (!navigator.clipboard?.writeText) throw new Error("clipboard unavailable");
    await navigator.clipboard.writeText(code);
    app.pushToast("已复制 Mermaid 源码", "success");
  } catch {
    app.pushToast("复制失败，请手动复制源码", "warning");
  }
}

function onMarkdownClick(event: MouseEvent): void {
  const target = event.target as HTMLElement | null;
  if (!target) return;

  const retryBtn = target.closest<HTMLElement>("[data-img-retry]");
  if (retryBtn) {
    retryMarkdownImage(retryBtn);
    return;
  }

  const zoomImg = target.closest<HTMLElement>("[data-zoom-src]");
  if (zoomImg) {
    const media = zoomImg.closest<HTMLElement>(".md-figure-media");
    if (!media?.classList.contains("is-loaded")) return;
    lightboxTriggerEl = zoomImg;
    lightboxImage.value = {
      src: zoomImg.dataset.zoomSrc ?? "",
      alt: zoomImg.dataset.zoomAlt ?? "笔记配图",
    };
    return;
  }

  const copyBtn = target.closest<HTMLElement>("[data-mermaid-copy]");
  if (copyBtn) {
    const code = decodeURIComponent(copyBtn.dataset.mermaidCopy ?? "");
    void copyMermaidSource(code);
    return;
  }

  const exportBtn = target.closest<HTMLElement>("[data-mermaid-export]");
  if (exportBtn) {
    const id = exportBtn.dataset.mermaidExport ?? "";
    const card = Array.from(
      articleEl.value?.querySelectorAll<HTMLElement>("[data-mermaid-id]") ?? [],
    ).find((node) => node.dataset.mermaidId === id);
    if (!card || card.dataset.state !== "ready") return;
    const svg = card.querySelector("svg");
    if (svg) {
      if (typeof URL.createObjectURL === "function") {
        const blob = new Blob([svg.outerHTML], { type: "image/svg+xml;charset=utf-8" });
        const url = URL.createObjectURL(blob);
        const a = document.createElement("a");
        a.href = url;
        a.download = `${id}.svg`;
        a.click();
        if (typeof URL.revokeObjectURL === "function") URL.revokeObjectURL(url);
      }
      app.pushToast("已开始导出 SVG", "success");
    }
    return;
  }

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
  const note = currentNote.value;
  const savedTask = extractMarkdownTasks(note.markdown)[idx];
  const previousDone = savedTask?.done ?? note.structured?.action_items?.[idx]?.done ?? !target.checked;
  const lockReason = taskCheckLockReason.value;
  if (ai.savingNote || lockReason) {
    target.checked = previousDone;
    target.disabled = true;
    if (lockReason) app.pushToast(lockReason, "warning");
    return;
  }
  target.disabled = true;
  try {
    await ai.toggleTaskInNote(note, idx, target.checked);
  } catch (e) {
    target.checked = previousDone;
    app.pushToast(`更新待办失败：${summarizeError(toAppError(e)).title}`, "error");
  } finally {
    syncTaskCheckboxDisabled();
  }
}

async function toggleStructuredAction(index: number, event: Event): Promise<void> {
  const target = event.target as HTMLInputElement | null;
  if (!currentNote.value || !target) return;
  const note = currentNote.value;
  const previousDone = note.structured?.action_items?.[index]?.done ?? !target.checked;
  const lockReason = taskCheckLockReason.value;
  if (ai.savingNote || lockReason) {
    target.checked = previousDone;
    if (lockReason) app.pushToast(lockReason, "warning");
    return;
  }
  const taskIndex = actionTaskMapping.value[index];
  if (taskIndex === null || taskIndex === undefined) {
    target.checked = previousDone;
    target.disabled = true;
    app.pushToast("无法确认该待办对应正文中的任务，请在源码中修改", "warning");
    return;
  }
  target.disabled = true;
  try {
    await ai.toggleTaskInNote(note, taskIndex, target.checked);
  } catch (e) {
    target.checked = previousDone;
    app.pushToast(`更新待办失败：${summarizeError(toAppError(e)).title}`, "error");
  } finally {
    target.disabled = taskCheckboxDisabled.value || actionTaskMapping.value[index] === null;
    syncTaskCheckboxDisabled();
  }
}

function scrollToHeading(id: string): void {
  const el = document.getElementById(id);
  el?.scrollIntoView({ behavior: preferredScrollBehavior(), block: "start" });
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

defineExpose({ startGenerate, currentNote });
</script>

<template>
  <section
    ref="panelEl"
    class="ai-note-panel ai-note-surface"
    :class="{ 'is-source-mode': noteViewMode === 'source' && !!currentNote }"
    aria-label="AI 结构化笔记"
    tabindex="-1"
  >
    <div v-if="visibleGenerateError && generateErrorSummary" class="banner banner-danger ai-banner" role="alert">
      <span class="banner-message">
        <AppIcon name="triangle-alert" :size="16" />
        {{ generateErrorSummary.title }}
      </span>
      <details class="error-details">
        <summary>查看详情</summary>
        <span>{{ generateErrorSummary.detail }}</span>
      </details>
      <button
        v-if="generateErrorSummary.kind === 'auth'"
        class="btn btn-ghost btn-small"
        type="button"
        @click="ai.openConfigModal('llm')"
      >
        打开模型配置
      </button>
      <button
        v-else
        class="btn btn-ghost btn-small"
        type="button"
        :disabled="ai.generating"
        @click="startGenerate"
      >
        重试生成
      </button>
    </div>
    <div v-if="notesError && !isGeneratingHere" class="banner banner-danger ai-banner" role="alert">
      <span class="banner-message">
        <AppIcon name="triangle-alert" :size="16" />
        未能读取这条记录的 AI 笔记
      </span>
      <details v-if="notesErrorSummary?.detail" class="error-details">
        <summary>查看详情</summary>
        <span>{{ notesErrorSummary.detail }}</span>
      </details>
      <button
        class="btn btn-ghost btn-small"
        type="button"
        :disabled="loadingNotesHere"
        @click="retryLoadNotes"
      >
        {{ loadingNotesHere ? "正在读取…" : "重新读取" }}
      </button>
    </div>

    <!-- Streaming live output -->
    <div v-if="isGeneratingHere" class="ai-streaming-area">
      <div class="ai-streaming-head">
        <div class="ai-streaming-status">
          <span class="status-dot dot-live" aria-hidden="true"></span>
          <span>
            <AppIcon
              v-if="ai.progressMessage?.startsWith('⚠️')"
              name="triangle-alert"
              :size="15"
              class="inline-alert-icon"
            />
            {{ ai.progressMessage ? cleanWarning(ai.progressMessage) : "AI 正在整理结构化笔记…" }}
          </span>
        </div>
        <button
          class="btn btn-danger btn-small"
          type="button"
          :disabled="ai.cancellingGeneration"
          @click="ai.cancelGeneration()"
        >
          {{ ai.cancellingGeneration ? "正在取消…" : "停止生成" }}
        </button>
      </div>
      <div v-if="ai.cancelGenerationError" class="banner banner-warn ai-banner" role="alert">
        <span class="banner-message">
          <AppIcon name="triangle-alert" :size="16" />
          {{ ai.cancelGenerationError }}
        </span>
        <button class="btn btn-ghost btn-small" type="button" @click="ai.cancelGeneration()">
          重试取消
        </button>
      </div>
      <div
        v-if="ai.streamingMarkdown"
        class="md-body ai-streaming-body"
        v-html="rendered.html"
      ></div>
    </div>

    <!-- Loading -->
    <div
      v-else-if="loadingNotesHere && notes.length === 0"
      class="state-inline notes-loading"
      aria-busy="true"
      aria-label="正在读取笔记…"
    >
      <span class="notes-skeleton-line" aria-hidden="true"></span>
      <span class="notes-skeleton-line notes-skeleton-line-short" aria-hidden="true"></span>
    </div>

    <div v-else-if="!currentNote && notesError" class="state-inline">
      等待重新读取这条记录的 AI 笔记
    </div>

    <div
      v-else-if="!currentNote && notesLoadedHere === false"
      class="state-inline notes-loading"
      aria-busy="true"
      aria-label="正在确认笔记列表…"
    >
      <span class="notes-skeleton-line" aria-hidden="true"></span>
      <span class="notes-skeleton-line notes-skeleton-line-short" aria-hidden="true"></span>
    </div>

    <!-- Clean Centered Generator (when no note exists yet) -->
    <div v-else-if="notesEmptyConfirmed" class="ai-empty-composer">
      <div class="ai-composer-card">
        <h3 class="empty-title">把这段记录整理成结构化 Markdown 笔记</h3>
        <p class="empty-text">
          自动提炼摘要、章节结构、可勾选待办，并保留可点击直跳原文的时间戳。
        </p>

        <template v-if="ai.hasConfiguredProvider">
          <label class="composer-template-field">
            <span class="field-hint">整理模板</span>
            <select
              v-model="selectedTemplate"
              class="select select-compact composer-template-select"
              aria-label="整理模板"
            >
              <option v-for="opt in AI_TEMPLATE_OPTIONS" :key="opt.value" :value="opt.value">
                {{ opt.label }}
              </option>
            </select>
          </label>

          <div class="ai-composer-options">
            <button
              class="btn-link-inline composer-options-toggle"
              type="button"
              :aria-expanded="showComposerOptions"
              @click="showComposerOptions = !showComposerOptions"
            >
              {{ showComposerOptions ? "收起整理选项" : "整理选项" }}
              <AppIcon :name="showComposerOptions ? 'chevron-up' : 'chevron-down'" :size="14" />
            </button>
            <p v-if="!showComposerOptions" class="field-hint composer-options-summary">
              {{ composerVisualSummary }}
            </p>
            <template v-if="showComposerOptions">
              <input
                v-model="customInstruction"
                class="input ai-composer-input"
                type="text"
                placeholder="可选补充要求（如：提炼关键命令、对比优缺点、保留英文术语）"
              />
              <div class="visual-chips-row">
                <label
                  v-if="props.hasVideoSource"
                  class="visual-chip"
                  :class="{ active: includeKeyframes }"
                >
                  <input v-model="includeKeyframes" type="checkbox" />
                  <span>视频原画关键帧</span>
                </label>
                <label class="visual-chip" :class="{ active: includeMermaid }">
                  <input v-model="includeMermaid" type="checkbox" />
                  <span>矢量流程图</span>
                </label>
                <label class="visual-chip" :class="{ active: includeAiImages }">
                  <input :checked="includeAiImages" type="checkbox" @change="onAiImagesToggle" />
                  <span>AI 文生配图{{ ai.config.image_gen?.enabled && imageGenProtocolLabel ? `（${imageGenProtocolLabel}）` : "" }}</span>
                </label>
              </div>
              <label
                v-if="sessionCookie"
                class="visual-chip"
                :class="{ active: reuseSessionCookies }"
              >
                <input v-model="reuseSessionCookies" type="checkbox" />
                <span>沿用本次导入的 {{ sessionCookieLabel }} 登录状态</span>
              </label>
            </template>
          </div>

          <div class="ai-composer-actions">
            <button
              class="btn btn-primary btn-large"
              type="button"
              :disabled="props.segmentCount === 0 || ai.generating"
              @click="startGenerate"
            >
              <AppIcon name="sparkles" :size="16" />
              {{ ai.generating ? "另一份笔记正在整理中" : "生成 AI 笔记" }}
            </button>
            <p v-if="ai.generating" class="field-hint">
              另一份笔记正在整理中，请在侧边栏查看进度或取消
            </p>
          </div>

          <div class="ai-composer-model-line">
            <span class="field-hint">当前模型：{{ activeProfileDisplay }}</span>
            <button class="btn-link-inline" type="button" @click="ai.openConfigModal()">
              切换模型
            </button>
          </div>
        </template>

        <div v-else class="ai-composer-actions">
          <button
            class="btn btn-primary btn-large"
            type="button"
            @click="ai.openConfigModal()"
          >
            配置 AI 整理模型
          </button>
        </div>
      </div>
    </div>

    <!-- Finished Note: Pure Reading Surface -->
    <div v-else-if="currentNote" class="ai-note-content">
      <!-- Quiet 1-line subbar -->
      <div class="ai-note-subbar">
        <div class="ai-version-group">
          <select
            v-if="notes.length > 1"
            class="select select-compact"
            :value="currentNote.note_id"
            aria-label="切换笔记版本"
            @change="ai.selectedNoteId = ($event.target as HTMLSelectElement).value"
          >
            <option
              v-for="item in notes"
              :key="item.note_id"
              :value="item.note_id"
            >
              {{ templateLabel(item.template) }} · {{ item.model }} · {{ formatDateTime(item.created_utc) }}
            </option>
          </select>
          <span v-else class="field-hint num">
            {{ templateLabel(currentNote.template) }} · {{ currentNote.model }} · {{ formatDateTime(currentNote.created_utc) }}
          </span>
        </div>

        <div class="ai-note-actions">
          <div class="segmented" role="group" aria-label="阅读模式">
            <button
              type="button"
              class="segmented-item"
              :class="{ active: noteViewMode === 'smart' }"
              :aria-pressed="noteViewMode === 'smart'"
              @click="switchToSmart"
            >
              阅读
            </button>
            <button
              type="button"
              class="segmented-item"
              :class="{ active: noteViewMode === 'source' }"
              :aria-pressed="noteViewMode === 'source'"
              :disabled="isCapturingThisNote"
              @click="switchToSource"
            >
              源码
            </button>
          </div>
          <template v-if="noteViewMode === 'source'">
            <span class="field-hint source-dirty-hint">
              {{ sourceDirty ? "有未保存修改" : "支持标准 Markdown 与 [mm:ss] 时间戳" }}
            </span>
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
              :disabled="ai.savingNote || isCapturingThisNote || !sourceDirty"
              @click="saveSourceEdits"
            >
              {{ ai.savingNote ? "保存中…" : "保存修改" }}
            </button>
          </template>
          <template v-else>
            <span v-if="ai.generating && !isGeneratingHere" class="field-hint">
              另一份笔记正在整理中
            </span>
            <button
              class="btn btn-ghost btn-small"
              type="button"
              :aria-expanded="showInsertDrawer"
              @click="showInsertDrawer = !showInsertDrawer; showRegenerateDrawer = false"
            >
              <AppIcon name="image-plus" :size="14" />
              补图
            </button>
            <div ref="moreMenuEl" class="menu-anchor" @click.stop>
              <button
                ref="moreButtonEl"
                class="btn btn-ghost btn-small"
                type="button"
                aria-haspopup="menu"
                :aria-expanded="showMoreMenu"
                @click="showMoreMenu = !showMoreMenu"
              >
                更多
                <AppIcon name="ellipsis" :size="14" />
              </button>
              <div v-if="showMoreMenu" class="dropdown-menu dropdown-right" role="menu">
                <button
                  class="dropdown-item"
                  type="button"
                  role="menuitem"
                  :disabled="ai.generating && !isGeneratingHere"
                  @click="openRegenerateFromMenu"
                >
                  重新整理
                </button>
                <button
                  class="dropdown-item dropdown-item-danger"
                  type="button"
                  role="menuitem"
                  @click="openDeleteFromMenu"
                >
                  删除此版本
                </button>
              </div>
            </div>
          </template>
        </div>
      </div>

      <!-- Optional Insert Image / Video Frame Shelf -->
      <div v-if="showInsertDrawer && noteViewMode === 'smart'" class="ai-regen-shelf">
        <template v-if="props.hasVideoSource">
          <input
            v-model="extraFrameTs"
            class="input input-narrow num"
            type="text"
            placeholder="01:23"
            aria-label="截取视频时间戳"
            :aria-invalid="Boolean(frameTsError)"
            aria-describedby="frame-ts-hint"
            @keydown.enter.prevent="insertExtraFrame"
          />
          <span id="frame-ts-hint" class="field-hint frame-ts-hint" :class="{ 'field-error': frameTsError }">
            {{ frameTsError ?? "格式例如 01:23" }}
          </span>
          <button
            class="btn btn-tinted btn-small"
            type="button"
            :disabled="Boolean(ai.capturingAssetTask) || ai.savingNote || !extraFrameTs.trim() || Boolean(frameTsError)"
            @click="insertExtraFrame"
          >
            {{ frameCapturing ? "截取中…" : "截取该帧" }}
          </button>
        </template>
        <input
          v-model="extraPrompt"
          class="input ai-regen-input"
          type="text"
          :placeholder="`输入配图描述（调用${imageGenProtocolLabel || 'AI 配图'}生成概念图插入笔记）`"
          @keydown.enter.prevent="insertExtraAiImage"
        />
        <button
          v-if="ai.hasImageGen"
          class="btn btn-primary btn-small"
          type="button"
          :disabled="Boolean(ai.capturingAssetTask) || ai.savingNote || !extraPrompt.trim()"
          @click="insertExtraAiImage"
        >
          {{ imageCapturing ? "生成中…" : "生成配图" }}
        </button>
        <button
          v-else
          class="btn btn-ghost btn-small"
          type="button"
          @click="openImageGenConfig"
        >
          配置 AI 配图
        </button>
        <div v-if="insertErrorSummary" class="banner banner-danger ai-banner ai-insert-error" role="alert">
          <span class="banner-message">
            <AppIcon name="triangle-alert" :size="16" />
            {{ insertErrorSummary.title }}
          </span>
          <details v-if="insertErrorSummary.detail" class="error-details">
            <summary>查看详情</summary>
            <span>{{ insertErrorSummary.detail }}</span>
          </details>
          <button class="btn btn-ghost btn-small" type="button" @click="insertError = null">
            关闭
          </button>
        </div>
      </div>

      <!-- Optional Regenerate Shelf (hidden unless clicked) -->
      <div v-if="showRegenerateDrawer && noteViewMode === 'smart'" class="ai-regen-shelf">
        <select v-model="selectedTemplate" class="select select-compact" aria-label="整理模板">
          <option v-for="opt in AI_TEMPLATE_OPTIONS" :key="opt.value" :value="opt.value">
            {{ opt.label }}
          </option>
        </select>
        <select
          v-if="ai.config.profiles.length > 0"
          v-model="selectedProfileId"
          class="select select-compact"
          aria-label="选择 AI 模型"
        >
          <option value="">跟随默认模型</option>
          <option v-for="p in ai.config.profiles" :key="p.id" :value="p.id">
            {{ p.name }}（{{ p.model }}）
          </option>
        </select>
        <label v-if="props.hasVideoSource" class="visual-chip" :class="{ active: includeKeyframes }">
          <input v-model="includeKeyframes" type="checkbox" />
          <span>关键帧</span>
        </label>
        <label class="visual-chip" :class="{ active: includeMermaid }">
          <input v-model="includeMermaid" type="checkbox" />
          <span>流程图</span>
        </label>
        <label class="visual-chip" :class="{ active: includeAiImages }">
          <input :checked="includeAiImages" type="checkbox" @change="onAiImagesToggle" />
          <span>AI 配图</span>
        </label>
        <label
          v-if="sessionCookie"
          class="visual-chip"
          :class="{ active: reuseSessionCookies }"
        >
          <input v-model="reuseSessionCookies" type="checkbox" />
          <span>沿用 {{ sessionCookieLabel }} 登录状态</span>
        </label>
        <input
          v-model="customInstruction"
          class="input ai-regen-input"
          type="text"
          placeholder="补充要求（可选）"
        />
        <button
          class="btn btn-primary btn-small"
          type="button"
          :disabled="ai.generating"
          @click="startGenerate"
        >
          生成新版本
        </button>
        <button
          class="btn btn-ghost btn-small"
          type="button"
          @click="closeRegenerateDrawer(true)"
        >
          收起
        </button>
      </div>

      <!-- Smart Editorial Reading View -->
      <template v-if="noteViewMode === 'smart'">
        <p v-if="taskCheckLockReason" class="field-hint ai-task-lock-hint" role="status">
          {{ taskCheckLockReason }}
        </p>
        <div class="intel-dashboard">
          <div v-if="currentNote.summary" class="intel-tldr">
            <span class="intel-summary-label">摘要</span>
            <p class="intel-tldr-text">{{ currentNote.summary }}</p>
          </div>

          <div
            v-if="hasHighlights || hasTasks || hasTerms || hasOutline"
            class="intel-pill-row"
            role="tablist"
            aria-label="笔记概览"
          >
            <button
              v-if="hasHighlights"
              type="button"
              role="tab"
              class="intel-pill"
              :class="{ active: openIntelSection === 'highlights' }"
              :aria-selected="openIntelSection === 'highlights'"
              @click="toggleIntelSection('highlights')"
            >
              核心要点 <span class="num">{{ structured!.highlights.length }}</span>
            </button>
            <button
              v-if="hasTasks"
              type="button"
              role="tab"
              class="intel-pill"
              :class="{ active: openIntelSection === 'tasks' }"
              :aria-selected="openIntelSection === 'tasks'"
              @click="toggleIntelSection('tasks')"
            >
              待办 <span class="num">{{ doneTaskCount }}/{{ structured!.action_items.length }}</span>
            </button>
            <button
              v-if="hasTerms"
              type="button"
              role="tab"
              class="intel-pill"
              :class="{ active: openIntelSection === 'terms' }"
              :aria-selected="openIntelSection === 'terms'"
              @click="toggleIntelSection('terms')"
            >
              术语表 <span class="num">{{ structured!.terms.length }}</span>
            </button>
            <button
              v-if="hasOutline"
              type="button"
              role="tab"
              class="intel-pill"
              :class="{ active: openIntelSection === 'outline' }"
              :aria-selected="openIntelSection === 'outline'"
              @click="toggleIntelSection('outline')"
            >
              目录 <span class="num">{{ rendered.outline.length }}</span>
            </button>
          </div>

          <div v-if="openIntelSection === 'highlights'" class="intel-panel">
            <ul class="intel-bullets">
              <li v-for="(hl, idx) in structured!.highlights" :key="idx">{{ hl }}</li>
            </ul>
          </div>

          <div v-if="openIntelSection === 'tasks'" class="intel-panel">
            <ul ref="overviewTasksEl" class="intel-tasks">
              <li
                v-for="(item, idx) in structured!.action_items"
                :key="`${item.text}::${item.timestamp_ms ?? 'none'}::${idx}`"
                class="intel-task-row"
                :class="{ done: item.done }"
              >
                <label class="intel-task-label">
                  <input
                    type="checkbox"
                    :checked="item.done"
                    :disabled="taskCheckboxDisabled || actionTaskMapping[idx] === null"
                    @change="toggleStructuredAction(idx, $event)"
                  />
                  <span>{{ item.text }}</span>
                  <span
                    v-if="actionTaskMapping[idx] === null"
                    class="field-hint intel-task-unmatched"
                  >
                    无法对应正文任务
                  </span>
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

          <div v-if="openIntelSection === 'terms'" class="intel-panel">
            <dl class="intel-terms-grid">
              <div v-for="(t, idx) in structured!.terms" :key="idx" class="intel-term-item">
                <dt>{{ t.term }}</dt>
                <dd>{{ t.definition }}</dd>
              </div>
            </dl>
          </div>

          <nav
            v-if="openIntelSection === 'outline'"
            class="intel-panel intel-outline"
            aria-label="目录"
          >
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
          ref="articleEl"
          class="md-body"
          @click="onMarkdownClick"
          @change="onMarkdownChange"
          @load.capture="onMarkdownLoad"
          @error.capture="onMarkdownError"
          v-html="rendered.html"
        ></article>

        <footer class="ai-disclaimer">
          <span>AI 基于原文整理，点击正文中的时间戳可直跳原文核对。</span>
          <button
            class="btn-link-inline"
            type="button"
            @click="emit('sync-title', currentNote.title)"
          >
            用笔记标题命名记录
          </button>
        </footer>
      </template>

      <!-- Editable Markdown Source -->
      <div v-else class="ai-source-editor">
        <textarea
          v-model="sourceDraft"
          class="textarea ai-source-textarea md-source-editor"
          rows="22"
          aria-label="编辑 Markdown 源码"
          :readonly="ai.savingNote"
          :aria-busy="ai.savingNote"
        ></textarea>
      </div>
    </div>

    <div v-else class="state-inline notes-loading" aria-busy="true" aria-label="正在确认笔记列表…">
      <span class="notes-skeleton-line" aria-hidden="true"></span>
      <span class="notes-skeleton-line notes-skeleton-line-short" aria-hidden="true"></span>
    </div>

    <ConfirmDialog
      v-if="deleteNoteConfirm"
      title="删除此版本"
      :message="deleteNoteMessage"
      confirm-label="删除此版本"
      danger
      @confirm="confirmDeleteNote"
      @cancel="deleteNoteConfirm = null"
    />
    <Teleport to="body">
      <div
        v-if="lightboxImage"
        class="modal-backdrop image-lightbox"
        role="dialog"
        aria-modal="true"
        @click="lightboxImage = null"
        @keydown.tab="onLightboxTab"
      >
        <figure ref="lightboxPanelEl" class="lightbox-figure" @click.stop>
          <img :src="lightboxImage.src" :alt="lightboxImage.alt" class="lightbox-img" />
          <figcaption class="lightbox-caption">
            <span class="lightbox-caption-text">{{ lightboxImage.alt }}</span>
            <button ref="lightboxCloseEl" class="btn btn-ghost btn-small" type="button" @click="lightboxImage = null">
              关闭
            </button>
          </figcaption>
        </figure>
      </div>
    </Teleport>
  </section>
</template>
