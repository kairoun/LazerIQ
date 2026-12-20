use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path};
use std::time::UNIX_EPOCH;

use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "frontend/"]
pub struct EmbeddedFrontend;

#[derive(RustEmbed)]
#[folder = "locales/"]
pub struct EmbeddedLocales;

fn sanitize_rel_path(rel: &str) -> Option<String> {
    let trimmed = rel.trim_start_matches('/').replace('\\', "/");
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(&trimmed);
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => return None,
        }
    }
    Some(trimmed)
}

fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn file_mtime_nanos(path: &Path) -> u128 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Read a frontend asset, preferring `frontend_dir` on disk in dev mode and falling back to embedded assets.
/// Returns `(bytes, mtime_secs)`.
pub fn read_frontend_file(frontend_dir: &Path, rel_path: &str) -> Option<(Vec<u8>, u64)> {
    let clean = sanitize_rel_path(rel_path)?;
    let disk_path = frontend_dir.join(&clean);
    if disk_path.is_file() {
        if let Ok(bytes) = fs::read(&disk_path) {
            let mtime = file_mtime_secs(&disk_path);
            return Some((bytes, mtime));
        }
    }

    let embedded = EmbeddedFrontend::get(&clean)?;
    let mtime = embedded.metadata.last_modified().unwrap_or(0);
    Some((embedded.data.into_owned(), mtime))
}

/// Return mtime/version stamp for a frontend asset (`frontend_dir` on disk first, else embedded metadata).
pub fn frontend_asset_version(frontend_dir: &Path, rel_path: &str) -> u64 {
    let Some(clean) = sanitize_rel_path(rel_path) else {
        return 0;
    };
    let disk_path = frontend_dir.join(&clean);
    if disk_path.is_file() {
        return file_mtime_secs(&disk_path);
    }
    EmbeddedFrontend::get(&clean)
        .and_then(|f| f.metadata.last_modified())
        .unwrap_or(0)
}

/// Read a locale JSON file (`en.json`, `ru.json`), preferring `locales_dir` on disk for live dev reload
/// and falling back to embedded `locales/`.
/// Returns `(json_text_or_none, signature_stamp)`.
pub fn read_locale_text(locales_dir: &Path, filename: &str) -> (Option<String>, u128) {
    let Some(clean) = sanitize_rel_path(filename) else {
        return (None, 0);
    };
    let disk_path = locales_dir.join(&clean);
    if disk_path.is_file() {
        if let Ok(text) = fs::read_to_string(&disk_path) {
            return (Some(text), file_mtime_nanos(&disk_path));
        }
    }

    if let Some(embedded) = EmbeddedLocales::get(&clean) {
        if let Ok(text) = String::from_utf8(embedded.data.into_owned()) {
            let stamp = u128::from(embedded.metadata.last_modified().unwrap_or(1));
            return (Some(text), stamp);
        }
    }

    (None, 0)
}

/// Detect Iris mascot sprite poses (`welcome`, `guide`, `excited`, `focus`) on disk or embedded.
pub fn detect_mascot_assets(frontend_dir: &Path) -> BTreeMap<String, Option<String>> {
    let poses = ["welcome", "guide", "excited", "focus"];
    let exts = ["webp", "png", "jpg", "jpeg"];
    let mascot_dir = frontend_dir.join("assets").join("mascot");
    let mut assets = BTreeMap::new();

    for pose in poses {
        let mut found: Option<String> = None;
        for ext in exts {
            let fname = format!("{pose}.{ext}");
            let cand = mascot_dir.join(&fname);
            if cand.is_file() {
                if let Ok(meta) = fs::metadata(&cand) {
                    if meta.len() > 100 {
                        let ver = file_mtime_secs(&cand);
                        found = Some(format!("/static/assets/mascot/{fname}?v={ver}"));
                        break;
                    }
                }
            }
            let rel = format!("assets/mascot/{fname}");
            if let Some(emb) = EmbeddedFrontend::get(&rel) {
                if emb.data.len() > 100 {
                    let ver = emb.metadata.last_modified().unwrap_or(0);
                    found = Some(format!("/static/assets/mascot/{fname}?v={ver}"));
                    break;
                }
            }
        }
        assets.insert(pose.to_string(), found);
    }

    assets
}
