mod ffi;
mod mock;
mod offline;
mod paraformer;
mod runtime;
mod vad;

use std::path::Path;

use localscribe_protocol::{
    AppResult, ModelSet, VadScorer, VAD_WINDOW_SAMPLES,
};

pub use mock::{MockAsrEngine, MockVadScorer};
pub use offline::OfflineAsrEngine;
pub use paraformer::ParaformerEngine;
pub use runtime::{
    EXPECTED_ORT_VERSION, EXPECTED_SHERPA_VERSION, NativeRuntime, RUNTIME_FILES,
};
pub use vad::SileroVadScorer;

/// Probe a ModelSet by loading VAD + the configured ASR engine and running warmup.
pub fn probe_model_set(runtime_dir: &Path, model_set: &ModelSet) -> AppResult<()> {
    let rt = NativeRuntime::init_or_get(runtime_dir)?;
    let mut vad = rt.create_silero_vad(&model_set.vad)?;
    let _ = vad.score(&[0.0; VAD_WINDOW_SAMPLES])?;
    let (mut asr, _backend) = rt.create_asr_engine(model_set, 2)?;
    asr.warmup()?;
    Ok(())
}
