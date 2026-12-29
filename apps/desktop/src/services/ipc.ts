import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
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

export interface UpdateInfo {
  current_version: string;
  version: string;
  body: string | null;
  date: string | null;
}

export type UpdateProgressEvent =
  | { event: "started"; content_length: number | null }
  | { event: "progress"; downloaded: number; content_length: number | null }
  | { event: "finished" }
  | { event: "installing" };

export interface IpcTransport {
  getBootstrap(): Promise<BootstrapPayload>;
  getStatus(): Promise<StatusPayload>;
  getBackgroundJobs(): Promise<AgentJobSummary[]>;
  listDevices(): Promise<DeviceInfo[]>;
  checkRuntime(): Promise<RuntimeStatus>;
  subscribe(req: SubscribeReq, onEvent: (ev: WireEvent) => void): Promise<SubscriptionAck>;
  unsubscribe(req: UnsubscribeReq): Promise<void>;
  startSession(req: StartSessionReq): Promise<OpReceipt>;
  pauseSession(req: SessionOpReq): Promise<OpReceipt>;
  resumeSession(req: ResumeSessionReq): Promise<OpReceipt>;
  stopSession(req: SessionOpReq): Promise<OpReceipt>;
  retrySave(): Promise<number>;
  exportUnsaved(req: ExportUnsavedReq): Promise<ExportReceipt>;
  discardUnsaved(): Promise<number>;
  ackRender(req: AckRenderReq): Promise<void>;
  listSessions(req: ListSessionsReq): Promise<SessionListPage>;
  renameSession(req: RenameSessionReq): Promise<SessionRow>;
  getSnapshot(req: GetSnapshotReq): Promise<SnapshotPage>;
  getChanges(req: GetChangesReq): Promise<WireEvent[]>;
  listRevisions(req: ListRevisionsReq): Promise<RevisionRow[]>;
  editSegment(req: EditSegmentReq): Promise<EditSegmentOutcome>;
  selectRevision(req: SelectRevisionReq): Promise<EditSegmentOutcome>;
  deleteSession(req: DeleteSessionReq): Promise<void>;
  pickExportTarget(req: PickExportTargetReq): Promise<PathGrant | null>;
  exportSession(req: ExportSessionReq): Promise<ExportReceipt>;
  pickModelSource(req: PickModelSourceReq): Promise<PathGrant | null>;
  listModels(): Promise<ModelInfo[]>;
  installModel(req: InstallModelReq, onProgress: (p: ModelProgress) => void): Promise<ModelJobState | null>;
  getModelJob(req: ModelJobReq): Promise<ModelJobState>;
  cancelModelJob(req: ModelJobReq): Promise<ModelJobState | null>;
  activateModel(req: ActivateModelReq): Promise<void>;
  getAiConfig(): Promise<AiConfig>;
  saveAiConfig(req: AiConfig): Promise<AiConfig>;
  testAiConnection(req: AiProviderProfile): Promise<AiConnectionTestResult>;
  listNotes(req: ListNotesReq): Promise<SessionNoteRow[]>;
  generateAiNote(
    req: GenerateAiNoteReq,
    onEvent: (ev: AiNoteStreamEvent) => void,
  ): Promise<AiJobReceipt>;
  cancelAiNote(req: CancelAiNoteReq): Promise<void>;
  updateNote(req: UpdateNoteReq): Promise<SessionNoteRow>;
  deleteNote(req: DeleteNoteReq): Promise<void>;
  exportNote(req: ExportNoteReq): Promise<ExportReceipt>;
  detectVideoTools(): Promise<VideoToolsStatus>;
  importVideo(
    req: ImportVideoReq,
    onEvent: (ev: VideoImportEvent) => void,
  ): Promise<AiJobReceipt>;
  cancelVideoImport(req: CancelVideoImportReq): Promise<void>;
  captureVideoFrame(req: CaptureVideoFrameReq): Promise<AssetCaptureResult>;
  generateNoteImage(req: GenerateNoteImageReq): Promise<AssetCaptureResult>;
  checkUpdate(): Promise<UpdateInfo | null>;
  downloadAndInstallUpdate(onProgress: (event: UpdateProgressEvent) => void): Promise<void>;
  confirmWindowClose(req?: ConfirmWindowCloseReq): Promise<void>;
  cancelWindowClose(req?: CancelWindowCloseReq): Promise<void>;
  releaseWindow(): Promise<boolean>;
  getAutostart(): Promise<boolean>;
  setAutostart(enabled: boolean): Promise<boolean>;
  onCloseRequested?(handler: (payload: CloseRequestedPayload) => void): Promise<() => void>;
  onPrepareRelease?(handler: () => void): Promise<() => void>;
  onExitFailed?(
    handler: (payload: ExitFailedPayload) => void,
  ): Promise<() => void>;
  onAutostartChanged?(handler: (enabled: boolean) => void): Promise<() => void>;
  onAgentChanged?(handler: (payload: AgentChangedPayload) => void): Promise<() => void>;
}

export interface ExitFailedPayload {
  message: string;
  unsaved_count: number;
}

interface RawEpochRow {
  session_id: string;
  epoch: number;
  start_ms: number;
  end_ms: number | null;
  end_reason: string | null;
}

type RawDurableData =
  | { event_kind: "committed"; segment: Extract<WireEvent, { type: "committed" }>["segment"] }
  | { event_kind: "revision"; change: Extract<WireEvent, { type: "revision" }>["change"] }
  | { event_kind: "session_changed"; session: Extract<WireEvent, { type: "session_changed" }>["session"] }
  | { event_kind: "timeline"; entry: Extract<WireEvent, { type: "timeline" }>["entry"] }
  | { event_kind: "gap"; gap: Extract<WireEvent, { type: "gap" }>["gap"] }
  | { event_kind: "epoch_changed"; epoch: RawEpochRow };

interface RawCommittedEvent {
  session_id: string;
  epoch?: number | null;
  seq: string;
  data: RawDurableData;
}

export function normalizeChangeEvent(raw: WireEvent | RawCommittedEvent): WireEvent {
  if ("type" in raw) return raw;
  const { session_id, seq, data, epoch } = raw;
  switch (data.event_kind) {
    case "committed":
      return {
        type: "committed",
        session_id,
        epoch: epoch ?? data.segment.epoch,
        seq,
        segment: data.segment,
      };
    case "revision":
      return { type: "revision", session_id, seq, change: data.change };
    case "session_changed":
      return { type: "session_changed", session_id, seq, session: data.session };
    case "timeline":
      return { type: "timeline", session_id, seq, entry: data.entry };
    case "gap":
      return { type: "gap", session_id, epoch: epoch ?? null, seq, gap: data.gap };
    case "epoch_changed": {
      const e = data.epoch;
      return {
        type: "timeline",
        session_id,
        seq,
        entry: {
          session_id,
          seq,
          kind: e.end_ms !== null ? "epoch_closed" : "epoch_opened",
          epoch: e.epoch,
          segment_id: null,
          rev: null,
          start_ms: e.start_ms,
          end_ms: e.end_ms ?? e.start_ms,
          reason: e.end_reason,
        },
      };
    }
  }
}

// Tauri command wrapper: command names and `{ req }` payloads mirror src/types/protocol.ts.
class TauriIpcTransport implements IpcTransport {
  getBootstrap(): Promise<BootstrapPayload> {
    return invoke<BootstrapPayload>("get_bootstrap");
  }

  getStatus(): Promise<StatusPayload> {
    return invoke<StatusPayload>("get_status");
  }

  getBackgroundJobs(): Promise<AgentJobSummary[]> {
    return invoke<AgentJobSummary[]>("get_background_jobs");
  }

  listDevices(): Promise<DeviceInfo[]> {
    return invoke<DeviceInfo[]>("list_devices");
  }

  checkRuntime(): Promise<RuntimeStatus> {
    return invoke<RuntimeStatus>("check_runtime");
  }

  subscribe(req: SubscribeReq, onEvent: (ev: WireEvent) => void): Promise<SubscriptionAck> {
    const channel = new Channel<WireEvent>(onEvent);
    return invoke<SubscriptionAck>("subscribe", { req, onEvent: channel });
  }

  unsubscribe(req: UnsubscribeReq): Promise<void> {
    return invoke<void>("unsubscribe", { req });
  }

  startSession(req: StartSessionReq): Promise<OpReceipt> {
    return invoke<OpReceipt>("start_session", { req });
  }

  pauseSession(req: SessionOpReq): Promise<OpReceipt> {
    return invoke<OpReceipt>("pause_session", { req });
  }

  resumeSession(req: ResumeSessionReq): Promise<OpReceipt> {
    return invoke<OpReceipt>("resume_session", { req });
  }

  stopSession(req: SessionOpReq): Promise<OpReceipt> {
    return invoke<OpReceipt>("stop_session", { req });
  }

  retrySave(): Promise<number> {
    return invoke<number>("retry_save");
  }

  exportUnsaved(req: ExportUnsavedReq): Promise<ExportReceipt> {
    return invoke<ExportReceipt>("export_unsaved", { req });
  }

  discardUnsaved(): Promise<number> {
    return invoke<number>("discard_unsaved");
  }

  ackRender(req: AckRenderReq): Promise<void> {
    return invoke<void>("ack_render", { req });
  }

  listSessions(req: ListSessionsReq): Promise<SessionListPage> {
    return invoke<SessionListPage>("list_sessions", { req });
  }

  renameSession(req: RenameSessionReq): Promise<SessionRow> {
    return invoke<SessionRow>("rename_session", { req });
  }

  getSnapshot(req: GetSnapshotReq): Promise<SnapshotPage> {
    return invoke<SnapshotPage>("get_snapshot", { req });
  }

  async getChanges(req: GetChangesReq): Promise<WireEvent[]> {
    const raw = await invoke<Array<WireEvent | RawCommittedEvent>>("get_changes", { req });
    return raw.map(normalizeChangeEvent);
  }

  listRevisions(req: ListRevisionsReq): Promise<RevisionRow[]> {
    return invoke<RevisionRow[]>("list_revisions", { req });
  }

  editSegment(req: EditSegmentReq): Promise<EditSegmentOutcome> {
    return invoke<EditSegmentOutcome>("edit_segment", { req });
  }

  selectRevision(req: SelectRevisionReq): Promise<EditSegmentOutcome> {
    return invoke<EditSegmentOutcome>("select_revision", { req });
  }

  deleteSession(req: DeleteSessionReq): Promise<void> {
    return invoke<void>("delete_session", { req });
  }

  async pickExportTarget(req: PickExportTargetReq): Promise<PathGrant | null> {
    const grant = await invoke<PathGrant | null>("pick_export_target", { req });
    return grant ?? null;
  }

  exportSession(req: ExportSessionReq): Promise<ExportReceipt> {
    return invoke<ExportReceipt>("export_session", { req });
  }

  async pickModelSource(req: PickModelSourceReq): Promise<PathGrant | null> {
    const grant = await invoke<PathGrant | null>("pick_model_source", { req });
    return grant ?? null;
  }

  listModels(): Promise<ModelInfo[]> {
    return invoke<ModelInfo[]>("list_models");
  }

  async installModel(
    req: InstallModelReq,
    onProgress: (p: ModelProgress) => void,
  ): Promise<ModelJobState | null> {
    const channel = new Channel<ModelProgress>(onProgress);
    const state = await invoke<ModelJobState | null>("install_model", { req, onProgress: channel });
    return state ?? null;
  }

  getModelJob(req: ModelJobReq): Promise<ModelJobState> {
    return invoke<ModelJobState>("get_model_job", { req });
  }

  async cancelModelJob(req: ModelJobReq): Promise<ModelJobState | null> {
    const state = await invoke<ModelJobState | null>("cancel_model_job", { req });
    return state ?? null;
  }

  async activateModel(req: ActivateModelReq): Promise<void> {
    await invoke("activate_model", { req });
  }

  getAiConfig(): Promise<AiConfig> {
    return invoke<AiConfig>("get_ai_config");
  }

  saveAiConfig(req: AiConfig): Promise<AiConfig> {
    return invoke<AiConfig>("save_ai_config", { req });
  }

  testAiConnection(req: AiProviderProfile): Promise<AiConnectionTestResult> {
    return invoke<AiConnectionTestResult>("test_ai_connection", { req });
  }

  listNotes(req: ListNotesReq): Promise<SessionNoteRow[]> {
    return invoke<SessionNoteRow[]>("list_notes", { req });
  }

  generateAiNote(
    req: GenerateAiNoteReq,
    onEvent: (ev: AiNoteStreamEvent) => void,
  ): Promise<AiJobReceipt> {
    const channel = new Channel<AiNoteStreamEvent>(onEvent);
    return invoke<AiJobReceipt>("generate_ai_note", { req, onEvent: channel });
  }

  cancelAiNote(req: CancelAiNoteReq): Promise<void> {
    return invoke<void>("cancel_ai_note", { req });
  }

  updateNote(req: UpdateNoteReq): Promise<SessionNoteRow> {
    return invoke<SessionNoteRow>("update_note", { req });
  }

  deleteNote(req: DeleteNoteReq): Promise<void> {
    return invoke<void>("delete_note", { req });
  }

  exportNote(req: ExportNoteReq): Promise<ExportReceipt> {
    return invoke<ExportReceipt>("export_note", { req });
  }

  detectVideoTools(): Promise<VideoToolsStatus> {
    return invoke<VideoToolsStatus>("detect_video_tools");
  }

  importVideo(
    req: ImportVideoReq,
    onEvent: (ev: VideoImportEvent) => void,
  ): Promise<AiJobReceipt> {
    const channel = new Channel<VideoImportEvent>(onEvent);
    return invoke<AiJobReceipt>("import_video", { req, onEvent: channel });
  }

  cancelVideoImport(req: CancelVideoImportReq): Promise<void> {
    return invoke<void>("cancel_video_import", { req });
  }

  captureVideoFrame(req: CaptureVideoFrameReq): Promise<AssetCaptureResult> {
    return invoke<AssetCaptureResult>("capture_video_frame", { req });
  }

  generateNoteImage(req: GenerateNoteImageReq): Promise<AssetCaptureResult> {
    return invoke<AssetCaptureResult>("generate_note_image", { req });
  }

  async checkUpdate(): Promise<UpdateInfo | null> {
    const info = await invoke<UpdateInfo | null>("check_update");
    return info ?? null;
  }

  async downloadAndInstallUpdate(
    onProgress: (event: UpdateProgressEvent) => void,
  ): Promise<void> {
    const channel = new Channel<UpdateProgressEvent>(onProgress);
    await invoke<void>("download_and_install_update", { onProgress: channel });
  }

  confirmWindowClose(req?: ConfirmWindowCloseReq): Promise<void> {
    return invoke<void>("confirm_window_close", { req: req ?? null });
  }

  cancelWindowClose(req?: CancelWindowCloseReq): Promise<void> {
    return invoke<void>("cancel_window_close", { req: req ?? null });
  }

  releaseWindow(): Promise<boolean> {
    return invoke<boolean>("release_window");
  }

  getAutostart(): Promise<boolean> {
    return invoke<boolean>("get_autostart");
  }

  setAutostart(enabled: boolean): Promise<boolean> {
    return invoke<boolean>("set_autostart", { enabled });
  }

  onCloseRequested(handler: (payload: CloseRequestedPayload) => void): Promise<() => void> {
    return listen<CloseRequestedPayload>("app:close_requested", (event) =>
      handler(event.payload ?? {}),
    );
  }

  onPrepareRelease(handler: () => void): Promise<() => void> {
    return listen("app:prepare_release", () => handler());
  }

  onExitFailed(
    handler: (payload: ExitFailedPayload) => void,
  ): Promise<() => void> {
    return listen<ExitFailedPayload>("app:exit_failed", (event) => handler(event.payload));
  }

  onAutostartChanged(handler: (enabled: boolean) => void): Promise<() => void> {
    return listen<boolean>("app:autostart_changed", (event) => handler(event.payload));
  }

  onAgentChanged(handler: (payload: AgentChangedPayload) => void): Promise<() => void> {
    return listen<AgentChangedPayload>("app:agent_changed", (event) => handler(event.payload));
  }
}

let transport: IpcTransport | null = null;

export function setIpcTransport(next: IpcTransport | null): void {
  transport = next;
}

export function getIpcTransport(): IpcTransport {
  if (!transport) transport = new TauriIpcTransport();
  return transport;
}

export function ipc(): IpcTransport {
  return getIpcTransport();
}
