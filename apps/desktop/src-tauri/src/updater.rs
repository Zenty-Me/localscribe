use std::sync::Arc;
use std::time::Duration;

use localscribe_protocol::{AppError, AppResult, ErrorCode, Stage};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::state::AppState;

const UPDATE_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct UpdateInfo {
    pub current_version: String,
    pub version: String,
    pub body: Option<String>,
    pub date: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case", rename_all_fields = "snake_case")]
pub enum UpdateProgress {
    Started { content_length: Option<u64> },
    Progress {
        downloaded: u64,
        content_length: Option<u64>,
    },
    Finished,
    Installing,
}

fn update_error(action: &str, err: impl std::fmt::Display) -> AppError {
    AppError::new(
        ErrorCode::Internal,
        Stage::Bootstrap,
        format!("{action}：{err}"),
    )
}

async fn checked_update(app: &AppHandle) -> AppResult<Option<Update>> {
    let updater = app
        .updater_builder()
        .timeout(UPDATE_TIMEOUT)
        .build()
        .map_err(|err| update_error("无法初始化更新器", err))?;
    updater
        .check()
        .await
        .map_err(|err| update_error("检查更新失败", err))
}

#[tauri::command]
pub async fn check_update(app: AppHandle) -> AppResult<Option<UpdateInfo>> {
    let Some(update) = checked_update(&app).await? else {
        return Ok(None);
    };
    Ok(Some(UpdateInfo {
        current_version: update.current_version.clone(),
        version: update.version.clone(),
        body: update.body.clone(),
        date: update.date.map(|date| date.to_string()),
    }))
}

#[tauri::command]
pub async fn download_and_install_update(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    on_progress: Channel<UpdateProgress>,
) -> AppResult<()> {
    let state = state.inner().clone();
    state.begin_update_operation()?;
    let result = run_download_and_install(app, state.clone(), on_progress).await;
    state.finish_update_operation();
    result
}

async fn run_download_and_install(
    app: AppHandle,
    state: Arc<AppState>,
    on_progress: Channel<UpdateProgress>,
) -> AppResult<()> {
    let Some(update) = checked_update(&app).await? else {
        return Err(AppError::new(
            ErrorCode::InvalidState,
            Stage::Bootstrap,
            "当前已是最新版本",
        ));
    };

    let mut downloaded = 0u64;
    let mut content_length: Option<u64> = None;
    let mut started = false;
    let bytes = update
        .download(
            |chunk_length, length| {
                content_length = length.or(content_length);
                downloaded = downloaded.saturating_add(chunk_length as u64);
                if !started {
                    started = true;
                    let _ = on_progress.send(UpdateProgress::Started { content_length });
                }
                let _ =
                    on_progress.send(UpdateProgress::Progress { downloaded, content_length });
            },
            || {},
        )
        .await
        .map_err(|err| update_error("下载更新失败", err))?;
    let _ = on_progress.send(UpdateProgress::Progress {
        downloaded: bytes.len() as u64,
        content_length: content_length.or(Some(bytes.len() as u64)),
    });
    let _ = on_progress.send(UpdateProgress::Finished);

    state.prepare_for_update()?;
    let _ = on_progress.send(UpdateProgress::Installing);
    let install_result =
        tauri::async_runtime::spawn_blocking(move || update.install(&bytes)).await;
    match install_result {
        Ok(Ok(())) => {
            state.cancel_update_exit();
            Ok(())
        }
        Ok(Err(err)) => {
            state.cancel_update_exit();
            Err(update_error("启动安装程序失败", err))
        }
        Err(err) => {
            state.cancel_update_exit();
            Err(update_error("启动安装程序失败", err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::UpdateProgress;

    #[test]
    fn progress_events_serialize_with_event_tag() {
        let started = serde_json::to_value(UpdateProgress::Started {
            content_length: Some(100),
        })
        .unwrap();
        assert_eq!(
            started,
            serde_json::json!({ "event": "started", "content_length": 100 })
        );
        let progress = serde_json::to_value(UpdateProgress::Progress {
            downloaded: 20,
            content_length: Some(100),
        })
        .unwrap();
        assert_eq!(
            progress,
            serde_json::json!({
                "event": "progress",
                "downloaded": 20,
                "content_length": 100
            })
        );
        assert_eq!(
            serde_json::to_value(UpdateProgress::Installing).unwrap(),
            serde_json::json!({ "event": "installing" })
        );
    }
}
