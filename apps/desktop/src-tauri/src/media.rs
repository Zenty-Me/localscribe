use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use localscribe_protocol::{
    AppError, AppResult, AssetCaptureResult, ErrorCode, ImageGenConfig, ImageProviderProtocol,
    Stage,
};
use reqwest::blocking::Client;
use serde_json::json;
use uuid::Uuid;

use crate::video::find_magpie;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn hidden_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Generates an AI illustration into `<data_dir>/assets/<session_id>/` using Magpie CLI,
/// OpenAI-compatible `/images/generations`, or Google Gemini native image API.
pub fn generate_image_asset(
    cfg: &ImageGenConfig,
    data_dir: &Path,
    session_id: &str,
    prompt: &str,
    caption: &str,
    cancel: &AtomicBool,
) -> AppResult<AssetCaptureResult> {
    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::new(ErrorCode::Cancelled, Stage::Ipc, "已取消生图"));
    }
    let clean_prompt = prompt.trim();
    if clean_prompt.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            "生图提示词不能为空",
        ));
    }

    let asset_dir = data_dir.join("assets").join(session_id);
    fs::create_dir_all(&asset_dir).map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Storage,
            format!("创建配图目录失败：{e}"),
        )
    })?;

    let short_id = &Uuid::new_v4().to_string()[..8];
    let file_name = format!("ai_{short_id}.png");
    let target_path = asset_dir.join(&file_name);

    let saved_path = match cfg.protocol {
        ImageProviderProtocol::MagpieCli => {
            generate_via_magpie(cfg, clean_prompt, &target_path, cancel)?
        }
        ImageProviderProtocol::OpenaiCompatible => {
            generate_via_openai(cfg, clean_prompt, &target_path)?
        }
        ImageProviderProtocol::Gemini => {
            generate_via_gemini(cfg, clean_prompt, &target_path)?
        }
    };
    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::new(ErrorCode::Cancelled, Stage::Ipc, "已取消生图"));
    }

    let final_name = saved_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&file_name)
        .to_string();

    Ok(AssetCaptureResult {
        asset_url: format!("localscribe-asset://{session_id}/{final_name}"),
        local_path: saved_path.to_string_lossy().into_owned(),
        caption: if caption.trim().is_empty() {
            "AI 配图".to_string()
        } else {
            caption.trim().to_string()
        },
    })
}

fn generate_via_magpie(
    cfg: &ImageGenConfig,
    prompt: &str,
    target_path: &Path,
    cancel: &AtomicBool,
) -> AppResult<PathBuf> {
    let magpie = find_magpie(Some(&cfg.base_url)).ok_or_else(|| {
        AppError::new(
            ErrorCode::NotFound,
            Stage::Ipc,
            "未找到 magpie.exe，请在「设置 → AI 整理模型」中确认 Magpie 路径",
        )
    })?;

    let mut cmd = hidden_command(&magpie);
    cmd.args(["tool", "generate_image", prompt]);
    let size = cfg.size.trim();
    if !size.is_empty() {
        cmd.args(["--size", size]);
    }
    let model = cfg.model.trim();
    if !model.is_empty() {
        cmd.args(["--model", model]);
    }
    cmd.arg("-o").arg(target_path);

    let out = crate::video::run_cancellable_command(&mut cmd, cancel).map_err(|e| {
        if e.code == ErrorCode::Cancelled {
            e
        } else {
            AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                format!("调用 Magpie 生图失败：{}", e.message),
            )
        }
    })?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        let combined = format!("{stderr} {stdout}");
        if combined.to_ascii_lowercase().contains("isn't running")
            || combined.to_ascii_lowercase().contains("actively refused")
        {
            return Err(AppError::new(
                ErrorCode::InvalidState,
                Stage::Ipc,
                "Magpie 未运行：请先打开 Magpie 客户端（或运行 magpie tray）后再生成配图",
            ));
        }
        let reason = stderr
            .lines()
            .chain(stdout.lines())
            .find(|l| !l.trim().is_empty())
            .unwrap_or("Magpie 生图返回错误");
        return Err(AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("Magpie 生图失败：{reason}"),
        ));
    }

    if target_path.is_file() {
        return Ok(target_path.to_path_buf());
    }
    // Magpie may append an extension or print the actual saved path.
    for ext in ["jpg", "jpeg", "webp", "png"] {
        let alt = target_path.with_extension(ext);
        if alt.is_file() {
            return Ok(alt);
        }
    }
    for line in stdout.lines().chain(stderr.lines()) {
        let candidate = PathBuf::from(line.trim().trim_matches('"'));
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(AppError::new(
        ErrorCode::Internal,
        Stage::Ipc,
        "Magpie 执行完成但未生成图片文件",
    ))
}

fn openai_image_size(model: &str, requested: &str) -> String {
    let model_lower = model.trim().to_ascii_lowercase();
    let is_gpt_image = model_lower.starts_with("gpt-image-");
    let is_dall_e = model_lower.starts_with("dall-e");
    let raw = requested.trim();
    let lower = raw.to_ascii_lowercase();

    if raw.is_empty() || lower == "auto" {
        return if is_gpt_image || !is_dall_e {
            "auto".to_string()
        } else {
            "1024x1024".to_string()
        };
    }

    let gpt_legal = ["1024x1024", "1536x1024", "1024x1536", "auto"];
    let dall_e_legal = ["1024x1024", "1792x1024", "1024x1792"];
    if is_gpt_image && gpt_legal.contains(&lower.as_str()) {
        return lower;
    }
    if is_dall_e && dall_e_legal.contains(&lower.as_str()) {
        return lower;
    }

    let (w, h) = if let Some((w, h)) = parse_size_pair(&lower) {
        (w, h)
    } else if let Some((w, h)) = parse_ratio_pair(&lower) {
        (w, h)
    } else {
        return if is_gpt_image {
            "1024x1024".to_string()
        } else if is_dall_e {
            "1024x1024".to_string()
        } else {
            raw.to_string()
        };
    };

    if is_gpt_image {
        if w > h {
            "1536x1024".to_string()
        } else if h > w {
            "1024x1536".to_string()
        } else {
            "1024x1024".to_string()
        }
    } else if is_dall_e {
        if w > h {
            "1792x1024".to_string()
        } else if h > w {
            "1024x1792".to_string()
        } else {
            "1024x1024".to_string()
        }
    } else if raw.contains('x') || raw.contains('X') {
        raw.to_string()
    } else if w > h {
        "1536x1024".to_string()
    } else if h > w {
        "1024x1536".to_string()
    } else {
        "1024x1024".to_string()
    }
}

fn parse_size_pair(raw: &str) -> Option<(f64, f64)> {
    let (w, h) = raw.split_once('x').or_else(|| raw.split_once('*'))?;
    let w: f64 = w.trim().parse().ok()?;
    let h: f64 = h.trim().parse().ok()?;
    (w > 0.0 && h > 0.0).then_some((w, h))
}

fn parse_ratio_pair(raw: &str) -> Option<(f64, f64)> {
    let (w, h) = raw.split_once(':').or_else(|| raw.split_once('/'))?;
    let w: f64 = w.trim().parse().ok()?;
    let h: f64 = h.trim().parse().ok()?;
    (w > 0.0 && h > 0.0).then_some((w, h))
}

fn build_openai_image_payload(model: &str, prompt: &str, requested_size: &str) -> serde_json::Value {
    let model = if model.trim().is_empty() {
        "gpt-image-1"
    } else {
        model.trim()
    };
    let size = openai_image_size(model, requested_size);
    let mut payload = json!({
        "model": model,
        "prompt": prompt,
        "n": 1,
        "size": size,
    });
    if !model.to_ascii_lowercase().starts_with("gpt-image-") {
        payload["response_format"] = json!("b64_json");
    }
    payload
}

const GEMINI_ASPECT_RATIOS: &[&str] = &[
    "1:1", "2:3", "3:2", "3:4", "4:3", "4:5", "5:4", "9:16", "16:9", "21:9",
];

fn gemini_aspect_ratio(requested: &str) -> Option<&'static str> {
    let trimmed = requested.trim();
    GEMINI_ASPECT_RATIOS
        .iter()
        .copied()
        .find(|ratio| *ratio == trimmed)
}

fn build_gemini_image_payload(prompt: &str, requested_size: &str) -> serde_json::Value {
    let mut generation_config = json!({ "responseModalities": ["IMAGE", "TEXT"] });
    if let Some(ratio) = gemini_aspect_ratio(requested_size) {
        generation_config["imageConfig"] = json!({ "aspectRatio": ratio });
    }
    json!({
        "contents": [{ "parts": [{ "text": prompt }] }],
        "generationConfig": generation_config
    })
}

fn extension_for_image_mime(mime: &str) -> &'static str {
    let base = mime.split(';').next().unwrap_or(mime).trim().to_ascii_lowercase();
    match base.as_str() {
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/webp" => "webp",
        _ => "png",
    }
}

fn generate_via_openai(
    cfg: &ImageGenConfig,
    prompt: &str,
    target_path: &Path,
) -> AppResult<PathBuf> {
    let base = cfg.base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            "请填写生图 API Base URL",
        ));
    }
    let url = if base.ends_with("/images/generations") {
        base.to_string()
    } else {
        format!("{base}/images/generations")
    };
    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Ipc, e.to_string()))?;

    let payload = build_openai_image_payload(&cfg.model, prompt, &cfg.size);
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .body(payload.to_string());
    if !cfg.api_key.trim().is_empty() {
        req = req.bearer_auth(cfg.api_key.trim());
    }
    let resp = req.send().map_err(|e| {
        AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("生图接口请求失败：{e}"),
        )
    })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        return Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("生图接口返回 {status}：{}", &body.chars().take(240).collect::<String>()),
        ));
    }
    let body_text = resp.text().map_err(|e| {
        AppError::new(ErrorCode::Internal, Stage::Ipc, format!("读取生图响应失败：{e}"))
    })?;
    let val: serde_json::Value = serde_json::from_str(&body_text).map_err(|e| {
        AppError::new(ErrorCode::Internal, Stage::Ipc, format!("解析生图响应失败：{e}"))
    })?;
    let first = val
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| AppError::new(ErrorCode::Internal, Stage::Ipc, "生图响应缺少 data 项"))?;

    let (bytes, save_path) = if let Some(b64) = first.get("b64_json").and_then(|x| x.as_str()) {
        (decode_base64(b64)?, target_path.to_path_buf())
    } else if let Some(img_url) = first.get("url").and_then(|x| x.as_str()) {
        let resp = client.get(img_url).send().map_err(|e| {
            AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                format!("下载生成图片失败：{e}"),
            )
        })?;
        if !resp.status().is_success() {
            return Err(AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                format!("下载生成图片失败：HTTP {}", resp.status()),
            ));
        }
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let mime = content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !mime.starts_with("image/") {
            return Err(AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                format!(
                    "下载生成图片失败：响应不是图片（Content-Type: {}）",
                    if content_type.trim().is_empty() {
                        "未知"
                    } else {
                        content_type.trim()
                    }
                ),
            ));
        }
        let downloaded = resp.bytes().map(|b| b.to_vec()).map_err(|e| {
            AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                format!("下载生成图片失败：{e}"),
            )
        })?;
        if downloaded.is_empty() {
            return Err(AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                "下载生成图片失败：响应内容为空",
            ));
        }
        let save_path = target_path.with_extension(extension_for_image_mime(&mime));
        (downloaded, save_path)
    } else {
        return Err(AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            "生图响应既无 b64_json 也无 url",
        ));
    };

    fs::write(&save_path, &bytes).map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Storage,
            format!("保存图片失败：{e}"),
        )
    })?;
    Ok(save_path)
}

fn generate_via_gemini(
    cfg: &ImageGenConfig,
    prompt: &str,
    target_path: &Path,
) -> AppResult<PathBuf> {
    let base = if cfg.base_url.trim().is_empty() {
        "https://generativelanguage.googleapis.com"
    } else {
        cfg.base_url.trim().trim_end_matches('/')
    };
    let model = if cfg.model.trim().is_empty() {
        "gemini-2.5-flash-image-preview"
    } else {
        cfg.model.trim()
    };
    let url = format!("{base}/v1beta/models/{model}:generateContent");
    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| AppError::new(ErrorCode::Internal, Stage::Ipc, e.to_string()))?;

    let payload = build_gemini_image_payload(prompt, &cfg.size);
    let resp = client
        .post(&url)
        .header("x-goog-api-key", cfg.api_key.trim())
        .header("Content-Type", "application/json")
        .body(payload.to_string())
        .send()
        .map_err(|e| {
            AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                format!("Gemini 生图请求失败：{e}"),
            )
        })?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().unwrap_or_default();
        return Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("Gemini 生图返回 {status}：{}", &body.chars().take(240).collect::<String>()),
        ));
    }
    let body_text = resp.text().map_err(|e| {
        AppError::new(ErrorCode::Internal, Stage::Ipc, format!("读取 Gemini 响应失败：{e}"))
    })?;
    let val: serde_json::Value = serde_json::from_str(&body_text).map_err(|e| {
        AppError::new(ErrorCode::Internal, Stage::Ipc, format!("解析 Gemini 响应失败：{e}"))
    })?;
    let parts = val
        .pointer("/candidates/0/content/parts")
        .and_then(|p| p.as_array())
        .ok_or_else(|| AppError::new(ErrorCode::Internal, Stage::Ipc, "Gemini 响应缺少图片数据"))?;
    for part in parts {
        let Some(inline) = part.get("inlineData").or_else(|| part.get("inline_data")) else {
            continue;
        };
        let Some(data) = inline.get("data").and_then(|x| x.as_str()) else {
            continue;
        };
        let bytes = decode_base64(data)?;
        if bytes.is_empty() {
            return Err(AppError::new(
                ErrorCode::Internal,
                Stage::Ipc,
                "Gemini 返回的图像数据为空",
            ));
        }
        let mime = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let save_path = if mime.trim().is_empty() {
            target_path.to_path_buf()
        } else {
            target_path.with_extension(extension_for_image_mime(mime))
        };
        fs::write(&save_path, &bytes).map_err(|e| {
            AppError::new(
                ErrorCode::StorageIoFailed,
                Stage::Storage,
                format!("保存 Gemini 图片失败：{e}"),
            )
        })?;
        return Ok(save_path);
    }
    Err(AppError::new(
        ErrorCode::Internal,
        Stage::Ipc,
        "Gemini 未返回图像内容",
    ))
}

/// Minimal standard Base64 decoder (ignores ASCII whitespace).
pub fn decode_base64(input: &str) -> AppResult<Vec<u8>> {
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => {
                return Err(AppError::new(
                    ErrorCode::Internal,
                    Stage::Ipc,
                    "无效的 Base64 图片数据",
                ));
            }
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_standard_base64() {
        assert_eq!(decode_base64("SGVsbG8gV29ybGQ=").unwrap(), b"Hello World");
    }

    #[test]
    fn maps_openai_gpt_image_ratios_to_legal_pixels_or_auto() {
        assert_eq!(openai_image_size("gpt-image-1", "16:9"), "1536x1024");
        assert_eq!(openai_image_size("gpt-image-1", "4:3"), "1536x1024");
        assert_eq!(openai_image_size("gpt-image-1", "9:16"), "1024x1536");
        assert_eq!(openai_image_size("gpt-image-1", "3:4"), "1024x1536");
        assert_eq!(openai_image_size("gpt-image-1", "1:1"), "1024x1024");
        assert_eq!(openai_image_size("gpt-image-1", "auto"), "auto");
        assert_eq!(openai_image_size("gpt-image-1", ""), "auto");
    }

    #[test]
    fn maps_dall_e_ratios_to_legal_pixels() {
        assert_eq!(openai_image_size("dall-e-3", "16:9"), "1792x1024");
        assert_eq!(openai_image_size("dall-e-3", "9:16"), "1024x1792");
        assert_eq!(openai_image_size("dall-e-3", "1:1"), "1024x1024");
    }

    #[test]
    fn omits_response_format_for_gpt_image_models() {
        let gpt = build_openai_image_payload("gpt-image-1", "a cat", "16:9");
        assert!(gpt.get("response_format").is_none());
        assert_eq!(gpt["size"], "1536x1024");
        let dall_e = build_openai_image_payload("dall-e-3", "a cat", "16:9");
        assert_eq!(dall_e["response_format"], "b64_json");
        assert_eq!(dall_e["size"], "1792x1024");
    }

    #[test]
    fn gemini_payload_uses_only_valid_aspect_ratio() {
        let payload = build_gemini_image_payload("a cat", "16:9");
        assert_eq!(
            payload.pointer("/generationConfig/imageConfig/aspectRatio"),
            Some(&json!("16:9"))
        );
        let invalid = build_gemini_image_payload("a cat", "16x9");
        assert!(invalid.pointer("/generationConfig/imageConfig").is_none());
        let square = build_gemini_image_payload("a cat", "1:1");
        assert_eq!(
            square.pointer("/generationConfig/imageConfig/aspectRatio"),
            Some(&json!("1:1"))
        );
    }

    #[test]
    fn maps_mime_to_image_extension() {
        assert_eq!(extension_for_image_mime("image/jpeg"), "jpg");
        assert_eq!(extension_for_image_mime("image/jpeg; charset=binary"), "jpg");
        assert_eq!(extension_for_image_mime("image/webp"), "webp");
        assert_eq!(extension_for_image_mime("image/png"), "png");
        assert_eq!(extension_for_image_mime("application/octet-stream"), "png");
    }
}
