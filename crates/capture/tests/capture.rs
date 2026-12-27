use std::path::PathBuf;

use hound::{SampleFormat, WavSpec, WavWriter};
use localscribe_capture::{MockAudioSource, WavAudioSource, decode_to_mono_f32};
use localscribe_protocol::{
    AudioEncoding, AudioFormat, AudioSource, CaptureEndReason, CaptureSink, DeviceChoice,
    PACKET_FLAG_DATA_DISCONTINUITY, PACKET_FLAG_SILENT, RawAudioPacket, StopSignal,
};
use tempfile::TempDir;

struct RecordingSink {
    packets: Vec<(u64, u32, u32, usize, Option<u64>, Option<u64>)>,
    heartbeats: Vec<(u64, u64)>,
    events: Vec<(CaptureEndReason, String)>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            packets: Vec::new(),
            heartbeats: Vec::new(),
            events: Vec::new(),
        }
    }
}

impl CaptureSink for RecordingSink {
    fn packet(&mut self, p: RawAudioPacket<'_>) {
        self.packets.push((
            p.seq,
            p.frames,
            p.flags,
            p.bytes.len(),
            p.device_pos,
            p.qpc_100ns,
        ));
    }

    fn heartbeat(&mut self, now_100ns: u64, through_seq: u64) {
        self.heartbeats.push((now_100ns, through_seq));
    }

    fn device_event(&mut self, reason: CaptureEndReason, message: &str) {
        self.events.push((reason, message.to_string()));
    }
}

#[test]
fn decode_pcm16_pcm24_packed_24in32_pcm32_float32_and_silent() {
    // PCM16 stereo mean
    let fmt16 = AudioFormat {
        rate: 48_000,
        channels: 2,
        channel_mask: 0x3,
        block_align: 4,
        encoding: AudioEncoding::Pcm16,
        valid_bits: 16,
    };
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&16_384i16.to_le_bytes()); // +0.5
    bytes.extend_from_slice(&(-16_384i16).to_le_bytes()); // -0.5 -> mean 0.0
    let mut out = Vec::new();
    decode_to_mono_f32(&fmt16, &bytes, 1, &mut out).unwrap();
    assert_eq!(out.len(), 1);
    assert!(out[0].abs() < 1e-4);

    // Silent packet (empty bytes) appends zero frames
    decode_to_mono_f32(&fmt16, &[], 5, &mut out).unwrap();
    assert_eq!(out.len(), 6);
    assert!(out[1..].iter().all(|&v| v == 0.0));

    // PCM24 packed 3 bytes (-0.5)
    let fmt24_packed = AudioFormat {
        rate: 48_000,
        channels: 1,
        channel_mask: 0x4,
        block_align: 3,
        encoding: AudioEncoding::Pcm24,
        valid_bits: 24,
    };
    let v24 = (-4_194_304i32).to_le_bytes();
    out.clear();
    decode_to_mono_f32(&fmt24_packed, &v24[..3], 1, &mut out).unwrap();
    assert!((out[0] + 0.5).abs() < 1e-5);

    // PCM24-in-32 high-aligned (+0.5)
    let fmt24_in_32 = AudioFormat {
        rate: 48_000,
        channels: 1,
        channel_mask: 0x4,
        block_align: 4,
        encoding: AudioEncoding::Pcm24,
        valid_bits: 24,
    };
    let v24_hi = (4_194_304i32 << 8).to_le_bytes();
    out.clear();
    decode_to_mono_f32(&fmt24_in_32, &v24_hi, 1, &mut out).unwrap();
    assert!((out[0] - 0.5).abs() < 1e-5);

    // 5.1 Float32 excludes LFE (channel bit 0x8 = channel index 3)
    let fmt_51 = AudioFormat {
        rate: 48_000,
        channels: 6,
        channel_mask: 0x3F,
        block_align: 24,
        encoding: AudioEncoding::Float32,
        valid_bits: 32,
    };
    let samples_51 = [0.2f32, 0.2, 0.2, 1.0 /* LFE */, 0.2, 0.2];
    let mut b51 = Vec::new();
    for s in samples_51 {
        b51.extend_from_slice(&s.to_le_bytes());
    }
    out.clear();
    decode_to_mono_f32(&fmt_51, &b51, 1, &mut out).unwrap();
    assert!((out[0] - 0.2).abs() < 1e-5, "expected LFE excluded, got {}", out[0]);
}

#[test]
fn wav_audio_source_replays_44100_and_48000_accurately() {
    let dir = TempDir::new().unwrap();
    for rate in [44_100u32, 48_000u32] {
        let path: PathBuf = dir.path().join(format!("tone_{rate}.wav"));
        let spec = WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let total_frames = rate / 5; // 200ms
        let mut writer = WavWriter::create(&path, spec).unwrap();
        for i in 0..total_frames {
            let v = ((i as f32 * 0.1).sin() * 16_000.0) as i16;
            writer.write_sample(v).unwrap();
            writer.write_sample(v).unwrap();
        }
        writer.finalize().unwrap();

        let mut src = WavAudioSource::new(path, false);
        let ep = src.open(&DeviceChoice::DefaultMultimedia).unwrap();
        assert_eq!(ep.format.rate, rate);
        assert_eq!(ep.format.channels, 2);

        let mut sink = RecordingSink::new();
        let stop = StopSignal::new();
        let reason = src.run(&mut sink, &stop).unwrap();
        assert_eq!(reason, CaptureEndReason::Stopped);
        let frames_got: u32 = sink.packets.iter().map(|p| p.1).sum();
        assert_eq!(frames_got, total_frames);
        assert!(sink.packets.len() >= 10);
    }
}

#[test]
fn mock_audio_source_handles_silence_discontinuity_heartbeat_and_device_events() {
    let mut src = MockAudioSource::with_default_endpoint();
    src.push_packet(960, 0.25)
        .push_silent(960)
        .push_discontinuity(480)
        .push_heartbeat(Some(500_000))
        .push_default_device_changed();

    let ep = src.open(&DeviceChoice::DefaultMultimedia).unwrap();
    assert!(ep.is_default_choice);

    let mut sink = RecordingSink::new();
    let stop = StopSignal::new();
    let reason = src.run(&mut sink, &stop).unwrap();
    assert_eq!(reason, CaptureEndReason::DefaultDeviceChanged);
    assert_eq!(sink.packets.len(), 3);
    assert_eq!(sink.packets[1].2 & PACKET_FLAG_SILENT, PACKET_FLAG_SILENT);
    assert_eq!(sink.packets[1].3, 0);
    assert_eq!(
        sink.packets[2].2 & PACKET_FLAG_DATA_DISCONTINUITY,
        PACKET_FLAG_DATA_DISCONTINUITY
    );
    assert_eq!(sink.heartbeats, vec![(500_000, 3)]);
    assert_eq!(sink.events.len(), 1);
    assert_eq!(sink.events[0].0, CaptureEndReason::DefaultDeviceChanged);
}
