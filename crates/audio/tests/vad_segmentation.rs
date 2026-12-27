mod support;

use localscribe_protocol::{CutReason, VadEvent};
use support::{Harness, sample_ms};

fn audio_values(events: &[VadEvent]) -> Vec<f32> {
    let mut values = Vec::new();
    for event in events {
        if let VadEvent::Audio(frame) = event {
            values.extend_from_slice(frame.valid_slice());
        }
    }
    values
}

fn collect_frames(events: &[VadEvent]) -> Vec<(u32, u64, u16)> {
    events
        .iter()
        .filter_map(|event| match event {
            VadEvent::Audio(frame) => Some((frame.span, frame.first_sample, frame.valid)),
            _ => None,
        })
        .collect()
}

#[test]
fn onset_needs_two_consecutive_windows_with_300ms_pre_roll() {
    let (mut harness, vad) = Harness::new(support::format_16k_pcm16(), 1_000);
    // 10 windows of silence (prob 0.0), 512 samples each -> 5120 samples before onset.
    harness.send_silent_windows(10);
    assert!(harness.events.is_empty());
    assert_eq!(vad.score_count(), 10);

    // First high window arms onset, does not emit Begin.
    vad.queue(&[0.7]);
    harness.send_windows(1, 0.5);
    assert!(harness.begins().is_empty(), "single high window must not start a segment");

    // Second consecutive high window commits onset at first window start V=5120.
    vad.queue(&[0.7]);
    harness.send_windows(1, 0.5);

    let begins = harness.begins();
    assert_eq!(begins.len(), 1);
    let (id, span, feed_from, speech_from, start_ms, estimated) = begins[0].clone();
    assert_eq!(span, 0);
    assert_eq!(speech_from, 5120);
    assert_eq!(feed_from, 320); // V - 4800
    assert_eq!(start_ms, 1_000 + sample_ms(5120));
    assert!(!estimated);
    assert_eq!(harness.pipe.active_segment_id(), Some(id.as_str()));

    let frames_before_close = collect_frames(&harness.events);
    assert!(!frames_before_close.is_empty());
    assert_eq!(frames_before_close[0].1, 320);
    assert_eq!(frames_before_close[0].2, 320);

    // 19 consecutive low windows (p < 0.35) close by tail silence.
    harness.send_silent_windows(19);

    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    let (end_id, end_span, feed_to, speech_to, end_ms, reason) = ends[0].clone();
    assert_eq!(end_id, id);
    assert_eq!(end_span, 0);
    assert_eq!(speech_to, 6144); // end of last voiced window
    assert_eq!(feed_to, 15872); // 6144 + 19*512
    assert_eq!(end_ms, 1_000 + sample_ms(6144));
    assert_eq!(reason, CutReason::Silence);
    assert_eq!(harness.pipe.active_segment_id(), None);

    let frames = collect_frames(&harness.events);
    assert_eq!(frames[0], (0, 320, 320));
    let mut expected_first = 320u64;
    for (index, &(frame_span, first, valid)) in frames.iter().enumerate() {
        assert_eq!(frame_span, 0);
        assert_eq!(first, expected_first, "frame {index}");
        if index + 1 < frames.len() {
            assert_eq!(valid, 320);
        }
        expected_first += valid as u64;
    }
    assert_eq!(expected_first, 15872);
    let last = *frames.last().unwrap();
    assert_eq!(last.2, (15_872 - 320) % 320);

    // Event ordering: Begin precedes Audio frames, End is last.
    assert!(matches!(harness.events.first(), Some(VadEvent::Begin { .. })));
    assert!(matches!(harness.events.last(), Some(VadEvent::End { .. })));
}

#[test]
fn strict_dedup_uses_closed_feed_end_so_segments_never_overlap() {
    let (mut harness, vad) = Harness::new(support::format_16k_pcm16(), 0);
    // Segment 1: 2 voiced windows then 19 silence windows.
    vad.queue(&[0.9, 0.9]);
    harness.send_windows(2, 0.25);
    harness.send_silent_windows(19);
    assert_eq!(harness.ends().len(), 1);
    let first_end = harness.ends()[0].2;
    assert_eq!(first_end, 10_752);

    // Uncommitted silence: 5 windows.
    harness.send_silent_windows(5);
    let v = 10_752 + 5 * 512;
    assert_eq!(v, 13_312);

    // Segment 2 onset: pre-roll would reach 8_512, but closed_feed_end=10_752 wins.
    vad.queue(&[0.8, 0.8]);
    harness.send_windows(2, 0.5);

    let begins = harness.begins();
    assert_eq!(begins.len(), 2);
    let seg2 = &begins[1];
    assert_eq!(seg2.1, 0);
    assert_eq!(seg2.2, first_end, "feed_from must equal previous closed_feed_end");
    assert_eq!(seg2.3, v);

    let seg2_frames: Vec<_> = collect_frames(&harness.events)
        .into_iter()
        .filter(|&(_, first, _)| first >= first_end)
        .collect();
    assert!(!seg2_frames.is_empty());
    assert_eq!(seg2_frames[0].1, first_end);

    harness.flush(CutReason::Stop);
    let ends = harness.ends();
    assert_eq!(ends.len(), 2);
    assert_eq!(ends[1].5, CutReason::Stop);
    assert_eq!(ends[1].2, v + 1024);
    // flush only closes once.
    harness.flush(CutReason::Stop);
    assert_eq!(harness.ends().len(), 2);

    // No sample index is ever emitted by two segments.
    let frames = collect_frames(&harness.events);
    let mut seen = std::collections::HashSet::new();
    for (_, first, valid) in frames {
        for index in first..first + valid as u64 {
            assert!(seen.insert(index), "sample index {index} emitted twice");
        }
    }
}

#[test]
fn tail_silence_hysteresis_resets_on_voiced_window() {
    let (mut harness, vad) = Harness::new(support::format_16k_pcm16(), 0);
    vad.queue(&[0.9, 0.9]);
    harness.send_windows(2, 0.5);
    assert_eq!(harness.begins().len(), 1);

    // 18 low windows: not enough to cut.
    for _ in 0..18 {
        vad.queue(&[0.2]);
        harness.send_silent_windows(1);
    }
    assert!(harness.ends().is_empty(), "18 low windows must not cut");

    // One voiced window resets the silence counter and advances last_voice_end.
    vad.queue(&[0.4]);
    harness.send_silent_windows(1);
    assert!(harness.ends().is_empty());

    // Another 18 low windows: still open.
    for _ in 0..18 {
        vad.queue(&[0.2]);
        harness.send_silent_windows(1);
    }
    assert!(harness.ends().is_empty(), "hysteresis counter must have reset");

    // 19th consecutive low window cuts.
    vad.queue(&[0.2]);
    harness.send_silent_windows(1);
    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    let (_, _, feed_to, speech_to, _, reason) = ends[0].clone();
    assert_eq!(reason, CutReason::Silence);
    assert_eq!(speech_to, 1024 + 18 * 512 + 512);
    assert_eq!(feed_to, speech_to + 19 * 512);
}

#[test]
fn isolated_high_window_does_not_arm_onset_across_reset() {
    let (mut harness, vad) = Harness::new(support::format_16k_pcm16(), 0);
    vad.queue(&[0.9]);
    harness.send_windows(1, 0.5);
    vad.queue(&[0.1]);
    harness.send_windows(1, 0.0);
    assert!(harness.begins().is_empty());

    vad.queue(&[0.9, 0.9]);
    harness.send_windows(2, 0.5);
    let begins = harness.begins();
    assert_eq!(begins.len(), 1);
    assert_eq!(begins[0].3, 2 * 512);
}

#[test]
fn flush_emits_remaining_partial_frame_and_closes_once() {
    let (mut harness, vad) = Harness::new(support::format_16k_pcm16(), 0);
    vad.queue(&[0.9, 0.9]);
    harness.send_windows(2, 0.25);
    assert_eq!(harness.ends().len(), 0);

    harness.flush(CutReason::Pause);
    let ends = harness.ends();
    assert_eq!(ends.len(), 1);
    assert_eq!(ends[0].5, CutReason::Pause);
    assert_eq!(ends[0].2, 1024);
    assert_eq!(ends[0].3, 1024);

    let frames = collect_frames(&harness.events);
    let total: u64 = frames.iter().map(|f| f.2 as u64).sum();
    assert_eq!(total, 1024);
    let last = *frames.last().unwrap();
    assert_eq!(last.2, 64);

    let values = audio_values(&harness.events);
    assert_eq!(values.len(), 1024);
    for value in values {
        assert!((value - 0.25).abs() < 1e-3);
    }

    harness.flush(CutReason::Stop);
    assert_eq!(harness.ends().len(), 1, "second flush must be a no-op");
}
