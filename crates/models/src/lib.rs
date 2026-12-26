use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
};

use localscribe_protocol::{
    AppError, AppResult, ErrorCode, InstallModelRequest, ModelInfo, ModelJobState, ModelManager,
    ModelProgress, ModelSet, Precision, Stage,
};

pub const EMBEDDED_MANIFEST_JSON: &str = include_str!("../../../models/manifest.json");

pub type ModelProbeFn = Arc<dyn Fn(&ModelSet) -> AppResult<()> + Send + Sync>;

/// Shared model catalog, verified downloader, safe offline importer, and background job runner.
pub struct ModelService {
    _models_dir: PathBuf,
    _vad_path: PathBuf,
}

impl ModelService {
    pub fn new(models_dir: PathBuf, vad_path: PathBuf, _probe: Option<ModelProbeFn>) -> AppResult<Self> {
        Ok(Self {
            _models_dir: models_dir,
            _vad_path: vad_path,
        })
    }

    pub fn list_models(&self) -> AppResult<Vec<ModelInfo>> {
        self.catalog()
    }

    pub fn start_install<F>(&self, _req: InstallModelRequest, _on_progress: F) -> AppResult<String>
    where
        F: Fn(ModelProgress) + Send + Sync + 'static,
    {
        Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Models,
            "ModelService::start_install not yet implemented",
        ))
    }

    pub fn get_job(&self, _job_id: &str) -> AppResult<ModelJobState> {
        Err(AppError::new(
            ErrorCode::NotFound,
            Stage::Models,
            "ModelService::get_job not yet implemented",
        ))
    }

    pub fn cancel_job(&self, _job_id: &str) -> AppResult<()> {
        Err(AppError::new(
            ErrorCode::NotFound,
            Stage::Models,
            "ModelService::cancel_job not yet implemented",
        ))
    }
}

impl ModelManager for ModelService {
    fn catalog(&self) -> AppResult<Vec<ModelInfo>> {
        Err(AppError::new(ErrorCode::Internal, Stage::Models, "not implemented"))
    }

    fn resolve(&self, _model_id: &str, _precision: Precision) -> AppResult<ModelSet> {
        Err(AppError::new(ErrorCode::ModelMissing, Stage::Models, "not implemented"))
    }

    fn active_model(&self) -> AppResult<Option<ModelSet>> {
        Err(AppError::new(ErrorCode::Internal, Stage::Models, "not implemented"))
    }

    fn activate(&self, _model_id: &str, _version: &str, _precision: Precision) -> AppResult<ModelSet> {
        Err(AppError::new(ErrorCode::ModelMissing, Stage::Models, "not implemented"))
    }

    fn install_blocking(
        &self,
        _job_id: &str,
        _req: &InstallModelRequest,
        _cancel: &AtomicBool,
        _progress: &mut dyn FnMut(ModelProgress),
    ) -> AppResult<ModelSet> {
        Err(AppError::new(ErrorCode::ModelDownloadFailed, Stage::Models, "not implemented"))
    }
}
