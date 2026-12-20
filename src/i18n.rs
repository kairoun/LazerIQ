use std::collections::{BTreeMap, HashMap};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets;
use crate::config;
use crate::platform_utils::IS_WINDOWS;
use crate::settings;

pub const SUPPORTED_LANGUAGES: &[&str] = &["en", "ru"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocaleInfo {
    pub configured: String,
    pub detected: String,
    pub active: String,
    pub supported: Vec<String>,
}

type CacheKey = (PathBuf, String);
type CacheEntry = ((u128, u128), Arc<BTreeMap<String, String>>);

static BUNDLE_CACHE: OnceLock<Mutex<HashMap<CacheKey, CacheEntry>>> = OnceLock::new();

fn bundle_cache() -> &'static Mutex<HashMap<CacheKey, CacheEntry>> {
    BUNDLE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn is_supported_language(code: &str) -> bool {
    SUPPORTED_LANGUAGES.contains(&code)
}

/// Pure, testable OS language detector supporting both Windows UI lang IDs and POSIX locale env vars.
pub fn detect_system_language_with<F>(
    is_windows: bool,
    win_lang_id: Option<u16>,
    env_lookup: F,
) -> &'static str
where
    F: Fn(&str) -> Option<String>,
{
    if is_windows {
        if let Some(lang_id) = win_lang_id {
            // Primary language ID 0x19 == LANG_RUSSIAN (e.g. 0x0419 ru-RU)
            if (lang_id & 0x03FF) == 0x0019 {
                return "ru";
            }
            return "en";
        }
        for var in ["LANG", "LC_ALL", "LC_MESSAGES"] {
            if let Some(v) = env_lookup(var) {
                let low = v.trim().to_lowercase();
                if low.starts_with("ru") || low.starts_with("russian") {
                    return "ru";
                }
            }
        }
        return "en";
    }

    // POSIX precedence: LC_ALL > LC_MESSAGES > LANG > LANGUAGE
    for var in ["LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"] {
        let Some(raw) = env_lookup(var) else {
            continue;
        };
        let val = raw.trim();
        if val.is_empty() {
            continue;
        }
        let first = val.split(':').next().unwrap_or("").trim().to_lowercase();
        if first == "c" || first == "posix" || first.starts_with("c.") || first.starts_with("posix.") {
            return "en";
        }
        if first.starts_with("ru") {
            return "ru";
        }
        return "en";
    }

    "en"
}

#[cfg(windows)]
fn query_windows_ui_lang_id() -> Option<u16> {
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
    // SAFETY: Win32 GetUserDefaultUILanguage takes no parameters and has no preconditions.
    let id = unsafe { GetUserDefaultUILanguage() };
    if id != 0 {
        Some(id)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn query_windows_ui_lang_id() -> Option<u16> {
    None
}

pub fn detect_system_language() -> &'static str {
    detect_system_language_with(IS_WINDOWS, query_windows_ui_lang_id(), |k| env::var(k).ok())
}

pub fn normalize_configured_language(raw: &str) -> String {
    let val = raw.trim().to_lowercase();
    if val == "auto" || is_supported_language(&val) {
        val
    } else {
        "auto".to_string()
    }
}

pub fn get_configured_language_for(cfg: &settings::Settings) -> String {
    normalize_configured_language(&cfg.ui.language)
}

pub fn get_configured_language() -> String {
    let cfg = settings::get_settings(None);
    get_configured_language_for(&cfg)
}

pub fn get_active_language_for(cfg: &settings::Settings) -> String {
    let configured = get_configured_language_for(cfg);
    if is_supported_language(&configured) {
        configured
    } else {
        detect_system_language().to_string()
    }
}

pub fn get_active_language() -> String {
    let cfg = settings::get_settings(None);
    get_active_language_for(&cfg)
}

pub fn get_locale_info_for(cfg: &settings::Settings) -> LocaleInfo {
    let configured = get_configured_language_for(cfg);
    let detected = detect_system_language().to_string();
    let active = if configured == "auto" {
        detected.clone()
    } else {
        configured.clone()
    };
    LocaleInfo {
        configured,
        detected,
        active,
        supported: SUPPORTED_LANGUAGES.iter().map(|s| (*s).to_string()).collect(),
    }
}

pub fn get_locale_info() -> LocaleInfo {
    let cfg = settings::get_settings(None);
    get_locale_info_for(&cfg)
}

fn parse_flat_locale_json(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return out;
    };
    for (k, v) in map {
        match v {
            Value::String(s) => {
                out.insert(k, s);
            }
            Value::Number(n) => {
                out.insert(k, n.to_string());
            }
            Value::Bool(b) => {
                out.insert(k, b.to_string());
            }
            _ => {}
        }
    }
    out
}

pub fn get_bundle_in(locales_dir: &Path, lang: Option<&str>) -> Arc<BTreeMap<String, String>> {
    let active_fallback;
    let raw_code = match lang {
        Some(l) if !l.trim().is_empty() => l.trim(),
        _ => {
            active_fallback = get_active_language();
            &active_fallback
        }
    };
    let mut code = raw_code.to_lowercase();
    if !is_supported_language(&code) {
        code = "en".to_string();
    }

    let (en_txt, en_sig) = assets::read_locale_text(locales_dir, "en.json");
    let lang_file = format!("{code}.json");
    let (lang_txt, lang_sig) = if code == "en" {
        (None, en_sig)
    } else {
        assets::read_locale_text(locales_dir, &lang_file)
    };
    let sig = (en_sig, lang_sig);
    let cache_key = (locales_dir.to_path_buf(), code.clone());

    {
        let guard = bundle_cache().lock();
        if let Some((cached_sig, bundle)) = guard.get(&cache_key) {
            if *cached_sig == sig {
                return Arc::clone(bundle);
            }
        }
    }

    let mut merged = BTreeMap::new();
    if let Some(txt) = en_txt {
        merged.extend(parse_flat_locale_json(&txt));
    }
    if code != "en" {
        if let Some(txt) = lang_txt {
            merged.extend(parse_flat_locale_json(&txt));
        }
    }

    let arc = Arc::new(merged);
    bundle_cache().lock().insert(cache_key, (sig, Arc::clone(&arc)));
    arc
}

pub fn get_bundle(lang: Option<&str>) -> Arc<BTreeMap<String, String>> {
    get_bundle_in(&config::locales_dir(), lang)
}

pub fn invalidate_cache() {
    bundle_cache().lock().clear();
}

/// Format `{placeholder}` tokens safely without failing on missing or extra braces.
pub fn format_safe_template(tmpl: &str, args: &[(&str, &str)]) -> String {
    if args.is_empty() || !tmpl.contains('{') {
        return tmpl.to_string();
    }
    let mut out = String::with_capacity(tmpl.len() + 16);
    let bytes = tmpl.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(rel_end) = tmpl[i + 1..].find('}') {
                let end = i + 1 + rel_end;
                let token = &tmpl[i + 1..end];
                if !token.is_empty()
                    && token
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    if let Some((_, val)) = args.iter().find(|(k, _)| *k == token) {
                        out.push_str(val);
                    } else {
                        out.push('{');
                        out.push_str(token);
                        out.push('}');
                    }
                    i = end + 1;
                    continue;
                }
            }
        }
        let ch = tmpl[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn t_lang(key: &str, lang: Option<&str>, args: &[(&str, &str)]) -> String {
    let locales_dir = config::locales_dir();
    let bundle = get_bundle_in(&locales_dir, lang);
    let tmpl = if let Some(v) = bundle.get(key) {
        v.clone()
    } else {
        let en_bundle = get_bundle_in(&locales_dir, Some("en"));
        en_bundle
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    };
    format_safe_template(&tmpl, args)
}

pub fn t(key: &str, args: &[(&str, &str)]) -> String {
    t_lang(key, None, args)
}

/// Format miss count with native pluralization for English and Russian.
pub fn plural_misses(n: i64, lang: Option<&str>) -> String {
    let active_fallback;
    let code = match lang {
        Some(l) if !l.trim().is_empty() => l.trim().to_lowercase(),
        _ => {
            active_fallback = get_active_language();
            active_fallback
        }
    };
    let n_abs = n.unsigned_abs();
    let n_str = n_abs.to_string();
    if code == "ru" {
        let mod10 = n_abs % 10;
        let mod100 = n_abs % 100;
        if mod10 == 1 && mod100 != 11 {
            return t_lang("plural.miss_one", Some("ru"), &[("n", &n_str)]);
        }
        if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
            return t_lang("plural.miss_few", Some("ru"), &[("n", &n_str)]);
        }
        return t_lang("plural.miss_many", Some("ru"), &[("n", &n_str)]);
    }
    if n_abs == 1 {
        return t_lang("plural.miss_one", Some("en"), &[("n", &n_str)]);
    }
    t_lang("plural.miss_other", Some("en"), &[("n", &n_str)])
}
