use std::ffi::{CStr, CString};
use std::path::Path;

use localscribe_protocol::{
    AppError, AppResult, ErrorCode, InferenceBackend, ModelArch, ModelSet, Stage,
    StreamingAsrEngine,
};
use ort::environment::Environment;

use crate::ffi::{
    SherpaApi, SherpaOnnxOfflineRecognizer, SherpaOnnxOfflineRecognizerConfig,
};

/// Sliding-window real-time adapter over sherpa-onnx non-streaming (bidirectional) recognizers
/// such as Qwen3-ASR 0.6B, Whisper Large-v3-Turbo, and SenseVoice-Small.
///
/// Accumulates the current VAD utterance, periodically runs full-context bidirectional decoding
/// for live partial previews, and performs one final full-utterance decode on `finish()`.
pub struct OfflineAsrEngine {
    api: SherpaApi,
    _env: Environment,
    recognizer: *const SherpaOnnxOfflineRecognizer,
    arch: ModelArch,
    backend: InferenceBackend,
    buf: Vec<f32>,
    active: bool,
    samples_since_partial: usize,
    partials_emitted: usize,
    last_text: String,
}

// Single-threaded ownership: constructed on loader thread and moved once to ASR worker thread.
unsafe impl Send for OfflineAsrEngine {}

impl OfflineAsrEngine {
    pub(crate) fn new(
        api: SherpaApi,
        env: &Environment,
        model_set: &ModelSet,
        num_threads: u16,
        prefer_cuda: bool,
    ) -> AppResult<(Self, InferenceBackend)> {
        ensure_non_empty_file("encoder/model", &model_set.encoder)?;
        match model_set.arch {
            ModelArch::Whisper => {
                ensure_non_empty_file("decoder", &model_set.decoder)?;
                ensure_non_empty_file("tokens", &model_set.tokens)?;
            }
            ModelArch::Qwen3Asr => {
                ensure_non_empty_file("conv_frontend", &model_set.conv_frontend)?;
                ensure_non_empty_file("decoder", &model_set.decoder)?;
                ensure_dir_exists("tokenizer", &model_set.tokens)?;
            }
            ModelArch::SenseVoice => {
                ensure_non_empty_file("tokens", &model_set.tokens)?;
            }
            ModelArch::StreamingParaformer => {
                return Err(AppError::new(
                    ErrorCode::AsrInitFailed,
                    Stage::Asr,
                    "OfflineAsrEngine cannot load StreamingParaformer architecture",
                ));
            }
        }

        let conv_c = if model_set.arch == ModelArch::Qwen3Asr {
            Some(path_cstring("conv_frontend", &model_set.conv_frontend)?)
        } else {
            None
        };
        let encoder_c = path_cstring("encoder/model", &model_set.encoder)?;
        let decoder_c = if matches!(model_set.arch, ModelArch::Whisper | ModelArch::Qwen3Asr) {
            Some(path_cstring("decoder", &model_set.decoder)?)
        } else {
            None
        };
        let tokens_c = path_cstring("tokens/tokenizer", &model_set.tokens)?;
        let decoding_c = CString::new("greedy_search").expect("static string");
        let sv_lang_c = CString::new("auto").expect("static string");
        let whisper_lang_c = CString::new("zh").expect("static string");
        let whisper_task_c = CString::new("transcribe").expect("static string");
        let empty_c = CString::new("").expect("static string");

        let try_create = |provider_str: &str| -> *const SherpaOnnxOfflineRecognizer {
            let provider_c = CString::new(provider_str).expect("static string");
            let mut config = SherpaOnnxOfflineRecognizerConfig::default();
            config.feat_config.sample_rate = 16_000;
            config.feat_config.feature_dim = 80;
            config.model_config.num_threads = i32::from(num_threads.max(1));
            config.model_config.provider = provider_c.as_ptr();
            config.model_config.debug = 0;
            config.decoding_method = decoding_c.as_ptr();

            match model_set.arch {
                ModelArch::SenseVoice => {
                    config.model_config.tokens = tokens_c.as_ptr();
                    config.model_config.sense_voice.model = encoder_c.as_ptr();
                    config.model_config.sense_voice.language = sv_lang_c.as_ptr();
                    config.model_config.sense_voice.use_itn = 1;
                }
                ModelArch::Whisper => {
                    config.model_config.tokens = tokens_c.as_ptr();
                    config.model_config.whisper.encoder = encoder_c.as_ptr();
                    config.model_config.whisper.decoder =
                        decoder_c.as_ref().expect("whisper decoder").as_ptr();
                    config.model_config.whisper.language = whisper_lang_c.as_ptr();
                    config.model_config.whisper.task = whisper_task_c.as_ptr();
                    config.model_config.whisper.tail_paddings = -1;
                }
                ModelArch::Qwen3Asr => {
                    config.model_config.qwen3_asr.conv_frontend =
                        conv_c.as_ref().expect("qwen3 conv_frontend").as_ptr();
                    config.model_config.qwen3_asr.encoder = encoder_c.as_ptr();
                    config.model_config.qwen3_asr.decoder =
                        decoder_c.as_ref().expect("qwen3 decoder").as_ptr();
                    config.model_config.qwen3_asr.tokenizer = tokens_c.as_ptr();
                    config.model_config.qwen3_asr.max_total_len = 512;
                    config.model_config.qwen3_asr.max_new_tokens = 128;
                    config.model_config.qwen3_asr.temperature = 1e-6;
                    config.model_config.qwen3_asr.top_p = 0.8;
                    config.model_config.qwen3_asr.seed = 42;
                    config.model_config.qwen3_asr.hotwords = empty_c.as_ptr();
                }
                ModelArch::StreamingParaformer => unreachable!(),
            }

            unsafe { (api.create_offline_recognizer)(&config) }
        };

        let (recognizer, backend) = if prefer_cuda {
            let gpu_ptr = try_create("cuda");
            if !gpu_ptr.is_null() {
                (gpu_ptr, InferenceBackend::Cuda)
            } else {
                (try_create("cpu"), InferenceBackend::Cpu)
            }
        } else {
            (try_create("cpu"), InferenceBackend::Cpu)
        };

        if recognizer.is_null() {
            return Err(AppError::new(
                ErrorCode::AsrInitFailed,
                Stage::Asr,
                format!(
                    "SherpaOnnxCreateOfflineRecognizer returned NULL for {:?} ({})",
                    model_set.arch,
                    model_set.encoder.display()
                ),
            ));
        }

        Ok((
            Self {
                api,
                _env: env.clone(),
                recognizer,
                arch: model_set.arch,
                backend,
                buf: Vec::with_capacity(16_000 * 24),
                active: false,
                samples_since_partial: 0,
                partials_emitted: 0,
                last_text: String::new(),
            },
            backend,
        ))
    }

    fn decode_samples(&self, samples: &[f32]) -> AppResult<String> {
        if samples.is_empty() {
            return Ok(String::new());
        }
        // Prepend & append 250ms of silence so SenseVoice LFR/prompt tokens and Whisper
        // encoder boundaries never clip the very first or very last syllable of an utterance.
        const PAD_SAMPLES: usize = 4_000;
        let mut padded = Vec::with_capacity(samples.len() + PAD_SAMPLES * 2);
        padded.resize(PAD_SAMPLES, 0.0);
        padded.extend_from_slice(samples);
        padded.resize(padded.len() + PAD_SAMPLES, 0.0);

        let stream = unsafe { (self.api.create_offline_stream)(self.recognizer) };
        if stream.is_null() {
            return Err(AppError::new(
                ErrorCode::AsrInferenceFailed,
                Stage::Asr,
                "SherpaOnnxCreateOfflineStream returned NULL",
            ));
        }

        unsafe {
            (self.api.accept_waveform_offline)(
                stream,
                16_000,
                padded.as_ptr(),
                padded.len().min(i32::MAX as usize) as i32,
            );
            (self.api.decode_offline_stream)(self.recognizer, stream);
        }

        let result_ptr = unsafe { (self.api.get_offline_stream_result)(stream) };
        let text = if result_ptr.is_null() {
            String::new()
        } else {
            let text_ptr = unsafe { (*result_ptr).text };
            let s = if text_ptr.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(text_ptr) }
                    .to_string_lossy()
                    .into_owned()
            };
            unsafe { (self.api.destroy_offline_recognizer_result)(result_ptr) };
            s
        };
        unsafe { (self.api.destroy_offline_stream)(stream) };
        Ok(text.trim().to_string())
    }

    fn partial_stride_samples(&self) -> usize {
        let on_gpu = self.backend == InferenceBackend::Cuda;
        match self.arch {
            ModelArch::SenseVoice => {
                if on_gpu {
                    12_800 // 0.8s live preview on CUDA
                } else if self.buf.len() > 8 * 16_000 {
                    19_200
                } else {
                    12_800
                }
            }
            ModelArch::Whisper => {
                if on_gpu {
                    32_000 // 2.0s live preview on CUDA
                } else {
                    48_000 // 3.0s on CPU
                }
            }
            ModelArch::Qwen3Asr => {
                // Autoregressive LLM decoder: refresh preview every 3.0s (4.0s on long utterances)
                // on CUDA so total decode RTF stays well under 0.5x even at 2.0x playback speed.
                if on_gpu {
                    if self.buf.len() > 8 * 16_000 {
                        64_000 // 4.0s
                    } else {
                        48_000 // 3.0s
                    }
                } else {
                    80_000 // 5.0s on CPU
                }
            }
            ModelArch::StreamingParaformer => 12_800,
        }
    }
}

impl StreamingAsrEngine for OfflineAsrEngine {
    fn warmup(&mut self) -> AppResult<()> {
        let silent = [0.0f32; 4_800];
        let _ = self.decode_samples(&silent)?;
        Ok(())
    }

    fn begin(&mut self) -> AppResult<()> {
        self.buf.clear();
        self.active = true;
        self.samples_since_partial = 0;
        self.partials_emitted = 0;
        self.last_text.clear();
        Ok(())
    }

    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>> {
        if !self.active {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Asr,
                "offline ASR push called before begin",
            ));
        }
        if samples.is_empty() {
            return Ok(None);
        }
        // Cap single utterance buffer at 35s @ 16kHz (protects memory even under 2x WSOLA).
        const MAX_BUF_SAMPLES: usize = 35 * 16_000;
        let remaining = MAX_BUF_SAMPLES.saturating_sub(self.buf.len());
        let take = samples.len().min(remaining);
        self.buf.extend_from_slice(&samples[..take]);
        self.samples_since_partial += take;

        // Autoregressive LLM decoders (Qwen3-ASR) stay far faster than real-time
        // if we emit at most 1 live preview during long utterances (>= 5s) and reserve
        // full GPU compute for clean whole-utterance finalization on `finish()`.
        if self.arch == ModelArch::Qwen3Asr {
            if self.partials_emitted >= 1 || self.buf.len() < 80_000 {
                return Ok(None);
            }
            self.samples_since_partial = 0;
            self.partials_emitted += 1;
            let text = self.decode_samples(&self.buf)?;
            if text.is_empty() || text == self.last_text {
                return Ok(None);
            }
            self.last_text.clone_from(&text);
            return Ok(Some(text));
        }

        // Require at least 0.45s of speech before first partial to avoid single-frame noise.
        if self.buf.len() < 7_200 || self.samples_since_partial < self.partial_stride_samples() {
            return Ok(None);
        }
        self.samples_since_partial = 0;
        self.partials_emitted += 1;

        let text = self.decode_samples(&self.buf)?;
        if text.is_empty() || text == self.last_text {
            return Ok(None);
        }
        self.last_text.clone_from(&text);
        Ok(Some(text))
    }

    fn finish(&mut self) -> AppResult<Option<String>> {
        if !self.active {
            return Ok(None);
        }
        self.active = false;
        let result = if self.buf.len() < 1_600 {
            // < 100ms micro-burst: skip empty decode.
            Ok(None)
        } else {
            let text = self.decode_samples(&self.buf)?;
            if text.is_empty() {
                Ok(None)
            } else {
                Ok(Some(text))
            }
        };
        self.buf.clear();
        self.samples_since_partial = 0;
        self.last_text.clear();
        result
    }

    fn abort(&mut self) {
        self.active = false;
        self.buf.clear();
        self.samples_since_partial = 0;
        self.partials_emitted = 0;
        self.last_text.clear();
    }

    fn skip_sped_up_partials(&self) -> bool {
        self.arch == ModelArch::Qwen3Asr
    }

    fn max_queue_frames(&self) -> usize {
        match self.arch {
            ModelArch::SenseVoice => 150,                     // 3.0s @ 20ms/frame
            ModelArch::Whisper | ModelArch::Qwen3Asr => 500,  // 10.0s @ 20ms/frame
            ModelArch::StreamingParaformer => 25,
        }
    }

    fn finish_with_audio(&mut self, samples: &[f32]) -> Option<AppResult<Option<String>>> {
        if !self.active {
            return Some(Ok(None));
        }
        self.active = false;
        self.buf.clear();
        self.samples_since_partial = 0;
        self.last_text.clear();
        if samples.len() < 1_600 {
            return Some(Ok(None));
        }
        const MAX_BUF_SAMPLES: usize = 35 * 16_000;
        let slice = &samples[..samples.len().min(MAX_BUF_SAMPLES)];
        let res = self.decode_samples(slice).map(|text| {
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        });
        Some(res)
    }
}

impl Drop for OfflineAsrEngine {
    fn drop(&mut self) {
        if !self.recognizer.is_null() {
            unsafe { (self.api.destroy_offline_recognizer)(self.recognizer) };
        }
    }
}

fn path_cstring(label: &str, path: &Path) -> AppResult<CString> {
    let text = path.to_str().ok_or_else(|| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("{label} path is not valid UTF-8: {}", path.display()),
        )
    })?;
    CString::new(text).map_err(|_| {
        AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("{label} path contains an interior NUL byte: {text}"),
        )
    })
}

fn ensure_non_empty_file(label: &str, path: &Path) -> AppResult<()> {
    let meta = std::fs::metadata(path).map_err(|err| {
        AppError::new(
            ErrorCode::ModelMissing,
            Stage::Asr,
            format!("missing {label} file {}: {err}", path.display()),
        )
    })?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("invalid or empty {label} file: {}", path.display()),
        ));
    }
    Ok(())
}

fn ensure_dir_exists(label: &str, path: &Path) -> AppResult<()> {
    let meta = std::fs::metadata(path).map_err(|err| {
        AppError::new(
            ErrorCode::ModelMissing,
            Stage::Asr,
            format!("missing {label} directory {}: {err}", path.display()),
        )
    })?;
    if !meta.is_dir() {
        return Err(AppError::new(
            ErrorCode::ModelInvalid,
            Stage::Asr,
            format!("invalid {label} directory: {}", path.display()),
        ));
    }
    Ok(())
}
