use std::path::PathBuf;

use localscribe_protocol::{
    AppError, AppResult, AudioFormat, AudioSource, CaptureEndReason, CaptureSink, DeviceChoice,
    DeviceInfo, ErrorCode, OpenedEndpoint, Stage, StopSignal,
};

/// Lists available Windows render (loopback-capable) audio endpoints.
pub fn list_render_devices() -> AppResult<Vec<DeviceInfo>> {
    Err(AppError::new(
        ErrorCode::Internal,
        Stage::Capture,
        "list_render_devices not yet implemented",
    ))
}

/// Decodes raw interleaved bytes in the given `AudioFormat` into mono `f32` samples in `[-1.0, 1.0]`.
pub fn decode_to_mono_f32(_format: &AudioFormat, _bytes: &[u8], _frames: u32, _out: &mut Vec<f32>) -> AppResult<()> {
    Err(AppError::new(
        ErrorCode::Internal,
        Stage::Capture,
        "decode_to_mono_f32 not yet implemented",
    ))
}

/// Real Windows WASAPI shared-mode loopback audio source.
pub struct WasapiLoopbackSource;

impl WasapiLoopbackSource {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WasapiLoopbackSource {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioSource for WasapiLoopbackSource {
    fn open(&mut self, _choice: &DeviceChoice) -> AppResult<OpenedEndpoint> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Capture,
            "WasapiLoopbackSource::open not yet implemented",
        ))
    }

    fn run(&mut self, _sink: &mut dyn CaptureSink, _stop: &StopSignal) -> AppResult<CaptureEndReason> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Capture,
            "WasapiLoopbackSource::run not yet implemented",
        ))
    }
}

/// WAV file audio source for deterministic offline replay and benchmarking.
pub struct WavAudioSource {
    pub path: PathBuf,
    pub realtime_pacing: bool,
}

impl WavAudioSource {
    pub fn new(path: PathBuf, realtime_pacing: bool) -> Self {
        Self {
            path,
            realtime_pacing,
        }
    }
}

impl AudioSource for WavAudioSource {
    fn open(&mut self, _choice: &DeviceChoice) -> AppResult<OpenedEndpoint> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Capture,
            "WavAudioSource::open not yet implemented",
        ))
    }

    fn run(&mut self, _sink: &mut dyn CaptureSink, _stop: &StopSignal) -> AppResult<CaptureEndReason> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Capture,
            "WavAudioSource::run not yet implemented",
        ))
    }
}
