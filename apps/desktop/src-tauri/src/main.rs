#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if let Some(exit_code) = localscribe_desktop_lib::probe::run_probe_cli_if_requested() {
        std::process::exit(exit_code);
    }
    localscribe_desktop_lib::run();
}
