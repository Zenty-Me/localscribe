use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

pub const SAMPLE_RATE_16K: u32 = 16_000;
pub const FRAME_20MS_SAMPLES: usize = 320;
pub const VAD_WINDOW_SAMPLES: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DeviceChoice {
    DefaultMultimedia,
    Endpoint { id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioEncoding {
    Pcm16,
    Pcm24,
    Pcm32,
    Float32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AudioFormat {
    pub rate: u32,
    pub channels: u16,
    pub channel_mask: u32,
    pub block_align: u16,
    pub encoding: AudioEncoding,
    pub valid_bits: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct OpenedEndpoint {
    pub device_id: String,
    pub device_name: String,
    pub is_default_choice: bool,
    pub format: AudioFormat,
}

/// Flags copied from WASAPI AUDCLNT_BUFFERFLAGS.
pub const PACKET_FLAG_DATA_DISCONTINUITY: u32 = 0x1;
pub const PACKET_FLAG_SILENT: u32 = 0x2;
pub const PACKET_FLAG_TIMESTAMP_ERROR: u32 = 0x4;

#[derive(Debug, Clone, Copy)]
pub struct RawAudioPacket<'a> {
    pub seq: u64,
    pub frames: u32,
    pub device_pos: Option<u64>,
    pub qpc_100ns: Option<u64>,
    pub flags: u32,
    pub bytes: &'a [u8],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureEndReason {
    Paused,
    Stopped,
    DefaultDeviceChanged,
    DeviceLost,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GapEvent {
    pub start_ms: u64,
    pub end_ms: u64,
    pub dropped_frames: u64,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndOfInput {
    pub last_enqueued_seq: u64,
    pub pending_gap: Option<GapEvent>,
    pub reason: CaptureEndReason,
}

/// Cross-thread stop signal that can also wake a platform event (e.g. Win32 HANDLE).
#[derive(Clone, Default)]
pub struct StopSignal {
    stopped: Arc<AtomicBool>,
    wake_cb: Arc<std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>>>,
}

impl StopSignal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_waker<F>(&self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        if let Ok(mut guard) = self.wake_cb.lock() {
            *guard = Some(Box::new(f));
        }
    }

    pub fn trigger(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(guard) = self.wake_cb.lock()
            && let Some(cb) = guard.as_ref()
        {
            cb();
        }
    }

    pub fn is_triggered(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanStart {
    pub span: u32,
    pub offset_100ns: u64,
    pub estimated: bool,
}

#[derive(Debug, Clone)]
pub struct AudioFrame16k {
    pub span: u32,
    pub first_sample: u64,
    pub valid: u16,
    pub pcm: [f32; FRAME_20MS_SAMPLES],
}

impl AudioFrame16k {
    pub fn valid_slice(&self) -> &[f32] {
        &self.pcm[..usize::from(self.valid).min(FRAME_20MS_SAMPLES)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutReason {
    Silence,
    NoPacket,
    Soft,
    Hard,
    Pause,
    Stop,
    Gap,
    DeviceLost,
}

#[derive(Debug, Clone)]
pub enum VadEvent {
    Begin {
        segment_id: String,
        span: u32,
        feed_from: u64,
        speech_from: u64,
        start_ms: u64,
        estimated: bool,
    },
    Audio(AudioFrame16k),
    End {
        segment_id: String,
        span: u32,
        feed_to: u64,
        speech_to: u64,
        end_ms: u64,
        reason: CutReason,
    },
    Gap(GapEvent),
}

pub trait CaptureSink {
    fn packet(&mut self, packet: RawAudioPacket<'_>);
    fn heartbeat(&mut self, now_100ns: u64, through_seq: u64);
    fn device_event(&mut self, reason: CaptureEndReason, message: &str);
}

pub trait AudioSource: Send {
    fn open(&mut self, choice: &DeviceChoice) -> AppResult<OpenedEndpoint>;
    fn run(&mut self, sink: &mut dyn CaptureSink, stop: &StopSignal) -> AppResult<CaptureEndReason>;
}

pub trait VadScorer {
    fn score(&mut self, samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32>;
    fn reset(&mut self);
}
