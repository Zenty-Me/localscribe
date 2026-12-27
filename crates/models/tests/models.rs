use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use bzip2::{Compression, write::BzEncoder};
use localscribe_models::{EMBEDDED_MANIFEST_JSON, ModelProbeFn, ModelService};
use localscribe_protocol::{
    AppError, AppResult, ErrorCode, InstallModelRequest, ModelInstallSource, ModelJobPhase,
    ModelManager, ModelProgress, Precision, Stage,
};
use sha2::{Digest, Sha256};

const MODEL_ID: &str = "test-model";
const VERSION: &str = "v1";

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn synth_manifest(version: &str, enc: &[u8], dec: &[u8], tok: &[u8]) -> String {
    let fp_enc = b"fp32-enc";
    let fp_dec = b"fp32-dec";
    let total_int8 = enc.len() as u64 + dec.len() as u64 + tok.len() as u64;
    let total_fp32 = fp_enc.len() as u64 + fp_dec.len() as u64 + tok.len() as u64;
    serde_json::json!({
        "schema_version": 1,
        "models": [{
            "id": MODEL_ID,
            "name": "Synthetic Test Model",
            "version": version,
            "languages": ["zh", "en"],
            "sample_rate": 16000,
            "license": "MIT",
            "description": "test fixture",
            "official_archive_url": "https://example.invalid/model.tar.bz2",
            "mirrors": {
                "official": "https://example.invalid/official",
                "hf_mirror": "https://example.invalid/hf-mirror"
            },
            "variants": {
                "int8": {
                    "precision": "int8",
                    "recommended": true,
                    "total_bytes": total_int8,
                    "files": [
                        {"role": "encoder", "name": "encoder.int8.onnx", "size_bytes": enc.len(), "sha256": sha(enc)},
                        {"role": "decoder", "name": "decoder.int8.onnx", "size_bytes": dec.len(), "sha256": sha(dec)},
                        {"role": "tokens", "name": "tokens.txt", "size_bytes": tok.len(), "sha256": sha(tok)}
                    ]
                },
                "fp32": {
                    "precision": "fp32",
                    "recommended": false,
                    "total_bytes": total_fp32,
                    "files": [
                        {"role": "encoder", "name": "encoder.onnx", "size_bytes": fp_enc.len(), "sha256": sha(fp_enc)},
                        {"role": "decoder", "name": "decoder.onnx", "size_bytes": fp_dec.len(), "sha256": sha(fp_dec)},
                        {"role": "tokens", "name": "tokens.txt", "size_bytes": tok.len(), "sha256": sha(tok)}
                    ]
                }
            }
        }]
    })
    .to_string()
}

struct Fixture {
    root: PathBuf,
    models_dir: PathBuf,
    vad_path: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap().keep();
        let models_dir = root.join("models");
        let vad_path = root.join("silero_vad.onnx");
        fs::write(&vad_path, b"fake-vad").unwrap();
        Self {
            root,
            models_dir,
            vad_path,
        }
    }

    fn service(&self, manifest: &str, probe: Option<ModelProbeFn>) -> ModelService {
        ModelService::with_manifest_json(
            self.models_dir.clone(),
            self.vad_path.clone(),
            manifest,
            probe,
        )
        .unwrap()
    }

    fn write_source_dir(&self, name: &str, enc: &[u8], dec: &[u8], tok: &[u8]) -> PathBuf {
        let dir = self.root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("encoder.int8.onnx"), enc).unwrap();
        fs::write(dir.join("decoder.int8.onnx"), dec).unwrap();
        fs::write(dir.join("tokens.txt"), tok).unwrap();
        dir
    }
}

#[derive(Clone, Copy)]
struct TarEnt<'a> {
    name: &'a [u8],
    data: &'a [u8],
    kind: u8,
    link: Option<&'a [u8]>,
}

impl<'a> TarEnt<'a> {
    fn file(name: &'a str, data: &'a [u8]) -> Self {
        Self {
            name: name.as_bytes(),
            data,
            kind: b'0',
            link: None,
        }
    }
    fn dir(name: &'a str) -> Self {
        Self {
            name: name.as_bytes(),
            data: b"",
            kind: b'5',
            link: None,
        }
    }
    fn symlink(name: &'a str, target: &'a str) -> Self {
        Self {
            name: name.as_bytes(),
            data: b"",
            kind: b'2',
            link: Some(target.as_bytes()),
        }
    }
}

fn tar_bytes(entries: &[TarEnt<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    for ent in entries {
        let mut header = [0u8; 512];
        let name = ent.name;
        assert!(name.len() <= 100, "test tar entry name too long");
        header[..name.len()].copy_from_slice(name);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size = ent.data.len();
        header[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = ent.kind;
        if let Some(link) = ent.link {
            assert!(link.len() <= 100);
            header[157..157 + link.len()].copy_from_slice(link);
        }
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let sum: u32 = header.iter().map(|b| *b as u32).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(ent.data);
        let pad = (512 - (ent.data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
    }
    out.extend_from_slice(&[0u8; 1024]);
    out
}

fn write_tar_bz2(path: &Path, entries: &[TarEnt<'_>]) {
    let raw = tar_bytes(entries);
    let mut enc = BzEncoder::new(Vec::new(), Compression::best());
    enc.write_all(&raw).unwrap();
    let compressed = enc.finish().unwrap();
    fs::write(path, compressed).unwrap();
}

fn req(source: ModelInstallSource) -> InstallModelRequest {
    InstallModelRequest {
        model_id: MODEL_ID.to_string(),
        precision: Precision::Int8,
        source,
    }
}

fn install_dir(
    service: &ModelService,
    job: &str,
    dir: &Path,
) -> AppResult<localscribe_protocol::ModelSet> {
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let res = service.install_blocking(
        job,
        &req(ModelInstallSource::LocalDirectory {
            path: dir.to_string_lossy().into_owned(),
        }),
        &cancel,
        &mut |p| phases.push(p.phase),
    );
    res
}

#[test]
fn embedded_manifest_parses_expected_sizes() {
    let fx = Fixture::new();
    let service = ModelService::new(fx.models_dir.clone(), fx.vad_path.clone(), None).unwrap();
    let catalog = service.list_models().unwrap();
    assert_eq!(catalog.len(), 4);
    assert_eq!(
        catalog[0].id,
        "sherpa-onnx-qwen3-asr-0.6B-int8-2026-03-25"
    );
    assert_eq!(
        catalog[1].id,
        "sherpa-onnx-sense-voice-zh-en-ja-ko-yue-2024-07-17"
    );
    assert_eq!(catalog[2].id, "sherpa-onnx-whisper-turbo");
    let model = catalog
        .iter()
        .find(|m| m.id == "sherpa-onnx-streaming-paraformer-bilingual-zh-en")
        .expect("paraformer in catalog");
    assert_eq!(model.version, "2024-03-09-8e40c432");
    assert_eq!(model.sample_rate, 16000);
    assert_eq!(model.variants.len(), 2);

    assert!(catalog[0].variants[0].recommended);
    let int8 = model
        .variants
        .iter()
        .find(|v| v.precision == Precision::Int8)
        .unwrap();
    assert_eq!(int8.total_bytes, 237_202_501);
    assert!(!int8.installed);
    assert!(!int8.active);
    let enc = int8
        .files
        .iter()
        .find(|f| f.name == "encoder.int8.onnx")
        .unwrap();
    assert_eq!(enc.size_bytes, 165_462_184);
    let dec = int8
        .files
        .iter()
        .find(|f| f.name == "decoder.int8.onnx")
        .unwrap();
    assert_eq!(dec.size_bytes, 71_664_561);
    let tok = int8.files.iter().find(|f| f.name == "tokens.txt").unwrap();
    assert_eq!(tok.size_bytes, 75_756);

    let fp32 = model
        .variants
        .iter()
        .find(|v| v.precision == Precision::Fp32)
        .unwrap();
    assert!(!fp32.recommended);
    assert_eq!(fp32.total_bytes, 864_888_677);
    assert_eq!(
        fp32.files
            .iter()
            .find(|f| f.name == "encoder.onnx")
            .unwrap()
            .size_bytes,
        636_348_877
    );
    assert_eq!(
        fp32.files
            .iter()
            .find(|f| f.name == "decoder.onnx")
            .unwrap()
            .size_bytes,
        228_464_044
    );

    // Embedded manifest came from include_str! and must be valid JSON.
    assert!(serde_json::from_str::<serde_json::Value>(EMBEDDED_MANIFEST_JSON).is_ok());
}

#[test]
fn local_directory_import_activates_and_resolves() {
    let fx = Fixture::new();
    let enc = b"encoder-bytes";
    let dec = b"decoder-bytes";
    let tok = b"tok1\ntok2\n";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let source = fx.write_source_dir("src-local", enc, dec, tok);

    let mut phases = Vec::new();
    let cancel = AtomicBool::new(false);
    let set = service
        .install_blocking(
            "job-local",
            &req(ModelInstallSource::LocalDirectory {
                path: source.to_string_lossy().into_owned(),
            }),
            &cancel,
            &mut |p| phases.push(p.phase),
        )
        .unwrap();
    assert!(phases.contains(&ModelJobPhase::Verifying));
    assert!(phases.contains(&ModelJobPhase::Activating));
    assert_eq!(phases.last().copied(), Some(ModelJobPhase::Completed));

    let expected_dir = fx.models_dir.join(MODEL_ID).join(VERSION).join("int8");
    assert_eq!(set.encoder, expected_dir.join("encoder.int8.onnx"));
    assert_eq!(set.decoder, expected_dir.join("decoder.int8.onnx"));
    assert_eq!(set.tokens, expected_dir.join("tokens.txt"));
    assert_eq!(set.vad, fx.vad_path);
    assert_eq!(fs::read(&set.encoder).unwrap(), enc);
    assert_eq!(fs::read(&set.decoder).unwrap(), dec);
    assert_eq!(fs::read(&set.tokens).unwrap(), tok);

    let active = service.active_model().unwrap().expect("active model set");
    assert_eq!(active, set);
    let resolved = service.resolve(MODEL_ID, Precision::Int8).unwrap();
    assert_eq!(resolved, set);

    let catalog = service.catalog().unwrap();
    let int8 = catalog[0]
        .variants
        .iter()
        .find(|v| v.precision == Precision::Int8)
        .unwrap();
    assert!(int8.installed);
    assert!(int8.active);
    let fp32 = catalog[0]
        .variants
        .iter()
        .find(|v| v.precision == Precision::Fp32)
        .unwrap();
    assert!(!fp32.installed);
    assert!(!fp32.active);
    assert!(!fx.models_dir.join("staging").join("job-local").exists());
}

#[test]
fn tar_bz2_import_ignores_unrelated_files() {
    let fx = Fixture::new();
    let enc = b"encoder-from-archive";
    let dec = b"decoder-from-archive";
    let tok = b"tokens-from-archive";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let archive_path = fx.root.join("model.tar.bz2");
    write_tar_bz2(
        &archive_path,
        &[
            TarEnt::dir("sherpa-onnx-test/"),
            TarEnt::file("sherpa-onnx-test/README.md", b"readme"),
            TarEnt::file("sherpa-onnx-test/encoder.int8.onnx", enc),
            TarEnt::file("sherpa-onnx-test/decoder.int8.onnx", dec),
            TarEnt::file("sherpa-onnx-test/tokens.txt", tok),
            TarEnt::file("sherpa-onnx-test/encoder.onnx", b"other precision weight"),
            TarEnt::file("test_wavs/sample.wav", b"wav"),
        ],
    );

    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let set = service
        .install_blocking(
            "job-tar",
            &req(ModelInstallSource::LocalArchive {
                path: archive_path.to_string_lossy().into_owned(),
            }),
            &cancel,
            &mut |p| phases.push(p.phase),
        )
        .unwrap();
    assert!(phases.contains(&ModelJobPhase::Extracting));
    assert_eq!(phases.last().copied(), Some(ModelJobPhase::Completed));
    assert_eq!(fs::read(&set.encoder).unwrap(), enc);
    assert_eq!(fs::read(&set.decoder).unwrap(), dec);
    assert_eq!(fs::read(&set.tokens).unwrap(), tok);
    assert!(service.active_model().unwrap().is_some());
    assert!(!fx.models_dir.join("staging").join("job-tar").exists());
}

#[test]
fn tar_rejects_path_traversal() {
    let fx = Fixture::new();
    let enc = b"e";
    let dec = b"d";
    let tok = b"t";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let archive_path = fx.root.join("traversal.tar.bz2");
    write_tar_bz2(
        &archive_path,
        &[
            TarEnt::file("sherpa-onnx-test/encoder.int8.onnx", enc),
            TarEnt::file("../evil", b"evil"),
        ],
    );
    let err = install_archive(&service, "job-traversal", &archive_path).unwrap_err();
    assert_eq!(err.code, ErrorCode::ModelImportInvalid);
    assert!(service.active_model().unwrap().is_none());
    assert!(!fx.models_dir.join("staging").join("job-traversal").exists());
}

#[test]
fn tar_rejects_absolute_path() {
    let fx = Fixture::new();
    let manifest = synth_manifest(VERSION, b"e", b"d", b"t");
    let service = fx.service(&manifest, None);
    let archive_path = fx.root.join("absolute.tar.bz2");
    write_tar_bz2(
        &archive_path,
        &[
            TarEnt::file("/absolute/evil", b"evil"),
            TarEnt::file("sherpa-onnx-test/encoder.int8.onnx", b"e"),
        ],
    );
    let err = install_archive(&service, "job-abs", &archive_path).unwrap_err();
    assert_eq!(err.code, ErrorCode::ModelImportInvalid);
    assert!(service.active_model().unwrap().is_none());
}

#[test]
fn tar_rejects_symlink() {
    let fx = Fixture::new();
    let manifest = synth_manifest(VERSION, b"e", b"d", b"t");
    let service = fx.service(&manifest, None);
    let archive_path = fx.root.join("symlink.tar.bz2");
    write_tar_bz2(
        &archive_path,
        &[
            TarEnt::symlink("sherpa-onnx-test/encoder.int8.onnx", "tokens.txt"),
            TarEnt::file("sherpa-onnx-test/decoder.int8.onnx", b"d"),
            TarEnt::file("sherpa-onnx-test/tokens.txt", b"t"),
        ],
    );
    let err = install_archive(&service, "job-symlink", &archive_path).unwrap_err();
    assert_eq!(err.code, ErrorCode::ModelImportInvalid);
    assert!(service.active_model().unwrap().is_none());
}

#[test]
fn tar_rejects_duplicate_and_case_conflicting_names() {
    for (job, first_name, second_name) in [
        (
            "job-dup",
            "sherpa-onnx-test/tokens.txt",
            "sherpa-onnx-test/tokens.txt",
        ),
        (
            "job-case",
            "sherpa-onnx-test/tokens.txt",
            "sherpa-onnx-test/TOKENS.TXT",
        ),
    ] {
        let fx = Fixture::new();
        let manifest = synth_manifest(VERSION, b"e", b"d", b"t");
        let service = fx.service(&manifest, None);
        let archive_path = fx.root.join(format!("{job}.tar.bz2"));
        write_tar_bz2(
            &archive_path,
            &[
                TarEnt::file("sherpa-onnx-test/encoder.int8.onnx", b"e"),
                TarEnt::file("sherpa-onnx-test/decoder.int8.onnx", b"d"),
                TarEnt::file(first_name, b"t"),
                TarEnt::file(second_name, b"t"),
            ],
        );
        let err = install_archive(&service, job, &archive_path).unwrap_err();
        assert_eq!(err.code, ErrorCode::ModelImportInvalid, "job {job}");
        assert!(service.active_model().unwrap().is_none());
    }
}

fn install_archive(
    service: &ModelService,
    job: &str,
    archive: &Path,
) -> AppResult<localscribe_protocol::ModelSet> {
    let cancel = AtomicBool::new(false);
    service.install_blocking(
        job,
        &req(ModelInstallSource::LocalArchive {
            path: archive.to_string_lossy().into_owned(),
        }),
        &cancel,
        &mut |_| {},
    )
}

#[test]
fn bad_sha_fails_and_preserves_previous_active_version() {
    let fx = Fixture::new();
    let enc = b"good-encoder";
    let dec = b"good-decoder";
    let tok = b"good-tokens";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let good_dir = fx.write_source_dir("src-good", enc, dec, tok);
    let old = install_dir(&service, "job-good", &good_dir).unwrap();
    assert_eq!(service.active_model().unwrap().unwrap(), old);
    let old_encoder_bytes = fs::read(&old.encoder).unwrap();

    // Same byte length as valid encoder, different content -> SHA256 mismatch.
    let bad_enc = b"BAD!-encoder";
    assert_eq!(bad_enc.len(), enc.len());
    let bad_dir = fx.write_source_dir("src-bad", bad_enc, dec, tok);
    let cancel = AtomicBool::new(false);
    let mut phases = Vec::new();
    let err = service
        .install_blocking(
            "job-bad",
            &req(ModelInstallSource::LocalDirectory {
                path: bad_dir.to_string_lossy().into_owned(),
            }),
            &cancel,
            &mut |p| phases.push(p.phase),
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ModelHashMismatch);
    assert!(phases.contains(&ModelJobPhase::Verifying));
    assert_eq!(phases.last().copied(), Some(ModelJobPhase::Failed));

    assert_eq!(service.active_model().unwrap().unwrap(), old);
    assert_eq!(fs::read(&old.encoder).unwrap(), old_encoder_bytes);
    assert!(!fx.models_dir.join("staging").join("job-bad").exists());
}

#[test]
fn probe_failure_aborts_activation_and_cleans_staging() {
    let fx = Fixture::new();
    let enc = b"probe-enc";
    let dec = b"probe-dec";
    let tok = b"probe-tok";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let plain = fx.service(&manifest, None);
    let good_dir = fx.write_source_dir("src-probe-good", enc, dec, tok);
    let old = install_dir(&plain, "job-probe-good", &good_dir).unwrap();

    let probe_called = Arc::new(AtomicBool::new(false));
    let called = Arc::clone(&probe_called);
    let probe: ModelProbeFn = Arc::new(move |_set| {
        called.store(true, Ordering::Relaxed);
        Err(AppError::new(
            ErrorCode::AsrInitFailed,
            Stage::Models,
            "probe failed",
        ))
    });
    let probed_service = fx.service(&manifest, Some(probe));
    let other_dir = fx.write_source_dir("src-probe-other", enc, dec, tok);
    let err = install_dir(&probed_service, "job-probe", &other_dir).unwrap_err();
    assert_eq!(err.code, ErrorCode::AsrInitFailed);
    assert!(probe_called.load(Ordering::Relaxed));
    assert_eq!(probed_service.active_model().unwrap().unwrap(), old);
    assert!(!fx.models_dir.join("staging").join("job-probe").exists());
}

#[test]
fn cancel_mid_install_aborts_and_cleans_staging() {
    let fx = Fixture::new();
    let enc = vec![7u8; 256 * 1024];
    let dec = b"cancel-dec";
    let tok = b"cancel-tok";
    let manifest = synth_manifest(VERSION, &enc, dec, tok);
    let service = fx.service(&manifest, None);
    let source = fx.write_source_dir("src-cancel", &enc, dec, tok);

    let cancel = Arc::new(AtomicBool::new(false));
    let trigger = Arc::clone(&cancel);
    let mut phases = Vec::new();
    let err = service
        .install_blocking(
            "job-cancel",
            &req(ModelInstallSource::LocalDirectory {
                path: source.to_string_lossy().into_owned(),
            }),
            cancel.as_ref(),
            &mut |p| {
                phases.push(p.phase);
                if p.phase == ModelJobPhase::Downloading && p.bytes > 0 {
                    trigger.store(true, Ordering::Relaxed);
                }
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(phases.last().copied(), Some(ModelJobPhase::Cancelled));
    assert!(service.active_model().unwrap().is_none());
    assert!(!fx.models_dir.join("staging").join("job-cancel").exists());
}

#[test]
fn custom_https_rejects_plain_http() {
    let fx = Fixture::new();
    let manifest = synth_manifest(VERSION, b"e", b"d", b"t");
    let service = fx.service(&manifest, None);
    let request = req(ModelInstallSource::CustomHttps {
        base_url: "http://127.0.0.1:9".to_string(),
    });
    let cancel = AtomicBool::new(false);
    let err = service
        .install_blocking("job-http", &request, &cancel, &mut |_| {})
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    // start_install rejects synchronously as well.
    let err = service.start_install(request, |_| {}).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidArgument);
}

#[test]
fn start_install_runs_background_job_to_completion() {
    let fx = Fixture::new();
    let enc = b"async-encoder";
    let dec = b"async-decoder";
    let tok = b"async-tokens";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let source = fx.write_source_dir("src-async", enc, dec, tok);

    let recorded: Arc<Mutex<Vec<ModelJobPhase>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&recorded);
    let job_id = service
        .start_install(
            req(ModelInstallSource::LocalDirectory {
                path: source.to_string_lossy().into_owned(),
            }),
            move |p: ModelProgress| {
                sink.lock().unwrap().push(p.phase);
            },
        )
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let state = loop {
        let state = service.get_job(&job_id).unwrap();
        if matches!(
            state.phase,
            ModelJobPhase::Completed | ModelJobPhase::Failed | ModelJobPhase::Cancelled
        ) {
            break state;
        }
        assert!(Instant::now() < deadline, "job did not finish: {state:?}");
        thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        state.phase,
        ModelJobPhase::Completed,
        "job state: {state:?}"
    );
    assert_eq!(state.job_id, job_id);
    assert_eq!(state.model_id, MODEL_ID);
    assert_eq!(state.precision, Precision::Int8);
    assert!(state.error.is_none());

    let phases = recorded.lock().unwrap().clone();
    assert!(phases.contains(&ModelJobPhase::Downloading));
    assert!(phases.contains(&ModelJobPhase::Verifying));
    assert!(phases.contains(&ModelJobPhase::Activating));
    assert_eq!(phases.last().copied(), Some(ModelJobPhase::Completed));
    assert!(service.active_model().unwrap().is_some());
    assert!(service.cancel_job("no-such-job").is_err());
    assert!(service.get_job("no-such-job").is_err());
}

#[test]
fn resolve_reports_missing_vad_as_runtime_missing() {
    let fx = Fixture::new();
    let enc = b"vad-enc";
    let dec = b"vad-dec";
    let tok = b"vad-tok";
    let manifest = synth_manifest(VERSION, enc, dec, tok);
    let service = fx.service(&manifest, None);
    let source = fx.write_source_dir("src-vad", enc, dec, tok);
    install_dir(&service, "job-vad", &source).unwrap();

    let missing_vad = fx.root.join("does-not-exist.onnx");
    let service_no_vad =
        ModelService::with_manifest_json(fx.models_dir.clone(), missing_vad, &manifest, None)
            .unwrap();
    let err = service_no_vad
        .resolve(MODEL_ID, Precision::Int8)
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::RuntimeMissing);
}
