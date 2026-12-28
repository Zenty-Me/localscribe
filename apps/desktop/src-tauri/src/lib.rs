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

use tauri::{Emitter, Manager, WindowEvent};

use crate::state::AppState;

/// Resolves a `localscribe-asset` request URI into `(session_id, file_name)`.
///
/// Windows WebView2 rewrites `http://localscribe-asset.localhost/...` into
/// `localscribe-asset://localhost/...` before invoking the custom protocol handler.
pub fn resolve_asset_rel_path(uri: &str) -> Option<(String, String)> {
    let (scheme, rest) = uri.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("localscribe-asset")
        && !scheme.eq_ignore_ascii_case("http")
        && !scheme.eq_ignore_ascii_case("https")
    {
        return None;
    }
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    if host.is_empty() {
        return None;
    }
    let host_lower = host.to_ascii_lowercase();
    let (session_raw, file_raw) =
        if host_lower == "localhost" || host_lower == "localscribe-asset.localhost" {
            let trimmed = path.trim_start_matches('/');
            let (session, file) = trimmed.split_once('/')?;
            (session, file)
        } else {
            (host, path.trim_start_matches('/'))
        };
    let session_id = decode_percent_segment(session_raw)?;
    let file_name = decode_percent_segment(file_raw)?;
    if !is_safe_asset_segment(&session_id) || !is_safe_asset_segment(&file_name) {
        return None;
    }
    Some((session_id, file_name))
}

fn decode_percent_segment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn is_safe_asset_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && !segment.contains("..")
        && !segment.contains('/')
        && !segment.contains('\\')
}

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
            let uri = request.uri().to_string();
            let Some((session_id, file_name)) = resolve_asset_rel_path(&uri) else {
                return tauri::http::Response::builder()
                    .status(400)
                    .body(b"invalid asset path".to_vec())
                    .unwrap();
            };
            serve_local_asset(
                &state.paths.data_dir,
                &format!("{session_id}/{file_name}"),
            )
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
                let frontend_ready = state.frontend_ready.load(Ordering::SeqCst);
                let closing = state.closing_in_progress.load(Ordering::SeqCst);
                if frontend_ready && !closing {
                    if window.emit("app:close_requested", ()).is_err() {
                        state.start_graceful_close(window.clone());
                    }
                } else {
                    state.start_graceful_close(window.clone());
                }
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
            commands::confirm_window_close,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_windows_webview2_and_browser_asset_uris() {
        let expected = Some(("vid-1".to_string(), "frame.jpg".to_string()));
        assert_eq!(
            resolve_asset_rel_path("localscribe-asset://localhost/vid-1/frame.jpg"),
            expected
        );
        assert_eq!(
            resolve_asset_rel_path("http://localscribe-asset.localhost/vid-1/frame.jpg"),
            expected
        );
        assert_eq!(
            resolve_asset_rel_path("localscribe-asset://vid-1/frame.jpg"),
            expected
        );
    }

    #[test]
    fn percent_decodes_asset_uri_segments() {
        assert_eq!(
            resolve_asset_rel_path("localscribe-asset://localhost/vid%2D1/frame%20a.jpg"),
            Some(("vid-1".to_string(), "frame a.jpg".to_string()))
        );
    }

    #[test]
    fn rejects_traversal_and_multi_segment_asset_paths() {
        for uri in [
            "localscribe-asset://localhost/vid-1/../secret.png",
            "localscribe-asset://vid-1/..%2Fsecret.png",
            "localscribe-asset://localhost/vid-1/a/b.png",
            "localscribe-asset://localhost/..%5Csecret.png",
            "localscribe-asset://vid-1/",
            "localscribe-asset://localhost/",
            "not-a-uri",
        ] {
            assert_eq!(resolve_asset_rel_path(uri), None, "uri: {uri}");
        }
    }
}
