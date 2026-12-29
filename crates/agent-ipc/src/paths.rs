use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub fn default_data_root() -> PathBuf {
    directories::BaseDirs::new()
        .map(|b| b.data_local_dir().join("LocalScribe"))
        .unwrap_or_else(|| PathBuf::from(".").join("LocalScribe"))
}

pub fn normalize_data_dir(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let trimmed = raw.trim_end_matches('\\');
    let key = if trimmed.is_empty() { &raw } else { trimmed };
    #[cfg(windows)]
    {
        key.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        key.to_string()
    }
}

pub fn data_dir_hash(data_dir: &Path) -> String {
    let normalized = normalize_data_dir(data_dir);
    let digest = Sha256::digest(normalized.as_bytes());
    hex::encode(&digest[..8])
}

pub fn wake_window_name(data_dir: &Path) -> String {
    format!("LocalScribe.Wake.{}", data_dir_hash(data_dir))
}

pub fn portable_root(exe_dir: Option<&Path>, forced: bool) -> Option<PathBuf> {
    let exe_dir = exe_dir?;
    let in_app_dir = exe_dir
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("app"));
    let root = if in_app_dir {
        exe_dir.parent().unwrap_or(exe_dir)
    } else {
        exe_dir
    };
    if forced {
        return Some(root.to_path_buf());
    }
    if !in_app_dir {
        return None;
    }
    let has_launcher = root.join("LocalScribe.vbs").is_file();
    let has_dirs = root.join("data").is_dir() && root.join("models").is_dir();
    (has_launcher || has_dirs).then(|| root.to_path_buf())
}

pub fn resolve_data_dir_with<F>(
    default_root: &Path,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
    cli_portable: bool,
    env: F,
) -> (PathBuf, bool)
where
    F: Fn(&str) -> Option<PathBuf>,
{
    let portable = portable_root(exe_dir, cli_portable);
    let is_portable = portable.is_some();
    let data_dir = env("LOCALSCRIBE_DATA_DIR")
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| {
            if p.is_relative() {
                cwd.map(|c| c.join(&p)).unwrap_or(p)
            } else {
                p
            }
        })
        .or_else(|| portable.as_ref().map(|root| root.join("data")))
        .unwrap_or_else(|| default_root.join("data"));
    (data_dir, is_portable)
}
