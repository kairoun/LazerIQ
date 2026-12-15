from __future__ import annotations

import sqlite3
from pathlib import Path

from .config import DB_PATH

SCHEMA_SQL = """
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

-- Reserved for Stage 2 (Real-Time tosu live tracking)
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

-- Reserved for Stage 3 (Personal Coach reports & training playlists)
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

CREATE INDEX IF NOT EXISTS idx_scores_date ON scores(date_utc);
CREATE INDEX IF NOT EXISTS idx_scores_md5 ON scores(md5);
CREATE INDEX IF NOT EXISTS idx_scores_session ON scores(session_id);
CREATE INDEX IF NOT EXISTS idx_scores_replay ON scores(replay_hash);
CREATE INDEX IF NOT EXISTS idx_bc_md5 ON beatmap_collections(md5);
CREATE INDEX IF NOT EXISTS idx_bc_col ON beatmap_collections(collection_name);
CREATE INDEX IF NOT EXISTS idx_sessions_start ON sessions(started_at);
"""


def get_conn(db_path: Path | str | None = None) -> sqlite3.Connection:
    path = Path(db_path) if db_path is not None else DB_PATH
    path.parent.mkdir(parents=True, exist_ok=True)
    conn = sqlite3.connect(str(path), check_same_thread=False)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA journal_mode=WAL;")
    conn.execute("PRAGMA synchronous=NORMAL;")
    conn.execute("PRAGMA temp_store=MEMORY;")
    return conn


def init_db(conn: sqlite3.Connection) -> None:
    conn.executescript(SCHEMA_SQL)
    # Lightweight schema migrations for existing DBs
    bm_cols = {r["name"] for r in conn.execute("PRAGMA table_info(beatmaps)").fetchall()}
    if "bg_hash" not in bm_cols:
        conn.execute("ALTER TABLE beatmaps ADD COLUMN bg_hash TEXT DEFAULT ''")
    if "audio_hash" not in bm_cols:
        conn.execute("ALTER TABLE beatmaps ADD COLUMN audio_hash TEXT DEFAULT ''")
    if "status" not in bm_cols:
        conn.execute("ALTER TABLE beatmaps ADD COLUMN status INTEGER DEFAULT 0")

    la_cols = {r["name"] for r in conn.execute("PRAGMA table_info(live_attempts)").fetchall()}
    if "diff_name" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN diff_name TEXT DEFAULT ''")
    if "max_combo" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN max_combo INTEGER DEFAULT 0")
    if "pp" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN pp REAL")
    if "star_rating" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN star_rating REAL DEFAULT 0.0")
    if "artist" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN artist TEXT DEFAULT ''")
    if "n300" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN n300 INTEGER DEFAULT 0")
    if "n100" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN n100 INTEGER DEFAULT 0")
    if "n50" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN n50 INTEGER DEFAULT 0")
    if "pp_fc" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN pp_fc REAL")
    if "bpm" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN bpm REAL DEFAULT 0.0")
    if "play_sec" not in la_cols:
        conn.execute("ALTER TABLE live_attempts ADD COLUMN play_sec REAL DEFAULT 0.0")
    conn.commit()
