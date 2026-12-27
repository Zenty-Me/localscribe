//! C ABI bindings for the `sherpa-onnx` v2.0.4 shared library.
//!
//! Every struct layout below must match `crates/asr/vendor/c-api.h` line for line.

use std::ffi::c_char;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineTransducerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
    pub joiner: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineParaformerModelConfig {
    pub encoder: *const c_char,
    pub decoder: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineZipformer2CtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineNemoCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineToneCtcModelConfig {
    pub model: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxKaldiModelConfig {
    pub model_dir: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineModelConfig {
    pub transducer: SherpaOnnxOnlineTransducerModelConfig,
    pub paraformer: SherpaOnnxOnlineParaformerModelConfig,
    pub zipformer2_ctc: SherpaOnnxOnlineZipformer2CtcModelConfig,
    pub tokens: *const c_char,
    pub num_threads: i32,
    pub provider: *const c_char,
    pub debug: i32,
    pub model_type: *const c_char,
    pub modeling_unit: *const c_char,
    pub bpe_vocab: *const c_char,
    pub tokens_buf: *const c_char,
    pub tokens_buf_size: i32,
    pub nemo_ctc: SherpaOnnxOnlineNemoCtcModelConfig,
    pub t_one_ctc: SherpaOnnxOnlineToneCtcModelConfig,
    pub kaldi: SherpaOnnxKaldiModelConfig,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxFeatureConfig {
    pub sample_rate: i32,
    pub feature_dim: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineCtcFstDecoderConfig {
    pub graph: *const c_char,
    pub max_active: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxHomophoneReplacerConfig {
    pub dict_dir: *const c_char,
    pub lexicon: *const c_char,
    pub rule_fsts: *const c_char,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineRecognizerConfig {
    pub feat_config: SherpaOnnxFeatureConfig,
    pub model_config: SherpaOnnxOnlineModelConfig,
    pub decoding_method: *const c_char,
    pub max_active_paths: i32,
    pub enable_endpoint: i32,
    pub rule1_min_trailing_silence: f32,
    pub rule2_min_trailing_silence: f32,
    pub rule3_min_utterance_length: f32,
    pub hotwords_file: *const c_char,
    pub hotwords_score: f32,
    pub ctc_fst_decoder_config: SherpaOnnxOnlineCtcFstDecoderConfig,
    pub rule_fsts: *const c_char,
    pub rule_fars: *const c_char,
    pub blank_penalty: f32,
    pub hotwords_buf: *const c_char,
    pub hotwords_buf_size: i32,
    pub hr: SherpaOnnxHomophoneReplacerConfig,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SherpaOnnxOnlineRecognizerResult {
    pub text: *const c_char,
    pub tokens: *const c_char,
    pub tokens_arr: *const *const c_char,
    pub timestamps: *mut f32,
    pub count: i32,
    pub json: *const c_char,
}

pub enum SherpaOnnxOnlineRecognizer {}
pub enum SherpaOnnxOnlineStream {}

impl Default for SherpaOnnxOnlineTransducerModelConfig {
    fn default() -> Self {
        Self {
            encoder: std::ptr::null(),
            decoder: std::ptr::null(),
            joiner: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineParaformerModelConfig {
    fn default() -> Self {
        Self {
            encoder: std::ptr::null(),
            decoder: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineZipformer2CtcModelConfig {
    fn default() -> Self {
        Self {
            model: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineNemoCtcModelConfig {
    fn default() -> Self {
        Self {
            model: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineToneCtcModelConfig {
    fn default() -> Self {
        Self {
            model: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxKaldiModelConfig {
    fn default() -> Self {
        Self {
            model_dir: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineModelConfig {
    fn default() -> Self {
        Self {
            transducer: Default::default(),
            paraformer: Default::default(),
            zipformer2_ctc: Default::default(),
            tokens: std::ptr::null(),
            num_threads: 0,
            provider: std::ptr::null(),
            debug: 0,
            model_type: std::ptr::null(),
            modeling_unit: std::ptr::null(),
            bpe_vocab: std::ptr::null(),
            tokens_buf: std::ptr::null(),
            tokens_buf_size: 0,
            nemo_ctc: Default::default(),
            t_one_ctc: Default::default(),
            kaldi: Default::default(),
        }
    }
}

impl Default for SherpaOnnxFeatureConfig {
    fn default() -> Self {
        Self {
            sample_rate: 0,
            feature_dim: 0,
        }
    }
}

impl Default for SherpaOnnxOnlineCtcFstDecoderConfig {
    fn default() -> Self {
        Self {
            graph: std::ptr::null(),
            max_active: 0,
        }
    }
}

impl Default for SherpaOnnxHomophoneReplacerConfig {
    fn default() -> Self {
        Self {
            dict_dir: std::ptr::null(),
            lexicon: std::ptr::null(),
            rule_fsts: std::ptr::null(),
        }
    }
}

impl Default for SherpaOnnxOnlineRecognizerConfig {
    fn default() -> Self {
        Self {
            feat_config: Default::default(),
            model_config: Default::default(),
            decoding_method: std::ptr::null(),
            max_active_paths: 0,
            enable_endpoint: 0,
            rule1_min_trailing_silence: 0.0,
            rule2_min_trailing_silence: 0.0,
            rule3_min_utterance_length: 0.0,
            hotwords_file: std::ptr::null(),
            hotwords_score: 0.0,
            ctc_fst_decoder_config: Default::default(),
            rule_fsts: std::ptr::null(),
            rule_fars: std::ptr::null(),
            blank_penalty: 0.0,
            hotwords_buf: std::ptr::null(),
            hotwords_buf_size: 0,
            hr: Default::default(),
        }
    }
}

impl Default for SherpaOnnxOnlineRecognizerResult {
    fn default() -> Self {
        Self {
            text: std::ptr::null(),
            tokens: std::ptr::null(),
            tokens_arr: std::ptr::null(),
            timestamps: std::ptr::null_mut(),
            count: 0,
            json: std::ptr::null(),
        }
    }
}

pub type FnGetVersionStr = unsafe extern "C" fn() -> *const c_char;
pub type FnCreateOnlineRecognizer = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizerConfig,
) -> *const SherpaOnnxOnlineRecognizer;
pub type FnDestroyOnlineRecognizer =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer);
pub type FnCreateOnlineStream =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer) -> *const SherpaOnnxOnlineStream;
pub type FnDestroyOnlineStream = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
pub type FnOnlineStreamAcceptWaveform =
    unsafe extern "C" fn(*const SherpaOnnxOnlineStream, i32, *const f32, i32);
pub type FnOnlineStreamSetOption = unsafe extern "C" fn(
    *const SherpaOnnxOnlineStream,
    *const c_char,
    *const c_char,
);
pub type FnOnlineStreamInputFinished = unsafe extern "C" fn(*const SherpaOnnxOnlineStream);
pub type FnIsOnlineStreamReady =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream) -> i32;
pub type FnDecodeOnlineStream =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizer, *const SherpaOnnxOnlineStream);
pub type FnGetOnlineStreamResult = unsafe extern "C" fn(
    *const SherpaOnnxOnlineRecognizer,
    *const SherpaOnnxOnlineStream,
) -> *const SherpaOnnxOnlineRecognizerResult;
pub type FnDestroyOnlineRecognizerResult =
    unsafe extern "C" fn(*const SherpaOnnxOnlineRecognizerResult);

/// Resolved C API symbols from `sherpa-onnx-c-api.dll`.
#[derive(Clone, Copy)]
pub struct SherpaApi {
    pub get_version_str: FnGetVersionStr,
    pub get_onnxruntime_version_str: FnGetVersionStr,
    pub create_online_recognizer: FnCreateOnlineRecognizer,
    pub destroy_online_recognizer: FnDestroyOnlineRecognizer,
    pub create_online_stream: FnCreateOnlineStream,
    pub destroy_online_stream: FnDestroyOnlineStream,
    pub online_stream_accept_waveform: FnOnlineStreamAcceptWaveform,
    pub online_stream_set_option: FnOnlineStreamSetOption,
    pub online_stream_input_finished: FnOnlineStreamInputFinished,
    pub is_online_stream_ready: FnIsOnlineStreamReady,
    pub decode_online_stream: FnDecodeOnlineStream,
    pub get_online_stream_result: FnGetOnlineStreamResult,
    pub destroy_online_recognizer_result: FnDestroyOnlineRecognizerResult,
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use std::mem::{offset_of, size_of};

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn config_structs_match_c_api_layout() {
        assert_eq!(size_of::<SherpaOnnxOnlineTransducerModelConfig>(), 24);
        assert_eq!(size_of::<SherpaOnnxOnlineParaformerModelConfig>(), 16);
        assert_eq!(size_of::<SherpaOnnxOnlineZipformer2CtcModelConfig>(), 8);

        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, transducer), 0);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, paraformer), 24);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, zipformer2_ctc), 40);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, tokens), 48);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, num_threads), 56);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, provider), 64);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, debug), 72);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, model_type), 80);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, modeling_unit), 88);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, bpe_vocab), 96);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, tokens_buf), 104);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, tokens_buf_size), 112);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, nemo_ctc), 120);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, t_one_ctc), 128);
        assert_eq!(offset_of!(SherpaOnnxOnlineModelConfig, kaldi), 136);
        assert_eq!(size_of::<SherpaOnnxOnlineModelConfig>(), 144);

        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, feat_config), 0);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, model_config), 8);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, decoding_method), 152);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, max_active_paths), 160);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, enable_endpoint), 164);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, rule1_min_trailing_silence), 168);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, rule2_min_trailing_silence), 172);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, rule3_min_utterance_length), 176);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, hotwords_file), 184);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, hotwords_score), 192);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, ctc_fst_decoder_config), 200);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, rule_fsts), 216);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, rule_fars), 224);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, blank_penalty), 232);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, hotwords_buf), 240);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, hotwords_buf_size), 248);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerConfig, hr), 256);
        assert_eq!(size_of::<SherpaOnnxOnlineRecognizerConfig>(), 280);

        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, text), 0);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, tokens), 8);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, tokens_arr), 16);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, timestamps), 24);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, count), 32);
        assert_eq!(offset_of!(SherpaOnnxOnlineRecognizerResult, json), 40);
        assert_eq!(size_of::<SherpaOnnxOnlineRecognizerResult>(), 48);
    }
}
