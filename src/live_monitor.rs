use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::analytics::{self, AnalyticsI18n};
use crate::db;
use crate::i18n;
use crate::pp_mods::{py_round, round1, round2};
use crate::replay_analyzer;
use crate::settings;
use crate::sync::{self, format_python_isoformat, parse_iso_dt};
use crate::tosu_manager::TosuManager;

const NON_MANUAL_MODS: &[&str] = &[
    "AT",
    "CN",
    "RX",
    "AP",
    "AUTO",
    "CINEMA",
    "RELAX",
    "AUTOPILOT",
];

fn fmt_utc(dt: DateTime<Utc>) -> String {
    format_python_isoformat(dt.fixed_offset())
}

fn parse_utc(s: &str) -> Option<DateTime<Utc>> {
    parse_iso_dt(s).map(|d| d.with_timezone(&Utc))
}

fn map_tosu_state(num: i64, name: &str) -> &'static str {
    let low = name.to_lowercase();
    if low.contains("replay") || low.contains("watch") || low.contains("spec") {
        return "replay";
    }
    if low.contains("result") || low.contains("ranking") {
        return "results";
    }
    match num {
        0 => "menu",
        1 => "editing",
        2 => "playing",
        3 => "exit",
        4 => "select_edit",
        5 | 13 => "song_select",
        7 | 14 => "results",
        11 | 12 => "multiplayer",
        15 => "replay",
        _ => "menu",
    }
}

#[derive(Debug, Clone)]
struct ActiveAttempt {
    started_at: String,
    md5: String,
    title: String,
    diff_name: String,
    artist: String,
    mods: String,
    progress_pct: f64,
    live_acc: f64,
    live_ur: Option<f64>,
    misses: i64,
    n300: i64,
    n100: i64,
    n50: i64,
    max_combo: i64,
    pp: f64,
    pp_fc: f64,
    star_rating: f64,
    bpm: f64,
    last_hp: f64,
    failed: bool,
    engaged: bool,
    active_play_sec: f64,
    max_map_sec: f64,
    last_frame_now: DateTime<Utc>,
    play_sec: f64,
}

#[derive(Debug, Clone)]
struct BeatmapMetaCache {
    artist: String,
    bpm: Option<f64>,
    ar: Option<f64>,
    cs: Option<f64>,
    od: Option<f64>,
    hp: Option<f64>,
    length_ms: Option<f64>,
    star_rating: Option<f64>,
    collections: Vec<String>,
}

struct LiveInner {
    tosu_connected: bool,
    game_state: String,
    current_map: Value,
    current_play: Value,
    hit_errors: Vec<f64>,

    active_attempt: Option<ActiveAttempt>,
    watching_replay: bool,
    entered_from_results: bool,
    last_play_time_ms: f64,
    last_play_hits: i64,
    session_started_at: Option<DateTime<Utc>>,
    last_activity_at: Option<DateTime<Utc>>,
    session_gameplay_sec: f64,
    session_attempts: VecDeque<Value>,

    pending_sync_at: Option<Instant>,
    sync_retries_left: i32,
    expected_min_scores: i64,
    last_realm_mtime: f64,
    auto_sync_busy: bool,
    last_auto_sync: Option<String>,
    auto_sync_seq: i64,
    last_synced_score: Option<Value>,

    peak_window: Value,
    bm_cache: HashMap<String, BeatmapMetaCache>,
}

pub struct LiveMonitor {
    pub tosu: Arc<TosuManager>,
    pub db_path: PathBuf,
    pub settings_path: PathBuf,
    pub locales_dir: PathBuf,
    pub realm_bridge_bin: PathBuf,
    running: AtomicBool,
    inner: Mutex<LiveInner>,
    last_broadcast_payload: Mutex<String>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    ws_tx: broadcast::Sender<String>,
}

impl LiveMonitor {
    pub fn new(
        tosu: Arc<TosuManager>,
        db_path: PathBuf,
        settings_path: PathBuf,
        locales_dir: PathBuf,
        realm_bridge_bin: PathBuf,
    ) -> Self {
        let cfg = settings::get_settings_with_db(Some(&settings_path), Some(&db_path));
        let lang = i18n::get_active_language_for(&cfg);
        let waiting_reason = Self::translate_in(&locales_dir, &lang, "be.live.waiting_peak", &[]);
        let last_realm_mtime = Self::get_realm_mtime_for(&settings_path, &db_path);
        let (ws_tx, _) = broadcast::channel(64);

        let inner = LiveInner {
            tosu_connected: false,
            game_state: "offline".to_string(),
            current_map: json!({}),
            current_play: json!({}),
            hit_errors: Vec::new(),
            active_attempt: None,
            watching_replay: false,
            entered_from_results: false,
            last_play_time_ms: 0.0,
            last_play_hits: 0,
            session_started_at: None,
            last_activity_at: None,
            session_gameplay_sec: 0.0,
            session_attempts: VecDeque::with_capacity(150),
            pending_sync_at: None,
            sync_retries_left: 0,
            expected_min_scores: 0,
            last_realm_mtime,
            auto_sync_busy: false,
            last_auto_sync: None,
            auto_sync_seq: 0,
            last_synced_score: None,
            peak_window: json!({
                "warmup_end": 15,
                "peak_end": 55,
                "scale_max": 90,
                "source": "fallback",
                "sessions_analyzed": 0,
                "peak_bucket": Value::Null,
                "peak_acc": Value::Null,
                "peak_misses": Value::Null,
                "reason": waiting_reason,
            }),
            bm_cache: HashMap::new(),
        };

        Self {
            tosu,
            db_path,
            settings_path,
            locales_dir,
            realm_bridge_bin,
            running: AtomicBool::new(false),
            inner: Mutex::new(inner),
            last_broadcast_payload: Mutex::new(String::new()),
            tasks: Mutex::new(Vec::new()),
            ws_tx,
        }
    }

    fn translate_in(locales_dir: &Path, lang: &str, key: &str, args: &[(&str, &str)]) -> String {
        let bundle = i18n::get_bundle_in(locales_dir, Some(lang));
        let tmpl = if let Some(v) = bundle.get(key) {
            v.clone()
        } else {
            i18n::get_bundle_in(locales_dir, Some("en"))
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_string())
        };
        i18n::format_safe_template(&tmpl, args)
    }

    fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let cfg = self.load_settings();
        let lang = i18n::get_active_language_for(&cfg);
        Self::translate_in(&self.locales_dir, &lang, key, args)
    }

    fn load_settings(&self) -> settings::Settings {
        settings::get_settings_with_db(Some(&self.settings_path), Some(&self.db_path))
    }

    fn open_db(&self) -> Option<Connection> {
        let conn = db::get_conn(Some(&self.db_path)).ok()?;
        db::init_db(&conn).ok()?;
        Some(conn)
    }

    fn get_realm_mtime_for(settings_path: &Path, db_path: &Path) -> f64 {
        let cfg = settings::get_settings_with_db(Some(settings_path), Some(db_path));
        let rpath = settings::get_client_realm_path_from(&cfg);
        let mut mt = 0.0_f64;
        let mut lock_name = rpath.as_os_str().to_os_string();
        lock_name.push(".lock");
        let lock_path = PathBuf::from(lock_name);
        for p in [rpath, lock_path] {
            if let Ok(meta) = fs::metadata(&p) {
                if let Ok(modified) = meta.modified() {
                    if let Ok(dur) = modified.duration_since(UNIX_EPOCH) {
                        mt = mt.max(dur.as_secs_f64());
                    }
                }
            }
        }
        mt
    }

    fn get_realm_mtime(&self) -> f64 {
        Self::get_realm_mtime_for(&self.settings_path, &self.db_path)
    }

    fn current_local_score_count(&self) -> i64 {
        let Some(conn) = self.open_db() else {
            return 0;
        };
        conn.query_row(
            "SELECT COUNT(*) FROM scores WHERE source = 'local'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
    }

    pub fn is_tosu_connected(&self) -> bool {
        self.inner.lock().tosu_connected
    }

    pub fn game_state(&self) -> String {
        self.inner.lock().game_state.clone()
    }

    pub fn subscribe_ws(&self) -> broadcast::Receiver<String> {
        self.ws_tx.subscribe()
    }

    pub fn has_ws_clients(&self) -> bool {
        self.ws_tx.receiver_count() > 0
    }

    pub fn broadcast_now(&self) {
        if self.ws_tx.receiver_count() == 0 {
            return;
        }
        let snap = self.get_snapshot();
        let mut fingerprint_val = snap.clone();
        if let Some(obj) = fingerprint_val.as_object_mut() {
            obj.remove("ts");
        }
        let fingerprint = fingerprint_val.to_string();
        {
            let mut last = self.last_broadcast_payload.lock();
            if *last == fingerprint {
                return;
            }
            *last = fingerprint;
        }
        let _ = self.ws_tx.send(snap.to_string());
    }

    pub fn refresh_peak_window(&self) -> Value {
        let cfg = self.load_settings();
        let lang = i18n::get_active_language_for(&cfg);
        let i18n_ctx = AnalyticsI18n {
            locales_dir: &self.locales_dir,
            lang: &lang,
        };
        if let Some(conn) = self.open_db() {
            if let Ok(pw) = analytics::compute_personal_peak_window(&conn, 120, &i18n_ctx) {
                self.inner.lock().peak_window = pw.clone();
                return pw;
            }
        }
        self.inner.lock().peak_window.clone()
    }

    pub fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        self.load_recent_attempts_from_db();
        self.refresh_peak_window();

        let mut handles = self.tasks.lock();
        let m1 = Arc::clone(self);
        handles.push(tokio::spawn(async move { m1.tosu_v2_loop().await }));
        let m2 = Arc::clone(self);
        handles.push(tokio::spawn(async move { m2.tosu_precise_loop().await }));
        let m3 = Arc::clone(self);
        handles.push(tokio::spawn(async move { m3.realm_watcher_loop().await }));
        let m4 = Arc::clone(self);
        handles.push(tokio::spawn(async move { m4.broadcast_loop().await }));
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        let mut handles = self.tasks.lock();
        for h in handles.drain(..) {
            h.abort();
        }
    }

    fn speed_mult_from_mods(mods_str: &str) -> f64 {
        let up = mods_str.to_uppercase();
        if up.contains("DT") || up.contains("NC") {
            1.5
        } else if up.contains("HT") || up.contains("DC") {
            0.75
        } else {
            1.0
        }
    }

    fn estimate_attempt_play_sec(att: &Value) -> f64 {
        if let Some(ps) = att.get("play_sec").and_then(Value::as_f64) {
            if ps > 0.0 {
                return ps.clamp(1.0, 3600.0);
            }
        }
        let s0 = att.get("started_at").and_then(Value::as_str);
        let s1 = att.get("ended_at").and_then(Value::as_str);
        if let (Some(a), Some(b)) = (s0, s1) {
            if let (Some(t0), Some(t1)) = (parse_utc(a), parse_utc(b)) {
                let sec = (t1 - t0).num_milliseconds() as f64 / 1000.0;
                return sec.clamp(1.0, 900.0);
            }
        }
        0.0
    }

    fn load_recent_attempts_from_db(&self) {
        let Some(conn) = self.open_db() else {
            return;
        };
        let cutoff = fmt_utc(Utc::now() - ChronoDuration::hours(6));
        let mut stmt = match conn.prepare(
            "SELECT id, started_at, ended_at, md5, title, diff_name, artist, mods, outcome,
                    progress_pct, live_acc, live_ur, misses, max_combo, pp, pp_fc,
                    star_rating, bpm, n300, n100, n50, play_sec
             FROM live_attempts
             WHERE started_at >= ?
             ORDER BY id DESC LIMIT 80",
        ) {
            Ok(s) => s,
            Err(_) => return,
        };

        let rows: Vec<Value> = stmt
            .query_map([&cutoff], |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "started_at": r.get::<_, Option<String>>(1)?,
                    "ended_at": r.get::<_, Option<String>>(2)?,
                    "md5": r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    "title": r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    "diff_name": r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    "artist": r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    "mods": r.get::<_, Option<String>>(7)?.unwrap_or_else(|| "NM".to_string()),
                    "outcome": r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                    "progress_pct": r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                    "live_acc": r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                    "live_ur": r.get::<_, Option<f64>>(11)?,
                    "misses": r.get::<_, Option<i64>>(12)?.unwrap_or(0),
                    "max_combo": r.get::<_, Option<i64>>(13)?.unwrap_or(0),
                    "pp": r.get::<_, Option<f64>>(14)?.unwrap_or(0.0),
                    "pp_fc": r.get::<_, Option<f64>>(15)?,
                    "star_rating": r.get::<_, Option<f64>>(16)?.unwrap_or(0.0),
                    "bpm": r.get::<_, Option<f64>>(17)?.unwrap_or(0.0),
                    "n300": r.get::<_, Option<i64>>(18)?.unwrap_or(0),
                    "n100": r.get::<_, Option<i64>>(19)?.unwrap_or(0),
                    "n50": r.get::<_, Option<i64>>(20)?.unwrap_or(0),
                    "play_sec": r.get::<_, Option<f64>>(21)?.unwrap_or(0.0),
                }))
            })
            .ok()
            .map(|it| it.flatten().collect())
            .unwrap_or_default();

        let gap_sec = self.load_settings().live.session_gap_minutes as f64 * 60.0;
        let mut inner = self.inner.lock();
        inner.session_attempts.clear();
        for r in rows.iter().take(40).rev() {
            inner.session_attempts.push_back(r.clone());
        }
        inner.session_gameplay_sec = 0.0;
        inner.session_started_at = None;
        inner.last_activity_at = None;

        if let Some(first_row) = rows.first() {
            let now_utc = Utc::now();
            let latest_str = first_row
                .get("ended_at")
                .and_then(Value::as_str)
                .or_else(|| first_row.get("started_at").and_then(Value::as_str))
                .unwrap_or("");
            if let Some(latest_dt) = parse_utc(latest_str) {
                if ((now_utc - latest_dt).num_milliseconds() as f64 / 1000.0) < gap_sec {
                    inner.last_activity_at = Some(latest_dt);
                    let mut prev_dt = latest_dt;
                    let mut first_dt = first_row
                        .get("started_at")
                        .and_then(Value::as_str)
                        .and_then(parse_utc)
                        .unwrap_or(latest_dt);
                    let mut play_sum = 0.0;
                    for r in &rows {
                        let r_end_s = r
                            .get("ended_at")
                            .and_then(Value::as_str)
                            .or_else(|| r.get("started_at").and_then(Value::as_str))
                            .unwrap_or("");
                        let r_start_s = r
                            .get("started_at")
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        let (Some(r_end), Some(r_start)) =
                            (parse_utc(r_end_s), parse_utc(r_start_s))
                        else {
                            continue;
                        };
                        if ((prev_dt - r_end).num_milliseconds() as f64 / 1000.0) > gap_sec {
                            break;
                        }
                        play_sum += Self::estimate_attempt_play_sec(r);
                        first_dt = r_start;
                        prev_dt = r_start;
                    }
                    inner.session_started_at = Some(first_dt);
                    inner.session_gameplay_sec = round1(play_sum);
                }
            }
        }
    }

    pub fn clear_attempts(&self) -> usize {
        let deleted = if let Some(conn) = self.open_db() {
            conn.execute("DELETE FROM live_attempts", []).unwrap_or(0)
        } else {
            0
        };
        let mut inner = self.inner.lock();
        inner.session_attempts.clear();
        inner.session_started_at = None;
        inner.last_activity_at = None;
        inner.session_gameplay_sec = 0.0;
        deleted
    }

    fn matches_existing_saved_score(
        &self,
        md5: &str,
        max_combo: i64,
        acc: f64,
        misses: i64,
    ) -> bool {
        if md5.is_empty() {
            return false;
        }
        let Some(conn) = self.open_db() else {
            return false;
        };
        conn.query_row(
            "SELECT 1 FROM scores
             WHERE md5 = ?
               AND ABS(acc - ?) < 0.05
               AND max_combo = ?
               AND nmiss = ?
             LIMIT 1",
            params![md5, acc, max_combo, misses],
            |_| Ok(true),
        )
        .optional()
        .ok()
        .flatten()
        .unwrap_or(false)
    }

    fn persist_attempt(&self, att: &mut Value) {
        let Some(conn) = self.open_db() else {
            return;
        };
        let res = conn.execute(
            "INSERT INTO live_attempts (
                started_at, ended_at, md5, title, diff_name, artist, mods, outcome,
                progress_pct, live_acc, live_ur, misses, max_combo, pp, pp_fc,
                star_rating, bpm, n300, n100, n50, play_sec
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                att.get("started_at").and_then(Value::as_str).unwrap_or(""),
                att.get("ended_at").and_then(Value::as_str).unwrap_or(""),
                att.get("md5").and_then(Value::as_str).unwrap_or(""),
                att.get("title").and_then(Value::as_str).unwrap_or(""),
                att.get("diff_name").and_then(Value::as_str).unwrap_or(""),
                att.get("artist").and_then(Value::as_str).unwrap_or(""),
                att.get("mods").and_then(Value::as_str).unwrap_or("NM"),
                att.get("outcome").and_then(Value::as_str).unwrap_or(""),
                att.get("progress_pct").and_then(Value::as_f64).unwrap_or(0.0),
                att.get("live_acc").and_then(Value::as_f64).unwrap_or(0.0),
                att.get("live_ur").and_then(Value::as_f64),
                att.get("misses").and_then(Value::as_i64).unwrap_or(0),
                att.get("max_combo").and_then(Value::as_i64).unwrap_or(0),
                att.get("pp").and_then(Value::as_f64).unwrap_or(0.0),
                att.get("pp_fc").and_then(Value::as_f64),
                att.get("star_rating").and_then(Value::as_f64).unwrap_or(0.0),
                att.get("bpm").and_then(Value::as_f64).unwrap_or(0.0),
                att.get("n300").and_then(Value::as_i64).unwrap_or(0),
                att.get("n100").and_then(Value::as_i64).unwrap_or(0),
                att.get("n50").and_then(Value::as_i64).unwrap_or(0),
                round1(att.get("play_sec").and_then(Value::as_f64).unwrap_or(0.0)),
            ],
        );
        if res.is_ok() {
            let id = conn.last_insert_rowid();
            if let Some(obj) = att.as_object_mut() {
                obj.insert("id".to_string(), json!(id));
            }
        }
    }

    fn has_non_manual_mod(mods_obj: &Value) -> bool {
        let name = mods_obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_uppercase();
        if let Some(arr) = mods_obj.get("array").and_then(Value::as_array) {
            for item in arr {
                let acr = if let Some(s) = item.get("acronym").and_then(Value::as_str) {
                    s.to_uppercase()
                } else if let Some(s) = item.as_str() {
                    s.to_uppercase()
                } else {
                    String::new()
                };
                if NON_MANUAL_MODS.contains(&acr.as_str()) {
                    return true;
                }
            }
        }
        for tag in ["AT", "CN", "RX", "AP"] {
            if name.contains(tag) {
                return true;
            }
        }
        false
    }

    fn pop_std(vals: &[f64]) -> f64 {
        if vals.is_empty() {
            return 0.0;
        }
        let n = vals.len() as f64;
        let mean = vals.iter().sum::<f64>() / n;
        let var = vals.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
        var.sqrt()
    }

    fn json_f64(v: Option<&Value>, default: f64) -> f64 {
        match v {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(default),
            Some(Value::String(s)) => s.parse::<f64>().unwrap_or(default),
            _ => default,
        }
    }

    fn json_i64(v: Option<&Value>, default: i64) -> i64 {
        match v {
            Some(Value::Number(n)) => n
                .as_i64()
                .or_else(|| n.as_f64().map(|f| f as i64))
                .unwrap_or(default),
            Some(Value::String(s)) => s.parse::<i64>().unwrap_or(default),
            _ => default,
        }
    }

    fn finalize_attempt_locked(
        &self,
        inner: &mut LiveInner,
        outcome: &str,
        now: DateTime<Utc>,
        gap_sec: f64,
    ) -> Option<Value> {
        let att = inner.active_attempt.take()?;
        if inner.watching_replay {
            return None;
        }
        if !att.engaged {
            return None;
        }
        if inner.entered_from_results
            && self.matches_existing_saved_score(&att.md5, att.max_combo, att.live_acc, att.misses)
        {
            return None;
        }

        let mut play_sec = att.active_play_sec;
        if play_sec < 1.0 {
            let max_map = att.max_map_sec;
            let wall = parse_utc(&att.started_at)
                .map(|t0| ((now - t0).num_milliseconds() as f64 / 1000.0).max(1.0))
                .unwrap_or_else(|| if max_map > 0.0 { max_map } else { 1.0 });
            play_sec = if max_map >= 1.0 {
                wall.min(max_map)
            } else {
                wall.min(600.0)
            };
        }
        let play_sec = round1(play_sec.max(1.0));

        // Touch session
        let expired = inner
            .last_activity_at
            .map(|last| ((now - last).num_milliseconds() as f64 / 1000.0) > gap_sec)
            .unwrap_or(true);
        if expired {
            inner.session_started_at = Some(now);
            inner.session_gameplay_sec = 0.0;
        }
        inner.last_activity_at = Some(now);
        inner.session_gameplay_sec = round1(inner.session_gameplay_sec + play_sec);

        let mut out = json!({
            "started_at": att.started_at,
            "ended_at": fmt_utc(now),
            "md5": att.md5,
            "title": att.title,
            "diff_name": att.diff_name,
            "artist": att.artist,
            "mods": att.mods,
            "outcome": outcome,
            "progress_pct": round1(att.progress_pct.clamp(0.0, 100.0)),
            "live_acc": round2(att.live_acc),
            "live_ur": att.live_ur.map(round1),
            "misses": att.misses,
            "n300": att.n300,
            "n100": att.n100,
            "n50": att.n50,
            "max_combo": att.max_combo,
            "pp": att.pp,
            "pp_fc": if att.pp_fc > 0.0 { json!(round1(att.pp_fc)) } else { Value::Null },
            "star_rating": round2(att.star_rating),
            "bpm": py_round(att.bpm, 0),
            "play_sec": play_sec,
        });

        self.persist_attempt(&mut out);
        if inner.session_attempts.len() >= 150 {
            inner.session_attempts.pop_front();
        }
        inner.session_attempts.push_back(out.clone());

        if outcome == "pass" {
            inner.expected_min_scores = self.current_local_score_count() + 1;
            inner.sync_retries_left = 3;
            inner.pending_sync_at = Some(Instant::now() + Duration::from_millis(1800));
        }
        Some(out)
    }

    pub fn process_tosu_frame(&self, data: &Value, now: Option<DateTime<Utc>>) -> Option<Value> {
        let now = now.unwrap_or_else(Utc::now);
        let gap_sec = self.load_settings().live.session_gap_minutes as f64 * 60.0;

        let state_obj = data.get("state").unwrap_or(&Value::Null);
        let state_num = Self::json_i64(state_obj.get("number"), -1);
        let state_name = state_obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("");
        let new_state = map_tosu_state(state_num, state_name);

        let bm = data.get("beatmap").unwrap_or(&Value::Null);
        let bm_time = bm.get("time").unwrap_or(&Value::Null);
        let bm_stats = bm.get("stats").unwrap_or(&Value::Null);
        let stars_obj = bm_stats.get("stars").unwrap_or(&Value::Null);
        let bpm_obj = bm_stats.get("bpm").unwrap_or(&Value::Null);

        let time_live = Self::json_f64(bm_time.get("live"), 0.0);
        let time_first = Self::json_f64(bm_time.get("firstObject"), 0.0);
        let time_last = {
            let last_obj = Self::json_f64(bm_time.get("lastObject"), 0.0);
            if last_obj != 0.0 {
                last_obj
            } else {
                let mp3_len = Self::json_f64(bm_time.get("mp3Length"), 0.0);
                if mp3_len != 0.0 {
                    mp3_len
                } else {
                    1.0
                }
            }
        };
        let denom = (time_last - time_first).max(1.0);
        let progress_pct = (((time_live - time_first) / denom) * 100.0).clamp(0.0, 100.0);

        let md5 = bm
            .get("checksum")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let title = bm
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let artist = bm
            .get("artist")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let diff_name = bm
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let sr = {
            let live_sr = Self::json_f64(stars_obj.get("live"), 0.0);
            if live_sr != 0.0 {
                live_sr
            } else {
                Self::json_f64(stars_obj.get("total"), 0.0)
            }
        };
        let bpm = {
            let c = Self::json_f64(bpm_obj.get("common"), 0.0);
            if c != 0.0 {
                c
            } else {
                Self::json_f64(bpm_obj.get("realtime"), 0.0)
            }
        };

        let profile_name = data
            .get("profile")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let play = data.get("play").unwrap_or(&Value::Null);
        let play_player = play
            .get("playerName")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        let play_failed = play
            .get("failed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let play_score = Self::json_i64(play.get("score"), 0);
        let hits = play.get("hits").unwrap_or(&Value::Null);
        let combo_obj = play.get("combo").unwrap_or(&Value::Null);
        let pp_obj = play.get("pp").unwrap_or(&Value::Null);
        let hp_obj = play.get("healthBar").unwrap_or(&Value::Null);
        let mods_obj = play.get("mods").unwrap_or(&Value::Null);

        let acc = Self::json_f64(play.get("accuracy"), 0.0);
        let combo_cur = Self::json_i64(combo_obj.get("current"), 0);
        let combo_max = Self::json_i64(combo_obj.get("max"), 0);
        let nmiss = Self::json_i64(hits.get("0"), 0);
        let n50 = Self::json_i64(hits.get("50"), 0);
        let n100 = Self::json_i64(hits.get("100"), 0);
        let n300 = Self::json_i64(hits.get("300"), 0);
        let total_hits = n300 + n100 + n50 + nmiss;

        let mut inner = self.inner.lock();

        inner.current_map = json!({
            "md5": md5,
            "title": title,
            "artist": artist,
            "diff_name": diff_name,
            "star_rating": round2(sr),
            "bpm": round1(bpm),
            "time_live_ms": py_round(time_live, 0),
            "time_total_ms": py_round(time_last, 0),
            "progress_pct": round1(progress_pct),
        });

        let mut ur = Self::json_f64(play.get("unstableRate"), 0.0);
        if ur <= 0.0 && inner.hit_errors.len() >= 6 {
            ur = round1(10.0 * Self::pop_std(&inner.hit_errors));
        }
        let pp_cur = Self::json_f64(pp_obj.get("current"), 0.0);
        let pp_fc = Self::json_f64(pp_obj.get("fc"), 0.0);
        let hp_val = if hp_obj.get("normal").is_some() && !hp_obj.get("normal").unwrap().is_null() {
            Self::json_f64(hp_obj.get("normal"), 200.0)
        } else {
            200.0
        };
        let mods_name = mods_obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("NM")
            .to_string();

        let recent_err_start = inner.hit_errors.len().saturating_sub(32);
        let recent_errors: Vec<f64> = inner.hit_errors[recent_err_start..].to_vec();

        inner.current_play = json!({
            "acc": round2(acc),
            "combo": combo_cur,
            "max_combo": combo_max,
            "n300": n300,
            "n100": n100,
            "n50": n50,
            "misses": nmiss,
            "ur": if ur > 0.0 { json!(round1(ur)) } else { Value::Null },
            "pp": round1(pp_cur),
            "pp_fc": round1(pp_fc),
            "hp": round1(hp_val),
            "mods": mods_name,
            "recent_hit_errors": recent_errors,
        });

        let is_other_player = !profile_name.is_empty()
            && !play_player.is_empty()
            && play_player.to_lowercase() != profile_name.to_lowercase();
        let is_non_manual = Self::has_non_manual_mod(mods_obj);

        let mut finalized: Option<Value> = None;
        let prev_state = inner.game_state.clone();

        if new_state == "replay" || (new_state == "playing" && (is_other_player || is_non_manual)) {
            inner.watching_replay = true;
            inner.active_attempt = None;
            inner.game_state = "replay".to_string();
            inner.last_play_time_ms = time_live;
            inner.last_play_hits = total_hits;
            return None;
        }

        if new_state == "playing" {
            if prev_state != "playing" && prev_state != "replay" {
                inner.watching_replay = false;
                inner.entered_from_results = prev_state == "results";
                inner.last_play_time_ms = time_live;
                inner.last_play_hits = total_hits;
                inner.active_attempt = None;

                if total_hits >= 5 && time_live > time_first + 4000.0 {
                    inner.watching_replay = true;
                }
            }

            if inner.watching_replay {
                inner.game_state = "replay".to_string();
                inner.last_play_time_ms = time_live;
                inner.last_play_hits = total_hits;
                return None;
            }

            let dt_jump = time_live - inner.last_play_time_ms;
            if prev_state == "playing" {
                if dt_jump < -2000.0 {
                    let landed_at_start =
                        (time_live <= time_first + 4000.0) && (total_hits <= 3) && (play_score <= 1500);
                    if landed_at_start {
                        let was_engaged = inner
                            .active_attempt
                            .as_ref()
                            .map(|a| a.engaged)
                            .unwrap_or(false);
                        if was_engaged {
                            finalized = self.finalize_attempt_locked(&mut inner, "retry", now, gap_sec);
                        } else {
                            inner.active_attempt = None;
                        }
                        inner.hit_errors.clear();
                    } else {
                        inner.watching_replay = true;
                        inner.active_attempt = None;
                        inner.game_state = "replay".to_string();
                        inner.last_play_time_ms = time_live;
                        inner.last_play_hits = total_hits;
                        return None;
                    }
                } else if dt_jump > 6500.0 && inner.last_play_hits >= 5 {
                    inner.watching_replay = true;
                    inner.active_attempt = None;
                    inner.game_state = "replay".to_string();
                    inner.last_play_time_ms = time_live;
                    inner.last_play_hits = total_hits;
                    return None;
                }
            }

            if inner.active_attempt.is_none() {
                inner.hit_errors.clear();
                inner.active_attempt = Some(ActiveAttempt {
                    started_at: fmt_utc(now),
                    md5: md5.clone(),
                    title: title.clone(),
                    diff_name: diff_name.clone(),
                    artist: artist.clone(),
                    mods: mods_name.clone(),
                    progress_pct: 0.0,
                    live_acc: acc,
                    live_ur: if ur > 0.0 { Some(ur) } else { None },
                    misses: nmiss,
                    n300,
                    n100,
                    n50,
                    max_combo: combo_max,
                    pp: pp_cur,
                    pp_fc,
                    star_rating: round2(sr),
                    bpm: py_round(bpm, 0),
                    last_hp: hp_val,
                    failed: play_failed,
                    engaged: false,
                    active_play_sec: 0.0,
                    max_map_sec: 0.0,
                    last_frame_now: now,
                    play_sec: 0.0,
                });
            }

            let last_ms = inner.last_play_time_ms;
            if let Some(a) = inner.active_attempt.as_mut() {
                let speed_mult = Self::speed_mult_from_mods(&mods_name);
                if total_hits >= 5 {
                    a.engaged = true;
                }
                if prev_state == "playing" && time_live > last_ms {
                    let dt_map_sec = (time_live - last_ms) / (1000.0 * speed_mult);
                    let dt_wall_sec = ((now - a.last_frame_now).num_milliseconds() as f64 / 1000.0)
                        .max(0.0);
                    let step_sec = dt_map_sec.min(dt_wall_sec).min(120.0);
                    if step_sec > 0.0 {
                        a.active_play_sec += step_sec;
                    }
                }
                if a.engaged && time_live > time_first {
                    a.max_map_sec = a
                        .max_map_sec
                        .max((time_live - time_first) / (1000.0 * speed_mult));
                }
                a.last_frame_now = now;
                a.play_sec = round1(a.active_play_sec);
                if a.engaged {
                    a.progress_pct = a.progress_pct.max(progress_pct);
                    if acc > 0.0 {
                        a.live_acc = acc;
                    }
                    if ur > 0.0 {
                        a.live_ur = Some(ur);
                    }
                    a.misses = a.misses.max(nmiss);
                    a.n300 = a.n300.max(n300);
                    a.n100 = a.n100.max(n100);
                    a.n50 = a.n50.max(n50);
                    a.max_combo = a.max_combo.max(combo_max);
                    a.pp = pp_cur;
                    if pp_fc > 0.0 {
                        a.pp_fc = round1(pp_fc);
                    }
                }
                a.mods = mods_name;
                if !md5.is_empty() {
                    a.md5 = md5;
                }
                if !title.is_empty() {
                    a.title = title;
                }
                if !artist.is_empty() {
                    a.artist = artist;
                }
                if !diff_name.is_empty() {
                    a.diff_name = diff_name;
                }
                if sr > 0.0 {
                    a.star_rating = round2(sr);
                }
                if bpm > 0.0 {
                    a.bpm = py_round(bpm, 0);
                }
                a.last_hp = hp_val;
                a.failed = a.failed || play_failed;
            }

            inner.game_state = "playing".to_string();
            inner.last_play_time_ms = time_live;
            inner.last_play_hits = total_hits;
        } else {
            if prev_state == "playing" && inner.active_attempt.is_some() && !inner.watching_replay {
                let (prog, last_hp, was_failed) = {
                    let a = inner.active_attempt.as_ref().unwrap();
                    (a.progress_pct, a.last_hp, a.failed)
                };
                if was_failed || (last_hp <= 1.0 && prog < 98.0) {
                    finalized = self.finalize_attempt_locked(&mut inner, "fail", now, gap_sec);
                } else if new_state == "results" || prog >= 98.0 {
                    finalized = self.finalize_attempt_locked(&mut inner, "pass", now, gap_sec);
                } else {
                    finalized = self.finalize_attempt_locked(&mut inner, "quit", now, gap_sec);
                }
            }
            inner.active_attempt = None;
            inner.watching_replay = false;
            inner.entered_from_results = false;
            inner.last_play_time_ms = 0.0;
            inner.last_play_hits = 0;
            inner.game_state = new_state.to_string();
        }

        finalized
    }

    pub fn process_precise_frame(&self, data: &Value) {
        let he = data
            .get("hitErrors")
            .or_else(|| data.get("play").and_then(|p| p.get("hitErrorArray")));
        if let Some(arr) = he.and_then(Value::as_array) {
            let clean: Vec<f64> = arr
                .iter()
                .filter_map(Value::as_f64)
                .filter(|x| x.abs() <= 200.0)
                .collect();
            self.inner.lock().hit_errors = clean;
        }
    }

    fn resolve_fatigue_limit_min(&self, peak_window: &Value, lv: &settings::LiveSettings) -> i64 {
        if lv.fatigue_mode == "manual" {
            return (lv.fatigue_minutes as i64).max(1);
        }
        peak_window
            .get("peak_end")
            .and_then(Value::as_i64)
            .unwrap_or(90)
    }

    fn get_session_elapsed_min_locked(inner: &LiveInner, now: DateTime<Utc>, gap_sec: f64) -> f64 {
        let mut live_sec = 0.0;
        if let Some(a) = inner.active_attempt.as_ref() {
            if !inner.watching_replay {
                live_sec = a.active_play_sec;
                if live_sec <= 0.0 && a.engaged {
                    live_sec = a.max_map_sec;
                }
            }
        }
        let expired = inner
            .last_activity_at
            .map(|last| ((now - last).num_milliseconds() as f64 / 1000.0) > gap_sec)
            .unwrap_or(true);
        if expired {
            round1((live_sec / 60.0).max(0.0))
        } else {
            round1(((inner.session_gameplay_sec + live_sec) / 60.0).max(0.0))
        }
    }

    pub fn get_session_elapsed_min(&self, now: Option<DateTime<Utc>>) -> f64 {
        let now = now.unwrap_or_else(Utc::now);
        let gap_sec = self.load_settings().live.session_gap_minutes as f64 * 60.0;
        let inner = self.inner.lock();
        Self::get_session_elapsed_min_locked(&inner, now, gap_sec)
    }

    pub fn evaluate_alerts(&self, now: Option<DateTime<Utc>>) -> Vec<Value> {
        let now = now.unwrap_or_else(Utc::now);
        let cfg = self.load_settings();
        let lv = &cfg.live;
        let gap_sec = lv.session_gap_minutes as f64 * 60.0;

        let (recent, peak_window, elapsed_min) = {
            let inner = self.inner.lock();
            (
                inner.session_attempts.iter().cloned().collect::<Vec<_>>(),
                inner.peak_window.clone(),
                Self::get_session_elapsed_min_locked(&inner, now, gap_sec),
            )
        };

        let mut alerts = Vec::new();

        // 1. Mindblock detector
        let mb_thr = (lv.mindblock_retries as usize).max(2);
        if lv.alert_mindblock {
            let cut_12m = fmt_utc(now - ChronoDuration::minutes(12));
            let recent_12m: Vec<&Value> = recent
                .iter()
                .filter(|a| {
                    a.get("started_at")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        >= cut_12m.as_str()
                })
                .collect();
            if recent_12m.len() >= mb_thr {
                let last = recent_12m[recent_12m.len() - 1];
                let target_key = last
                    .get("md5")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .or_else(|| last.get("title").and_then(Value::as_str))
                    .unwrap_or("");
                let mut same_streak: Vec<&Value> = Vec::new();
                for a in recent_12m.iter().rev() {
                    let key = a
                        .get("md5")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .or_else(|| a.get("title").and_then(Value::as_str))
                        .unwrap_or("");
                    let oc = a.get("outcome").and_then(Value::as_str).unwrap_or("");
                    if key == target_key && matches!(oc, "retry" | "quit" | "fail") {
                        same_streak.push(a);
                    } else {
                        break;
                    }
                }
                if same_streak.len() >= mb_thr {
                    let avg_prog = same_streak
                        .iter()
                        .map(|a| a.get("progress_pct").and_then(Value::as_f64).unwrap_or(0.0))
                        .sum::<f64>()
                        / same_streak.len() as f64;
                    if avg_prog < 60.0 {
                        let cnt_s = same_streak.len().to_string();
                        let fallback_title = self.t("be.live.map_fallback", &[]);
                        let map_title = same_streak[0]
                            .get("title")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&fallback_title);
                        let pct_s = format!("{avg_prog:.0}");
                        alerts.push(json!({
                            "type": "mindblock",
                            "level": "warn",
                            "title": self.t("be.live.mb_title", &[("count", &cnt_s)]),
                            "text": self.t("be.live.mb_text", &[("title", map_title), ("pct", &pct_s)]),
                        }));
                    }
                }
            }
        }

        // 2. Tilt detector
        if lv.alert_tilt {
            let cut_8m = fmt_utc(now - ChronoDuration::minutes(8));
            let quits_8m: Vec<&Value> = recent
                .iter()
                .filter(|a| {
                    let s = a.get("started_at").and_then(Value::as_str).unwrap_or("");
                    let oc = a.get("outcome").and_then(Value::as_str).unwrap_or("");
                    s >= cut_8m.as_str() && matches!(oc, "quit" | "fail")
                })
                .collect();
            if quits_8m.len() >= 4 {
                let cnt_s = quits_8m.len().to_string();
                alerts.push(json!({
                    "type": "tilt",
                    "level": "danger",
                    "title": self.t("be.live.tilt_title", &[("count", &cnt_s)]),
                    "text": self.t("be.live.tilt_text", &[]),
                }));
            } else {
                let urs: Vec<f64> = recent
                    .iter()
                    .filter_map(|a| a.get("live_ur").and_then(Value::as_f64))
                    .filter(|u| (30.0..=260.0).contains(u))
                    .collect();
                if urs.len() >= 6 {
                    let head = &urs[..urs.len() - 3];
                    let tail = &urs[urs.len() - 3..];
                    let base_ur = head.iter().sum::<f64>() / head.len() as f64;
                    let tail_ur = tail.iter().sum::<f64>() / 3.0;
                    if tail_ur - base_ur >= 18.0 {
                        let delta_s = format!("{:.0}", tail_ur - base_ur);
                        let tail_s = format!("{tail_ur:.0}");
                        let base_s = format!("{base_ur:.0}");
                        alerts.push(json!({
                            "type": "ur_spike",
                            "level": "warn",
                            "title": self.t("be.live.ur_title", &[("delta", &delta_s)]),
                            "text": self.t("be.live.ur_text", &[("tail", &tail_s), ("base", &base_s)]),
                        }));
                    }
                }
            }
        }

        // 3. Fatigue alert
        let fatigue_lim = self.resolve_fatigue_limit_min(&peak_window, lv);
        if lv.alert_fatigue && elapsed_min >= fatigue_lim as f64 {
            let mins_s = (elapsed_min as i64).to_string();
            let lim_s = fatigue_lim.to_string();
            alerts.push(json!({
                "type": "fatigue",
                "level": "info",
                "title": self.t("be.live.fatigue_title", &[("mins", &mins_s)]),
                "text": self.t("be.live.fatigue_text", &[("limit", &lim_s)]),
            }));
        }

        alerts
    }

    fn effective_peak_window(&self, peak_window: &Value, lv: &settings::LiveSettings) -> Value {
        let mut pw = peak_window.clone();
        if lv.fatigue_mode == "manual" {
            let lim = (lv.fatigue_minutes as i64).max(30);
            let cur_w = pw.get("warmup_end").and_then(Value::as_i64).unwrap_or(30);
            let w_end = cur_w.min((lim / 3).max(15));
            let lim_s = lim.to_string();
            if let Some(obj) = pw.as_object_mut() {
                obj.insert("warmup_end".to_string(), json!(w_end));
                obj.insert("peak_end".to_string(), json!(lim));
                obj.insert("scale_max".to_string(), json!((lim + 30).max(120)));
                obj.insert("source".to_string(), json!("manual"));
                obj.insert(
                    "reason".to_string(),
                    json!(self.t("be.live.manual_fatigue", &[("limit", &lim_s)])),
                );
            }
        }
        pw
    }

    fn enrich_attempt(&self, att: &Value, bm_cache: &mut HashMap<String, BeatmapMetaCache>) -> Value {
        let mut out = att.clone();
        let Some(obj) = out.as_object_mut() else {
            return out;
        };

        let md5 = obj
            .get("md5")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();

        if !md5.is_empty() {
            if !bm_cache.contains_key(&md5) {
                if let Some(conn) = self.open_db() {
                    let br = conn
                        .query_row(
                            "SELECT artist, bpm, ar, cs, od, hp, length_ms, star_rating FROM beatmaps WHERE md5 = ?",
                            [&md5],
                            |r| {
                                Ok((
                                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                                    r.get::<_, Option<f64>>(1)?,
                                    r.get::<_, Option<f64>>(2)?,
                                    r.get::<_, Option<f64>>(3)?,
                                    r.get::<_, Option<f64>>(4)?,
                                    r.get::<_, Option<f64>>(5)?,
                                    r.get::<_, Option<f64>>(6)?,
                                    r.get::<_, Option<f64>>(7)?,
                                ))
                            },
                        )
                        .optional()
                        .ok()
                        .flatten();
                    let cols: Vec<String> = conn
                        .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ? AND collection_name LIKE '*%' ORDER BY tag_rank ASC, collection_name ASC")
                        .ok()
                        .and_then(|mut s| {
                            s.query_map([&md5], |r| r.get::<_, String>(0))
                                .ok()
                                .map(|it| it.flatten().collect())
                        })
                        .unwrap_or_default();
                    let meta = if let Some((artist, bpm, ar, cs, od, hp, length_ms, star_rating)) = br {
                        BeatmapMetaCache {
                            artist,
                            bpm,
                            ar,
                            cs,
                            od,
                            hp,
                            length_ms,
                            star_rating,
                            collections: cols,
                        }
                    } else {
                        BeatmapMetaCache {
                            artist: String::new(),
                            bpm: None,
                            ar: None,
                            cs: None,
                            od: None,
                            hp: None,
                            length_ms: None,
                            star_rating: None,
                            collections: cols,
                        }
                    };
                    if bm_cache.len() >= 256 {
                        bm_cache.clear();
                    }
                    bm_cache.insert(md5.clone(), meta);
                }
            }

            if let Some(meta) = bm_cache.get(&md5) {
                let empty_artist = obj
                    .get("artist")
                    .and_then(Value::as_str)
                    .map(|s| s.is_empty())
                    .unwrap_or(true);
                if empty_artist && !meta.artist.is_empty() {
                    obj.insert("artist".to_string(), json!(meta.artist));
                }
                let empty_bpm = obj
                    .get("bpm")
                    .and_then(Value::as_f64)
                    .map(|v| v == 0.0)
                    .unwrap_or(true);
                if empty_bpm {
                    if let Some(b) = meta.bpm.filter(|v| *v != 0.0) {
                        obj.insert("bpm".to_string(), json!(py_round(b, 0)));
                    }
                }
                let empty_sr = obj
                    .get("star_rating")
                    .and_then(Value::as_f64)
                    .map(|v| v == 0.0)
                    .unwrap_or(true);
                if empty_sr {
                    if let Some(s) = meta.star_rating.filter(|v| *v != 0.0) {
                        obj.insert("star_rating".to_string(), json!(round2(s)));
                    }
                }
                if let Some(v) = meta.ar {
                    obj.insert("ar".to_string(), json!(round1(v)));
                }
                if let Some(v) = meta.cs {
                    obj.insert("cs".to_string(), json!(round1(v)));
                }
                if let Some(v) = meta.od {
                    obj.insert("od".to_string(), json!(round1(v)));
                }
                if let Some(v) = meta.hp {
                    obj.insert("hp".to_string(), json!(round1(v)));
                }
                if let Some(v) = meta.length_ms.filter(|v| *v != 0.0) {
                    obj.insert("length_ms".to_string(), json!(v));
                }
                obj.insert("collections".to_string(), json!(meta.collections));
            }

            let is_pass = obj.get("outcome").and_then(Value::as_str) == Some("pass");
            let has_score_id = obj
                .get("score_id")
                .and_then(Value::as_str)
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if is_pass && !has_score_id {
                let live_acc = obj.get("live_acc").and_then(Value::as_f64).unwrap_or(0.0);
                if let Some(conn) = self.open_db() {
                    if let Ok(Some(sid)) = conn
                        .query_row(
                            "SELECT score_id FROM scores
                             WHERE source = 'local' AND md5 = ?
                               AND ABS(acc - ?) < 0.25
                             ORDER BY date_utc DESC LIMIT 1",
                            params![&md5, live_acc],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                    {
                        obj.insert("score_id".to_string(), json!(sid));
                    }
                }
            }
        }

        if let Some(ps) = obj.get("play_sec").and_then(Value::as_f64) {
            if ps > 0.0 {
                obj.insert("duration_sec".to_string(), json!((py_round(ps, 0) as i64).max(1)));
                return out;
            }
        }
        let s0 = obj.get("started_at").and_then(Value::as_str).map(String::from);
        let s1 = obj.get("ended_at").and_then(Value::as_str).map(String::from);
        if let (Some(a), Some(b)) = (s0, s1) {
            if let (Some(t0), Some(t1)) = (parse_utc(&a), parse_utc(&b)) {
                let sec = (t1 - t0).num_milliseconds() as f64 / 1000.0;
                obj.insert("duration_sec".to_string(), json!((py_round(sec, 0) as i64).max(1)));
            }
        }
        out
    }

    pub fn get_snapshot(&self) -> Value {
        let now = Utc::now();
        let cfg = self.load_settings();
        let gap_sec = cfg.live.session_gap_minutes as f64 * 60.0;
        let tosu_status = self.tosu.get_status();

        let (
            tosu_connected,
            game_state,
            current_map,
            current_play,
            elapsed,
            peak_window,
            recent_raw,
            last_auto_sync,
            auto_sync_seq,
            last_synced_score,
        ) = {
            let inner = self.inner.lock();
            (
                inner.tosu_connected,
                inner.game_state.clone(),
                inner.current_map.clone(),
                inner.current_play.clone(),
                Self::get_session_elapsed_min_locked(&inner, now, gap_sec),
                inner.peak_window.clone(),
                inner.session_attempts.iter().cloned().collect::<Vec<_>>(),
                inner.last_auto_sync.clone(),
                inner.auto_sync_seq,
                inner.last_synced_score.clone(),
            )
        };

        let pw = self.effective_peak_window(&peak_window, &cfg.live);
        let warmup_end = pw.get("warmup_end").and_then(Value::as_f64).unwrap_or(15.0);
        let peak_end = pw.get("peak_end").and_then(Value::as_f64).unwrap_or(55.0);
        let phase = if elapsed > 0.0 || game_state == "playing" {
            if elapsed < warmup_end {
                "warmup"
            } else if elapsed < peak_end {
                "peak"
            } else {
                "fatigue"
            }
        } else {
            "idle"
        };

        let mut pass_cnt = 0usize;
        let mut retry_cnt = 0usize;
        let mut quit_cnt = 0usize;
        let mut fail_cnt = 0usize;
        for a in &recent_raw {
            match a.get("outcome").and_then(Value::as_str) {
                Some("pass") => pass_cnt += 1,
                Some("retry") => retry_cnt += 1,
                Some("quit") => quit_cnt += 1,
                Some("fail") => fail_cnt += 1,
                _ => {}
            }
        }

        let tail_start = recent_raw.len().saturating_sub(25);
        let enriched_recent: Vec<Value> = {
            let mut inner = self.inner.lock();
            recent_raw[tail_start..]
                .iter()
                .rev()
                .map(|a| self.enrich_attempt(a, &mut inner.bm_cache))
                .collect()
        };

        let alerts = self.evaluate_alerts(Some(now));

        json!({
            "ts": fmt_utc(now),
            "tosu_connected": tosu_connected,
            "game_state": if tosu_connected { game_state } else { "offline".to_string() },
            "tosu": tosu_status,
            "beatmap": if tosu_connected { current_map } else { Value::Null },
            "play": if tosu_connected { current_play } else { Value::Null },
            "session": {
                "elapsed_min": elapsed,
                "phase": phase,
                "peak_window": pw,
                "counts": {
                    "pass": pass_cnt,
                    "retry": retry_cnt,
                    "quit": quit_cnt,
                    "fail": fail_cnt,
                },
                "total_attempts": recent_raw.len(),
            },
            "alerts": alerts,
            "recent_attempts": enriched_recent,
            "last_auto_sync": last_auto_sync,
            "auto_sync_seq": auto_sync_seq,
            "last_synced_score": last_synced_score,
        })
    }

    async fn broadcast_loop(self: Arc<Self>) {
        while self.running.load(Ordering::SeqCst) {
            self.broadcast_now();
            let fast = {
                let gs = &self.inner.lock().game_state;
                gs == "playing" || gs == "replay"
            };
            tokio::time::sleep(Duration::from_millis(if fast { 250 } else { 1500 })).await;
        }
    }

    async fn tosu_v2_loop(self: Arc<Self>) {
        while self.running.load(Ordering::SeqCst) {
            let port = self.tosu.get_tosu_port();
            let url = format!("ws://127.0.0.1:{port}/websocket/v2");
            let conn_res = tokio::time::timeout(
                Duration::from_secs(3),
                tokio_tungstenite::connect_async(&url),
            )
            .await;

            match conn_res {
                Ok(Ok((mut ws_stream, _))) => {
                    {
                        self.inner.lock().tosu_connected = true;
                    }
                    self.broadcast_now();

                    while self.running.load(Ordering::SeqCst) {
                        match ws_stream.next().await {
                            Some(Ok(WsMessage::Text(txt))) => {
                                if let Ok(data) = serde_json::from_str::<Value>(txt.as_str()) {
                                    let fin = self.process_tosu_frame(&data, None);
                                    if fin.is_some() {
                                        self.broadcast_now();
                                    }
                                }
                            }
                            Some(Ok(WsMessage::Close(_))) | None => break,
                            Some(Ok(_)) => {}
                            Some(Err(_)) => break,
                        }
                    }
                }
                _ => {}
            }

            let was_connected = {
                let mut inner = self.inner.lock();
                let prev = inner.tosu_connected;
                inner.tosu_connected = false;
                inner.game_state = "offline".to_string();
                prev
            };
            if was_connected {
                self.broadcast_now();
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }

    async fn tosu_precise_loop(self: Arc<Self>) {
        while self.running.load(Ordering::SeqCst) {
            if !self.is_tosu_connected() {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let port = self.tosu.get_tosu_port();
            let url = format!("ws://127.0.0.1:{port}/websocket/v2/precise");
            let conn_res = tokio::time::timeout(
                Duration::from_secs(3),
                tokio_tungstenite::connect_async(&url),
            )
            .await;

            if let Ok(Ok((mut ws_stream, _))) = conn_res {
                while self.running.load(Ordering::SeqCst) {
                    match ws_stream.next().await {
                        Some(Ok(WsMessage::Text(txt))) => {
                            if let Ok(data) = serde_json::from_str::<Value>(txt.as_str()) {
                                self.process_precise_frame(&data);
                            }
                        }
                        Some(Ok(WsMessage::Close(_))) | None => break,
                        Some(Ok(_)) => {}
                        Some(Err(_)) => break,
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(2500)).await;
        }
    }

    async fn run_background_delta_sync(self: Arc<Self>) {
        {
            let mut inner = self.inner.lock();
            if inner.auto_sync_busy {
                return;
            }
            inner.auto_sync_busy = true;
        }

        let cfg = self.load_settings();
        let db_path = self.db_path.clone();
        let locales_dir = self.locales_dir.clone();
        let bridge_bin = self.realm_bridge_bin.clone();
        let lang = i18n::get_active_language_for(&cfg);
        let osu_files_dir = settings::get_osu_files_dir_from(&cfg);
        let realm_path = settings::get_client_realm_path_from(&cfg);
        let user_id = cfg.profile.user_id;
        let online_sync = cfg.profile.online_sync;
        let gap_minutes = cfg.live.session_gap_minutes;

        let before_cnt = self.current_local_score_count();
        let _ = sync::sync_from_realm(
            &db_path,
            &bridge_bin,
            &realm_path,
            &osu_files_dir,
            user_id,
            online_sync,
            Some(false),
            gap_minutes,
            Some(&lang),
        )
        .await;

        let sync_res = tokio::task::spawn_blocking(move || -> Option<(i64, i64, usize, Option<Value>, Value)> {
            let conn = db::get_conn(Some(&db_path)).ok()?;
            db::init_db(&conn).ok()?;

            let rep_res = replay_analyzer::analyze_pending_replays(&conn, &osu_files_dir, None).ok();
            let analyzed = rep_res
                .as_ref()
                .and_then(|v| v.get("analyzed"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            let after_cnt: i64 = conn
                .query_row("SELECT COUNT(*) FROM scores WHERE source = 'local'", [], |r| r.get(0))
                .unwrap_or(0);

            if after_cnt > before_cnt || analyzed > 0 {
                let _ = sync::rebuild_sessions(&conn, gap_minutes);
                let i18n_ctx = AnalyticsI18n {
                    locales_dir: &locales_dir,
                    lang: &lang,
                };
                let pw = analytics::compute_personal_peak_window(&conn, 120, &i18n_ctx)
                    .unwrap_or(Value::Null);
                let latest = conn
                    .query_row(
                        "SELECT s.score_id, s.acc, s.nmiss, b.title, ra.ur
                         FROM scores s
                         LEFT JOIN beatmaps b ON b.md5 = s.md5
                         LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                         WHERE s.source = 'local'
                         ORDER BY s.date_utc DESC LIMIT 1",
                        [],
                        |r| {
                            let mut m = Map::new();
                            m.insert("score_id".to_string(), json!(r.get::<_, String>(0)?));
                            m.insert("acc".to_string(), json!(r.get::<_, Option<f64>>(1)?));
                            m.insert("nmiss".to_string(), json!(r.get::<_, Option<i64>>(2)?));
                            m.insert("title".to_string(), json!(r.get::<_, Option<String>>(3)?));
                            m.insert("ur".to_string(), json!(r.get::<_, Option<f64>>(4)?));
                            Ok(Value::Object(m))
                        },
                    )
                    .optional()
                    .ok()
                    .flatten();
                Some((before_cnt, after_cnt, analyzed, latest, pw))
            } else {
                Some((before_cnt, after_cnt, 0, None, Value::Null))
            }
        })
        .await
        .ok()
        .flatten();

        let should_broadcast = {
            let mut inner = self.inner.lock();
            inner.auto_sync_busy = false;
            if let Some((before_cnt, after_cnt, analyzed, latest, pw)) = sync_res {
                if after_cnt > before_cnt || analyzed > 0 {
                    if !pw.is_null() {
                        inner.peak_window = pw;
                    }
                    inner.last_synced_score = latest;
                    inner.last_auto_sync = Some(fmt_utc(Utc::now()));
                    inner.auto_sync_seq += 1;
                    inner.sync_retries_left = 0;
                    inner.expected_min_scores = 0;
                    true
                } else if inner.sync_retries_left > 0 && after_cnt < inner.expected_min_scores {
                    inner.sync_retries_left -= 1;
                    inner.pending_sync_at = Some(Instant::now() + Duration::from_millis(2800));
                    false
                } else {
                    false
                }
            } else {
                false
            }
        };

        if should_broadcast {
            self.broadcast_now();
        }
    }

    async fn realm_watcher_loop(self: Arc<Self>) {
        while self.running.load(Ordering::SeqCst) {
            let mt = self.get_realm_mtime();
            let trigger_sync = {
                let mut inner = self.inner.lock();
                if mt > inner.last_realm_mtime + 0.5 {
                    inner.last_realm_mtime = mt;
                    if inner.pending_sync_at.is_none() {
                        inner.pending_sync_at = Some(Instant::now() + Duration::from_millis(2200));
                    }
                }
                if let Some(due) = inner.pending_sync_at {
                    if Instant::now() >= due {
                        inner.pending_sync_at = None;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };

            if trigger_sync {
                let this = Arc::clone(&self);
                tokio::spawn(async move {
                    this.run_background_delta_sync().await;
                });
            }

            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
