import type { ExitFailedPayload, IpcTransport, UpdateInfo, UpdateProgressEvent } from "@/services/ipc";
import type {
  AckRenderReq,
  AgentChangedPayload,
  AgentJobSummary,
  ActivateModelReq,
  AiConfig,
  AiConnectionTestResult,
  AiJobReceipt,
  AiNoteStreamEvent,
  AiProviderProfile,
  AssetCaptureResult,
  BootstrapPayload,
  CancelAiNoteReq,
  CancelVideoImportReq,
  CancelWindowCloseReq,
  CloseRequestedPayload,
  ConfirmWindowCloseReq,
  CaptureVideoFrameReq,
  DeleteNoteReq,
  DeleteSessionReq,
  DeviceInfo,
  EditSegmentOutcome,
  EditSegmentReq,
  ExportNoteReq,
  ExportReceipt,
  ExportSessionReq,
  ExportUnsavedReq,
  GenerateAiNoteReq,
  GenerateNoteImageReq,
  GetChangesReq,
  GetSnapshotReq,
  ImportVideoReq,
  InstallModelReq,
  ListNotesReq,
  ListRevisionsReq,
  ListSessionsReq,
  ModelInfo,
  ModelJobReq,
  ModelJobState,
  ModelProgress,
  OpReceipt,
  PathGrant,
  PickExportTargetReq,
  PickModelSourceReq,
  RenameSessionReq,
  ResumeSessionReq,
  RevisionRow,
  RuntimeStatus,
  SelectRevisionReq,
  SessionListPage,
  SessionNoteRow,
  SessionOpReq,
  SessionRow,
  SnapshotPage,
  StartSessionReq,
  StatusPayload,
  SubscribeReq,
  SubscriptionAck,
  UnsubscribeReq,
  UpdateNoteReq,
  VideoImportEvent,
  VideoToolsStatus,
  WireEvent,
} from "@/types/protocol";
import {
  SESSION_ID,
  makeBootstrap,
  makeDevice,
  makeProgress,
  makeRuntime,
  makeStatus,
  makeSubscriptionAck,
} from "./fixtures";

export class MockTransport implements IpcTransport {
  bootstrapPayload: BootstrapPayload = makeBootstrap();
  statusPayload: StatusPayload = makeStatus();
  devicesList: DeviceInfo[] = [makeDevice()];
  runtimeStatus: RuntimeStatus = makeRuntime();
  subscriptionAck: SubscriptionAck = makeSubscriptionAck();

  subscribeRequests: SubscribeReq[] = [];
  subscribeCallbacks: Array<(ev: WireEvent) => void> = [];
  unsubscribeRequests: UnsubscribeReq[] = [];
  ackRenderRequests: AckRenderReq[] = [];

  startSessionRequests: StartSessionReq[] = [];
  pauseSessionRequests: SessionOpReq[] = [];
  resumeSessionRequests: ResumeSessionReq[] = [];
  stopSessionRequests: SessionOpReq[] = [];
  retrySaveCalls = 0;
  discardUnsavedCalls = 0;

  snapshotQueue: SnapshotPage[] = [];
  getSnapshotRequests: GetSnapshotReq[] = [];
  changesResponses: WireEvent[][] = [];
  getChangesRequests: GetChangesReq[] = [];

  sessionListQueue: SessionListPage[] = [];
  listSessionsRequests: ListSessionsReq[] = [];
  renameSessionImpl: ((req: RenameSessionReq) => Promise<SessionRow>) | null = null;
  renameSessionRequests: RenameSessionReq[] = [];
  revisionsByKey: Record<string, RevisionRow[]> = {};
  listRevisionsRequests: ListRevisionsReq[] = [];
  editSegmentImpl: ((req: EditSegmentReq) => Promise<EditSegmentOutcome>) | null = null;
  editSegmentRequests: EditSegmentReq[] = [];
  selectRevisionImpl: ((req: SelectRevisionReq) => Promise<EditSegmentOutcome>) | null = null;
  selectRevisionRequests: SelectRevisionReq[] = [];
  deleteSessionRequests: DeleteSessionReq[] = [];

  exportTargetQueue: Array<PathGrant | null> = [];
  pickExportTargetRequests: PickExportTargetReq[] = [];
  exportSessionImpl: ((req: ExportSessionReq) => Promise<ExportReceipt>) | null = null;
  exportSessionRequests: ExportSessionReq[] = [];
  exportUnsavedImpl: ((req: ExportUnsavedReq) => Promise<ExportReceipt>) | null = null;
  exportUnsavedRequests: ExportUnsavedReq[] = [];

  modelSourceQueue: Array<PathGrant | null> = [];
  pickModelSourceRequests: PickModelSourceReq[] = [];
  modelsResponses: ModelInfo[][] = [];
  listModelsCalls = 0;
  installModelImpl:
    | ((
        req: InstallModelReq,
        onProgress: (progress: ModelProgress) => void,
      ) => Promise<ModelJobState | null>)
    | null = null;
  installModelRequests: InstallModelReq[] = [];
  getModelJobImpl: ((req: ModelJobReq) => Promise<ModelJobState>) | null = null;
  getModelJobRequests: ModelJobReq[] = [];
  cancelModelJobImpl: ((req: ModelJobReq) => Promise<ModelJobState | null>) | null = null;
  cancelModelJobRequests: ModelJobReq[] = [];
  activateModelRequests: ActivateModelReq[] = [];
  aiConfig: AiConfig = {
    active_profile_id: null,
    default_template: "auto",
    auto_rename_unnamed: true,
    profiles: [],
  };
  notesBySession: Record<string, SessionNoteRow[]> = {};
  generateAiNoteImpl:
    | ((req: GenerateAiNoteReq, onEvent: (ev: AiNoteStreamEvent) => void) => Promise<AiJobReceipt>)
    | null = null;
  cancelAiNoteRequests: CancelAiNoteReq[] = [];
  updateNoteRequests: UpdateNoteReq[] = [];
  deleteNoteRequests: DeleteNoteReq[] = [];
  exportNoteImpl: ((req: ExportNoteReq) => Promise<ExportReceipt>) | null = null;
  exportNoteRequests: ExportNoteReq[] = [];
  updateInfo: UpdateInfo | null = null;
  checkUpdateImpl: (() => Promise<UpdateInfo | null>) | null = null;
  checkUpdateCalls = 0;
  downloadUpdateImpl:
    | ((onProgress: (event: UpdateProgressEvent) => void) => Promise<void>)
    | null = null;
  downloadUpdateCalls = 0;
  confirmWindowCloseCalls = 0;
  confirmWindowCloseRequests: ConfirmWindowCloseReq[] = [];
  cancelWindowCloseRequests: CancelWindowCloseReq[] = [];
  releaseWindowCalls = 0;
  releaseWindowResult = true;
  autostartEnabled = false;
  autostartGetCalls = 0;
  autostartSetRequests: boolean[] = [];
  autostartGetImpl: (() => Promise<boolean>) | null = null;
  autostartSetImpl: ((enabled: boolean) => Promise<boolean>) | null = null;
  closeRequestHandlers = new Set<(payload: CloseRequestedPayload) => void>();
  prepareReleaseHandlers = new Set<() => void>();
  exitFailedHandlers = new Set<(payload: ExitFailedPayload) => void>();
  autostartChangedHandlers = new Set<(enabled: boolean) => void>();

  emitCloseRequested(payload: CloseRequestedPayload = { source: "gui" }): void {
    for (const handler of [...this.closeRequestHandlers]) handler(payload);
  }

  emitPrepareRelease(): void {
    for (const handler of [...this.prepareReleaseHandlers]) handler();
  }

  emitExitFailed(payload: ExitFailedPayload): void {
    for (const handler of [...this.exitFailedHandlers]) handler(payload);
  }

  emitAutostartChanged(enabled: boolean): void {
    this.autostartEnabled = enabled;
    for (const handler of [...this.autostartChangedHandlers]) handler(enabled);
  }

  subscribePendingSnapshots?: () => void;

  bootstrapImpl: (() => Promise<BootstrapPayload>) | null = null;
  statusImpl: (() => Promise<StatusPayload>) | null = null;

  async getBootstrap(): Promise<BootstrapPayload> {
    if (this.bootstrapImpl) return this.bootstrapImpl();
    return this.bootstrapPayload;
  }

  async getStatus(): Promise<StatusPayload> {
    if (this.statusImpl) return this.statusImpl();
    return this.statusPayload;
  }

  backgroundJobs: AgentJobSummary[] = [];
  backgroundJobsImpl: (() => Promise<AgentJobSummary[]>) | null = null;
  getBackgroundJobsCalls = 0;
  agentChangedHandlers = new Set<(payload: AgentChangedPayload) => void>();

  emitAgentChanged(payload: AgentChangedPayload): void {
    for (const handler of [...this.agentChangedHandlers]) handler(payload);
  }

  async getBackgroundJobs(): Promise<AgentJobSummary[]> {
    this.getBackgroundJobsCalls += 1;
    if (this.backgroundJobsImpl) return this.backgroundJobsImpl();
    return [...this.backgroundJobs];
  }

  async onAgentChanged(
    handler: (payload: AgentChangedPayload) => void,
  ): Promise<() => void> {
    this.agentChangedHandlers.add(handler);
    return () => {
      this.agentChangedHandlers.delete(handler);
    };
  }

  async listDevices(): Promise<DeviceInfo[]> {
    return this.devicesList;
  }

  async checkRuntime(): Promise<RuntimeStatus> {
    return this.runtimeStatus;
  }

  async subscribe(
    req: SubscribeReq,
    onEvent: (ev: WireEvent) => void,
  ): Promise<SubscriptionAck> {
    this.subscribeRequests.push(req);
    this.subscribeCallbacks.push(onEvent);
    return { ...this.subscriptionAck };
  }

  async unsubscribe(req: UnsubscribeReq): Promise<void> {
    this.unsubscribeRequests.push(req);
  }

  async startSession(req: StartSessionReq): Promise<OpReceipt> {
    this.startSessionRequests.push(req);
    return {
      request_id: req.request_id,
      session_id: SESSION_ID,
      generation: 1,
      state: "live",
    };
  }

  async pauseSession(req: SessionOpReq): Promise<OpReceipt> {
    this.pauseSessionRequests.push(req);
    return {
      request_id: req.request_id,
      session_id: req.session_id,
      generation: req.generation,
      state: "paused",
    };
  }

  async resumeSession(req: ResumeSessionReq): Promise<OpReceipt> {
    this.resumeSessionRequests.push(req);
    return {
      request_id: req.request_id,
      session_id: req.session_id,
      generation: req.generation,
      state: "live",
    };
  }

  async stopSession(req: SessionOpReq): Promise<OpReceipt> {
    this.stopSessionRequests.push(req);
    return {
      request_id: req.request_id,
      session_id: req.session_id,
      generation: req.generation,
      state: "stopping",
    };
  }

  async retrySave(): Promise<number> {
    this.retrySaveCalls += 1;
    return 0;
  }

  async exportUnsaved(req: ExportUnsavedReq): Promise<ExportReceipt> {
    this.exportUnsavedRequests.push(req);
    if (this.exportUnsavedImpl) return this.exportUnsavedImpl(req);
    return {
      path: "C:\\exports\\unsaved.txt",
      format: "txt",
      last_seq: "0",
      segment_count: 0,
    };
  }

  async discardUnsaved(): Promise<number> {
    this.discardUnsavedCalls += 1;
    return 0;
  }

  async ackRender(req: AckRenderReq): Promise<void> {
    this.ackRenderRequests.push(req);
  }

  async listSessions(req: ListSessionsReq): Promise<SessionListPage> {
    this.listSessionsRequests.push(req);
    return this.sessionListQueue.shift() ?? { sessions: [], next_cursor: null };
  }

  async renameSession(req: RenameSessionReq): Promise<SessionRow> {
    this.renameSessionRequests.push(req);
    if (this.renameSessionImpl) return this.renameSessionImpl(req);
    return {
      ...makeBootstrap().models[0] ? {
        id: req.session_id,
        title: req.title.trim(),
        started_utc: "2026-12-01T10:00:00Z",
        ended_utc: "2026-12-01T10:05:00Z",
        status: "completed" as const,
        model_id: "sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25",
        model_version: "2026-03-25-68818b23",
        precision: "int8" as const,
        backend: "cuda" as const,
        last_seq: "2",
        last_committed_ms: 1000,
        segment_count: 1,
        gap_count: 0,
        end_reason: "stop",
        preview_text: null,
      } : null!,
    };
  }

  async getSnapshot(req: GetSnapshotReq): Promise<SnapshotPage> {
    this.getSnapshotRequests.push(req);
    const page = this.snapshotQueue.shift();
    if (!page) throw new Error("MockTransport: no snapshot queued");
    return page;
  }

  async getChanges(req: GetChangesReq): Promise<WireEvent[]> {
    this.getChangesRequests.push(req);
    return this.changesResponses.shift() ?? [];
  }

  async listRevisions(req: ListRevisionsReq): Promise<RevisionRow[]> {
    this.listRevisionsRequests.push(req);
    return this.revisionsByKey[`${req.session_id}:${req.segment_id}`] ?? [];
  }

  async editSegment(req: EditSegmentReq): Promise<EditSegmentOutcome> {
    this.editSegmentRequests.push(req);
    if (!this.editSegmentImpl) throw new Error("MockTransport: editSegment not configured");
    return this.editSegmentImpl(req);
  }

  async selectRevision(req: SelectRevisionReq): Promise<EditSegmentOutcome> {
    this.selectRevisionRequests.push(req);
    if (!this.selectRevisionImpl) {
      throw new Error("MockTransport: selectRevision not configured");
    }
    return this.selectRevisionImpl(req);
  }

  async deleteSession(req: DeleteSessionReq): Promise<void> {
    this.deleteSessionRequests.push(req);
  }

  async pickExportTarget(req: PickExportTargetReq): Promise<PathGrant | null> {
    this.pickExportTargetRequests.push(req);
    return this.exportTargetQueue.shift() ?? null;
  }

  async exportSession(req: ExportSessionReq): Promise<ExportReceipt> {
    this.exportSessionRequests.push(req);
    if (this.exportSessionImpl) return this.exportSessionImpl(req);
    return {
      path: "C:\\exports\\out",
      format: req.format,
      last_seq: req.expected_last_seq ?? "0",
      segment_count: 0,
    };
  }

  async pickModelSource(req: PickModelSourceReq): Promise<PathGrant | null> {
    this.pickModelSourceRequests.push(req);
    return this.modelSourceQueue.shift() ?? null;
  }

  async listModels(): Promise<ModelInfo[]> {
    this.listModelsCalls += 1;
    if (this.modelsResponses.length === 0) return this.bootstrapPayload.models;
    if (this.modelsResponses.length === 1) return this.modelsResponses[0];
    return this.modelsResponses.shift() ?? this.bootstrapPayload.models;
  }

  async installModel(
    req: InstallModelReq,
    onProgress: (progress: ModelProgress) => void,
  ): Promise<ModelJobState | null> {
    this.installModelRequests.push(req);
    if (this.installModelImpl) return this.installModelImpl(req, onProgress);
    return makeProgress({ phase: "completed", total: 100, bytes: 100 });
  }

  async getModelJob(req: ModelJobReq): Promise<ModelJobState> {
    this.getModelJobRequests.push(req);
    if (!this.getModelJobImpl) throw new Error("MockTransport: getModelJob not configured");
    return this.getModelJobImpl(req);
  }

  async cancelModelJob(req: ModelJobReq): Promise<ModelJobState | null> {
    this.cancelModelJobRequests.push(req);
    if (this.cancelModelJobImpl) return this.cancelModelJobImpl(req);
    return null;
  }

  async activateModel(req: ActivateModelReq): Promise<void> {
    this.activateModelRequests.push(req);
  }

  async getAiConfig(): Promise<AiConfig> {
    return structuredClone(this.aiConfig);
  }

  async saveAiConfig(req: AiConfig): Promise<AiConfig> {
    this.aiConfig = structuredClone(req);
    return structuredClone(this.aiConfig);
  }

  async testAiConnection(req: AiProviderProfile): Promise<AiConnectionTestResult> {
    return { ok: true, latency_ms: 42, model: req.model, message: "连接成功（42 ms）" };
  }

  async listNotes(req: ListNotesReq): Promise<SessionNoteRow[]> {
    return [...(this.notesBySession[req.session_id] ?? [])];
  }

  async generateAiNote(
    req: GenerateAiNoteReq,
    onEvent: (ev: AiNoteStreamEvent) => void,
  ): Promise<AiJobReceipt> {
    if (this.generateAiNoteImpl) return this.generateAiNoteImpl(req, onEvent);
    return { job_id: "ai-mock-1" };
  }

  async cancelAiNote(req: CancelAiNoteReq): Promise<void> {
    this.cancelAiNoteRequests.push(req);
  }

  async updateNote(req: UpdateNoteReq): Promise<SessionNoteRow> {
    this.updateNoteRequests.push(req);
    for (const list of Object.values(this.notesBySession)) {
      const idx = list.findIndex((n) => n.note_id === req.note_id);
      if (idx >= 0) {
        const updated: SessionNoteRow = {
          ...list[idx],
          title: req.title ?? list[idx].title,
          summary: req.summary ?? list[idx].summary,
          markdown: req.markdown,
          structured: req.structured ?? list[idx].structured,
        };
        list[idx] = updated;
        return updated;
      }
    }
    throw new Error("MockTransport: note not found");
  }

  async deleteNote(req: DeleteNoteReq): Promise<void> {
    this.deleteNoteRequests.push(req);
    for (const [sid, list] of Object.entries(this.notesBySession)) {
      this.notesBySession[sid] = list.filter((n) => n.note_id !== req.note_id);
    }
  }

  async exportNote(req: ExportNoteReq): Promise<ExportReceipt> {
    this.exportNoteRequests.push(req);
    if (this.exportNoteImpl) return this.exportNoteImpl(req);
    return {
      path: "C:\\exports\\note.md",
      format: "markdown",
      last_seq: "1",
      segment_count: 1,
    };
  }

  async detectVideoTools(): Promise<VideoToolsStatus> {
    return { yt_dlp_path: "yt-dlp", ffmpeg_path: "ffmpeg", magpie_path: "magpie" };
  }

  async importVideo(
    _req: ImportVideoReq,
    onEvent: (ev: VideoImportEvent) => void,
  ): Promise<AiJobReceipt> {
    onEvent({
      type: "progress",
      job_id: "vidjob-mock-1",
      stage: "extracting",
      message: "正在解析字幕",
      percent: 50,
    });
    onEvent({
      type: "completed",
      job_id: "vidjob-mock-1",
      session: {
        id: "sess-video-mock",
        title: "Mock 视频",
        started_utc: "2026-12-27T12:00:00Z",
        ended_utc: "2026-12-27T12:05:00Z",
        status: "completed",
        model_id: "video-subtitle-import",
        model_version: "yt-dlp",
        precision: "int8",
        backend: "cpu",
        last_seq: "12",
        last_committed_ms: 180_000,
        segment_count: 12,
        gap_count: 0,
        end_reason: "video_subtitle",
        preview_text: "Mock 视频字幕预览",
        source_url: _req.url,
        source_platform: "youtube",
      },
      used_subtitles: true,
    });
    return { job_id: "vidjob-mock-1" };
  }

  async cancelVideoImport(_req: CancelVideoImportReq): Promise<void> {}

  async captureVideoFrame(req: CaptureVideoFrameReq): Promise<AssetCaptureResult> {
    return {
      asset_url: `localscribe-asset://${req.session_id}/frame_${req.timestamp_ms}.jpg`,
      local_path: `frame_${req.timestamp_ms}.jpg`,
      caption: req.caption ?? "视频关键帧",
    };
  }

  async generateNoteImage(req: GenerateNoteImageReq): Promise<AssetCaptureResult> {
    return {
      asset_url: `localscribe-asset://${req.session_id}/ai_mock.png`,
      local_path: "ai_mock.png",
      caption: req.caption ?? "AI 配图",
    };
  }

  async checkUpdate(): Promise<UpdateInfo | null> {
    this.checkUpdateCalls += 1;
    if (this.checkUpdateImpl) return this.checkUpdateImpl();
    return this.updateInfo;
  }

  async downloadAndInstallUpdate(
    onProgress: (event: UpdateProgressEvent) => void,
  ): Promise<void> {
    this.downloadUpdateCalls += 1;
    if (this.downloadUpdateImpl) return this.downloadUpdateImpl(onProgress);
  }

  async confirmWindowClose(req?: ConfirmWindowCloseReq): Promise<void> {
    this.confirmWindowCloseCalls += 1;
    this.confirmWindowCloseRequests.push(req ?? {});
  }

  async cancelWindowClose(req?: CancelWindowCloseReq): Promise<void> {
    this.cancelWindowCloseRequests.push(req ?? {});
  }

  async releaseWindow(): Promise<boolean> {
    this.releaseWindowCalls += 1;
    return this.releaseWindowResult;
  }

  async getAutostart(): Promise<boolean> {
    this.autostartGetCalls += 1;
    if (this.autostartGetImpl) return this.autostartGetImpl();
    return this.autostartEnabled;
  }

  async setAutostart(enabled: boolean): Promise<boolean> {
    this.autostartSetRequests.push(enabled);
    if (this.autostartSetImpl) return this.autostartSetImpl(enabled);
    this.autostartEnabled = enabled;
    return enabled;
  }

  async onCloseRequested(
    handler: (payload: CloseRequestedPayload) => void,
  ): Promise<() => void> {
    this.closeRequestHandlers.add(handler);
    return () => {
      this.closeRequestHandlers.delete(handler);
    };
  }

  async onPrepareRelease(handler: () => void): Promise<() => void> {
    this.prepareReleaseHandlers.add(handler);
    return () => {
      this.prepareReleaseHandlers.delete(handler);
    };
  }

  async onExitFailed(
    handler: (payload: ExitFailedPayload) => void,
  ): Promise<() => void> {
    this.exitFailedHandlers.add(handler);
    return () => {
      this.exitFailedHandlers.delete(handler);
    };
  }

  async onAutostartChanged(
    handler: (enabled: boolean) => void,
  ): Promise<() => void> {
    this.autostartChangedHandlers.add(handler);
    return () => {
      this.autostartChangedHandlers.delete(handler);
    };
  }
}
