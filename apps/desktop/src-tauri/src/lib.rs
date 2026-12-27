pub mod ai;
pub mod commands;
pub mod grant;
pub mod paths;
pub mod probe;
pub mod state;

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tauri::{Manager, WindowEvent};

use crate::state::AppState;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running localscribe desktop");
}
