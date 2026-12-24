use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Timelike, Utc};
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::db;
use crate::platform_utils::{clean_subprocess_env, copy_file_share_read};
use crate::pp_mods::{round1, round2, round3, round4};
use crate::skillset_tagger;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RealmSnapshot {
    pub beatmaps: Vec<Value>,
    pub collections: Vec<Value>,
    pub scores: Vec<Value>,
    #[serde(default)]
    pub stdout: String,
}

#[derive(Debug, Clone, Default)]
pub struct OnlineProfileAndTop {
    pub profile: Option<Value>,
    pub top100: Vec<Value>,
}

struct TempSyncDir {
    path: PathBuf,
}

impl TempSyncDir {
    fn create(prefix: &str) -> std::io::Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(1);
        let base = env::temp_dir();
        let pid = std::process::id();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = base.join(format!("{prefix}{pid}_{nanos}_{seq}"));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for TempSyncDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn rank_to_grade(rank_int: i64) -> &'static str {
    match rank_int {
        -1 => "F",
        0 => "D",
        1 => "C",
        2 => "B",
        3 => "A",
        4 => "S",
        5 => "SH",
        6 => "SS",
        7 => "SSH",
        _ => "A",
    }
}

pub fn grade_to_rank_int(grade: &str) -> i64 {
    match grade {
        "SS" | "X" => 6,
        "SSH" | "XH" => 7,
        "S" => 4,
        "SH" => 5,
        "A" => 3,
        "B" => 2,
        "C" => 1,
        "D" => 0,
        _ => 3,
    }
}

pub fn parse_lazer_mods(mods_raw: &str) -> String {
    let trimmed = mods_raw.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return "NM".to_string();
    }
    if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
        let mut acronyms = Vec::new();
        for item in arr {
            let acr = match item {
                Value::Object(map) => map
                    .get("acronym")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                Value::String(s) => s,
                other => other.to_string(),
            };
            if !acr.is_empty() && acr != "CL" {
                acronyms.push(acr);
            }
        }
        return if acronyms.is_empty() {
            "NM".to_string()
        } else {
            acronyms.join("")
        };
    }

    let cleaned: String = mods_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if cleaned.is_empty() {
        "NM".to_string()
    } else {
        cleaned
    }
}

/// Return `(n300, n100, n50, nmiss, slider_breaks)` from osu!lazer `Statistics` JSON.
pub fn parse_lazer_stats(stats_raw: &str) -> (i64, i64, i64, i64, i64) {
    if stats_raw.trim().is_empty() {
        return (0, 0, 0, 0, 0);
    }
    let Ok(Value::Object(d)) = serde_json::from_str::<Value>(stats_raw) else {
        return (0, 0, 0, 0, 0);
    };
    let get_i = |k: &str| -> i64 { d.get(k).and_then(Value::as_i64).unwrap_or(0) };
    let n300 = get_i("great") + get_i("perfect");
    let n100 = get_i("ok") + get_i("good");
    let n50 = get_i("meh");
    let nmiss = get_i("miss");
    let sb = get_i("large_tick_miss") + get_i("combo_break");
    (n300, n100, n50, nmiss, sb)
}

/// Parse an ISO-8601 / RFC-3339 timestamp (including .NET 7-digit fractional seconds),
/// truncating sub-microsecond digits to match Python's `parse_iso_dt`.
pub fn parse_iso_dt(dt_str: &str) -> Option<DateTime<FixedOffset>> {
    static FRAC_RE: OnceLock<Regex> = OnceLock::new();
    let re = FRAC_RE.get_or_init(|| Regex::new(r"(\.\d{6})\d+").unwrap());

    let normalized = dt_str.trim().replace('Z', "+00:00");
    let truncated = re.replace(&normalized, "$1");
    if let Ok(dt) = DateTime::parse_from_rfc3339(&truncated) {
        return Some(dt);
    }
    // Also support naive ISO timestamps (assume UTC) if ever encountered
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(&truncated, "%Y-%m-%dT%H:%M:%S%.f")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(&truncated, "%Y-%m-%d %H:%M:%S%.f"))
    {
        let utc_off = FixedOffset::east_opt(0)?;
        return Some(DateTime::from_naive_utc_and_offset(naive, utc_off));
    }
    None
}

/// Format `DateTime<FixedOffset>` identically to Python's `datetime.isoformat()`:
/// - Omits `.000000` when microseconds == 0
/// - Prints 6 microsecond digits when microseconds != 0
/// - Always uses `[+-]HH:MM` offset (never `Z`)
pub fn format_python_isoformat(dt: DateTime<FixedOffset>) -> String {
    let micros = dt.nanosecond() / 1_000;
    let date_time = dt.format("%Y-%m-%dT%H:%M:%S");
    let offset_secs = dt.offset().local_minus_utc();
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs_off = offset_secs.unsigned_abs();
    let off_h = abs_off / 3600;
    let off_m = (abs_off % 3600) / 60;

    if micros == 0 {
        format!("{date_time}{sign}{off_h:02}:{off_m:02}")
    } else {
        format!("{date_time}.{micros:06}{sign}{off_h:02}:{off_m:02}")
    }
}

/// Return timestamp in seconds as `f64` with microsecond precision (matching Python `datetime.timestamp()`).
fn dt_timestamp_f64(dt: &DateTime<FixedOffset>) -> f64 {
    let secs = dt.timestamp() as f64;
    let micros = (dt.nanosecond() / 1_000) as f64;
    secs + micros / 1_000_000.0
}

fn py_json_escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c if c.is_ascii() => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out.push('"');
    out
}

/// Format a string array identically to Python's `json.dumps(list_of_strings)` (`ensure_ascii=True`, `", "` separator).
fn format_py_json_str_list(val: Option<&Value>) -> String {
    let Some(Value::Array(items)) = val else {
        return "[]".to_string();
    };
    if items.is_empty() {
        return "[]".to_string();
    }
    let parts: Vec<String> = items
        .iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(py_json_escape_string(s)),
            _ => None,
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// Safely copy `client.realm` to a temporary directory and invoke `RealmBridge export-snapshot` via `tokio::process::Command`.
pub async fn export_realm_snapshot(
    realm_bridge_bin: &Path,
    realm_path: &Path,
    user_id: i64,
) -> Result<RealmSnapshot, String> {
    if !realm_path.exists() {
        return Err(format!("client.realm not found at {}", realm_path.display()));
    }
    if !realm_bridge_bin.exists() {
        return Err(format!(
            "RealmBridge binary not found at {}",
            realm_bridge_bin.display()
        ));
    }

    let tmp = TempSyncDir::create("osu_coach_realm_")
        .map_err(|e| format!("Failed to create temp dir: {e}"))?;
    let realm_copy = tmp.path.join("client.realm");
    copy_file_share_read(realm_path, &realm_copy)
        .map_err(|e| format!("Failed to copy client.realm: {e}"))?;

    let out_dir = tmp.path.join("out");
    fs::create_dir_all(&out_dir).map_err(|e| format!("Failed to create out dir: {e}"))?;

    let mut cmd = tokio::process::Command::new(realm_bridge_bin);
    cmd.arg("export-snapshot")
        .arg(&realm_copy)
        .arg(&out_dir)
        .arg(user_id.to_string())
        .env_clear()
        .envs(clean_subprocess_env(None));

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to execute RealmBridge: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "RealmBridge exited with {}: {} {}",
            output.status,
            stderr.trim(),
            stdout.trim()
        ));
    }

    let read_json_vec = |fname: &str| -> Result<Vec<Value>, String> {
        let p = out_dir.join(fname);
        let txt = fs::read_to_string(&p)
            .map_err(|e| format!("Failed to read {}: {e}", p.display()))?;
        serde_json::from_str::<Vec<Value>>(&txt)
            .map_err(|e| format!("Failed to parse {}: {e}", p.display()))
    };

    Ok(RealmSnapshot {
        beatmaps: read_json_vec("beatmaps.json")?,
        collections: read_json_vec("collections.json")?,
        scores: read_json_vec("scores.json")?,
        stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
    })
}

/// Best-effort fetch of public profile summary and top-100 plays from `osu.ppy.sh`.
pub async fn fetch_online_profile_and_top100(user_id: i64, timeout_secs: u64) -> Option<OnlineProfileAndTop> {
    if user_id <= 0 {
        return None;
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .user_agent("Mozilla/5.0 (X11; Linux x86_64) osu-coach/1.0")
        .build()
        .ok()?;

    let mut out = OnlineProfileAndTop::default();

    if let Ok(resp) = client
        .get(format!("https://osu.ppy.sh/users/{user_id}"))
        .send()
        .await
    {
        if let Ok(page) = resp.text().await {
            static DATA_RE: OnceLock<Regex> = OnceLock::new();
            let re = DATA_RE.get_or_init(|| Regex::new(r#"data-initial-data="([^"]+)""#).unwrap());
            if let Some(caps) = re.captures(&page) {
                if let Some(m) = caps.get(1) {
                    let unescaped = html_escape::decode_html_entities(m.as_str());
                    if let Ok(raw) = serde_json::from_str::<Value>(&unescaped) {
                        let profile = raw.get("user").cloned().unwrap_or(raw);
                        out.profile = Some(profile);
                    }
                }
            }
        }
    }

    if let Ok(resp2) = client
        .get(format!(
            "https://osu.ppy.sh/users/{user_id}/scores/best?mode=osu&limit=100"
        ))
        .send()
        .await
    {
        if let Ok(Value::Array(arr)) = resp2.json::<Value>().await {
            out.top100 = arr;
        }
    }

    if out.profile.is_none() && out.top100.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn val_str<'a>(obj: &'a Value, key: &str) -> &'a str {
    obj.get(key).and_then(Value::as_str).unwrap_or("")
}

fn val_i64(obj: &Value, key: &str) -> Option<i64> {
    obj.get(key).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
        }
    })
}

fn val_f64(obj: &Value, key: &str) -> Option<f64> {
    obj.get(key).and_then(|v| {
        if v.is_null() {
            None
        } else {
            v.as_f64()
        }
    })
}

/// Core synchronous import of a `RealmSnapshot` (+ optional online data) into SQLite.
/// Separated from async process/HTTP I/O so both live sync and unit tests run deterministically.
pub fn apply_realm_snapshot(
    conn: &Connection,
    snap: &RealmSnapshot,
    online: Option<&OnlineProfileAndTop>,
    user_id: i64,
    files_dir: &Path,
    session_gap_minutes: i64,
    lang: Option<&str>,
) -> Result<Value, String> {
    db::init_db(conn).map_err(|e| format!("DB init failed: {e}"))?;

    let mut hash_to_md5: HashMap<String, String> = HashMap::new();
    let mut oid_to_md5: HashMap<i64, String> = HashMap::new();
    let mut seen_md5: HashSet<String> = HashSet::new();

    struct BmInsert {
        md5: String,
        hash: String,
        bg_hash: String,
        audio_hash: String,
        online_id: i64,
        set_online_id: i64,
        artist: String,
        title: String,
        diff_name: String,
        creator: String,
        star_rating: f64,
        bpm: f64,
        ar: f64,
        cs: f64,
        od: f64,
        hp: f64,
        slider_mult: f64,
        length_ms: f64,
        total_objects: i64,
        user_tags_json: String,
        status: i64,
    }

    let mut bm_rows: Vec<BmInsert> = Vec::with_capacity(snap.beatmaps.len());
    for b in &snap.beatmaps {
        let md5 = val_str(b, "md5");
        let h = val_str(b, "hash");
        let oid = val_i64(b, "onlineId").unwrap_or(0);
        if !h.is_empty() && !md5.is_empty() {
            hash_to_md5.insert(h.to_string(), md5.to_string());
        }
        if oid > 0 && !md5.is_empty() {
            oid_to_md5.insert(oid, md5.to_string());
        }
        if md5.is_empty() || !seen_md5.insert(md5.to_string()) {
            continue;
        }

        // Match Python's `int(b.get("setOnlineId") or -1)` and `float(b.get("sliderMult") or 1.4)`
        let set_oid_raw = val_i64(b, "setOnlineId").unwrap_or(0);
        let set_online_id = if set_oid_raw == 0 { -1 } else { set_oid_raw };

        let slider_mult_raw = val_f64(b, "sliderMult").unwrap_or(0.0);
        let slider_mult = if slider_mult_raw == 0.0 {
            1.4
        } else {
            slider_mult_raw
        };

        let status = val_i64(b, "status").unwrap_or(0);

        bm_rows.push(BmInsert {
            md5: md5.to_string(),
            hash: h.to_string(),
            bg_hash: val_str(b, "bgHash").to_string(),
            audio_hash: val_str(b, "audioHash").to_string(),
            online_id: oid,
            set_online_id,
            artist: val_str(b, "artist").to_string(),
            title: val_str(b, "title").to_string(),
            diff_name: val_str(b, "diffName").to_string(),
            creator: val_str(b, "creator").to_string(),
            star_rating: val_f64(b, "starRating").unwrap_or(0.0),
            bpm: val_f64(b, "bpm").unwrap_or(0.0),
            ar: val_f64(b, "ar").unwrap_or(0.0),
            cs: val_f64(b, "cs").unwrap_or(0.0),
            od: val_f64(b, "od").unwrap_or(0.0),
            hp: val_f64(b, "hp").unwrap_or(0.0),
            slider_mult,
            length_ms: val_f64(b, "lengthMs").unwrap_or(0.0),
            total_objects: val_i64(b, "totalObjects").unwrap_or(0),
            user_tags_json: format_py_json_str_list(b.get("userTags")),
            status,
        });
    }

    // Ignore personal `*...` skillset collections from osu!lazer Realm so every user gets
    // identical, deterministic skillset tagging via LAZERIQ's local classifier (only non-`*`
    // user collections and exported `*coach/...` playlists are imported from Realm).
    let mut col_rows: Vec<(String, i64, i64)> = Vec::new();
    let mut bc_rows: Vec<(String, String)> = Vec::new();
    for col in &snap.collections {
        let cname = val_str(col, "name");
        if cname.is_empty() {
            continue;
        }
        if cname.starts_with('*') {
            continue;
        }
        let mut unique_md5s: Vec<String> = Vec::new();
        let mut seen_col_md5: HashSet<String> = HashSet::new();
        if let Some(Value::Array(arr)) = col.get("md5s") {
            for item in arr {
                if let Some(m) = item.as_str() {
                    if !m.is_empty() && seen_col_md5.insert(m.to_string()) {
                        unique_md5s.push(m.to_string());
                    }
                }
            }
        }
        col_rows.push((cname.to_string(), 0, unique_md5s.len() as i64));
        for m in unique_md5s {
            bc_rows.push((m, cname.to_string()));
        }
    }

    struct ScoreInsert {
        score_id: String,
        date_utc: String,
        md5: String,
        bm_hash: String,
        bm_online_id: i64,
        mods: String,
        mods_raw: String,
        acc: f64,
        pp: Option<f64>,
        rank_int: i64,
        grade: &'static str,
        max_combo: i64,
        total_score: i64,
        n300: i64,
        n100: i64,
        n50: i64,
        nmiss: i64,
        slider_breaks: i64,
        pauses_count: i64,
        replay_hash: Option<String>,
    }

    let mut sc_rows: Vec<ScoreInsert> = Vec::new();
    for s in &snap.scores {
        let bm_md5 = val_str(s, "bmMd5");
        let bm_hash = val_str(s, "bmHash");
        let bm_oid = val_i64(s, "bmOnlineId").unwrap_or(0);

        let resolved_md5 = if !bm_md5.is_empty() {
            bm_md5.to_string()
        } else if let Some(m) = hash_to_md5.get(bm_hash) {
            m.clone()
        } else if let Some(m) = oid_to_md5.get(&bm_oid) {
            m.clone()
        } else {
            continue;
        };

        let score_id = val_str(s, "scoreId");
        let date_utc = val_str(s, "date");
        if score_id.is_empty() || date_utc.is_empty() {
            continue;
        }

        let mods_raw = val_str(s, "mods").to_string();
        let mods = parse_lazer_mods(&mods_raw);
        let (n300, n100, n50, nmiss, sb) = parse_lazer_stats(val_str(s, "stats"));
        let rk = val_i64(s, "rank").unwrap_or(3);
        let grade = rank_to_grade(rk);
        let acc = val_f64(s, "acc").unwrap_or(0.0) * 100.0;
        let pp = val_f64(s, "pp");
        let replay_hash = s
            .get("replayHash")
            .and_then(Value::as_str)
            .map(String::from);

        sc_rows.push(ScoreInsert {
            score_id: score_id.to_string(),
            date_utc: date_utc.to_string(),
            md5: resolved_md5,
            bm_hash: bm_hash.to_string(),
            bm_online_id: bm_oid,
            mods,
            mods_raw,
            acc,
            pp,
            rank_int: rk,
            grade,
            max_combo: val_i64(s, "maxCombo").unwrap_or(0),
            total_score: val_i64(s, "totalScore").unwrap_or(0),
            n300,
            n100,
            n50,
            nmiss,
            slider_breaks: sb,
            pauses_count: val_i64(s, "pausesCount").unwrap_or(0),
            replay_hash,
        });
    }

    {
        let tx = conn
            .unchecked_transaction()
            .map_err(|e| format!("Transaction error: {e}"))?;

        {
            let mut bm_stmt = tx
                .prepare(
                    "INSERT OR REPLACE INTO beatmaps (
                        md5, hash, bg_hash, audio_hash, online_id, set_online_id, artist, title, diff_name, creator,
                        star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, user_tags_json, status
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .map_err(|e| e.to_string())?;
            for r in &bm_rows {
                bm_stmt
                    .execute(params![
                        r.md5,
                        r.hash,
                        r.bg_hash,
                        r.audio_hash,
                        r.online_id,
                        r.set_online_id,
                        r.artist,
                        r.title,
                        r.diff_name,
                        r.creator,
                        r.star_rating,
                        r.bpm,
                        r.ar,
                        r.cs,
                        r.od,
                        r.hp,
                        r.slider_mult,
                        r.length_ms,
                        r.total_objects,
                        r.user_tags_json,
                        r.status,
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }

        tx.execute(
            "DELETE FROM collections WHERE is_coach_tag = 0 OR LOWER(name) LIKE '*coach/%'",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM beatmap_collections WHERE collection_name NOT LIKE '*%' OR LOWER(collection_name) LIKE '*coach/%'",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "DELETE FROM beatmap_collections WHERE md5 NOT IN (SELECT md5 FROM beatmaps)",
            [],
        )
        .map_err(|e| e.to_string())?;

        {
            let mut col_stmt = tx
                .prepare("INSERT OR REPLACE INTO collections (name, is_coach_tag, map_count) VALUES (?, ?, ?)")
                .map_err(|e| e.to_string())?;
            for (name, is_coach, cnt) in &col_rows {
                col_stmt
                    .execute(params![name, is_coach, cnt])
                    .map_err(|e| e.to_string())?;
            }
        }

        {
            let mut bc_stmt = tx
                .prepare("INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, ?)")
                .map_err(|e| e.to_string())?;
            for (md5, cname) in &bc_rows {
                bc_stmt
                    .execute(params![md5, cname])
                    .map_err(|e| e.to_string())?;
            }
        }

        {
            let mut sc_stmt = tx
                .prepare(
                    "INSERT INTO scores (
                        score_id, date_utc, md5, bm_hash, bm_online_id, mods, mods_raw,
                        acc, pp, rank_int, grade, max_combo, total_score,
                        n300, n100, n50, nmiss, slider_breaks, pauses_count, replay_hash, source
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'local')
                    ON CONFLICT(score_id) DO UPDATE SET
                        acc=excluded.acc,
                        pp=COALESCE(excluded.pp, scores.pp),
                        mods=excluded.mods,
                        replay_hash=COALESCE(excluded.replay_hash, scores.replay_hash)",
                )
                .map_err(|e| e.to_string())?;
            for r in &sc_rows {
                sc_stmt
                    .execute(params![
                        r.score_id,
                        r.date_utc,
                        r.md5,
                        r.bm_hash,
                        r.bm_online_id,
                        r.mods,
                        r.mods_raw,
                        r.acc,
                        r.pp,
                        r.rank_int,
                        r.grade,
                        r.max_combo,
                        r.total_score,
                        r.n300,
                        r.n100,
                        r.n50,
                        r.nmiss,
                        r.slider_breaks,
                        r.pauses_count,
                        r.replay_hash,
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }

        tx.commit().map_err(|e| e.to_string())?;
    }

    let mut online_matched = 0usize;
    let mut profile_saved = false;

    if let Some(online_data) = online {
        if let Some(u) = &online_data.profile {
            let st = u.get("statistics").cloned().unwrap_or_else(|| json!({}));
            let fetched_at = Utc::now().to_rfc3339();
            let username = val_str(u, "username");
            let resolved_uid = val_i64(u, "id").filter(|&x| x > 0).unwrap_or(user_id);
            let country_code = val_str(u, "country_code");
            let pp = val_f64(&st, "pp").unwrap_or(0.0);
            let global_rank = val_i64(&st, "global_rank").unwrap_or(0);
            let country_rank = val_i64(&st, "country_rank").unwrap_or(0);
            let peak_rank = u
                .get("rank_highest")
                .and_then(|rh| val_i64(rh, "rank"))
                .unwrap_or(0);
            let hit_accuracy = val_f64(&st, "hit_accuracy").unwrap_or(0.0);
            let play_count = val_i64(&st, "play_count").unwrap_or(0);
            let play_hours = round1(val_f64(&st, "play_time").unwrap_or(0.0) / 3600.0);
            let max_combo = val_i64(&st, "maximum_combo").unwrap_or(0);
            let raw_json = json!({
                "grade_counts": st.get("grade_counts"),
                "level": st.get("level"),
                "join_date": u.get("join_date"),
            })
            .to_string();

            conn.execute(
                "INSERT INTO profile_snapshots (
                    fetched_at, username, user_id, country_code, pp, global_rank,
                    country_rank, peak_rank, hit_accuracy, play_count, play_hours, max_combo, raw_json
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                params![
                    fetched_at,
                    username,
                    resolved_uid,
                    country_code,
                    pp,
                    global_rank,
                    country_rank,
                    peak_rank,
                    hit_accuracy,
                    play_count,
                    play_hours,
                    max_combo,
                    raw_json,
                ],
            )
            .map_err(|e| e.to_string())?;
            profile_saved = true;
        }

        if !online_data.top100.is_empty() {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            // Heal any previously mis-attached Top-100 pp/rank on local scores before re-matching strictly
            tx.execute(
                "UPDATE scores SET pp = NULL, online_top_rank = NULL
                 WHERE source = 'local' AND online_top_rank IS NOT NULL",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute("UPDATE scores SET online_top_rank = NULL", [])
                .map_err(|e| e.to_string())?;

            for (idx, sc) in online_data.top100.iter().enumerate() {
                let bm = sc.get("beatmap").cloned().unwrap_or_else(|| json!({}));
                let bm_id = val_i64(&bm, "id").unwrap_or(0);
                let checksum = val_str(&bm, "checksum");
                let md5 = if !checksum.is_empty() {
                    checksum.to_string()
                } else if let Some(m) = oid_to_md5.get(&bm_id) {
                    m.clone()
                } else {
                    continue;
                };

                let pp = round2(val_f64(sc, "pp").unwrap_or(0.0));
                let acc = val_f64(sc, "accuracy").unwrap_or(0.0) * 100.0;
                let combo = val_i64(sc, "max_combo").unwrap_or(0);
                let stats = sc.get("statistics").cloned().unwrap_or_else(|| json!({}));
                let n300 = val_i64(&stats, "great")
                    .or_else(|| val_i64(&stats, "count_300"))
                    .unwrap_or(0);
                let n100 = val_i64(&stats, "ok")
                    .or_else(|| val_i64(&stats, "count_100"))
                    .unwrap_or(0);
                let n50 = val_i64(&stats, "meh")
                    .or_else(|| val_i64(&stats, "count_50"))
                    .unwrap_or(0);
                let nmiss = val_i64(&stats, "miss")
                    .or_else(|| val_i64(&stats, "count_miss"))
                    .unwrap_or(0);

                let mut mod_parts = Vec::new();
                if let Some(Value::Array(marr)) = sc.get("mods") {
                    for m in marr {
                        let acr = match m {
                            Value::Object(o) => o
                                .get("acronym")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string(),
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        if !acr.is_empty() && acr != "CL" {
                            mod_parts.push(acr);
                        }
                    }
                }
                let raw_mod_str = if mod_parts.is_empty() {
                    "NM".to_string()
                } else {
                    mod_parts.join("")
                };
                let (norm_online_mods, _) = crate::pp_mods::normalize_mods(&raw_mod_str);

                // Match ONLY a local score that genuinely corresponds to the same play
                // (same md5, same miss count, matching acc/combo within tight tolerance, and same mods).
                let existing_sid: Option<String> = {
                    let mut stmt = tx
                        .prepare(
                            "SELECT score_id, COALESCE(mods, 'NM')
                             FROM scores
                             WHERE source = 'local'
                               AND md5 = ?
                               AND ABS(acc - ?) <= 0.15
                               AND ABS(COALESCE(max_combo, 0) - ?) <= 2
                               AND COALESCE(nmiss, 0) = ?
                             ORDER BY ABS(acc - ?) + ABS(COALESCE(max_combo, 0) - ?) * 0.01 ASC",
                        )
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(params![md5, acc, combo, nmiss, acc, combo], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .map_err(|e| e.to_string())?;
                    let mut matched = None;
                    for item in rows.flatten() {
                        let (sid, local_mods) = item;
                        let (norm_local_mods, _) = crate::pp_mods::normalize_mods(&local_mods);
                        if norm_local_mods == norm_online_mods {
                            matched = Some(sid);
                            break;
                        }
                    }
                    matched
                };

                if let Some(sid) = existing_sid {
                    tx.execute(
                        "UPDATE scores SET pp = ?, online_top_rank = ? WHERE score_id = ?",
                        params![pp, (idx + 1) as i64, sid],
                    )
                    .map_err(|e| e.to_string())?;
                    online_matched += 1;
                } else {
                    let grade = sc
                        .get("rank")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("A");
                    let rk_int = grade_to_rank_int(grade);
                    let online_sid = match val_i64(sc, "id") {
                        Some(id) => format!("online_{id}"),
                        None => format!("online_{idx}"),
                    };
                    let date_str = sc
                        .get("ended_at")
                        .and_then(Value::as_str)
                        .or_else(|| sc.get("created_at").and_then(Value::as_str))
                        .map(String::from)
                        .unwrap_or_else(|| Utc::now().to_rfc3339());
                    let acc_round4 = round4(acc);

                    tx.execute(
                        "INSERT OR REPLACE INTO scores (
                            score_id, date_utc, md5, bm_online_id, mods, acc, pp, online_top_rank,
                            rank_int, grade, max_combo, n300, n100, n50, nmiss, source
                        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'online')",
                        params![
                            online_sid,
                            date_str,
                            md5,
                            bm_id,
                            norm_online_mods,
                            acc_round4,
                            pp,
                            (idx + 1) as i64,
                            rk_int,
                            grade,
                            combo,
                            n300,
                            n100,
                            n50,
                            nmiss,
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                    online_matched += 1;
                }
            }
            tx.commit().map_err(|e| e.to_string())?;
        }
    }

    let mut auto_tagged = 0i64;
    if !bm_rows.is_empty() {
        let overwrite = skillset_tagger::needs_retag(conn);
        if let Ok(tag_res) =
            skillset_tagger::tag_beatmaps_locally(conn, files_dir, lang, overwrite)
        {
            auto_tagged = tag_res
                .get("classified")
                .and_then(Value::as_i64)
                .unwrap_or(0);
        }
    }

    let sessions_count =
        rebuild_sessions(conn, session_gap_minutes).map_err(|e| e.to_string())?;

    Ok(json!({
        "beatmaps": bm_rows.len(),
        "collections": col_rows.len(),
        "scores_imported": sc_rows.len(),
        "online_top100_matched": online_matched,
        "profile_saved": profile_saved,
        "sessions_rebuilt": sessions_count,
        "auto_tagged": auto_tagged,
    }))
}

/// Full async sync workflow: exports `client.realm` via `RealmBridge`, optionally fetches online profile/top-100,
/// imports into SQLite, auto-tags skillsets if needed, and rebuilds sessions.
pub async fn sync_from_realm(
    db_path: &Path,
    realm_bridge_bin: &Path,
    realm_path: &Path,
    files_dir: &Path,
    user_id: i64,
    online_sync_enabled: bool,
    fetch_online_requested: Option<bool>,
    session_gap_minutes: i64,
    lang: Option<&str>,
) -> Result<Value, String> {
    let do_online = match fetch_online_requested {
        None => online_sync_enabled,
        Some(req) => req && online_sync_enabled,
    } && user_id > 0;

    let snap = export_realm_snapshot(realm_bridge_bin, realm_path, user_id).await?;
    let online = if do_online {
        fetch_online_profile_and_top100(user_id, 12).await
    } else {
        None
    };

    let db_path_owned = db_path.to_path_buf();
    let files_dir_owned = files_dir.to_path_buf();
    let lang_owned = lang.map(String::from);

    tokio::task::spawn_blocking(move || {
        let conn = db::get_conn(Some(&db_path_owned))
            .map_err(|e| format!("Failed to open SQLite DB: {e}"))?;
        apply_realm_snapshot(
            &conn,
            &snap,
            online.as_ref(),
            user_id,
            &files_dir_owned,
            session_gap_minutes,
            lang_owned.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("Sync worker task panicked: {e}"))?
}

/// Return active gameplay seconds for one completed beatmap play, accounting for DT/HT speed mods.
pub fn effective_score_play_sec(length_ms: Option<f64>, mods: Option<&str>) -> f64 {
    let mut base_sec = match length_ms {
        Some(ms) if ms > 5000.0 => ms / 1000.0,
        _ => 120.0,
    };
    let up = mods.unwrap_or("").to_uppercase();
    if up.contains("DT") || up.contains("NC") {
        base_sec /= 1.5;
    } else if up.contains("HT") || up.contains("DC") {
        base_sec /= 0.75;
    }
    base_sec.clamp(10.0, 3600.0)
}

/// Segment chronological local scores into gaming sessions and compute gameplay duration & fatigue metrics.
pub fn rebuild_sessions(conn: &Connection, gap_minutes: i64) -> rusqlite::Result<usize> {
    #[derive(Clone)]
    struct LocalScoreRow {
        score_id: String,
        date_utc: String,
        md5: String,
        mods: String,
        acc: f64,
        rank_int: i64,
        sr: f64,
        length_ms: f64,
        ur: Option<f64>,
    }

    let rows: Vec<LocalScoreRow> = {
        let mut stmt = conn.prepare(
            "SELECT s.score_id, s.date_utc, s.md5, COALESCE(s.mods, 'NM'), COALESCE(s.acc, 0.0), COALESCE(s.rank_int, 0),
                    COALESCE(b.star_rating, 0.0) AS sr,
                    COALESCE(b.length_ms, 0.0) AS length_ms,
                    ra.ur AS ur
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.md5
             LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
             WHERE s.source = 'local'
             ORDER BY s.date_utc ASC",
        )?;
        let iter = stmt.query_map([], |r| {
            Ok(LocalScoreRow {
                score_id: r.get(0)?,
                date_utc: r.get(1)?,
                md5: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                mods: r.get(3)?,
                acc: r.get(4)?,
                rank_int: r.get(5)?,
                sr: r.get(6)?,
                length_ms: r.get(7)?,
                ur: r.get(8)?,
            })
        })?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item?);
        }
        out
    };

    // Preserve exact insertion order per md5 so dominant_collection ties match Python's Counter.most_common(1)
    let mut col_map: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut col_stmt = conn.prepare(
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'",
        )?;
        let iter = col_stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for item in iter.flatten() {
            col_map.entry(item.0).or_default().push(item.1);
        }
    }

    // Load non-pass live_attempts: (start_ts, end_ts, md5, play_sec)
    let mut nonpass_attempts: Vec<(f64, f64, String, f64)> = Vec::new();
    {
        let mut has_play_sec = false;
        if let Ok(mut ti) = conn.prepare("PRAGMA table_info(live_attempts)") {
            if let Ok(cols) = ti.query_map([], |r| r.get::<_, String>(1)) {
                for c in cols.flatten() {
                    if c == "play_sec" {
                        has_play_sec = true;
                        break;
                    }
                }
            }
        }
        let ps_expr = if has_play_sec {
            "COALESCE(la.play_sec, 0.0)"
        } else {
            "0.0"
        };
        let la_sql = format!(
            "SELECT la.started_at, la.ended_at, COALESCE(la.md5, ''), COALESCE(la.mods, 'NM'),
                    COALESCE(la.progress_pct, 0.0), {ps_expr}, COALESCE(b.length_ms, 0.0)
             FROM live_attempts la
             LEFT JOIN beatmaps b ON b.md5 = la.md5
             WHERE la.outcome IN ('retry', 'quit', 'fail')
             ORDER BY la.started_at ASC"
        );
        if let Ok(mut la_stmt) = conn.prepare(&la_sql) {
            if let Ok(iter) = la_stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, f64>(5)?,
                    r.get::<_, f64>(6)?,
                ))
            }) {
                for item in iter.flatten() {
                    let (started_at, ended_at, md5, mods, progress_pct, play_sec_col, length_ms) = item;
                    let Some(t0) = parse_iso_dt(&started_at) else {
                        continue;
                    };
                    let t0_ts = dt_timestamp_f64(&t0);
                    let eff_full = effective_score_play_sec(Some(length_ms), Some(&mods));
                    let prog = progress_pct.clamp(0.0, 100.0);
                    let end_ts = ended_at
                        .as_deref()
                        .and_then(parse_iso_dt)
                        .map(|d| dt_timestamp_f64(&d))
                        .unwrap_or(t0_ts);

                    let mut ps = play_sec_col;
                    if ps <= 0.0 {
                        let wall_ps = (end_ts - t0_ts).max(0.0);
                        let prog_ps = if prog > 0.0 {
                            eff_full * (prog / 100.0)
                        } else {
                            0.0
                        };
                        if wall_ps > 0.0 && prog_ps > 0.0 {
                            ps = wall_ps.min(prog_ps * 1.15 + 5.0);
                        } else {
                            ps = wall_ps.max(prog_ps);
                        }
                    }
                    ps = ps.clamp(0.0, (eff_full * 1.05).min(900.0));
                    if ps >= 3.0 {
                        nonpass_attempts.push((t0_ts, end_ts, md5, ps));
                    }
                }
            }
        }
    }

    if rows.is_empty() {
        return Ok(0);
    }

    let mut groups: Vec<Vec<(LocalScoreRow, DateTime<FixedOffset>)>> = Vec::new();
    let mut cur: Vec<(LocalScoreRow, DateTime<FixedOffset>)> = Vec::new();
    let gap_sec = (gap_minutes as f64) * 60.0;

    for row in rows {
        let Some(dt) = parse_iso_dt(&row.date_utc) else {
            continue;
        };
        if let Some((_, last_dt)) = cur.last() {
            let diff_sec = dt_timestamp_f64(&dt) - dt_timestamp_f64(last_dt);
            if diff_sec > gap_sec {
                groups.push(std::mem::take(&mut cur));
            }
        }
        cur.push((row, dt));
    }
    if !cur.is_empty() {
        groups.push(cur);
    }

    let mut la_idx = 0usize;
    let la_len = nonpass_attempts.len();

    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM sessions", [])?;
    tx.execute("UPDATE scores SET session_id = NULL", [])?;

    {
        let mut ins_sess = tx.prepare(
            "INSERT INTO sessions (
                session_id, started_at, ended_at, duration_min, plays_count,
                avg_sr, avg_acc, avg_ur, s_ranks, dominant_collection,
                fatigue_ur_delta, fatigue_acc_delta
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        let mut upd_score =
            tx.prepare("UPDATE scores SET session_id = ? WHERE score_id = ?")?;

        for (idx, grp) in groups.iter().enumerate() {
            let sess_id = (idx + 1) as i64;
            let start_dt = grp.first().unwrap().1;
            let end_dt = grp.last().unwrap().1;

            let mut gameplay_sec: f64 = grp
                .iter()
                .map(|(r, _)| effective_score_play_sec(Some(r.length_ms), Some(&r.mods)))
                .sum();

            let mut score_times_by_md5: HashMap<&str, Vec<f64>> = HashMap::new();
            for (r, dt) in grp {
                score_times_by_md5
                    .entry(r.md5.as_str())
                    .or_default()
                    .push(dt_timestamp_f64(dt));
            }

            let win_lo = dt_timestamp_f64(&start_dt) - 180.0;
            let win_hi = dt_timestamp_f64(&end_dt) + 180.0;
            while la_idx < la_len && nonpass_attempts[la_idx].0 < win_lo {
                la_idx += 1;
            }
            let mut j = la_idx;
            while j < la_len && nonpass_attempts[j].0 <= win_hi {
                let (la_t0_ts, la_end_ts, ref la_md5, la_ps) = nonpass_attempts[j];
                let already_saved = score_times_by_md5
                    .get(la_md5.as_str())
                    .map(|times| {
                        times
                            .iter()
                            .any(|&st| (st - la_end_ts).abs() <= 75.0 || (st - la_t0_ts).abs() <= 75.0)
                    })
                    .unwrap_or(false);
                if !already_saved {
                    gameplay_sec += la_ps;
                }
                j += 1;
            }

            let dur_min = (gameplay_sec / 60.0).max(0.5);
            let n = grp.len();
            let n_f = n as f64;
            let avg_sr = grp.iter().map(|(r, _)| r.sr).sum::<f64>() / n_f;
            let avg_acc = grp.iter().map(|(r, _)| r.acc).sum::<f64>() / n_f;
            let s_ranks = grp.iter().filter(|(r, _)| r.rank_int >= 4).count() as i64;

            let urs: Vec<f64> = grp
                .iter()
                .filter_map(|(r, _)| r.ur.filter(|&u| (20.0..=350.0).contains(&u)))
                .collect();
            let avg_ur = if urs.is_empty() {
                None
            } else {
                Some(round1(urs.iter().sum::<f64>() / (urs.len() as f64)))
            };

            // Insertion-ordered counter matching Python Counter.most_common(1)
            let mut col_order: Vec<&str> = Vec::new();
            let mut col_counts: HashMap<&str, usize> = HashMap::new();
            for (r, _) in grp {
                if let Some(cols) = col_map.get(&r.md5) {
                    for c in cols {
                        if !c.starts_with("*low-star") {
                            let entry = col_counts.entry(c.as_str()).or_insert_with(|| {
                                col_order.push(c.as_str());
                                0
                            });
                            *entry += 1;
                        }
                    }
                }
            }
            let dom_col = col_order
                .iter()
                .copied()
                .max_by(|a, b| {
                    let ca = col_counts.get(a).copied().unwrap_or(0);
                    let cb = col_counts.get(b).copied().unwrap_or(0);
                    // Note: max_by returns the *later* element on Equal in Rust, so reverse Equal to pick first-seen!
                    match ca.cmp(&cb) {
                        std::cmp::Ordering::Equal => std::cmp::Ordering::Greater,
                        other => other,
                    }
                })
                .unwrap_or("");

            let mut fat_acc: Option<f64> = None;
            let mut fat_ur: Option<f64> = None;
            if n >= 6 {
                let k1 = 2usize.max((n_f * 0.4) as usize);
                let k2 = 2usize.max((n_f * 0.3) as usize);
                let early_acc = grp[..k1].iter().map(|(r, _)| r.acc).sum::<f64>() / (k1 as f64);
                let late_acc = grp[n - k2..].iter().map(|(r, _)| r.acc).sum::<f64>() / (k2 as f64);
                fat_acc = Some(round3(late_acc - early_acc));

                let e_urs: Vec<f64> = grp[..k1]
                    .iter()
                    .filter_map(|(r, _)| r.ur.filter(|&u| (20.0..=350.0).contains(&u)))
                    .collect();
                let l_urs: Vec<f64> = grp[n - k2..]
                    .iter()
                    .filter_map(|(r, _)| r.ur.filter(|&u| (20.0..=350.0).contains(&u)))
                    .collect();
                if e_urs.len() >= 2 && l_urs.len() >= 2 {
                    let e_avg = e_urs.iter().sum::<f64>() / (e_urs.len() as f64);
                    let l_avg = l_urs.iter().sum::<f64>() / (l_urs.len() as f64);
                    fat_ur = Some(round2(l_avg - e_avg));
                }
            }

            ins_sess.execute(params![
                sess_id,
                format_python_isoformat(start_dt),
                format_python_isoformat(end_dt),
                round1(dur_min),
                n as i64,
                round2(avg_sr),
                round2(avg_acc),
                avg_ur,
                s_ranks,
                dom_col,
                fat_ur,
                fat_acc,
            ])?;

            for (r, _) in grp {
                upd_score.execute(params![sess_id, r.score_id])?;
            }
        }
    }

    tx.commit()?;
    Ok(groups.len())
}
