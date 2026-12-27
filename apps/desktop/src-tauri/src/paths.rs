use std::path::{Path, PathBuf};

const DEV_RUNTIME_REL: &str = "apps/desktop/src-tauri/resources/native/win-x64";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub models_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

pub fn resolve_paths(
    resource_dir: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> AppPaths {
    let base = directories::BaseDirs::new()
        .map(|b| b.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let root = base.join("LocalScribe");
    let data_dir = env_override("LOCALSCRIBE_DATA_DIR").unwrap_or_else(|| root.join("data"));
    let models_dir = env_override("LOCALSCRIBE_MODELS_DIR").unwrap_or_else(|| root.join("models"));
    let runtime_dir = resolve_runtime_dir(
        env_override("LOCALSCRIBE_RUNTIME_DIR").as_deref(),
        resource_dir,
        exe_dir,
        cwd,
    );
    AppPaths {
        data_dir,
        models_dir,
        runtime_dir,
    }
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
