mod support;

use localscribe_audio::AudioPipeline;
use localscribe_protocol::{
    AudioEncoding, AudioFormat, CutReason, ErrorCode, PACKET_FLAG_SILENT, Stage, VadEvent,
};
use support::{Harness, ORIGIN_QPC, format_16k_pcm16, format_mono};

fn collect_audio(events: &[VadEvent]) -> (u64, Vec<f32>, Vec<(u32, u64, u16)>) {
    let mut total = 0u64;
    let mut values = Vec::new();
    let mut frames = Vec::new();
    for event in events {
        if let VadEvent::Audio(frame) = event {
            let slice = frame.valid_slice();
            total += slice.len() as u64;
            values.extend_from_slice(slice);
            frames.push((frame.span, frame.first_sample, frame.valid));
        }
    }
    (total, values, frames)
}

fn assert_contiguous(frames: &[(u32, u64, u16)], span: u32, expected_total: u64) {
    let mut expected_first = 0u64;
    let mut total = 0u64;
    for (index, &(frame_span, first_sample, valid)) in frames.iter().enumerate() {
        assert_eq!(frame_span, span, "frame {index} span mismatch");
        assert_eq!(first_sample, expected_first, "frame {index} first_sample mismatch");
        assert!(valid > 0 && valid <= 320, "frame {index} invalid valid count {valid}");
        if index + 1 < frames.len() {
            assert_eq!(valid, 320, "only the final frame may be partial");
        }
        expected_first += valid as u64;
        total += valid as u64;
    }
    assert_eq!(total, expected_total, "total valid samples mismatch");
}

#[test]
fn resample_exact_lengths_for_16k_44k1_and_48k() {
    for (rate, encoding) in [
        (16_000u32, AudioEncoding::Pcm16),
        (44_100u32, AudioEncoding::Pcm16),
        (48_000u32, AudioEncoding::Float32),
    ] {
        let format = format_mono(rate, encoding);
        let (mut harness, _vad) = Harness::with_config(
            format,
            1_000,
            localscribe_audio::AudioPipelineConfig::default(),
            0.9,
        );
        let samples = vec![0.25f32; rate as usize];
        harness.send_samples(&samples, 0);
        harness.flush(CutReason::Stop);

        let (total, values, frames) = collect_audio(&harness.events);
        assert_eq!(total, 16_000, "rate {rate} must resample to exactly one second");
        assert_contiguous(&frames, 0, 16_000);

        // Constant DC input settles to ~0.25 away from the filter's startup transient.
        let steady = &values[600..15_400];
        let mean = steady.iter().map(|&v| v as f64).sum::<f64>() / steady.len() as f64;
        assert!(
            (mean - 0.25).abs() < 0.01,
            "rate {rate} steady mean {mean} drifted from 0.25"
        );
    }
}

#[test]
fn resample_non_multiple_tail_emits_exact_rounded_count() {
    let rate = 44_100u32;
    let frames_in = 44_123u64;
    let format = format_mono(rate, AudioEncoding::Pcm16);
    let (mut harness, _vad) = Harness::with_config(
        format,
        0,
        localscribe_audio::AudioPipelineConfig::default(),
        0.9,
    );
    let samples = vec![0.25f32; frames_in as usize];
    harness.send_samples(&samples, 0);
    harness.flush(CutReason::Stop);

    let expected = ((frames_in as u128 * 16_000 + rate as u128 / 2) / rate as u128) as u64;
    assert_eq!(expected, 16_008);
    let (total, _values, frames) = collect_audio(&harness.events);
    assert_eq!(total, expected);
    let last = frames.last().copied().expect("at least one audio frame");
    assert_eq!(last.1 + last.2 as u64, expected);
    assert_contiguous(&frames, 0, expected);
}

#[test]
fn decode_pcm16_pcm24_compact_pcm24_in32_pcm32_and_float32() {
    let cases: Vec<(AudioFormat, f32)> = vec![
        (format_mono(16_000, AudioEncoding::Pcm16), 0.5),
        (format_mono(16_000, AudioEncoding::Pcm24), 0.5),
        (
            AudioFormat {
                rate: 16_000,
                channels: 1,
                channel_mask: 0x4,
                block_align: 4,
                encoding: AudioEncoding::Pcm24,
                valid_bits: 24,
            },
            0.5,
        ),
        (format_mono(16_000, AudioEncoding::Pcm32), -0.5),
        (format_mono(16_000, AudioEncoding::Float32), 0.5),
    ];

    for (format, expected) in cases {
        let encoding = format.encoding;
        let block_align = format.block_align;
        let (mut harness, _vad) = Harness::with_config(
            format,
            0,
            localscribe_audio::AudioPipelineConfig::default(),
            0.9,
        );
        let samples = vec![expected; 1024];
        harness.send_samples(&samples, 0);
        harness.flush(CutReason::Stop);

        let (total, values, _) = collect_audio(&harness.events);
        assert_eq!(total, 1024, "encoding {encoding:?} bps {block_align}");
        for value in &values {
            assert!(
                (value - expected).abs() < 2e-3,
                "encoding {encoding:?} aligned {block_align}: got {value}, expected {expected}"
            );
        }
        let level = harness.last_level.expect("level emitted");
        assert!((level.rms - expected.abs()).abs() < 2e-2);
    }
}

#[test]
fn multichannel_downmix_skips_lfe_channel() {
    // 4 channels: FL, FR, FC, LFE (channel_mask 0x0F). LFE must not enter the mono mix.
    let format = AudioFormat {
        rate: 16_000,
        channels: 4,
        channel_mask: 0x0F,
        block_align: 8,
        encoding: AudioEncoding::Pcm16,
        valid_bits: 16,
    };
    let (mut harness, _vad) = Harness::with_config(
        format,
        0,
        localscribe_audio::AudioPipelineConfig::default(),
        0.9,
    );
    let frames = 1024usize;
    let mut bytes = Vec::with_capacity(frames * 8);
    let q = |v: f32| -> [u8; 2] {
        ((v * 32_768.0) as i16).to_le_bytes()
    };
    for _ in 0..frames {
        bytes.extend_from_slice(&q(0.25)); // FL
        bytes.extend_from_slice(&q(0.25)); // FR
        bytes.extend_from_slice(&q(0.25)); // FC
        bytes.extend_from_slice(&q(1.0)); // LFE, ignored
    }
    harness.send_and_advance(frames as u32, &bytes, 0);
    harness.flush(CutReason::Stop);

    let (total, values, _) = collect_audio(&harness.events);
    assert_eq!(total, frames as u64);
    for value in &values {
        assert!(
            (value - 0.25).abs() < 1e-3,
            "LFE leaked into downmix: got {value}"
        );
    }
}

#[test]
fn sparse_channel_mask_maps_channels_by_rank() {
    // mask 0x60 = bits 5 and 6 (SL, SR) with no LFE -> both channels active, average 0.25.
    let format = AudioFormat {
        rate: 16_000,
        channels: 2,
        channel_mask: 0x60,
        block_align: 4,
        encoding: AudioEncoding::Pcm16,
        valid_bits: 16,
    };
    let (mut harness, _vad) = Harness::with_config(
        format,
        0,
        localscribe_audio::AudioPipelineConfig::default(),
        0.9,
    );
    let frames = 1024usize;
    let mut bytes = Vec::with_capacity(frames * 4);
    let q = |v: f32| -> [u8; 2] { ((v * 32_768.0) as i16).to_le_bytes() };
    for _ in 0..frames {
        bytes.extend_from_slice(&q(0.25));
        bytes.extend_from_slice(&q(0.25));
    }
    harness.send_and_advance(frames as u32, &bytes, 0);
    harness.flush(CutReason::Stop);

    let (total, values, _) = collect_audio(&harness.events);
    assert_eq!(total, frames as u64);
    for value in &values {
        assert!((value - 0.25).abs() < 1e-3);
    }
}

#[test]
fn silent_flag_packet_produces_zeros_without_reading_garbage() {
    let (mut harness, _vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        localscribe_audio::AudioPipelineConfig::default(),
        0.0,
    );
    let garbage = vec![0xFFu8; 640];
    let output = harness.send_raw(320, &garbage, PACKET_FLAG_SILENT, Some(0), Some(ORIGIN_QPC));
    let level = output.level.expect("level reported for silent packet");
    assert_eq!(level.rms, 0.0);
    assert_eq!(level.peak, 0.0);
    assert!(!level.speech_active);
    assert!(harness.events.is_empty());

    // Empty buffer with frame count also decodes as silence.
    let output = harness.send_raw(320, &[], 0, Some(320), Some(ORIGIN_QPC + 200_000));
    let level = output.level.expect("level reported for empty packet");
    assert_eq!(level.rms, 0.0);
}

#[test]
fn invalid_block_align_is_rejected() {
    let bad = AudioFormat {
        rate: 16_000,
        channels: 2,
        channel_mask: 0x3,
        block_align: 3,
        encoding: AudioEncoding::Pcm16,
        valid_bits: 16,
    };
    let vad = support::FakeVad::new(0.0);
    let err = AudioPipeline::new(
        bad,
        0,
        ORIGIN_QPC,
        vad,
        localscribe_audio::AudioPipelineConfig::default(),
    )
    .err()
    .expect("invalid format must be rejected");
    assert_eq!(err.code, ErrorCode::DeviceFormatUnsupported);
    assert_eq!(err.stage, Stage::Audio);
}
