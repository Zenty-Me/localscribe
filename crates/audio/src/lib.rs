pub mod agc;
mod decode;
pub mod wsola;

use std::collections::VecDeque;

use agc::AudioAgc;

use localscribe_protocol::{
    AppError, AppResult, AudioFormat, AudioFrame16k, AudioLevel, CutReason,
    ErrorCode, GapEvent, PACKET_FLAG_DATA_DISCONTINUITY, PACKET_FLAG_SILENT,
    PACKET_FLAG_TIMESTAMP_ERROR, RawAudioPacket, Stage, VadEvent, VadScorer,
    FRAME_20MS_SAMPLES, VAD_WINDOW_SAMPLES,
};
use rubato::{FftFixedIn, Resampler};

const SAMPLE_RATE_16K: u64 = 16_000;
const HUNDRED_NS_PER_SEC: u128 = 10_000_000;
const HUNDRED_NS_PER_MS: u128 = 10_000;
const HUNDRED_NS_PER_16K_SAMPLE: i128 = 625;
const NO_PACKET_CLOSE_MS: u64 = 600;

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
    pub enable_agc: bool,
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
            enable_agc: false,
        }
    }
}

impl AudioPipelineConfig {
    /// Tuned live/replay configuration with real-time AGC for low system volume
    /// and playback-speed-scaled VAD silence windows so 1.25x..2.0x video still
    /// segments cleanly at natural pauses.
    pub fn for_live_session(playback_speed_x100: u16) -> Self {
        let speed = f64::from(playback_speed_x100.clamp(100, 250)) / 100.0;
        let mut cfg = Self {
            enable_agc: true,
            ..Self::default()
        };
        cfg.tail_silence_windows = ((19.0 / speed).round() as usize).clamp(8, 19);
        cfg.soft_split_pause_windows = ((4.0 / speed).round() as usize).clamp(2, 4);
        // Slightly shorter soft/hard wall-clock split when playing sped-up audio
        // so stretched utterances stay under ~20s for optimal offline/SenseVoice accuracy.
        cfg.soft_split_samples = ((15.0 / speed).round() as u64).clamp(7, 18) * 16_000;
        cfg.hard_split_samples = ((18.0 / speed).round() as u64).clamp(9, 20) * 16_000;
        cfg
    }
}

/// Output emitted by processing one raw packet or heartbeat through the DSP pipeline.
#[derive(Debug, Default)]
pub struct PipelineOutput {
    pub events: Vec<VadEvent>,
    pub level: Option<AudioLevel>,
}

struct ActiveSegment {
    id: String,
    span: u32,
    speech_from: u64,
    fed_until: u64,
    last_voice_end: u64,
    silence_run: usize,
    pending_start: u64,
    pending_len: usize,
    pending_pcm: [f32; FRAME_20MS_SAMPLES],
}

impl ActiveSegment {
    fn new(id: String, span: u32, speech_from: u64, feed_from: u64) -> Self {
        Self {
            id,
            span,
            speech_from,
            fed_until: feed_from,
            last_voice_end: speech_from,
            silence_run: 0,
            pending_start: feed_from,
            pending_len: 0,
            pending_pcm: [0.0; FRAME_20MS_SAMPLES],
        }
    }

    fn feed_range(
        &mut self,
        start: u64,
        end: u64,
        ring: &VecDeque<f32>,
        ring_base: u64,
        span: u32,
        out: &mut PipelineOutput,
    ) {
        if end <= start {
            return;
        }
        if self.pending_len == 0 {
            self.pending_start = start;
        }
        debug_assert_eq!(start, self.pending_start + self.pending_len as u64);
        for index in start..end {
            let offset = (index - ring_base) as usize;
            let sample = ring.get(offset).copied().unwrap_or(0.0);
            self.pending_pcm[self.pending_len] = sample;
            self.pending_len += 1;
            if self.pending_len == FRAME_20MS_SAMPLES {
                let mut pcm = [0.0f32; FRAME_20MS_SAMPLES];
                pcm.copy_from_slice(&self.pending_pcm);
                out.events.push(VadEvent::Audio(AudioFrame16k {
                    span,
                    first_sample: self.pending_start,
                    valid: FRAME_20MS_SAMPLES as u16,
                    pcm,
                }));
                self.pending_start += FRAME_20MS_SAMPLES as u64;
                self.pending_len = 0;
            }
        }
    }

    fn flush_pending(&mut self, span: u32, out: &mut PipelineOutput) {
        if self.pending_len == 0 {
            return;
        }
        let mut pcm = [0.0f32; FRAME_20MS_SAMPLES];
        pcm[..self.pending_len].copy_from_slice(&self.pending_pcm[..self.pending_len]);
        out.events.push(VadEvent::Audio(AudioFrame16k {
            span,
            first_sample: self.pending_start,
            valid: self.pending_len as u16,
            pcm,
        }));
        self.pending_start += self.pending_len as u64;
        self.pending_len = 0;
    }
}

#[derive(Clone, Copy)]
enum PositionRelation {
    Contiguous,
    Overlap(usize),
    Duplicate,
    Jump(u64),
    BackJump,
}

/// Stateful audio resampler + QPC timeline + Silero VAD segmenter.
pub struct AudioPipeline<V: VadScorer> {
    cfg: AudioPipelineConfig,
    vad: V,
    format: AudioFormat,
    format_sample_bytes: usize,
    active_channels: Vec<usize>,
    epoch_offset_100ns: u64,
    session_origin_qpc_100ns: u64,

    resampler: Option<FftFixedIn<f32>>,
    chunk_size_in: usize,
    resample_delay: usize,
    resample_delay_remaining: usize,
    resample_pending: Vec<f32>,
    resample_in: Vec<f32>,
    resample_out: Vec<f32>,
    resampler_emitted: u64,
    span_src_samples: u64,
    span_src_fed: u64,
    decode_buf: Vec<f32>,

    ring: VecDeque<f32>,
    ring_capacity: usize,
    ring_base: u64,
    next_sample_index: u64,
    vad_next_start: u64,
    last_speech_prob: f32,

    span: u32,
    span_has_data: bool,
    span_start_sample: u64,
    span_offset_100ns: u64,
    span_offset_locked: bool,
    estimated: bool,
    anchor_qpc100: Option<u64>,
    anchor_pos: Option<u64>,
    prev_pos_end: Option<u64>,
    prev_raw_pos: Option<u64>,
    prev_raw_frames: u32,
    prev_qpc_end_100ns: Option<u64>,
    last_packet_qpc_100ns: Option<u64>,
    last_consumed_seq: u64,

    onset_run: usize,
    onset_start: Option<u64>,
    active: Option<ActiveSegment>,
    closed_feed_end: u64,
    next_segment_counter: u64,
    last_voice_qpc_100ns: Option<u64>,
    agc: AudioAgc,
}

impl<V: VadScorer> AudioPipeline<V> {
    pub fn new(
        format: AudioFormat,
        epoch_offset_ms: u64,
        session_origin_qpc_100ns: u64,
        vad: V,
        cfg: AudioPipelineConfig,
    ) -> AppResult<Self> {
        let format_sample_bytes = decode::sample_bytes(&format)?;
        let active_channels = decode::active_channels(&format);
        if active_channels.is_empty() {
            return Err(AppError::new(
                ErrorCode::DeviceFormatUnsupported,
                Stage::Audio,
                "audio format has no active channels",
            ));
        }
        let epoch_offset_100ns =
            (epoch_offset_ms as u128 * HUNDRED_NS_PER_MS).min(u64::MAX as u128) as u64;

        let (resampler, chunk_size_in, resample_delay, resample_pending, resample_in, resample_out) =
            if format.rate as u64 == SAMPLE_RATE_16K {
                (None, 0, 0, Vec::new(), Vec::new(), Vec::new())
            } else {
                let rate = format.rate as usize;
                let gcd = gcd(rate, SAMPLE_RATE_16K as usize);
                let min_chunk = rate / gcd;
                let chunk_size_in = (rate / 50).max(2 * min_chunk).max(16);
                let resampler = FftFixedIn::<f32>::new(rate, SAMPLE_RATE_16K as usize, chunk_size_in, 2, 1)
                    .map_err(|e| {
                        AppError::new(
                            ErrorCode::AudioPipelineError,
                            Stage::Audio,
                            format!("failed to create resampler for {rate} Hz: {e}"),
                        )
                    })?;
                let delay = resampler.output_delay();
                let out_max = resampler.output_frames_max().max(1);
                (
                    Some(resampler),
                    chunk_size_in,
                    delay,
                    Vec::with_capacity(chunk_size_in),
                    vec![0.0; chunk_size_in],
                    vec![0.0; out_max],
                )
            };

        let ring_capacity = cfg
            .pre_roll_samples
            .saturating_add(4096 + VAD_WINDOW_SAMPLES);
        let agc = AudioAgc::new(cfg.enable_agc);

        Ok(Self {
            cfg,
            vad,
            format,
            format_sample_bytes,
            active_channels,
            epoch_offset_100ns,
            session_origin_qpc_100ns,
            resampler,
            chunk_size_in,
            resample_delay,
            resample_delay_remaining: resample_delay,
            resample_pending,
            resample_in,
            resample_out,
            resampler_emitted: 0,
            span_src_samples: 0,
            span_src_fed: 0,
            decode_buf: Vec::new(),
            ring: VecDeque::with_capacity(ring_capacity.min(1 << 20)),
            ring_capacity,
            ring_base: 0,
            next_sample_index: 0,
            vad_next_start: 0,
            last_speech_prob: 0.0,
            span: 0,
            span_has_data: false,
            span_start_sample: 0,
            span_offset_100ns: epoch_offset_100ns,
            span_offset_locked: false,
            estimated: false,
            anchor_qpc100: None,
            anchor_pos: None,
            prev_pos_end: None,
            prev_raw_pos: None,
            prev_raw_frames: 0,
            prev_qpc_end_100ns: None,
            last_packet_qpc_100ns: None,
            last_consumed_seq: 0,
            onset_run: 0,
            onset_start: None,
            active: None,
            closed_feed_end: 0,
            next_segment_counter: 0,
            last_voice_qpc_100ns: None,
            agc,
        })
    }

    pub fn current_span(&self) -> u32 {
        self.span
    }

    pub fn is_estimated(&self) -> bool {
        self.estimated
    }

    pub fn current_ms(&self) -> u64 {
        self.sample_time_ms(self.next_sample_index)
    }

    pub fn current_span_offset_100ns(&self) -> u64 {
        self.span_offset_100ns
    }

    pub fn active_segment_id(&self) -> Option<&str> {
        self.active.as_ref().map(|active| active.id.as_str())
    }

    pub fn process_packet(&mut self, packet: RawAudioPacket<'_>) -> AppResult<PipelineOutput> {
        let mut out = PipelineOutput::default();
        self.last_consumed_seq = self.last_consumed_seq.max(packet.seq);

        let ts_error = packet.flags & PACKET_FLAG_TIMESTAMP_ERROR != 0;
        let discontinuity = packet.flags & PACKET_FLAG_DATA_DISCONTINUITY != 0;
        let silent = packet.flags & PACKET_FLAG_SILENT != 0;

        let packet_qpc = if ts_error { None } else { packet.qpc_100ns };
        let packet_pos = if ts_error { None } else { packet.device_pos };
        if let Some(qpc) = packet_qpc {
            self.last_packet_qpc_100ns = Some(qpc);
        }

        let frames_u32 = packet.frames;
        let frames = frames_u32 as usize;
        if frames == 0 {
            out.level = Some(AudioLevel {
                rms: 0.0,
                peak: 0.0,
                speech_prob: self.last_speech_prob,
                speech_active: self.active.is_some(),
                no_signal: false,
            });
            return Ok(out);
        }

        let mut decoded = std::mem::take(&mut self.decode_buf);
        let decode_result = decode::decode_packet(
            &self.format,
            self.format_sample_bytes,
            &self.active_channels,
            frames_u32,
            silent,
            packet.bytes,
            &mut decoded,
        );
        let (rms, peak) = match decode_result {
            Ok(level) => level,
            Err(error) => {
                self.decode_buf = decoded;
                return Err(error);
            }
        };

        let relation = if self.span_has_data {
            match (packet_pos, self.prev_pos_end) {
                (Some(pos), Some(prev_end)) => {
                    if pos == prev_end {
                        PositionRelation::Contiguous
                    } else if pos > prev_end {
                        PositionRelation::Jump(pos - prev_end)
                    } else if self.prev_raw_pos == Some(pos)
                        && self.prev_raw_frames == frames_u32
                    {
                        PositionRelation::Duplicate
                    } else {
                        let overlap = prev_end - pos;
                        if overlap < frames_u32 as u64 {
                            PositionRelation::Overlap(overlap as usize)
                        } else {
                            PositionRelation::BackJump
                        }
                    }
                }
                _ => PositionRelation::Contiguous,
            }
        } else {
            PositionRelation::Contiguous
        };

        if matches!(relation, PositionRelation::Duplicate) {
            self.decode_buf = decoded;
            out.level = Some(AudioLevel {
                rms,
                peak,
                speech_prob: self.last_speech_prob,
                speech_active: self.active.is_some(),
                no_signal: false,
            });
            return Ok(out);
        }

        let discontinuity_gap = discontinuity && self.span_has_data;
        let raw_gap = discontinuity_gap
            || matches!(
                relation,
                PositionRelation::Jump(_) | PositionRelation::BackJump
            );
        // Realtek/Windows WASAPI loopback frequently sets DATA_DISCONTINUITY together with
        // a forward or backward device_pos cursor resync while trusted QPC proves < 50ms
        // elapsed (0ms audio lost). Smoothly re-anchor instead of cutting speech mid-word.
        let spurious_zero_ms_jitter = raw_gap
            && (discontinuity || !matches!(relation, PositionRelation::Jump(dropped) if dropped > 0))
            && match (packet_qpc, self.prev_qpc_end_100ns) {
                (Some(qpc), Some(prev_end)) => {
                    qpc.saturating_sub(prev_end) < 50 * HUNDRED_NS_PER_MS as u64
                }
                _ => false,
            };
        let is_gap = raw_gap && !spurious_zero_ms_jitter;

        if spurious_zero_ms_jitter {
            if let (Some(qpc), Some(pos)) = (packet_qpc, packet_pos) {
                self.anchor_qpc100 = Some(qpc);
                self.anchor_pos = Some(pos);
            }
        }

        if is_gap {
            let dropped_frames = match relation {
                PositionRelation::Jump(dropped) => dropped,
                PositionRelation::BackJump => 0,
                _ => packet_qpc
                    .map(|qpc| self.estimate_dropped_from_qpc(qpc))
                    .unwrap_or(0),
            };
            let reason = match relation {
                PositionRelation::Jump(_) | PositionRelation::BackJump => {
                    if discontinuity {
                        "data_discontinuity+device_pos_jump"
                    } else {
                        "device_pos_jump"
                    }
                }
                _ => "data_discontinuity",
            };
            if let Err(error) =
                self.handle_gap_before_packet(dropped_frames, reason, packet_qpc, &mut out)
            {
                self.decode_buf = decoded;
                return Err(error);
            }
        }

        if !self.span_has_data {
            if !self.span_offset_locked
                && let Some(qpc) = packet_qpc
            {
                self.span_offset_100ns = self.qpc_to_timeline_100ns(qpc);
            }
            match (packet_qpc, packet_pos) {
                (Some(qpc), Some(pos)) => {
                    self.anchor_qpc100 = Some(qpc);
                    self.anchor_pos = Some(pos);
                    self.estimated = false;
                }
                _ => {
                    self.anchor_qpc100 = None;
                    self.anchor_pos = None;
                    self.estimated = true;
                }
            }
        } else if !is_gap && (packet_qpc.is_none() || packet_pos.is_none()) {
            self.estimated = true;
        }

        let trim = match relation {
            PositionRelation::Overlap(overlap) if !is_gap => overlap,
            _ => 0,
        };
        let consumed = frames.saturating_sub(trim);
        if consumed > 0 {
            self.span_has_data = true;
            let slice = &decoded[trim..trim + consumed];
            if let Err(error) = self.ingest_source(slice, &mut out) {
                self.decode_buf = decoded;
                return Err(error);
            }
        }

        if let Some(pos) = packet_pos {
            self.prev_pos_end = Some(pos.saturating_add(frames_u32 as u64));
            self.prev_raw_pos = Some(pos);
            self.prev_raw_frames = frames_u32;
        } else {
            self.prev_pos_end = None;
            self.prev_raw_pos = None;
            self.prev_raw_frames = 0;
        }
        self.prev_qpc_end_100ns = packet_qpc.map(|qpc| {
            let duration = frames_u32 as u128 * HUNDRED_NS_PER_SEC / self.format.rate as u128;
            (qpc as u128 + duration).min(u64::MAX as u128) as u64
        });

        self.decode_buf = decoded;
        self.trim_ring();
        out.level = Some(AudioLevel {
            rms,
            peak,
            speech_prob: self.last_speech_prob,
            speech_active: self.active.is_some(),
            no_signal: false,
        });
        Ok(out)
    }

    pub fn process_heartbeat(
        &mut self,
        now_100ns: u64,
        through_seq: u64,
    ) -> AppResult<PipelineOutput> {
        let mut out = PipelineOutput::default();
        if self.last_consumed_seq < through_seq {
            return Ok(out);
        }

        let elapsed = now_100ns.saturating_sub(
            self.last_packet_qpc_100ns
                .unwrap_or(self.session_origin_qpc_100ns),
        );
        let voice_elapsed = self
            .last_voice_qpc_100ns
            .map(|last_voice| now_100ns.saturating_sub(last_voice))
            .unwrap_or(elapsed);

        let close_threshold = NO_PACKET_CLOSE_MS * HUNDRED_NS_PER_MS as u64;
        if self.active.is_some() && voice_elapsed >= close_threshold {
            self.drain_resampler_tail()?;
            self.process_available_windows(&mut out)?;
            self.score_residual_if_any(&mut out)?;
            self.trim_ring();
            if self.active.is_some() {
                self.close_active(CutReason::NoPacket, &mut out);
                self.onset_run = 0;
                self.onset_start = None;
            }
        }

        if elapsed > self.cfg.level_decay_ms as u64 * HUNDRED_NS_PER_MS as u64 {
            if self.active.is_none() {
                self.onset_run = 0;
                self.onset_start = None;
            }
            self.last_speech_prob = 0.0;
            out.level = Some(AudioLevel {
                rms: 0.0,
                peak: 0.0,
                speech_prob: 0.0,
                speech_active: self.active.is_some(),
                no_signal: elapsed > self.cfg.no_signal_timeout_ms as u64 * HUNDRED_NS_PER_MS as u64,
            });
        }
        Ok(out)
    }

    pub fn record_dropped_frames(&mut self, dropped_frames: u64, reason: &str) -> PipelineOutput {
        let mut out = PipelineOutput::default();
        self.close_active(CutReason::Gap, &mut out);
        let old_end_time = self.sample_time_100ns(self.next_sample_index);
        let dropped_duration =
            (dropped_frames as u128 * HUNDRED_NS_PER_SEC / self.format.rate as u128)
                .min(u64::MAX as u128) as u64;
        let new_time = old_end_time.saturating_add(dropped_duration);
        let start_ms = old_end_time / HUNDRED_NS_PER_MS as u64;
        let end_ms = (new_time / HUNDRED_NS_PER_MS as u64).max(start_ms);
        out.events.push(VadEvent::Gap(GapEvent {
            start_ms,
            end_ms,
            dropped_frames,
            reason: if reason.is_empty() {
                "dropped_frames".to_string()
            } else {
                reason.to_string()
            },
        }));
        self.reset_span_context(new_time);
        PipelineOutput {
            events: out.events,
            level: None,
        }
    }

    pub fn flush(&mut self, reason: CutReason) -> AppResult<PipelineOutput> {
        let mut out = PipelineOutput::default();
        self.drain_resampler_tail()?;
        self.process_available_windows(&mut out)?;
        self.score_residual_if_any(&mut out)?;
        self.trim_ring();
        if self.active.is_some() {
            self.close_active(reason, &mut out);
            self.onset_run = 0;
            self.onset_start = None;
        }
        Ok(out)
    }

    // ---------------------------------------------------------------------
    // Timeline helpers
    // ---------------------------------------------------------------------

    fn sample_time_100ns(&self, sample_index: u64) -> u64 {
        let delta = sample_index as i128 - self.span_start_sample as i128;
        let time = self.span_offset_100ns as i128 + delta * HUNDRED_NS_PER_16K_SAMPLE;
        clamp_to_u64(time)
    }

    fn sample_time_ms(&self, sample_index: u64) -> u64 {
        self.sample_time_100ns(sample_index) / HUNDRED_NS_PER_MS as u64
    }

    fn qpc_to_timeline_100ns(&self, qpc_100ns: u64) -> u64 {
        let time = self.epoch_offset_100ns as i128
            + qpc_100ns as i128
            - self.session_origin_qpc_100ns as i128;
        clamp_to_u64(time)
    }

    fn wall_qpc_at(&self, sample_index: u64) -> Option<u64> {
        if !self.estimated && self.anchor_qpc100.is_some() {
            let time = self.sample_time_100ns(sample_index) as i128;
            let qpc = self.session_origin_qpc_100ns as i128
                + (time - self.epoch_offset_100ns as i128);
            Some(clamp_to_u64(qpc))
        } else {
            self.last_packet_qpc_100ns
        }
    }

    fn estimate_dropped_from_qpc(&self, qpc: u64) -> u64 {
        match self.prev_qpc_end_100ns {
            Some(prev_end) if qpc > prev_end => {
                let delta = (qpc - prev_end) as u128;
                let frames = (delta * self.format.rate as u128 + HUNDRED_NS_PER_SEC / 2)
                    / HUNDRED_NS_PER_SEC;
                frames.min(u64::MAX as u128) as u64
            }
            _ => 0,
        }
    }

    // ---------------------------------------------------------------------
    // Span / resampler / ring
    // ---------------------------------------------------------------------

    fn expected_16k_count(&self, source_samples: u64) -> u64 {
        let rate = self.format.rate as u128;
        if rate == 0 {
            return 0;
        }
        ((source_samples as u128 * SAMPLE_RATE_16K as u128 + rate / 2) / rate) as u64
    }

    fn reset_span_context(&mut self, new_span_time_100ns: u64) {
        self.span = self.span.wrapping_add(1);
        self.ring.clear();
        self.ring_base = self.next_sample_index;
        self.span_start_sample = self.next_sample_index;
        self.span_offset_100ns = new_span_time_100ns;
        self.span_offset_locked = true;
        self.span_has_data = false;
        self.span_src_samples = 0;
        self.span_src_fed = 0;
        self.resampler_emitted = 0;
        self.resample_pending.clear();
        self.resample_delay_remaining = self.resample_delay;
        if let Some(resampler) = self.resampler.as_mut() {
            resampler.reset();
        }
        self.vad.reset();
        self.vad_next_start = self.next_sample_index;
        self.anchor_qpc100 = None;
        self.anchor_pos = None;
        self.estimated = false;
        self.prev_pos_end = None;
        self.prev_raw_pos = None;
        self.prev_raw_frames = 0;
        self.prev_qpc_end_100ns = None;
        self.onset_run = 0;
        self.onset_start = None;
        self.last_voice_qpc_100ns = None;
        self.last_speech_prob = 0.0;
        self.agc.reset();
        if self.next_sample_index > self.closed_feed_end {
            self.closed_feed_end = self.next_sample_index;
        }
    }

    fn handle_gap_before_packet(
        &mut self,
        dropped_frames: u64,
        reason: &str,
        packet_qpc: Option<u64>,
        out: &mut PipelineOutput,
    ) -> AppResult<()> {
        self.drain_resampler_tail()?;
        let tail_end = self.next_sample_index;
        self.feed_active_to(tail_end, out);
        self.close_active(CutReason::Gap, out);
        let old_end_time = self.sample_time_100ns(self.next_sample_index);
        let dropped_duration =
            (dropped_frames as u128 * HUNDRED_NS_PER_SEC / self.format.rate as u128)
                .min(u64::MAX as u128) as u64;
        let fallback_time = old_end_time.saturating_add(dropped_duration);
        let new_time = match packet_qpc {
            Some(qpc) => self.qpc_to_timeline_100ns(qpc),
            None => fallback_time,
        };
        let start_ms = old_end_time / HUNDRED_NS_PER_MS as u64;
        let end_ms = (new_time / HUNDRED_NS_PER_MS as u64).max(start_ms);
        out.events.push(VadEvent::Gap(GapEvent {
            start_ms,
            end_ms,
            dropped_frames,
            reason: if reason.is_empty() {
                "gap".to_string()
            } else {
                reason.to_string()
            },
        }));
        self.reset_span_context(new_time);
        Ok(())
    }

    fn push_16k(&mut self, samples: &[f32]) {
        if self.cfg.enable_agc {
            let mut buf = samples.to_vec();
            self.agc.process_in_place(&mut buf);
            for sample in buf {
                self.ring.push_back(sample);
                self.next_sample_index += 1;
            }
        } else {
            for &sample in samples {
                self.ring.push_back(sample);
                self.next_sample_index += 1;
            }
        }
    }

    fn trim_ring(&mut self) {
        while self.ring.len() > self.ring_capacity {
            self.ring.pop_front();
            self.ring_base += 1;
        }
    }

    fn ingest_source(&mut self, samples: &[f32], out: &mut PipelineOutput) -> AppResult<()> {
        if samples.is_empty() {
            return Ok(());
        }
        self.span_src_samples += samples.len() as u64;
        if self.resampler.is_none() {
            self.push_16k(samples);
        } else {
            self.resample_pending.extend_from_slice(samples);
            let chunk = self.chunk_size_in;
            while self.resample_pending.len() >= chunk {
                self.resample_in
                    .copy_from_slice(&self.resample_pending[..chunk]);
                self.resample_pending.drain(..chunk);
                self.feed_resampler_chunk(chunk as u64)?;
            }
        }
        self.process_available_windows(out)?;
        self.trim_ring();
        Ok(())
    }

    fn feed_resampler_chunk(&mut self, real_count: u64) -> AppResult<()> {
        let produced = {
            let resampler = self
                .resampler
                .as_mut()
                .expect("resampler must exist when feeding chunks");
            let wave_in = [self.resample_in.as_slice()];
            let mut wave_out = [self.resample_out.as_mut_slice()];
            let (_, produced) = resampler
                .process_into_buffer(&wave_in, &mut wave_out, None)
                .map_err(|error| {
                    AppError::new(
                        ErrorCode::AudioPipelineError,
                        Stage::Audio,
                        format!("resampling failed: {error}"),
                    )
                })?;
            produced
        };

        self.span_src_fed += real_count;
        let expected_now = self.expected_16k_count(self.span_src_fed) as usize;
        let skip = self.resample_delay_remaining.min(produced);
        self.resample_delay_remaining -= skip;
        let available = produced - skip;
        let remaining_cap = expected_now.saturating_sub(self.resampler_emitted as usize);
        let take = available.min(remaining_cap);
        if take > 0 {
            let start = skip;
            let end = skip + take;
            let Self {
                ring,
                next_sample_index,
                resample_out,
                resampler_emitted,
                agc,
                ..
            } = self;
            agc.process_in_place(&mut resample_out[start..end]);
            for &sample in &resample_out[start..end] {
                ring.push_back(sample);
                *next_sample_index += 1;
            }
            *resampler_emitted += take as u64;
        }
        Ok(())
    }

    fn drain_resampler_tail(&mut self) -> AppResult<()> {
        if self.resampler.is_none() {
            return Ok(());
        }
        let expected = self.expected_16k_count(self.span_src_samples);
        if !self.resample_pending.is_empty() {
            let real = self.resample_pending.len();
            let chunk = self.chunk_size_in;
            debug_assert!(real <= chunk);
            self.resample_in.fill(0.0);
            self.resample_in[..real].copy_from_slice(&self.resample_pending[..real]);
            self.resample_pending.clear();
            self.feed_resampler_chunk(real as u64)?;
        }
        let mut iterations = 0usize;
        while self.resampler_emitted < expected {
            self.resample_in.fill(0.0);
            self.feed_resampler_chunk(0)?;
            iterations += 1;
            if iterations > 100_000 {
                return Err(AppError::new(
                    ErrorCode::AudioPipelineError,
                    Stage::Audio,
                    "resampler tail drain did not converge",
                ));
            }
        }
        self.resample_pending.clear();
        Ok(())
    }

    // ---------------------------------------------------------------------
    // VAD windowing & segment state machine
    // ---------------------------------------------------------------------

    fn process_available_windows(&mut self, out: &mut PipelineOutput) -> AppResult<()> {
        while self.next_sample_index.saturating_sub(self.vad_next_start)
            >= VAD_WINDOW_SAMPLES as u64
        {
            let start = self.vad_next_start;
            let end = start + VAD_WINDOW_SAMPLES as u64;
            let mut window = [0.0f32; VAD_WINDOW_SAMPLES];
            self.fill_window(start, &mut window, VAD_WINDOW_SAMPLES);
            let prob = self.vad.score(&window)?;
            self.vad_next_start = end;
            self.handle_window(start, end, prob, out);
        }
        Ok(())
    }

    fn score_residual_if_any(&mut self, out: &mut PipelineOutput) -> AppResult<()> {
        if self.next_sample_index <= self.vad_next_start {
            return Ok(());
        }
        let mut valid_len = (self.next_sample_index - self.vad_next_start) as usize;
        if valid_len >= VAD_WINDOW_SAMPLES {
            self.process_available_windows(out)?;
            if self.next_sample_index <= self.vad_next_start {
                return Ok(());
            }
            valid_len = (self.next_sample_index - self.vad_next_start) as usize;
        }
        if valid_len == 0 || valid_len >= VAD_WINDOW_SAMPLES {
            return Ok(());
        }
        let start = self.vad_next_start;
        let end = self.next_sample_index;
        let mut window = [0.0f32; VAD_WINDOW_SAMPLES];
        self.fill_window(start, &mut window, valid_len);
        let prob = self.vad.score(&window)?;
        self.vad_next_start = end;
        self.handle_window(start, end, prob, out);
        Ok(())
    }

    fn fill_window(&self, start: u64, window: &mut [f32; VAD_WINDOW_SAMPLES], valid_len: usize) {
        for (i, slot) in window.iter_mut().take(valid_len).enumerate() {
            let index = start + i as u64;
            let offset = (index - self.ring_base) as usize;
            *slot = self.ring.get(offset).copied().unwrap_or(0.0);
        }
    }

    fn handle_window(
        &mut self,
        window_start: u64,
        valid_end: u64,
        prob: f32,
        out: &mut PipelineOutput,
    ) {
        self.last_speech_prob = prob;

        if self.active.is_some() {
            let is_voice = prob >= self.cfg.silence_threshold;
            let (silence_run, segment_samples) = {
                let active = self.active.as_mut().expect("active segment exists");
                if valid_end > active.fed_until {
                    let start = active.fed_until;
                    active.feed_range(start, valid_end, &self.ring, self.ring_base, self.span, out);
                    active.fed_until = valid_end;
                }
                if is_voice {
                    active.silence_run = 0;
                    if valid_end > active.last_voice_end {
                        active.last_voice_end = valid_end;
                    }
                } else {
                    active.silence_run = active.silence_run.saturating_add(1);
                }
                (
                    active.silence_run,
                    valid_end.saturating_sub(active.speech_from),
                )
            };
            if is_voice {
                self.last_voice_qpc_100ns = self.wall_qpc_at(valid_end);
            }
            if silence_run >= self.cfg.tail_silence_windows.max(1) {
                self.close_active(CutReason::Silence, out);
                self.onset_run = 0;
                self.onset_start = None;
                return;
            }
            if segment_samples >= self.cfg.soft_split_samples
                && silence_run >= self.cfg.soft_split_pause_windows.max(1)
            {
                self.close_active(CutReason::Soft, out);
                self.onset_run = 0;
                self.onset_start = None;
                return;
            }
            if segment_samples >= self.cfg.hard_split_samples {
                self.close_active(CutReason::Hard, out);
                self.open_segment_immediate(valid_end, out);
                return;
            }
            return;
        }

        if prob >= self.cfg.onset_threshold {
            if self.onset_run == 0 {
                self.onset_start = Some(window_start);
            }
            self.onset_run += 1;
            if self.onset_run >= self.cfg.onset_windows.max(1) {
                let v = self.onset_start.take().unwrap_or(window_start);
                let pre_roll = self.cfg.pre_roll_samples as u64;
                let feed_from = self
                    .span_start_sample
                    .max(v.saturating_sub(pre_roll))
                    .max(self.closed_feed_end)
                    .min(valid_end);
                let segment_id = self.new_segment_id();
                let start_ms = self.sample_time_ms(v);
                out.events.push(VadEvent::Begin {
                    segment_id: segment_id.clone(),
                    span: self.span,
                    feed_from,
                    speech_from: v,
                    start_ms,
                    estimated: self.estimated,
                });
                let active = ActiveSegment::new(segment_id, self.span, v, feed_from);
                self.active = Some(active);
                self.feed_active_to(valid_end, out);
                if let Some(active) = self.active.as_mut() {
                    active.last_voice_end = valid_end;
                    active.silence_run = 0;
                }
                self.last_voice_qpc_100ns = self.wall_qpc_at(valid_end);
                self.onset_run = 0;
                self.onset_start = None;
            }
        } else {
            self.onset_run = 0;
            self.onset_start = None;
        }
    }

    fn feed_active_to(&mut self, end: u64, out: &mut PipelineOutput) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        if end <= active.fed_until {
            return;
        }
        let start = active.fed_until;
        active.feed_range(start, end, &self.ring, self.ring_base, self.span, out);
        active.fed_until = end;
    }

    fn close_active(&mut self, reason: CutReason, out: &mut PipelineOutput) {
        let Some(mut active) = self.active.take() else {
            return;
        };
        active.flush_pending(self.span, out);
        let end_ms = self.sample_time_ms(active.last_voice_end);
        out.events.push(VadEvent::End {
            segment_id: active.id,
            span: active.span,
            feed_to: active.fed_until,
            speech_to: active.last_voice_end,
            end_ms,
            reason,
        });
        if active.fed_until > self.closed_feed_end {
            self.closed_feed_end = active.fed_until;
        }
    }

    fn open_segment_immediate(&mut self, cut: u64, out: &mut PipelineOutput) {
        let segment_id = self.new_segment_id();
        let start_ms = self.sample_time_ms(cut);
        out.events.push(VadEvent::Begin {
            segment_id: segment_id.clone(),
            span: self.span,
            feed_from: cut,
            speech_from: cut,
            start_ms,
            estimated: self.estimated,
        });
        let active = ActiveSegment::new(segment_id, self.span, cut, cut);
        self.active = Some(active);
        self.last_voice_qpc_100ns = self.wall_qpc_at(cut);
        self.onset_run = 0;
        self.onset_start = None;
    }

    fn new_segment_id(&mut self) -> String {
        self.next_segment_counter += 1;
        format!("seg-{:06}", self.next_segment_counter)
    }
}

fn gcd(mut a: usize, mut b: usize) -> usize {
    while b != 0 {
        let remainder = a % b;
        a = b;
        b = remainder;
    }
    a
}

fn clamp_to_u64(value: i128) -> u64 {
    value.clamp(0, u64::MAX as i128) as u64
}
