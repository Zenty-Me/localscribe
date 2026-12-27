use std::fs;
use std::path::{Path, PathBuf};

use localscribe_asr::{NativeRuntime, RUNTIME_FILES, probe_model_set};
use localscribe_protocol::{ErrorCode, ModelSet, Precision, Stage};

fn repo_runtime_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("apps/desktop/src-tauri/resources/native/win-x64")
}

#[test]
fn check_status_missing_dir_reports_all_files_missing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist");
    let status = NativeRuntime::check_status(&missing);
    assert!(!status.ready);
    assert_eq!(status.files.len(), RUNTIME_FILES.len());
    assert!(status.files.iter().all(|f| !f.present && !f.hash_ok));
    assert!(status.sherpa_version.is_none());
    assert!(status.ort_version.is_none());
    assert!(status.error.as_deref().unwrap_or("").contains("missing"));
}

#[test]
fn check_status_detects_hash_mismatch_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    for (name, _) in RUNTIME_FILES {
        fs::write(dir.path().join(name), b"not the real runtime file").unwrap();
    }
    let status = NativeRuntime::check_status(dir.path());
    assert!(!status.ready);
    assert_eq!(status.files.len(), RUNTIME_FILES.len());
    assert!(status.files.iter().all(|f| f.present && !f.hash_ok));
    assert!(status.error.as_deref().unwrap_or("").contains("hash mismatch"));
}

#[test]
fn check_status_accepts_bundled_runtime_files() {
    let status = NativeRuntime::check_status(&repo_runtime_dir());
    assert!(status.ready, "status error: {:?}", status.error);
    assert!(status.error.is_none());
    assert_eq!(status.files.len(), RUNTIME_FILES.len());
    assert!(status.files.iter().all(|f| f.present && f.hash_ok));
    assert_eq!(status.expected_sherpa_version, "2.0.4");
    assert_eq!(status.expected_ort_version, "1.28.2");
}

#[test]
fn init_or_get_fails_fast_for_missing_or_corrupt_runtime() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("missing");
    let err = match NativeRuntime::init_or_get(&missing) {
        Ok(_) => panic!("missing runtime should fail"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::RuntimeMissing);
    assert_eq!(err.stage, Stage::Runtime);

    let corrupt = tmp.path().join("corrupt");
    fs::create_dir(&corrupt).unwrap();
    for (name, _) in RUNTIME_FILES {
        fs::write(corrupt.join(name), b"corrupt").unwrap();
    }
    let err = match NativeRuntime::init_or_get(&corrupt) {
        Ok(_) => panic!("corrupt runtime should fail"),
        Err(err) => err,
    };
    assert_eq!(err.code, ErrorCode::RuntimeHashMismatch);
    assert_eq!(err.stage, Stage::Runtime);
}

#[test]
fn probe_model_set_propagates_runtime_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let model_set = ModelSet {
        id: "test".into(),
        arch: localscribe_protocol::ModelArch::StreamingParaformer,
        version: "1".into(),
        precision: Precision::Int8,
        conv_frontend: PathBuf::new(),
        encoder: tmp.path().join("encoder.onnx"),
        decoder: tmp.path().join("decoder.onnx"),
        tokens: tmp.path().join("tokens.txt"),
        vad: tmp.path().join("silero_vad.onnx"),
    };
    let err = probe_model_set(&tmp.path().join("missing"), &model_set).unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeMissing);
    assert_eq!(err.stage, Stage::Runtime);
}
