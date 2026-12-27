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
    Cuda,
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

    /// Maximum 20ms audio frames buffered in the ASR queue before backpressure isolation.
    /// Streaming engines default to 25 (500ms); bidirectional offline engines override higher
    /// so full-utterance finalization does not drop the start of the next sentence.
    fn max_queue_frames(&self) -> usize {
        25
    }

    /// Optional whole-utterance finalization hook used when speed compensation stretches
    /// the entire utterance in a single seamless WSOLA pass instead of chunk boundaries.
    fn finish_with_audio(&mut self, _samples: &[f32]) -> Option<AppResult<Option<String>>> {
        None
    }

    /// True for autoregressive LLM-based recognizers (e.g. Qwen3-ASR) where redundant
    /// chunked partial decodes during sped-up playback hurt throughput; when true,
    /// `SpeedCompensatedAsr` buffers the utterance and decodes once cleanly on `finish()`.
    fn skip_sped_up_partials(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelArch {
    #[default]
    StreamingParaformer,
    SenseVoice,
    Whisper,
    Qwen3Asr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFileRole {
    Encoder,
    Decoder,
    Model,
    ConvFrontend,
    Tokenizer,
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
    #[serde(default)]
    pub arch: ModelArch,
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
    #[serde(default)]
    pub arch: ModelArch,
    pub version: String,
    pub precision: Precision,
    #[serde(default)]
    pub conv_frontend: PathBuf,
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
