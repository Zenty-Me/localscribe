mod support;

use localscribe_audio::AudioPipelineConfig;
use localscribe_protocol::{CutReason, VadEvent, PACKET_FLAG_DATA_DISCONTINUITY};
use support::{Harness, NS_PER_MS, ORIGIN_QPC, format_16k_pcm16};

fn audio_stats(events: &[VadEvent], span: u32) -> (u64, Option<u64>, Option<u64>) {
    let mut total = 0u64;
    let mut first = None;
    let mut last_end = None;
    for event in events {
        if let VadEvent::Audio(frame) = event
            && frame.span == span
        {
            let valid = frame.valid_slice().len() as u64;
            total += valid;
            let start = frame.first_sample;
            let end = start + valid;
            if first.is_none() || start < first.unwrap() {
                first = Some(start);
            }
            if last_end.is_none() || end > last_end.unwrap() {
                last_end = Some(end);
            }
        }
    }
    (total, first, last_end)
}

#[test]
fn soft_split_requires_18s_and_four_window_pause() {
    let (mut harness, _vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        AudioPipelineConfig::default(),
        0.9,
    );
    harness.default_frames = 512;
    // 564 * 512 = 288_768 samples (> 18s = 288_000), still below 20s hard split.
    harness.send_windows(564, 0.5);
    assert_eq!(harness.begins().len(), 1);
    assert!(harness.ends().is_empty(), "continuous voiced windows must not split");
    assert_eq!(harness.pipe.active_segment_id().is_some(), true);

    // 3 silence windows -> not enough for the 4-window short pause.
    harness.vad.queue(&[0.0, 0.0, 0.0]);
    harness.send_silent_windows(3);
    assert!(harness.ends().is_empty(), "3-window pause must not soft split");

    // 4th consecutive silence window triggers Soft cut.
    harness.vad.queue(&[0.0]);
    harness.send_silent_windows(1);
    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    let (_, span, feed_to, speech_to, end_ms, reason) = ends[0].clone();
    assert_eq!(reason, CutReason::Soft);
    assert_eq!(span, 0);
    assert_eq!(speech_to, 564 * 512);
    assert_eq!(feed_to, 564 * 512 + 4 * 512);
    assert_eq!(end_ms, (564 * 512) / 16);
    assert_eq!(harness.pipe.active_segment_id(), None);

    let (total, first, last_end) = audio_stats(&harness.events, 0);
    assert_eq!(total, 564 * 512 + 4 * 512);
    assert_eq!(first, Some(0));
    assert_eq!(last_end, Some(564 * 512 + 4 * 512));
}

#[test]
fn hard_split_at_320000_samples_reopens_immediately_without_two_window_wait() {
    let (mut harness, _vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        AudioPipelineConfig::default(),
        0.9,
    );
    // 625 * 512 = 320_000 samples exactly.
    harness.send_windows(625, 0.5);

    let begins = harness.begins();
    let ends = harness.ends();
    assert_eq!(begins.len(), 2, "hard split must open a continuation segment");
    assert_eq!(ends.len(), 1);
    let (first_id, _, _, _, _, _) = begins[0].clone();
    let (second_id, second_span, second_feed_from, second_speech_from, second_start_ms, _) =
        begins[1].clone();
    assert_ne!(first_id, second_id);
    assert_eq!(second_span, 0);
    assert_eq!(second_feed_from, 320_000);
    assert_eq!(second_speech_from, 320_000);
    assert_eq!(second_start_ms, 20_000);

    let (end_id, end_span, feed_to, speech_to, _, reason) = ends[0].clone();
    assert_eq!(end_id, first_id);
    assert_eq!(end_span, 0);
    assert_eq!(feed_to, 320_000);
    assert_eq!(speech_to, 320_000);
    assert_eq!(reason, CutReason::Hard);

    // End(Hard) must be immediately followed by Begin of the new segment.
    let end_pos = harness
        .events
        .iter()
        .position(|e| matches!(e, VadEvent::End { .. }))
        .unwrap();
    let begin2_pos = harness
        .events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, VadEvent::Begin { .. }))
        .nth(1)
        .unwrap()
        .0;
    assert_eq!(begin2_pos, end_pos + 1);

    let (seg1_total, _, seg1_end) = audio_stats(&harness.events, 0);
    assert_eq!(seg1_total, 320_000);
    assert_eq!(seg1_end, Some(320_000));

    // One voiced window continues the new segment without waiting for two onset windows.
    harness.send_windows(1, 0.5);
    assert_eq!(harness.ends().len(), 1, "no new cut after continuation window");
    assert_eq!(harness.begins().len(), 2);
    // The continuation segment receives the next window's audio [320_000, 320_512).
    let seg2_frames: Vec<_> = harness
        .events
        .iter()
        .filter_map(|e| match e {
            VadEvent::Audio(frame) if frame.first_sample >= 320_000 => Some(frame),
            _ => None,
        })
        .collect();
    assert_eq!(seg2_frames[0].first_sample, 320_000);
    assert_eq!(seg2_frames[0].valid, 320);

    harness.flush(CutReason::Stop);
    let ends = harness.ends();
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[1].0, second_id);
    assert_eq!(ends[1].2, 320_512);
    assert_eq!(ends[1].3, 320_512);
    assert_eq!(ends[1].5, CutReason::Stop);
}

#[test]
fn heartbeat_decay_and_no_signal_and_stale_through_seq() {
    let (mut harness, _vad) = Harness::new(format_16k_pcm16(), 0);
    let out = harness.send_constant(320, 0.5, 0);
    let level = out.level.expect("packet level");
    assert!((level.rms - 0.5).abs() < 1e-2);
    assert!((level.peak - 0.5).abs() < 1e-2);
    let seq = harness.seq - 1;
    let levels_before = harness.levels.len();

    // through_seq ahead of consumed packets -> heartbeat is ignored.
    harness.heartbeat(ORIGIN_QPC + 10_000_000, seq + 50);
    assert_eq!(harness.levels.len(), levels_before);

    // Exactly 100ms: not decayed yet.
    harness.heartbeat(ORIGIN_QPC + 100 * NS_PER_MS, seq);
    assert_eq!(harness.levels.len(), levels_before);

    // 101ms: decayed levels, but not "no signal" yet (timeout 3000ms).
    harness.heartbeat(ORIGIN_QPC + 101 * NS_PER_MS, seq);
    assert_eq!(harness.levels.len(), levels_before + 1);
    let level = harness.last_level.unwrap();
    assert_eq!(level.rms, 0.0);
    assert_eq!(level.peak, 0.0);
    assert_eq!(level.speech_prob, 0.0);
    assert!(!level.speech_active);
    assert!(!level.no_signal);

    // Exactly 3000ms: still not "no signal".
    harness.heartbeat(ORIGIN_QPC + 3_000 * NS_PER_MS, seq);
    assert!(!harness.last_level.unwrap().no_signal);

    // 3001ms: no signal flag set.
    harness.heartbeat(ORIGIN_QPC + 3_001 * NS_PER_MS, seq);
    assert!(harness.last_level.unwrap().no_signal);

    // No packet ever received: elapsed measured from session origin.
    let (mut idle, _vad) = Harness::new(format_16k_pcm16(), 0);
    idle.heartbeat(ORIGIN_QPC + 101 * NS_PER_MS, 0);
    let level = idle.last_level.unwrap();
    assert_eq!(level.rms, 0.0);
    assert!(!level.no_signal);
    idle.heartbeat(ORIGIN_QPC + 3_001 * NS_PER_MS, 0);
    assert!(idle.last_level.unwrap().no_signal);
}

#[test]
fn heartbeat_closes_active_segment_with_no_packet_after_600ms() {
    let (mut harness, _vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        AudioPipelineConfig::default(),
        0.9,
    );
    harness.send_windows(2, 0.5);
    assert_eq!(harness.begins().len(), 1);
    assert!(harness.ends().is_empty());
    let seq = harness.seq - 1;
    let last_voice_qpc = harness.qpc; // end of last voiced window = ORIGIN + 64ms

    // 599ms after last voiced audio: still open.
    harness.heartbeat(last_voice_qpc + 599 * NS_PER_MS, seq);
    assert!(harness.ends().is_empty());

    // 600ms: close with NoPacket.
    harness.heartbeat(last_voice_qpc + 600 * NS_PER_MS, seq);
    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].5, CutReason::NoPacket);
    assert_eq!(ends[0].2, 1024);
    assert_eq!(ends[0].3, 1024);
    assert_eq!(harness.pipe.active_segment_id(), None);

    // Repeated heartbeat and flush do not emit a duplicate End.
    harness.heartbeat(last_voice_qpc + 900 * NS_PER_MS, seq);
    harness.flush(CutReason::Stop);
    assert_eq!(harness.ends().len(), 1);

    let (total, first, end) = audio_stats(&harness.events, 0);
    assert_eq!(total, 1024);
    assert_eq!(first, Some(0));
    assert_eq!(end, Some(1024));
}

#[test]
fn discontinuity_flag_emits_gap_and_isolates_spans_and_vad_state() {
    let (mut harness, vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        AudioPipelineConfig::default(),
        0.9,
    );
    let bytes_512 = support::pcm16_mono_bytes(&vec![0.5f32; 512]);

    harness.send_raw(512, &bytes_512, 0, Some(0), Some(ORIGIN_QPC));
    harness.send_raw(512, &bytes_512, 0, Some(512), Some(ORIGIN_QPC + 320_000));
    assert_eq!(harness.begins().len(), 1);
    assert_eq!(vad.reset_count(), 0);

    // DATA_DISCONTINUITY with 100ms QPC jump and contiguous device_pos.
    let gap_packet_qpc = ORIGIN_QPC + 640_000 + 1_000_000;
    harness.send_raw(
        512,
        &bytes_512,
        PACKET_FLAG_DATA_DISCONTINUITY,
        Some(1024),
        Some(gap_packet_qpc),
    );

    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].1, 0);
    assert_eq!(ends[0].2, 1024);
    assert_eq!(ends[0].3, 1024);
    assert_eq!(ends[0].5, CutReason::Gap);

    let gaps = harness.gaps();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].0, 64);
    assert_eq!(gaps[0].1, 164);
    assert_eq!(gaps[0].2, 1_600);
    assert_eq!(gaps[0].3, "data_discontinuity");
    assert_eq!(vad.reset_count(), 1);

    // Audio emitted before End(Gap) belongs to span 0 and totals exactly 1024 samples.
    let (total0, _, end0) = audio_stats(&harness.events, 0);
    assert_eq!(total0, 1024);
    assert_eq!(end0, Some(1024));

    // Next two windows open a fresh segment in span 1, isolated from old segment.
    harness.send_raw(512, &bytes_512, 0, Some(1536), Some(gap_packet_qpc + 320_000));
    assert_eq!(harness.begins().len(), 2);
    let begins = harness.begins();
    assert_eq!(begins[1].1, 1, "new span after gap");
    assert_eq!(begins[1].3, 1024);
    assert_eq!(begins[1].2, 1024);
    assert_eq!(begins[1].4, 164);
    assert_eq!(harness.ends().len(), 1);

    // Device position jump (no discontinuity flag): gap dropped frames = pos delta.
    let jump_qpc = gap_packet_qpc + 640_000;
    harness.send_raw(512, &bytes_512, 0, Some(4096), Some(jump_qpc));
    let ends = harness.ends();
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[1].1, 1);
    assert_eq!(ends[1].5, CutReason::Gap);
    let gaps = harness.gaps();
    assert_eq!(gaps.len(), 2);
    assert_eq!(gaps[1].2, 4096 - 2048);
    assert_eq!(gaps[1].3, "device_pos_jump");
    assert_eq!(vad.reset_count(), 2);

    let (total1, first1, end1) = audio_stats(&harness.events, 1);
    assert_eq!(total1, 1024);
    assert_eq!(first1, Some(1024));
    assert_eq!(end1, Some(2048));

    harness.flush(CutReason::Stop);
    assert_eq!(harness.ends().len(), 2);
}

#[test]
fn record_dropped_frames_closes_active_segment_and_advances_timeline() {
    let (mut harness, vad) = Harness::with_config(
        format_16k_pcm16(),
        0,
        AudioPipelineConfig::default(),
        0.9,
    );
    harness.send_windows(2, 0.25);
    assert_eq!(harness.begins().len(), 1);

    let out = harness.dropped(16_000, "queue_overflow");
    assert!(out.level.is_none());
    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].1, 0);
    assert_eq!(ends[0].2, 1024);
    assert_eq!(ends[0].5, CutReason::Gap);

    let gaps = harness.gaps();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].0, 64);
    assert_eq!(gaps[0].1, 1_064);
    assert_eq!(gaps[0].2, 16_000);
    assert_eq!(gaps[0].3, "queue_overflow");
    assert_eq!(vad.reset_count(), 1);
    assert_eq!(harness.pipe.current_span(), 1);

    // Advance the capture clock/position as if the dropped 1s of audio had been skipped.
    harness.seq += 1;
    harness.pos += 16_000;
    harness.qpc += 16_000 * 625;
    harness.send_windows(2, 0.25);

    let begins = harness.begins();
    assert_eq!(begins.len(), 2);
    assert_eq!(begins[1].1, 1, "post-drop segment is a new span");
    assert_eq!(begins[1].2, 1024);
    assert_eq!(begins[1].3, 1024);
    assert_eq!(begins[1].4, 1_064, "post-drop timeline starts after the gap");

    harness.flush(CutReason::Stop);
    let ends = harness.ends();
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[1].5, CutReason::Stop);
    assert_eq!(ends[1].1, 1);

    let (total1, first1, end1) = audio_stats(&harness.events, 1);
    assert_eq!(total1, 1024);
    assert_eq!(first1, Some(1024));
    assert_eq!(end1, Some(2048));
}
