//! Native runtime validation and loading (`sherpa-onnx` C API + ONNX Runtime).

use std::ffi::{CStr, c_char};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use libloading::os::windows::{
    Library, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use localscribe_protocol::{
    AppError, AppResult, ErrorCode, InferenceBackend, ModelSet, RuntimeFileStatus, RuntimeStatus,
    Stage,
};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};

use crate::ffi::SherpaApi;
use crate::paraformer::ParaformerEngine;
use crate::vad::SileroVadScorer;

pub const EXPECTED_SHERPA_VERSION: &str = "2.0.4";
pub const EXPECTED_ORT_VERSION: &str = "1.28.2";

pub const SHERPA_DLL: &str = "sherpa-onnx-c-api.dll";
pub const ORT_DLL: &str = "onnxruntime.dll";
pub const ORT_PROVIDERS_DLL: &str = "onnxruntime_providers_shared.dll";
pub const ORT_CUDA_PROVIDER_DLL: &str = "onnxruntime_providers_cuda.dll";
pub const SILERO_VAD_MODEL: &str = "silero_vad.onnx";

/// Canonical core runtime file list with accepted SHA-256 hashes (CPU release or CUDA 12 release).
pub const RUNTIME_FILES: [(&str, &[&str]); 4] = [
    (
        SHERPA_DLL,
        &[
            // sherpa-onnx v2.0.4 win-x64 CPU MT Release no-tts
            "7040c4df0b2ef8aceed05e63e5ed97fc23377122b84a6b86798695f879dac57e",
            // sherpa-onnx v2.0.4 win-x64 CUDA 12.x + cuDNN 9.x + ORT 1.28.2
            "df2c0a96fb3d3368b1dde6d7f310cc9c98db2bb026499157f103f6e0219f9dce",
        ],
    ),
    (
        ORT_DLL,
        &[
            // ORT 1.28.2 CPU
            "7f66f939a881baf4f46a2216496798edf4a1429878b646d12674aa62f27d8a25",
            // ORT 1.28.2 CUDA 12
            "f202b5c9b0025993996d60f5b528cdb92ad12aa9b709b12a8089bb3403da30bd",
        ],
    ),
    (
        ORT_PROVIDERS_DLL,
        &[
            // ORT 1.28.2 CPU providers shared
            "551d0e1fe4c227d8542314ba718d52f4379e0c7bfe729a37c59833a884e27b4d",
            // ORT 1.28.2 CUDA 12 providers shared
            "f55a8a6216a63c5678f0ccca531403fd34e7325e0b43c771e134a3898c3e5120",
        ],
    ),
    (
        SILERO_VAD_MODEL,
        &["f6f4407b41e05e277e7f5cfd9b9ae957b1dfe763c6076a934734c0b448e09b31"],
    ),
];

/// Register `dir` with the Windows DLL loader search order so ONNX Runtime's
/// dynamic `LoadLibrary("onnxruntime_providers_cuda.dll")` and cuDNN 9 sub-DLLs
/// resolve directly from our portable `native/win-x64/` directory without needing
/// a system-wide CUDA Toolkit installation or global PATH modifications.
#[cfg(windows)]
fn register_dll_search_dir(dir: &Path) {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetDllDirectoryW(lp_path_name: *const u16) -> i32;
    }
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = SetDllDirectoryW(wide.as_ptr());
    }
}

#[cfg(not(windows))]
fn register_dll_search_dir(_dir: &Path) {}

fn cuda_runtime_files_present(dir: &Path) -> bool {
    let has_provider = dir.join(ORT_CUDA_PROVIDER_DLL).is_file();
    let has_driver = Path::new(r"C:\Windows\System32\nvcuda.dll").is_file();
    let has_cuda_libs = dir.join("cudart64_12.dll").is_file()
        && dir.join("cublas64_12.dll").is_file()
        && dir.join("cublasLt64_12.dll").is_file();
    has_provider && has_driver && has_cuda_libs
}

static RUNTIME: Mutex<Option<Arc<NativeRuntime>>> = Mutex::new(None);
// Kept alive even if a later step of `init_or_get` fails, so a retry after fixing
// the runtime files can succeed (ort allows only one environment per process).
static ORT_ENV: Mutex<Option<ort::environment::Environment>> = Mutex::new(None);

pub struct NativeRuntime {
    api: SherpaApi,
    env: ort::environment::Environment,
    _sherpa_lib: Library,
    _ort_lib: Library,
    sherpa_version: String,
    ort_version: String,
    cuda_available: bool,
}

impl NativeRuntime {
    /// Validate runtime files, then load the native DLLs and initialize ONNX Runtime.
    pub fn init_or_get(runtime_dir: &Path) -> AppResult<Arc<NativeRuntime>> {
        let dir = runtime_dir;
        let mut guard = RUNTIME.lock();
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let runtime = Arc::new(Self::load(dir)?);
        *guard = Some(runtime.clone());
        Ok(runtime)
    }

    /// Side-effect-free status report; never panics and never loads DLLs.
    pub fn check_status(runtime_dir: &Path) -> RuntimeStatus {
        let dir = runtime_dir;
        let dir_string = dir.display().to_string();

        let mut files = Vec::with_capacity(RUNTIME_FILES.len());
        let mut missing = Vec::new();
        let mut mismatched = Vec::new();
        let mut read_errors = Vec::new();

        for (name, expected_hashes) in RUNTIME_FILES {
            let full = dir.join(name);
            let present = full.is_file();
            let mut hash_ok = false;
            if present {
                match sha256_file(&full) {
                    Ok(actual) => {
                        hash_ok = expected_hashes
                            .iter()
                            .any(|expected| actual.eq_ignore_ascii_case(expected));
                        if !hash_ok {
                            mismatched.push(name);
                        }
                    }
                    Err(err) => read_errors.push(format!("{name}: {err}")),
                }
            } else {
                missing.push(name);
            }
            files.push(RuntimeFileStatus {
                name: name.to_string(),
                present,
                hash_ok,
                path: present.then(|| full.display().to_string()),
            });
        }

        let (sherpa_version, ort_version, loaded_cuda) = RUNTIME
            .lock()
            .as_ref()
            .map(|r| {
                (
                    Some(r.sherpa_version.clone()),
                    Some(r.ort_version.clone()),
                    Some(r.cuda_available),
                )
            })
            .unwrap_or((None, None, None));

        let mut problems = Vec::new();
        if !missing.is_empty() {
            problems.push(format!("missing: {}", missing.join(", ")));
        }
        if !mismatched.is_empty() {
            problems.push(format!("hash mismatch: {}", mismatched.join(", ")));
        }
        if !read_errors.is_empty() {
            problems.push(format!("unreadable: {}", read_errors.join(", ")));
        }
        let ready = problems.is_empty();
        let backend = if ready && loaded_cuda.unwrap_or_else(|| cuda_runtime_files_present(dir)) {
            InferenceBackend::Cuda
        } else {
            InferenceBackend::Cpu
        };

        RuntimeStatus {
            ready,
            runtime_dir: dir_string,
            sherpa_version,
            ort_version,
            expected_sherpa_version: EXPECTED_SHERPA_VERSION.to_string(),
            expected_ort_version: EXPECTED_ORT_VERSION.to_string(),
            backend,
            files,
            error: (!problems.is_empty()).then(|| problems.join("; ")),
        }
    }

    /// Create a real Silero VAD scorer backed by `vad_model_path`.
    pub fn create_silero_vad(&self, vad_model_path: &Path) -> AppResult<SileroVadScorer> {
        if !vad_model_path.is_file() {
            return Err(AppError::new(
                ErrorCode::ModelMissing,
                Stage::Vad,
                format!("silero vad model not found: {}", vad_model_path.display()),
            ));
        }
        SileroVadScorer::new(vad_model_path, &self.env)
    }

    /// Create a real streaming Paraformer recognizer.
    pub fn create_paraformer(
        &self,
        model_set: &ModelSet,
        num_threads: u16,
    ) -> AppResult<ParaformerEngine> {
        ParaformerEngine::new(
            self.api,
            &self.env,
            &model_set.encoder,
            &model_set.decoder,
            &model_set.tokens,
            num_threads,
        )
    }

    /// Whether CUDA 12 GPU acceleration is loaded and available in this runtime.
    pub fn cuda_available(&self) -> bool {
        self.cuda_available
    }

    /// Create the appropriate real ASR engine for `model_set.arch`, automatically using
    /// CUDA GPU when available and falling back cleanly to CPU otherwise.
    pub fn create_asr_engine(
        &self,
        model_set: &ModelSet,
        num_threads: u16,
    ) -> AppResult<(Box<dyn localscribe_protocol::StreamingAsrEngine + Send>, InferenceBackend)> {
        match model_set.arch {
            localscribe_protocol::ModelArch::StreamingParaformer => {
                struct SendParaformer(ParaformerEngine);
                unsafe impl Send for SendParaformer {}
                impl localscribe_protocol::StreamingAsrEngine for SendParaformer {
                    fn warmup(&mut self) -> AppResult<()> {
                        self.0.warmup()
                    }
                    fn begin(&mut self) -> AppResult<()> {
                        self.0.begin()
                    }
                    fn push(&mut self, samples: &[f32]) -> AppResult<Option<String>> {
                        self.0.push(samples)
                    }
                    fn finish(&mut self) -> AppResult<Option<String>> {
                        self.0.finish()
                    }
                    fn abort(&mut self) {
                        self.0.abort()
                    }
                }
                let engine = self.create_paraformer(model_set, num_threads)?;
                Ok((Box::new(SendParaformer(engine)), InferenceBackend::Cpu))
            }
            localscribe_protocol::ModelArch::SenseVoice
            | localscribe_protocol::ModelArch::Whisper
            | localscribe_protocol::ModelArch::Qwen3Asr => {
                let (engine, backend) = crate::offline::OfflineAsrEngine::new(
                    self.api,
                    &self.env,
                    model_set,
                    num_threads,
                    self.cuda_available,
                )?;
                Ok((Box::new(engine), backend))
            }
        }
    }

    fn load(dir: &Path) -> AppResult<NativeRuntime> {
        let mut missing = Vec::new();
        let mut mismatched = Vec::new();
        for (name, expected_hashes) in RUNTIME_FILES {
            let full = dir.join(name);
            if !full.is_file() {
                missing.push(name);
                continue;
            }
            let actual = sha256_file(&full).map_err(|err| {
                AppError::new(
                    ErrorCode::RuntimeLoadFailed,
                    Stage::Runtime,
                    format!("cannot read {}: {err}", full.display()),
                )
            })?;
            if !expected_hashes
                .iter()
                .any(|expected| actual.eq_ignore_ascii_case(expected))
            {
                mismatched.push(name);
            }
        }
        if !missing.is_empty() {
            return Err(AppError::new(
                ErrorCode::RuntimeMissing,
                Stage::Runtime,
                format!("missing runtime files in {}: {}", dir.display(), missing.join(", ")),
            ));
        }
        if !mismatched.is_empty() {
            return Err(AppError::new(
                ErrorCode::RuntimeHashMismatch,
                Stage::Runtime,
                format!("runtime hash mismatch in {}: {}", dir.display(), mismatched.join(", ")),
            ));
        }

        let abs_dir = absolute(dir.to_path_buf())?;
        let c_api_path = absolute(dir.join(SHERPA_DLL))?;
        let ort_path = absolute(dir.join(ORT_DLL))?;
        let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;

        let cuda_available = cuda_runtime_files_present(&abs_dir);
        if cuda_available {
            // Let Windows resolve onnxruntime_providers_cuda.dll + CUDA 12 / cuDNN 9 DLLs
            // lazily on demand directly from `runtime_dir` (fast startup, no eager 1.5GB load).
            register_dll_search_dir(&abs_dir);
        }

        // Strict order: initialize ONNX Runtime first, then load the sherpa C API
        // so ONNX Runtime is already resident when c-api resolves its imports.
        let env = ensure_ort_env(&ort_path)?;

        let ort_lib = unsafe { Library::load_with_flags(&ort_path, flags) }
            .map_err(|err| map_load_error(&ort_path, &err))?;
        let sherpa_lib = unsafe { Library::load_with_flags(&c_api_path, flags) }
            .map_err(|err| map_load_error(&c_api_path, &err))?;

        let api = unsafe { resolve_api(&sherpa_lib, &c_api_path)? };

        let sherpa_version = unsafe { cstr_to_string((api.get_version_str)(), "sherpa version") };
        if !sherpa_version.contains(EXPECTED_SHERPA_VERSION) {
            return Err(AppError::new(
                ErrorCode::RuntimeVersionMismatch,
                Stage::Runtime,
                format!(
                    "sherpa-onnx version mismatch at {}: expected {EXPECTED_SHERPA_VERSION}, got {sherpa_version}",
                    c_api_path.display()
                ),
            ));
        }

        let ort_version = unsafe { cstr_to_string((api.get_onnxruntime_version_str)(), "ort version") };
        if !ort_version.contains(EXPECTED_ORT_VERSION) {
            return Err(AppError::new(
                ErrorCode::RuntimeVersionMismatch,
                Stage::Runtime,
                format!(
                    "onnxruntime version mismatch at {}: expected {EXPECTED_ORT_VERSION}, got {ort_version}",
                    c_api_path.display()
                ),
            ));
        }

        Ok(NativeRuntime {
            api,
            env,
            _sherpa_lib: sherpa_lib,
            _ort_lib: ort_lib,
            sherpa_version,
            ort_version,
            cuda_available,
        })
    }
}

fn absolute(path: PathBuf) -> AppResult<PathBuf> {
    std::path::absolute(&path).map_err(|err| {
        AppError::new(
            ErrorCode::RuntimeLoadFailed,
            Stage::Runtime,
            format!("cannot resolve {}: {err}", path.display()),
        )
    })
}

fn ensure_ort_env(ort_path: &Path) -> AppResult<ort::environment::Environment> {
    let mut guard = ORT_ENV.lock();
    if let Some(env) = guard.as_ref() {
        return Ok(env.clone());
    }
    let env = ort::init_from(ort_path)
        .map_err(|err| map_ort_load_error(ort_path, err))?
        .with_telemetry(false)
        .build()
        .map_err(|err| {
            AppError::new(
                ErrorCode::RuntimeLoadFailed,
                Stage::Runtime,
                format!(
                    "failed to initialize ONNX Runtime environment from {}: {err}",
                    ort_path.display()
                ),
            )
        })?;
    *guard = Some(env.clone());
    Ok(env)
}

fn libloading_native_code(err: &libloading::Error) -> Option<i32> {
    use std::error::Error as _;
    err.source()
        .and_then(|s| s.downcast_ref::<std::io::Error>())
        .and_then(|e| e.raw_os_error())
}

fn map_load_error(path: &Path, err: &libloading::Error) -> AppError {
    let raw = libloading_native_code(err);
    let code = match raw {
        Some(193) => ErrorCode::RuntimeArchMismatch,
        Some(126) => ErrorCode::RuntimeLoadFailed,
        Some(127) => ErrorCode::RuntimeSymbolMissing,
        _ => ErrorCode::RuntimeLoadFailed,
    };
    let mut app = AppError::new(
        code,
        Stage::Runtime,
        format!("failed to load {}: {err}", path.display()),
    );
    if let Some(raw) = raw {
        app = app.with_native_code(i64::from(raw));
    }
    app
}

fn map_ort_load_error(path: &Path, err: ort::LoadDynamicError) -> AppError {
    use std::error::Error as _;
    let (code, raw) = match &err {
        ort::LoadDynamicError::Dlopen { error, .. } => {
            let raw = error
                .source()
                .and_then(|s| s.downcast_ref::<std::io::Error>())
                .and_then(|e| e.raw_os_error());
            let code = match raw {
                Some(193) => ErrorCode::RuntimeArchMismatch,
                Some(127) => ErrorCode::RuntimeSymbolMissing,
                _ => ErrorCode::RuntimeLoadFailed,
            };
            (code, raw)
        }
        ort::LoadDynamicError::BadVersion { .. } => (ErrorCode::RuntimeVersionMismatch, None),
        _ => (ErrorCode::RuntimeLoadFailed, None),
    };
    let mut app = AppError::new(
        code,
        Stage::Runtime,
        format!("failed to load ONNX Runtime from {}: {err}", path.display()),
    );
    if let Some(raw) = raw {
        app = app.with_native_code(i64::from(raw));
    }
    app
}

unsafe fn resolve_api(lib: &Library, path: &Path) -> AppResult<SherpaApi> {
    macro_rules! fn_ptr {
        ($name:literal, $ty:ty) => {{
            let symbol = unsafe { lib.get::<$ty>($name) }.map_err(|err| {
                let mut app = AppError::new(
                    ErrorCode::RuntimeSymbolMissing,
                    Stage::Runtime,
                    format!(
                        "missing symbol {} in {}: {err}",
                        String::from_utf8_lossy(&$name[..$name.len() - 1]),
                        path.display()
                    ),
                );
                if let Some(raw) = libloading_native_code(&err) {
                    app = app.with_native_code(i64::from(raw));
                }
                app
            })?;
            *symbol
        }};
    }

    Ok(SherpaApi {
        get_version_str: fn_ptr!(b"SherpaOnnxGetVersionStr\0", crate::ffi::FnGetVersionStr),
        get_onnxruntime_version_str: fn_ptr!(
            b"SherpaOnnxGetOnnxruntimeVersionStr\0",
            crate::ffi::FnGetVersionStr
        ),
        create_online_recognizer: fn_ptr!(
            b"SherpaOnnxCreateOnlineRecognizer\0",
            crate::ffi::FnCreateOnlineRecognizer
        ),
        destroy_online_recognizer: fn_ptr!(
            b"SherpaOnnxDestroyOnlineRecognizer\0",
            crate::ffi::FnDestroyOnlineRecognizer
        ),
        create_online_stream: fn_ptr!(
            b"SherpaOnnxCreateOnlineStream\0",
            crate::ffi::FnCreateOnlineStream
        ),
        destroy_online_stream: fn_ptr!(
            b"SherpaOnnxDestroyOnlineStream\0",
            crate::ffi::FnDestroyOnlineStream
        ),
        online_stream_accept_waveform: fn_ptr!(
            b"SherpaOnnxOnlineStreamAcceptWaveform\0",
            crate::ffi::FnOnlineStreamAcceptWaveform
        ),
        online_stream_set_option: fn_ptr!(
            b"SherpaOnnxOnlineStreamSetOption\0",
            crate::ffi::FnOnlineStreamSetOption
        ),
        online_stream_input_finished: fn_ptr!(
            b"SherpaOnnxOnlineStreamInputFinished\0",
            crate::ffi::FnOnlineStreamInputFinished
        ),
        is_online_stream_ready: fn_ptr!(
            b"SherpaOnnxIsOnlineStreamReady\0",
            crate::ffi::FnIsOnlineStreamReady
        ),
        decode_online_stream: fn_ptr!(
            b"SherpaOnnxDecodeOnlineStream\0",
            crate::ffi::FnDecodeOnlineStream
        ),
        get_online_stream_result: fn_ptr!(
            b"SherpaOnnxGetOnlineStreamResult\0",
            crate::ffi::FnGetOnlineStreamResult
        ),
        destroy_online_recognizer_result: fn_ptr!(
            b"SherpaOnnxDestroyOnlineRecognizerResult\0",
            crate::ffi::FnDestroyOnlineRecognizerResult
        ),
        create_offline_recognizer: fn_ptr!(
            b"SherpaOnnxCreateOfflineRecognizer\0",
            crate::ffi::FnCreateOfflineRecognizer
        ),
        destroy_offline_recognizer: fn_ptr!(
            b"SherpaOnnxDestroyOfflineRecognizer\0",
            crate::ffi::FnDestroyOfflineRecognizer
        ),
        create_offline_stream: fn_ptr!(
            b"SherpaOnnxCreateOfflineStream\0",
            crate::ffi::FnCreateOfflineStream
        ),
        destroy_offline_stream: fn_ptr!(
            b"SherpaOnnxDestroyOfflineStream\0",
            crate::ffi::FnDestroyOfflineStream
        ),
        accept_waveform_offline: fn_ptr!(
            b"SherpaOnnxAcceptWaveformOffline\0",
            crate::ffi::FnAcceptWaveformOffline
        ),
        decode_offline_stream: fn_ptr!(
            b"SherpaOnnxDecodeOfflineStream\0",
            crate::ffi::FnDecodeOfflineStream
        ),
        get_offline_stream_result: fn_ptr!(
            b"SherpaOnnxGetOfflineStreamResult\0",
            crate::ffi::FnGetOfflineStreamResult
        ),
        destroy_offline_recognizer_result: fn_ptr!(
            b"SherpaOnnxDestroyOfflineRecognizerResult\0",
            crate::ffi::FnDestroyOfflineRecognizerResult
        ),
    })
}

unsafe fn cstr_to_string(ptr: *const c_char, what: &str) -> String {
    if ptr.is_null() {
        return format!("<null {what}>");
    }
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}
