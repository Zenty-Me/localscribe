use std::{
    fs::OpenOptions,
    io::Write as _,
    path::Path,
};

use localscribe_protocol::{
    AppError, AppResult, ErrorCode, ExportFormat, GapEvent, RevisionRow, SegmentRow, SessionRow,
    Stage, TimelineEntry,
};
use serde::Serialize;
use serde_json::{Value, json};

fn export_err(message: impl Into<String>) -> AppError {
    AppError::new(ErrorCode::ExportFailed, Stage::Export, message)
}

fn export_target_exists(path: &Path) -> AppError {
    AppError::new(
        ErrorCode::ExportTargetExists,
        Stage::Export,
        format!("export target already exists: {}", path.display()),
    )
}

fn snake<T: Serialize>(value: &T) -> AppResult<String> {
    match serde_json::to_value(value)
        .map_err(|e| export_err(format!("serialize enum value: {e}")))?
    {
        Value::String(s) => Ok(s),
        _ => Err(export_err("enum value did not serialize to a string")),
    }
}

fn clock_mmss(ms: u64) -> String {
    let total_secs = ms / 1000;
    let minutes = total_secs / 60;
    let secs = total_secs % 60;
    format!("{minutes:02}:{secs:02}")
}

fn srt_time(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms % 3_600_000) / 60_000;
    let secs = (ms % 60_000) / 1000;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{secs:02},{millis:03}")
}

pub(crate) fn render(
    format: ExportFormat,
    session: &SessionRow,
    last_seq: u64,
    segments: &[(SegmentRow, Vec<RevisionRow>)],
    timeline: &[TimelineEntry],
    gaps: &[GapEvent],
) -> AppResult<Vec<u8>> {
    let text = match format {
        ExportFormat::Markdown => render_markdown(session, last_seq, segments, gaps)?,
        ExportFormat::Txt => render_txt(segments),
        ExportFormat::Json => render_json(session, last_seq, segments, timeline, gaps)?,
        ExportFormat::Srt => render_srt(segments),
    };
    Ok(text.into_bytes())
}

fn render_markdown(
    session: &SessionRow,
    last_seq: u64,
    segments: &[(SegmentRow, Vec<RevisionRow>)],
    gaps: &[GapEvent],
) -> AppResult<String> {
    let status = snake(&session.status)?;
    let precision = snake(&session.precision)?;
    let backend = snake(&session.backend)?;

    let mut out = String::new();
    out.push_str(&format!("# {}\n\n", session.title));
    out.push_str(&format!("- 会话 ID：{}\n", session.id));
    out.push_str(&format!("- 开始时间：{}\n", session.started_utc));
    if let Some(ended) = &session.ended_utc {
        out.push_str(&format!("- 结束时间：{ended}\n"));
    }
    out.push_str(&format!("- 状态：{status}\n"));
    out.push_str(&format!(
        "- 模型：{} {}（{precision} / {backend}）\n",
        session.model_id, session.model_version
    ));
    out.push_str(&format!("- 时间线高水位：{last_seq}\n\n"));

    if !gaps.is_empty() {
        out.push_str("## 缺口\n\n");
        out.push_str("| 开始 | 结束 | 原因 |\n");
        out.push_str("| --- | --- | --- |\n");
        for gap in gaps {
            out.push_str(&format!(
                "| {} | {} | {} |\n",
                clock_mmss(gap.start_ms),
                clock_mmss(gap.end_ms),
                gap.reason
            ));
        }
        out.push('\n');
    }

    out.push_str("## 正文\n\n");
    for (segment, _) in segments {
        out.push_str(&format!("[{}] {}\n\n", clock_mmss(segment.start_ms), segment.text));
    }
    Ok(out)
}

fn render_txt(segments: &[(SegmentRow, Vec<RevisionRow>)]) -> String {
    let mut out = String::new();
    for (segment, _) in segments {
        out.push_str(&segment.text);
        out.push('\n');
    }
    out
}

fn render_json(
    session: &SessionRow,
    last_seq: u64,
    segments: &[(SegmentRow, Vec<RevisionRow>)],
    timeline: &[TimelineEntry],
    gaps: &[GapEvent],
) -> AppResult<String> {
    let mut segment_values = Vec::with_capacity(segments.len());
    for (segment, revisions) in segments {
        let mut value = serde_json::to_value(segment)
            .map_err(|e| export_err(format!("serialize segment: {e}")))?;
        let revisions = serde_json::to_value(revisions)
            .map_err(|e| export_err(format!("serialize revisions: {e}")))?;
        match &mut value {
            Value::Object(map) => {
                map.insert("revisions".to_string(), revisions);
            }
            _ => return Err(export_err("segment did not serialize to an object")),
        }
        segment_values.push(value);
    }

    let document = json!({
        "schema_version": 1,
        "session": session,
        "last_seq": last_seq.to_string(),
        "segments": segment_values,
        "timeline": timeline,
        "gaps": gaps,
    });
    serde_json::to_string_pretty(&document)
        .map_err(|e| export_err(format!("serialize export json: {e}")))
}

fn render_srt(segments: &[(SegmentRow, Vec<RevisionRow>)]) -> String {
    let mut out = String::new();
    let mut index = 1u32;
    for (segment, _) in segments {
        let text = segment.text.trim();
        if text.is_empty() {
            continue;
        }
        let end_ms = if segment.end_ms > segment.start_ms {
            segment.end_ms
        } else {
            segment.start_ms.saturating_add(1)
        };
        out.push_str(&format!(
            "{index}\n{} --> {}\n{text}\n\n",
            srt_time(segment.start_ms),
            srt_time(end_ms)
        ));
        index += 1;
    }
    out
}

pub(crate) fn write_atomic(
    target: &Path,
    bytes: &[u8],
    overwrite_confirmed: bool,
) -> AppResult<()> {
    if !overwrite_confirmed && target.symlink_metadata().is_ok() {
        return Err(export_target_exists(target));
    }

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp_path = parent.join(format!(".localscribe-export-{}.tmp", uuid::Uuid::new_v4()));

    let result = write_temp_and_move(&temp_path, target, bytes, overwrite_confirmed);
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

fn write_temp_and_move(
    temp_path: &Path,
    target: &Path,
    bytes: &[u8],
    overwrite_confirmed: bool,
) -> AppResult<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp_path)
        .map_err(|e| export_err(format!("create temp file {}: {e}", temp_path.display())))?;
    file.write_all(bytes)
        .map_err(|e| export_err(format!("write temp file {}: {e}", temp_path.display())))?;
    file.flush()
        .map_err(|e| export_err(format!("flush temp file {}: {e}", temp_path.display())))?;
    file.sync_all()
        .map_err(|e| export_err(format!("sync temp file {}: {e}", temp_path.display())))?;
    drop(file);

    if overwrite_confirmed {
        atomic_replace(temp_path, target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                export_target_exists(target)
            } else {
                export_err(format!(
                    "replace export target {}: {e}",
                    target.display()
                ))
            }
        })
    } else {
        exclusive_move(temp_path, target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists || target.symlink_metadata().is_ok() {
                export_target_exists(target)
            } else {
                export_err(format!("move export temp to {}: {e}", target.display()))
            }
        })
    }
}

#[cfg(windows)]
mod win_move {
    #![allow(non_snake_case)]

    use std::{ffi::OsStr, io, os::windows::ffi::OsStrExt, path::Path};

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
    }

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    fn wide(path: &Path) -> Vec<u16> {
        OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    fn call(src: &Path, dst: &Path, flags: u32) -> io::Result<()> {
        let src_wide = wide(src);
        let dst_wide = wide(dst);
        let ok = unsafe { MoveFileExW(src_wide.as_ptr(), dst_wide.as_ptr(), flags) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            // ERROR_FILE_EXISTS (80) / ERROR_ALREADY_EXISTS (183) -> AlreadyExists
            if matches!(err.raw_os_error(), Some(80) | Some(183)) {
                Err(io::Error::new(io::ErrorKind::AlreadyExists, err))
            } else {
                Err(err)
            }
        } else {
            Ok(())
        }
    }

    pub fn atomic_replace(src: &Path, dst: &Path) -> io::Result<()> {
        call(src, dst, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)
    }

    pub fn exclusive_move(src: &Path, dst: &Path) -> io::Result<()> {
        call(src, dst, MOVEFILE_WRITE_THROUGH)
    }
}

#[cfg(not(windows))]
mod unix_move {
    use std::{io, path::Path};

    pub fn atomic_replace(src: &Path, dst: &Path) -> io::Result<()> {
        std::fs::rename(src, dst)
    }

    pub fn exclusive_move(src: &Path, dst: &Path) -> io::Result<()> {
        match std::fs::hard_link(src, dst) {
            Ok(()) => {
                let _ = std::fs::remove_file(src);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(windows)]
use win_move::{atomic_replace, exclusive_move};
#[cfg(not(windows))]
use unix_move::{atomic_replace, exclusive_move};
