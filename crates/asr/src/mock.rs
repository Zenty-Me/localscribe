//! Deterministic offline test doubles for VAD and streaming ASR.

use std::time::Duration;

use localscribe_protocol::{
    AppError, AppResult, StreamingAsrEngine, VadScorer, VAD_WINDOW_SAMPLES,
};

/// Mock VAD scorer driven either by a scripted probability sequence or an RMS energy threshold.
pub struct MockVadScorer {
    probabilities: Option<Vec<f32>>,
    energy_threshold: Option<f32>,
    next: usize,
}

impl Default for MockVadScorer {
    fn default() -> Self {
        Self::from_probabilities(Vec::<f32>::new())
    }
}

impl MockVadScorer {
    pub fn from_probabilities(probabilities: impl Into<Vec<f32>>) -> Self {
        Self {
            probabilities: Some(probabilities.into()),
            energy_threshold: None,
            next: 0,
        }
    }

    pub fn from_energy_threshold(threshold: f32) -> Self {
        Self {
            probabilities: None,
            energy_threshold: Some(threshold),
            next: 0,
        }
    }
}

impl VadScorer for MockVadScorer {
    fn score(&mut self, samples: &[f32; VAD_WINDOW_SAMPLES]) -> AppResult<f32> {
        if let Some(threshold) = self.energy_threshold {
            let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
            return Ok(if rms >= threshold { 1.0 } else { 0.0 });
        }
        let probabilities = self.probabilities.as_ref().expect("one mode set");
        if probabilities.is_empty() {
            return Ok(0.0);
        }
        let index = self.next.min(probabilities.len() - 1);
        self.next = index.saturating_add(1);
        Ok(probabilities[index].clamp(0.0, 1.0))
    }

    fn reset(&mut self) {
        self.next = 0;
    }
}

/// Mock streaming ASR engine with scripted partial/final subtitles and optional latency/errors.
#[derive(Default)]
pub struct MockAsrEngine {
    push_script: Vec<Option<String>>,
    push_index: usize,
    finish_script: Vec<Option<String>>,
    finish_index: usize,
    delay: Option<Duration>,
    push_error: Option<AppError>,
    finish_error: Option<AppError>,
}

impl MockAsrEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_push_results(mut self, results: Vec<Option<String>>) -> Self {
        self.push_script = results;
        self
    }

    pub fn with_finish_results(mut self, results: Vec<Option<String>>) -> Self {
        self.finish_script = results;
        self
    }

    pub fn push_result(mut self, text: Option<String>) -> Self {
        self.push_script.push(text);
        self
    }

    pub fn finish_result(mut self, text: Option<String>) -> Self {
        self.finish_script.push(text);
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = Some(delay);
        self
    }

    /// Inject an inference error into both `push` and `finish`.
    pub fn with_error(mut self, error: AppError) -> Self {
        self.push_error = Some(error.clone());
        self.finish_error = Some(error);
        self
    }

    pub fn with_push_error(mut self, error: AppError) -> Self {
        self.push_error = Some(error);
        self
    }

    pub fn with_finish_error(mut self, error: AppError) -> Self {
        self.finish_error = Some(error);
        self
    }

    fn wait(&self) {
        if let Some(delay) = self.delay {
            std::thread::sleep(delay);
        }
    }
}

impl StreamingAsrEngine for MockAsrEngine {
    fn warmup(&mut self) -> AppResult<()> {
        Ok(())
    }

    fn begin(&mut self) -> AppResult<()> {
        Ok(())
    }

    fn push(&mut self, _samples: &[f32]) -> AppResult<Option<String>> {
        self.wait();
        if let Some(error) = self.push_error.clone() {
            return Err(error);
        }
        let result = self
            .push_script
            .get(self.push_index)
            .cloned()
            .unwrap_or(None);
        self.push_index = self.push_index.saturating_add(1);
        Ok(result)
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        self.wait();
        if let Some(error) = self.finish_error.clone() {
            return Err(error);
        }
        let result = self
            .finish_script
            .get(self.finish_index)
            .cloned()
            .unwrap_or(None);
        self.finish_index = self.finish_index.saturating_add(1);
        Ok(result)
    }

    fn abort(&mut self) {}
}
