#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use localscribe_audio::{AudioPipeline, AudioPipelineConfig, PipelineOutput};
use localscribe_protocol::{
    AppResult, AudioEncoding, AudioFormat, AudioLevel, RawAudioPacket, VadEvent, VadScorer,
    VAD_WINDOW_SAMPLES,
};

pub const NS_PER_SEC: u128 = 10_000_000;
pub const NS_PER_MS: u64 = 10_000;
pub const ORIGIN_QPC: u64 = 1_000_000_000;

#[derive(Clone)]
pub struct FakeVad {
    state: Rc<RefCell<FakeVadState>>,
}

struct FakeVadState {
    probs: VecDeque<f32>,
    fallback: f32,
    score_count: usize,
    reset_count: usize,
}

impl FakeVad {
    pub fn new(fallback: f32) -> Self {
        Self {
            state: Rc::new(RefCell::new(FakeVadState {
                probs: VecDeque::new(),
                fallback,
                score_count: 0,
                reset_count: 0,
            })),
        }
    }

    pub fn queue(&self, probs: &[f32]) {
        self.state.borrow_mut().probs.extend(probs.iter().copied());
    }

    pub fn set_fallback(&self, prob: f32) {
        self.state.borrow_mut().fallback = prob;
    }

    pub fn score_count(&self) -> usize {
        self.state.borrow().score_count
    }

    pub fn reset_count(&self) -> usize {
        self.state.borrow().reset_count
    }
}

impl VadScorer for FakeVad {
    fn score(&mut self, _samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        let mut state = self.state.borrow_mut();
        state.score_count += 1;
        Ok(state.probs.pop_front().unwrap_or(state.fallback))
    }

    fn reset(&mut self) {
        self.state.borrow_mut().reset_count += 1;
    }
}

pub fn format_mono(rate: u32, encoding: AudioEncoding) -> AudioFormat {
    let (bps, valid_bits) = match encoding {
        AudioEncoding::Pcm16 => (2u16, 16u16),
        AudioEncoding::Pcm24 => (3u16, 24u16),
        AudioEncoding::Pcm32 => (4u16, 32u16),
        AudioEncoding::Float32 => (4u16, 32u16),
    };
    AudioFormat {
        rate,
        channels: 1,
        channel_mask: 0x4,
        block_align: bps,
        encoding,
        valid_bits,
    }
}

pub fn format_16k_pcm16() -> AudioFormat {
    format_mono(16_000, AudioEncoding::Pcm16)
}

pub fn encode_mono(format: &AudioFormat, samples: &[f32]) -> Vec<u8> {
    let bps = match (format.encoding, format.block_align, format.channels) {
        (_, align, ch) if align > 0 && ch > 0 => align as usize / ch as usize,
        (AudioEncoding::Pcm16, _, _) => 2,
        (AudioEncoding::Pcm24, _, _) => 3,
        _ => 4,
    };
    let channels = format.channels as usize;
    let mut out = Vec::with_capacity(samples.len() * bps * channels);
    for &sample in samples {
        let encoded = match format.encoding {
            AudioEncoding::Pcm16 => {
                (((sample.clamp(-1.0, 1.0) * 32_768.0).round() as i32).clamp(-32768, 32767) as i16)
                    .to_le_bytes()
                    .to_vec()
            }
            AudioEncoding::Pcm24 if bps == 4 => {
                let v = ((sample.clamp(-1.0, 1.0) * 2_147_483_648.0).round() as i64)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                // 24-in-32 high aligned.
                ((v as u32) & 0xFFFF_FF00).to_le_bytes().to_vec()
            }
            AudioEncoding::Pcm24 => {
                let v = ((sample.clamp(-1.0, 1.0) * 8_388_608.0).round() as i32)
                    .clamp(-8_388_608, 8_388_607) as u32;
                v.to_le_bytes()[..3].to_vec()
            }
            AudioEncoding::Pcm32 => {
                let v = ((sample.clamp(-1.0, 1.0) * 2_147_483_648.0).round() as i64)
                    .clamp(i32::MIN as i64, i32::MAX as i64) as i32;
                v.to_le_bytes().to_vec()
            }
            AudioEncoding::Float32 => sample.to_le_bytes().to_vec(),
        };
        for _ in 0..channels {
            out.extend_from_slice(&encoded);
        }
    }
    out
}

pub fn pcm16_mono_bytes(samples: &[f32]) -> Vec<u8> {
    let fmt = format_16k_pcm16();
    encode_mono(&fmt, samples)
}

pub struct Harness {
    pub pipe: AudioPipeline<FakeVad>,
    pub vad: FakeVad,
    pub format: AudioFormat,
    pub seq: u64,
    pub pos: u64,
    pub qpc: u64,
    pub epoch_offset_ms: u64,
    pub default_frames: u32,
    pub events: Vec<VadEvent>,
    pub levels: Vec<AudioLevel>,
    pub last_level: Option<AudioLevel>,
}

impl Harness {
    pub fn new(format: AudioFormat, epoch_offset_ms: u64) -> (Self, FakeVad) {
        Self::with_config(format, epoch_offset_ms, AudioPipelineConfig::default(), 0.0)
    }

    pub fn with_config(
        format: AudioFormat,
        epoch_offset_ms: u64,
        cfg: AudioPipelineConfig,
        fallback: f32,
    ) -> (Self, FakeVad) {
        let vad = FakeVad::new(fallback);
        let pipe = AudioPipeline::new(
            format.clone(),
            epoch_offset_ms,
            ORIGIN_QPC,
            vad.clone(),
            cfg,
        )
        .expect("pipeline construction");
        (
            Self {
                pipe,
                vad: vad.clone(),
                format,
                seq: 1,
                pos: 0,
                qpc: ORIGIN_QPC,
                epoch_offset_ms,
                default_frames: 512,
                events: Vec::new(),
                levels: Vec::new(),
                last_level: None,
            },
            vad,
        )
    }

    fn absorb(&mut self, output: PipelineOutput) -> PipelineOutput {
        self.events.extend(output.events.iter().cloned());
        if let Some(level) = output.level {
            self.last_level = Some(level);
            self.levels.push(level);
        }
        output
    }

    pub fn send_raw(
        &mut self,
        frames: u32,
        bytes: &[u8],
        flags: u32,
        device_pos: Option<u64>,
        qpc_100ns: Option<u64>,
    ) -> PipelineOutput {
        let packet = RawAudioPacket {
            seq: self.seq,
            frames,
            device_pos,
            qpc_100ns,
            flags,
            bytes,
        };
        let output = self.pipe.process_packet(packet).expect("process packet");
        self.seq += 1;
        if let Some(pos) = device_pos {
            self.pos = pos + frames as u64;
        }
        if let Some(qpc) = qpc_100ns {
            let duration = (frames as u128 * NS_PER_SEC / self.format.rate as u128) as u64;
            self.qpc = qpc + duration;
        }
        self.absorb(output)
    }

    pub fn send_and_advance(&mut self, frames: u32, bytes: &[u8], flags: u32) -> PipelineOutput {
        let pos = self.pos;
        let qpc = self.qpc;
        self.send_raw(frames, bytes, flags, Some(pos), Some(qpc))
    }

    pub fn send_samples(&mut self, samples: &[f32], flags: u32) -> PipelineOutput {
        let bytes = encode_mono(&self.format, samples);
        self.send_and_advance(samples.len() as u32, &bytes, flags)
    }

    pub fn send_constant(&mut self, frames: usize, value: f32, flags: u32) -> PipelineOutput {
        let samples = vec![value; frames];
        self.send_samples(&samples, flags)
    }

    pub fn send_windows(&mut self, count: usize, value: f32) -> PipelineOutput {
        let frames = self.default_frames as usize;
        let samples = vec![value; count * frames];
        self.send_samples(&samples, 0)
    }

    pub fn send_silent_windows(&mut self, count: usize) -> PipelineOutput {
        let frames = self.default_frames as usize;
        let samples = vec![0.0f32; count * frames];
        self.send_samples(&samples, 0)
    }

    pub fn heartbeat(&mut self, now_100ns: u64, through_seq: u64) -> PipelineOutput {
        let output = self
            .pipe
            .process_heartbeat(now_100ns, through_seq)
            .expect("heartbeat");
        self.absorb(output)
    }

    pub fn flush(&mut self, reason: localscribe_protocol::CutReason) -> PipelineOutput {
        let output = self.pipe.flush(reason).expect("flush");
        self.absorb(output)
    }

    pub fn dropped(&mut self, dropped_frames: u64, reason: &str) -> PipelineOutput {
        let output = self.pipe.record_dropped_frames(dropped_frames, reason);
        self.absorb(output)
    }

    pub fn clear_events(&mut self) {
        self.events.clear();
    }

    pub fn take_events(&mut self) -> Vec<VadEvent> {
        std::mem::take(&mut self.events)
    }

    pub fn audio_frames(&self) -> Vec<(u32, u64, u16)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                VadEvent::Audio(frame) => Some((frame.span, frame.first_sample, frame.valid)),
                _ => None,
            })
            .collect()
    }

    pub fn begins(&self) -> Vec<(String, u32, u64, u64, u64, bool)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                VadEvent::Begin {
                    segment_id,
                    span,
                    feed_from,
                    speech_from,
                    start_ms,
                    estimated,
                } => Some((
                    segment_id.clone(),
                    *span,
                    *feed_from,
                    *speech_from,
                    *start_ms,
                    *estimated,
                )),
                _ => None,
            })
            .collect()
    }

    pub fn ends(&self) -> Vec<(String, u32, u64, u64, u64, localscribe_protocol::CutReason)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                VadEvent::End {
                    segment_id,
                    span,
                    feed_to,
                    speech_to,
                    end_ms,
                    reason,
                } => Some((
                    segment_id.clone(),
                    *span,
                    *feed_to,
                    *speech_to,
                    *end_ms,
                    *reason,
                )),
                _ => None,
            })
            .collect()
    }

    pub fn gaps(&self) -> Vec<(u64, u64, u64, String)> {
        self.events
            .iter()
            .filter_map(|event| match event {
                VadEvent::Gap(gap) => Some((
                    gap.start_ms,
                    gap.end_ms,
                    gap.dropped_frames,
                    gap.reason.clone(),
                )),
                _ => None,
            })
            .collect()
    }
}

pub fn sample_ms(idx: u64) -> u64 {
    idx * 625 / 10_000
}
