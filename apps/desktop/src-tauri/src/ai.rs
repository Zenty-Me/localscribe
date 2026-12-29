use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use localscribe_protocol::{
    AiConfig, AiConnectionTestResult, AiNoteStreamEvent, AiNoteTemplate, AiProviderProfile,
    AiProviderProtocol, AppError, AppResult, ErrorCode, NoteActionItem, NoteStructuredMeta,
    NoteTermItem, NoteVisualOptions, SaveNoteRequest, SegmentRow, SessionNoteRow, SessionRow,
    SnapshotQuery, Stage,
};
use localscribe_session::SessionController;
use serde::Deserialize;
use serde_json::{Value, json};

const AI_CONFIG_FILE: &str = "ai_config.json";
const MAX_SINGLE_PASS_CHARS: usize = 36_000;
const CHUNK_TARGET_CHARS: usize = 26_000;

fn ai_err(code: ErrorCode, msg: impl Into<String>) -> AppError {
    AppError::new(code, Stage::Ipc, msg)
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(AI_CONFIG_FILE)
}

pub fn load_config(data_dir: &Path) -> AppResult<AiConfig> {
    let path = config_path(data_dir);
    if !path.is_file() {
        return Ok(AiConfig::default());
    }
    let raw = fs::read_to_string(&path).map_err(|e| {
        ai_err(
            ErrorCode::StorageIoFailed,
            format!("读取 AI 配置失败（{}）：{e}", path.display()),
        )
    })?;
    serde_json::from_str::<AiConfig>(&raw).map_err(|e| {
        ai_err(
            ErrorCode::InvalidArgument,
            format!("解析 AI 配置失败：{e}"),
        )
    })
}

pub fn save_config(data_dir: &Path, config: &AiConfig) -> AppResult<AiConfig> {
    validate_config(config)?;
    fs::create_dir_all(data_dir).map_err(|e| {
        ai_err(
            ErrorCode::StorageIoFailed,
            format!("创建数据目录失败：{e}"),
        )
    })?;
    let path = config_path(data_dir);
    let tmp = data_dir.join(format!(".{AI_CONFIG_FILE}.tmp-{}", uuid::Uuid::new_v4()));
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|e| ai_err(ErrorCode::Internal, format!("序列化 AI 配置失败：{e}")))?;
    let res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path)
    })();
    if let Err(err) = res {
        let _ = fs::remove_file(&tmp);
        return Err(ai_err(
            ErrorCode::StorageIoFailed,
            format!("保存 AI 配置失败：{err}"),
        ));
    }
    Ok(config.clone())
}

pub fn validate_config(config: &AiConfig) -> AppResult<()> {
    for p in &config.profiles {
        validate_profile(p)?;
    }
    if let Some(active) = &config.active_profile_id
        && !active.trim().is_empty()
        && !config.profiles.iter().any(|p| p.id == *active)
    {
        return Err(ai_err(
            ErrorCode::InvalidArgument,
            format!("激活的 AI 配置不存在：{active}"),
        ));
    }
    Ok(())
}

pub fn validate_profile(p: &AiProviderProfile) -> AppResult<()> {
    if p.id.trim().is_empty() || p.name.trim().is_empty() {
        return Err(ai_err(ErrorCode::InvalidArgument, "模型配置名称不能为空"));
    }
    if p.model.trim().is_empty() {
        return Err(ai_err(
            ErrorCode::InvalidArgument,
            format!("配置「{}」未填写模型名称", p.name),
        ));
    }
    validate_base_url(&p.base_url)?;
    Ok(())
}

pub fn validate_base_url(raw: &str) -> AppResult<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ai_err(ErrorCode::InvalidArgument, "API Base URL 不能为空"));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https://") {
        return Ok(());
    }
    if lower.starts_with("http://localhost")
        || lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://[::1]")
    {
        return Ok(());
    }
    Err(ai_err(
        ErrorCode::InvalidArgument,
        "远程接口仅允许 https://，本地模型可使用 http://localhost 或 http://127.0.0.1",
    ))
}

fn build_http_client(timeout_secs: u64) -> AppResult<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| ai_err(ErrorCode::Internal, format!("构建 HTTP 客户端失败：{e}")))
}

pub fn openai_endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

pub fn anthropic_endpoint(base_url: &str) -> String {
    let base = base_url.trim().trim_end_matches('/');
    if base.ends_with("/v1/messages") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/messages")
    } else {
        format!("{base}/v1/messages")
    }
}

pub fn gemini_endpoint(base_url: &str, model: &str, stream: bool) -> String {
    let base = base_url.trim().trim_end_matches('/');
    let model = model.trim().trim_start_matches("models/");
    let suffix = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    if base.ends_with("/v1beta") || base.ends_with("/v1") {
        format!("{base}/models/{model}:{suffix}")
    } else {
        format!("{base}/v1beta/models/{model}:{suffix}")
    }
}

pub fn test_connection(profile: &AiProviderProfile) -> AppResult<AiConnectionTestResult> {
    validate_profile(profile)?;
    let started = Instant::now();
    let cancel = AtomicBool::new(false);
    let mut reply = String::new();
    let mut on_delta = |delta: &str| {
        reply.push_str(delta);
    };
    let _ = call_llm_streaming(
        profile,
        "You are a connectivity test assistant. Reply with 'OK' only.",
        "ping",
        false,
        Some(16),
        &cancel,
        &mut on_delta,
    )?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let preview: String = reply.trim().chars().take(40).collect();
    Ok(AiConnectionTestResult {
        ok: true,
        latency_ms,
        model: profile.model.clone(),
        message: if preview.is_empty() {
            format!("连接成功（{latency_ms} ms）")
        } else {
            format!("连接成功（{latency_ms} ms）· 返回：{preview}")
        },
    })
}

#[allow(clippy::too_many_arguments)]
pub fn generate_session_note(
    controller: &Arc<SessionController>,
    data_dir: &Path,
    job_id: &str,
    session_id: &str,
    profile_id: Option<&str>,
    template: AiNoteTemplate,
    custom_instruction: Option<&str>,
    visuals: &NoteVisualOptions,
    cookies_browser: Option<&str>,
    cancel: &Arc<AtomicBool>,
    emit: &mut dyn FnMut(AiNoteStreamEvent),
) -> AppResult<SessionNoteRow> {
    generate_session_note_with_options(
        controller,
        data_dir,
        job_id,
        session_id,
        profile_id,
        template,
        custom_instruction,
        visuals,
        cookies_browser,
        true,
        cancel,
        emit,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn generate_session_note_with_options(
    controller: &Arc<SessionController>,
    data_dir: &Path,
    job_id: &str,
    session_id: &str,
    profile_id: Option<&str>,
    template: AiNoteTemplate,
    custom_instruction: Option<&str>,
    visuals: &NoteVisualOptions,
    cookies_browser: Option<&str>,
    auto_rename_unnamed: bool,
    cancel: &Arc<AtomicBool>,
    emit: &mut dyn FnMut(AiNoteStreamEvent),
) -> AppResult<SessionNoteRow> {
    let config = load_config(data_dir)?;
    let profile = resolve_profile(&config, profile_id)?;
    validate_profile(&profile)?;

    let (session, segments) = load_full_transcript(controller, session_id)?;
    if segments.is_empty() {
        return Err(ai_err(
            ErrorCode::InvalidState,
            "该会话暂无已确认字幕，无法进行 AI 整理",
        ));
    }

    let has_video_source = session
        .source_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some();
    let has_image_gen = config
        .image_gen
        .as_ref()
        .map(|g| g.enabled)
        .unwrap_or(false);

    emit(AiNoteStreamEvent::Started {
        job_id: job_id.to_string(),
        session_id: session_id.to_string(),
        model: profile.model.clone(),
        template,
    });

    let transcript = format_transcript(&segments);
    let system_prompt = build_system_prompt(template, visuals, has_video_source, has_image_gen);
    let user_prompt = if transcript.chars().count() > MAX_SINGLE_PASS_CHARS {
        let chunks = split_transcript_chunks(&segments, CHUNK_TARGET_CHARS);
        let total = chunks.len();
        let mut partials = Vec::with_capacity(total);
        for (idx, chunk_text) in chunks.into_iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                emit(AiNoteStreamEvent::Cancelled {
                    job_id: job_id.to_string(),
                });
                return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
            }
            emit(AiNoteStreamEvent::Progress {
                job_id: job_id.to_string(),
                message: format!("长文分段提炼中（{}/{total}）…", idx + 1),
            });
            let mut summary_part = String::new();
            let chunk_prompt = format!(
                "以下是长录音的第 {}/{total} 段转写原文。请忠实提炼本段全部重要观点、步骤、结论、术语和待办，并务必保留关键原话的 [mm:ss] 时间戳，不要遗漏技术细节：\n\n{chunk_text}",
                idx + 1
            );
            match call_llm_streaming(
                &profile,
                "你是一位严谨的知识整理专家，负责将长录音分段高保真提炼为带时间戳的中文结构化要点。",
                &chunk_prompt,
                false,
                Some(2048),
                cancel,
                &mut |d| summary_part.push_str(d),
            ) {
                Ok(_) => {}
                Err(e) if e.code == ErrorCode::Cancelled || cancel.load(Ordering::Acquire) => {
                    emit(AiNoteStreamEvent::Cancelled {
                        job_id: job_id.to_string(),
                    });
                    return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
                }
                Err(e) => return Err(e),
            }
            if cancel.load(Ordering::Acquire) {
                emit(AiNoteStreamEvent::Cancelled {
                    job_id: job_id.to_string(),
                });
                return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
            }
            partials.push(format!("### 第 {} 段提炼\n{}", idx + 1, summary_part.trim()));
        }
        if cancel.load(Ordering::Acquire) {
            emit(AiNoteStreamEvent::Cancelled {
                job_id: job_id.to_string(),
            });
            return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
        }
        emit(AiNoteStreamEvent::Progress {
            job_id: job_id.to_string(),
            message: "正在融合全篇并生成结构化 Markdown 笔记…".to_string(),
        });
        build_user_prompt(&session, &partials.join("\n\n"), custom_instruction, true)
    } else {
        build_user_prompt(&session, &transcript, custom_instruction, false)
    };

    if cancel.load(Ordering::Acquire) {
        emit(AiNoteStreamEvent::Cancelled {
            job_id: job_id.to_string(),
        });
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }

    let mut raw_output = String::new();
    let mut visible_emitted = 0usize;
    let call_res = call_llm_streaming(
        &profile,
        &system_prompt,
        &user_prompt,
        true,
        Some(4096),
        cancel,
        &mut |delta| {
            raw_output.push_str(delta);
            // Hide the trailing ```localscribe-meta metadata fence from live UI streaming.
            let safe_end = raw_output
                .find("```localscribe-meta")
                .unwrap_or_else(|| {
                    // Hold back a tiny tail if it might be the start of "```localscribe-meta".
                    const MARKER: &str = "```localscribe-meta";
                    let mut hold = 0usize;
                    for len in 1..MARKER.len() {
                        if raw_output.ends_with(&MARKER[..len]) {
                            hold = len;
                        }
                    }
                    raw_output.len().saturating_sub(hold)
                });
            if safe_end > visible_emitted {
                let slice = &raw_output[visible_emitted..safe_end];
                if !slice.is_empty() {
                    emit(AiNoteStreamEvent::Chunk {
                        job_id: job_id.to_string(),
                        delta: slice.to_string(),
                    });
                }
                visible_emitted = safe_end;
            }
        },
    );

    if cancel.load(Ordering::Acquire) {
        emit(AiNoteStreamEvent::Cancelled {
            job_id: job_id.to_string(),
        });
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }
    let truncated = match call_res {
        Ok(truncated) => truncated,
        Err(e) if e.code == ErrorCode::Cancelled || cancel.load(Ordering::Acquire) => {
            emit(AiNoteStreamEvent::Cancelled {
                job_id: job_id.to_string(),
            });
            return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
        }
        Err(e) => return Err(e),
    };

    let mut parsed = parse_ai_note_output(&raw_output, &session.title);
    if parsed.markdown.trim().is_empty() {
        return Err(ai_err(ErrorCode::Internal, "模型返回内容为空，请重试或更换模型"));
    }

    parsed.markdown = match materialize_visual_markers(
        &parsed.markdown,
        data_dir,
        &session,
        &config,
        visuals,
        cookies_browser,
        job_id,
        cancel,
        emit,
    ) {
        Ok(markdown) => markdown,
        Err(e) if e.code == ErrorCode::Cancelled || cancel.load(Ordering::Acquire) => {
            emit(AiNoteStreamEvent::Cancelled {
                job_id: job_id.to_string(),
            });
            return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
        }
        Err(e) => return Err(e),
    };

    if truncated {
        const TRUNCATION_NOTICE: &str = "> ⚠️ 注意：模型输出达到长度上限，笔记后半部分可能不完整，可尝试重新整理或切换长输出模型。";
        let trimmed = parsed.markdown.trim_end();
        parsed.markdown = if trimmed.is_empty() {
            format!("{TRUNCATION_NOTICE}\n")
        } else {
            format!("{trimmed}\n\n{TRUNCATION_NOTICE}\n")
        };
        emit(AiNoteStreamEvent::Progress {
            job_id: job_id.to_string(),
            message: "⚠️ 模型输出达到长度上限，笔记后半部分可能不完整，可尝试重新整理或切换长输出模型"
                .to_string(),
        });
    }

    if cancel.load(Ordering::Acquire) {
        emit(AiNoteStreamEvent::Cancelled {
            job_id: job_id.to_string(),
        });
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }

    let note = controller.save_note(SaveNoteRequest {
        note_id: format!("note-{}", uuid::Uuid::new_v4()),
        session_id: session_id.to_string(),
        template,
        provider_id: profile.id.clone(),
        model: profile.model.clone(),
        title: parsed.title.clone(),
        summary: parsed.summary.clone(),
        markdown: parsed.markdown.clone(),
        structured: Some(parsed.structured),
        custom_instruction: custom_instruction
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        source_last_seq: session.last_seq,
    })?;

    if auto_rename_unnamed
        && config.auto_rename_unnamed
        && (session.title.trim().is_empty() || session.title.trim() == "未命名会话")
        && !parsed.title.trim().is_empty()
    {
        let _ = controller.rename_session(session_id, parsed.title.clone(), None);
    }

    emit(AiNoteStreamEvent::Completed {
        job_id: job_id.to_string(),
        note: note.clone(),
    });
    Ok(note)
}

fn resolve_profile(config: &AiConfig, profile_id: Option<&str>) -> AppResult<AiProviderProfile> {
    if let Some(id) = profile_id.map(str::trim).filter(|s| !s.is_empty()) {
        return config
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| ai_err(ErrorCode::NotFound, format!("未找到指定的 AI 模型配置：{id}")));
    }
    if let Some(active) = &config.active_profile_id
        && let Some(p) = config.profiles.iter().find(|p| p.id == *active)
    {
        return Ok(p.clone());
    }
    config.profiles.first().cloned().ok_or_else(|| {
        ai_err(
            ErrorCode::InvalidState,
            "尚未配置 AI 模型，请先点击「配置 AI 模型」添加 DeepSeek / OpenAI / Claude / Gemini / Ollama 等任意主流模型",
        )
    })
}

fn load_full_transcript(
    controller: &Arc<SessionController>,
    session_id: &str,
) -> AppResult<(SessionRow, Vec<SegmentRow>)> {
    let mut all_segments = Vec::new();
    let first = controller.get_snapshot(&SnapshotQuery {
        session_id: session_id.to_string(),
        before_cursor: None,
        limit: 500,
        as_of_seq: None,
    })?;
    let session = first.session.clone();
    let as_of = first.last_seq;
    all_segments.extend(first.segments);
    let mut cursor = first.next_cursor;
    while let Some(cur) = cursor {
        let page = controller.get_snapshot(&SnapshotQuery {
            session_id: session_id.to_string(),
            before_cursor: Some(cur),
            limit: 500,
            as_of_seq: Some(as_of),
        })?;
        all_segments.extend(page.segments);
        cursor = page.next_cursor;
    }
    all_segments.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| a.created_seq.cmp(&b.created_seq))
            .then_with(|| a.segment_id.cmp(&b.segment_id))
    });
    Ok((session, all_segments))
}

fn format_mmss(ms: u64) -> String {
    let total_sec = ms / 1000;
    let mins = total_sec / 60;
    let secs = total_sec % 60;
    format!("{mins:02}:{secs:02}")
}

fn format_transcript(segments: &[SegmentRow]) -> String {
    let mut out = String::new();
    for seg in segments {
        let t = seg.text.trim();
        if !t.is_empty() {
            out.push_str(&format!("[{}] {}\n", format_mmss(seg.start_ms), t));
        }
    }
    out
}

fn split_transcript_chunks(segments: &[SegmentRow], max_chars: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_len = 0usize;
    for seg in segments {
        let line = format!("[{}] {}\n", format_mmss(seg.start_ms), seg.text.trim());
        let line_len = line.chars().count();
        if current_len + line_len > max_chars && !current.is_empty() {
            chunks.push(std::mem::take(&mut current));
            current_len = 0;
        }
        current.push_str(&line);
        current_len += line_len;
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

fn build_system_prompt(
    template: AiNoteTemplate,
    visuals: &NoteVisualOptions,
    has_video_source: bool,
    has_image_gen: bool,
) -> String {
    let scene_guide = match template {
        AiNoteTemplate::Auto => {
            "请先自动判断内容属于「技术视频/教程」「会议讨论」「访谈播客」还是「通用分享」，再选择最贴切的结构组织章节。"
        }
        AiNoteTemplate::General => {
            "按「核心摘要 -> 主题分节要点 -> 关键结论与启发」组织成清晰易读的结构化知识笔记。"
        }
        AiNoteTemplate::TechVideo => {
            "按技术学习笔记整理：突出「背景与痛点 -> 核心原理/架构 -> 操作步骤与命令/工具 -> 关键对比与注意事项 -> 实战总结」，修正口语识别中的英文技术专有名词（如 Claude Code / Agent / Docker / Rust / Tauri 等）。"
        }
        AiNoteTemplate::Meeting => {
            "按专业会议纪要整理：突出「会议结论与共识 -> 议题分节讨论 -> 行动项与待办（使用 `- [ ]` 复选框标注） -> 待跟进风险与问题」。"
        }
        AiNoteTemplate::Interview => {
            "按深度访谈/播客精要整理：突出「核心观点速览 -> 按话题拆分的问答/观点脉络 -> 金句摘录（引用块） -> 延伸思考」。"
        }
    };

    let mut visual_rules = String::new();
    if visuals.include_mermaid {
        visual_rules.push_str(
            "- **结构化矢量图（Mermaid）**：当内容涉及架构、工作流、决策分支或知识层级时，在对应章节内插入 1~2 个精炼且语法严格正确的 ```mermaid 代码块（优先使用 `flowchart TD`、`sequenceDiagram` 或 `mindmap`，节点文字含括号/冒号等特殊符号时务必用双引号包裹，例如 `A[\"步骤（说明）\"]`）。\n",
        );
    }
    if visuals.include_keyframes && has_video_source && visuals.max_keyframes > 0 {
        visual_rules.push_str(&format!(
            "- **视频原画关键帧截图**：本内容来自在线视频，请在最需要配图的关键处（如演示画面、PPT、架构板书、命令操作，最多 {} 处）独占一行插入占位标记：`<!-- FRAME: mm:ss | 简短中文画面说明 -->`（时间必须来自原文中真实出现的时间戳，后端会自动截取对应高清画面替换）。\n",
            visuals.max_keyframes
        ));
    }
    if visuals.include_ai_images && has_image_gen && visuals.max_ai_images > 0 {
        visual_rules.push_str(&format!(
            "- **AI 概念配图**：请在最核心的概念/原理章节（最多 {} 处）独占一行插入占位标记：`<!-- IMAGE: clean modern minimalist technical diagram or editorial illustration depicting ... (English visual prompt, clean vector aesthetic, high clarity, minimal text) | 中文图注 -->`（后端会自动调用文生图模型生成配图替换）。\n",
            visuals.max_ai_images
        ));
    }
    let visual_block = if visual_rules.is_empty() {
        String::new()
    } else {
        format!("\n配图与可视化增强：\n{visual_rules}")
    };

    format!(
        "你是 LocalScribe 的专业知识整理助手，擅长把口语语音转写稿整理为一篇高密度、结构化、可直接收入 Obsidian / Notion / 飞书知识库的简体中文 Markdown 笔记。\n\n\
写作规范：\n\
1. {scene_guide}\n\
2. 必须严格忠于原文事实，不凭空编造未提及的数字或结论；对明显由语音识别导致的同音错字或英文术语拼写（如把 Claude 识别成 Cloud / Core，把 Agent 识别成 A卷）可根据上下文合理修正。\n\
3. 去除口水词、重复与卡顿，把零散口语重组为逻辑连贯的标题层级（`#` 标题、`##` 分节、`###` 小节）、无序/有序列表、必要时使用 GFM 表格或引用块（`>`）。\n\
4. 在关键分节或要点末尾保留对应原话的时间戳（格式必须严格为 `[mm:ss]`，例如 `[00:18]`、`[03:42]`），方便用户在软件内点击直跳原话。\n\
5. 若存在明确的行动项/待办，使用 `- [ ] 待办内容 [mm:ss]`。\n\
{visual_block}\
6. 在整篇 Markdown 笔记的**最末尾**，追加一个紧凑的元数据围栏块用于驱动软件的智能 UI 卡片（字段务必简明准确，不要重复长文）：\n\
```localscribe-meta\n\
{{\n\
  \"title\": \"精炼的笔记标题（不超过28字）\",\n\
  \"scene\": \"技术分享 / 会议纪要 / 访谈精要 / 通用笔记\",\n\
  \"summary\": \"2到3句话的核心 TL;DR 摘要\",\n\
  \"tags\": [\"标签1\", \"标签2\", \"标签3\"],\n\
  \"highlights\": [\"核心收获1\", \"核心收获2\", \"核心收获3\"],\n\
  \"action_items\": [{{\"text\": \"行动项\", \"owner\": null, \"done\": false, \"timestamp_ms\": 18000}}],\n\
  \"terms\": [{{\"term\": \"关键术语\", \"definition\": \"一句话解释\"}}]\n\
}}\n\
```\n\
注意：正文直接从 `# 标题` 开始输出，不要在正文前加寒暄语，也不要用外层 ```markdown 包裹整篇文章。"
    )
}

fn short_failure_reason(message: &str) -> String {
    let line = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if line.is_empty() {
        return "未知原因".to_string();
    }
    let mut out: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        out.push('…');
    }
    out
}

fn record_visual_failure(count: &mut usize, first: &mut Option<String>, reason: &str) {
    *count += 1;
    if first.is_none() {
        *first = Some(short_failure_reason(reason));
    }
}

#[allow(clippy::too_many_arguments)]
fn materialize_visual_markers(
    markdown: &str,
    data_dir: &Path,
    session: &SessionRow,
    config: &AiConfig,
    visuals: &NoteVisualOptions,
    cookies_browser: Option<&str>,
    job_id: &str,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(AiNoteStreamEvent),
) -> AppResult<String> {
    if cancel.load(Ordering::Acquire) {
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }
    let mut lines: Vec<String> = markdown.lines().map(str::to_string).collect();

    // 1. Collect & extract video keyframes if enabled
    let mut frame_lines: Vec<(usize, u64, String)> = Vec::new();
    let mut image_lines: Vec<(usize, String, String)> = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(inner) = trimmed
            .strip_prefix("<!-- FRAME:")
            .and_then(|s| s.strip_suffix("-->"))
        {
            let mut parts = inner.splitn(2, '|');
            let ts_str = parts.next().unwrap_or("").trim();
            let caption = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("视频关键帧")
                .to_string();
            if let Some(ms) = crate::video::parse_timestamp_token(ts_str) {
                frame_lines.push((idx, ms, caption));
            }
        } else if let Some(inner) = trimmed
            .strip_prefix("<!-- IMAGE:")
            .and_then(|s| s.strip_suffix("-->"))
        {
            let mut parts = inner.splitn(2, '|');
            let prompt = parts.next().unwrap_or("").trim().to_string();
            let caption = parts
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("AI 概念配图")
                .to_string();
            if !prompt.is_empty() {
                image_lines.push((idx, prompt, caption));
            }
        }
    }

    let mut failure_count = 0usize;
    let mut first_failure_reason: Option<String> = None;

    if !frame_lines.is_empty() {
        let max_f = visuals.max_keyframes as usize;
        if !visuals.include_keyframes {
            for (idx, _, _) in &frame_lines {
                lines[*idx].clear();
            }
        } else if let Some(source_url) = session
            .source_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if cancel.load(Ordering::Acquire) {
                return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
            }
            let selected: Vec<(usize, u64, String)> =
                frame_lines.iter().take(max_f).cloned().collect();
            emit(AiNoteStreamEvent::Progress {
                job_id: job_id.to_string(),
                message: format!("正在截取 {} 张视频原画关键帧…", selected.len()),
            });
            let batch_req: Vec<(u64, String)> = selected
                .iter()
                .map(|(_, ms, cap)| (*ms, cap.clone()))
                .collect();
            let extracted_result = crate::video::extract_keyframes_batch(
                data_dir,
                &session.id,
                source_url,
                cookies_browser,
                &batch_req,
                cancel,
            );
            if cancel.load(Ordering::Acquire) {
                return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
            }
            let (extracted, batch_error) = match extracted_result {
                Ok(items) => (items, None),
                Err(e) if e.code == ErrorCode::Cancelled => {
                    return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
                }
                Err(e) => (Vec::new(), Some(short_failure_reason(&e.message))),
            };

            for (idx, ms, caption) in &frame_lines {
                if let Some((_, asset)) = extracted.iter().find(|(ems, _)| *ems == *ms) {
                    lines[*idx] = format!(
                        "![{} [{}]]({})",
                        caption,
                        format_mmss(*ms),
                        asset.asset_url
                    );
                } else {
                    let reason = batch_error
                        .as_deref()
                        .unwrap_or("未截取到该时间点画面");
                    lines[*idx] = format!(
                        "> ⚠️ 视频关键帧截取失败（[{}]）：{}（可点上方「+ 补图」重试）",
                        format_mmss(*ms),
                        reason
                    );
                    record_visual_failure(
                        &mut failure_count,
                        &mut first_failure_reason,
                        reason,
                    );
                }
            }
        } else {
            for (idx, ms, _) in &frame_lines {
                let reason = "会话缺少视频源链接";
                lines[*idx] = format!(
                    "> ⚠️ 视频关键帧截取失败（[{}]）：{}（可点上方「+ 补图」重试）",
                    format_mmss(*ms),
                    reason
                );
                record_visual_failure(&mut failure_count, &mut first_failure_reason, reason);
            }
        }
    }

    if !image_lines.is_empty() {
        let max_i = visuals.max_ai_images as usize;
        if visuals.include_ai_images
            && let Some(img_cfg) = config.image_gen.as_ref().filter(|g| g.enabled)
        {
            let total = image_lines.len().min(max_i);
            for (rank, (idx, prompt, caption)) in image_lines.iter().enumerate() {
                if rank >= max_i {
                    lines[*idx].clear();
                    continue;
                }
                if cancel.load(Ordering::Acquire) {
                    return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
                }
                emit(AiNoteStreamEvent::Progress {
                    job_id: job_id.to_string(),
                    message: format!("正在生成 AI 概念配图（{}/{total}）…", rank + 1),
                });
                let result = crate::media::generate_image_asset(
                    img_cfg,
                    data_dir,
                    &session.id,
                    prompt,
                    caption,
                    cancel,
                );
                if cancel.load(Ordering::Acquire) {
                    return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
                }
                match result {
                    Ok(asset) => {
                        lines[*idx] = format!("![{}]({})", asset.caption, asset.asset_url);
                    }
                    Err(e) if e.code == ErrorCode::Cancelled => {
                        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
                    }
                    Err(e) => {
                        let reason = short_failure_reason(&e.message);
                        lines[*idx] = format!(
                            "> ⚠️ AI 配图生成失败：{}（可点上方「+ 补图」重试）",
                            reason
                        );
                        record_visual_failure(
                            &mut failure_count,
                            &mut first_failure_reason,
                            &reason,
                        );
                    }
                }
            }
        } else {
            for (idx, _, _) in &image_lines {
                lines[*idx].clear();
            }
        }
    }

    if failure_count > 0 {
        let reason = first_failure_reason.unwrap_or_else(|| "未知原因".to_string());
        emit(AiNoteStreamEvent::Progress {
            job_id: job_id.to_string(),
            message: format!("⚠️ 视觉素材生成有 {failure_count} 项失败，首个原因：{reason}"),
        });
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }
    Ok(lines.join("\n"))
}

fn build_user_prompt(
    session: &SessionRow,
    transcript: &str,
    custom_instruction: Option<&str>,
    is_merged_chunks: bool,
) -> String {
    let mut prompt = String::new();
    prompt.push_str(&format!("会话原名：{}\n", session.title));
    if let Some(extra) = custom_instruction.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str(&format!("用户补充要求：{extra}\n"));
    }
    prompt.push('\n');
    if is_merged_chunks {
        prompt.push_str("以下是长录音各分段提炼结果，请整合为一篇完整连贯的结构化 Markdown 笔记：\n\n");
    } else {
        prompt.push_str("以下是带时间戳的语音转写原文，请整理为结构化 Markdown 笔记：\n\n");
    }
    prompt.push_str(transcript);
    prompt
}

fn call_llm_streaming(
    profile: &AiProviderProfile,
    system: &str,
    user: &str,
    stream: bool,
    max_tokens: Option<u32>,
    cancel: &AtomicBool,
    on_delta: &mut dyn FnMut(&str),
) -> AppResult<bool> {
    if cancel.load(Ordering::Acquire) {
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }
    let client = build_http_client(180)?;
    let temp = profile.temperature.clamp(0.0, 2.0);
    let api_key = profile.api_key.trim();

    let response = match profile.protocol {
        AiProviderProtocol::OpenaiCompatible => {
            let url = openai_endpoint(&profile.base_url);
            let mut body = json!({
                "model": profile.model.trim(),
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user }
                ],
                "temperature": temp,
                "stream": stream,
            });
            if let Some(mt) = max_tokens {
                body["max_tokens"] = json!(mt);
            }
            let mut req = client
                .post(&url)
                .header("Content-Type", "application/json");
            if !api_key.is_empty() {
                req = req.header("Authorization", format!("Bearer {api_key}"));
            }
            req.body(body.to_string()).send()
        }
        AiProviderProtocol::Anthropic => {
            let url = anthropic_endpoint(&profile.base_url);
            let body = json!({
                "model": profile.model.trim(),
                "system": system,
                "messages": [{ "role": "user", "content": user }],
                "max_tokens": max_tokens.unwrap_or(4096),
                "temperature": temp.min(1.0),
                "stream": stream,
            });
            let mut req = client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("anthropic-version", "2023-06-01");
            if !api_key.is_empty() {
                req = req.header("x-api-key", api_key);
            }
            req.body(body.to_string()).send()
        }
        AiProviderProtocol::Gemini => {
            let url = gemini_endpoint(&profile.base_url, &profile.model, stream);
            let mut gen_cfg = json!({ "temperature": temp });
            if let Some(mt) = max_tokens {
                gen_cfg["maxOutputTokens"] = json!(mt);
            }
            let body = json!({
                "systemInstruction": { "parts": [{ "text": system }] },
                "contents": [{ "role": "user", "parts": [{ "text": user }] }],
                "generationConfig": gen_cfg,
            });
            let mut req = client
                .post(&url)
                .header("Content-Type", "application/json");
            if !api_key.is_empty() {
                req = req.header("x-goog-api-key", api_key);
            }
            req.body(body.to_string()).send()
        }
    }
    .map_err(|e| {
        let mut err = ai_err(
            ErrorCode::Internal,
            format!("请求 AI 接口失败（{}）：{}", profile.name, e.without_url()),
        );
        err.retryable = true;
        err
    })?;
    if cancel.load(Ordering::Acquire) {
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }

    let status = response.status();
    if !status.is_success() {
        let body_text = response.text().unwrap_or_default();
        let snippet: String = body_text.trim().chars().take(320).collect();
        let hint = match status.as_u16() {
            401 => "API Key 无效或未填写",
            403 => "无权限访问该模型或账号余额不足",
            404 => "接口路径或模型名不存在，请检查 Base URL 与模型 ID",
            429 => "触发限流或额度耗尽，请稍后重试",
            _ => "服务端返回错误",
        };
        let mut err = ai_err(
            ErrorCode::Internal,
            format!("AI 接口 HTTP {}（{hint}）：{snippet}", status.as_u16()),
        );
        err.retryable = matches!(status.as_u16(), 429 | 500 | 502 | 503 | 504);
        return Err(err);
    }

    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();

    if !stream || content_type.contains("application/json") {
        let body_text = response
            .text()
            .map_err(|e| ai_err(ErrorCode::Internal, format!("读取响应失败：{e}")))?;
        if cancel.load(Ordering::Acquire) {
            return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
        }
        let parsed: Option<Value> = serde_json::from_str(&body_text).ok();
        if let Some(val) = parsed.as_ref()
            && let Some(message) = api_error_message(val)
        {
            return Err(ai_err(ErrorCode::Internal, message));
        }
        let truncated = parsed
            .as_ref()
            .is_some_and(|val| response_is_truncated(profile.protocol, val));
        if let Some(text) = parsed
            .as_ref()
            .and_then(|val| extract_non_stream_text_value(profile.protocol, val))
        {
            on_delta(&text);
            return Ok(truncated);
        }
        return Err(ai_err(
            ErrorCode::Internal,
            format!(
                "无法解析模型返回 JSON：{}",
                body_text.chars().take(240).collect::<String>()
            ),
        ));
    }

    let mut reader = BufReader::new(response);
    let mut line = String::new();
    let mut event_name: Option<String> = None;
    let mut truncated = false;
    loop {
        if cancel.load(Ordering::Acquire) {
            return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
        }
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| ai_err(ErrorCode::Internal, format!("读取流式响应中断：{e}")))?;
        if n == 0 {
            if event_name.as_deref() == Some("error") {
                return Err(ai_err(
                    ErrorCode::Internal,
                    "AI 接口返回错误：流式响应返回错误事件",
                ));
            }
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix("event:") {
            event_name = Some(name.trim().to_ascii_lowercase());
            continue;
        }
        let payload = trimmed.strip_prefix("data:").map(str::trim).unwrap_or(trimmed);
        let is_error_event = event_name.as_deref() == Some("error");
        if payload == "[DONE]" {
            if is_error_event {
                return Err(ai_err(
                    ErrorCode::Internal,
                    "AI 接口返回错误：流式响应返回错误事件",
                ));
            }
            break;
        }
        let (delta, event_truncated) = parse_sse_event(profile.protocol, is_error_event, payload)?;
        if event_truncated {
            truncated = true;
        }
        if let Some(delta) = delta
            && !delta.is_empty()
        {
            on_delta(&delta);
        }
        event_name = None;
    }
    if cancel.load(Ordering::Acquire) {
        return Err(ai_err(ErrorCode::Cancelled, "已取消 AI 整理"));
    }
    Ok(truncated)
}

fn api_error_message(val: &Value) -> Option<String> {
    let error = val.get("error").filter(|v| !v.is_null());
    let is_error_type = val
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t.eq_ignore_ascii_case("error"));
    if error.is_none() && !is_error_type {
        return None;
    }
    let raw_msg = error
        .and_then(|e| {
            e.get("message")
                .and_then(Value::as_str)
                .or_else(|| e.as_str())
                .map(str::to_string)
        })
        .or_else(|| {
            val.get("message")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            error
                .map(Value::to_string)
                .unwrap_or_else(|| "未知错误".to_string())
        });
    let code = error
        .and_then(|e| {
            e.get("code")
                .and_then(|c| {
                    c.as_str()
                        .map(str::to_string)
                        .or_else(|| c.as_i64().map(|n| n.to_string()))
                })
                .or_else(|| e.get("type").and_then(Value::as_str).map(str::to_string))
        })
        .filter(|s| !s.is_empty());
    Some(match code {
        Some(code) if code != raw_msg => format!("AI 接口返回错误（{code}）：{raw_msg}"),
        _ => format!("AI 接口返回错误：{raw_msg}"),
    })
}

fn response_is_truncated(protocol: AiProviderProtocol, val: &Value) -> bool {
    match protocol {
        AiProviderProtocol::OpenaiCompatible => {
            val.pointer("/choices/0/finish_reason").and_then(Value::as_str) == Some("length")
        }
        AiProviderProtocol::Anthropic => ["/stop_reason", "/message/stop_reason", "/delta/stop_reason"]
            .iter()
            .any(|path| val.pointer(path).and_then(Value::as_str) == Some("max_tokens")),
        AiProviderProtocol::Gemini => val
            .pointer("/candidates/0/finishReason")
            .and_then(Value::as_str)
            .is_some_and(|reason| reason.eq_ignore_ascii_case("MAX_TOKENS")),
    }
}

fn parse_sse_event(
    protocol: AiProviderProtocol,
    is_error_event: bool,
    payload: &str,
) -> AppResult<(Option<String>, bool)> {
    let parsed: Option<Value> = serde_json::from_str(payload).ok();
    if is_error_event {
        if let Some(message) = parsed.as_ref().and_then(api_error_message) {
            return Err(ai_err(ErrorCode::Internal, message));
        }
        let detail = parsed
            .as_ref()
            .and_then(|val| val.get("message").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| payload.trim());
        let detail = if detail.is_empty() {
            "流式响应返回错误事件".to_string()
        } else {
            detail.chars().take(240).collect()
        };
        return Err(ai_err(
            ErrorCode::Internal,
            format!("AI 接口返回错误：{detail}"),
        ));
    }
    let Some(val) = parsed else {
        return Ok((None, false));
    };
    if let Some(message) = api_error_message(&val) {
        return Err(ai_err(ErrorCode::Internal, message));
    }
    let truncated = response_is_truncated(protocol, &val);
    let delta = extract_sse_delta_value(protocol, &val);
    Ok((delta, truncated))
}

fn extract_sse_delta_value(protocol: AiProviderProtocol, val: &Value) -> Option<String> {
    match protocol {
        AiProviderProtocol::OpenaiCompatible => val
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
            .map(str::to_string),
        AiProviderProtocol::Anthropic => {
            if val.get("type").and_then(|t| t.as_str()) == Some("content_block_delta") {
                val.pointer("/delta/text")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            } else {
                None
            }
        }
        AiProviderProtocol::Gemini => {
            let parts = val
                .pointer("/candidates/0/content/parts")
                .and_then(|p| p.as_array())?;
            let mut acc = String::new();
            for part in parts {
                if let Some(t) = part.get("text").and_then(|s| s.as_str()) {
                    acc.push_str(t);
                }
            }
            (!acc.is_empty()).then_some(acc)
        }
    }
}

pub fn extract_sse_delta(protocol: AiProviderProtocol, payload: &str) -> Option<String> {
    let val: Value = serde_json::from_str(payload).ok()?;
    extract_sse_delta_value(protocol, &val)
}

fn extract_non_stream_text_value(protocol: AiProviderProtocol, val: &Value) -> Option<String> {
    match protocol {
        AiProviderProtocol::OpenaiCompatible => val
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .map(str::to_string),
        AiProviderProtocol::Anthropic => {
            let blocks = val.get("content").and_then(|c| c.as_array())?;
            let mut acc = String::new();
            for b in blocks {
                if let Some(t) = b.get("text").and_then(|s| s.as_str()) {
                    acc.push_str(t);
                }
            }
            (!acc.is_empty()).then_some(acc)
        }
        AiProviderProtocol::Gemini => extract_sse_delta_value(AiProviderProtocol::Gemini, val),
    }
}

#[derive(Debug, Clone)]
pub struct ParsedAiNote {
    pub title: String,
    pub summary: String,
    pub markdown: String,
    pub structured: NoteStructuredMeta,
}

#[derive(Debug, Deserialize)]
struct RawMetaBlock {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    scene: Option<String>,
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    highlights: Vec<String>,
    #[serde(default)]
    action_items: Vec<NoteActionItem>,
    #[serde(default)]
    terms: Vec<NoteTermItem>,
}

pub fn parse_ai_note_output(raw: &str, fallback_title: &str) -> ParsedAiNote {
    let mut markdown = raw.trim().to_string();
    let mut raw_meta: Option<RawMetaBlock> = None;

    if let Some(start) = markdown.find("```localscribe-meta") {
        let after_marker = &markdown[start + "```localscribe-meta".len()..];
        let json_start = after_marker.find('\n').map(|i| i + 1).unwrap_or(0);
        let rest = &after_marker[json_start..];
        if let Some(end_rel) = rest.find("```") {
            let json_str = rest[..end_rel].trim();
            if let Ok(parsed) = serde_json::from_str::<RawMetaBlock>(json_str) {
                raw_meta = Some(parsed);
            }
            let before = markdown[..start].trim_end();
            let after = rest[end_rel + 3..].trim_start();
            markdown = if after.is_empty() {
                before.to_string()
            } else {
                format!("{before}\n\n{after}")
            };
        } else {
            markdown = markdown[..start].trim_end().to_string();
        }
    }

    // Strip accidental outer ```markdown ... ``` fence if a model wrapped the entire response.
    if markdown.starts_with("```markdown\n") && markdown.ends_with("\n```") {
        markdown = markdown["```markdown\n".len()..markdown.len() - 4]
            .trim()
            .to_string();
    }

    let heading_title = markdown
        .lines()
        .find_map(|line| line.trim().strip_prefix("# ").map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let fallback_summary = extract_fallback_summary(&markdown);

    let (title, summary, mut structured) = if let Some(meta) = raw_meta {
        let title = meta
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or(heading_title)
            .unwrap_or_else(|| fallback_title.to_string());
        let summary = meta
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(fallback_summary);
        let structured = NoteStructuredMeta {
            scene: meta.scene.filter(|s| !s.trim().is_empty()),
            tags: meta
                .tags
                .into_iter()
                .map(|s| s.trim().trim_start_matches('#').to_string())
                .filter(|s| !s.is_empty())
                .take(8)
                .collect(),
            highlights: meta
                .highlights
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .take(6)
                .collect(),
            action_items: meta
                .action_items
                .into_iter()
                .filter(|item| !item.text.trim().is_empty())
                .collect(),
            terms: meta
                .terms
                .into_iter()
                .filter(|t| !t.term.trim().is_empty() && !t.definition.trim().is_empty())
                .take(12)
                .collect(),
        };
        (title, summary, structured)
    } else {
        let title = heading_title.unwrap_or_else(|| fallback_title.to_string());
        (title, fallback_summary, NoteStructuredMeta::default())
    };

    if structured.action_items.is_empty() {
        structured.action_items = extract_checkbox_items(&markdown);
    }

    ParsedAiNote {
        title,
        summary,
        markdown,
        structured,
    }
}

fn extract_fallback_summary(markdown: &str) -> String {
    for line in markdown.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("```")
            || trimmed.starts_with('|')
            || trimmed.starts_with("---")
        {
            continue;
        }
        let clean = trimmed
            .trim_start_matches('>')
            .trim_start_matches('-')
            .trim_start_matches('*')
            .trim();
        if !clean.is_empty() {
            return clean.chars().take(180).collect();
        }
    }
    String::new()
}

fn is_cjk_boundary(c: char) -> bool {
    matches!(c, '\u{2E80}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF00}'..='\u{FFEF}')
}

fn join_soft_lines(parts: &[String]) -> String {
    let mut result = String::new();
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some(prev) = result.chars().last() {
            let next = part.chars().next().unwrap_or(' ');
            if !is_cjk_boundary(prev) && !is_cjk_boundary(next) {
                result.push(' ');
            }
        }
        result.push_str(part);
    }
    result
}

fn is_list_item(trimmed: &str) -> bool {
    let mut chars = trimmed.chars();
    match chars.next() {
        Some('-' | '*' | '+') => chars.next().is_some_and(char::is_whitespace),
        Some(c) if c.is_ascii_digit() => {
            let rest = trimmed.trim_start_matches(|c: char| c.is_ascii_digit());
            rest.strip_prefix('.')
                .and_then(|r| r.chars().next())
                .is_some_and(char::is_whitespace)
        }
        _ => false,
    }
}

fn is_markdown_rule(trimmed: &str) -> bool {
    let compact: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    compact.len() >= 3 && matches!(compact.first(), Some('-' | '*' | '_')) && compact.iter().all(|c| *c == compact[0])
}

fn extract_checkbox_items(markdown: &str) -> Vec<NoteActionItem> {
    let lines: Vec<&str> = markdown.lines().collect();
    let mut items = Vec::new();
    let mut in_fence = false;
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.trim().starts_with("```") {
            in_fence = !in_fence;
            i += 1;
            continue;
        }
        if in_fence {
            i += 1;
            continue;
        }
        let trimmed = line.trim_start();
        let (done, rest) = if let Some(r) = trimmed.strip_prefix("- [ ] ") {
            (false, r)
        } else if let Some(r) = trimmed
            .strip_prefix("- [x] ")
            .or_else(|| trimmed.strip_prefix("- [X] "))
        {
            (true, r)
        } else {
            i += 1;
            continue;
        };
        let mut parts = vec![rest.to_string()];
        let mut j = i + 1;
        while j < lines.len() {
            let next = lines[j];
            if next.trim().is_empty() {
                break;
            }
            let next_trimmed = next.trim_start();
            if next_trimmed.starts_with('#')
                || next_trimmed.starts_with("```")
                || next_trimmed.starts_with('>')
                || is_list_item(next_trimmed)
                || is_markdown_rule(next_trimmed)
            {
                break;
            }
            let leading = &next[..next.len() - next_trimmed.len()];
            let indent: usize = leading.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
            if indent < 2 {
                break;
            }
            parts.push(next_trimmed.trim_end().to_string());
            j += 1;
        }
        let merged = join_soft_lines(&parts);
        let (text, timestamp_ms) = split_action_timestamp(&merged);
        if !text.is_empty() {
            items.push(NoteActionItem {
                text,
                owner: None,
                done,
                timestamp_ms,
            });
        }
        i = j;
    }
    items
}

fn parse_action_timestamp(token: &str) -> Option<u64> {
    let parts: Vec<&str> = token.split(':').collect();
    let digits_only = |s: &str, min: usize, max: usize| {
        s.len() >= min && s.len() <= max && s.bytes().all(|b| b.is_ascii_digit())
    };
    let (hours, minutes, seconds) = match parts.as_slice() {
        [m, s] if digits_only(m, 1, 3) && digits_only(s, 2, 2) => {
            (0u64, m.parse::<u64>().ok()?, s.parse::<u64>().ok()?)
        }
        [h, m, s]
            if digits_only(h, 1, 3) && digits_only(m, 2, 2) && digits_only(s, 2, 2) =>
        {
            (
                h.parse::<u64>().ok()?,
                m.parse::<u64>().ok()?,
                s.parse::<u64>().ok()?,
            )
        }
        _ => return None,
    };
    if minutes > 59 || seconds > 59 {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) * 1000)
}

fn split_action_timestamp(text: &str) -> (String, Option<u64>) {
    let mut output = String::with_capacity(text.len());
    let mut first_timestamp: Option<u64> = None;
    let mut search_from = 0;
    while let Some(rel_start) = text[search_from..].find('[') {
        let start = search_from + rel_start;
        let Some(rel_end) = text[start + 1..].find(']') else {
            break;
        };
        let end = start + 1 + rel_end;
        output.push_str(&text[search_from..start]);
        if let Some(ms) = parse_action_timestamp(&text[start + 1..end]) {
            if first_timestamp.is_none() {
                first_timestamp = Some(ms);
            }
        } else {
            output.push_str(&text[start..=end]);
        }
        search_from = end + 1;
    }
    output.push_str(&text[search_from..]);
    let normalized = output.split_whitespace().collect::<Vec<_>>().join(" ");
    (normalized, first_timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_remote_https_and_local_http_urls() {
        assert!(validate_base_url("https://api.deepseek.com/v1").is_ok());
        assert!(validate_base_url("http://localhost:11434/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1:1234/v1").is_ok());
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("").is_err());
    }

    #[test]
    fn normalizes_provider_endpoints() {
        assert_eq!(
            openai_endpoint("https://api.openai.com/v1/"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            anthropic_endpoint("https://api.anthropic.com"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            anthropic_endpoint("https://proxy.example.com/v1"),
            "https://proxy.example.com/v1/messages"
        );
        assert_eq!(
            gemini_endpoint("https://generativelanguage.googleapis.com", "gemini-2.5-flash", true),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn parses_sse_deltas_for_all_three_protocols() {
        assert_eq!(
            extract_sse_delta(
                AiProviderProtocol::OpenaiCompatible,
                r#"{"choices":[{"delta":{"content":"你好"}}]}"#
            )
            .as_deref(),
            Some("你好")
        );
        assert_eq!(
            extract_sse_delta(
                AiProviderProtocol::Anthropic,
                r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"世界"}}"#
            )
            .as_deref(),
            Some("世界")
        );
        assert_eq!(
            extract_sse_delta(
                AiProviderProtocol::Gemini,
                r#"{"candidates":[{"content":{"parts":[{"text":"笔记"}]}}]}"#
            )
            .as_deref(),
            Some("笔记")
        );
    }

    #[test]
    fn detects_explicit_api_errors_in_stream_and_non_stream_payloads() {
        let openai = parse_sse_event(
            AiProviderProtocol::OpenaiCompatible,
            false,
            r#"{"error":{"message":"Invalid API key","code":"invalid_api_key"}}"#,
        )
        .unwrap_err();
        assert!(openai.message.contains("Invalid API key"));
        assert!(openai.message.contains("invalid_api_key"));

        let anthropic = parse_sse_event(
            AiProviderProtocol::Anthropic,
            true,
            r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#,
        )
        .unwrap_err();
        assert!(anthropic.message.contains("Overloaded"));

        let raw_error_event =
            parse_sse_event(AiProviderProtocol::Anthropic, true, "upstream unavailable")
                .unwrap_err();
        assert!(raw_error_event.message.contains("upstream unavailable"));

        let gemini_error = api_error_message(&json!({
            "error": { "code": 429, "message": "Resource exhausted" }
        }))
        .expect("gemini error field should be detected");
        assert!(gemini_error.contains("429"));
        assert!(gemini_error.contains("Resource exhausted"));
    }

    #[test]
    fn detects_truncation_markers_for_all_protocols() {
        let (_, openai_stream_truncated) = parse_sse_event(
            AiProviderProtocol::OpenaiCompatible,
            false,
            r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#,
        )
        .unwrap();
        assert!(openai_stream_truncated);

        let (_, anthropic_stream_truncated) = parse_sse_event(
            AiProviderProtocol::Anthropic,
            false,
            r#"{"type":"message_delta","delta":{"stop_reason":"max_tokens"}}"#,
        )
        .unwrap();
        assert!(anthropic_stream_truncated);

        let (_, gemini_stream_truncated) = parse_sse_event(
            AiProviderProtocol::Gemini,
            false,
            r#"{"candidates":[{"content":{"parts":[{"text":"笔记"}]},"finishReason":"MAX_TOKENS"}]}"#,
        )
        .unwrap();
        assert!(gemini_stream_truncated);

        assert!(response_is_truncated(
            AiProviderProtocol::OpenaiCompatible,
            &json!({"choices":[{"message":{"content":"x"},"finish_reason":"length"}]})
        ));
        assert!(response_is_truncated(
            AiProviderProtocol::Anthropic,
            &json!({"content":[{"type":"text","text":"x"}],"stop_reason":"max_tokens"})
        ));
        assert!(response_is_truncated(
            AiProviderProtocol::Gemini,
            &json!({"candidates":[{"content":{"parts":[{"text":"x"}]},"finishReason":"MAX_TOKENS"}]})
        ));
        assert!(!response_is_truncated(
            AiProviderProtocol::OpenaiCompatible,
            &json!({"choices":[{"message":{"content":"x"},"finish_reason":"stop"}]})
        ));
    }

    #[test]
    fn strips_meta_fence_and_extracts_structured_fields() {
        let raw = r##"# 多 Agent 终端管理工具实战

> 核心介绍了一款同时管理六个 Coding Agent 的终端面板。

## 核心功能 [00:01]
- 实时状态标记 [00:10]
- [ ] 试用远程部署 [01:20]

```localscribe-meta
{
  "title": "多 Agent 终端管理实战",
  "scene": "技术分享",
  "summary": "演示了同时并行调度六个 Coding Agent 的工作流。",
  "tags": ["#Agent", "Claude Code"],
  "highlights": ["单屏总览全部 Agent 状态"],
  "action_items": [{"text": "试用远程部署", "owner": null, "done": false, "timestamp_ms": 80000}],
  "terms": [{"term": "Coding Agent", "definition": "自主编写与调试代码的 AI 智能体"}]
}
```"##;
        let parsed = parse_ai_note_output(raw, "未命名会话");
        assert_eq!(parsed.title, "多 Agent 终端管理实战");
        assert_eq!(parsed.structured.scene.as_deref(), Some("技术分享"));
        assert_eq!(parsed.structured.tags, vec!["Agent", "Claude Code"]);
        assert_eq!(parsed.structured.terms.len(), 1);
        assert!(!parsed.markdown.contains("localscribe-meta"));
        assert!(parsed.markdown.contains("## 核心功能 [00:01]"));
    }

    #[test]
    fn falls_back_cleanly_when_meta_fence_is_missing() {
        let raw = "# 会议纪要\n\n本次会议敲定了下周发布节奏。\n\n- [ ] 完成回归测试\n";
        let parsed = parse_ai_note_output(raw, "旧标题");
        assert_eq!(parsed.title, "会议纪要");
        assert_eq!(parsed.summary, "本次会议敲定了下周发布节奏。");
        assert_eq!(parsed.structured.action_items.len(), 1);
        assert_eq!(parsed.structured.action_items[0].text, "完成回归测试");
    }

    #[test]
    fn extracts_strict_timestamps_from_checkbox_items_without_meta_fence() {
        let raw = "# 会议纪要\n\n- [ ] Follow up [00:11]\n- [ ] 签合同 [01:02:03]\n- [ ] 复核 [00:85]\n";
        let parsed = parse_ai_note_output(raw, "旧标题");
        let items = &parsed.structured.action_items;
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].text, "Follow up");
        assert_eq!(items[0].timestamp_ms, Some(11_000));
        assert_eq!(items[1].text, "签合同");
        assert_eq!(items[1].timestamp_ms, Some(3_723_000));
        assert_eq!(items[2].text, "复核 [00:85]");
        assert_eq!(items[2].timestamp_ms, None);
    }

    #[test]
    fn extracts_checkbox_timestamps_when_meta_action_items_are_empty() {
        let raw = "# 会议纪要\n\n- [ ] Follow up [00:11]\n- [ ] 复核 [00:85]\n\n```localscribe-meta\n{\n  \"title\": \"会议纪要\",\n  \"action_items\": []\n}\n```\n";
        let parsed = parse_ai_note_output(raw, "旧标题");
        let items = &parsed.structured.action_items;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].text, "Follow up");
        assert_eq!(items[0].timestamp_ms, Some(11_000));
        assert_eq!(items[1].text, "复核 [00:85]");
        assert_eq!(items[1].timestamp_ms, None);
    }

    #[test]
    fn removes_all_valid_timestamps_and_keeps_first() {
        let raw = "# 会议纪要\n\n- [ ] 复核合同 [00:11] [00:22]\n";
        let items = extract_checkbox_items(raw);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].text, "复核合同");
        assert_eq!(items[0].timestamp_ms, Some(11_000));
    }

    #[test]
    fn merges_indented_continuation_into_checkbox_item() {
        let raw = "# 会议纪要\n\n- [ ] 复核合同 [00:11]\n  补齐附件\n";
        let items = extract_checkbox_items(raw);
        assert_eq!(items.len(), 1);
        assert!(items[0].text.contains("复核合同"));
        assert!(items[0].text.contains("补齐附件"));
        assert!(!items[0].text.contains("[00:11]"));
        assert_eq!(items[0].timestamp_ms, Some(11_000));
    }
}
