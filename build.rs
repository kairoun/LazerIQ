use std::env;
use std::path::Path;
use std::process::Command;

fn resolve_build_version() -> String {
    println!("cargo:rerun-if-env-changed=LAZERIQ_BUILD_VERSION");
    if Path::new(".git/HEAD").exists() {
        println!("cargo:rerun-if-changed=.git/HEAD");
    }
    if Path::new(".git/refs/tags").exists() {
        println!("cargo:rerun-if-changed=.git/refs/tags");
    }

    // 1. Explicit release version passed by CI / packaging scripts (e.g. v1.2.1)
    if let Ok(explicit) = env::var("LAZERIQ_BUILD_VERSION") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() && trimmed != "dev" {
            return trimmed.to_string();
        }
    }

    // 2. Exact Git tag on HEAD (e.g. when checking out or tagging v1.2.1)
    if let Ok(out) = Command::new("git")
        .args(["describe", "--tags", "--exact-match"])
        .output()
    {
        if out.status.success() {
            let tag = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tag.is_empty() {
                return tag;
            }
        }
    }

    // 3. Canonical version from Cargo.toml (prefixed with 'v' to match git tags)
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
