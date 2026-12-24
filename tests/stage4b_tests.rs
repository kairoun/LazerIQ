use std::collections::HashSet;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use rusqlite::params;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use lazeriq::api::{build_router, AppState};
use lazeriq::coach_engine::{
    annotate_workout_progress, build_session_debrief, build_weekly_report,
    compute_workout_adaptation, expand_workout_pool, export_collection_to_realm, generate_workout,
    get_or_create_workout, record_workout_feedback, weighted_percentile, CoachContext,
    WORKOUT_GOALS,
};
use lazeriq::db;
use lazeriq::settings::{FarmSettings, WorkoutSettings};
use lazeriq::sync;

fn make_test_ctx(tmp: &TempDir) -> CoachContext {
    CoachContext {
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
            excluded_collections: vec![],
            export_collection_name: "*coach/today".to_string(),
            warn_ar_below: None,
            warn_cs_above: None,
            warn_cs_below: None,
            challenge_mode: "auto".to_string(),
        },
        farm: FarmSettings::default(),
        osu_files_dir: tmp.path().join("files"),
        realm_path: tmp.path().join("client.realm"),
        realm_bridge_bin: PathBuf::from("/nonexistent"),
        locales_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales"),
        lang: "en".to_string(),
        override_osu_running: Some(false),
    }
}

fn seed_coach_db(conn: &rusqlite::Connection) {
    let cols = [
        "*streams/flow aim",
        "*streams/bursts",
        "*streams/stamina",
        "*streams/spaced streams",
        "*streams/speed",
        "*streams/cutstreams",
        "*jumps/wide & geometric",
        "*jumps/linear",
        "*jumps/sharp",
        "*jumps/cross-screen",
        "*jumps/stamina",
        "*tech/aim control",
        "*tech/slider tech",
        "*tech/finger control",
        "*skillset/reading",
        "*skillset/alt",
        "*consistency/marathon",
    ];
    for c in cols {
        conn.execute(
            "INSERT INTO collections (name, is_coach_tag, map_count) VALUES (?, 1, 12)",
            [c],
        )
        .unwrap();
    }

    // Create 255 synthetic beatmaps spanning warmup (3.8..4.5), core (4.6..5.2), push (5.2..5.9)
    for idx in 0..255 {
        let col = cols[idx % cols.len()];
        let tier = idx % 3;
        let sr = match tier {
            0 => 4.0 + ((idx % 5) as f64) * 0.1,
            1 => 4.7 + ((idx % 5) as f64) * 0.1,
            _ => 5.3 + ((idx % 5) as f64) * 0.1,
        };
        let len_ms = if col.contains("marathon") {
            260_000.0
        } else {
            140_000.0
        };
        let md5 = format!("bm_md5_{idx:03}");
        let title = format!("Track {idx:03}");
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, creator, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, bg_hash, status)
             VALUES (?, ?, ?, 'Artist', ?, 'Insane', 'MapperA', ?, 180.0, 9.2, 4.0, 8.5, 5.0, ?, 550, 'aabbcc', 1)",
            params![md5, format!("h_{idx:03}"), 1000 + idx as i64, title, sr, len_ms],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name) VALUES (?, ?)",
            params![md5, col],
        )
        .unwrap();
    }

    // Add 30 historical local scores 15-40 days ago so base_sr ~ 4.9 and freshness doesn't block all maps
    let base_time = Utc::now() - Duration::days(20);
    for i in 0..30 {
        let md5 = format!("bm_md5_{:03}", (i * 3 + 1) % 30);
        let dt = (base_time + Duration::minutes((i as i64) * 5)).to_rfc3339();
        let sid = format!("hist_sc_{i}");
        conn.execute(
            "INSERT INTO scores (score_id, date_utc, md5, mods, acc, pp, rank_int, grade, max_combo, n300, n100, n50, nmiss, source)
             VALUES (?, ?, ?, 'NM', ?, 250.0, 4, 'S', 450, 520, 10, 0, ?, 'local')",
            params![sid, dt, md5, 98.2 - (i % 4) as f64 * 0.3, (i % 3) as i64],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO replay_analysis (score_id, analyzed_at, frames_count, matched_hits, ur, mean_offset_ms, aim_misses, tap_misses, aim_ahead_misses, early_ur, late_ur, nerve_ur_ratio, histogram_json, error_events_json)
             VALUES (?, ?, 5000, 520, 92.0, -1.5, 2, 1, 1, 88.0, 96.0, 1.09, '[]', '[{\"timestamp\":\"00:45:000\",\"pattern\":\"jump\",\"subtype\":\"aim_ahead\",\"offset_ms\":-8.0}]')",
            params![sid, dt],
        )
        .unwrap();
    }
    sync::rebuild_sessions(conn, 35).unwrap();
}

async fn send_req(app: axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[test]
fn test_weighted_percentile_and_all_workout_goals() {
    let wp = weighted_percentile(&[(90.0, 1.0), (95.0, 2.0), (99.0, 1.0)], 50.0);
    assert!((wp - 95.0).abs() < 1e-6);

    let tmp = TempDir::new().unwrap();
    let ctx = make_test_ctx(&tmp);
    let conn = db::get_conn(Some(&tmp.path().join("coach.db"))).unwrap();
    db::init_db(&conn).unwrap();
    seed_coach_db(&conn);

    // Weekly report & debrief
    let wk = build_weekly_report(&conn, 7, &ctx).unwrap();
    assert!(wk["metrics"]["plays"].is_number());
    let prios = wk["priorities"].as_array().unwrap();
    assert!((1..=3).contains(&prios.len()));

    let deb = build_session_debrief(&conn, None, &ctx).unwrap().unwrap();
    assert!(!deb["verdict"].as_str().unwrap().is_empty());
    assert!(deb["best_play"].is_object());
    assert!(!deb["recent_sessions"].as_array().unwrap().is_empty());

    // All 6 goals produce 3 phases with unique md5s
    for g in WORKOUT_GOALS {
        let w = generate_workout(&conn, g.id, 45, Some(42), "NM", &ctx).unwrap();
        assert_eq!(w["goal"], json!(g.id));
        let phases = w["phases"].as_array().unwrap();
        assert_eq!(phases.len(), 3);
        let md5s: Vec<&str> = w["md5s"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let uniq: HashSet<&str> = md5s.iter().copied().collect();
        assert_eq!(md5s.len(), uniq.len());
        assert!(md5s.len() >= 6, "Too few maps for goal {}", g.id);
    }

    // Export safety check when osu!lazer is running
    let mut running_ctx = ctx.clone();
    running_ctx.override_osu_running = Some(true);
    let fake_realm = tmp.path().join("client.realm");
    let fake_bridge = tmp.path().join("RealmBridge");
    std::fs::write(&fake_realm, b"dummy").unwrap();
    std::fs::write(&fake_bridge, b"dummy").unwrap();
    running_ctx.realm_path = fake_realm;
    running_ctx.realm_bridge_bin = fake_bridge;
    let exp = export_collection_to_realm(&["bm_md5_001".to_string()], Some("*coach/today"), None, &running_ctx);
    assert_eq!(exp["ok"], json!(false));
    assert_eq!(exp["osu_running"], json!(true));
}

#[test]
fn test_workout_persistence_played_tracking_adaptation_feedback_and_expand() {
    let tmp = TempDir::new().unwrap();
    let ctx = make_test_ctx(&tmp);
    let conn = db::get_conn(Some(&tmp.path().join("coach_persist.db"))).unwrap();
    db::init_db(&conn).unwrap();
    seed_coach_db(&conn);

    // 1. Pinned workout & played/attempted/completed progression
    let w1 = get_or_create_workout(&conn, "streams_push", 45, false, None, "NM", &ctx).unwrap();
    let md5_first = w1["md5s"][0].as_str().unwrap().to_string();
    assert_eq!(w1["completed_maps"], json!(0));

    // Messy pass -> attempted, not completed
    let ts_fail = (Utc::now() + Duration::seconds(3)).to_rfc3339();
    conn.execute(
        "INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source)
         VALUES ('test-wo-0', ?, ?, 90.5, 'B', 14, 'local')",
        params![ts_fail, md5_first],
    )
    .unwrap();

    let w_try = get_or_create_workout(&conn, "streams_push", 45, false, None, "NM", &ctx).unwrap();
    assert_eq!(w_try["md5s"], w1["md5s"]);
    assert_eq!(w_try["completed_maps"], json!(0));
    assert_eq!(w_try["played_maps"], json!(1));
    let m_try = w_try["phases"][0]["maps"][0].clone();
    assert_eq!(m_try["status"], json!("attempted"));
    assert_eq!(m_try["challenge_passed"], json!(false));
    assert!(m_try["gap_text"].is_string());

    // Clean pass -> completed!
    let ts_pass = (Utc::now() + Duration::seconds(6)).to_rfc3339();
    conn.execute(
        "INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source)
         VALUES ('test-wo-1', ?, ?, 99.6, 'S', 0, 'local')",
        params![ts_pass, md5_first],
    )
    .unwrap();

    let w2 = get_or_create_workout(&conn, "streams_push", 45, false, None, "NM", &ctx).unwrap();
    assert_eq!(w2["md5s"], w1["md5s"]);
    assert_eq!(w2["completed_maps"], json!(1));
    assert_eq!(w2["phases"][0]["maps"][0]["status"], json!("completed"));
    assert_eq!(w2["phases"][0]["maps"][0]["challenge_passed"], json!(true));

    // 2. Like, toggle off like, dislike removes map, expand appends without losing existing
    let m0_md5 = w2["phases"][0]["maps"][0]["md5"].as_str().unwrap().to_string();
    let m0_col = w2["phases"][0]["maps"][0]["collection"].as_str().unwrap().to_string();
    let res_like = record_workout_feedback(&conn, &m0_md5, "streams_push", 45, 1, &m0_col, "NM", &ctx).unwrap();
    assert_eq!(res_like["vote"], json!(1));
    let res_unlike = record_workout_feedback(&conn, &m0_md5, "streams_push", 45, 1, &m0_col, "NM", &ctx).unwrap();
    assert_eq!(res_unlike["vote"], json!(0));

    let m1_md5 = w2["phases"][1]["maps"][0]["md5"].as_str().unwrap().to_string();
    let m1_col = w2["phases"][1]["maps"][0]["collection"].as_str().unwrap().to_string();
    let res_dis = record_workout_feedback(&conn, &m1_md5, "streams_push", 45, -1, &m1_col, "NM", &ctx).unwrap();
    assert_eq!(res_dis["vote"], json!(-1));
    assert_eq!(res_dis["removed"], json!(true));
    assert!(!res_dis["workout"]["md5s"].as_array().unwrap().iter().any(|v| v == &json!(m1_md5)));

    let before_core_len = res_dis["workout"]["phases"][1]["maps"].as_array().unwrap().len();
    let res_exp = expand_workout_pool(&conn, "streams_push", 45, Some("core"), 2, "NM", &ctx).unwrap();
    assert_eq!(res_exp["ok"], json!(true));
    let added = res_exp["added"].as_u64().unwrap() as usize;
    assert!(added >= 1);
    let after_core_len = res_exp["workout"]["phases"][1]["maps"].as_array().unwrap().len();
    assert_eq!(after_core_len, before_core_len + added);
    assert!(!res_exp["workout"]["md5s"].as_array().unwrap().iter().any(|v| v == &json!(m1_md5)));

    // 3. Adaptive step softens when previous workout had 0/4 completed
    let past_ts = (Utc::now() - Duration::hours(3)).to_rfc3339();
    let past_raw = generate_workout(&conn, "streams_push", 45, Some(55), "NM", &ctx).unwrap();
    let past_wo = annotate_workout_progress(&conn, past_raw, &past_ts, None, &ctx).unwrap();
    conn.execute(
        "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json) VALUES ('past-fail-wo', ?, ?)",
        params![past_ts, serde_json::to_string(&past_wo).unwrap()],
    )
    .unwrap();
    for (idx_m, m_val) in past_wo["md5s"].as_array().unwrap().iter().take(4).enumerate() {
        let m_md5 = m_val.as_str().unwrap();
        let sc_ts = (Utc::now() - Duration::hours(2)).to_rfc3339();
        conn.execute(
            "INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source) VALUES (?, ?, ?, 88.5, 'C', 25, 'local')",
            params![format!("past-fail-sc-{idx_m}"), sc_ts, m_md5],
        )
        .unwrap();
    }
    let adapt = compute_workout_adaptation(&conn, &Utc::now().to_rfc3339(), "auto", &ctx).unwrap();
    assert!(adapt["step"].as_i64().unwrap() <= -1);
    assert!(adapt["prev_played"].as_i64().unwrap() >= 4);
    assert_eq!(adapt["prev_completed"], json!(0));
}

#[tokio::test]
async fn test_coach_http_endpoints() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    {
        let conn = db::get_conn(Some(&state.db_path)).unwrap();
        db::init_db(&conn).unwrap();
        seed_coach_db(&conn);
    }

    let app = build_router(state);

    let (st, goals) = send_req(
        app.clone(),
        Request::builder().uri("/api/coach/goals").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(goals["goals"].as_array().unwrap().len(), WORKOUT_GOALS.len());

    let (st, wk) = send_req(
        app.clone(),
        Request::builder().uri("/api/coach/weekly?days=7").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!wk["priorities"].as_array().unwrap().is_empty());

    let (st, deb) = send_req(
        app.clone(),
        Request::builder().uri("/api/coach/debrief").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(deb["verdict"].is_string());

    let (st, wo) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/coach/workout?goal=auto&duration_min=45&seed=123")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(wo["total_maps"].as_u64().unwrap() >= 6);
}
