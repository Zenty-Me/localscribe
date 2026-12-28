use serde::{Deserialize, Serialize};

use crate::{
    asr::{InferenceBackend, ModelInfo, Precision, RuntimeStatus},
    audio::{DeviceChoice, GapEvent},
    error::AppError,
    storage::{CommittedEvent, DurableEvent, RevisionChange, SegmentRow, SessionRow, TimelineEntry},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Loading,
    Live,
    Pausing,
    Paused,
    Stopping,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunKey {
    pub session_id: String,
    pub epoch: u32,
    pub generation: u64,
}

fn default_playback_speed_x100() -> u16 {
    100
}

pub const DEFAULT_SILENCE_TIMEOUT_MS: u64 = 300_000;

pub fn default_silence_timeout_ms() -> u64 {
    DEFAULT_SILENCE_TIMEOUT_MS
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StartSessionConfig {
    pub device: DeviceChoice,
    pub model_id: String,
    pub precision: Precision,
    pub asr_threads: u16,
    #[serde(default = "default_playback_speed_x100")]
    pub playback_speed_x100: u16,
    #[serde(default = "default_silence_timeout_ms")]
    pub silence_timeout_ms: u64,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AudioLevel {
    pub rms: f32,
    pub peak: f32,
    pub speech_prob: f32,
    pub speech_active: bool,
    pub no_signal: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionMetrics {
    pub elapsed_ms: u64,
    pub raw_queue_ms: u64,
    pub pcm_queue_ms: u64,
    pub dropped_frames: u64,
    pub gap_count: u64,
    pub total_gap_ms: u64,
    pub decode_rtf: f32,
    pub last_first_token_ms: Option<u64>,
    pub backend: InferenceBackend,
    pub model_ready: bool,
    pub saved_segments: u64,
    pub unsaved_segments: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PartialCaption {
    pub session_id: String,
    pub epoch: u32,
    pub generation: u64,
    pub segment_id: String,
    pub update: u32,
    pub start_ms: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OpReceipt {
    pub request_id: String,
    pub session_id: String,
    pub generation: u64,
    pub state: SessionState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StoppedSummary {
    pub session_id: String,
    pub generation: u64,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
    pub saved_count: u64,
    pub gap_count: u64,
    pub gap_ms: u64,
    pub unsaved_count: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ActiveSessionInfo {
    pub session_id: String,
    pub generation: u64,
    pub epoch: u32,
    pub device_id: String,
    pub device_name: String,
    pub model_id: String,
    pub precision: Precision,
    pub backend: InferenceBackend,
    pub state: SessionState,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
    pub unsaved_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct BootstrapPayload {
    pub protocol_version: u32,
    pub client_id: String,
    pub state: SessionState,
    pub active: Option<ActiveSessionInfo>,
    pub runtime: RuntimeStatus,
    pub models: Vec<ModelInfo>,
    pub recovered_sessions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct StatusPayload {
    pub state: SessionState,
    pub active: Option<ActiveSessionInfo>,
    pub current_partial: Option<PartialCaption>,
    pub metrics: Option<SessionMetrics>,
    pub unsaved_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SubscriptionAck {
    pub subscription_id: String,
    pub state: SessionState,
    pub active: Option<ActiveSessionInfo>,
    pub current_partial: Option<PartialCaption>,
    #[serde(with = "crate::seq_serde")]
    pub last_seq: u64,
}

/// Internal session event emitted by SessionController.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    Durable(CommittedEvent),
    State {
        run: Option<RunKey>,
        version: u64,
        state: SessionState,
        device_name: Option<String>,
        reason: Option<String>,
    },
    Stopped(StoppedSummary),
    Partial(PartialCaption),
    PartialCleared {
        run: RunKey,
        segment_id: String,
    },
    Meter {
        run: RunKey,
        level: AudioLevel,
    },
    Metrics {
        run: RunKey,
        metrics: SessionMetrics,
    },
    SessionDeleted {
        session_id: String,
    },
    Error {
        run: Option<RunKey>,
        error: AppError,
    },
    ResyncRequired {
        session_id: Option<String>,
    },
}

/// Flattened wire event serialized over Tauri Channel to Vue 3.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WireEvent {
    Partial {
        session_id: String,
        epoch: u32,
        generation: u64,
        segment_id: String,
        update: u32,
        start_ms: u64,
        text: String,
    },
    PartialCleared {
        session_id: String,
        epoch: u32,
        generation: u64,
        segment_id: String,
    },
    Committed {
        session_id: String,
        epoch: u32,
        #[serde(with = "crate::seq_serde")]
        seq: u64,
        segment: SegmentRow,
    },
    Revision {
        session_id: String,
        #[serde(with = "crate::seq_serde")]
        seq: u64,
        change: RevisionChange,
    },
    SessionChanged {
        session_id: String,
        #[serde(with = "crate::seq_serde")]
        seq: u64,
        session: SessionRow,
    },
    Timeline {
        session_id: String,
        #[serde(with = "crate::seq_serde")]
        seq: u64,
        entry: TimelineEntry,
    },
    Gap {
        session_id: String,
        epoch: Option<u32>,
        #[serde(with = "crate::seq_serde")]
        seq: u64,
        gap: GapEvent,
    },
    State {
        session_id: Option<String>,
        epoch: Option<u32>,
        generation: Option<u64>,
        version: u64,
        state: SessionState,
        device_name: Option<String>,
        reason: Option<String>,
    },
    Stopped {
        summary: StoppedSummary,
    },
    Meter {
        session_id: String,
        generation: u64,
        level: AudioLevel,
    },
    Metrics {
        session_id: String,
        generation: u64,
        metrics: SessionMetrics,
    },
    SessionDeleted {
        session_id: String,
    },
    Error {
        session_id: Option<String>,
        generation: Option<u64>,
        error: AppError,
    },
    ResyncRequired {
        session_id: Option<String>,
    },
}

impl From<SessionEvent> for WireEvent {
    fn from(ev: SessionEvent) -> Self {
        match ev {
            SessionEvent::Partial(p) => WireEvent::Partial {
                session_id: p.session_id,
                epoch: p.epoch,
                generation: p.generation,
                segment_id: p.segment_id,
                update: p.update,
                start_ms: p.start_ms,
                text: p.text,
            },
            SessionEvent::PartialCleared { run, segment_id } => WireEvent::PartialCleared {
                session_id: run.session_id,
                epoch: run.epoch,
                generation: run.generation,
                segment_id,
            },
            SessionEvent::Durable(c) => match c.data {
                DurableEvent::Committed { segment } => WireEvent::Committed {
                    session_id: c.session_id,
                    epoch: c.epoch.unwrap_or(segment.epoch),
                    seq: c.seq,
                    segment,
                },
                DurableEvent::Revision { change } => WireEvent::Revision {
                    session_id: c.session_id,
                    seq: c.seq,
                    change,
                },
                DurableEvent::SessionChanged { session } => WireEvent::SessionChanged {
                    session_id: c.session_id,
                    seq: c.seq,
                    session,
                },
                DurableEvent::Gap { gap } => WireEvent::Gap {
                    session_id: c.session_id,
                    epoch: c.epoch,
                    seq: c.seq,
                    gap,
                },
                DurableEvent::Timeline { entry } => WireEvent::Timeline {
                    session_id: c.session_id,
                    seq: c.seq,
                    entry,
                },
                DurableEvent::EpochChanged { epoch } => WireEvent::Timeline {
                    session_id: c.session_id,
                    seq: c.seq,
                    entry: TimelineEntry {
                        session_id: epoch.session_id,
                        seq: c.seq,
                        kind: if epoch.end_ms.is_some() {
                            crate::storage::TimelineEventKind::EpochClosed
                        } else {
                            crate::storage::TimelineEventKind::EpochOpened
                        },
                        epoch: Some(epoch.epoch),
                        segment_id: None,
                        rev: None,
                        start_ms: epoch.start_ms,
                        end_ms: epoch.end_ms.unwrap_or(epoch.start_ms),
                        reason: epoch.end_reason,
                    },
                },
            },
            SessionEvent::State {
                run,
                version,
                state,
                device_name,
                reason,
            } => WireEvent::State {
                session_id: run.as_ref().map(|r| r.session_id.clone()),
                epoch: run.as_ref().map(|r| r.epoch),
                generation: run.as_ref().map(|r| r.generation),
                version,
                state,
                device_name,
                reason,
            },
            SessionEvent::Stopped(summary) => WireEvent::Stopped { summary },
            SessionEvent::Meter { run, level } => WireEvent::Meter {
                session_id: run.session_id,
                generation: run.generation,
                level,
            },
            SessionEvent::Metrics { run, metrics } => WireEvent::Metrics {
                session_id: run.session_id,
                generation: run.generation,
                metrics,
            },
            SessionEvent::SessionDeleted { session_id } => {
                WireEvent::SessionDeleted { session_id }
            }
            SessionEvent::Error { run, error } => WireEvent::Error {
                session_id: run.as_ref().map(|r| r.session_id.clone()),
                generation: run.as_ref().map(|r| r.generation),
                error,
            },
            SessionEvent::ResyncRequired { session_id } => {
                WireEvent::ResyncRequired { session_id }
            }
        }
    }
}
