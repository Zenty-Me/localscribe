import type { IpcTransport } from "@/services/ipc";
import type {
  AckRenderReq,
  ActivateModelReq,
  BootstrapPayload,
  DeleteSessionReq,
  DeviceInfo,
  EditSegmentOutcome,
  EditSegmentReq,
  ExportReceipt,
  ExportSessionReq,
  ExportUnsavedReq,
  GetChangesReq,
  GetSnapshotReq,
  InstallModelReq,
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
  SessionOpReq,
  SessionRow,
  SnapshotPage,
  StartSessionReq,
  StatusPayload,
  SubscribeReq,
  SubscriptionAck,
  UnsubscribeReq,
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

  subscribePendingSnapshots?: () => void;

  async getBootstrap(): Promise<BootstrapPayload> {
    return this.bootstrapPayload;
  }

  async getStatus(): Promise<StatusPayload> {
    return this.statusPayload;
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
}
