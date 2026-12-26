use std::{path::PathBuf, sync::atomic::AtomicBool};

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    Int8,
    Fp32,
}

impl Precision {
    pub fn as_str(&self) -> &'static str {
        match self {
            Precision::Int8 => "int8",
            Precision::Fp32 => "fp32",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InferenceBackend {
    Cpu,
    Mock,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RuntimeFileStatus {
    pub name: String,
    pub present: bool,
    pub hash_ok: bool,
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RuntimeStatus {
    pub ready: bool,
    pub runtime_dir: String,
    pub sherpa_version: Option<String>,
    pub ort_version: Option<String>,
    pub expected_sherpa_version: String,
    pub expected_ort_version: String,
    pub backend: InferenceBackend,
    pub files: Vec<RuntimeFileStatus>,
    pub error: Option<String>,
}

pub trait StreamingAsrEngine {
    fn warmup(&mut self) -> AppResult<()>;
    fn begin(&mut self) -> AppResult<()>;
    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>>;
    fn finish(&mut self) -> AppResult<Option<String>>;
    fn abort(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFileRole {
    Encoder,
    Decoder,
    Tokens,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelFileSpec {
    pub role: ModelFileRole,
    pub name: String,
    pub size_bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelInstallSource {
    Official,
    HfMirror,
    CustomHttps { base_url: String },
    LocalDirectory { path: String },
    LocalArchive { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelPrecisionInfo {
    pub precision: Precision,
    pub recommended: bool,
    pub total_bytes: u64,
    pub installed: bool,
    pub active: bool,
    pub files: Vec<ModelFileSpec>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub languages: Vec<String>,
    pub sample_rate: u32,
    pub license: String,
    pub description: String,
    pub install_dir: String,
    pub variants: Vec<ModelPrecisionInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelSet {
    pub id: String,
    pub version: String,
    pub precision: Precision,
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub tokens: PathBuf,
    pub vad: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelJobPhase {
    Queued,
    Downloading,
    Extracting,
    Verifying,
    Probing,
    Activating,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelProgress {
    pub job_id: String,
    pub model_id: String,
    pub precision: Precision,
    pub phase: ModelJobPhase,
    pub file: Option<String>,
    pub bytes: u64,
    pub total: Option<u64>,
    pub message: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ModelJobState {
    pub job_id: String,
    pub model_id: String,
    pub precision: Precision,
    pub phase: ModelJobPhase,
    pub file: Option<String>,
    pub bytes: u64,
    pub total: Option<u64>,
    pub message: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct InstallModelRequest {
    pub model_id: String,
    pub precision: Precision,
    pub source: ModelInstallSource,
}

pub trait ModelManager: Send + Sync {
    fn catalog(&self) -> AppResult<Vec<ModelInfo>>;
    fn resolve(&self, model_id: &str, precision: Precision) -> AppResult<ModelSet>;
    fn active_model(&self) -> AppResult<Option<ModelSet>>;
    fn activate(&self, model_id: &str, version: &str, precision: Precision) -> AppResult<ModelSet>;
    fn install_blocking(
        &self,
        job_id: &str,
        req: &InstallModelRequest,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<ModelSet>;
}
