//! Streaming Paraformer recognizer backed by `sherpa-onnx` C API.

use std::ffi::{CStr, CString};
use std::path::Path;

use localscribe_protocol::{
    AppError, AppResult, ErrorCode, Stage, StreamingAsrEngine,
};

use crate::ffi::{
    SherpaApi, SherpaOnnxFeatureConfig, SherpaOnnxOnlineModelConfig,
    SherpaOnnxOnlineParaformerModelConfig, SherpaOnnxOnlineRecognizer,
    SherpaOnnxOnlineRecognizerConfig, SherpaOnnxOnlineStream,
};

pub struct ParaformerEngine {
    api: SherpaApi,
    // Keeps the ONNX Runtime environment alive for as long as the recognizer exists.
    _env: ort::environment::Environment,
    recognizer: *const SherpaOnnxOnlineRecognizer,
    stream: Option<*const SherpaOnnxOnlineStream>,
    last_text: String,
}

impl ParaformerEngine {
    pub fn new(
        api: SherpaApi,
        env: &ort::environment::Environment,
        encoder: &Path,
        decoder: &Path,
        tokens: &Path,
        num_threads: u16,
    ) -> AppResult<Self> {
        for (label, path) in [("encoder", encoder), ("decoder", decoder), ("tokens", tokens)] {
            if !path.is_file() {
                return Err(AppError::new(
                    ErrorCode::ModelMissing,
                    Stage::Asr,
                    format!("paraformer {label} not found: {}", path.display()),
                ));
            }
            let metadata = std::fs::metadata(path).map_err(|err| {
                AppError::new(
                    ErrorCode::ModelInvalid,
                    Stage::Asr,
                    format!("cannot stat paraformer {label} {}: {err}", path.display()),
                )
            })?;
            if metadata.len() == 0 {
                return Err(AppError::new(
                    ErrorCode::ModelInvalid,
                    Stage::Asr,
                    format!("paraformer {label} is empty: {}", path.display()),
                ));
            }
        }

        let encoder_c = path_cstring("encoder", encoder)?;
        let decoder_c = path_cstring("decoder", decoder)?;
        let tokens_c = path_cstring("tokens", tokens)?;
        let provider_c = CString::new("cpu").expect("static string");
        let decoding_c = CString::new("greedy_search").expect("static string");

        let mut config = SherpaOnnxOnlineRecognizerConfig::default();
        config.feat_config = SherpaOnnxFeatureConfig {
            sample_rate: 16_000,
            feature_dim: 80,
        };
        config.model_config = SherpaOnnxOnlineModelConfig {
            paraformer: SherpaOnnxOnlineParaformerModelConfig {
                encoder: encoder_c.as_ptr(),
                decoder: decoder_c.as_ptr(),
            },
            tokens: tokens_c.as_ptr(),
            num_threads: i32::from(num_threads.max(1)),
            provider: provider_c.as_ptr(),
            ..SherpaOnnxOnlineModelConfig::default()
        };
        config.decoding_method = decoding_c.as_ptr();
        config.max_active_paths = 4;
        config.enable_endpoint = 0;

        let recognizer = unsafe { (api.create_online_recognizer)(&config) };
        if recognizer.is_null() {
            return Err(AppError::new(
                ErrorCode::AsrInitFailed,
                Stage::Asr,
                format!(
                    "sherpa-onnx failed to create online recognizer for encoder {}",
                    encoder.display()
                ),
            ));
        }

        Ok(Self {
            api,
            _env: env.clone(),
            recognizer,
            stream: None,
            last_text: String::new(),
        })
    }

    fn create_stream(&self) -> AppResult<*const SherpaOnnxOnlineStream> {
        let stream = unsafe { (self.api.create_online_stream)(self.recognizer) };
        if stream.is_null() {
            return Err(AppError::new(
                ErrorCode::AsrInferenceFailed,
                Stage::Asr,
                "sherpa-onnx failed to create online stream",
            ));
        }
        Ok(stream)
    }

    fn drain(&self, stream: *const SherpaOnnxOnlineStream) {
        unsafe {
            while (self.api.is_online_stream_ready)(self.recognizer, stream) != 0 {
                (self.api.decode_online_stream)(self.recognizer, stream);
            }
        }
    }

    fn read_result(&self, stream: *const SherpaOnnxOnlineStream) -> String {
        unsafe {
            let result = (self.api.get_online_stream_result)(self.recognizer, stream);
            if result.is_null() {
                return String::new();
            }
            let text_ptr = (*result).text;
            let text = if text_ptr.is_null() {
                String::new()
            } else {
                CStr::from_ptr(text_ptr).to_string_lossy().into_owned()
            };
            (self.api.destroy_online_recognizer_result)(result);
            text
        }
    }

    fn destroy_stream(&self, stream: *const SherpaOnnxOnlineStream) {
        unsafe { (self.api.destroy_online_stream)(stream) };
    }
}

impl StreamingAsrEngine for ParaformerEngine {
    fn warmup(&mut self) -> AppResult<()> {
        let stream = self.create_stream()?;
        let silent = [0.0f32; 4800];
        unsafe {
            (self.api.online_stream_accept_waveform)(
                stream,
                16_000,
                silent.as_ptr(),
                silent.len() as i32,
            );
        }
        self.drain(stream);
        unsafe {
            (self.api.online_stream_input_finished)(stream);
        }
        self.drain(stream);
        let _ = self.read_result(stream);
        self.destroy_stream(stream);
        Ok(())
    }

    fn begin(&mut self) -> AppResult<()> {
        if let Some(stream) = self.stream.take() {
            self.destroy_stream(stream);
        }
        let stream = self.create_stream()?;
        self.stream = Some(stream);
        self.last_text.clear();
        Ok(())
    }

    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>> {
        let stream = self.stream.ok_or_else(|| {
            AppError::new(
                ErrorCode::InvalidState,
                Stage::Asr,
                "paraformer push called before begin",
            )
        })?;
        if samples.is_empty() {
            return Ok(None);
        }
        if samples.len() > i32::MAX as usize {
            return Err(AppError::new(
                ErrorCode::InvalidArgument,
                Stage::Asr,
                "audio chunk too large",
            ));
        }
        unsafe {
            (self.api.online_stream_accept_waveform)(
                stream,
                16_000,
                samples.as_ptr(),
                samples.len() as i32,
            );
        }
        self.drain(stream);
        let text = self.read_result(stream);
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == self.last_text {
            return Ok(None);
        }
        self.last_text.clear();
        self.last_text.push_str(trimmed);
        Ok(Some(trimmed.to_string()))
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        let Some(stream) = self.stream.take() else {
            return Ok(None);
        };

        // Inference-only tail silence padding (0.5s @ 16kHz) flushes Paraformer's
        // right-context lookahead frames for the final syllable without altering timestamps.
        let tail_pad = [0.0f32; 8_000];
        unsafe {
            (self.api.online_stream_accept_waveform)(
                stream,
                16_000,
                tail_pad.as_ptr(),
                tail_pad.len() as i32,
            );
        }
        self.drain(stream);
        let key = CString::new("is_final").expect("static string");
        let value = CString::new("1").expect("static string");
        unsafe {
            (self.api.online_stream_set_option)(stream, key.as_ptr(), value.as_ptr());
            (self.api.online_stream_input_finished)(stream);
        }
        self.drain(stream);
        let text = self.read_result(stream);
        self.destroy_stream(stream);
        self.last_text.clear();

        let trimmed = text.trim();
        if trimmed.is_empty() {
            Ok(None)
        } else {
            Ok(Some(trimmed.to_string()))
        }
    }

    fn abort(&mut self) {
        if let Some(stream) = self.stream.take() {
            self.destroy_stream(stream);
        }
        self.last_text.clear();
    }
}

impl Drop for ParaformerEngine {
    fn drop(&mut self) {
        if let Some(stream) = self.stream.take() {
            self.destroy_stream(stream);
        }
        if !self.recognizer.is_null() {
            unsafe { (self.api.destroy_online_recognizer)(self.recognizer) };
        }
    }
}

fn path_cstring(label: &str, path: &Path) -> AppResult<CString> {
    let text = path.to_str().ok_or_else(|| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("paraformer {label} path is not valid UTF-8: {}", path.display()),
        )
    })?;
    CString::new(text).map_err(|_| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("paraformer {label} path contains NUL: {}", path.display()),
        )
    })
}
