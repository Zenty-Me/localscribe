pub mod agent;
pub mod ai;
pub mod autostart;
pub mod commands;
pub mod grant;
pub mod instance;
pub mod media;
pub mod paths;
pub mod probe;
pub mod state;
pub mod updater;
pub mod video;

use std::path::Component;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use localscribe_protocol::{AppError, ErrorCode, Stage};
use tauri::menu::{CheckMenuItem, Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};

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

pub fn open_main(app_handle: AppHandle) {
    open_main_with_event(app_handle, None);
}

pub fn open_main_with_event(
    app_handle: AppHandle,
    notify: Option<(&'static str, serde_json::Value)>,
) {
    let state = app_handle.try_state::<Arc<AppState>>().map(|s| s.inner().clone());
    let dispatch = app_handle.clone();
    let result = dispatch.run_on_main_thread(move || {
        if let Some(state) = &state {
            let _admission = state.admission.lock();
            if state.window_releasing.load(Ordering::SeqCst) {
                state.reopen_after_release.store(true, Ordering::SeqCst);
                if let Some((event, payload)) = notify {
                    if event == "app:exit_failed" {
                        *state.pending_exit_failed.lock() = Some(payload);
                    }
                }
                return;
            }
        }
        if let Some(window) = app_handle.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.show();
            let _ = window.set_focus();
            if let Some((event, payload)) = notify {
                let ready = state
                    .as_ref()
                    .is_some_and(|s| s.frontend_ready.load(Ordering::SeqCst));
                if ready {
                    let _ = window.emit(event, payload);
                } else if event == "app:exit_failed" {
                    if let Some(state) = &state {
                        *state.pending_exit_failed.lock() = Some(payload);
                    }
                }
            }
            return;
        }

        let Some(state) = state else {
            return;
        };
        if let Some((event, payload)) = notify {
            if event == "app:exit_failed" {
                *state.pending_exit_failed.lock() = Some(payload);
            }
        }
        if state.window_creating.swap(true, Ordering::SeqCst) {
            return;
        }

        let handle = app_handle.clone();
        tauri::async_runtime::spawn(async move {
            let Some(config) = handle
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == "main")
                .cloned()
            else {
                state.window_creating.store(false, Ordering::SeqCst);
                state.broadcast_error(AppError::new(
                    ErrorCode::Internal,
                    Stage::Ipc,
                    "未找到主窗口配置，无法打开主窗口",
                ));
                return;
            };
            let builder = match tauri::WebviewWindowBuilder::from_config(&handle, &config) {
                Ok(builder) => builder.data_directory(state.paths.webview2_dir.clone()),
                Err(err) => {
                    state.window_creating.store(false, Ordering::SeqCst);
                    state.broadcast_error(AppError::new(
                        ErrorCode::Internal,
                        Stage::Ipc,
                        format!("无法创建主窗口：{err}"),
                    ));
                    return;
                }
            };
            let result = builder.build();
            state.window_creating.store(false, Ordering::SeqCst);
            match result {
                Ok(window) => {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
                Err(err) => {
                    state.broadcast_error(AppError::new(
                        ErrorCode::Internal,
                        Stage::Ipc,
                        format!("无法打开主窗口：{err}"),
                    ));
                }
            }
        });
    });
    if let Err(err) = result {
        tracing::warn!("failed to schedule main window open: {err}");
    }
}

pub fn request_app_exit(app_handle: AppHandle) {
    let Some(state) = app_handle.try_state::<Arc<AppState>>() else {
        app_handle.exit(0);
        return;
    };
    let state = state.inner().clone();
    if let Some(window) = app_handle.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        if state.frontend_ready.load(Ordering::SeqCst)
            && window
                .emit(
                    "app:close_requested",
                    serde_json::json!({ "source": "gui" }),
                )
                .is_ok()
        {
            return;
        }
    }
    {
        let _admission = state.admission.lock();
        *state.pending_agent_quit_id.lock() = None;
    }
    state.start_graceful_exit(app_handle);
}

fn setup_tray(app: &tauri::App, state: &Arc<AppState>) -> Result<(), Box<dyn std::error::Error>> {
    let checked = autostart::get_autostart(state.paths.portable).unwrap_or_else(|err| {
        eprintln!("failed to read autostart state: {}", err.message);
        false
    });
    let open_item = MenuItem::with_id(app, "open", "打开 LocalScribe", true, None::<&str>)?;
    let autostart_item = CheckMenuItem::with_id(
        app,
        "autostart",
        "开机静默启动",
        true,
        checked,
        None::<&str>,
    )?;
    let quit_item = MenuItem::with_id(app, "quit", "退出", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open_item, &autostart_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("localscribe-tray")
        .menu(&menu)
        .tooltip("LocalScribe")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => open_main(app.clone()),
            "autostart" => {
                let Some(state) = app.try_state::<Arc<AppState>>() else {
                    return;
                };
                let state = state.inner().clone();
                // muda toggles CheckMenuItem state before emitting the menu event.
                let desired = state
                    .tray_autostart
                    .lock()
                    .as_ref()
                    .and_then(|item| item.is_checked().ok())
                    .unwrap_or(false);
                if let Err(err) = commands::apply_autostart(app, &state, desired) {
                    if let Some(item) = state.tray_autostart.lock().as_ref() {
                        let _ = item.set_checked(!desired);
                    }
                    state.broadcast_error(err);
                }
            }
            "quit" => request_app_exit(app.clone()),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => open_main(tray.app_handle().clone()),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    *state.tray_autostart.lock() = Some(autostart_item);
    Ok(())
}

pub fn run() {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()));
    let cwd = std::env::current_dir().ok();
    let (_, start_autostart) = paths::parse_startup_flags(std::env::args().skip(1));
    let early_paths = paths::resolve_paths(None, exe_dir.as_deref(), cwd.as_deref());
    if instance::notify_existing(&early_paths.data_dir, !start_autostart) {
        return;
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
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
            let (_, start_autostart) =
                paths::parse_startup_flags(std::env::args().skip(1));
            let state = match AppState::new(app_paths.clone()) {
                Ok(state) => state,
                Err(err) if err.code == ErrorCode::StorageLocked => {
                    for attempt in 0..3 {
                        if instance::notify_existing(&app_paths.data_dir, !start_autostart) {
                            std::process::exit(0);
                        }
                        if attempt < 2 {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    }
                    return Err(Box::new(err));
                }
                Err(err) => return Err(Box::new(err)),
            };
            app.manage(state.clone());
            if let Err(err) = instance::create_wake_window(app.handle().clone(), &app_paths.data_dir) {
                eprintln!("failed to create wake window: {}", err.message);
            }
            setup_tray(app, &state)?;
            state.set_app_handle(app.handle().clone());
            match localscribe_agent_ipc::start_server(
                &app_paths.data_dir,
                agent::make_handler(app.handle().clone(), state.clone()),
            ) {
                Ok(server) => {
                    *state.agent_server.lock() = Some(server);
                }
                Err(err) => {
                    eprintln!(
                        "agent pipe server failed to start: [{:?}:{:?}] {}",
                        err.stage, err.code, err.message
                    );
                }
            }
            if !start_autostart {
                open_main(app.handle().clone());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let Some(state) = window.try_state::<Arc<AppState>>() else {
                return;
            };
            let state = state.inner().clone();
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let _ = window.hide();
                    if state.frontend_ready.load(Ordering::SeqCst)
                        && !state.closing_in_progress.load(Ordering::SeqCst)
                    {
                        let _ = window.emit("app:prepare_release", ());
                    }
                }
                WindowEvent::Destroyed => {
                    state.frontend_ready.store(false, Ordering::SeqCst);
                    *state.pending_agent_quit_id.lock() = None;
                    let reopen = {
                        let _admission = state.admission.lock();
                        state.window_releasing.store(false, Ordering::SeqCst);
                        state.reopen_after_release.swap(false, Ordering::SeqCst)
                    };
                    state.grants.revoke_window(window.label());
                    state.clear_subscriptions();
                    if reopen {
                        open_main(window.app_handle().clone());
                    }
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_bootstrap,
            commands::release_window,
            commands::confirm_window_close,
            commands::cancel_window_close,
            commands::get_autostart,
            commands::set_autostart,
            commands::get_status,
            commands::get_background_jobs,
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
            updater::check_update,
            updater::download_and_install_update,
        ])
        .build(tauri::generate_context!())
        .expect("error while building localscribe desktop")
        .run(|app_handle, event| {
            if let RunEvent::ExitRequested { api, .. } = event {
                if let Some(state) = app_handle.try_state::<Arc<AppState>>() {
                    if !state.allow_exit.load(Ordering::SeqCst) {
                        api.prevent_exit();
                    }
                }
            }
        });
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
