use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::platform_utils::{expand_tilde, IS_WINDOWS};

static PROJECT_ROOT_CACHE: OnceLock<PathBuf> = OnceLock::new();

/// Resolve the project root directory:
/// 1. `LAZERIQ_PROJECT_ROOT` or `OSU_COACH_PROJECT_ROOT` if set
/// 2. Current working directory if it looks like the repo (`Cargo.toml` or `frontend/` + `locales/`)
/// 3. Compile-time `CARGO_MANIFEST_DIR` if it exists on disk (dev / `cargo test`)
/// 4. Executable parent directory
pub fn project_root() -> PathBuf {
    if let Some(env_root) = env::var("LAZERIQ_PROJECT_ROOT")
        .ok()
        .or_else(|| env::var("OSU_COACH_PROJECT_ROOT").ok())
        .filter(|s| !s.trim().is_empty())
    {
        return expand_tilde(env_root.trim());
    }

    PROJECT_ROOT_CACHE
        .get_or_init(|| {
            if let Ok(cwd) = env::current_dir() {
                if cwd.join("Cargo.toml").is_file()
                    || (cwd.join("frontend").is_dir() && cwd.join("locales").is_dir())
                {
                    return cwd;
                }
            }

            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            if manifest_dir.is_dir() {
                return manifest_dir;
            }

            if let Ok(exe) = env::current_exe() {
                if let Some(parent) = exe.parent() {
                    return parent.to_path_buf();
                }
            }

            env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        })
        .clone()
}

pub fn frontend_dir() -> PathBuf {
    project_root().join("frontend")
}

pub fn locales_dir() -> PathBuf {
    project_root().join("locales")
}

pub fn resolve_realm_bridge(root: &Path) -> PathBuf {
    if let Some(env_bin) = env::var("OSU_COACH_REALM_BRIDGE")
        .ok()
        .or_else(|| env::var("LAZERIQ_REALM_BRIDGE").ok())
        .filter(|s| !s.trim().is_empty())
    {
        return expand_tilde(env_bin.trim());
    }

    let exe_name = if IS_WINDOWS {
        "RealmBridge.exe"
    } else {
        "RealmBridge"
    };
    let mut candidates = vec![
        root.join("realm_bridge").join(exe_name),
        root.join("realm_bridge")
            .join("bin")
            .join("Release")
            .join("net10.0")
            .join(exe_name),
        root.join("realm_bridge").join("publish").join(exe_name),
        root.join("bin").join(exe_name),
        root.join("bin").join("realm_bridge").join(exe_name),
    ];
    if let Ok(exe) = env::current_exe() {
        if let Some(parent) = exe.parent() {
            candidates.push(parent.join("realm_bridge").join(exe_name));
            candidates.push(parent.join(exe_name));
        }
    }
    for cand in &candidates {
        if cand.is_file() {
            return cand.clone();
        }
    }
    candidates[1].clone()
}

pub fn default_host() -> String {
    env::var("OSU_COACH_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "127.0.0.1".to_string())
}

pub fn read_app_version(root: &Path) -> String {
    let vf = root.join("VERSION");
    if vf.is_file() {
        if let Ok(raw) = fs::read_to_string(&vf) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    env!("LAZERIQ_BUILD_VERSION").to_string()
}
