//! Silero VAD v6 scorer backed by ONNX Runtime.

use std::path::Path;

use localscribe_protocol::{AppError, AppResult, ErrorCode, Stage, VAD_WINDOW_SAMPLES};
use ort::session::Session;
use ort::value::Tensor;

use crate::VadScorer;

pub const SILERO_CONTEXT_SAMPLES: usize = 64;
pub const SILERO_INPUT_SAMPLES: usize = VAD_WINDOW_SAMPLES + SILERO_CONTEXT_SAMPLES;
pub const SILERO_STATE_VALUES: usize = 2 * 1 * 128;

pub struct SileroVadScorer {
    session: Session,
    context: [f32; SILERO_CONTEXT_SAMPLES],
    state: [f32; SILERO_STATE_VALUES],
}

impl SileroVadScorer {
    pub fn new(model_path: impl AsRef<Path>, env: &ort::environment::Environment) -> AppResult<Self> {
        let path = model_path.as_ref();
        let builder = Session::builder(env).map_err(|err| {
            AppError::new(
                ErrorCode::VadInitFailed,
                Stage::Vad,
                format!("failed to create ONNX Runtime session builder: {err}"),
            )
        })?;
        let session = builder
            .with_intra_threads(1)
            .map_err(|err| {
                AppError::new(
                    ErrorCode::VadInitFailed,
                    Stage::Vad,
                    format!("failed to configure VAD session threads: {err}"),
                )
            })?
            .commit_from_file(path)
            .map_err(|err| {
                AppError::new(
                    ErrorCode::VadInitFailed,
                    Stage::Vad,
                    format!("failed to load silero vad model {}: {err}", path.display()),
                )
            })?;

        Ok(Self {
            session,
            context: [0.0; SILERO_CONTEXT_SAMPLES],
            state: [0.0; SILERO_STATE_VALUES],
        })
    }
}

impl VadScorer for SileroVadScorer {
    fn score(&mut self, window: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        let mut input = [0.0f32; SILERO_INPUT_SAMPLES];
        input[..SILERO_CONTEXT_SAMPLES].copy_from_slice(&self.context);
        input[SILERO_CONTEXT_SAMPLES..].copy_from_slice(window);

        let input_tensor = Tensor::from_array(([1usize, SILERO_INPUT_SAMPLES], input.to_vec()))
            .map_err(vad_infer_error)?;
        // Model input `state` has shape [2, 1, 128].
        let state_tensor = Tensor::from_array((
            [2usize, 1, 128],
            self.state.to_vec(),
        ))
        .map_err(vad_infer_error)?;
        let sr_tensor = Tensor::from_array(((), vec![16_000i64])).map_err(vad_infer_error)?;

        let outputs = self
            .session
            .run(ort::inputs![
                "input" => input_tensor,
                "state" => state_tensor,
                "sr" => sr_tensor
            ])
            .map_err(vad_infer_error)?;

        let (_, prob_slice) = outputs["output"]
            .try_extract_tensor::<f32>()
            .map_err(vad_infer_error)?;
        let prob = *prob_slice.first().ok_or_else(|| {
            AppError::new(
                ErrorCode::VadInferenceFailed,
                Stage::Vad,
                "silero vad returned an empty probability tensor",
            )
        })?;

        let (_, next_state_slice) = outputs["stateN"]
            .try_extract_tensor::<f32>()
            .map_err(vad_infer_error)?;
        if next_state_slice.len() != SILERO_STATE_VALUES {
            return Err(AppError::new(
                ErrorCode::VadInferenceFailed,
                Stage::Vad,
                format!(
                    "silero vad returned unexpected state length: {}",
                    next_state_slice.len()
                ),
            ));
        }
        let mut next_state = [0.0f32; SILERO_STATE_VALUES];
        next_state.copy_from_slice(next_state_slice);
        drop(outputs);

        self.state = next_state;
        self.context
            .copy_from_slice(&window[VAD_WINDOW_SAMPLES - SILERO_CONTEXT_SAMPLES..]);
        Ok(prob.clamp(0.0, 1.0))
    }

    fn reset(&mut self) {
        self.context.fill(0.0);
        self.state.fill(0.0);
    }
}

fn vad_infer_error(err: ort::Error) -> AppError {
    AppError::new(
        ErrorCode::VadInferenceFailed,
        Stage::Vad,
        format!("silero vad inference failed: {err}"),
    )
}
