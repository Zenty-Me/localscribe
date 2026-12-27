use std::path::{Path, PathBuf};
use std::sync::Arc;

use localscribe_asr::{
    EXPECTED_ORT_VERSION, EXPECTED_SHERPA_VERSION, NativeRuntime, SileroVadScorer,
};
use localscribe_protocol::{ErrorCode, ModelSet, Precision, VadScorer};

fn runtime_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("apps/desktop/src-tauri/resources/native/win-x64")
}

#[test]
#[ignore = "requires bundled native runtime DLLs (win-x64)"]
fn real_runtime_loads_and_silero_vad_scores_windows() {
    let dir = runtime_dir();
    let rt = NativeRuntime::init_or_get(&dir).expect("runtime should initialize");
    let again = NativeRuntime::init_or_get(&dir).expect("singleton should be reused");
    assert!(Arc::ptr_eq(&rt, &again));

    let status = NativeRuntime::check_status(&dir);
    assert!(status.ready, "status error: {:?}", status.error);
    let sherpa = status.sherpa_version.as_deref().expect("sherpa version");
    let ort = status.ort_version.as_deref().expect("ort version");
    assert!(
        sherpa.starts_with(EXPECTED_SHERPA_VERSION),
        "unexpected sherpa version: {sherpa}"
    );
    assert!(
        ort.starts_with(EXPECTED_ORT_VERSION),
        "unexpected ort version: {ort}"
    );

    let mut vad: SileroVadScorer = rt
        .create_silero_vad(&dir.join("silero_vad.onnx"))
        .expect("silero vad should load");
    let silence = [0.0f32; 512];
    let p_silence = vad.score(&silence).expect("score silence");
    assert!((0.0..=1.0).contains(&p_silence));
    assert!(p_silence < 0.5, "silence scored too high: {p_silence}");

    let mut sine = [0.0f32; 512];
    for (i, sample) in sine.iter_mut().enumerate() {
        *sample = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 16_000.0).sin() * 0.5;
    }
    let p_sine = vad.score(&sine).expect("score sine");
    assert!(p_sine.is_finite());
    assert!((0.0..=1.0).contains(&p_sine));

    vad.reset();
    let p_silence_again = vad.score(&silence).expect("score silence after reset");
    assert!((p_silence_again - p_silence).abs() < 1e-6);

    let err = match rt.create_silero_vad(&dir.join("missing.onnx")) {
        Ok(_) => panic!("missing vad model should fail"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::ModelMissing);

    let missing_model = ModelSet {
        id: "test".into(),
        arch: localscribe_protocol::ModelArch::StreamingParaformer,
        version: "1".into(),
        precision: Precision::Int8,
        conv_frontend: PathBuf::new(),
        encoder: dir.join("missing-encoder.onnx"),
        decoder: dir.join("missing-decoder.onnx"),
        tokens: dir.join("missing-tokens.txt"),
        vad: dir.join("silero_vad.onnx"),
    };
    let err = match rt.create_paraformer(&missing_model, 2) {
        Ok(_) => panic!("missing paraformer files should fail"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::ModelMissing);
    assert_eq!(err.stage, localscribe_protocol::Stage::Asr);
}
