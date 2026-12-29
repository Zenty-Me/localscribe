use std::path::{Path, PathBuf};

use localscribe_agent_ipc::{default_data_root, portable_root, resolve_data_dir_with};

const DEV_RUNTIME_REL: &str = "apps/desktop/src-tauri/resources/native/win-x64";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub models_dir: PathBuf,
    pub runtime_dir: PathBuf,
    pub webview2_dir: PathBuf,
    pub portable: bool,
}

pub fn resolve_paths(
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> AppPaths {
    let default_root = default_data_root();
    let (cli_portable, _) = parse_startup_flags(std::env::args().skip(1));
    resolve_paths_with(
        &default_root,
        resource_dir,
        exe_dir,
        cwd,
        cli_portable,
        env_override,
    )
}

pub fn resolve_paths_with<F>(
    default_root: &Path,
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
    cli_portable: bool,
    env: F,
) -> AppPaths
where
    F: Fn(&str) -> Option<PathBuf>,
{
    let portable_root = portable_root(exe_dir, cli_portable);
    let portable = portable_root.is_some();
    let (data_dir, _) = resolve_data_dir_with(
        default_root,
        exe_dir,
        cwd,
        cli_portable,
        &env,
    );
    let models_dir = env("LOCALSCRIBE_MODELS_DIR")
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| portable_root.as_ref().map(|root| root.join("models")))
        .unwrap_or_else(|| default_root.join("models"));
    let webview2_dir = env("WEBVIEW2_USER_DATA_FOLDER")
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| portable_root.as_ref().map(|root| root.join("webview2")))
        .unwrap_or_else(|| default_root.join("webview2"));
    let runtime_dir = resolve_runtime_dir(
        env("LOCALSCRIBE_RUNTIME_DIR")
            .filter(|p| !p.as_os_str().is_empty())
            .as_deref(),
        resource_dir,
        exe_dir,
        cwd,
    );
    AppPaths {
        data_dir,
        models_dir,
        runtime_dir,
        webview2_dir,
        portable,
    }
}

pub fn parse_startup_flags<I>(args: I) -> (bool, bool)
where
    I: IntoIterator<Item = String>,
{
    let mut portable = false;
    let mut autostart = false;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--probe-model" {
            let _ = iter.next();
            continue;
        }
        if arg == "--portable" {
            portable = true;
        } else if arg == "--autostart" {
            autostart = true;
        }
    }
    (portable, autostart)
}

fn env_override(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn resolve_runtime_dir(
    env_override: Option<&Path>,
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> PathBuf {
    if let Some(dir) = env_override {
        return dir.to_path_buf();
    }
    let resource_native = resource_dir.map(|r| r.join("native").join("win-x64"));
    let exe_native = exe_dir.map(|e| e.join("native").join("win-x64"));

    let mut candidates = Vec::new();
    if let Some(p) = &resource_native {
        candidates.push(p.clone());
    }
    if let Some(p) = &exe_native {
        candidates.push(p.clone());
    }
    if let Some(c) = cwd {
        candidates.push(c.join(DEV_RUNTIME_REL));
    }
    if let Some(e) = exe_dir {
        for ancestor in e.ancestors().skip(1).take(6) {
            candidates.push(ancestor.join(DEV_RUNTIME_REL));
        }
    }

    if let Some(found) = candidates.iter().find(|c| runtime_looks_present(c)) {
        return found.clone();
    }
    resource_native
        .or(exe_native)
        .unwrap_or_else(|| PathBuf::from(DEV_RUNTIME_REL))
}

fn runtime_looks_present(dir: &Path) -> bool {
    dir.is_dir()
        && (dir.join("runtime-manifest.json").is_file()
            || dir.join("sherpa-onnx-c-api.dll").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_detected_by_launcher_or_data_dirs_under_app() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("LocalScribe");
        let app_dir = root.join("app");
        std::fs::create_dir_all(&app_dir).expect("app dir");
        assert_eq!(portable_root(Some(&app_dir), false), None);

        std::fs::write(root.join("LocalScribe.vbs"), "launcher").expect("launcher");
        assert_eq!(portable_root(Some(&app_dir), false), Some(root.clone()));

        std::fs::remove_file(root.join("LocalScribe.vbs")).expect("remove launcher");
        std::fs::create_dir_all(root.join("data")).expect("data dir");
        assert_eq!(portable_root(Some(&app_dir), false), None);
        std::fs::create_dir_all(root.join("models")).expect("models dir");
        assert_eq!(portable_root(Some(&app_dir), false), Some(root.clone()));

        let non_app = temp.path().join("bin");
        assert_eq!(portable_root(Some(&non_app), false), None);
        assert_eq!(portable_root(Some(&non_app), true), Some(non_app));
    }

    #[test]
    fn portable_paths_use_root_and_env_overrides_win() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("LocalScribe");
        let app_dir = root.join("app");
        std::fs::create_dir_all(&app_dir).expect("app dir");
        std::fs::create_dir_all(root.join("data")).expect("data dir");
        std::fs::create_dir_all(root.join("models")).expect("models dir");
        let default_root = temp.path().join("default");

        let portable = resolve_paths_with(
            &default_root,
            None,
            Some(&app_dir),
            None,
            false,
            |_| None,
        );
        assert!(portable.portable);
        assert_eq!(portable.data_dir, root.join("data"));
        assert_eq!(portable.models_dir, root.join("models"));
        assert_eq!(portable.webview2_dir, root.join("webview2"));

        let env_data = temp.path().join("env-data");
        let env_models = temp.path().join("env-models");
        let env_webview = temp.path().join("env-webview");
        let overridden = resolve_paths_with(
            &default_root,
            None,
            Some(&app_dir),
            None,
            false,
            |key| match key {
                "LOCALSCRIBE_DATA_DIR" => Some(env_data.clone()),
                "LOCALSCRIBE_MODELS_DIR" => Some(env_models.clone()),
                "WEBVIEW2_USER_DATA_FOLDER" => Some(env_webview.clone()),
                _ => None,
            },
        );
        assert_eq!(overridden.data_dir, env_data);
        assert_eq!(overridden.models_dir, env_models);
        assert_eq!(overridden.webview2_dir, env_webview);
    }

    #[test]
    fn non_portable_paths_use_default_root() {
        let temp = tempfile::tempdir().expect("tempdir");
        let exe_dir = temp.path().join("Program Files").join("LocalScribe");
        let default_root = temp.path().join("LocalAppData").join("LocalScribe");
        let paths = resolve_paths_with(
            &default_root,
            None,
            Some(&exe_dir),
            None,
            false,
            |_| None,
        );
        assert!(!paths.portable);
        assert_eq!(paths.data_dir, default_root.join("data"));
        assert_eq!(paths.models_dir, default_root.join("models"));
        assert_eq!(paths.webview2_dir, default_root.join("webview2"));
    }

    #[test]
    fn startup_flags_skip_probe_model_value() {
        let args = vec![
            "--probe-model".to_string(),
            "--portable".to_string(),
            "--autostart".to_string(),
            "--portable".to_string(),
        ];
        assert_eq!(parse_startup_flags(args), (true, true));

        let args = vec![
            "--probe-model".to_string(),
            "--portable".to_string(),
        ];
        assert_eq!(parse_startup_flags(args), (false, false));
    }
}
