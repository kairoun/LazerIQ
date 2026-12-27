use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn git_stdout(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn register_git_rerun_watches() {
    let git_dir = git_stdout(&["rev-parse", "--git-dir"])
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".git"));
    let common_dir = git_stdout(&["rev-parse", "--git-common-dir"])
        .map(PathBuf::from)
        .unwrap_or_else(|| git_dir.clone());

    let head = git_dir.join("HEAD");
    if head.exists() {
        println!("cargo:rerun-if-changed={}", head.display());
        if let Ok(head_txt) = fs::read_to_string(&head) {
            if let Some(ref_rel) = head_txt.trim().strip_prefix("ref: ") {
                let ref_path = common_dir.join(ref_rel.trim());
                if ref_path.exists() {
                    println!("cargo:rerun-if-changed={}", ref_path.display());
                }
            }
        }
    }

    let tags_dir = common_dir.join("refs").join("tags");
    if tags_dir.exists() {
        println!("cargo:rerun-if-changed={}", tags_dir.display());
    }
    let packed_refs = common_dir.join("packed-refs");
    if packed_refs.exists() {
        println!("cargo:rerun-if-changed={}", packed_refs.display());
    }
}

fn resolve_build_version() -> String {
    println!("cargo:rerun-if-env-changed=LAZERIQ_BUILD_VERSION");
    register_git_rerun_watches();

    // 1. Explicit release version passed by CI / packaging scripts (e.g. v1.3.0)
    if let Ok(explicit) = env::var("LAZERIQ_BUILD_VERSION") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && trimmed != "dev" {
            return trimmed.to_string();
        }
    }

    // 2. Nearest reachable Git tag on HEAD (e.g. v1.3.0), even on commits ahead of the tag
    if let Some(tag) = git_stdout(&["describe", "--tags", "--abbrev=0"]) {
        return tag;
    }

    // 3. Fallback to Cargo.toml version (prefixed with 'v' to match git tags)
    let pkg = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    if pkg.starts_with('v') {
        pkg
    } else {
        format!("v{pkg}")
    }
}

fn main() {
    let ver = resolve_build_version();
    println!("cargo:rustc-env=LAZERIQ_BUILD_VERSION={ver}");

    #[cfg(target_os = "windows")]
    {
        let ico = std::path::Path::new("packaging/lazeriq.ico");
        if ico.is_file() {
            println!("cargo:rerun-if-changed=packaging/lazeriq.ico");
            let mut res = winresource::WindowsResource::new();
            res.set_icon("packaging/lazeriq.ico");
            res.set("ProductName", "LAZERIQ");
            res.set("FileDescription", "LAZERIQ — osu!lazer Coach & Real-Time Analytics");
            if let Err(err) = res.compile() {
                println!("cargo:warning=Failed to embed Windows icon resource: {err}");
            }
        }
    }
}
