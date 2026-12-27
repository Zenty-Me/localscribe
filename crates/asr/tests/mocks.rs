use std::time::{Duration, Instant};

use localscribe_asr::{MockAsrEngine, MockVadScorer};
use localscribe_protocol::{AppError, ErrorCode, Stage, StreamingAsrEngine, VadScorer};

#[test]
fn mock_vad_sequence_clamps_repeats_last_and_resets() {
    let mut vad = MockVadScorer::from_probabilities([-0.5, 0.25, 1.7]);
    let window = [0.0; 512];
    assert_eq!(vad.score(&window).unwrap(), 0.0);
    assert_eq!(vad.score(&window).unwrap(), 0.25);
    assert_eq!(vad.score(&window).unwrap(), 1.0);
    assert_eq!(vad.score(&window).unwrap(), 1.0);
    vad.reset();
    assert_eq!(vad.score(&window).unwrap(), 0.0);
    assert_eq!(MockVadScorer::default().score(&window).unwrap(), 0.0);
}

#[test]
fn mock_vad_energy_threshold() {
    let mut vad = MockVadScorer::from_energy_threshold(0.1);
    assert_eq!(vad.score(&[0.0; 512]).unwrap(), 0.0);
    let mut loud = [0.0f32; 512];
    for sample in &mut loud {
        *sample = 0.5;
    }
    assert_eq!(vad.score(&loud).unwrap(), 1.0);
}

#[test]
fn mock_asr_engine_returns_scripted_partials_and_final() {
    let mut asr = MockAsrEngine::new()
        .with_push_results(vec![Some("你".into()), None, Some("你好".into())])
        .with_finish_results(vec![Some("你好。".into())]);
    asr.begin().unwrap();
    assert_eq!(asr.push(&[0.0; 160]).unwrap().as_deref(), Some("你"));
    assert_eq!(asr.push(&[0.0; 160]).unwrap(), None);
    assert_eq!(asr.push(&[0.0; 160]).unwrap().as_deref(), Some("你好"));
    assert_eq!(asr.finish().unwrap().as_deref(), Some("你好。"));
    assert_eq!(asr.finish().unwrap(), None);
}

#[test]
fn mock_asr_engine_injects_errors_and_delay() {
    let error = AppError::new(ErrorCode::AsrInferenceFailed, Stage::Asr, "boom");
    let mut asr = MockAsrEngine::new().with_error(error);
    asr.begin().unwrap();
    assert_eq!(asr.push(&[0.0; 16]).unwrap_err().code, ErrorCode::AsrInferenceFailed);
    assert_eq!(asr.finish().unwrap_err().code, ErrorCode::AsrInferenceFailed);

    let mut slow = MockAsrEngine::new()
        .with_delay(Duration::from_millis(20))
        .push_result(Some("ok".into()))
        .finish_result(Some("done".into()));
    let start = Instant::now();
    slow.begin().unwrap();
    assert_eq!(slow.push(&[0.0; 16]).unwrap().as_deref(), Some("ok"));
    assert_eq!(slow.finish().unwrap().as_deref(), Some("done"));
    assert!(start.elapsed() >= Duration::from_millis(30));
}
