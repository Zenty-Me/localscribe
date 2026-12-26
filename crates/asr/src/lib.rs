use std::{path::Path, sync::Arc};

use localscribe_protocol::{
    AppError, AppResult, ErrorCode, ModelSet, RuntimeStatus, Stage, StreamingAsrEngine, VadScorer,
    VAD_WINDOW_SAMPLES,
};

pub const EXPECTED_SHERPA_VERSION: &str = "2.0.4";
pub const EXPECTED_ORT_VERSION: &str = "1.28.2";

/// Process-wide singleton holding the verified ONNX Runtime Environment and sherpa-onnx C API library.
pub struct NativeRuntime;

impl NativeRuntime {
    pub fn check_status(_runtime_dir: &Path) -> RuntimeStatus {
        RuntimeStatus {
            ready: false,
            runtime_dir: _runtime_dir.display().to_string(),
            sherpa_version: None,
            ort_version: None,
            expected_sherpa_version: EXPECTED_SHERPA_VERSION.to_string(),
            expected_ort_version: EXPECTED_ORT_VERSION.to_string(),
            backend: localscribe_protocol::InferenceBackend::Cpu,
            files: Vec::new(),
            error: Some("NativeRuntime not yet implemented".to_string()),
        }
    }

    pub fn init_or_get(_runtime_dir: &Path) -> AppResult<Arc<Self>> {
        Err(AppError::new(
            ErrorCode::RuntimeMissing,
            Stage::Runtime,
            "NativeRuntime::init_or_get not yet implemented",
        ))
    }

    pub fn create_silero_vad(&self, _vad_model_path: &Path) -> AppResult<SileroVadScorer> {
        Err(AppError::new(
            ErrorCode::VadInitFailed,
            Stage::Vad,
            "NativeRuntime::create_silero_vad not yet implemented",
        ))
    }

    pub fn create_paraformer(
        &self,
        _model_set: &ModelSet,
        _num_threads: u16,
    ) -> AppResult<ParaformerEngine> {
        Err(AppError::new(
            ErrorCode::AsrInitFailed,
            Stage::Asr,
            "NativeRuntime::create_paraformer not yet implemented",
        ))
    }
}

pub struct SileroVadScorer;

impl VadScorer for SileroVadScorer {
    fn score(&mut self, _samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        Err(AppError::new(
            ErrorCode::VadInferenceFailed,
            Stage::Vad,
            "SileroVadScorer::score not yet implemented",
        ))
    }

    fn reset(&mut self) {}
}

pub struct ParaformerEngine;

impl StreamingAsrEngine for ParaformerEngine {
    fn warmup(&mut self) -> AppResult<()> {
        Err(AppError::new(
            ErrorCode::AsrInitFailed,
            Stage::Asr,
            "ParaformerEngine::warmup not yet implemented",
        ))
    }

    fn begin(&mut self) -> AppResult<()> {
        Err(AppError::new(
            ErrorCode::AsrInferenceFailed,
            Stage::Asr,
            "ParaformerEngine::begin not yet implemented",
        ))
    }

    fn push(&mut self, _samples: &[f32]) -> AppResult<Option<String>> {
        Err(AppError::new(
            ErrorCode::AsrInferenceFailed,
            Stage::Asr,
            "ParaformerEngine::push not yet implemented",
        ))
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        Err(AppError::new(
            ErrorCode::AsrInferenceFailed,
            Stage::Asr,
            "ParaformerEngine::finish not yet implemented",
        ))
    }

    fn abort(&mut self) {}
}

/// Probe a ModelSet by loading VAD + Paraformer and running warmup.
pub fn probe_model_set(runtime_dir: &Path, model_set: &ModelSet) -> AppResult<()> {
    let rt = NativeRuntime::init_or_get(runtime_dir)?;
    let mut vad = rt.create_silero_vad(&model_set.vad)?;
    let _ = vad.score(&[0.0; VAD_WINDOW_SAMPLES])?;
    let mut asr = rt.create_paraformer(model_set, 2)?;
    asr.warmup()?;
    Ok(())
}
