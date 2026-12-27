use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;
use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config;
use crate::i18n;
use crate::platform_utils::{expand_tilde, expand_tilde_str, home_dir, IS_WINDOWS, NON_LAZER_LINUX_TOKENS};

const DESKTOP_PLACEHOLDERS: &[&str] = &["%u", "%U", "%f", "%F", "%i", "%c", "%k"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProfileSettings {
    pub user_id: i64,
    pub username: String,
    pub online_sync: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PathsSettings {
    pub osu_dir: String,
    pub osu_launcher: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkoutSettings {
    pub ar_min: Option<f64>,
    pub ar_max: Option<f64>,
    pub cs_min: Option<f64>,
    pub cs_max: Option<f64>,
    pub bpm_min: Option<i64>,
    pub bpm_max: Option<i64>,
    pub len_min_sec: Option<i64>,
    pub len_max_sec: Option<i64>,
    pub sr_offset: f64,
    pub fresh_days: i64,
    pub excluded_collections: Vec<String>,
    pub export_collection_name: String,
    pub warn_ar_below: Option<f64>,
    pub warn_cs_above: Option<f64>,
    pub warn_cs_below: Option<f64>,
    pub challenge_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FarmSettings {
    pub ar_min: Option<f64>,
    pub ar_max: Option<f64>,
    pub cs_min: Option<f64>,
    pub cs_max: Option<f64>,
    pub bpm_min: Option<i64>,
    pub bpm_max: Option<i64>,
    pub len_min_sec: Option<i64>,
    pub len_max_sec: Option<i64>,
    pub sr_offset: f64,
}

impl Default for FarmSettings {
    fn default() -> Self {
        Self {
            ar_min: None,
            ar_max: None,
            cs_min: None,
            cs_max: None,
            bpm_min: None,
            bpm_max: None,
            len_min_sec: None,
            len_max_sec: None,
            sr_offset: 0.0,
        }
    }
}

impl FarmSettings {
    pub fn from_workout(w: &WorkoutSettings) -> Self {
        Self {
            ar_min: w.ar_min,
            ar_max: w.ar_max,
            cs_min: w.cs_min,
            cs_max: w.cs_max,
            bpm_min: w.bpm_min,
            bpm_max: w.bpm_max,
            len_min_sec: w.len_min_sec,
            len_max_sec: w.len_max_sec,
            sr_offset: w.sr_offset,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveSettings {
    pub session_gap_minutes: i64,
    pub mindblock_retries: i64,
    pub fatigue_mode: String,
    pub fatigue_minutes: i64,
    pub alert_mindblock: bool,
    pub alert_tilt: bool,
    pub alert_fatigue: bool,
}

fn default_close_to_tray() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServiceSettings {
    pub web_port: u16,
    pub tosu_port: u16,
    pub tosu_autostart: bool,
    #[serde(default = "default_close_to_tray")]
    pub close_to_tray: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlayerSettings {
    pub skin_id: String,
    pub bg_dim: i64,
    pub cursor_size: f64,
    pub cursor_trail: bool,
    pub cursor_expand: bool,
    pub follow_points: bool,
    pub snaking_sliders: bool,
    pub hit_lighting: bool,
    pub coach_overlay: bool,
    pub default_speed: f64,
    pub music_volume: i64,
    pub hitsound_volume: i64,
    pub audio_offset_ms: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OnboardingSettings {
    pub completed: bool,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct UiSettings {
    pub language: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Settings {
    pub profile: ProfileSettings,
    pub paths: PathsSettings,
    pub workout: WorkoutSettings,
    #[serde(default)]
    pub farm: FarmSettings,
    pub live: LiveSettings,
    pub service: ServiceSettings,
    pub player: PlayerSettings,
    pub onboarding: OnboardingSettings,
    pub ui: UiSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EnvValidation {
    pub platform: String,
    pub osu_dir_exists: bool,
    pub realm_exists: bool,
    pub realm_size_mb: f64,
    pub files_dir_exists: bool,
    pub launcher_ok: bool,
    pub launcher_cmd: String,
}

static SETTINGS_CACHE: OnceLock<Mutex<Option<Settings>>> = OnceLock::new();

fn settings_cache() -> &'static Mutex<Option<Settings>> {
    SETTINGS_CACHE.get_or_init(|| Mutex::new(None))
}

/// Pure, testable data directory resolver matching `settings.py::resolve_data_dir`.
pub fn resolve_data_dir_with<F>(
    is_windows: bool,
    project_root: &Path,
    home: &Path,
    env_lookup: F,
) -> PathBuf
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(env_data) = env_lookup("OSU_COACH_DATA_DIR")
        .filter(|s| !s.is_empty())
        .or_else(|| env_lookup("LAZERIQ_DATA_DIR").filter(|s| !s.is_empty()))
    {
        if let Some(rest) = env_data.strip_prefix("~/").or_else(|| env_data.strip_prefix("~\\")) {
            return home.join(rest);
        }
        if env_data == "~" {
            return home.to_path_buf();
        }
        return PathBuf::from(env_data);
    }

    if env_lookup("APPIMAGE").filter(|s| !s.is_empty()).is_some() {
        let xdg_data = env_lookup("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"));
        return xdg_data.join("lazeriq").join("data");
    }

    if is_windows && env_lookup("LAZERIQ_PACKAGED").as_deref() == Some("1") {
        let local_app = env_lookup("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData").join("Local"));
        return local_app.join("LAZERIQ").join("data");
    }

    project_root.join("data")
}

pub fn resolve_data_dir() -> PathBuf {
    resolve_data_dir_with(
        IS_WINDOWS,
        &config::project_root(),
        &home_dir(),
        |k| env::var(k).ok(),
    )
}

pub fn default_settings_path() -> PathBuf {
    if let Some(p) = env::var("OSU_COACH_SETTINGS").ok().filter(|s| !s.is_empty()) {
        return expand_tilde(&p);
    }
    resolve_data_dir().join("settings.json")
}

pub fn default_db_path() -> PathBuf {
    if let Some(p) = env::var("OSU_COACH_DB").ok().filter(|s| !s.is_empty()) {
        return expand_tilde(&p);
    }
    resolve_data_dir().join("osu_coach.db")
}

/// Auto-detect osu!lazer data directory across standard Windows / Linux / Flatpak / macOS locations.
pub fn detect_osu_dir() -> String {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(env_dir) = env::var("OSU_LAZER_DIR").ok().filter(|s| !s.is_empty()) {
        candidates.push(expand_tilde(&env_dir));
    }
    let home = home_dir();
    if IS_WINDOWS {
        if let Some(appdata) = env::var("APPDATA").ok().filter(|s| !s.is_empty()) {
            candidates.push(PathBuf::from(appdata).join("osu"));
        }
        candidates.push(home.join("AppData").join("Roaming").join("osu"));
        if let Some(local_app) = env::var("LOCALAPPDATA").ok().filter(|s| !s.is_empty()) {
            candidates.push(PathBuf::from(local_app).join("osu"));
        }
    } else {
        candidates.push(home.join(".local").join("share").join("osu"));
        candidates.push(
            home.join(".var")
                .join("app")
                .join("sh.ppy.osu")
                .join("data")
                .join("osu"),
        );
        candidates.push(home.join("Library").join("Application Support").join("osu"));
        if let Some(appdata) = env::var("APPDATA").ok().filter(|s| !s.is_empty()) {
            candidates.push(PathBuf::from(appdata).join("osu"));
        }
    }

    for p in &candidates {
        if p.join("client.realm").exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    for p in &candidates {
        if p.exists() {
            return p.to_string_lossy().into_owned();
        }
    }
    if IS_WINDOWS {
        if let Some(appdata) = env::var("APPDATA").ok().filter(|s| !s.is_empty()) {
            return PathBuf::from(appdata)
                .join("osu")
                .to_string_lossy()
                .into_owned();
        }
        return home
            .join("AppData")
            .join("Roaming")
            .join("osu")
            .to_string_lossy()
            .into_owned();
    }
    home.join(".local")
        .join("share")
        .join("osu")
        .to_string_lossy()
        .into_owned()
}

fn split_command_tokens(raw: &str, is_windows: bool) -> Vec<String> {
    if !is_windows {
        return shlex::split(raw)
            .unwrap_or_else(|| raw.split_whitespace().map(String::from).collect());
    }
    // Non-POSIX splitter for Windows so backslashes (`C:\Users\...`) are preserved literally.
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    for ch in raw.chars() {
        match in_quote {
            Some(q) => {
                if ch == q {
                    in_quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => {
                if ch == '"' || ch == '\'' {
                    in_quote = Some(ch);
                } else if ch.is_whitespace() {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                } else {
                    cur.push(ch);
                }
            }
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn env_var_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=(.*)$").unwrap())
}

/// Parse a launcher command that may contain leading `/usr/bin/env`, `KEY=VALUE` env vars,
/// `~` home paths, Windows backslash paths, or `.desktop` Exec placeholders (`%u`/`%f`).
///
/// Returns `(extra_env, argv, resolved_exe_path_or_none)`.
pub fn parse_launcher_command(cmd_str: &str) -> (HashMap<String, String>, Vec<String>, Option<String>) {
    parse_launcher_command_for_platform(cmd_str, IS_WINDOWS)
}

pub fn parse_launcher_command_for_platform(
    cmd_str: &str,
    is_windows: bool,
) -> (HashMap<String, String>, Vec<String>, Option<String>) {
    let raw = cmd_str.trim();
    if raw.is_empty() {
        return (HashMap::new(), Vec::new(), None);
    }
    if is_windows && raw.eq_ignore_ascii_case("auto") {
        return (
            HashMap::new(),
            vec!["auto".to_string()],
            Some("auto".to_string()),
        );
    }

    let unquoted = raw.trim_matches('"').trim_matches('\'');
    let expanded_whole = expand_tilde_str(unquoted);
    if Path::new(&expanded_whole).is_file() {
        return (
            HashMap::new(),
            vec![expanded_whole.clone()],
            Some(expanded_whole),
        );
    }

    // If the entire command (e.g. `"PIPEWIRE_LATENCY=32/44100 /home/user/Загрузки/osu.AppImage"`)
    // was pasted wrapped in outer quotes, unwrap them before splitting tokens so the command
    // isn't collapsed into a single KEY=VALUE token.
    let effective_raw = if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
        || (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
    {
        let inner = &raw[1..raw.len() - 1];
        if inner.contains(' ') {
            inner.trim()
        } else {
            raw
        }
    } else {
        raw
    };

    let tokens: Vec<String> = split_command_tokens(effective_raw, is_windows)
        .into_iter()
        .filter(|t| !DESKTOP_PLACEHOLDERS.contains(&t.as_str()))
        .collect();
    if tokens.is_empty() {
        return (HashMap::new(), Vec::new(), None);
    }

    let mut extra_env = HashMap::new();
    let mut idx = 0;

    // Strip leading `env` or `/usr/bin/env`
    if idx < tokens.len() {
        let base = Path::new(&tokens[idx])
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if base == "env" {
            idx += 1;
            while idx < tokens.len() && tokens[idx].starts_with('-') {
                idx += 1;
            }
        }
    }

    // Collect leading KEY=VALUE environment assignments
    let re = env_var_regex();
    while idx < tokens.len() {
        if !re.is_match(&tokens[idx]) {
            break;
        }
        if let Some((k, v)) = tokens[idx].split_once('=') {
            extra_env.insert(k.to_string(), v.to_string());
        }
        idx += 1;
    }

    let rest = &tokens[idx..];
    if rest.is_empty() {
        return (extra_env, Vec::new(), None);
    }

    let exe_raw = expand_tilde_str(&rest[0]);
    let args: Vec<String> = rest[1..]
        .iter()
        .map(|a| {
            if a.starts_with("~/") {
                expand_tilde_str(a)
            } else {
                a.clone()
            }
        })
        .collect();

    let resolved = if Path::new(&exe_raw).is_file() {
        Some(exe_raw.clone())
    } else {
        which::which(&exe_raw)
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
    };

    let first_arg = resolved.clone().unwrap_or(exe_raw);
    let mut argv = Vec::with_capacity(1 + args.len());
    argv.push(first_arg);
    argv.extend(args);
    (extra_env, argv, resolved)
}

const SHELL_OR_WRAPPER_BINS: &[&str] = &[
    "sh", "bash", "dash", "zsh", "fish", "ash", "ksh", "env",
];

fn is_shell_or_wrapper(path_str: &str) -> bool {
    let base = Path::new(path_str)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    SHELL_OR_WRAPPER_BINS.contains(&base.as_str())
}

/// Extract the real osu!lazer executable/script from a Linux `/proc/<pid>/cmdline` argv slice,
/// never returning a shell interpreter like `/bin/sh` or `/usr/bin/env`.
pub fn extract_launcher_from_proc_parts(
    parts: &[String],
    appimage_env: Option<&str>,
) -> Option<String> {
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join(" ").to_lowercase();
    if NON_LAZER_LINUX_TOKENS.iter().any(|bad| joined.contains(bad)) {
        return None;
    }
    let base0 = Path::new(&parts[0])
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let looks_like_lazer = joined.contains("osu.appimage")
        || joined.contains("osu-lazer")
        || joined.contains("/osu!")
        || base0 == "osu!"
        || base0 == "osu-lazer";
    if !looks_like_lazer {
        return None;
    }

    if let Some(ap) = appimage_env.map(str::trim).filter(|s| !s.is_empty()) {
        if Path::new(ap).is_file() {
            return Some(ap.to_string());
        }
    }

    // If process was spawned via a shebang/wrapper (e.g. `/bin/sh /usr/bin/osu-lazer` or `/usr/bin/env ... /opt/osu-lazer/osu.AppImage`),
    // inspect arguments to extract the real osu!lazer script/binary instead of returning `/bin/sh`.
    if is_shell_or_wrapper(&parts[0]) {
        for arg in &parts[1..] {
            if arg.starts_with('-') || arg.contains('=') || arg.contains("/tmp/.mount_") {
                continue;
            }
            let low = arg.to_lowercase();
            let is_lazer_arg = low.contains("osu-lazer")
                || low.contains("osu.appimage")
                || low.ends_with("/osu!");
            if is_lazer_arg && Path::new(arg).is_file() {
                return Some(arg.clone());
            }
        }
        return None;
    }

    let cand = &parts[0];
    if Path::new(cand).is_file() && !cand.contains("/tmp/.mount_") {
        return Some(cand.clone());
    }
    None
}

fn detect_launcher_from_proc() -> Option<String> {
    let entries = fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        if !name_str.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(raw_cmd) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        if raw_cmd.is_empty() {
            continue;
        }
        let parts: Vec<String> = raw_cmd
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        if parts.is_empty() {
            continue;
        }
        let appimage_env = fs::read(entry.path().join("environ")).ok().and_then(|env_bytes| {
            env_bytes.split(|&b| b == 0).find_map(|item| {
                item.strip_prefix(b"APPIMAGE=")
                    .map(|rest| String::from_utf8_lossy(rest).trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        });
        if let Some(found) = extract_launcher_from_proc_parts(&parts, appimage_env.as_deref()) {
            return Some(found);
        }
    }
    None
}

fn read_xdg_user_dir(var_name: &str) -> Option<PathBuf> {
    let home = home_dir();
    let cfg_root = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let text = fs::read_to_string(cfg_root.join("user-dirs.dirs")).ok()?;
    let prefix = format!("{var_name}=");
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || !trimmed.starts_with(&prefix) {
            continue;
        }
        let val = trimmed[prefix.len()..].trim().trim_matches('"').trim_matches('\'');
        if let Some(rest) = val.strip_prefix("$HOME/") {
            return Some(home.join(rest));
        }
        if !val.is_empty() {
            return Some(PathBuf::from(val));
        }
    }
    None
}

fn detect_launcher_from_desktop_files() -> Option<String> {
    let home = home_dir();
    let mut dirs = vec![
        (home.join(".local").join("share").join("applications"), true),
        (PathBuf::from("/usr/local/share/applications"), false),
        (PathBuf::from("/usr/share/applications"), false),
    ];
    if let Some(desk) = read_xdg_user_dir("XDG_DESKTOP_DIR") {
        dirs.push((desk, true));
    }
    dirs.push((home.join("Desktop"), true));
    let mut candidates: Vec<(i32, String)> = Vec::new();

    for (dir, is_user) in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("desktop"))
            .collect();
        files.sort();

        for fp in files {
            let fname = fp
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            if !fname.contains("osu") {
                continue;
            }
            if NON_LAZER_LINUX_TOKENS.iter().any(|bad| fname.contains(bad))
                || fname.contains("handler")
            {
                continue;
            }
            let Ok(text) = fs::read_to_string(&fp) else {
                continue;
            };
            let mut name_val = String::new();
            let mut exec_val = String::new();
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("Name=") {
                    if name_val.is_empty() {
                        name_val = v.trim().to_string();
                    }
                } else if let Some(v) = line.strip_prefix("Exec=") {
                    if exec_val.is_empty() {
                        exec_val = v.trim().to_string();
                    }
                }
            }
            if exec_val.is_empty() {
                continue;
            }
            let combined = format!("{fname} {name_val} {exec_val}").to_lowercase();
            if NON_LAZER_LINUX_TOKENS
                .iter()
                .any(|bad| combined.contains(bad))
            {
                continue;
            }
            let clean_tokens: Vec<String> = shlex::split(&exec_val)
                .unwrap_or_else(|| exec_val.split_whitespace().map(String::from).collect())
                .into_iter()
                .filter(|t| !DESKTOP_PLACEHOLDERS.contains(&t.as_str()))
                .collect();
            let clean_cmd = shlex::try_join(clean_tokens.iter().map(String::as_str))
                .unwrap_or_else(|_| clean_tokens.join(" "));
            let (_, _, resolved) = parse_launcher_command(&clean_cmd);
            if resolved.is_none() {
                continue;
            }
            let mut score = if combined.contains("lazer")
                || combined.contains("osu.appimage")
                || combined.contains("sh.ppy.osu")
            {
                100
            } else if combined.contains(".appimage") {
                60
            } else {
                continue;
            };
            if is_user {
                score += 20;
            }
            candidates.push((score, clean_cmd));
        }
    }

    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, cmd)| cmd)
}

fn detect_windows_osu_launcher() -> String {
    let home = home_dir();
    let local_app = env::var("LOCALAPPDATA")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    let prog_files = env::var("PROGRAMFILES")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));

    let candidates = [
        local_app.join("osulazer").join("current").join("osu!.exe"),
        local_app.join("osulazer").join("osu!.exe"),
        prog_files.join("osu!lazer").join("osu!.exe"),
        prog_files.join("osu!").join("osu!.exe"),
    ];
    for p in candidates {
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }
    if let Ok(found) = which::which("osu!.exe") {
        let s = found.to_string_lossy().into_owned();
        if s.to_lowercase().contains("lazer") {
            return s;
        }
    }
    "auto".to_string()
}

pub fn detect_osu_launcher() -> String {
    if IS_WINDOWS {
        return detect_windows_osu_launcher();
    }

    if let Some(from_proc) = detect_launcher_from_proc() {
        return from_proc;
    }
    if let Some(from_desktop) = detect_launcher_from_desktop_files() {
        return from_desktop;
    }
    if let Ok(found) = which::which("osu-lazer") {
        return found.to_string_lossy().into_owned();
    }

    let home = home_dir();
    let mut appimage_candidates = vec![
        PathBuf::from("/usr/bin/osu-lazer"),
        home.join(".local").join("bin").join("osu.AppImage"),
        home.join("Applications").join("osu.AppImage"),
        home.join("Downloads").join("osu.AppImage"),
        home.join("Загрузки").join("osu.AppImage"),
        home.join("Games").join("osu.AppImage"),
        home.join("osu").join("osu.AppImage"),
        home.join("osu.AppImage"),
    ];
    if let Some(dl) = read_xdg_user_dir("XDG_DOWNLOAD_DIR") {
        appimage_candidates.insert(3, dl.join("osu.AppImage"));
    }
    for p in appimage_candidates {
        if p.is_file() {
            return p.to_string_lossy().into_owned();
        }
    }

    if which::which("flatpak").is_ok() {
        for fp_root in [
            PathBuf::from("/var/lib/flatpak/app/sh.ppy.osu"),
            home.join(".local/share/flatpak/app/sh.ppy.osu"),
        ] {
            if fp_root.exists() {
                return "flatpak run sh.ppy.osu".to_string();
            }
        }
    }

    "osu-lazer".to_string()
}

pub fn detect_profile_from_existing_db(db_path: Option<&Path>) -> (i64, String) {
    if let Some(env_uid) = env::var("OSU_USER_ID").ok() {
        let trimmed = env_uid.trim();
        if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(uid) = trimmed.parse::<i64>() {
                return (uid, String::new());
            }
        }
    }
    let path = db_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_db_path);
    if path.exists() {
        if let Ok(conn) = Connection::open(&path) {
            let row: Result<(i64, Option<String>), _> = conn.query_row(
                "SELECT user_id, username FROM profile_snapshots ORDER BY fetched_at DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            );
            if let Ok((uid, uname)) = row {
                if uid > 0 {
                    return (uid, uname.unwrap_or_default());
                }
            }
        }
    }
    (0, String::new())
}

pub fn default_settings_for_db(db_path: Option<&Path>) -> Settings {
    let (uid, uname) = detect_profile_from_existing_db(db_path);
    let web_port = env::var("OSU_COACH_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(8765);
    let tosu_port = env::var("TOSU_PORT")
        .ok()
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(24050);

    Settings {
        profile: ProfileSettings {
            user_id: uid,
            username: uname,
            online_sync: true,
        },
        paths: PathsSettings {
            osu_dir: detect_osu_dir(),
            osu_launcher: detect_osu_launcher(),
        },
        workout: WorkoutSettings {
            ar_min: None,
            ar_max: None,
            cs_min: None,
            cs_max: None,
            bpm_min: None,
            bpm_max: None,
            len_min_sec: None,
            len_max_sec: None,
            sr_offset: 0.0,
            fresh_days: 5,
            excluded_collections: Vec::new(),
            export_collection_name: "*coach/today".to_string(),
            warn_ar_below: Some(9.0),
            warn_cs_above: Some(5.0),
            warn_cs_below: Some(3.0),
            challenge_mode: "auto".to_string(),
        },
        farm: FarmSettings::default(),
        live: LiveSettings {
            session_gap_minutes: 35,
            mindblock_retries: 4,
            fatigue_mode: "auto".to_string(),
            fatigue_minutes: 90,
            alert_mindblock: true,
            alert_tilt: true,
            alert_fatigue: true,
        },
        service: ServiceSettings {
            web_port,
            tosu_port,
            tosu_autostart: true,
            close_to_tray: true,
        },
        player: PlayerSettings {
            skin_id: "builtin".to_string(),
            bg_dim: 82,
            cursor_size: 1.0,
            cursor_trail: true,
            cursor_expand: true,
            follow_points: true,
            snaking_sliders: true,
            hit_lighting: true,
            coach_overlay: true,
            default_speed: 0.5,
            music_volume: 45,
            hitsound_volume: 65,
            audio_offset_ms: 0,
        },
        onboarding: OnboardingSettings {
            completed: false,
            version: 1,
        },
        ui: UiSettings {
            language: "auto".to_string(),
        },
    }
}

pub fn default_settings() -> Settings {
    default_settings_for_db(None)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn value_as_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64().filter(|x| x.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|x| x.is_finite())
            }
        }
        _ => None,
    }
}

fn opt_float(val: &Value, lo: f64, hi: f64) -> Option<f64> {
    if val.is_null() {
        return None;
    }
    if let Value::String(s) = val {
        if s.is_empty() {
            return None;
        }
    }
    let v = value_as_f64(val)?;
    Some(round2(v.clamp(lo, hi)))
}

fn opt_int(val: &Value, lo: i64, hi: i64) -> Option<i64> {
    if val.is_null() {
        return None;
    }
    if let Value::String(s) = val {
        if s.is_empty() {
            return None;
        }
    }
    let v = value_as_f64(val)?;
    Some((v.round() as i64).clamp(lo, hi))
}

fn clamp_int(val: &Value, default: i64, lo: i64, hi: i64) -> i64 {
    match value_as_f64(val) {
        Some(v) => (v.round() as i64).clamp(lo, hi),
        None => default,
    }
}

fn clamp_float(val: &Value, default: f64, lo: f64, hi: f64) -> f64 {
    match value_as_f64(val) {
        Some(v) => round2(v.clamp(lo, hi)),
        None => default,
    }
}

fn value_to_string(val: &Value) -> String {
    match val {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn value_truthy(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|x| x != 0.0).unwrap_or(false),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

/// Deep-merge & validate settings against `base` (or `default_settings()`).
pub fn sanitize_settings(raw: &Value, base: Option<&Settings>) -> Settings {
    let mut out = match base {
        Some(b) => b.clone(),
        None => default_settings(),
    };
    let Some(obj) = raw.as_object() else {
        return out;
    };

    if let Some(p) = obj.get("profile").and_then(Value::as_object) {
        if let Some(v) = p.get("user_id") {
            out.profile.user_id = clamp_int(v, out.profile.user_id, 0, 999_999_999);
        }
        if let Some(v) = p.get("username") {
            out.profile.username = truncate_chars(value_to_string(v).trim(), 64);
        }
        if let Some(v) = p.get("online_sync") {
            out.profile.online_sync = value_truthy(v);
        }
    }

    if let Some(pa) = obj.get("paths").and_then(Value::as_object) {
        if let Some(v) = pa.get("osu_dir") {
            let s = value_to_string(v);
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                out.paths.osu_dir = expand_tilde_str(trimmed);
            }
        }
        if let Some(v) = pa.get("osu_launcher") {
            let s = value_to_string(v);
            let trimmed = s.trim();
            out.paths.osu_launcher = if trimmed.is_empty() {
                detect_osu_launcher()
            } else {
                trimmed.to_string()
            };
        }
    }

    if let Some(w) = obj.get("workout").and_then(Value::as_object) {
        if let Some(v) = w.get("ar_min") {
            out.workout.ar_min = opt_float(v, 0.0, 11.0);
        }
        if let Some(v) = w.get("ar_max") {
            out.workout.ar_max = opt_float(v, 0.0, 11.0);
        }
        if let Some(v) = w.get("cs_min") {
            out.workout.cs_min = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = w.get("cs_max") {
            out.workout.cs_max = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = w.get("bpm_min") {
            out.workout.bpm_min = opt_int(v, 40, 400);
        }
        if let Some(v) = w.get("bpm_max") {
            out.workout.bpm_max = opt_int(v, 40, 400);
        }
        if let Some(v) = w.get("len_min_sec") {
            out.workout.len_min_sec = opt_int(v, 15, 1800);
        }
        if let Some(v) = w.get("len_max_sec") {
            out.workout.len_max_sec = opt_int(v, 30, 3600);
        }
        if let Some(v) = w.get("sr_offset") {
            out.workout.sr_offset = clamp_float(v, 0.0, -2.0, 2.0);
        }
        if let Some(v) = w.get("fresh_days") {
            out.workout.fresh_days = clamp_int(v, 5, 0, 90);
        }
        if let Some(arr) = w.get("excluded_collections").and_then(Value::as_array) {
            out.workout.excluded_collections = arr
                .iter()
                .filter(|x| value_truthy(x))
                .map(value_to_string)
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(v) = w.get("export_collection_name") {
            let name = value_to_string(v).trim().to_string();
            out.workout.export_collection_name = if name.is_empty() {
                "*coach/today".to_string()
            } else {
                truncate_chars(&name, 64)
            };
        }
        if let Some(v) = w.get("warn_ar_below") {
            out.workout.warn_ar_below = opt_float(v, 0.0, 11.0);
        }
        if let Some(v) = w.get("warn_cs_above") {
            out.workout.warn_cs_above = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = w.get("warn_cs_below") {
            out.workout.warn_cs_below = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = w.get("challenge_mode").and_then(Value::as_str) {
            if matches!(v, "relaxed" | "auto" | "strict") {
                out.workout.challenge_mode = v.to_string();
            }
        }
    }

    if let Some(f) = obj.get("farm").and_then(Value::as_object) {
        if let Some(v) = f.get("ar_min") {
            out.farm.ar_min = opt_float(v, 0.0, 11.0);
        }
        if let Some(v) = f.get("ar_max") {
            out.farm.ar_max = opt_float(v, 0.0, 11.0);
        }
        if let Some(v) = f.get("cs_min") {
            out.farm.cs_min = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = f.get("cs_max") {
            out.farm.cs_max = opt_float(v, 0.0, 10.0);
        }
        if let Some(v) = f.get("bpm_min") {
            out.farm.bpm_min = opt_int(v, 40, 400);
        }
        if let Some(v) = f.get("bpm_max") {
            out.farm.bpm_max = opt_int(v, 40, 400);
        }
        if let Some(v) = f.get("len_min_sec") {
            out.farm.len_min_sec = opt_int(v, 15, 1800);
        }
        if let Some(v) = f.get("len_max_sec") {
            out.farm.len_max_sec = opt_int(v, 30, 3600);
        }
        if let Some(v) = f.get("sr_offset") {
            out.farm.sr_offset = clamp_float(v, 0.0, -2.0, 2.0);
        }
    } else if base.is_none() && obj.contains_key("workout") {
        out.farm = FarmSettings::from_workout(&out.workout);
    }

    if let Some(lv) = obj.get("live").and_then(Value::as_object) {
        if let Some(v) = lv.get("session_gap_minutes") {
            out.live.session_gap_minutes = clamp_int(v, 35, 10, 180);
        }
        if let Some(v) = lv.get("mindblock_retries") {
            out.live.mindblock_retries = clamp_int(v, 4, 2, 20);
        }
        if let Some(v) = lv.get("fatigue_mode").and_then(Value::as_str) {
            if matches!(v, "auto" | "manual") {
                out.live.fatigue_mode = v.to_string();
            }
        }
        if let Some(v) = lv.get("fatigue_minutes") {
            out.live.fatigue_minutes = clamp_int(v, 90, 20, 300);
        }
        if let Some(v) = lv.get("alert_mindblock") {
            out.live.alert_mindblock = value_truthy(v);
        }
        if let Some(v) = lv.get("alert_tilt") {
            out.live.alert_tilt = value_truthy(v);
        }
        if let Some(v) = lv.get("alert_fatigue") {
            out.live.alert_fatigue = value_truthy(v);
        }
    }

    if let Some(sv) = obj.get("service").and_then(Value::as_object) {
        if let Some(v) = sv.get("web_port") {
            out.service.web_port = clamp_int(v, 8765, 1024, 65535) as u16;
        }
        if let Some(v) = sv.get("tosu_port") {
            out.service.tosu_port = clamp_int(v, 24050, 1024, 65535) as u16;
        }
        if let Some(v) = sv.get("tosu_autostart") {
            out.service.tosu_autostart = value_truthy(v);
        }
        if let Some(v) = sv.get("close_to_tray") {
            out.service.close_to_tray = value_truthy(v);
        }
    }

    if let Some(pl) = obj.get("player").and_then(Value::as_object) {
        if let Some(v) = pl.get("skin_id") {
            let s = truncate_chars(value_to_string(v).trim(), 120);
            out.player.skin_id = if s.is_empty() {
                "builtin".to_string()
            } else {
                s
            };
        }
        if let Some(v) = pl.get("bg_dim") {
            out.player.bg_dim = clamp_int(v, 82, 0, 100);
        }
        if let Some(v) = pl.get("cursor_size") {
            out.player.cursor_size = clamp_float(v, 1.0, 0.4, 2.2);
        }
        if let Some(v) = pl.get("default_speed") {
            out.player.default_speed = clamp_float(v, 0.5, 0.25, 1.5);
        }
        if let Some(v) = pl.get("music_volume") {
            out.player.music_volume = clamp_int(v, 45, 0, 100);
        }
        if let Some(v) = pl.get("hitsound_volume") {
            out.player.hitsound_volume = clamp_int(v, 65, 0, 100);
        }
        if let Some(v) = pl.get("audio_offset_ms") {
            out.player.audio_offset_ms = clamp_int(v, 0, -250, 250);
        }
        if let Some(v) = pl.get("cursor_trail") {
            out.player.cursor_trail = value_truthy(v);
        }
        if let Some(v) = pl.get("cursor_expand") {
            out.player.cursor_expand = value_truthy(v);
        }
        if let Some(v) = pl.get("follow_points") {
            out.player.follow_points = value_truthy(v);
        }
        if let Some(v) = pl.get("snaking_sliders") {
            out.player.snaking_sliders = value_truthy(v);
        }
        if let Some(v) = pl.get("hit_lighting") {
            out.player.hit_lighting = value_truthy(v);
        }
        if let Some(v) = pl.get("coach_overlay") {
            out.player.coach_overlay = value_truthy(v);
        }
    }

    if let Some(ob) = obj.get("onboarding").and_then(Value::as_object) {
        if let Some(v) = ob.get("completed") {
            out.onboarding.completed = value_truthy(v);
        }
        if let Some(v) = ob.get("version") {
            out.onboarding.version = clamp_int(v, 1, 1, 100);
        }
    }

    if let Some(ui) = obj.get("ui").and_then(Value::as_object) {
        if let Some(v) = ui.get("language") {
            let s = value_to_string(v).trim().to_lowercase();
            let lang_val = if s.is_empty() { "auto" } else { s.as_str() };
            if matches!(lang_val, "auto" | "en" | "ru") {
                out.ui.language = lang_val.to_string();
            }
        }
    }

    out
}

fn write_settings_file(data: &Settings, path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let serialized = serde_json::to_string_pretty(data)
        .map_err(std::io::Error::other)?;
    fs::write(&tmp, serialized)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn get_settings_with_db(path: Option<&Path>, db_path: Option<&Path>) -> Settings {
    let def_path = default_settings_path();
    let is_default = path.is_none() || path == Some(def_path.as_path());
    let target = path.unwrap_or(&def_path);

    let mut guard = settings_cache().lock();
    if is_default {
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
    }

    let base_defaults = default_settings_for_db(db_path);
    let cfg = if target.exists() {
        match fs::read_to_string(target)
            .ok()
            .and_then(|txt| serde_json::from_str::<Value>(&txt).ok())
        {
            Some(loaded) => {
                let mut sanitized = sanitize_settings(&loaded, Some(&base_defaults));
                if loaded
                    .as_object()
                    .is_some_and(|o| o.contains_key("workout") && !o.contains_key("farm"))
                {
                    sanitized.farm = FarmSettings::from_workout(&sanitized.workout);
                }
                sanitized
            }
            None => base_defaults,
        }
    } else {
        let _ = write_settings_file(&base_defaults, target);
        base_defaults
    };

    if is_default {
        *guard = Some(cfg.clone());
    }
    cfg
}

pub fn get_settings(path: Option<&Path>) -> Settings {
    get_settings_with_db(path, None)
}

pub fn save_settings_with_db(
    patch: &Value,
    path: Option<&Path>,
    db_path: Option<&Path>,
) -> Settings {
    let def_path = default_settings_path();
    let is_default = path.is_none() || path == Some(def_path.as_path());
    let target = path.unwrap_or(&def_path);

    let current = get_settings_with_db(Some(target), db_path);
    let merged = sanitize_settings(patch, Some(&current));

    let mut guard = settings_cache().lock();
    let _ = write_settings_file(&merged, target);
    if is_default {
        *guard = Some(merged.clone());
    }
    merged
}

pub fn save_settings(patch: &Value, path: Option<&Path>) -> Settings {
    save_settings_with_db(patch, path, None)
}

pub fn reset_settings_with_db(path: Option<&Path>, db_path: Option<&Path>) -> Settings {
    let def_path = default_settings_path();
    let is_default = path.is_none() || path == Some(def_path.as_path());
    let target = path.unwrap_or(&def_path);

    let fresh = default_settings_for_db(db_path);
    let mut guard = settings_cache().lock();
    let _ = write_settings_file(&fresh, target);
    if is_default {
        *guard = Some(fresh.clone());
    }
    fresh
}

pub fn reset_settings(path: Option<&Path>) -> Settings {
    reset_settings_with_db(path, None)
}

pub fn invalidate_cache() {
    *settings_cache().lock() = None;
}

// ---------- DYNAMIC ACCESSORS ----------
pub fn get_osu_dir_from(cfg: &Settings) -> PathBuf {
    expand_tilde(&cfg.paths.osu_dir)
}

pub fn get_osu_files_dir_from(cfg: &Settings) -> PathBuf {
    get_osu_dir_from(cfg).join("files")
}

pub fn get_client_realm_path_from(cfg: &Settings) -> PathBuf {
    get_osu_dir_from(cfg).join("client.realm")
}

pub fn get_osu_launcher_from(cfg: &Settings) -> String {
    let trimmed = cfg.paths.osu_launcher.trim();
    if trimmed.is_empty() {
        detect_osu_launcher()
    } else {
        trimmed.to_string()
    }
}

pub fn validate_environment(cfg: &Settings) -> EnvValidation {
    let osu_dir = get_osu_dir_from(cfg);
    let realm_path = osu_dir.join("client.realm");
    let files_dir = osu_dir.join("files");

    let launcher_cmd = cfg.paths.osu_launcher.trim().to_string();
    let (_, _, resolved_bin) = parse_launcher_command(&launcher_cmd);
    let launcher_ok = resolved_bin.is_some()
        || (IS_WINDOWS && (launcher_cmd.is_empty() || launcher_cmd.eq_ignore_ascii_case("auto")));

    let realm_exists = realm_path.exists();
    let realm_size_mb = if realm_exists {
        fs::metadata(&realm_path)
            .map(|m| ((m.len() as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0)
            .unwrap_or(0.0)
    } else {
        0.0
    };

    EnvValidation {
        platform: if IS_WINDOWS {
            "windows".to_string()
        } else {
            "linux".to_string()
        },
        osu_dir_exists: osu_dir.exists(),
        realm_exists,
        realm_size_mb,
        files_dir_exists: files_dir.exists(),
        launcher_ok,
        launcher_cmd,
    }
}

/// Resolve an osu! user ID, username, or profile URL via `osu.ppy.sh` without requiring OAuth.
pub async fn resolve_osu_profile(raw_input: &str, lang: Option<&str>) -> Value {
    let s = raw_input.trim();
    if s.is_empty() {
        return json!({
            "ok": false,
            "error": i18n::t_lang("be.settings.empty_query", lang, &[]),
        });
    }

    static URL_RE: OnceLock<Regex> = OnceLock::new();
    let url_re = URL_RE.get_or_init(|| Regex::new(r"(?i)osu\.ppy\.sh/users/([^/?#]+)").unwrap());
    let token_raw = url_re
        .captures(s)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .unwrap_or(s);
    let token = urlencoding::encode(token_raw);
    let url = format!("https://osu.ppy.sh/users/{token}/osu");

    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) osu-coach/3.0")
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            let err_s = err.to_string();
            return json!({
                "ok": false,
                "error": i18n::t_lang("be.settings.fetch_err", lang, &[("err", &err_s)]),
            });
        }
    };

    let resp = match client
        .get(&url)
        .header("Accept-Language", "en-US,en;q=0.9")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r,
        Ok(r) => {
            let err_s = format!("HTTP {}", r.status());
            return json!({
                "ok": false,
                "error": i18n::t_lang("be.settings.fetch_err", lang, &[("err", &err_s)]),
            });
        }
        Err(err) => {
            let err_s = err.to_string();
            return json!({
                "ok": false,
                "error": i18n::t_lang("be.settings.fetch_err", lang, &[("err", &err_s)]),
            });
        }
    };

    let body = match resp.text().await {
        Ok(b) => b,
        Err(err) => {
            let err_s = err.to_string();
            return json!({
                "ok": false,
                "error": i18n::t_lang("be.settings.fetch_err", lang, &[("err", &err_s)]),
            });
        }
    };

    parse_osu_profile_html(&body, lang)
}

pub fn parse_osu_profile_html(body: &str, lang: Option<&str>) -> Value {
    static DATA_RE: OnceLock<Regex> = OnceLock::new();
    static SCRIPT_RE: OnceLock<Regex> = OnceLock::new();

    let data_re = DATA_RE.get_or_init(|| Regex::new(r#"data-initial-data="([^"]+)""#).unwrap());
    let script_re = SCRIPT_RE.get_or_init(|| {
        Regex::new(r#"(?s)<script id="json-user" type="application/json">\s*(.*?)\s*</script>"#)
            .unwrap()
    });

    let mut found_user: Option<Value> = None;

    if let Some(caps) = data_re.captures(body) {
        if let Some(m) = caps.get(1) {
            let unescaped = html_escape::decode_html_entities(m.as_str());
            if let Ok(raw) = serde_json::from_str::<Value>(&unescaped) {
                let cand = raw.get("user").cloned().unwrap_or(raw);
                if cand.get("id").and_then(Value::as_i64).unwrap_or(0) > 0 {
                    found_user = Some(cand);
                }
            }
        }
    }

    if found_user.is_none() {
        if let Some(caps) = script_re.captures(body) {
            if let Some(m) = caps.get(1) {
                let unescaped = html_escape::decode_html_entities(m.as_str());
                if let Ok(cand) = serde_json::from_str::<Value>(&unescaped) {
                    if cand.get("id").and_then(Value::as_i64).unwrap_or(0) > 0 {
                        found_user = Some(cand);
                    }
                }
            }
        }
    }

    let Some(u) = found_user else {
        return json!({
            "ok": false,
            "error": i18n::t_lang("be.settings.not_found", lang, &[]),
        });
    };

    let stats = u.get("statistics").cloned().unwrap_or_else(|| json!({}));
    let pp_raw = stats.get("pp").and_then(Value::as_f64).unwrap_or(0.0);
    let pp = (pp_raw * 10.0).round() / 10.0;

    json!({
        "ok": true,
        "user_id": u.get("id").and_then(Value::as_i64).unwrap_or(0),
        "username": u.get("username").and_then(Value::as_str).unwrap_or(""),
        "country_code": u.get("country_code").and_then(Value::as_str).unwrap_or(""),
        "pp": pp,
        "global_rank": stats.get("global_rank").and_then(Value::as_i64).unwrap_or(0),
        "country_rank": stats.get("country_rank").and_then(Value::as_i64).unwrap_or(0),
    })
}
