use localscribe_protocol::{
    AppError, AppResult, AudioFormat, AudioLevel, CutReason, ErrorCode, RawAudioPacket, Stage,
    VadEvent, VadScorer,
};

/// Configuration for the audio DSP, resampling, timeline, and VAD state machine.
#[derive(Debug, Clone)]
pub struct AudioPipelineConfig {
    pub pre_roll_samples: usize,
    pub onset_threshold: f32,
    pub onset_windows: usize,
    pub silence_threshold: f32,
    pub tail_silence_windows: usize,
    pub soft_split_samples: u64,
    pub soft_split_pause_windows: usize,
    pub hard_split_samples: u64,
    pub no_signal_timeout_ms: u64,
    pub level_decay_ms: u64,
}

impl Default for AudioPipelineConfig {
    fn default() -> Self {
        Self {
            pre_roll_samples: 4_800,         // 300ms @ 16kHz
            onset_threshold: 0.50,
            onset_windows: 2,                // 2 consecutive 32ms windows
            silence_threshold: 0.35,
            tail_silence_windows: 19,        // 608ms
            soft_split_samples: 18 * 16_000, // 18s
            soft_split_pause_windows: 4,     // 128ms short pause
            hard_split_samples: 20 * 16_000, // 20s
            no_signal_timeout_ms: 3_000,
            level_decay_ms: 100,
        }
    }
}

/// Output emitted by processing one raw packet or heartbeat through the DSP pipeline.
#[derive(Debug, Default)]
pub struct PipelineOutput {
    pub events: Vec<VadEvent>,
    pub level: Option<AudioLevel>,
}

/// Stateful audio resampler + QPC timeline + Silero VAD segmenter.
pub struct AudioPipeline<V: VadScorer> {
    _vad: V,
    _cfg: AudioPipelineConfig,
}

impl<V: VadScorer> AudioPipeline<V> {
    pub fn new(
        _format: AudioFormat,
        _epoch_offset_ms: u64,
        _session_origin_qpc_100ns: u64,
        vad: V,
        cfg: AudioPipelineConfig,
    ) -> AppResult<Self> {
        Ok(Self {
            _vad: vad,
            _cfg: cfg,
        })
    }

    pub fn process_packet(&mut self, _packet: RawAudioPacket<'_>) -> AppResult<PipelineOutput> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Audio,
            "AudioPipeline::process_packet not yet implemented",
        ))
    }

    pub fn process_heartbeat(&mut self, _now_100ns: u64, _through_seq: u64) -> AppResult<PipelineOutput> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Audio,
            "AudioPipeline::process_heartbeat not yet implemented",
        ))
    }

    pub fn record_dropped_frames(&mut self, _dropped_frames: u64, _reason: &str) -> PipelineOutput {
        PipelineOutput::default()
    }

    pub fn flush(&mut self, _reason: CutReason) -> AppResult<PipelineOutput> {
        Err(AppError::new(
            ErrorCode::Internal,
            Stage::Audio,
            "AudioPipeline::flush not yet implemented",
        ))
    }
}
