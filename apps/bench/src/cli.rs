use std::{
    env,
    path::{Path, PathBuf},
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use localscribe_protocol::{DeviceChoice, Precision};

pub const DEFAULT_MODEL_ID: &str = "sherpa-onnx-streaming-paraformer-bilingual-zh-en";

#[derive(Parser, Debug)]
#[command(
    name = "localscribe-bench",
    version,
    about = "LocalScribe offline diagnostics and session benchmark CLI"
)]
pub struct Cli {
    /// Data directory used for the SQLite database and mock artifacts.
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,

    /// Models directory (defaults to %LOCALAPPDATA%/LocalScribe/models).
    #[arg(long, global = true)]
    pub models_dir: Option<PathBuf>,

    /// Native runtime directory containing sherpa-onnx + onnxruntime DLLs.
    #[arg(long, global = true)]
    pub runtime_dir: Option<PathBuf>,

    /// Emit JSON on stdout (live captions/progress go to stderr).
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// List WASAPI loopback render devices.
    Devices,
    /// Validate the native runtime DLLs and Silero VAD model.
    Runtime,
    /// Inspect, install, import and activate ASR models.
    Models {
        #[command(subcommand)]
        action: ModelsAction,
    },
    /// Resolve a ModelSet and run the real ASR warmup probe.
    ProbeModel(ProbeModelArgs),
    /// Bare WASAPI loopback capture benchmark (no ASR).
    Capture(CaptureArgs),
    /// Real-time loopback transcription benchmark through SessionController.
    Loopback(LoopbackArgs),
    /// Offline WAV replay benchmark through SessionController.
    Replay(ReplayArgs),
}

#[derive(Subcommand, Debug)]
pub enum ModelsAction {
    /// List the embedded model catalog and install state.
    List,
    /// Download, verify and activate a model.
    Install(ModelsInstallArgs),
    /// Import a model from a local directory or .tar.bz2 archive.
    Import(ModelsImportArgs),
    /// Activate an already installed model variant.
    Activate(ModelsActivateArgs),
}

#[derive(Args, Debug)]
pub struct CommonModelArgs {
    #[arg(long, value_enum, default_value = "int8")]
    pub precision: PrecisionArg,
    #[arg(long, default_value = DEFAULT_MODEL_ID)]
    pub model_id: String,
}

#[derive(Args, Debug)]
pub struct ProbeModelArgs {
    #[command(flatten)]
    pub common: CommonModelArgs,
}

#[derive(Args, Debug)]
pub struct ModelsInstallArgs {
    #[arg(long, value_enum)]
    pub source: SourceArg,
    #[arg(long)]
    pub url: Option<String>,
    #[command(flatten)]
    pub common: CommonModelArgs,
}

#[derive(Args, Debug)]
pub struct ModelsImportArgs {
    #[arg(long)]
    pub path: PathBuf,
    #[command(flatten)]
    pub common: CommonModelArgs,
}

#[derive(Args, Debug)]
pub struct ModelsActivateArgs {
    #[arg(long)]
    pub version: Option<String>,
    #[command(flatten)]
    pub common: CommonModelArgs,
}

#[derive(Args, Debug)]
pub struct CaptureArgs {
    #[arg(long, default_value = "default")]
    pub device: String,
    #[arg(long, default_value_t = 5)]
    pub seconds: u64,
}

#[derive(Args, Debug)]
pub struct LoopbackArgs {
    #[arg(long, default_value = "default")]
    pub device: String,
    #[command(flatten)]
    pub common: CommonModelArgs,
    #[arg(long, default_value_t = 10)]
    pub seconds: u64,
    #[arg(long, default_value_t = 4)]
    pub threads: u16,
    #[arg(long, default_value_t = 1.0)]
    pub speed: f32,
    #[arg(long)]
    pub export_md: Option<PathBuf>,
}

#[derive(Args, Debug)]
pub struct ReplayArgs {
    #[arg(long)]
    pub input: PathBuf,
    #[command(flatten)]
    pub common: CommonModelArgs,
    #[arg(long, default_value_t = 4)]
    pub threads: u16,
    #[arg(long, default_value_t = 1.0)]
    pub speed: f32,
    #[arg(long)]
    pub realtime: bool,
    #[arg(long)]
    pub mock: bool,
    #[arg(long)]
    pub export_md: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum PrecisionArg {
    #[value(name = "int8")]
    Int8,
    #[value(name = "fp32")]
    Fp32,
}

impl PrecisionArg {
    pub fn precision(self) -> Precision {
        match self {
            PrecisionArg::Int8 => Precision::Int8,
            PrecisionArg::Fp32 => Precision::Fp32,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum SourceArg {
    #[value(name = "official")]
    Official,
    #[value(name = "hf-mirror")]
    HfMirror,
    #[value(name = "custom-https")]
    CustomHttps,
}

impl Cli {
    pub fn resolve_data_dir(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(|| {
            local_app_data()
                .join("LocalScribe")
                .join("bench")
        })
    }

    pub fn resolve_models_dir(&self) -> PathBuf {
        self.models_dir.clone().unwrap_or_else(|| {
            local_app_data()
                .join("LocalScribe")
                .join("models")
        })
    }

    pub fn resolve_runtime_dir(&self) -> PathBuf {
        if let Some(dir) = &self.runtime_dir {
            return dir.clone();
        }
        if let Some(dir) = env::var_os("LOCALSCRIBE_RUNTIME_DIR") {
            if !dir.is_empty() {
                return PathBuf::from(dir);
            }
        }
        let sibling = env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|parent| parent.join("native").join("win-x64")));
        if let Some(dir) = &sibling {
            if dir.is_dir() {
                return dir.clone();
            }
        }
        let dev = PathBuf::from("apps")
            .join("desktop")
            .join("src-tauri")
            .join("resources")
            .join("native")
            .join("win-x64");
        if dev.is_dir() {
            return dev;
        }
        if let Ok(exe) = env::current_exe() {
            if let Some(parent) = exe.parent() {
                for ancestor in parent.ancestors() {
                    let candidate = ancestor
                        .join("apps")
                        .join("desktop")
                        .join("src-tauri")
                        .join("resources")
                        .join("native")
                        .join("win-x64");
                    if candidate.is_dir() {
                        return candidate;
                    }
                }
            }
        }
        sibling.unwrap_or(dev)
    }
}

fn local_app_data() -> PathBuf {
    directories::BaseDirs::new()
        .map(|base| base.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

pub fn device_choice(value: &str) -> DeviceChoice {
    if value.eq_ignore_ascii_case("default") || value.is_empty() {
        DeviceChoice::DefaultMultimedia
    } else {
        DeviceChoice::Endpoint {
            id: value.to_string(),
        }
    }
}

pub fn path_display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}
