use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use localscribe_asr::NativeRuntime;
use localscribe_models::ModelProbeFn;
use localscribe_protocol::{AppError, AppResult, ErrorCode, ModelArch, ModelSet, Precision, Stage};

pub const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

pub fn build_model_probe(runtime_dir: PathBuf) -> ModelProbeFn {
    Arc::new(move |set: &ModelSet| {
        let status = NativeRuntime::check_status(&runtime_dir);
        if !status.ready {
            let reason = status
                .error
                .clone()
                .unwrap_or_else(|| "runtime files missing or mismatched".to_string());
            let code = if status.files.iter().any(|f| f.present && !f.hash_ok) {
                ErrorCode::RuntimeHashMismatch
            } else {
                ErrorCode::RuntimeMissing
            };
            return Err(AppError::new(
                code,
                Stage::Runtime,
                format!(
                    "运行库尚未就绪（{}）：{reason}",
                    runtime_dir.display()
                ),
            ));
        }
        run_probe_subprocess(&runtime_dir, set, PROBE_TIMEOUT)
    })
}

pub fn run_probe_subprocess(
    runtime_dir: &Path,
    set: &ModelSet,
    timeout: Duration,
) -> AppResult<()> {
    let exe = std::env::current_exe().map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Models,
            format!("cannot locate current executable for model probe: {e}"),
        )
    })?;
    let arch_str = match set.arch {
        ModelArch::StreamingParaformer => "streaming_paraformer",
        ModelArch::SenseVoice => "sense_voice",
        ModelArch::Whisper => "whisper",
        ModelArch::Qwen3Asr => "qwen3_asr",
    };
    let mut cmd = Command::new(&exe);
    cmd.arg("--probe-model")
        .arg("--arch")
        .arg(arch_str)
        .arg("--runtime-dir")
        .arg(runtime_dir)
        .arg("--encoder")
        .arg(&set.encoder)
        .arg("--decoder")
        .arg(&set.decoder)
        .arg("--tokens")
        .arg(&set.tokens)
        .arg("--vad")
        .arg(&set.vad);
    if !set.conv_frontend.as_os_str().is_empty() {
        cmd.arg("--conv-frontend").arg(&set.conv_frontend);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            AppError::new(
                ErrorCode::ModelInvalid,
                Stage::Models,
                format!("failed to launch model probe subprocess: {e}"),
            )
        })?;

    let mut stderr = child.stderr.take().ok_or_else(|| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Models,
            "model probe subprocess stderr pipe is unavailable",
        )
    })?;
    let reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return Err(AppError::new(
                        ErrorCode::Timeout,
                        Stage::Models,
                        format!(
                            "model probe timed out after {} ms",
                            timeout.as_millis()
                        ),
                    )
                    .retryable());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(AppError::new(
                    ErrorCode::Internal,
                    Stage::Models,
                    format!("failed to wait for model probe subprocess: {e}"),
                ));
            }
        }
    };

    let stderr_text = reader.join().unwrap_or_default().trim().to_string();
    if status.success() {
        return Ok(());
    }
    let detail = if stderr_text.is_empty() {
        format!("exit status {status}")
    } else {
        stderr_text
    };
    Err(AppError::new(
        ErrorCode::ModelInvalid,
        Stage::Models,
        format!("model probe failed: {detail}"),
    ))
}

pub fn run_probe_cli_if_requested() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|arg| arg == "--probe-model") {
        return None;
    }
    Some(match parse_and_run_probe(&args) {
        Ok(()) => 0,
        Err(message) => {
            eprintln!("{message}");
            1
        }
    })
}

struct ProbeArgs {
    arch: ModelArch,
    runtime_dir: PathBuf,
    conv_frontend: PathBuf,
    encoder: PathBuf,
    decoder: PathBuf,
    tokens: PathBuf,
    vad: PathBuf,
}

fn parse_and_run_probe(args: &[String]) -> Result<(), String> {
    let parsed = parse_probe_args(args)?;
    let set = ModelSet {
        id: "probe".to_string(),
        arch: parsed.arch,
        version: "probe".to_string(),
        precision: Precision::Int8,
        conv_frontend: parsed.conv_frontend,
        encoder: parsed.encoder,
        decoder: parsed.decoder,
        tokens: parsed.tokens,
        vad: parsed.vad,
    };
    localscribe_asr::probe_model_set(&parsed.runtime_dir, &set).map_err(|e| e.to_string())
}

fn parse_probe_args(args: &[String]) -> Result<ProbeArgs, String> {
    let mut arch = ModelArch::StreamingParaformer;
    let mut runtime_dir = None;
    let mut conv_frontend = None;
    let mut encoder = None;
    let mut decoder = None;
    let mut tokens = None;
    let mut vad = None;
    let mut saw_probe_flag = false;

    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--probe-model" => {
                saw_probe_flag = true;
                index += 1;
            }
            "--arch" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| "missing value for --arch".to_string())?;
                arch = match value.as_str() {
                    "streaming_paraformer" => ModelArch::StreamingParaformer,
                    "sense_voice" => ModelArch::SenseVoice,
                    "whisper" => ModelArch::Whisper,
                    "qwen3_asr" => ModelArch::Qwen3Asr,
                    other => return Err(format!("unknown --arch: {other}")),
                };
                index += 2;
            }
            key @ ("--runtime-dir" | "--conv-frontend" | "--encoder" | "--decoder" | "--tokens" | "--vad") => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| format!("missing value for {key}"))?;
                let path = PathBuf::from(value);
                match key {
                    "--runtime-dir" => runtime_dir = Some(path),
                    "--conv-frontend" => conv_frontend = Some(path),
                    "--encoder" => encoder = Some(path),
                    "--decoder" => decoder = Some(path),
                    "--tokens" => tokens = Some(path),
                    "--vad" => vad = Some(path),
                    _ => {}
                }
                index += 2;
            }
            other => return Err(format!("unknown --probe-model argument: {other}")),
        }
    }

    if !saw_probe_flag {
        return Err("missing --probe-model".to_string());
    }
    Ok(ProbeArgs {
        arch,
        runtime_dir: runtime_dir.ok_or("missing --runtime-dir")?,
        conv_frontend: conv_frontend.unwrap_or_default(),
        encoder: encoder.ok_or("missing --encoder")?,
        decoder: decoder.unwrap_or_default(),
        tokens: tokens.ok_or("missing --tokens")?,
        vad: vad.ok_or("missing --vad")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parses_all_probe_arguments() {
        let args = strings(&[
            "--probe-model",
            "--runtime-dir",
            "rt",
            "--encoder",
            "enc.onnx",
            "--decoder",
            "dec.onnx",
            "--tokens",
            "tokens.txt",
            "--vad",
            "vad.onnx",
        ]);
        let parsed = parse_probe_args(&args).expect("parse");
        assert_eq!(parsed.runtime_dir, PathBuf::from("rt"));
        assert_eq!(parsed.encoder, PathBuf::from("enc.onnx"));
        assert_eq!(parsed.decoder, PathBuf::from("dec.onnx"));
        assert_eq!(parsed.tokens, PathBuf::from("tokens.txt"));
        assert_eq!(parsed.vad, PathBuf::from("vad.onnx"));
    }

    #[test]
    fn rejects_missing_or_unknown_arguments() {
        let missing = strings(&["--probe-model", "--runtime-dir", "rt"]);
        assert!(parse_probe_args(&missing).is_err());
        let unknown = strings(&["--probe-model", "--bogus", "x"]);
        assert!(parse_probe_args(&unknown).is_err());
        let no_value = strings(&["--probe-model", "--runtime-dir"]);
        assert!(parse_probe_args(&no_value).is_err());
    }
}
