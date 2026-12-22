use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::io::{self, Cursor};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::i18n;
use crate::platform_utils::{configure_hidden_command, copy_file_share_read};

pub const MAX_OSK_BYTES: usize = 250 * 1024 * 1024;

pub const DEFAULT_COMBO_COLORS: [[u8; 3]; 4] = [
    [232, 102, 160], // osu pink
    [94, 169, 230],  // sky blue
    [130, 196, 76],  // fresh green
    [222, 178, 76],  // warm gold
];

pub const VISUAL_KEYS: &[&str] = &[
    "hitcircle",
    "hitcircleoverlay",
    "sliderstartcircle",
    "sliderstartcircleoverlay",
    "approachcircle",
    "cursor",
    "cursortrail",
    "cursormiddle",
    "sliderb0",
    "sliderfollowcircle",
    "reversearrow",
    "followpoint",
    "lighting",
    "hit100",
    "hit50",
    "hit0",
    "spinner-background",
    "spinner-circle",
    "spinner-approachcircle",
    "spinner-bottom",
    "spinner-top",
    "spinner-middle",
    "spinner-middle2",
];

pub const HITSOUND_KEYS: &[&str] = &[
    "normal-hitnormal",
    "normal-hitwhistle",
    "normal-hitfinish",
    "normal-hitclap",
    "soft-hitnormal",
    "soft-hitwhistle",
    "soft-hitfinish",
    "soft-hitclap",
    "drum-hitnormal",
    "combobreak",
];

#[derive(Debug, Clone)]
pub struct SkinContext {
    pub custom_skins_dir: PathBuf,
    pub skins_cache_path: PathBuf,
    pub realm_path: PathBuf,
    pub osu_files_dir: PathBuf,
    pub realm_bridge_bin: PathBuf,
    pub locales_dir: PathBuf,
    pub lang: String,
}

impl SkinContext {
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let bundle = i18n::get_bundle_in(&self.locales_dir, Some(&self.lang));
        let tmpl = if let Some(v) = bundle.get(key) {
            v.clone()
        } else {
            i18n::get_bundle_in(&self.locales_dir, Some("en"))
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_string())
        };
        i18n::format_safe_template(&tmpl, args)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkinIni {
    pub name: String,
    pub author: String,
    pub cursor_expand: bool,
    pub cursor_centre: bool,
    pub hitcircle_overlay_above_number: bool,
    pub hitcircle_prefix: String,
    pub hitcircle_overlap: i64,
    pub combo_colors: Vec<[u8; 3]>,
    pub slider_border: [u8; 3],
    pub slider_track_override: Option<[u8; 3]>,
    pub allow_slider_ball_tint: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkinSummary {
    pub id: String,
    pub name: String,
    pub creator: String,
    pub source: String,
    pub files_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkinImageAsset {
    pub file: String,
    pub is2x: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkinConfig {
    pub id: String,
    pub source: String,
    pub ini: SkinIni,
    pub assets: BTreeMap<String, SkinImageAsset>,
    pub digits: BTreeMap<String, SkinImageAsset>,
    pub hitsounds: BTreeMap<String, String>,
}

struct TempSkinDir {
    path: PathBuf,
}

impl TempSkinDir {
    fn create(prefix: &str) -> io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let base = env::temp_dir();
        let pid = std::process::id();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = base.join(format!("{prefix}{pid}_{nanos}_{seq}"));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempSkinDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn slugify(name: &str) -> String {
    static SLUG_RE: OnceLock<Regex> = OnceLock::new();
    let re = SLUG_RE.get_or_init(|| Regex::new(r"[^a-zA-Z0-9_-]+").unwrap());

    let src = if name.is_empty() { "skin" } else { name };
    let replaced = re.replace_all(src.trim(), "_");
    let trimmed = replaced.trim_matches('_').to_ascii_lowercase();
    let truncated: String = trimmed.chars().take(48).collect();
    if truncated.is_empty() {
        "skin".to_string()
    } else {
        truncated
    }
}

fn parse_ini_bool(v: &str) -> bool {
    matches!(v, "1" | "true" | "True")
}

/// Parse key visual fields from an osu! `skin.ini`.
pub fn parse_skin_ini(text: &str) -> SkinIni {
    let mut out = SkinIni {
        name: String::new(),
        author: String::new(),
        cursor_expand: true,
        cursor_centre: true,
        hitcircle_overlay_above_number: true,
        hitcircle_prefix: "default".to_string(),
        hitcircle_overlap: -2,
        combo_colors: Vec::new(),
        slider_border: [255, 255, 255],
        slider_track_override: None,
        allow_slider_ball_tint: false,
    };

    let mut section = String::new();
    let mut combos: BTreeMap<i64, [u8; 3]> = BTreeMap::new();

    for raw in text.lines() {
        let line = raw.split("//").next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once(':') else {
            continue;
        };
        let kl = k_raw.trim().to_ascii_lowercase();
        let v = v_raw.trim();

        if section == "general" {
            match kl.as_str() {
                "name" => out.name = v.to_string(),
                "author" => out.author = v.to_string(),
                "cursorexpand" => out.cursor_expand = parse_ini_bool(v),
                "cursorcentre" => out.cursor_centre = parse_ini_bool(v),
                "allowsliderballtint" => out.allow_slider_ball_tint = parse_ini_bool(v),
                "hitcircleoverlayabovenumber" | "hitcircleoverlayabovenumer" => {
                    out.hitcircle_overlay_above_number = parse_ini_bool(v);
                }
                _ => {}
            }
        } else if section == "fonts" {
            if kl == "hitcircleprefix" {
                let cleaned = v.replace('\\', "/");
                let cleaned = cleaned.trim();
                out.hitcircle_prefix = if cleaned.is_empty() {
                    "default".to_string()
                } else {
                    cleaned.to_string()
                };
            } else if kl == "hitcircleoverlap" {
                if let Ok(fv) = v.parse::<f64>() {
                    if fv.is_finite() {
                        out.hitcircle_overlap = fv as i64;
                    }
                }
            }
        } else if section == "colours" {
            let mut rgb_vec: Vec<u8> = Vec::with_capacity(3);
            for part in v.split(',').take(3) {
                let t = part.trim();
                if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
                    if let Ok(num) = t.parse::<i64>() {
                        rgb_vec.push(num.clamp(0, 255) as u8);
                    }
                }
            }
            if rgb_vec.len() == 3 {
                let rgb = [rgb_vec[0], rgb_vec[1], rgb_vec[2]];
                if let Some(rest) = kl.strip_prefix("combo") {
                    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                        if let Ok(idx) = rest.parse::<i64>() {
                            combos.insert(idx, rgb);
                        }
                    }
                } else if kl == "sliderborder" {
                    out.slider_border = rgb;
                } else if kl == "slidertrackoverride" {
                    out.slider_track_override = Some(rgb);
                }
            }
        }
    }

    if !combos.is_empty() {
        out.combo_colors = combos.into_values().collect();
    } else {
        out.combo_colors = DEFAULT_COMBO_COLORS.to_vec();
    }
    out
}

fn read_text_lossy(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn walk_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    children.sort();
    for p in children {
        if p.is_dir() {
            walk_files_recursive(&p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

fn rel_posix(base: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    Some(parts.join("/"))
}

/// Export installed osu!lazer skins via `RealmBridge list-skins` (temp copy, read-only).
pub fn refresh_lazer_skins_cache(ctx: &SkinContext) -> Vec<Value> {
    if !ctx.realm_path.exists() || !ctx.realm_bridge_bin.exists() {
        return Vec::new();
    }

    let Ok(tmp) = TempSkinDir::create("osu_coach_skins_") else {
        return Vec::new();
    };
    let rcopy = tmp.path.join("client.realm");
    let out_json = tmp.path.join("skins.json");

    if copy_file_share_read(&ctx.realm_path, &rcopy).is_err() {
        return Vec::new();
    }

    let mut cmd = Command::new(&ctx.realm_bridge_bin);
    cmd.args([
        "list-skins",
        rcopy.to_string_lossy().as_ref(),
        out_json.to_string_lossy().as_ref(),
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden_command(&mut cmd);

    let Ok(mut child) = cmd.spawn() else {
        return Vec::new();
    };

    let deadline = Instant::now() + Duration::from_secs(25);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => break None,
        }
    };

    let Some(st) = status else {
        return Vec::new();
    };
    if !st.success() || !out_json.exists() {
        return Vec::new();
    }

    let Ok(raw_txt) = fs::read_to_string(&out_json) else {
        return Vec::new();
    };
    let Ok(Value::Array(skins)) = serde_json::from_str::<Value>(&raw_txt) else {
        return Vec::new();
    };

    if let Some(parent) = ctx.skins_cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mtime = fs::metadata(&ctx.realm_path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);

    let payload = json!({
        "realm_path": ctx.realm_path.to_string_lossy(),
        "mtime": mtime,
        "skins": skins,
    });
    if let Ok(serialized) = serde_json::to_string(&payload) {
        let _ = fs::write(&ctx.skins_cache_path, serialized);
    }

    skins
}

fn load_lazer_skins(ctx: &SkinContext, force_refresh: bool) -> Vec<Value> {
    if !force_refresh && ctx.skins_cache_path.is_file() {
        if let Ok(txt) = fs::read_to_string(&ctx.skins_cache_path) {
            if let Ok(cached) = serde_json::from_str::<Value>(&txt) {
                let cached_realm = cached
                    .get("realm_path")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if cached_realm == ctx.realm_path.to_string_lossy() {
                    if let Some(skins) = cached.get("skins").and_then(Value::as_array) {
                        return skins.clone();
                    }
                }
            }
        }
    }
    refresh_lazer_skins_cache(ctx)
}

struct CustomSkinInfo {
    id: String,
    name: String,
    creator: String,
    files_count: usize,
}

fn load_custom_skins(ctx: &SkinContext) -> Vec<CustomSkinInfo> {
    if !ctx.custom_skins_dir.is_dir() {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(&ctx.custom_skins_dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    let mut out = Vec::new();
    for d in dirs {
        let Some(dir_name) = d.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let mut all_files = Vec::new();
        walk_files_recursive(&d, &mut all_files);

        let mut ini_path: Option<PathBuf> = None;
        let mut files_map: HashMap<String, String> = HashMap::new();
        for f in &all_files {
            if let Some(rel) = rel_posix(&d, f) {
                files_map.insert(rel.to_lowercase(), rel);
            }
            if ini_path.is_none()
                && f.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.eq_ignore_ascii_case("skin.ini"))
                    .unwrap_or(false)
            {
                ini_path = Some(f.clone());
            }
        }

        let meta = ini_path
            .as_deref()
            .and_then(read_text_lossy)
            .map(|txt| parse_skin_ini(&txt));

        let name = meta
            .as_ref()
            .map(|m| m.name.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(dir_name)
            .to_string();
        let creator = meta
            .as_ref()
            .map(|m| m.author.as_str())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| ctx.t("be.skin.imported_creator", &[]));

        out.push(CustomSkinInfo {
            id: format!("custom:{dir_name}"),
            name,
            creator,
            files_count: files_map.len(),
        });
    }
    out
}

/// Return all available skins: Built-in vector skin, imported `.osk` skins, and osu!lazer skins.
pub fn list_all_skins(ctx: &SkinContext, force_refresh: bool) -> Vec<SkinSummary> {
    let mut items = vec![SkinSummary {
        id: "builtin".to_string(),
        name: ctx.t("be.skin.builtin_name", &[]),
        creator: "LAZERIQ".to_string(),
        source: "builtin".to_string(),
        files_count: 0,
    }];

    for cs in load_custom_skins(ctx) {
        items.push(SkinSummary {
            id: cs.id,
            name: cs.name,
            creator: cs.creator,
            source: "custom".to_string(),
            files_count: cs.files_count,
        });
    }

    for ls in load_lazer_skins(ctx, force_refresh) {
        let Some(lid) = ls.get("id").and_then(Value::as_str) else {
            continue;
        };
        let name = ls
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(lid)
            .to_string();
        let creator = ls
            .get("creator")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let files_count = ls
            .get("filesCount")
            .and_then(Value::as_u64)
            .map(|v| v as usize)
            .filter(|&v| v > 0)
            .or_else(|| {
                ls.get("files")
                    .and_then(Value::as_object)
                    .map(|m| m.len())
            })
            .unwrap_or(0);

        items.push(SkinSummary {
            id: format!("lazer:{lid}"),
            name,
            creator,
            source: "lazer".to_string(),
            files_count,
        });
    }

    items
}

fn find_skin_files_lookup(
    ctx: &SkinContext,
    skin_id: &str,
) -> (String, HashMap<String, String>, Option<PathBuf>) {
    if skin_id.is_empty() || skin_id == "builtin" {
        return ("builtin".to_string(), HashMap::new(), None);
    }

    if let Some(slug) = skin_id.strip_prefix("custom:") {
        // Prevent path traversal via skin_id itself
        if slug.is_empty()
            || slug.contains('/')
            || slug.contains('\\')
            || slug == "."
            || slug == ".."
        {
            return ("builtin".to_string(), HashMap::new(), None);
        }
        let base = ctx.custom_skins_dir.join(slug);
        if !base.is_dir() {
            return ("builtin".to_string(), HashMap::new(), None);
        }
        let mut all_files = Vec::new();
        walk_files_recursive(&base, &mut all_files);
        let mut fmap: HashMap<String, String> = HashMap::new();
        for f in all_files {
            if let Some(rel) = rel_posix(&base, &f) {
                let rel_low = rel.to_lowercase();
                fmap.insert(rel_low, rel.clone());
                if let Some(fname) = f.file_name().and_then(|s| s.to_str()) {
                    fmap.entry(fname.to_lowercase()).or_insert(rel);
                }
            }
        }
        return ("custom".to_string(), fmap, Some(base));
    }

    if let Some(lid) = skin_id.strip_prefix("lazer:") {
        for ls in load_lazer_skins(ctx, false) {
            if ls.get("id").and_then(Value::as_str) == Some(lid) {
                let mut fmap: HashMap<String, String> = HashMap::new();
                if let Some(files_obj) = ls.get("files").and_then(Value::as_object) {
                    for (k, h_val) in files_obj {
                        let Some(h) = h_val.as_str() else {
                            continue;
                        };
                        let kl = k.replace('\\', "/").to_lowercase();
                        fmap.insert(kl.clone(), h.to_string());
                        let base_name = kl.rsplit('/').next().unwrap_or(&kl).to_string();
                        fmap.entry(base_name).or_insert_with(|| h.to_string());
                    }
                }
                return ("lazer".to_string(), fmap, None);
            }
        }
    }

    ("builtin".to_string(), HashMap::new(), None)
}

/// Resolve an exact skin asset key (e.g. `hitcircle@2x.png`) to a local file path.
pub fn resolve_skin_asset_path(
    ctx: &SkinContext,
    skin_id: &str,
    rel_key: &str,
) -> Option<PathBuf> {
    let (source, fmap, base_dir) = find_skin_files_lookup(ctx, skin_id);
    if source == "builtin" {
        return None;
    }
    let key = rel_key
        .replace('\\', "/")
        .trim_start_matches('/')
        .to_lowercase();
    let val = fmap.get(&key)?;

    if source == "custom" {
        let base = base_dir?;
        let base_canon = fs::canonicalize(&base).ok()?;
        let p_canon = fs::canonicalize(base.join(val)).ok()?;
        if p_canon.starts_with(&base_canon) && p_canon.is_file() {
            return Some(p_canon);
        }
        return None;
    }

    if source == "lazer" && val.len() >= 2 {
        let p = ctx
            .osu_files_dir
            .join(&val[..1])
            .join(&val[..2])
            .join(val);
        if p.exists() {
            return Some(p);
        }
    }

    None
}

/// Return parsed `skin.ini` + resolved asset keys & `@2x` scale flags for the canvas player.
pub fn get_skin_config(ctx: &SkinContext, skin_id: &str) -> SkinConfig {
    let builtin = || SkinConfig {
        id: "builtin".to_string(),
        source: "builtin".to_string(),
        ini: parse_skin_ini(""),
        assets: BTreeMap::new(),
        digits: BTreeMap::new(),
        hitsounds: BTreeMap::new(),
    };

    if skin_id.is_empty() || skin_id == "builtin" {
        return builtin();
    }

    let (source, fmap, base_dir) = find_skin_files_lookup(ctx, skin_id);
    if source == "builtin" {
        return builtin();
    }

    // Resolve skin.ini directly using the already-loaded fmap
    let ini_path = fmap.get("skin.ini").and_then(|val| {
        if source == "custom" {
            let base = base_dir.as_ref()?;
            let base_canon = fs::canonicalize(base).ok()?;
            let p_canon = fs::canonicalize(base.join(val)).ok()?;
            if p_canon.starts_with(&base_canon) && p_canon.is_file() {
                Some(p_canon)
            } else {
                None
            }
        } else if source == "lazer" && val.len() >= 2 {
            let p = ctx
                .osu_files_dir
                .join(&val[..1])
                .join(&val[..2])
                .join(val);
            if p.exists() {
                Some(p)
            } else {
                None
            }
        } else {
            None
        }
    });

    let ini = ini_path
        .as_deref()
        .and_then(read_text_lossy)
        .map(|txt| parse_skin_ini(&txt))
        .unwrap_or_else(|| parse_skin_ini(""));

    let pick_img = |base_name: &str| -> Option<SkinImageAsset> {
        let bn = base_name.replace('\\', "/").to_lowercase();
        for (suffix, is2x) in [
            ("@2x.png", true),
            (".png", false),
            ("@2x.jpg", true),
            (".jpg", false),
        ] {
            let cand = format!("{bn}{suffix}");
            if fmap.contains_key(&cand) {
                return Some(SkinImageAsset { file: cand, is2x });
            }
        }
        None
    };

    let mut assets = BTreeMap::new();
    for &k in VISUAL_KEYS {
        let mut found = pick_img(k);
        if found.is_none() && k == "sliderb0" {
            found = pick_img("sliderb");
        }
        if found.is_none() && matches!(k, "hit100" | "hit50" | "hit0") {
            found = pick_img(&format!("{k}-0"));
        }
        if let Some(asset) = found {
            assets.insert(k.to_string(), asset);
        }
    }

    let prefix = if ini.hitcircle_prefix.is_empty() {
        "default".to_string()
    } else {
        ini.hitcircle_prefix.replace('\\', "/").to_lowercase()
    };

    let mut digits = BTreeMap::new();
    for d in 0..10 {
        let found = pick_img(&format!("{prefix}-{d}"))
            .or_else(|| pick_img(&format!("default-{d}")));
        if let Some(asset) = found {
            digits.insert(d.to_string(), asset);
        }
    }

    let mut hitsounds = BTreeMap::new();
    for &hk in HITSOUND_KEYS {
        for ext in [".wav", ".ogg", ".mp3"] {
            let cand = format!("{hk}{ext}");
            if fmap.contains_key(&cand) {
                hitsounds.insert(hk.to_string(), cand);
                break;
            }
        }
    }

    SkinConfig {
        id: skin_id.to_string(),
        source,
        ini,
        assets,
        digits,
        hitsounds,
    }
}

/// Safely extract an uploaded `.osk` zip archive into `<custom_skins_dir>/<slug>/`.
pub fn import_osk_bytes(ctx: &SkinContext, filename: &str, raw_bytes: &[u8]) -> Value {
    if raw_bytes.is_empty() || raw_bytes.len() > MAX_OSK_BYTES {
        return json!({
            "ok": false,
            "error": ctx.t("be.skin.empty_or_large", &[]),
        });
    }

    let effective_name = if filename.is_empty() {
        "custom_skin.osk"
    } else {
        filename
    };
    let stem = Path::new(effective_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("custom_skin")
        .to_string();
    let slug = slugify(&stem);

    if let Err(e) = fs::create_dir_all(&ctx.custom_skins_dir) {
        return json!({
            "ok": false,
            "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
        });
    }

    let target = ctx.custom_skins_dir.join(&slug);
    if target.exists() {
        let _ = fs::remove_dir_all(&target);
    }
    if let Err(e) = fs::create_dir_all(&target) {
        return json!({
            "ok": false,
            "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
        });
    }

    let Ok(target_canon) = fs::canonicalize(&target) else {
        let _ = fs::remove_dir_all(&target);
        return json!({
            "ok": false,
            "error": ctx.t("be.skin.extract_err", &[("err", "cannot resolve target directory")]),
        });
    };

    let mut archive = match zip::ZipArchive::new(Cursor::new(raw_bytes)) {
        Ok(a) => a,
        Err(zip::result::ZipError::InvalidArchive(_))
        | Err(zip::result::ZipError::UnsupportedArchive(_)) => {
            let _ = fs::remove_dir_all(&target);
            return json!({
                "ok": false,
                "error": ctx.t("be.skin.bad_zip", &[]),
            });
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&target);
            return json!({
                "ok": false,
                "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
            });
        }
    };

    let mut extracted: usize = 0;
    for i in 0..archive.len() {
        let mut entry = match archive.by_index(i) {
            Ok(e) => e,
            Err(e) => {
                let _ = fs::remove_dir_all(&target);
                return json!({
                    "ok": false,
                    "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
                });
            }
        };

        let raw_name = entry.name().replace('\\', "/");
        if entry.is_dir() || raw_name.ends_with('/') {
            continue;
        }

        let rel_path = Path::new(&raw_name);
        if rel_path.is_absolute() {
            continue;
        }
        let mut safe_rel = PathBuf::new();
        let mut unsafe_part = false;
        for comp in rel_path.components() {
            match comp {
                Component::Normal(seg) => safe_rel.push(seg),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    unsafe_part = true;
                    break;
                }
            }
        }
        if unsafe_part || safe_rel.as_os_str().is_empty() {
            continue;
        }

        let dest = target.join(&safe_rel);
        if let Some(parent) = dest.parent() {
            if let Err(e) = fs::create_dir_all(parent) {
                let _ = fs::remove_dir_all(&target);
                return json!({
                    "ok": false,
                    "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
                });
            }
            if let Ok(parent_canon) = fs::canonicalize(parent) {
                if !parent_canon.starts_with(&target_canon) {
                    continue;
                }
            } else {
                continue;
            }
        }

        let mut dst = match fs::File::create(&dest) {
            Ok(f) => f,
            Err(e) => {
                let _ = fs::remove_dir_all(&target);
                return json!({
                    "ok": false,
                    "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
                });
            }
        };
        if let Err(e) = io::copy(&mut entry, &mut dst) {
            let _ = fs::remove_dir_all(&target);
            return json!({
                "ok": false,
                "error": ctx.t("be.skin.extract_err", &[("err", &e.to_string())]),
            });
        }
        extracted += 1;
    }

    if extracted == 0 {
        let _ = fs::remove_dir_all(&target);
        return json!({
            "ok": false,
            "error": ctx.t("be.skin.no_files", &[]),
        });
    }

    let skin_id = format!("custom:{slug}");
    let cfg = get_skin_config(ctx, &skin_id);
    let final_name = if cfg.ini.name.is_empty() {
        stem
    } else {
        cfg.ini.name
    };

    json!({
        "ok": true,
        "skin_id": skin_id,
        "name": final_name,
        "files_extracted": extracted,
    })
}
