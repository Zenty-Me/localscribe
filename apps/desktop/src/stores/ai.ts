import { computed, ref } from "vue";
import { defineStore } from "pinia";
import { ipc } from "@/services/ipc";
import { makeAppError, summarizeError, toAppError } from "@/services/errors";
import {
  extractMarkdownTasks,
  normalizeActionItemForMatch,
  pairActionItemsToMarkdownTasks,
  setMarkdownTask,
} from "@/services/markdown";
import { useAppStore } from "@/stores/app";
import { useHistoryStore } from "@/stores/history";
import type {
  AiConfig,
  AiConnectionTestResult,
  AiNoteTemplate,
  AiProviderProfile,
  AiProviderProtocol,
  AppError,
  AssetCaptureResult,
  ExportReceipt,
  NoteActionItem,
  NoteVisualOptions,
  SessionNoteRow,
  SessionRow,
  VideoToolsStatus,
} from "@/types/protocol";

export interface ReadyNotification {
  sessionId: string;
  title: string;
  message: string;
  tone: "success" | "warning";
  targetMode: "ai" | "transcript";
}

export interface NoteDraft {
  markdown: string;
  dirty: boolean;
}

export interface AssetCaptureTask {
  noteId: string;
  kind: "frame" | "image";
}

export type ConfigModalOptions =
  | "llm"
  | "image"
  | { tab?: "llm" | "image"; profileId?: string | null };

export interface AiProviderPreset {
  key: string;
  name: string;
  protocol: AiProviderProtocol;
  baseUrl: string;
  defaultModel: string;
  modelExamples: string[];
  needsKey: boolean;
  hint: string;
}

export const AI_PROVIDER_PRESETS: ReadonlyArray<AiProviderPreset> = [
  {
    key: "deepseek",
    name: "DeepSeek",
    protocol: "openai_compatible",
    baseUrl: "https://api.deepseek.com/v1",
    defaultModel: "deepseek-chat",
    modelExamples: ["deepseek-chat", "deepseek-reasoner"],
    needsKey: true,
    hint: "DeepSeek 官方 API 地址与默认模型示例",
  },
  {
    key: "openai",
    name: "OpenAI",
    protocol: "openai_compatible",
    baseUrl: "https://api.openai.com/v1",
    defaultModel: "gpt-4.1-mini",
    modelExamples: ["gpt-4.1", "gpt-4.1-mini", "gpt-4o", "o4-mini"],
    needsKey: true,
    hint: "官方 OpenAI 接口（也支持自定义中转 Base URL）",
  },
  {
    key: "anthropic",
    name: "Anthropic Claude",
    protocol: "anthropic",
    baseUrl: "https://api.anthropic.com",
    defaultModel: "claude-sonnet-4-5",
    modelExamples: ["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5"],
    needsKey: true,
    hint: "Anthropic 原生 Messages API 地址与模型示例",
  },
  {
    key: "gemini",
    name: "Google Gemini",
    protocol: "gemini",
    baseUrl: "https://generativelanguage.googleapis.com",
    defaultModel: "gemini-2.5-flash",
    modelExamples: ["gemini-2.5-pro", "gemini-2.5-flash"],
    needsKey: true,
    hint: "Google Gemini 原生 API 接口地址与模型示例",
  },
  {
    key: "qwen",
    name: "通义千问 (DashScope)",
    protocol: "openai_compatible",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    defaultModel: "qwen-plus",
    modelExamples: ["qwen-max", "qwen-plus", "qwen-turbo", "qwen3-235b-a22b"],
    needsKey: true,
    hint: "阿里云百炼 OpenAI 兼容接口地址",
  },
  {
    key: "kimi",
    name: "月之暗面 Kimi",
    protocol: "openai_compatible",
    baseUrl: "https://api.moonshot.cn/v1",
    defaultModel: "kimi-k2-0711-preview",
    modelExamples: ["kimi-k2-0711-preview", "moonshot-v1-128k"],
    needsKey: true,
    hint: "Moonshot OpenAI 兼容接口地址",
  },
  {
    key: "glm",
    name: "智谱 GLM",
    protocol: "openai_compatible",
    baseUrl: "https://open.bigmodel.cn/api/paas/v4",
    defaultModel: "glm-4-plus",
    modelExamples: ["glm-4-plus", "glm-4-flash"],
    needsKey: true,
    hint: "智谱开放平台 OpenAI 兼容接口",
  },
  {
    key: "doubao",
    name: "火山方舟 豆包",
    protocol: "openai_compatible",
    baseUrl: "https://ark.cn-beijing.volces.com/api/v3",
    defaultModel: "doubao-1-5-pro-32k-250115",
    modelExamples: ["doubao-1-5-pro-32k-250115", "ep-你的推理接入点ID"],
    needsKey: true,
    hint: "火山引擎方舟接口，模型名可填模型 ID 或推理接入点 ep-xxx",
  },
  {
    key: "siliconflow",
    name: "硅基流动 SiliconFlow",
    protocol: "openai_compatible",
    baseUrl: "https://api.siliconflow.cn/v1",
    defaultModel: "Qwen/Qwen3-32B",
    modelExamples: ["Qwen/Qwen3-32B", "deepseek-ai/DeepSeek-V3"],
    needsKey: true,
    hint: "硅基流动 OpenAI 兼容接口地址",
  },
  {
    key: "openrouter",
    name: "OpenRouter",
    protocol: "openai_compatible",
    baseUrl: "https://openrouter.ai/api/v1",
    defaultModel: "anthropic/claude-sonnet-4",
    modelExamples: ["anthropic/claude-sonnet-4", "google/gemini-2.5-pro", "openai/gpt-4.1"],
    needsKey: true,
    hint: "OpenRouter OpenAI 兼容接口地址",
  },
  {
    key: "ollama",
    name: "本地 Ollama（完全离线）",
    protocol: "openai_compatible",
    baseUrl: "http://localhost:11434/v1",
    defaultModel: "qwen2.5:7b",
    modelExamples: ["qwen2.5:7b", "qwen3:8b", "deepseek-r1:8b"],
    needsKey: false,
    hint: "连接本机 Ollama 服务，API Key 可留空，数据不出本机",
  },
  {
    key: "lmstudio",
    name: "本地 LM Studio（完全离线）",
    protocol: "openai_compatible",
    baseUrl: "http://localhost:1234/v1",
    defaultModel: "local-model",
    modelExamples: ["local-model"],
    needsKey: false,
    hint: "连接本机 LM Studio Local Server，API Key 可留空",
  },
  {
    key: "custom",
    name: "自定义 OpenAI 兼容 / 中转站",
    protocol: "openai_compatible",
    baseUrl: "https://",
    defaultModel: "",
    modelExamples: [],
    needsKey: true,
    hint: "支持任意自建或第三方 OpenAI / Claude / Gemini 代理接口",
  },
];

export const AI_TEMPLATE_OPTIONS: ReadonlyArray<{
  value: AiNoteTemplate;
  label: string;
  desc: string;
}> = [
  { value: "auto", label: "智能识别", desc: "自动判断内容类型并匹配最佳结构" },
  { value: "tech_video", label: "技术视频学习", desc: "原理架构、命令步骤与术语纠错" },
  { value: "meeting", label: "会议纪要与待办", desc: "共识结论、议题拆解与可勾选行动项" },
  { value: "interview", label: "访谈与播客精要", desc: "核心观点、问答脉络与金句摘录" },
  { value: "general", label: "通用结构化笔记", desc: "摘要、主题分节要点与核心结论" },
];

export interface PendingNoteOverwrite {
  noteId: string;
  grantId: string;
  path: string;
}

export const useAiStore = defineStore("ai", () => {
  const config = ref<AiConfig>({
    active_profile_id: null,
    default_template: "auto",
    auto_rename_unnamed: true,
    profiles: [],
  });
  const configLoaded = ref(false);
  const loadingConfig = ref(false);
  const configError = ref<AppError | null>(null);
  const configSaving = ref(false);
  const testingConnection = ref(false);
  const lastTestResult = ref<AiConnectionTestResult | null>(null);
  const testRequestSeq = ref(0);
  const testTargetProfileId = ref<string | null>(null);
  const testTargetSignature = ref<string | null>(null);
  let testSeqCounter = 0;
  const configModalOpen = ref(false);

  const notesBySession = ref<Record<string, SessionNoteRow[]>>({});
  const notesErrorBySession = ref<Record<string, AppError | null>>({});
  const loadingNotesBySession = ref<Record<string, boolean>>({});
  const notesLoadSeqBySession = ref<Record<string, number>>({});
  const loadingNotes = computed(() => Object.values(loadingNotesBySession.value).some(Boolean));
  const selectedNoteId = ref<string | null>(null);

  const generating = ref(false);
  const generatingSessionId = ref<string | null>(null);
  const currentJobId = ref<string | null>(null);
  const streamingMarkdown = ref("");
  const progressMessage = ref<string | null>(null);
  const generateError = ref<AppError | null>(null);
  const generateErrorSessionId = ref<string | null>(null);
  const cancellingGeneration = ref(false);
  const cancelGenerationError = ref<string | null>(null);
  const pendingCancelGenerationBeforeReceipt = ref(false);
  let generationAttempt = 0;
  const savingNote = ref(false);
  const exportingNote = ref(false);
  const pendingNoteOverwrite = ref<PendingNoteOverwrite | null>(null);
  const noteExportFailure = ref<{ noteId: string; path: string } | null>(null);

  // Video import & visual asset state
  const videoTools = ref<VideoToolsStatus | null>(null);
  const importModalOpen = ref(false);
  const importingVideo = ref(false);
  const pendingAutoOrganize = ref(false);
  const currentVideoJobId = ref<string | null>(null);
  const importProgressMessage = ref<string | null>(null);
  const importProgressPercent = ref<number | null>(null);
  const importError = ref<AppError | null>(null);
  const lastFailedImportUrl = ref<string | null>(null);
  const cancellingVideoImport = ref(false);
  const cancelImportError = ref<string | null>(null);
  const sessionCookiesBySessionId = ref<Record<string, string | null>>({});
  const visualOptions = ref<NoteVisualOptions>({
    include_keyframes: true,
    include_mermaid: true,
    include_ai_images: false,
    max_keyframes: 4,
    max_ai_images: 2,
  });
  const visualOptionsTouched = ref(false);
  const capturingAssetTask = ref<AssetCaptureTask | null>(null);
  const capturingAsset = computed(() => capturingAssetTask.value !== null);
  const configModalInitialTab = ref<"llm" | "image">("llm");
  const configModalInitialProfileId = ref<string | null>(null);
  const readyNotification = ref<ReadyNotification | null>(null);
  const backgroundOrganizingSessionId = ref<string | null>(null);
  const drafts = ref<Record<string, NoteDraft>>({});
  let cancelActiveImport: (() => Promise<void> | void) | null = null;

  function draftForNote(noteId: string | null): NoteDraft | null {
    if (!noteId) return null;
    return drafts.value[noteId] ?? null;
  }

  function setNoteDraft(noteId: string, markdown: string): void {
    drafts.value = { ...drafts.value, [noteId]: { markdown, dirty: true } };
  }

  function clearNoteDraft(noteId: string): void {
    if (!(noteId in drafts.value)) return;
    const next = { ...drafts.value };
    delete next[noteId];
    drafts.value = next;
  }

  function hasUnsavedDraft(noteId: string | null): boolean {
    return Boolean(noteId && drafts.value[noteId]?.dirty);
  }

  function findSavedNote(noteId: string): SessionNoteRow | null {
    for (const list of Object.values(notesBySession.value)) {
      const found = list.find((note) => note.note_id === noteId);
      if (found) return found;
    }
    return null;
  }

  const dirtySourceDraftCount = computed(() => {
    let count = 0;
    for (const [noteId, draft] of Object.entries(drafts.value)) {
      if (!draft.dirty) continue;
      const saved = findSavedNote(noteId);
      if (!saved || saved.markdown !== draft.markdown) count += 1;
    }
    return count;
  });

  const hasActiveWork = computed(
    () =>
      importingVideo.value ||
      pendingAutoOrganize.value ||
      generating.value ||
      cancellingVideoImport.value ||
      cancellingGeneration.value ||
      savingNote.value ||
      configSaving.value,
  );

  function setVisualOptions(patch: Partial<NoteVisualOptions>): void {
    visualOptions.value = { ...visualOptions.value, ...patch };
    if (patch.include_ai_images !== undefined) {
      visualOptionsTouched.value = true;
    }
  }

  function syncImageGenDefault(enabled: boolean): void {
    if (visualOptionsTouched.value) return;
    if (visualOptions.value.include_ai_images !== enabled) {
      visualOptions.value = { ...visualOptions.value, include_ai_images: enabled };
    }
  }

  const activeProfile = computed<AiProviderProfile | null>(() => {
    const id = config.value.active_profile_id;
    if (id) {
      const found = config.value.profiles.find((p) => p.id === id);
      if (found) return found;
    }
    return config.value.profiles[0] ?? null;
  });

  const hasConfiguredProvider = computed(() => config.value.profiles.length > 0);
  const hasImageGen = computed(() => Boolean(config.value.image_gen?.enabled));

  function notesForSession(sessionId: string | null): SessionNoteRow[] {
    if (!sessionId) return [];
    return notesBySession.value[sessionId] ?? [];
  }

  async function loadConfig(): Promise<AiConfig> {
    loadingConfig.value = true;
    configError.value = null;
    try {
      const loaded = await ipc().getAiConfig();
      config.value = loaded;
      configLoaded.value = true;
      return loaded;
    } catch (e) {
      configError.value = toAppError(e);
      configLoaded.value = false;
      throw e;
    } finally {
      loadingConfig.value = false;
    }
  }

  async function saveConfig(next: AiConfig): Promise<AiConfig> {
    configSaving.value = true;
    try {
      const saved = await ipc().saveAiConfig(next);
      config.value = saved;
      configLoaded.value = true;
      useAppStore().pushToast("AI 模型配置已保存", "success");
      return saved;
    } catch (e) {
      useAppStore().pushToast(summarizeError(toAppError(e)).title, "error");
      throw e;
    } finally {
      configSaving.value = false;
    }
  }

  function profileSignature(profile: Pick<AiProviderProfile, "id" | "protocol" | "base_url" | "api_key" | "model">): string {
    return JSON.stringify([profile.id, profile.protocol, profile.base_url, profile.api_key, profile.model]);
  }

  function clearTestResult(): void {
    testSeqCounter += 1;
    testRequestSeq.value = testSeqCounter;
    testingConnection.value = false;
    lastTestResult.value = null;
    testTargetProfileId.value = null;
    testTargetSignature.value = null;
  }

  async function testConnection(profile: AiProviderProfile): Promise<AiConnectionTestResult> {
    const seq = ++testSeqCounter;
    const signature = profileSignature(profile);
    testRequestSeq.value = seq;
    testTargetProfileId.value = profile.id;
    testTargetSignature.value = signature;
    testingConnection.value = true;
    lastTestResult.value = null;
    try {
      const res = await ipc().testAiConnection(profile);
      if (seq === testSeqCounter && configModalOpen.value && testTargetSignature.value === signature) {
        lastTestResult.value = res;
      }
      return res;
    } catch (e) {
      const err = toAppError(e);
      const failed: AiConnectionTestResult = {
        ok: false,
        latency_ms: 0,
        model: profile.model,
        message: err.message,
      };
      if (seq === testSeqCounter && configModalOpen.value && testTargetSignature.value === signature) {
        lastTestResult.value = failed;
      }
      return failed;
    } finally {
      if (seq === testSeqCounter) testingConnection.value = false;
    }
  }

  async function loadNotes(sessionId: string): Promise<SessionNoteRow[]> {
    const seq = (notesLoadSeqBySession.value[sessionId] ?? 0) + 1;
    notesLoadSeqBySession.value = { ...notesLoadSeqBySession.value, [sessionId]: seq };
    loadingNotesBySession.value = { ...loadingNotesBySession.value, [sessionId]: true };
    try {
      const list = await ipc().listNotes({ session_id: sessionId });
      if (notesLoadSeqBySession.value[sessionId] !== seq) return list;
      notesBySession.value = { ...notesBySession.value, [sessionId]: list };
      notesErrorBySession.value = { ...notesErrorBySession.value, [sessionId]: null };
      const activeSession = useHistoryStore().selectedSessionId;
      if (
        (activeSession === null || activeSession === sessionId) &&
        (!selectedNoteId.value || !list.some((n) => n.note_id === selectedNoteId.value))
      ) {
        selectedNoteId.value = list[0]?.note_id ?? null;
      }
      return list;
    } catch (e) {
      if (notesLoadSeqBySession.value[sessionId] === seq) {
        notesErrorBySession.value = { ...notesErrorBySession.value, [sessionId]: toAppError(e) };
      }
      throw e;
    } finally {
      if (notesLoadSeqBySession.value[sessionId] === seq) {
        loadingNotesBySession.value = { ...loadingNotesBySession.value, [sessionId]: false };
      }
    }
  }

  async function sendCancelGeneration(jobId: string, attempt: number): Promise<void> {
    try {
      await ipc().cancelAiNote({ job_id: jobId });
    } catch {
      if (attempt !== generationAttempt || !generating.value) return;
      cancellingGeneration.value = false;
      cancelGenerationError.value = "未能取消，仍在等待生成结果";
      useAppStore().pushToast(cancelGenerationError.value, "error");
    }
  }

  async function generateNote(params: {
    sessionId: string;
    profileId?: string | null;
    template?: AiNoteTemplate;
    customInstruction?: string | null;
    visuals?: NoteVisualOptions;
    cookiesBrowser?: string | null;
    onCompleted?: (note: SessionNoteRow) => void;
    onFinished?: () => void;
  }): Promise<void> {
    if (generating.value) {
      params.onFinished?.();
      return;
    }
    if (!configLoaded.value) {
      try {
        await loadConfig();
      } catch (e) {
        const err = toAppError(e);
        useAppStore().pushToast(summarizeError(err).title, "error");
        params.onFinished?.();
        return;
      }
    }
    if (!hasConfiguredProvider.value) {
      configModalOpen.value = true;
      useAppStore().pushToast("请先配置一个 AI 模型（支持 DeepSeek / OpenAI / Claude / Gemini / Ollama 等）", "info");
      params.onFinished?.();
      return;
    }

    const attempt = ++generationAttempt;
    generating.value = true;
    generatingSessionId.value = params.sessionId;
    currentJobId.value = null;
    streamingMarkdown.value = "";
    progressMessage.value = "正在连接 AI 模型并分析转写内容…";
    generateError.value = null;
    generateErrorSessionId.value = null;
    cancellingGeneration.value = false;
    cancelGenerationError.value = null;
    pendingCancelGenerationBeforeReceipt.value = false;
    let settled = false;
    let lastWarning: string | null = null;

    const effectiveVisuals: NoteVisualOptions = params.visuals ?? { ...visualOptions.value };
    const effectiveCookies = params.cookiesBrowser ?? null;

    try {
      const receipt = await ipc().generateAiNote(
        {
          session_id: params.sessionId,
          profile_id: params.profileId ?? activeProfile.value?.id ?? null,
          template: params.template ?? config.value.default_template,
          custom_instruction: params.customInstruction?.trim() || null,
          visuals: effectiveVisuals,
          cookies_browser: effectiveCookies,
        },
        (ev) => {
          if (settled) return;
          if (attempt !== generationAttempt) return;
          if (currentJobId.value && ev.job_id !== currentJobId.value) return;
          switch (ev.type) {
            case "started":
              progressMessage.value = `正在使用 ${ev.model} 流式整理笔记…`;
              break;
            case "progress":
              progressMessage.value = ev.message;
              if (ev.message.startsWith("⚠️")) lastWarning = ev.message;
              break;
            case "chunk":
              progressMessage.value = null;
              streamingMarkdown.value += ev.delta;
              break;
            case "completed": {
              settled = true;
              generating.value = false;
              generatingSessionId.value = null;
              currentJobId.value = null;
              progressMessage.value = null;
              streamingMarkdown.value = "";
              cancellingGeneration.value = false;
              cancelGenerationError.value = null;
              pendingCancelGenerationBeforeReceipt.value = false;
              const existing = notesBySession.value[ev.note.session_id] ?? [];
              notesBySession.value = {
                ...notesBySession.value,
                [ev.note.session_id]: [
                  ev.note,
                  ...existing.filter((n) => n.note_id !== ev.note.note_id),
                ],
              };
              const history = useHistoryStore();
              const viewingOtherSession =
                history.selectedSessionId !== null &&
                history.selectedSessionId !== ev.note.session_id;
              if (!viewingOtherSession && !hasUnsavedDraft(selectedNoteId.value)) {
                selectedNoteId.value = ev.note.note_id;
              }
              if (lastWarning) {
                useAppStore().pushToast(lastWarning, "warning");
              } else {
                useAppStore().pushToast("AI 结构化笔记已生成并保存", "success");
              }
              params.onCompleted?.(ev.note);
              params.onFinished?.();
              break;
            }
            case "cancelled":
              settled = true;
              generating.value = false;
              generatingSessionId.value = null;
              currentJobId.value = null;
              progressMessage.value = null;
              streamingMarkdown.value = "";
              cancellingGeneration.value = false;
              cancelGenerationError.value = null;
              pendingCancelGenerationBeforeReceipt.value = false;
              useAppStore().pushToast("已取消 AI 整理", "info");
              params.onFinished?.();
              break;
            case "error":
              settled = true;
              generating.value = false;
              generatingSessionId.value = null;
              currentJobId.value = null;
              progressMessage.value = null;
              cancellingGeneration.value = false;
              cancelGenerationError.value = null;
              pendingCancelGenerationBeforeReceipt.value = false;
              generateError.value = ev.error;
              generateErrorSessionId.value = params.sessionId;
              useAppStore().pushToast(summarizeError(ev.error).title, "error");
              params.onFinished?.();
              break;
          }
        },
      );
      if (!settled && attempt === generationAttempt) {
        currentJobId.value = receipt.job_id;
        if (pendingCancelGenerationBeforeReceipt.value) {
          pendingCancelGenerationBeforeReceipt.value = false;
          void sendCancelGeneration(receipt.job_id, attempt);
        }
      }
    } catch (e) {
      if (attempt !== generationAttempt) return;
      settled = true;
      generating.value = false;
      generatingSessionId.value = null;
      currentJobId.value = null;
      progressMessage.value = null;
      cancellingGeneration.value = false;
      cancelGenerationError.value = null;
      pendingCancelGenerationBeforeReceipt.value = false;
      generateError.value = toAppError(e);
      generateErrorSessionId.value = params.sessionId;
      useAppStore().pushToast(summarizeError(generateError.value).title, "error");
      params.onFinished?.();
    }
  }

  async function cancelGeneration(): Promise<void> {
    if (!generating.value) return;
    const attempt = generationAttempt;
    cancelGenerationError.value = null;
    if (cancellingGeneration.value) return;
    cancellingGeneration.value = true;
    if (!currentJobId.value) {
      pendingCancelGenerationBeforeReceipt.value = true;
      return;
    }
    await sendCancelGeneration(currentJobId.value, attempt);
  }

  async function updateNote(
    note: SessionNoteRow,
    patch: { title?: string; summary?: string; markdown: string; structured?: SessionNoteRow["structured"] },
  ): Promise<SessionNoteRow> {
    savingNote.value = true;
    try {
      const updated = await ipc().updateNote({
        note_id: note.note_id,
        title: patch.title ?? note.title,
        summary: patch.summary ?? note.summary,
        markdown: patch.markdown,
        structured: patch.structured ?? note.structured,
      });
      const list = notesBySession.value[updated.session_id] ?? [];
      notesBySession.value = {
        ...notesBySession.value,
        [updated.session_id]: list.map((n) => (n.note_id === updated.note_id ? updated : n)),
      };
      return updated;
    } finally {
      savingNote.value = false;
    }
  }

  async function toggleTaskInNote(
    note: SessionNoteRow,
    taskIndex: number,
    targetDone?: boolean,
  ): Promise<SessionNoteRow> {
    const previousItems = (note.structured?.action_items ?? []).map(normalizeActionItemForMatch);
    const oldTasks = extractMarkdownTasks(note.markdown);
    const mapping = pairActionItemsToMarkdownTasks(previousItems, oldTasks);
    const oldTask = oldTasks[taskIndex];
    const desiredDone = targetDone ?? !(oldTask?.done ?? false);
    const nextMarkdown = setMarkdownTask(note.markdown, taskIndex, desiredDone);
    const nextTasks = extractMarkdownTasks(nextMarkdown);
    const nextTask = nextTasks[taskIndex];
    const targetItemIndex = mapping.findIndex((taskIndexForItem) => taskIndexForItem === taskIndex);
    const actionItems: NoteActionItem[] = previousItems.map((item, index) => {
      if (index !== targetItemIndex) return item;
      return {
        ...item,
        text: nextTask ? nextTask.plainText || nextTask.text : item.text,
        done: desiredDone,
        timestamp_ms: nextTask?.timestampMs ?? item.timestamp_ms,
      };
    });
    const nextMapping = pairActionItemsToMarkdownTasks(actionItems, nextTasks);
    const pairedTasks = new Set(
      nextMapping.filter((taskIndexForItem): taskIndexForItem is number => taskIndexForItem !== null),
    );
    nextTasks.forEach((task, index) => {
      if (pairedTasks.has(index)) return;
      actionItems.push({
        text: task.plainText || task.text,
        owner: null,
        done: task.done,
        timestamp_ms: task.timestampMs,
      });
    });
    const nextStructured = note.structured
      ? {
          ...(JSON.parse(JSON.stringify(note.structured)) as NonNullable<SessionNoteRow["structured"]>),
          action_items: actionItems,
        }
      : actionItems.length > 0
        ? {
            scene: null,
            tags: [],
            highlights: [],
            action_items: actionItems,
            terms: [],
          }
        : null;
    return updateNote(note, { markdown: nextMarkdown, structured: nextStructured });
  }

  async function toggleActionItemInNote(
    note: SessionNoteRow,
    actionIndex: number,
    targetDone?: boolean,
  ): Promise<SessionNoteRow> {
    const actionItems = (note.structured?.action_items ?? []).map(normalizeActionItemForMatch);
    const oldTasks = extractMarkdownTasks(note.markdown);
    const mapping = pairActionItemsToMarkdownTasks(actionItems, oldTasks);
    const taskIndex = mapping[actionIndex];
    if (taskIndex === null || taskIndex === undefined) {
      throw makeAppError(
        "invalid_state",
        "session",
        "无法确认该待办对应正文中的任务，请在源码中修改",
      );
    }
    const desiredDone = targetDone ?? !(oldTasks[taskIndex]?.done ?? false);
    return toggleTaskInNote(note, taskIndex, desiredDone);
  }

  async function deleteNote(note: SessionNoteRow): Promise<void> {
    await ipc().deleteNote({ note_id: note.note_id });
    const next = (notesBySession.value[note.session_id] ?? []).filter(
      (n) => n.note_id !== note.note_id,
    );
    notesBySession.value = { ...notesBySession.value, [note.session_id]: next };
    if (selectedNoteId.value === note.note_id) {
      selectedNoteId.value = next[0]?.note_id ?? null;
    }
    useAppStore().pushToast("已删除该 AI 笔记版本", "info");
  }

  async function exportNote(note: SessionNoteRow): Promise<ExportReceipt | null> {
    exportingNote.value = true;
    noteExportFailure.value = null;
    try {
      const safeName = `${note.title || "ai-note"}-AI笔记`.replace(/[\\/:*?"<>|]/g, "_");
      const grant = await ipc().pickExportTarget({
        format: "markdown",
        default_name: safeName,
      });
      if (!grant) return null;
      try {
        const receipt = await ipc().exportNote({
          note_id: note.note_id,
          grant_id: grant.grant_id,
          overwrite_confirmed: false,
        });
        useAppStore().pushToast(`AI 笔记已导出：${receipt.path}`, "success");
        return receipt;
      } catch (e) {
        const err = toAppError(e);
        if (err.code === "export_target_exists") {
          pendingNoteOverwrite.value = {
            noteId: note.note_id,
            grantId: grant.grant_id,
            path: grant.display_name,
          };
          return null;
        }
        throw err;
      }
    } catch (e) {
      useAppStore().pushToast(`导出 AI 笔记失败：${toAppError(e).message}`, "error");
      throw e;
    } finally {
      exportingNote.value = false;
    }
  }

  async function confirmNoteOverwrite(): Promise<ExportReceipt | null> {
    const pending = pendingNoteOverwrite.value;
    if (!pending) return null;
    exportingNote.value = true;
    try {
      const receipt = await ipc().exportNote({
        note_id: pending.noteId,
        grant_id: pending.grantId,
        overwrite_confirmed: true,
      });
      pendingNoteOverwrite.value = null;
      noteExportFailure.value = null;
      useAppStore().pushToast(`AI 笔记已覆盖导出：${receipt.path}`, "success");
      return receipt;
    } catch (e) {
      pendingNoteOverwrite.value = null;
      noteExportFailure.value = { noteId: pending.noteId, path: pending.path };
      useAppStore().pushToast(`AI 笔记导出失败：${toAppError(e).message}`, "error");
      throw e;
    } finally {
      exportingNote.value = false;
    }
  }

  async function retryChooseNoteExportLocation(): Promise<void> {
    const failed = noteExportFailure.value;
    if (!failed) return;
    noteExportFailure.value = null;
    const note = (notesBySession.value[failed.noteId] ?? []).find(
      (n) => n.note_id === failed.noteId,
    ) ??
      Object.values(notesBySession.value)
        .flat()
        .find((n) => n.note_id === failed.noteId);
    if (!note) return;
    await exportNote(note).catch(() => {});
  }

  function cancelNoteOverwrite(): void {
    pendingNoteOverwrite.value = null;
  }

  function dismissNoteExportFailure(): void {
    if (exportingNote.value) return;
    noteExportFailure.value = null;
  }

  function openConfigModal(options: ConfigModalOptions = "llm"): void {
    const tab = typeof options === "string" ? options : (options.tab ?? "llm");
    configModalInitialTab.value = tab;
    configModalInitialProfileId.value = typeof options === "string" ? null : (options.profileId ?? null);
    clearTestResult();
    configModalOpen.value = true;
  }

  function closeConfigModal(): void {
    configModalOpen.value = false;
    configModalInitialTab.value = "llm";
    configModalInitialProfileId.value = null;
    clearTestResult();
  }

  async function loadVideoTools(): Promise<VideoToolsStatus> {
    const status = await ipc().detectVideoTools();
    videoTools.value = status;
    return status;
  }

  function openImportModal(): void {
    importModalOpen.value = true;
  }

  function closeImportModal(): void {
    importModalOpen.value = false;
  }

  async function importVideo(params: {
    url: string;
    cookiesBrowser?: string | null;
    onCompleted?: (session: SessionRow, usedSubtitles: boolean) => void;
  }): Promise<void> {
    if (importingVideo.value) return;
    importingVideo.value = true;
    currentVideoJobId.value = null;
    importError.value = null;
    importProgressMessage.value = "正在解析视频链接…";
    importProgressPercent.value = 5;
    cancellingVideoImport.value = false;
    cancelImportError.value = null;
    let settled = false;
    let cancelOnReceipt = false;
    const finishTerminal = (): void => {
      if (cancelActiveImport === cancelHandler) cancelActiveImport = null;
      importingVideo.value = false;
      currentVideoJobId.value = null;
      importProgressMessage.value = null;
      importProgressPercent.value = null;
      cancellingVideoImport.value = false;
      cancelImportError.value = null;
    };
    const sendCancel = async (jobId: string): Promise<void> => {
      cancellingVideoImport.value = true;
      cancelImportError.value = null;
      try {
        await ipc().cancelVideoImport({ job_id: jobId });
      } catch {
        cancellingVideoImport.value = false;
        cancelImportError.value = "未能取消，仍在等待导入结果";
      }
    };
    const cancelHandler = async (): Promise<void> => {
      if (currentVideoJobId.value) {
        await sendCancel(currentVideoJobId.value);
      } else {
        cancelOnReceipt = true;
        cancellingVideoImport.value = true;
      }
    };
    cancelActiveImport = cancelHandler;

    try {
      const receipt = await ipc().importVideo(
        { url: params.url, cookies_browser: params.cookiesBrowser ?? null },
        (ev) => {
          if (currentVideoJobId.value && ev.job_id !== currentVideoJobId.value) return;
          switch (ev.type) {
            case "started":
              importProgressMessage.value = "已开始解析视频…";
              break;
            case "progress":
              importProgressMessage.value = ev.message;
              importProgressPercent.value = ev.percent;
              break;
            case "completed":
              settled = true;
              finishTerminal();
              lastFailedImportUrl.value = null;
              sessionCookiesBySessionId.value = {
                ...sessionCookiesBySessionId.value,
                [ev.session.id]: params.cookiesBrowser ?? null,
              };
              params.onCompleted?.(ev.session, ev.used_subtitles);
              break;
            case "cancelled":
              settled = true;
              finishTerminal();
              useAppStore().pushToast("已取消视频导入", "info");
              break;
            case "error":
              settled = true;
              finishTerminal();
              importError.value = ev.error;
              lastFailedImportUrl.value = params.url;
              useAppStore().pushToast(`视频导入失败：${ev.error.message}`, "error");
              break;
          }
        },
      );
      if (!settled) {
        currentVideoJobId.value = receipt.job_id;
        if (cancelOnReceipt) await sendCancel(receipt.job_id);
      }
    } catch (e) {
      settled = true;
      finishTerminal();
      importError.value = toAppError(e);
      lastFailedImportUrl.value = params.url;
      useAppStore().pushToast(`视频导入失败：${importError.value.message}`, "error");
    }
  }

  async function cancelVideoImport(): Promise<void> {
    if (!importingVideo.value || cancellingVideoImport.value) return;
    if (currentVideoJobId.value) {
      cancellingVideoImport.value = true;
      cancelImportError.value = null;
      try {
        await ipc().cancelVideoImport({ job_id: currentVideoJobId.value });
      } catch {
        cancellingVideoImport.value = false;
        cancelImportError.value = "未能取消，仍在等待导入结果";
      }
      return;
    }
    await cancelActiveImport?.();
  }

  function startBackgroundVideoImport(params: {
    url: string;
    cookiesBrowser?: string | null;
    autoOrganize?: boolean;
    visuals?: NoteVisualOptions;
  }): void {
    if (importingVideo.value) return;
    readyNotification.value = null;
    const autoOrganize = params.autoOrganize ?? false;
    const app = useAppStore();
    void importVideo({
      url: params.url,
      cookiesBrowser: params.cookiesBrowser,
      onCompleted: async (session, usedSubtitles) => {
        pendingAutoOrganize.value = true;
        try {
          const history = useHistoryStore();
          await history.loadSessions(true);
          app.pushToast(
            usedSubtitles
              ? `已提取字幕并导入「${session.title}」`
              : `已离线转写并导入「${session.title}」`,
            "success",
          );
          if (autoOrganize && !configLoaded.value) {
            await loadConfig().catch(() => {});
          }
          if (!autoOrganize || !hasConfiguredProvider.value) {
            readyNotification.value = {
              sessionId: session.id,
              title: session.title,
              message: autoOrganize
                ? `《${session.title}》已导入，未配置 AI 模型，可稍后手动整理`
                : `《${session.title}》已导入完成`,
              tone: autoOrganize ? "warning" : "success",
              targetMode: "transcript",
            };
            return;
          }
          if (generating.value) {
            readyNotification.value = {
              sessionId: session.id,
              title: session.title,
              message: `《${session.title}》已导入，当前正忙于其他整理，可稍后手动整理`,
              tone: "warning",
              targetMode: "transcript",
            };
            return;
          }
          backgroundOrganizingSessionId.value = session.id;
          let completed = false;
          const finishUnfinished = (): void => {
            if (backgroundOrganizingSessionId.value === session.id) {
              backgroundOrganizingSessionId.value = null;
            }
            if (!completed) {
              readyNotification.value = {
                sessionId: session.id,
                title: session.title,
                message: `《${session.title}》已导入，AI 整理未完成`,
                tone: "warning",
                targetMode: "transcript",
              };
            }
          };
          try {
            await generateNote({
              sessionId: session.id,
              cookiesBrowser: params.cookiesBrowser ?? null,
              visuals: params.visuals,
              onCompleted: () => {
                completed = true;
                readyNotification.value = {
                  sessionId: session.id,
                  title: session.title,
                  message: `《${session.title}》图文笔记已整理完成`,
                  tone: "success",
                  targetMode: "ai",
                };
              },
              onFinished: finishUnfinished,
            });
          } catch {
            finishUnfinished();
          }
        } finally {
          pendingAutoOrganize.value = false;
        }
      },
    });
  }

  function dismissReadyNotification(): void {
    readyNotification.value = null;
  }

  async function appendAssetToLatestNote(
    sessionId: string,
    noteId: string,
    asset: AssetCaptureResult,
    successMessage: string,
  ): Promise<void> {
    const latest = (notesBySession.value[sessionId] ?? []).find((n) => n.note_id === noteId);
    if (!latest) {
      useAppStore().pushToast("原笔记已删除", "error");
      return;
    }
    const nextMd = `${latest.markdown.trimEnd()}\n\n![${asset.caption}](${asset.asset_url})\n`;
    await updateNote(latest, { markdown: nextMd });
    useAppStore().pushToast(successMessage, "success");
  }

  async function captureFrameAndAppend(
    note: SessionNoteRow,
    timestampMs: number,
    caption?: string,
    cookiesBrowser?: string | null,
  ): Promise<AssetCaptureResult> {
    if (capturingAssetTask.value || savingNote.value) {
      throw new Error("正在为当前笔记补图，请稍候");
    }
    const task: AssetCaptureTask = { noteId: note.note_id, kind: "frame" };
    capturingAssetTask.value = task;
    const { session_id: sessionId, note_id: noteId } = note;
    try {
      const asset = await ipc().captureVideoFrame({
        session_id: sessionId,
        timestamp_ms: timestampMs,
        caption: caption || "视频关键帧",
        cookies_browser:
          cookiesBrowser ?? sessionCookiesBySessionId.value[sessionId] ?? null,
      });
      await appendAssetToLatestNote(sessionId, noteId, asset, "已截取视频原画并插入笔记");
      return asset;
    } catch (e) {
      useAppStore().pushToast(`截取视频画面失败：${toAppError(e).message}`, "error");
      throw e;
    } finally {
      capturingAssetTask.value = null;
    }
  }

  async function generateImageAndAppend(
    note: SessionNoteRow,
    prompt: string,
    caption?: string,
  ): Promise<AssetCaptureResult> {
    if (capturingAssetTask.value || savingNote.value) {
      throw new Error("正在为当前笔记补图，请稍候");
    }
    const task: AssetCaptureTask = { noteId: note.note_id, kind: "image" };
    capturingAssetTask.value = task;
    const { session_id: sessionId, note_id: noteId } = note;
    try {
      const asset = await ipc().generateNoteImage({
        session_id: sessionId,
        prompt,
        caption: caption || "AI 概念配图",
      });
      await appendAssetToLatestNote(sessionId, noteId, asset, "AI 配图已生成并插入笔记");
      return asset;
    } catch (e) {
      useAppStore().pushToast(summarizeError(toAppError(e)).title, "error");
      throw e;
    } finally {
      capturingAssetTask.value = null;
    }
  }

  return {
    config,
    configLoaded,
    loadingConfig,
    configError,
    configSaving,
    testingConnection,
    lastTestResult,
    testRequestSeq,
    testTargetProfileId,
    testTargetSignature,
    configModalOpen,
    configModalInitialTab,
    configModalInitialProfileId,
    notesBySession,
    notesErrorBySession,
    loadingNotesBySession,
    loadingNotes,
    selectedNoteId,
    generating,
    generatingSessionId,
    currentJobId,
    streamingMarkdown,
    progressMessage,
    generateError,
    generateErrorSessionId,
    cancellingGeneration,
    cancelGenerationError,
    pendingCancelGenerationBeforeReceipt,
    savingNote,
    exportingNote,
    pendingNoteOverwrite,
    noteExportFailure,
    videoTools,
    importModalOpen,
    importingVideo,
    pendingAutoOrganize,
    importProgressMessage,
    importProgressPercent,
    importError,
    lastFailedImportUrl,
    cancellingVideoImport,
    cancelImportError,
    sessionCookiesBySessionId,
    visualOptions,
    visualOptionsTouched,
    capturingAsset,
    capturingAssetTask,
    readyNotification,
    backgroundOrganizingSessionId,
    drafts,
    draftForNote,
    setNoteDraft,
    clearNoteDraft,
    hasUnsavedDraft,
    dirtySourceDraftCount,
    hasActiveWork,
    activeProfile,
    hasConfiguredProvider,
    hasImageGen,
    notesForSession,
    loadConfig,
    saveConfig,
    testConnection,
    clearTestResult,
    profileSignature,
    loadNotes,
    generateNote,
    cancelGeneration,
    updateNote,
    toggleTaskInNote,
    toggleActionItemInNote,
    deleteNote,
    exportNote,
    confirmNoteOverwrite,
    retryChooseNoteExportLocation,
    cancelNoteOverwrite,
    dismissNoteExportFailure,
    openConfigModal,
    closeConfigModal,
    loadVideoTools,
    openImportModal,
    closeImportModal,
    importVideo,
    cancelVideoImport,
    startBackgroundVideoImport,
    dismissReadyNotification,
    setVisualOptions,
    syncImageGenDefault,
    captureFrameAndAppend,
    generateImageAndAppend,
  };
});
