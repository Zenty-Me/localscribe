use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bzip2::read::BzDecoder;
use localscribe_protocol::{
    AppError, AppResult, ErrorCode, InstallModelRequest, ModelArch, ModelFileRole, ModelFileSpec,
    ModelInfo, ModelInstallSource, ModelJobPhase, ModelJobState, ModelManager, ModelPrecisionInfo,
    ModelProgress, ModelSet, Precision, Stage,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const EMBEDDED_MANIFEST_JSON: &str = include_str!("../../../models/manifest.json");

pub type ModelProbeFn = Arc<dyn Fn(&ModelSet) -> AppResult<()> + Send + Sync>;

// --- Manifest (the JSON shape is frozen by models/manifest.json) ---

#[derive(Debug, Clone, Deserialize)]
struct ManifestDoc {
    models: Vec<ManifestModel>,
}

#[derive(Debug, Clone, Deserialize)]
struct ManifestModel {
    id: String,
    #[serde(default)]
    arch: ModelArch,
    name: String,
    version: String,
    languages: Vec<String>,
    sample_rate: u32,
    license: String,
    description: String,
    #[allow(dead_code)]
    #[serde(default)]
    official_archive_url: Option<String>,
    mirrors: MirrorUrls,
    variants: VariantMap,
}

#[derive(Debug, Clone, Deserialize)]
struct MirrorUrls {
    official: String,
    hf_mirror: String,
}

#[derive(Debug, Clone, Deserialize)]
struct VariantMap {
    int8: VariantSpec,
    #[serde(default)]
    fp32: Option<VariantSpec>,
}

impl VariantMap {
    fn get(&self, precision: Precision) -> Option<&VariantSpec> {
        match precision {
            Precision::Int8 => Some(&self.int8),
            Precision::Fp32 => self.fp32.as_ref(),
        }
    }
    fn all(&self) -> Vec<&VariantSpec> {
        let mut list = vec![&self.int8];
        if let Some(fp32) = &self.fp32 {
            list.push(fp32);
        }
        list
    }
}

#[derive(Debug, Clone, Deserialize)]
struct VariantSpec {
    precision: Precision,
    recommended: bool,
    total_bytes: u64,
    files: Vec<ModelFileSpec>,
}

impl VariantSpec {
    fn file(&self, role: ModelFileRole) -> AppResult<&ModelFileSpec> {
        self.files.iter().find(|f| f.role == role).ok_or_else(|| {
            err(
                ErrorCode::ModelInvalid,
                "manifest variant missing required file role",
            )
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActiveRecord {
    model_id: String,
    version: String,
    precision: Precision,
}

#[derive(Debug)]
struct JobEntry {
    cancel: Arc<AtomicBool>,
    state: ModelJobState,
}

/// Shared model catalog, verified downloader, safe offline importer, and background job runner.
pub struct ModelService {
    models_dir: PathBuf,
    vad_path: PathBuf,
    manifest: Arc<ManifestDoc>,
    probe: Option<ModelProbeFn>,
    jobs: Arc<Mutex<HashMap<String, JobEntry>>>,
}

impl ModelService {
    pub fn new(
        models_dir: PathBuf,
        vad_path: PathBuf,
        probe: Option<ModelProbeFn>,
    ) -> AppResult<Self> {
        Self::with_manifest_json(models_dir, vad_path, EMBEDDED_MANIFEST_JSON, probe)
    }

    pub fn with_manifest_json(
        models_dir: PathBuf,
        vad_path: PathBuf,
        manifest_json: &str,
        probe: Option<ModelProbeFn>,
    ) -> AppResult<Self> {
        let manifest: ManifestDoc = serde_json::from_str(manifest_json).map_err(|e| {
            err(
                ErrorCode::ModelInvalid,
                format!("manifest parse failed: {e}"),
            )
        })?;
        if manifest.models.is_empty() {
            return Err(err(ErrorCode::ModelInvalid, "manifest contains no models"));
        }
        for m in &manifest.models {
            for v in m.variants.all() {
                let expected = m.variants.get(v.precision).ok_or_else(|| {
                    err(ErrorCode::ModelInvalid, "manifest variant precision missing")
                })?;
                if v.precision != expected.precision {
                    return Err(err(
                        ErrorCode::ModelInvalid,
                        "manifest variant precision mismatch",
                    ));
                }
                let required_roles: &[ModelFileRole] = match m.arch {
                    ModelArch::SenseVoice => &[ModelFileRole::Model, ModelFileRole::Tokens],
                    ModelArch::StreamingParaformer | ModelArch::Whisper => &[
                        ModelFileRole::Encoder,
                        ModelFileRole::Decoder,
                        ModelFileRole::Tokens,
                    ],
                    ModelArch::Qwen3Asr => &[
                        ModelFileRole::ConvFrontend,
                        ModelFileRole::Encoder,
                        ModelFileRole::Decoder,
                        ModelFileRole::Tokenizer,
                    ],
                };
                for &role in required_roles {
                    let _ = v.file(role)?;
                }
                for f in &v.files {
                    if !is_safe_manifest_rel_path(&f.name) {
                        return Err(err(
                            ErrorCode::ModelInvalid,
                            format!("manifest file name is not a safe relative path: {}", f.name),
                        ));
                    }
                }
            }
        }
        fs::create_dir_all(&models_dir).map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;
        Ok(Self {
            models_dir,
            vad_path,
            manifest: Arc::new(manifest),
            probe,
            jobs: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn list_models(&self) -> AppResult<Vec<ModelInfo>> {
        self.catalog()
    }

    pub fn start_install<F>(&self, req: InstallModelRequest, on_progress: F) -> AppResult<String>
    where
        F: Fn(ModelProgress) + Send + Sync + 'static,
    {
        // Validate synchronously so callers get immediate feedback on bad requests.
        let (_model, variant) = self.find_variant(&req.model_id, req.precision)?;
        validate_source(&req.source)?;
        let total = Some(variant.total_bytes);
        let job_id = uuid::Uuid::new_v4().to_string();
        let cancel = Arc::new(AtomicBool::new(false));
        let state = ModelJobState {
            job_id: job_id.clone(),
            model_id: req.model_id.clone(),
            precision: req.precision,
            phase: ModelJobPhase::Queued,
            file: None,
            bytes: 0,
            total,
            message: None,
            error: None,
        };
        self.jobs.lock().insert(
            job_id.clone(),
            JobEntry {
                cancel: Arc::clone(&cancel),
                state,
            },
        );

        let worker = ModelService {
            models_dir: self.models_dir.clone(),
            vad_path: self.vad_path.clone(),
            manifest: Arc::clone(&self.manifest),
            probe: self.probe.clone(),
            jobs: Arc::clone(&self.jobs),
        };
        let jobs = Arc::clone(&self.jobs);
        let jid = job_id.clone();
        std::thread::spawn(move || {
            let mut cb = |p: ModelProgress| {
                let state = state_from_progress(&p);
                {
                    let mut map = jobs.lock();
                    if let Some(entry) = map.get_mut(&p.job_id) {
                        entry.state = state;
                    }
                }
                on_progress(p);
            };
            // install_blocking always emits a terminal phase (Completed/Cancelled/Failed).
            let _ = worker.install_blocking(&jid, &req, cancel.as_ref(), &mut cb);
        });

        Ok(job_id)
    }

    pub fn get_job(&self, job_id: &str) -> AppResult<ModelJobState> {
        self.jobs
            .lock()
            .get(job_id)
            .map(|e| e.state.clone())
            .ok_or_else(|| err(ErrorCode::NotFound, format!("unknown model job: {job_id}")))
    }

    pub fn cancel_job(&self, job_id: &str) -> AppResult<()> {
        let map = self.jobs.lock();
        match map.get(job_id) {
            Some(entry) => {
                entry.cancel.store(true, Ordering::Relaxed);
                Ok(())
            }
            None => Err(err(
                ErrorCode::NotFound,
                format!("unknown model job: {job_id}"),
            )),
        }
    }

    fn find_variant(
        &self,
        model_id: &str,
        precision: Precision,
    ) -> AppResult<(&ManifestModel, &VariantSpec)> {
        let model = self
            .manifest
            .models
            .iter()
            .find(|m| m.id == model_id)
            .ok_or_else(|| {
                err(
                    ErrorCode::ModelMissing,
                    format!("model not in manifest: {model_id}"),
                )
            })?;
        let variant = model.variants.get(precision).ok_or_else(|| {
            err(
                ErrorCode::ModelMissing,
                format!("precision {} not available for model {model_id}", precision.as_str()),
            )
        })?;
        if variant.precision != precision {
            return Err(err(
                ErrorCode::ModelInvalid,
                "manifest variant precision mismatch",
            ));
        }
        Ok((model, variant))
    }

    fn variant_dir(&self, model: &ManifestModel, precision: Precision) -> PathBuf {
        self.models_dir
            .join(&model.id)
            .join(&model.version)
            .join(precision.as_str())
    }

    fn read_active(&self) -> AppResult<Option<ActiveRecord>> {
        let path = self.models_dir.join("active.json");
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io_err(ErrorCode::ModelInvalid, e)),
        };
        serde_json::from_slice(&raw).map(Some).map_err(|e| {
            err(
                ErrorCode::ModelInvalid,
                format!("active.json parse failed: {e}"),
            )
        })
    }

    fn write_active(&self, model_id: &str, version: &str, precision: Precision) -> AppResult<()> {
        let record = ActiveRecord {
            model_id: model_id.to_string(),
            version: version.to_string(),
            precision,
        };
        let bytes = serde_json::to_vec_pretty(&record).map_err(|e| {
            err(
                ErrorCode::Internal,
                format!("serialize active.json failed: {e}"),
            )
        })?;
        let tmp = self
            .models_dir
            .join(format!(".active.json.tmp-{}", uuid::Uuid::new_v4()));
        let write_result = (|| -> io::Result<()> {
            let mut f = File::create(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, self.models_dir.join("active.json"))
        })();
        if let Err(e) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(io_err(ErrorCode::ModelImportInvalid, e));
        }
        Ok(())
    }

    fn build_set(
        &self,
        model: &ManifestModel,
        variant: &VariantSpec,
        dir: &Path,
    ) -> AppResult<ModelSet> {
        let (conv_frontend, encoder, decoder, tokens) = match model.arch {
            ModelArch::SenseVoice => {
                let single = variant.file(ModelFileRole::Model)?;
                let tok = variant.file(ModelFileRole::Tokens)?;
                (
                    PathBuf::new(),
                    dir.join(&single.name),
                    PathBuf::new(),
                    dir.join(&tok.name),
                )
            }
            ModelArch::StreamingParaformer | ModelArch::Whisper => {
                let encoder = variant.file(ModelFileRole::Encoder)?;
                let decoder = variant.file(ModelFileRole::Decoder)?;
                let tok = variant.file(ModelFileRole::Tokens)?;
                (
                    PathBuf::new(),
                    dir.join(&encoder.name),
                    dir.join(&decoder.name),
                    dir.join(&tok.name),
                )
            }
            ModelArch::Qwen3Asr => {
                let conv = variant.file(ModelFileRole::ConvFrontend)?;
                let encoder = variant.file(ModelFileRole::Encoder)?;
                let decoder = variant.file(ModelFileRole::Decoder)?;
                let tok_file = variant.file(ModelFileRole::Tokenizer)?;
                let tok_dir = dir
                    .join(&tok_file.name)
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| dir.to_path_buf());
                (
                    dir.join(&conv.name),
                    dir.join(&encoder.name),
                    dir.join(&decoder.name),
                    tok_dir,
                )
            }
        };
        Ok(ModelSet {
            id: model.id.clone(),
            arch: model.arch,
            version: model.version.clone(),
            precision: variant.precision,
            conv_frontend,
            encoder,
            decoder,
            tokens,
            vad: self.vad_path.clone(),
        })
    }

    fn check_vad(&self) -> AppResult<()> {
        let ok = fs::symlink_metadata(&self.vad_path)
            .map(|m| m.file_type().is_file())
            .unwrap_or(false);
        if !ok {
            return Err(err(
                ErrorCode::RuntimeMissing,
                format!("VAD model missing: {}", self.vad_path.display()),
            ));
        }
        Ok(())
    }

    fn verify_variant_dir(
        &self,
        dir: &Path,
        variant: &VariantSpec,
        cancel: Option<&AtomicBool>,
    ) -> AppResult<()> {
        for spec in &variant.files {
            let path = dir.join(&spec.name);
            verify_file(&path, spec, cancel)?;
        }
        Ok(())
    }

    fn import_directory(
        &self,
        job_id: &str,
        model_id: &str,
        variant: &VariantSpec,
        root: &str,
        staging_dir: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<()> {
        let base = Path::new(root);
        let meta = fs::symlink_metadata(base)
            .map_err(|e| import_err(format!("cannot access local directory: {e}")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(import_err("local import path must be a real directory"));
        }
        let base_canon = fs::canonicalize(base)
            .map_err(|e| import_err(format!("cannot resolve local directory: {e}")))?;

        let file_names: Vec<String> = variant.files.iter().map(|f| f.name.clone()).collect();
        let layout_has_all = |dir: &Path| -> bool {
            file_names.iter().all(|name| {
                fs::symlink_metadata(dir.join(name))
                    .map(|m| m.file_type().is_file())
                    .unwrap_or(false)
            })
        };

        let source_dir = if layout_has_all(base) {
            base.to_path_buf()
        } else {
            let mut candidates = Vec::new();
            let entries =
                fs::read_dir(base).map_err(|e| import_err(format!("read dir failed: {e}")))?;
            for entry in entries {
                let entry = entry.map_err(|e| import_err(format!("read dir failed: {e}")))?;
                let Ok(ft) = entry.file_type() else { continue };
                if ft.is_dir() && !ft.is_symlink() && layout_has_all(&entry.path()) {
                    candidates.push(entry.path());
                }
            }
            candidates.sort();
            if candidates.len() != 1 {
                return Err(import_err(
                    "local directory must contain all 3 model files at its root or in one subdirectory",
                ));
            }
            candidates.remove(0)
        };
        let source_canon = fs::canonicalize(&source_dir)
            .map_err(|e| import_err(format!("cannot resolve model directory: {e}")))?;
        if !source_canon.starts_with(&base_canon) {
            return Err(import_err("model directory escapes selected import path"));
        }

        let total = Some(variant.total_bytes);
        let mut completed: u64 = 0;
        for spec in &variant.files {
            check_cancel(cancel)?;
            let src = source_dir.join(&spec.name);
            let src_meta = fs::symlink_metadata(&src)
                .map_err(|e| import_err(format!("missing {}: {e}", spec.name)))?;
            if src_meta.file_type().is_symlink() || !src_meta.file_type().is_file() {
                return Err(import_err(format!(
                    "{} must be a regular file, not a symlink",
                    spec.name
                )));
            }
            let src_canon = fs::canonicalize(&src)
                .map_err(|e| import_err(format!("cannot resolve {}: {e}", spec.name)))?;
            if !src_canon.starts_with(&source_canon) {
                return Err(import_err(format!(
                    "{} escapes selected import directory",
                    spec.name
                )));
            }
            let mut input = File::open(&src)
                .map_err(|e| import_err(format!("open {} failed: {e}", spec.name)))?;
            let dst = staging_dir.join(&spec.name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| import_err(format!("create staging dir for {} failed: {e}", spec.name)))?;
            }
            let mut output = File::create(&dst)
                .map_err(|e| import_err(format!("create {} failed: {e}", spec.name)))?;
            let mut hasher = Sha256::new();
            let mut written = 0u64;
            let mut buf = [0u8; 64 * 1024];
            loop {
                check_cancel(cancel)?;
                let n = input
                    .read(&mut buf)
                    .map_err(|e| import_err(format!("read {} failed: {e}", spec.name)))?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > spec.size_bytes {
                    return Err(import_err(format!("{} exceeds manifest size", spec.name)));
                }
                output
                    .write_all(&buf[..n])
                    .map_err(|e| import_err(format!("write staging {} failed: {e}", spec.name)))?;
                hasher.update(&buf[..n]);
                let bytes = completed + written;
                emit(
                    progress,
                    job_id,
                    model_id,
                    variant.precision,
                    ModelJobPhase::Downloading,
                    Some(&spec.name),
                    bytes,
                    total,
                    None,
                    None,
                );
            }
            let _digest = hex::encode(hasher.finalize());
            completed += written;
        }
        Ok(())
    }

    fn import_archive(
        &self,
        job_id: &str,
        model_id: &str,
        variant: &VariantSpec,
        root: &str,
        staging_dir: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<()> {
        let archive_path = Path::new(root);
        let meta = fs::symlink_metadata(archive_path)
            .map_err(|e| import_err(format!("cannot access archive: {e}")))?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(import_err("archive path must be a regular file"));
        }
        let file = File::open(archive_path)
            .map_err(|e| import_err(format!("open archive failed: {e}")))?;
        let decoder = BzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        let mut entries = archive
            .entries()
            .map_err(|e| import_err(format!("read archive failed: {e}")))?;

        let allowed: HashMap<&str, &ModelFileSpec> =
            variant.files.iter().map(|f| (f.name.as_str(), f)).collect();
        let total = Some(variant.total_bytes);
        let mut seen_names: HashSet<String> = HashSet::new();
        let mut completed: u64 = 0;

        while let Some(entry_result) = entries.next() {
            let mut entry =
                entry_result.map_err(|e| import_err(format!("read archive entry failed: {e}")))?;
            let entry_type = entry.header().entry_type();
            let is_dir = entry_type.is_dir();
            if !is_dir && !entry_type.is_file() {
                return Err(import_err("archive contains unsupported or link entry"));
            }
            let raw_path = entry.path_bytes();
            let name = safe_tar_file_name(&raw_path, is_dir)?;
            if is_dir {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            if !seen_names.insert(lower) {
                return Err(import_err(format!(
                    "archive contains duplicate or case-conflicting name: {name}"
                )));
            }
            let Some(spec) = allowed.get(name.as_str()).copied() else {
                continue; // Ignore unrelated files (README, tests, other precision weights, ...).
            };
            if entry.size() > spec.size_bytes {
                return Err(import_err(format!("{} exceeds manifest size", spec.name)));
            }
            let dst = staging_dir.join(&spec.name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| import_err(format!("create staging dir for {} failed: {e}", spec.name)))?;
            }
            let mut output = File::create(&dst)
                .map_err(|e| import_err(format!("create staging {} failed: {e}", spec.name)))?;
            let mut hasher = Sha256::new();
            let mut written = 0u64;
            let mut buf = [0u8; 64 * 1024];
            loop {
                check_cancel(cancel)?;
                let n = entry.read(&mut buf).map_err(|e| {
                    import_err(format!("read {} from archive failed: {e}", spec.name))
                })?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > spec.size_bytes {
                    return Err(import_err(format!("{} exceeds manifest size", spec.name)));
                }
                output
                    .write_all(&buf[..n])
                    .map_err(|e| import_err(format!("write staging {} failed: {e}", spec.name)))?;
                hasher.update(&buf[..n]);
                let bytes = completed + written;
                emit(
                    progress,
                    job_id,
                    model_id,
                    variant.precision,
                    ModelJobPhase::Extracting,
                    Some(&spec.name),
                    bytes,
                    total,
                    None,
                    None,
                );
            }
            let _digest = hex::encode(hasher.finalize());
            completed += written;
        }

        for spec in &variant.files {
            let p = staging_dir.join(&spec.name);
            if !fs::symlink_metadata(&p)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false)
            {
                return Err(import_err(format!(
                    "archive missing required file: {}",
                    spec.name
                )));
            }
        }
        Ok(())
    }

    fn download_official(
        &self,
        job_id: &str,
        model: &ManifestModel,
        variant: &VariantSpec,
        base_url: &str,
        staging_dir: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<()> {
        let client = reqwest::blocking::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .connect_timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| {
                err(
                    ErrorCode::ModelDownloadFailed,
                    format!("build http client failed: {}", e.without_url()),
                )
            })?;
        let total = Some(variant.total_bytes);
        let mut completed: u64 = 0;
        for spec in &variant.files {
            check_cancel(cancel)?;
            let url = format!("{}/{}", base_url.trim_end_matches('/'), spec.name);
            let mut resp = client.get(&url).send().map_err(|e| {
                err(
                    ErrorCode::ModelDownloadFailed,
                    format!("download {} failed: {}", spec.name, e.without_url()),
                )
            })?;
            let status = resp.status();
            if !status.is_success() {
                return Err(err(
                    ErrorCode::ModelDownloadFailed,
                    format!(
                        "download {} failed with HTTP {}",
                        spec.name,
                        status.as_u16()
                    ),
                ));
            }
            let dst = staging_dir.join(&spec.name);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| io_err(ErrorCode::ModelDownloadFailed, e))?;
            }
            let mut output =
                File::create(&dst).map_err(|e| io_err(ErrorCode::ModelDownloadFailed, e))?;
            let mut hasher = Sha256::new();
            let mut written = 0u64;
            let mut buf = [0u8; 64 * 1024];
            loop {
                check_cancel(cancel)?;
                let n = resp.read(&mut buf).map_err(|e| {
                    err(
                        ErrorCode::ModelDownloadFailed,
                        format!("download read {} failed: {}", spec.name, e),
                    )
                })?;
                if n == 0 {
                    break;
                }
                written += n as u64;
                if written > spec.size_bytes {
                    return Err(err(
                        ErrorCode::ModelDownloadFailed,
                        format!("download {} exceeded manifest size", spec.name),
                    ));
                }
                output
                    .write_all(&buf[..n])
                    .map_err(|e| io_err(ErrorCode::ModelDownloadFailed, e))?;
                hasher.update(&buf[..n]);
                let bytes = completed + written;
                emit(
                    progress,
                    job_id,
                    &model.id,
                    variant.precision,
                    ModelJobPhase::Downloading,
                    Some(&spec.name),
                    bytes,
                    total,
                    None,
                    None,
                );
            }
            let _digest = hex::encode(hasher.finalize());
            completed += written;
        }
        Ok(())
    }

    fn do_install(
        &self,
        job_id: &str,
        req: &InstallModelRequest,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<ModelSet> {
        let (model, variant) = self.find_variant(&req.model_id, req.precision)?;
        validate_source(&req.source)?;
        check_cancel(cancel)?;

        let staging_root = self.models_dir.join("staging");
        fs::create_dir_all(&staging_root).map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;
        let staging_dir = staging_root.join(job_id);
        if staging_dir.exists() {
            fs::remove_dir_all(&staging_dir)
                .map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;
        }
        fs::create_dir_all(&staging_dir).map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;

        let fail_staging = |e: AppError| {
            let _ = fs::remove_dir_all(&staging_dir);
            e
        };

        match &req.source {
            ModelInstallSource::Official => {
                self.download_official(
                    job_id,
                    model,
                    variant,
                    &model.mirrors.official,
                    &staging_dir,
                    cancel,
                    progress,
                )
                .map_err(fail_staging)?;
            }
            ModelInstallSource::HfMirror => {
                self.download_official(
                    job_id,
                    model,
                    variant,
                    &model.mirrors.hf_mirror,
                    &staging_dir,
                    cancel,
                    progress,
                )
                .map_err(fail_staging)?;
            }
            ModelInstallSource::CustomHttps { base_url } => {
                self.download_official(
                    job_id,
                    model,
                    variant,
                    base_url,
                    &staging_dir,
                    cancel,
                    progress,
                )
                .map_err(fail_staging)?;
            }
            ModelInstallSource::LocalDirectory { path } => {
                self.import_directory(
                    job_id,
                    &model.id,
                    variant,
                    path,
                    &staging_dir,
                    cancel,
                    progress,
                )
                .map_err(fail_staging)?;
            }
            ModelInstallSource::LocalArchive { path } => {
                self.import_archive(
                    job_id,
                    &model.id,
                    variant,
                    path,
                    &staging_dir,
                    cancel,
                    progress,
                )
                .map_err(fail_staging)?;
            }
        }

        check_cancel(cancel)?;
        let total = Some(variant.total_bytes);
        emit(
            progress,
            job_id,
            &model.id,
            variant.precision,
            ModelJobPhase::Verifying,
            None,
            variant.total_bytes,
            total,
            None,
            None,
        );
        self.verify_variant_dir(&staging_dir, variant, Some(cancel))
            .map_err(fail_staging)?;
        check_cancel(cancel)?;

        let target_dir = self.variant_dir(model, variant.precision);
        if let Some(probe) = &self.probe {
            emit(
                progress,
                job_id,
                &model.id,
                variant.precision,
                ModelJobPhase::Probing,
                None,
                variant.total_bytes,
                total,
                None,
                None,
            );
            let staged_set = self.build_set(model, variant, &staging_dir)?;
            probe(&staged_set).map_err(fail_staging)?;
            check_cancel(cancel)?;
        }

        emit(
            progress,
            job_id,
            &model.id,
            variant.precision,
            ModelJobPhase::Activating,
            None,
            variant.total_bytes,
            total,
            None,
            None,
        );

        let parent = target_dir
            .parent()
            .ok_or_else(|| err(ErrorCode::Internal, "invalid target directory"))?
            .to_path_buf();
        fs::create_dir_all(&parent).map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;

        let existing_valid = target_dir.exists()
            && self
                .verify_variant_dir(&target_dir, variant, Some(cancel))
                .is_ok();
        if !existing_valid {
            let backup = staging_root.join(format!("{job_id}.backup"));
            if backup.exists() {
                let _ = fs::remove_dir_all(&backup);
            }
            if target_dir.exists() {
                fs::rename(&target_dir, &backup)
                    .map_err(|e| io_err(ErrorCode::ModelImportInvalid, e))?;
            }
            if let Err(e) = fs::rename(&staging_dir, &target_dir) {
                if backup.exists() {
                    let _ = fs::rename(&backup, &target_dir);
                }
                return Err(fail_staging(io_err(ErrorCode::ModelImportInvalid, e)));
            }
            if backup.exists() {
                let _ = fs::remove_dir_all(&backup);
            }
        }

        if let Err(e) = self.write_active(&model.id, &model.version, variant.precision) {
            return Err(fail_staging(e));
        }

        let _ = fs::remove_dir_all(&staging_dir);
        self.build_set(model, variant, &target_dir)
    }
}

impl ModelManager for ModelService {
    fn catalog(&self) -> AppResult<Vec<ModelInfo>> {
        let active = self.read_active().ok().flatten();
        let mut out = Vec::with_capacity(self.manifest.models.len());
        for model in &self.manifest.models {
            let install_dir = self.models_dir.join(&model.id).join(&model.version);
            let mut variants = Vec::new();
            for variant in model.variants.all() {
                let dir = self.variant_dir(model, variant.precision);
                let installed = variant.files.iter().all(|f| {
                    fs::symlink_metadata(dir.join(&f.name))
                        .map(|m| m.file_type().is_file() && m.len() == f.size_bytes)
                        .unwrap_or(false)
                });
                let is_active = installed
                    && active.as_ref().is_some_and(|a| {
                        a.model_id == model.id
                            && a.version == model.version
                            && a.precision == variant.precision
                    });
                variants.push(ModelPrecisionInfo {
                    precision: variant.precision,
                    recommended: variant.recommended,
                    total_bytes: variant.total_bytes,
                    installed,
                    active: is_active,
                    files: variant.files.clone(),
                });
            }
            out.push(ModelInfo {
                id: model.id.clone(),
                arch: model.arch,
                name: model.name.clone(),
                version: model.version.clone(),
                languages: model.languages.clone(),
                sample_rate: model.sample_rate,
                license: model.license.clone(),
                description: model.description.clone(),
                install_dir: install_dir.to_string_lossy().into_owned(),
                variants,
            });
        }
        Ok(out)
    }

    fn resolve(&self, model_id: &str, precision: Precision) -> AppResult<ModelSet> {
        let (model, variant) = self.find_variant(model_id, precision)?;
        let dir = self.variant_dir(model, precision);
        for spec in &variant.files {
            let path = dir.join(&spec.name);
            let meta = match fs::symlink_metadata(&path) {
                Ok(m) => m,
                Err(_) => {
                    return Err(err(
                        ErrorCode::ModelMissing,
                        format!("model file missing: {}", path.display()),
                    ));
                }
            };
            if !meta.file_type().is_file() || meta.file_type().is_symlink() {
                return Err(err(
                    ErrorCode::ModelMissing,
                    format!("model file missing or not regular: {}", path.display()),
                ));
            }
            if meta.len() != spec.size_bytes {
                return Err(err(
                    ErrorCode::ModelInvalid,
                    format!("model file size mismatch: {}", path.display()),
                ));
            }
        }
        self.check_vad()?;
        self.build_set(model, variant, &dir)
    }

    fn active_model(&self) -> AppResult<Option<ModelSet>> {
        let Some(active) = self.read_active()? else {
            return Ok(None);
        };
        let model = self
            .manifest
            .models
            .iter()
            .find(|m| m.id == active.model_id && m.version == active.version);
        let Some(model) = model else {
            return Ok(None);
        };
        if !model
            .variants
            .get(active.precision)
            .is_some_and(|v| v.precision == active.precision)
        {
            return Ok(None);
        }
        match self.resolve(&active.model_id, active.precision) {
            Ok(set) => Ok(Some(set)),
            Err(e) if e.code == ErrorCode::ModelMissing => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn activate(&self, model_id: &str, version: &str, precision: Precision) -> AppResult<ModelSet> {
        let (model, variant) = self.find_variant(model_id, precision)?;
        if model.version != version {
            return Err(err(
                ErrorCode::ModelMissing,
                format!("model version not installed: {model_id}@{version}"),
            ));
        }
        let dir = self.variant_dir(model, precision);
        for spec in &variant.files {
            let path = dir.join(&spec.name);
            if !fs::symlink_metadata(&path)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false)
            {
                return Err(err(
                    ErrorCode::ModelMissing,
                    format!("model file missing: {}", path.display()),
                ));
            }
        }
        self.verify_variant_dir(&dir, variant, None)?;
        self.check_vad()?;
        self.write_active(&model.id, &model.version, precision)?;
        self.build_set(model, variant, &dir)
    }

    fn install_blocking(
        &self,
        job_id: &str,
        req: &InstallModelRequest,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<ModelSet> {
        if !valid_job_id(job_id) {
            return Err(err(ErrorCode::InvalidArgument, "invalid job id"));
        }
        let total = self
            .find_variant(&req.model_id, req.precision)
            .ok()
            .map(|(_, v)| v.total_bytes);
        let result = self.do_install(job_id, req, cancel, progress);
        let staging_dir = self.models_dir.join("staging").join(job_id);
        let _ = fs::remove_dir_all(&staging_dir);

        match result {
            Ok(set) => {
                emit(
                    progress,
                    job_id,
                    &set.id,
                    set.precision,
                    ModelJobPhase::Completed,
                    None,
                    total.unwrap_or(0),
                    total,
                    None,
                    None,
                );
                Ok(set)
            }
            Err(e) => {
                let phase = if e.code == ErrorCode::Cancelled {
                    ModelJobPhase::Cancelled
                } else {
                    ModelJobPhase::Failed
                };
                emit(
                    progress,
                    job_id,
                    &req.model_id,
                    req.precision,
                    phase,
                    None,
                    0,
                    total,
                    Some(&e.message),
                    Some(&e.message),
                );
                Err(e)
            }
        }
    }
}

// --- Helpers ---

fn err(code: ErrorCode, message: impl Into<String>) -> AppError {
    AppError::new(code, Stage::Models, message)
}

fn import_err(message: impl Into<String>) -> AppError {
    err(ErrorCode::ModelImportInvalid, message)
}

fn io_err(code: ErrorCode, e: io::Error) -> AppError {
    err(code, e.to_string())
}

fn check_cancel(cancel: &AtomicBool) -> AppResult<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(err(ErrorCode::Cancelled, "model installation cancelled"))
    } else {
        Ok(())
    }
}

fn valid_job_id(job_id: &str) -> bool {
    !job_id.is_empty()
        && job_id.len() <= 128
        && job_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn validate_source(source: &ModelInstallSource) -> AppResult<()> {
    if let ModelInstallSource::CustomHttps { base_url } = source {
        let rest = base_url.strip_prefix("https://").unwrap_or("");
        if rest.is_empty()
            || base_url
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(err(
                ErrorCode::InvalidArgument,
                "CustomHttps base URL must start with https://",
            ));
        }
    }
    Ok(())
}

fn verify_file(path: &Path, spec: &ModelFileSpec, cancel: Option<&AtomicBool>) -> AppResult<()> {
    let meta = fs::symlink_metadata(path).map_err(|_| {
        err(
            ErrorCode::ModelHashMismatch,
            format!("staged file missing: {}", spec.name),
        )
    })?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(err(
            ErrorCode::ModelHashMismatch,
            format!("staged file is not regular: {}", spec.name),
        ));
    }
    if meta.len() != spec.size_bytes {
        return Err(err(
            ErrorCode::ModelHashMismatch,
            format!(
                "size mismatch for {}: expected {}, got {}",
                spec.name,
                spec.size_bytes,
                meta.len()
            ),
        ));
    }
    let mut file = File::open(path).map_err(|e| {
        err(
            ErrorCode::ModelHashMismatch,
            format!("open {} failed: {e}", spec.name),
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        if let Some(c) = cancel {
            check_cancel(c)?;
        }
        let n = file.read(&mut buf).map_err(|e| {
            err(
                ErrorCode::ModelHashMismatch,
                format!("read {} failed: {e}", spec.name),
            )
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hex::encode(hasher.finalize());
    if !digest.eq_ignore_ascii_case(&spec.sha256) {
        return Err(err(
            ErrorCode::ModelHashMismatch,
            format!("sha256 mismatch for {}", spec.name),
        ));
    }
    Ok(())
}

/// Validates a tar path and returns its basename. Rejects absolute paths, traversal,
/// non-UTF8/NUL/drive-prefixed paths, and paths deeper than one directory level.
fn safe_tar_file_name(raw: &[u8], is_dir: bool) -> AppResult<String> {
    if raw.is_empty() || raw.contains(&0) {
        return Err(import_err("archive contains empty or NUL path"));
    }
    let text =
        std::str::from_utf8(raw).map_err(|_| import_err("archive contains non-UTF8 path"))?;
    if text.starts_with('/') || text.starts_with('\\') {
        return Err(import_err("archive contains absolute path"));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(import_err("archive contains drive-prefixed path"));
    }
    let mut trimmed = text;
    if is_dir {
        while trimmed.ends_with('/') || trimmed.ends_with('\\') {
            trimmed = &trimmed[..trimmed.len() - 1];
        }
    }
    if trimmed.is_empty() {
        return Err(import_err("archive contains invalid path"));
    }
    let segments: Vec<&str> = trimmed.split(['/', '\\']).collect();
    if segments.len() > 2 {
        return Err(import_err("archive path exceeds allowed directory depth"));
    }
    for seg in &segments {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains(':') {
            return Err(import_err("archive contains unsafe path component"));
        }
    }
    Ok(segments[segments.len() - 1].to_string())
}

#[allow(clippy::too_many_arguments)]
fn emit(
    progress: &mut dyn FnMut(ModelProgress),
    job_id: &str,
    model_id: &str,
    precision: Precision,
    phase: ModelJobPhase,
    file: Option<&str>,
    bytes: u64,
    total: Option<u64>,
    message: Option<&str>,
    error: Option<&str>,
) {
    progress(ModelProgress {
        job_id: job_id.to_string(),
        model_id: model_id.to_string(),
        precision,
        phase,
        file: file.map(str::to_string),
        bytes,
        total,
        message: message.map(str::to_string),
        error: error.map(str::to_string),
    });
}

fn is_safe_manifest_rel_path(name: &str) -> bool {
    if name.is_empty() || name.contains('\\') || name.starts_with('/') || name.ends_with('/') {
        return false;
    }
    let parts: Vec<&str> = name.split('/').collect();
    if parts.len() > 2 {
        return false;
    }
    parts
        .iter()
        .all(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains(':'))
}

fn state_from_progress(p: &ModelProgress) -> ModelJobState {
    ModelJobState {
        job_id: p.job_id.clone(),
        model_id: p.model_id.clone(),
        precision: p.precision,
        phase: p.phase,
        file: p.file.clone(),
        bytes: p.bytes,
        total: p.total,
        message: p.message.clone(),
        error: p.error.clone(),
    }
}
