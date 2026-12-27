use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

use localscribe_asr::NativeRuntime;
use localscribe_protocol::{
    AppError, AppResult, AssetCaptureResult, ErrorCode, ImportedSegmentInput,
    ImportVideoSessionRequest, InferenceBackend, ModelManager, Precision, SessionRow, Stage,
    VadScorer, VideoToolsStatus,
};
use uuid::Uuid;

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

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub fn find_yt_dlp(data_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        data_dir.join("tools").join("yt-dlp.exe"),
        PathBuf::from(r"D:\yt-dlp\yt-dlp.exe"),
    ];
    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }
    find_in_path(&["yt-dlp.exe", "yt-dlp"])
}

pub fn find_ffmpeg(data_dir: &Path) -> Option<PathBuf> {
    let local = data_dir.join("tools").join("ffmpeg.exe");
    if local.is_file() {
        return Some(local);
    }
    if let Some(p) = find_in_path(&["ffmpeg.exe", "ffmpeg"]) {
        return Some(p);
    }
    None
}

pub fn find_magpie(custom_path: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(custom);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(p) = find_in_path(&["magpie.exe", "magpie"]) {
        return Some(p);
    }
    let fallbacks = [
        PathBuf::from(r"D:\magpie\magpie.exe"),
        dirs_local_app_data().join("magpie").join("magpie.exe"),
        dirs_local_app_data()
            .join("Programs")
            .join("magpie")
            .join("magpie.exe"),
    ];
    for p in fallbacks {
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn dirs_local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_default()
}

pub fn detect_tools(data_dir: &Path) -> VideoToolsStatus {
    VideoToolsStatus {
        yt_dlp_path: find_yt_dlp(data_dir).map(|p| p.to_string_lossy().into_owned()),
        ffmpeg_path: find_ffmpeg(data_dir).map(|p| p.to_string_lossy().into_owned()),
        magpie_path: find_magpie(None).map(|p| p.to_string_lossy().into_owned()),
    }
}

pub fn detect_platform(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    if lower.contains("youtube.com") || lower.contains("youtu.be") {
        "youtube".to_string()
    } else if lower.contains("bilibili.com") || lower.contains("b23.tv") {
        "bilibili".to_string()
    } else {
        "video".to_string()
    }
}

pub fn validate_video_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            "请输入 YouTube 或 B 站视频链接",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Err(AppError::new(
            ErrorCode::InvalidArgument,
            Stage::Ipc,
            "视频链接必须以 https:// 或 http:// 开头",
        ));
    }
    Ok(trimmed.to_string())
}

fn apply_cookies_arg(cmd: &mut Command, cookies_browser: Option<&str>) {
    if let Some(browser) = cookies_browser.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = browser.to_ascii_lowercase();
        if matches!(lower.as_str(), "chrome" | "edge" | "firefox" | "brave" | "chromium") {
            cmd.arg("--cookies-from-browser").arg(lower);
        }
    }
}

fn normalize_proxy_server(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.contains('=') {
        trimmed
            .split(';')
            .find_map(|part| {
                let (k, v) = part.split_once('=')?;
                if k.trim().eq_ignore_ascii_case("https") {
                    Some(v.trim())
                } else {
                    None
                }
            })
            .or_else(|| {
                trimmed.split(';').find_map(|part| {
                    let (k, v) = part.split_once('=')?;
                    if k.trim().eq_ignore_ascii_case("http") {
                        Some(v.trim())
                    } else {
                        None
                    }
                })
            })?
    } else {
        trimmed
    };
    if candidate.is_empty() {
        return None;
    }
    if candidate.contains("://") {
        Some(candidate.to_string())
    } else {
        Some(format!("http://{candidate}"))
    }
}

fn detect_system_proxy() -> Option<String> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(val) = std::env::var(key) {
            if let Some(norm) = normalize_proxy_server(&val) {
                return Some(norm);
            }
        }
    }

    #[cfg(windows)]
    {
        let reg_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        let enable_out = hidden_command(Path::new("reg"))
            .args(["query", reg_key, "/v", "ProxyEnable"])
            .output()
            .ok()?;
        if !enable_out.status.success() {
            return None;
        }
        let enable_str = String::from_utf8_lossy(&enable_out.stdout);
        let enabled = enable_str
            .lines()
            .any(|l| l.contains("ProxyEnable") && l.contains("0x1"));
        if !enabled {
            return None;
        }
        let server_out = hidden_command(Path::new("reg"))
            .args(["query", reg_key, "/v", "ProxyServer"])
            .output()
            .ok()?;
        if !server_out.status.success() {
            return None;
        }
        let server_str = String::from_utf8_lossy(&server_out.stdout);
        for line in server_str.lines() {
            if let Some(pos) = line.find("REG_SZ") {
                let raw = line[pos + "REG_SZ".len()..].trim();
                if let Some(norm) = normalize_proxy_server(raw) {
                    return Some(norm);
                }
            }
        }
    }

    None
}

fn apply_proxy_to_yt_dlp(cmd: &mut Command, proxy: Option<&str>) {
    if let Some(p) = proxy {
        cmd.arg("--proxy").arg(p);
    }
}

fn apply_proxy_to_ffmpeg(cmd: &mut Command, proxy: Option<&str>) {
    if let Some(p) = proxy {
        cmd.env("HTTP_PROXY", p).env("HTTPS_PROXY", p);
    }
}

pub struct VideoMetadata {
    pub title: String,
    pub canonical_url: String,
    pub platform: String,
    pub manual_sub_langs: Vec<String>,
    pub auto_sub_langs: Vec<String>,
}

fn extract_lang_keys(v: &serde_json::Value, field: &str) -> Vec<String> {
    v.get(field)
        .and_then(|m| m.as_object())
        .map(|obj| {
            obj.iter()
                .filter(|(k, entries)| {
                    !k.eq_ignore_ascii_case("live_chat")
                        && entries
                            .as_array()
                            .map(|arr| !arr.is_empty())
                            .unwrap_or(false)
                })
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Picks up to 2 best single-language subtitle targets `(is_manual, lang_code)` so `yt-dlp`
/// downloads one exact track at a time instead of triggering YouTube 429 rate-limits on
/// auto-translated tracks like `zh-Hans`.
fn pick_best_subtitle_candidates(
    manual: &[String],
    auto: &[String],
) -> Vec<(bool, String)> {
    const PRIORITY: &[&str] = &[
        "zh-hans",
        "zh-cn",
        "zh",
        "zh-hant",
        "zh-tw",
        "zh-hk",
        "ai-zh",
        "en-orig",
        "en",
        "en-us",
        "en-gb",
    ];

    let rank_of = |lang: &str| -> usize {
        let lower = lang.to_ascii_lowercase();
        if let Some(pos) = PRIORITY.iter().position(|p| *p == lower) {
            return pos;
        }
        if lower.starts_with("zh") && !lower.contains("-en") {
            return PRIORITY.len();
        }
        if lower.starts_with("en") && !lower.contains("-zh") {
            return PRIORITY.len() + 1;
        }
        PRIORITY.len() + 2
    };

    let mut out = Vec::new();

    if !manual.is_empty() {
        let mut sorted: Vec<&String> = manual.iter().collect();
        sorted.sort_by_key(|k| (rank_of(k), k.as_str()));
        out.push((true, sorted[0].clone()));
    }

    if !auto.is_empty() {
        // Prefer native / original auto-captions (skip YouTube translated pairs like "zh-Hans-en" or "en-zh")
        let mut native: Vec<&String> = auto
            .iter()
            .filter(|k| {
                let lower = k.to_ascii_lowercase();
                PRIORITY.iter().any(|p| *p == lower)
            })
            .collect();
        if native.is_empty() {
            native = auto.iter().collect();
        }
        native.sort_by_key(|k| (rank_of(k), k.as_str()));
        let best_auto = native[0].clone();
        if !out.iter().any(|(is_m, l)| !is_m && l == &best_auto) {
            out.push((false, best_auto));
        }
    }

    out
}

fn friendly_yt_dlp_error(stderr: &str) -> String {
    if stderr.contains("Could not copy") && stderr.to_ascii_lowercase().contains("cookie") {
        return "无法读取所选浏览器 Cookie（Windows 下该浏览器正在运行时会锁定 Cookie 文件）。公开视频请将「浏览器 Cookie」改回「不使用（默认）」；如确需登录态，请先完全退出对应浏览器或改用 Firefox。".to_string();
    }
    stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("解析视频失败")
        .to_string()
}

fn fetch_video_metadata(
    yt_dlp: &Path,
    url: &str,
    cookies_browser: Option<&str>,
    proxy: Option<&str>,
) -> AppResult<VideoMetadata> {
    let mut cmd = hidden_command(yt_dlp);
    cmd.args([
        "--dump-single-json",
        "--no-playlist",
        "--no-warnings",
        "--skip-download",
        "--ignore-no-formats-error",
    ]);
    apply_proxy_to_yt_dlp(&mut cmd, proxy);
    apply_cookies_arg(&mut cmd, cookies_browser);
    cmd.arg(url);

    let output = cmd.output().map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("启动 yt-dlp 失败：{e}"),
        )
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = friendly_yt_dlp_error(&stderr);
        return Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("解析视频链接失败：{msg}"),
        ));
    }
    let v: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("解析 yt-dlp 元数据 JSON 失败：{e}"),
        )
    })?;
    let title = v
        .get("title")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("导入视频")
        .to_string();
    let canonical_url = v
        .get("webpage_url")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(url)
        .to_string();
    let platform = detect_platform(&canonical_url);
    let manual_sub_langs = extract_lang_keys(&v, "subtitles");
    let auto_sub_langs = extract_lang_keys(&v, "automatic_captions");
    Ok(VideoMetadata {
        title,
        canonical_url,
        platform,
        manual_sub_langs,
        auto_sub_langs,
    })
}

fn try_download_subtitles(
    yt_dlp: &Path,
    meta: &VideoMetadata,
    cookies_browser: Option<&str>,
    proxy: Option<&str>,
    work_dir: &Path,
) -> Option<Vec<ImportedSegmentInput>> {
    let candidates = pick_best_subtitle_candidates(&meta.manual_sub_langs, &meta.auto_sub_langs);
    if candidates.is_empty() {
        return None;
    }

    for (attempt, (is_manual, lang)) in candidates.into_iter().enumerate() {
        let sub_dir = work_dir.join(format!("sub_{attempt}"));
        let _ = fs::create_dir_all(&sub_dir);
        let out_tmpl = sub_dir.join("sub.%(ext)s");
        let mut cmd = hidden_command(yt_dlp);
        cmd.args([
            "--skip-download",
            "--ignore-no-formats-error",
            "--no-playlist",
            "--no-warnings",
            if is_manual {
                "--write-subs"
            } else {
                "--write-auto-subs"
            },
            "--sub-langs",
            &lang,
            "--sub-format",
            "vtt/srt/best",
            "-o",
        ]);
        cmd.arg(&out_tmpl);
        apply_proxy_to_yt_dlp(&mut cmd, proxy);
        apply_cookies_arg(&mut cmd, cookies_browser);
        cmd.arg(&meta.canonical_url);

        let _ = cmd.output();

        let sub_files: Vec<PathBuf> = fs::read_dir(&sub_dir)
            .ok()
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.extension()
                    .and_then(|e| e.to_str())
                    .map(|ext| matches!(ext.to_ascii_lowercase().as_str(), "vtt" | "srt"))
                    .unwrap_or(false)
            })
            .collect();

        for path in sub_files {
            if let Ok(raw) = fs::read_to_string(&path) {
                let parsed = parse_subtitle_content(&raw);
                if !parsed.is_empty() {
                    return Some(parsed);
                }
            }
        }
    }
    None
}

pub fn parse_timestamp_token(raw: &str) -> Option<u64> {
    let clean = raw.trim().replace(',', ".");
    let mut parts = clean.split(':');
    let a = parts.next()?;
    let b = parts.next()?;
    let c = parts.next();
    let (h, m, s_str) = match c {
        Some(sec) => (a.parse::<u64>().ok()?, b.parse::<u64>().ok()?, sec),
        None => (0, a.parse::<u64>().ok()?, b),
    };
    let mut sec_parts = s_str.split('.');
    let sec = sec_parts.next()?.parse::<u64>().ok()?;
    let ms = match sec_parts.next() {
        Some(frac) => {
            let trimmed: String = frac.chars().take(3).collect();
            let padded = format!("{trimmed:0<3}");
            padded.parse::<u64>().unwrap_or(0)
        }
        None => 0,
    };
    Some(((h * 3600 + m * 60 + sec) * 1000) + ms)
}

fn strip_vtt_markup(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Parses `.vtt` / `.srt` subtitles, deduplicates YouTube rolling lines, and merges short cues
/// into clean ~10–15s reading paragraphs with exact timestamps.
pub fn parse_subtitle_content(raw: &str) -> Vec<ImportedSegmentInput> {
    let mut cues: Vec<(u64, u64, String)> = Vec::new();
    let lines: Vec<&str> = raw.lines().collect();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i].trim();
        if let Some(arrow_pos) = line.find("-->") {
            let left = line[..arrow_pos].trim();
            let right_part = line[arrow_pos + 3..].trim();
            let right = right_part.split_whitespace().next().unwrap_or("");
            if let (Some(start_ms), Some(end_ms)) =
                (parse_timestamp_token(left), parse_timestamp_token(right))
            {
                i += 1;
                let mut text_lines = Vec::new();
                while i < lines.len() && !lines[i].trim().is_empty() {
                    let cleaned = strip_vtt_markup(lines[i]);
                    if !cleaned.is_empty() {
                        text_lines.push(cleaned);
                    }
                    i += 1;
                }
                let text = text_lines.join(" ").trim().to_string();
                if !text.is_empty() {
                    cues.push((start_ms, end_ms.max(start_ms), text));
                }
                continue;
            }
        }
        i += 1;
    }

    // Deduplicate overlapping rolling-caption lines (common in YouTube auto-captions)
    let mut deduped: Vec<(u64, u64, String)> = Vec::new();
    let mut prev_text = String::new();
    for (start_ms, end_ms, text) in cues {
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed == prev_text {
            continue;
        }
        // If this cue starts with the previous cue's full text, keep only the new suffix.
        let novel = if !prev_text.is_empty() && trimmed.starts_with(&prev_text) {
            trimmed[prev_text.len()..].trim().to_string()
        } else {
            trimmed.to_string()
        };
        prev_text = trimmed.to_string();
        if !novel.is_empty() {
            deduped.push((start_ms, end_ms, novel));
        }
    }

    // Merge tiny cues into clean paragraphs (~14s max or ~160 chars or >2.5s pause)
    let mut merged: Vec<ImportedSegmentInput> = Vec::new();
    for (start_ms, end_ms, text) in deduped {
        let should_merge = if let Some(last) = merged.last() {
            let pause_gap = start_ms.saturating_sub(last.end_ms);
            let span = end_ms.saturating_sub(last.start_ms);
            let combined_chars = last.text.chars().count() + text.chars().count();
            pause_gap <= 2500 && span <= 15_000 && combined_chars <= 160
        } else {
            false
        };

        if should_merge {
            if let Some(last) = merged.last_mut() {
                if !last.text.ends_with(|c: char| matches!(c, '。' | '！' | '？' | '.' | '!' | '?'))
                    && last
                        .text
                        .chars()
                        .last()
                        .map(|c| c.is_ascii_alphanumeric())
                        .unwrap_or(false)
                {
                    last.text.push(' ');
                }
                last.text.push_str(&text);
                last.end_ms = last.end_ms.max(end_ms);
            }
        } else {
            merged.push(ImportedSegmentInput {
                start_ms,
                end_ms,
                text,
            });
        }
    }

    merged
}

#[allow(clippy::too_many_arguments)]
fn offline_transcribe_video(
    yt_dlp: &Path,
    ffmpeg: &Path,
    runtime_dir: &Path,
    models: &localscribe_models::ModelService,
    url: &str,
    cookies_browser: Option<&str>,
    proxy: Option<&str>,
    work_dir: &Path,
    cancel: &AtomicBool,
    on_progress: &mut dyn FnMut(&str, &str, Option<u8>),
) -> AppResult<(Vec<ImportedSegmentInput>, String, String, Precision, InferenceBackend)> {
    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::new(ErrorCode::Cancelled, Stage::Ipc, "导入已取消"));
    }

    on_progress("audio", "视频无现成字幕，正在下载音轨…", Some(20));
    let audio_tmpl = work_dir.join("audio.%(ext)s");
    let mut dl = hidden_command(yt_dlp);
    dl.args([
        "-f",
        "bestaudio/best",
        "--no-playlist",
        "--no-warnings",
        "-o",
    ]);
    dl.arg(&audio_tmpl);
    apply_proxy_to_yt_dlp(&mut dl, proxy);
    apply_cookies_arg(&mut dl, cookies_browser);
    dl.arg(url);

    let dl_out = dl.output().map_err(|e| {
        AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("下载视频音轨失败：{e}"),
        )
    })?;
    if !dl_out.status.success() {
        let stderr = String::from_utf8_lossy(&dl_out.stderr);
        return Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!("下载视频音轨失败：{}", stderr.lines().last().unwrap_or("")),
        ));
    }

    let downloaded_audio = fs::read_dir(work_dir)
        .map_err(|e| AppError::new(ErrorCode::StorageIoFailed, Stage::Ipc, e.to_string()))?
        .filter_map(|e| e.ok().map(|x| x.path()))
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.starts_with("audio."))
                .unwrap_or(false)
        })
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                "未找到下载后的音轨文件",
            )
        })?;

    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::new(ErrorCode::Cancelled, Stage::Ipc, "导入已取消"));
    }

    on_progress("transcode", "正在转换为 16kHz 语音流…", Some(32));
    let wav_path = work_dir.join("audio_16k.wav");
    let ff = hidden_command(ffmpeg)
        .args(["-y", "-i"])
        .arg(&downloaded_audio)
        .args(["-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(&wav_path)
        .output()
        .map_err(|e| {
            AppError::new(
                ErrorCode::Internal,
                Stage::Audio,
                format!("启动 ffmpeg 转码失败：{e}"),
            )
        })?;
    if !ff.status.success() {
        return Err(AppError::new(
            ErrorCode::AudioPipelineError,
            Stage::Audio,
            format!(
                "ffmpeg 转码失败：{}",
                String::from_utf8_lossy(&ff.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
            ),
        ));
    }

    // Read 16kHz mono PCM into f32
    let mut reader = hound::WavReader::open(&wav_path).map_err(|e| {
        AppError::new(
            ErrorCode::AudioPipelineError,
            Stage::Audio,
            format!("读取转换后音频失败：{e}"),
        )
    })?;
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.unwrap_or(0) as f32 / 32768.0)
        .collect();
    if samples.is_empty() {
        return Err(AppError::new(
            ErrorCode::AudioPipelineError,
            Stage::Audio,
            "视频音轨为空",
        ));
    }

    let model_set = models.active_model()?.ok_or_else(|| {
        AppError::new(
            ErrorCode::ModelMissing,
            Stage::Models,
            "尚未安装语音识别模型，无法离线转写无字幕视频；请先在「设置 → 语音识别模型」安装模型",
        )
    })?;
    let runtime = NativeRuntime::init_or_get(runtime_dir)?;
    let mut vad = runtime.create_silero_vad(&model_set.vad)?;
    let (mut asr, backend) = runtime.create_asr_engine(&model_set, 4)?;
    asr.warmup()?;

    on_progress(
        "vad",
        &format!("正在使用 {} 切分语音段落…", model_set.id),
        Some(40),
    );

    // Slice speech utterances using Silero VAD (512 samples = 32ms at 16kHz)
    const WIN: usize = 512;
    const SPEECH_THRESH: f32 = 0.42;
    const SILENCE_TAIL_WINDOWS: usize = 16; // ~512ms
    const MAX_SEG_SAMPLES: usize = 16_000 * 18; // 18s max per utterance
    const PRE_ROLL_SAMPLES: usize = 16_000 * 3 / 10; // 300ms

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut in_speech = false;
    let mut seg_start = 0usize;
    let mut silence_count = 0usize;

    let mut pos = 0usize;
    while pos + WIN <= samples.len() {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::Cancelled, Stage::Asr, "导入已取消"));
        }
        let win: &[f32; WIN] = samples[pos..pos + WIN].try_into().expect("512-sample window");
        let prob = vad.score(win).unwrap_or(0.0);
        if !in_speech {
            if prob >= SPEECH_THRESH {
                in_speech = true;
                seg_start = pos.saturating_sub(PRE_ROLL_SAMPLES);
                silence_count = 0;
            }
        } else {
            if prob < SPEECH_THRESH {
                silence_count += 1;
            } else {
                silence_count = 0;
            }
            let seg_len = (pos + WIN).saturating_sub(seg_start);
            if silence_count >= SILENCE_TAIL_WINDOWS || seg_len >= MAX_SEG_SAMPLES {
                ranges.push((seg_start, pos + WIN));
                in_speech = false;
                silence_count = 0;
            }
        }
        pos += WIN;
    }
    if in_speech && samples.len() > seg_start + 1600 {
        ranges.push((seg_start, samples.len()));
    }
    // Fallback: if VAD found nothing (e.g. quiet BGM speech), slice fixed 15s chunks
    if ranges.is_empty() {
        let mut s = 0usize;
        while s < samples.len() {
            let e = (s + 16_000 * 15).min(samples.len());
            if e - s >= 1600 {
                ranges.push((s, e));
            }
            s = e;
        }
    }

    let total = ranges.len().max(1);
    let mut segments = Vec::with_capacity(ranges.len());
    for (idx, (s, e)) in ranges.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return Err(AppError::new(ErrorCode::Cancelled, Stage::Asr, "导入已取消"));
        }
        let pct = 45 + ((idx * 50) / total) as u8;
        on_progress(
            "transcribe",
            &format!(
                "正在离线转写第 {}/{} 段（{}）…",
                idx + 1,
                total,
                if matches!(backend, InferenceBackend::Cuda) {
                    "GPU"
                } else {
                    "CPU"
                }
            ),
            Some(pct.min(95)),
        );
        let slice = &samples[*s..*e];
        asr.begin()?;
        let text = if let Some(res) = asr.finish_with_audio(slice) {
            res?.unwrap_or_default()
        } else {
            let _ = asr.push(slice)?;
            asr.finish()?.unwrap_or_default()
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            segments.push(ImportedSegmentInput {
                start_ms: (*s as u64 * 1000) / 16_000,
                end_ms: (*e as u64 * 1000) / 16_000,
                text: trimmed.to_string(),
            });
        }
    }

    Ok((
        segments,
        model_set.id,
        model_set.version,
        model_set.precision,
        backend,
    ))
}

#[allow(clippy::too_many_arguments)]
pub fn run_video_import(
    data_dir: &Path,
    runtime_dir: &Path,
    models: &localscribe_models::ModelService,
    controller: &localscribe_session::SessionController,
    raw_url: &str,
    cookies_browser: Option<&str>,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(&str, &str, Option<u8>),
) -> AppResult<(SessionRow, bool)> {
    let url = validate_video_url(raw_url)?;
    let yt_dlp = find_yt_dlp(data_dir).ok_or_else(|| {
        AppError::new(
            ErrorCode::NotFound,
            Stage::Ipc,
            "未检测到 yt-dlp，请将 yt-dlp.exe 放入 PATH 或 %LOCALAPPDATA%\\LocalScribe\\tools\\",
        )
    })?;

    let proxy = detect_system_proxy();
    on_progress("metadata", "正在解析视频信息…", Some(5));
    let meta = fetch_video_metadata(&yt_dlp, &url, cookies_browser, proxy.as_deref())?;
    if cancel.load(Ordering::SeqCst) {
        return Err(AppError::new(ErrorCode::Cancelled, Stage::Ipc, "导入已取消"));
    }

    let work_dir = tempfile::tempdir().map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Ipc,
            format!("创建临时目录失败：{e}"),
        )
    })?;

    on_progress("subtitles", &format!("正在提取字幕：{}…", meta.title), Some(15));
    let (segments, model_id, model_version, precision, backend, used_subtitles) =
        if let Some(sub_segments) = try_download_subtitles(
            &yt_dlp,
            &meta,
            cookies_browser,
            proxy.as_deref(),
            work_dir.path(),
        ) {
            (
                sub_segments,
                "video_subtitles".to_string(),
                "yt-dlp".to_string(),
                Precision::Int8,
                InferenceBackend::Cpu,
                true,
            )
        } else {
            let ffmpeg = find_ffmpeg(data_dir).ok_or_else(|| {
                AppError::new(
                    ErrorCode::NotFound,
                    Stage::Ipc,
                    "视频无现成字幕，且未检测到 ffmpeg 无法转码音轨；请安装 ffmpeg 到 PATH",
                )
            })?;
            let (segs, mid, mver, prec, back) = offline_transcribe_video(
                &yt_dlp,
                &ffmpeg,
                runtime_dir,
                models,
                &meta.canonical_url,
                cookies_browser,
                proxy.as_deref(),
                work_dir.path(),
                &cancel,
                &mut on_progress,
            )?;
            (segs, mid, mver, prec, back, false)
        };

    if segments.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidState,
            Stage::Ipc,
            "未能从该视频中提取到任何有效文字内容",
        ));
    }

    on_progress("saving", "正在保存到本地记录库…", Some(97));
    let session_id = format!("vid-{}", Uuid::new_v4());
    let session = controller.import_video_session(ImportVideoSessionRequest {
        session_id,
        title: meta.title,
        source_url: meta.canonical_url,
        source_platform: meta.platform,
        model_id,
        model_version,
        precision,
        backend,
        segments,
    })?;

    Ok((session, used_subtitles))
}

fn resolve_direct_video_stream_url(
    yt_dlp: &Path,
    source_url: &str,
    cookies_browser: Option<&str>,
    proxy: Option<&str>,
) -> AppResult<String> {
    let mut cmd = hidden_command(yt_dlp);
    cmd.args([
        "-g",
        "--no-playlist",
        "--no-warnings",
        "-f",
        "bestvideo[height<=720][ext=mp4]/best[height<=720]/bestvideo[height<=1080]/best",
    ]);
    apply_proxy_to_yt_dlp(&mut cmd, proxy);
    apply_cookies_arg(&mut cmd, cookies_browser);
    cmd.arg(source_url);

    let out = cmd.output().map_err(|e| {
        AppError::new(
            ErrorCode::Internal,
            Stage::Ipc,
            format!("解析视频流地址失败：{e}"),
        )
    })?;
    if !out.status.success() {
        return Err(AppError::new(
            ErrorCode::ModelDownloadFailed,
            Stage::Ipc,
            format!(
                "获取视频直链失败：{}",
                String::from_utf8_lossy(&out.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
            ),
        ));
    }
    let stream_url = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("http://") || l.starts_with("https://"))
        .map(str::to_string)
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::ModelDownloadFailed,
                Stage::Ipc,
                "yt-dlp 未返回可用的视频流地址",
            )
        })?;
    Ok(stream_url)
}

/// Extracts a batch of JPEG keyframes from a remote video URL using fast input-seeking `ffmpeg`.
pub fn extract_keyframes_batch(
    data_dir: &Path,
    session_id: &str,
    source_url: &str,
    cookies_browser: Option<&str>,
    requests: &[(u64, String)],
    cancel: &AtomicBool,
) -> AppResult<Vec<(u64, AssetCaptureResult)>> {
    if requests.is_empty() {
        return Ok(Vec::new());
    }
    let yt_dlp = find_yt_dlp(data_dir).ok_or_else(|| {
        AppError::new(ErrorCode::NotFound, Stage::Ipc, "未检测到 yt-dlp")
    })?;
    let ffmpeg = find_ffmpeg(data_dir).ok_or_else(|| {
        AppError::new(ErrorCode::NotFound, Stage::Ipc, "未检测到 ffmpeg")
    })?;

    let proxy = detect_system_proxy();
    let stream_url =
        resolve_direct_video_stream_url(&yt_dlp, source_url, cookies_browser, proxy.as_deref())?;
    let asset_dir = data_dir.join("assets").join(session_id);
    fs::create_dir_all(&asset_dir).map_err(|e| {
        AppError::new(
            ErrorCode::StorageIoFailed,
            Stage::Storage,
            format!("创建图片资产目录失败：{e}"),
        )
    })?;

    let platform = detect_platform(source_url);
    let headers = if platform == "bilibili" {
        Some("Referer: https://www.bilibili.com/\r\nUser-Agent: Mozilla/5.0\r\n")
    } else {
        Some("User-Agent: Mozilla/5.0\r\n")
    };

    let mut results = Vec::new();
    for (ts_ms, caption) in requests {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let file_name = format!("frame_{ts_ms}.jpg");
        let out_path = asset_dir.join(&file_name);
        if !out_path.is_file() {
            let secs = format!("{:.3}", *ts_ms as f64 / 1000.0);
            let mut cmd = hidden_command(&ffmpeg);
            apply_proxy_to_ffmpeg(&mut cmd, proxy.as_deref());
            cmd.arg("-y");
            if let Some(h) = headers {
                cmd.args(["-headers", h]);
            }
            cmd.args(["-ss", &secs, "-i", &stream_url]);
            cmd.args([
                "-frames:v",
                "1",
                "-q:v",
                "3",
                "-vf",
                "scale='min(1280,iw)':-2",
            ]);
            cmd.arg(&out_path);
            let ok = cmd.output().map(|o| o.status.success()).unwrap_or(false);
            if !ok || !out_path.is_file() {
                continue;
            }
        }
        results.push((
            *ts_ms,
            AssetCaptureResult {
                asset_url: format!("localscribe-asset://{session_id}/{file_name}"),
                local_path: out_path.to_string_lossy().into_owned(),
                caption: caption.clone(),
            },
        ));
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_vtt_and_dedups_youtube_rolling_lines() {
        let vtt = "WEBVTT\n\n\
00:00:01.000 --> 00:00:03.000\n\
<c>大家好</c>\n\n\
00:00:03.000 --> 00:00:06.000\n\
大家好 今天讲 Rust\n\n\
00:00:10.000 --> 00:00:13.500\n\
第二段内容\n";
        let segs = parse_subtitle_content(vtt);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].start_ms, 1000);
        assert_eq!(segs[0].text, "大家好今天讲 Rust");
        assert_eq!(segs[1].start_ms, 10000);
        assert_eq!(segs[1].text, "第二段内容");
    }

    #[test]
    fn parses_srt_and_mm_ss_timestamps() {
        assert_eq!(parse_timestamp_token("00:01:23,450"), Some(83_450));
        assert_eq!(parse_timestamp_token("02:05.500"), Some(125_500));
    }

    #[test]
    fn normalizes_windows_proxy_server_strings() {
        assert_eq!(
            normalize_proxy_server("127.0.0.1:7890").as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            normalize_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891").as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(
            normalize_proxy_server("socks5://127.0.0.1:1080").as_deref(),
            Some("socks5://127.0.0.1:1080")
        );
    }

    #[test]
    fn prefers_single_manual_subtitle_before_auto_captions() {
        let manual = vec!["zh".to_string()];
        let auto = vec!["zh-Hans".to_string(), "zh".to_string(), "en".to_string()];
        let picked = pick_best_subtitle_candidates(&manual, &auto);
        assert_eq!(
            picked,
            vec![(true, "zh".to_string()), (false, "zh-Hans".to_string())]
        );
    }
}
