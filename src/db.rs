use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::settings;

pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS beatmaps (
    md5 TEXT PRIMARY KEY,
    hash TEXT NOT NULL,
    bg_hash TEXT DEFAULT '',
    audio_hash TEXT DEFAULT '',
    online_id INTEGER DEFAULT 0,
    set_online_id INTEGER DEFAULT -1,
    artist TEXT DEFAULT '',
    title TEXT DEFAULT '',
    diff_name TEXT DEFAULT '',
    creator TEXT DEFAULT '',
    star_rating REAL DEFAULT 0.0,
    bpm REAL DEFAULT 0.0,
    ar REAL DEFAULT 0.0,
    cs REAL DEFAULT 0.0,
    od REAL DEFAULT 0.0,
    hp REAL DEFAULT 0.0,
    slider_mult REAL DEFAULT 1.4,
    length_ms REAL DEFAULT 0.0,
    total_objects INTEGER DEFAULT 0,
    user_tags_json TEXT DEFAULT '[]',
    status INTEGER DEFAULT 0
);

CREATE TABLE IF NOT EXISTS collections (
    name TEXT PRIMARY KEY,
    is_coach_tag INTEGER DEFAULT 0,
    map_count INTEGER DEFAULT 0
);

CREATE TABLE IF NOT EXISTS beatmap_collections (
    md5 TEXT NOT NULL,
    collection_name TEXT NOT NULL,
    tag_rank INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (md5, collection_name)
);

CREATE TABLE IF NOT EXISTS sessions (
    session_id INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    duration_min REAL DEFAULT 0.0,
    plays_count INTEGER DEFAULT 0,
    avg_sr REAL DEFAULT 0.0,
    avg_acc REAL DEFAULT 0.0,
    avg_ur REAL,
    s_ranks INTEGER DEFAULT 0,
    dominant_collection TEXT DEFAULT '',
    fatigue_ur_delta REAL,
    fatigue_acc_delta REAL
);

CREATE TABLE IF NOT EXISTS scores (
    score_id TEXT PRIMARY KEY,
    date_utc TEXT NOT NULL,
    md5 TEXT NOT NULL,
    bm_hash TEXT DEFAULT '',
    bm_online_id INTEGER DEFAULT 0,
    mods TEXT DEFAULT 'NM',
    mods_raw TEXT DEFAULT '',
    acc REAL DEFAULT 0.0,
    pp REAL,
    online_top_rank INTEGER,
    rank_int INTEGER DEFAULT 0,
    grade TEXT DEFAULT 'A',
    max_combo INTEGER DEFAULT 0,
    total_score INTEGER DEFAULT 0,
    n300 INTEGER DEFAULT 0,
    n100 INTEGER DEFAULT 0,
    n50 INTEGER DEFAULT 0,
    nmiss INTEGER DEFAULT 0,
    slider_breaks INTEGER DEFAULT 0,
    pauses_count INTEGER DEFAULT 0,
    replay_hash TEXT,
    session_id INTEGER,
    source TEXT DEFAULT 'local'
);

CREATE TABLE IF NOT EXISTS replay_analysis (
    score_id TEXT PRIMARY KEY,
    analyzed_at TEXT NOT NULL,
    frames_count INTEGER DEFAULT 0,
    matched_hits INTEGER DEFAULT 0,
    ur REAL,
    ur_jumps REAL,
    ur_streams REAL,
    ur_bursts REAL,
    mean_offset_ms REAL,
    median_offset_ms REAL,
    std_offset_ms REAL,
    aim_misses INTEGER DEFAULT 0,
    tap_misses INTEGER DEFAULT 0,
    aim_ahead_misses INTEGER DEFAULT 0,
    aim_behind_misses INTEGER DEFAULT 0,
    undershoot_misses INTEGER DEFAULT 0,
    overshoot_misses INTEGER DEFAULT 0,
    overstream_misses INTEGER DEFAULT 0,
    understream_misses INTEGER DEFAULT 0,
    slider_breaks INTEGER DEFAULT 0,
    early_ur REAL,
    late_ur REAL,
    nerve_ur_ratio REAL,
    early_miss_rate REAL,
    late_miss_rate REAL,
    histogram_json TEXT DEFAULT '[]',
    error_events_json TEXT DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS profile_snapshots (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    fetched_at TEXT NOT NULL,
    username TEXT DEFAULT '',
    user_id INTEGER DEFAULT 0,
    country_code TEXT DEFAULT '',
    pp REAL DEFAULT 0.0,
    global_rank INTEGER DEFAULT 0,
    country_rank INTEGER DEFAULT 0,
    peak_rank INTEGER DEFAULT 0,
    hit_accuracy REAL DEFAULT 0.0,
    play_count INTEGER DEFAULT 0,
    play_hours REAL DEFAULT 0.0,
    max_combo INTEGER DEFAULT 0,
    raw_json TEXT DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS live_attempts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    md5 TEXT DEFAULT '',
    title TEXT DEFAULT '',
    mods TEXT DEFAULT 'NM',
    outcome TEXT DEFAULT 'quit',
    progress_pct REAL DEFAULT 0.0,
    live_acc REAL DEFAULT 0.0,
    live_ur REAL,
    misses INTEGER DEFAULT 0,
    session_id INTEGER
);

CREATE TABLE IF NOT EXISTS coach_reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    created_at TEXT NOT NULL,
    report_type TEXT NOT NULL,
    period_start TEXT,
    period_end TEXT,
    summary_md TEXT NOT NULL,
    metrics_json TEXT DEFAULT '{}'
);

CREATE TABLE IF NOT EXISTS active_workouts (
    workout_key TEXT PRIMARY KEY,
    created_at TEXT NOT NULL,
    workout_json TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS workout_feedback (
    md5 TEXT NOT NULL,
    goal TEXT NOT NULL DEFAULT 'auto',
    collection TEXT DEFAULT '',
    vote INTEGER NOT NULL,
    star_rating REAL DEFAULT 0.0,
    bpm REAL DEFAULT 0.0,
    ar REAL DEFAULT 0.0,
    cs REAL DEFAULT 0.0,
    od REAL DEFAULT 0.0,
    length_ms REAL DEFAULT 0.0,
    creator TEXT DEFAULT '',
    updated_at TEXT NOT NULL,
    PRIMARY KEY (md5, goal)
);

CREATE TABLE IF NOT EXISTS beatmap_mod_cache (
    md5 TEXT NOT NULL,
    mods_key TEXT NOT NULL,
    sr REAL DEFAULT 0.0,
    ar REAL DEFAULT 0.0,
    cs REAL DEFAULT 0.0,
    od REAL DEFAULT 0.0,
    hp REAL DEFAULT 0.0,
    bpm REAL DEFAULT 0.0,
    length_ms REAL DEFAULT 0.0,
    pp_95 REAL DEFAULT 0.0,
    pp_98 REAL DEFAULT 0.0,
    pp_99 REAL DEFAULT 0.0,
    pp_100 REAL DEFAULT 0.0,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (md5, mods_key)
);

CREATE TABLE IF NOT EXISTS beatmap_features (
    md5 TEXT PRIMARY KEY,
    schema_ver INTEGER NOT NULL DEFAULT 1,
    obj_count INTEGER DEFAULT 0,
    stream_ratio REAL DEFAULT 0.0,
    burst_ratio REAL DEFAULT 0.0,
    spaced_stream_ratio REAL DEFAULT 0.0,
    cutstream_ratio REAL DEFAULT 0.0,
    max_stream_len INTEGER DEFAULT 0,
    jump_ratio REAL DEFAULT 0.0,
    cross_screen_ratio REAL DEFAULT 0.0,
    jump_spacing_px REAL DEFAULT 0.0,
    jump_spacing_p90_px REAL DEFAULT 0.0,
    sharp_angle_ratio REAL DEFAULT 0.0,
    flow_ratio REAL DEFAULT 0.0,
    slider_ratio REAL DEFAULT 0.0,
    short_slider_ratio REAL DEFAULT 0.0,
    repeat_slider_ratio REAL DEFAULT 0.0,
    sv_med REAL DEFAULT 1.0,
    sv_changes_per_min REAL DEFAULT 0.0,
    rhythm_complexity REAL DEFAULT 0.0,
    bpm_changes INTEGER DEFAULT 0,
    density_ops REAL DEFAULT 0.0,
    drain_ratio REAL DEFAULT 1.0,
    aim_share REAL DEFAULT 0.5,
    speed_share REAL DEFAULT 0.5,
    slider_factor REAL DEFAULT 1.0,
    aim_slider_weight REAL DEFAULT 0.0,
    speed_note_ratio REAL DEFAULT 0.0,
    strain_concentration REAL DEFAULT 0.0,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_scores_date ON scores(date_utc);
CREATE INDEX IF NOT EXISTS idx_scores_md5 ON scores(md5);
CREATE INDEX IF NOT EXISTS idx_scores_session ON scores(session_id);
CREATE INDEX IF NOT EXISTS idx_scores_replay ON scores(replay_hash);
CREATE INDEX IF NOT EXISTS idx_bc_md5 ON beatmap_collections(md5);
CREATE INDEX IF NOT EXISTS idx_bc_col ON beatmap_collections(collection_name);
CREATE INDEX IF NOT EXISTS idx_sessions_start ON sessions(started_at);
"#;

pub fn get_conn(db_path: Option<&Path>) -> rusqlite::Result<Connection> {
    let resolved = match db_path {
        Some(p) => p.to_path_buf(),
        None => settings::default_db_path(),
    };
    if let Some(parent) = resolved.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let conn = Connection::open(&resolved)?;
    let _ = conn.busy_timeout(Duration::from_millis(5000));
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA cache_size=-1024;
         PRAGMA temp_store=DEFAULT;",
    )?;
    Ok(conn)
}

fn table_columns(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut cols = HashSet::new();
    for r in rows {
        cols.insert(r?);
    }
    Ok(cols)
}

pub fn init_db(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA_SQL)?;

    let bm_cols = table_columns(conn, "beatmaps")?;
    if !bm_cols.contains("bg_hash") {
        conn.execute("ALTER TABLE beatmaps ADD COLUMN bg_hash TEXT DEFAULT ''", [])?;
    }
    if !bm_cols.contains("audio_hash") {
        conn.execute(
            "ALTER TABLE beatmaps ADD COLUMN audio_hash TEXT DEFAULT ''",
            [],
        )?;
    }
    if !bm_cols.contains("status") {
        conn.execute(
            "ALTER TABLE beatmaps ADD COLUMN status INTEGER DEFAULT 0",
            [],
        )?;
    }
    if bm_cols.contains("online_id") {
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_beatmaps_online_id ON beatmaps(online_id)",
            [],
        )?;
    }
    if bm_cols.contains("set_online_id") {
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_beatmaps_set_id ON beatmaps(set_online_id)",
            [],
        )?;
    }
    if bm_cols.contains("star_rating") {
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_beatmaps_sr ON beatmaps(star_rating)",
            [],
        )?;
    }

    let bc_cols = table_columns(conn, "beatmap_collections")?;
    if !bc_cols.contains("tag_rank") {
        conn.execute(
            "ALTER TABLE beatmap_collections ADD COLUMN tag_rank INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_bc_md5_rank ON beatmap_collections(md5, tag_rank, collection_name)",
        [],
    )?;

    let la_cols = table_columns(conn, "live_attempts")?;
    let la_migrations: &[(&str, &str)] = &[
        ("diff_name", "TEXT DEFAULT ''"),
        ("max_combo", "INTEGER DEFAULT 0"),
        ("pp", "REAL"),
        ("star_rating", "REAL DEFAULT 0.0"),
        ("artist", "TEXT DEFAULT ''"),
        ("n300", "INTEGER DEFAULT 0"),
        ("n100", "INTEGER DEFAULT 0"),
        ("n50", "INTEGER DEFAULT 0"),
        ("pp_fc", "REAL"),
        ("bpm", "REAL DEFAULT 0.0"),
        ("play_sec", "REAL DEFAULT 0.0"),
    ];
    for (col, sql_type) in la_migrations {
        if !la_cols.contains(*col) {
            conn.execute(
                &format!("ALTER TABLE live_attempts ADD COLUMN {col} {sql_type}"),
                [],
            )?;
        }
    }

    Ok(())
}
