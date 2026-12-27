pub mod ai;
pub mod commands;
pub mod grant;
pub mod media;
pub mod paths;
pub mod probe;
pub mod state;
pub mod video;

use std::path::Component;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tauri::{Manager, WindowEvent};

use crate::state::AppState;

fn serve_local_asset(data_dir: &std::path::Path, req_path: &str) -> tauri::http::Response<Vec<u8>> {
    let rel = req_path.trim_start_matches('/');
    let rel_path = std::path::Path::new(rel);
    let safe = !rel.is_empty()
        && !rel_path.is_absolute()
        && rel_path
            .components()
            .all(|c| matches!(c, Component::Normal(_)));
    if !safe {
        return tauri::http::Response::builder()
            .status(400)
            .body(b"invalid asset path".to_vec())
            .unwrap();
    }
    let full = data_dir.join("assets").join(rel_path);
    match std::fs::read(&full) {
        Ok(bytes) => {
            let mime = match full
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .as_deref()
            {
                Some("jpg") | Some("jpeg") => "image/jpeg",
                Some("png") => "image/png",
                Some("webp") => "image/webp",
                Some("svg") => "image/svg+xml",
                _ => "application/octet-stream",
            };
            tauri::http::Response::builder()
                .status(200)
                .header("Content-Type", mime)
                .header("Cache-Control", "public, max-age=3600")
                .body(bytes)
                .unwrap()
        }
        Err(_) => tauri::http::Response::builder()
            .status(404)
            .body(b"asset not found".to_vec())
            .unwrap(),
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .register_uri_scheme_protocol("localscribe-asset", |ctx, request| {
            let app = ctx.app_handle();
            let Some(state) = app.try_state::<Arc<AppState>>() else {
                return tauri::http::Response::builder()
                    .status(503)
                    .body(b"app not ready".to_vec())
                    .unwrap();
            };
            let uri = request.uri();
            let host = uri.host().unwrap_or("");
            let path = uri.path();
            let combined =
                if host.is_empty() || host.eq_ignore_ascii_case("localscribe-asset.localhost") {
                    path.to_string()
                } else {
                    format!("{host}{path}")
                };
            serve_local_asset(&state.paths.data_dir, &combined)
        })
        .setup(|app| {
            let resource_dir = app.path().resource_dir().ok();
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()));
            let cwd = std::env::current_dir().ok();
            let app_paths = paths::resolve_paths(
                resource_dir.as_deref(),
                exe_dir.as_deref(),
                cwd.as_deref(),
            );
            let state = AppState::new(app_paths)
                .map_err(|err| -> Box<dyn std::error::Error> { Box::new(err) })?;
            app.manage(state);
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                let Some(state) = window.try_state::<Arc<AppState>>() else {
                    return;
                };
                let state = state.inner().clone();
                if state.allow_close.load(Ordering::SeqCst) {
                    return;
                }
                api.prevent_close();
                state.start_graceful_close(window.clone());
            }
            WindowEvent::Destroyed => {
                let Some(state) = window.try_state::<Arc<AppState>>() else {
                    return;
                };
                state.grants.revoke_window(window.label());
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::get_status,
            commands::list_devices,
            commands::check_runtime,
            commands::subscribe,
            commands::unsubscribe,
            commands::start_session,
            commands::pause_session,
            commands::resume_session,
            commands::stop_session,
            commands::retry_save,
            commands::export_unsaved,
            commands::discard_unsaved,
            commands::ack_render,
            commands::list_sessions,
            commands::rename_session,
            commands::get_snapshot,
            commands::get_changes,
            commands::list_revisions,
            commands::edit_segment,
            commands::select_revision,
            commands::delete_session,
            commands::pick_export_target,
            commands::export_session,
            commands::pick_model_source,
            commands::list_models,
            commands::install_model,
            commands::get_model_job,
            commands::cancel_model_job,
            commands::activate_model,
            commands::get_ai_config,
            commands::save_ai_config,
            commands::test_ai_connection,
            commands::list_notes,
            commands::generate_ai_note,
            commands::cancel_ai_note,
            commands::update_note,
            commands::delete_note,
            commands::export_note,
            commands::detect_video_tools,
            commands::import_video,
            commands::cancel_video_import,
            commands::capture_video_frame,
            commands::generate_note_image,
        ])
        .run(tauri::generate_context!())
        .expect("error while running localscribe desktop");
}
