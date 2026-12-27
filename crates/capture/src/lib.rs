use std::path::PathBuf;

use localscribe_protocol::{
    AppResult, AudioSource, CaptureEndReason, CaptureSink, DeviceChoice, OpenedEndpoint,
    StopSignal,
};
#[cfg(not(windows))]
use localscribe_protocol::{AppError, DeviceInfo, ErrorCode, Stage};

mod decode;
mod mock;
mod wav;
#[cfg(windows)]
mod wasapi;

pub use decode::decode_to_mono_f32;
pub use mock::{MockAudioSource, MockStep};

#[cfg(windows)]
pub use wasapi::{WasapiLoopbackSource, list_render_devices};

#[cfg(not(windows))]
pub struct WasapiLoopbackSource;

#[cfg(not(windows))]
impl WasapiLoopbackSource {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(not(windows))]
impl Default for WasapiLoopbackSource {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(windows))]
impl AudioSource for WasapiLoopbackSource {
    fn open(&mut self, _choice: &DeviceChoice) -> AppResult<OpenedEndpoint> {
        Err(AppError::new(
            ErrorCode::DeviceUnavailable,
            Stage::Capture,
            "WASAPI loopback is only available on Windows",
        ))
    }

    fn run(&mut self, _sink: &mut dyn CaptureSink, _stop: &StopSignal) -> AppResult<CaptureEndReason> {
        Err(AppError::new(
            ErrorCode::DeviceUnavailable,
            Stage::Capture,
            "WASAPI loopback is only available on Windows",
        ))
    }
}

#[cfg(not(windows))]
pub fn list_render_devices() -> AppResult<Vec<DeviceInfo>> {
    Err(AppError::new(
        ErrorCode::DeviceUnavailable,
        Stage::Capture,
        "WASAPI loopback is only available on Windows",
    ))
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
        wav::open_endpoint(&self.path)
    }

    fn run(&mut self, sink: &mut dyn CaptureSink, stop: &StopSignal) -> AppResult<CaptureEndReason> {
        wav::run_wav(&self.path, self.realtime_pacing, sink, stop)
    }
}
