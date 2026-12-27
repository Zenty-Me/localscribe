use std::{fs, path::Path, process::Command};

use hound::{SampleFormat, WavSpec, WavWriter};
use serde_json::Value;

fn bench() -> Command {
    Command::new(env!("CARGO_BIN_EXE_localscribe-bench"))
}

fn write_speech_wav(path: &Path, sample_rate: u32) {
    let spec = WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(path, spec).expect("create wav");
    let total_frames = sample_rate * 4;
    for i in 0..total_frames {
        let t = i as f32 / sample_rate as f32;
        let sample = if (0.5..2.5).contains(&t) {
            let tone = (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            (tone * 0.35 * i16::MAX as f32) as i16
        } else {
            0
        };
        writer.write_sample(sample).expect("write sample");
    }
    writer.finalize().expect("finalize wav");
}

#[test]
fn models_list_json_contains_embedded_model() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let output = bench()
        .args([
            "models",
            "list",
            "--json",
            "--models-dir",
            tmp.path().join("models").to_str().expect("utf8 path"),
            "--runtime-dir",
            tmp.path().join("runtime").to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run bench");
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let value: Value = serde_json::from_str(&stdout).expect("valid models JSON");
    let catalog = value.as_array().expect("catalog array");
    let paraformer = catalog
        .iter()
        .find(|model| {
            model.get("id").and_then(|id| id.as_str())
                == Some("sherpa-onnx-streaming-paraformer-bilingual-zh-en")
        })
        .expect("embedded paraformer model missing");
    let variants = paraformer
        .get("variants")
        .and_then(|v| v.as_array())
        .expect("variants array");
    assert_eq!(variants.len(), 2);
    assert!(
        catalog.iter().any(|model| {
            model.get("id").and_then(|id| id.as_str())
                == Some("sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17")
        }),
        "sense-voice model missing from {stdout}"
    );
}

#[test]
fn runtime_missing_files_reports_json_and_nonzero_exit() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let runtime_dir = tmp.path().join("empty-runtime");
    fs::create_dir_all(&runtime_dir).expect("runtime dir");
    let output = bench()
        .args([
            "runtime",
            "--json",
            "--runtime-dir",
            runtime_dir.to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run bench");
    assert!(
        !output.status.success(),
        "runtime command should fail on empty runtime dir"
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let value: Value = serde_json::from_str(&stdout).expect("valid runtime JSON");
    assert_eq!(value.get("ready").and_then(|v| v.as_bool()), Some(false));
    let files = value
        .get("files")
        .and_then(|v| v.as_array())
        .expect("files array");
    assert!(!files.is_empty(), "runtime JSON must list expected files");
    assert!(files.iter().any(|file| {
        file.get("name").and_then(|name| name.as_str()) == Some("silero_vad.onnx")
    }));
    assert!(files
        .iter()
        .all(|file| file.get("present").and_then(|v| v.as_bool()) == Some(false)));
}

#[test]
fn replay_mock_generates_metrics_json_and_markdown() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let wav_path = tmp.path().join("speech.wav");
    write_speech_wav(&wav_path, 16_000);
    let md_path = tmp.path().join("export.md");
    let data_dir = tmp.path().join("data");
    let models_dir = tmp.path().join("models");
    let runtime_dir = tmp.path().join("runtime");

    let output = bench()
        .args([
            "replay",
            "--input",
            wav_path.to_str().expect("utf8 path"),
            "--mock",
            "--json",
            "--export-md",
            md_path.to_str().expect("utf8 path"),
            "--data-dir",
            data_dir.to_str().expect("utf8 path"),
            "--models-dir",
            models_dir.to_str().expect("utf8 path"),
            "--runtime-dir",
            runtime_dir.to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run bench");
    assert!(
        output.status.success(),
        "status={:?} stdout={} stderr={}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let report: Value = serde_json::from_str(&stdout).expect("valid replay JSON");
    assert_eq!(report.get("status").and_then(|v| v.as_str()), Some("completed"));
    assert_eq!(
        report.get("audio_duration_ms").and_then(|v| v.as_u64()),
        Some(4000)
    );
    assert!(
        report
            .get("elapsed_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            > 0
    );
    assert!(report.get("metrics").is_some(), "metrics must be present");
    assert!(report.get("queue_watermarks").is_some());
    let segments = report
        .get("segments")
        .and_then(|v| v.as_array())
        .expect("segments array");
    assert!(!segments.is_empty(), "mock replay should commit segments");
    assert!(report
        .get("final_text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .contains("mock"));
    assert!(
        report
            .get("saved_segments")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            >= 1
    );
    assert!(md_path.is_file(), "markdown export must exist");
    let markdown = fs::read_to_string(&md_path).expect("read markdown export");
    assert!(!markdown.trim().is_empty(), "markdown export must not be empty");
}
