use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::coach_engine;
use lazeriq::db;
use rusqlite::params;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

async fn get_json(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

async fn send_json(app: &axum::Router, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[tokio::test]
async fn test_i18n_api_switching_en_and_ru_parity() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app = build_router(state);

    let (st, settings_body) = get_json(&app, "/api/settings").await;
    assert_eq!(st, StatusCode::OK);
    let mut cur = settings_body["settings"].clone();

    // Switch to English
    cur["ui"] = json!({ "language": "en" });
    let (st_en, put_en) = send_json(&app, "PUT", "/api/settings", cur.clone()).await;
    assert_eq!(st_en, StatusCode::OK);
    assert_eq!(put_en["ok"], true);

    let (st_i1, r_en) = get_json(&app, "/api/i18n").await;
    assert_eq!(st_i1, StatusCode::OK);
    assert_eq!(r_en["lang"], "en");
    assert_eq!(r_en["configured"], "en");
    assert_eq!(r_en["strings"]["nav.overview"], "Overview");

    // Switch to Russian
    cur["ui"] = json!({ "language": "ru" });
    let (st_ru, put_ru) = send_json(&app, "PUT", "/api/settings", cur).await;
    assert_eq!(st_ru, StatusCode::OK);
    assert_eq!(put_ru["ok"], true);
    assert_eq!(put_ru["language_changed"], true);

    let (st_i2, r_ru) = get_json(&app, "/api/i18n").await;
    assert_eq!(st_i2, StatusCode::OK);
    assert_eq!(r_ru["lang"], "ru");
    assert_eq!(r_ru["strings"]["nav.overview"], "Обзор");
    assert_eq!(r_ru["strings"]["nav.coach"], "Коуч");
    assert!(r_ru["info"].get("editable_ru_path").is_none());
}

#[tokio::test]
async fn test_embedded_assets_work_without_disk_frontend_or_locales() {
    let tmp = TempDir::new().unwrap();
    let mut state = AppState::for_test(tmp.path());
    // Point frontend_dir & locales_dir to nonexistent paths -> must serve purely from rust-embed!
    state.frontend_dir = tmp.path().join("no_frontend_dir");
    state.locales_dir = tmp.path().join("no_locales_dir");
    let _conn = state.open_db().unwrap();
    let app = build_router(state);

    // 1. Index HTML from rust-embed
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let html = String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec())
        .unwrap();
    assert!(html.contains("LAZERIQ"));
    assert!(html.contains("/static/app.js?v="));

    // 2. Static JS & CSS from rust-embed
    for path in ["/static/app.js", "/static/styles.css"] {
        let r = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "failed embedded asset: {path}");
        let body = r.into_body().collect().await.unwrap().to_bytes();
        assert!(body.len() > 1000);
    }

    // 3. Embedded locales ru & en
    let (st, i18n_ru) = get_json(&app, "/api/i18n?lang=ru").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(i18n_ru["strings"]["nav.coach"], "Коуч");
    let (st2, i18n_en) = get_json(&app, "/api/i18n?lang=en").await;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(i18n_en["strings"]["nav.coach"], "Coach");
}

#[test]
fn test_workout_respects_user_optional_filters() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let conn = db::get_conn(Some(&state.db_path)).unwrap();
    db::init_db(&conn).unwrap();

    // Seed beatmaps both inside and outside the user's AR/CS/BPM window
    for i in 0..80 {
        let md5 = format!("flt_map_{i:03}");
        let in_window = i < 40;
        let ar = if in_window { 9.5 } else { 8.2 };
        let cs = if in_window { 4.1 } else { 5.6 };
        let bpm = if in_window { 185.0 } else { 135.0 };
        let sr = 4.6 + (i % 10) as f64 * 0.2;
        conn.execute(
            "INSERT INTO beatmaps (
                md5, hash, online_id, artist, title, diff_name,
                star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, status
            ) VALUES (?, '', ?, 'Artist', ?, 'Extra', ?, ?, ?, ?, 8.5, 6.0, 145000, 650, 1)",
            params![md5, 90000 + i, format!("Stream Map {i}"), sr, bpm, ar, cs],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name) VALUES (?, '*streams/regular')",
            params![md5],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT OR REPLACE INTO collections (name, map_count, is_coach_tag) VALUES ('*streams/regular', 80, 1)",
        [],
    )
    .unwrap();

    // Seed a few recent plays so target SR is anchored around ~5.4
    for s in 0..8 {
        conn.execute(
            "INSERT INTO scores (
                score_id, date_utc, md5, mods, acc, pp, rank_int, grade,
                max_combo, n300, n100, n50, nmiss, source
            ) VALUES (?, ?, ?, 'NM', 97.5, 220.0, 4, 'S', 450, 580, 12, 0, 1, 'local')",
            params![
                format!("sc_{s}"),
                format!("2026-12-10T18:0{s}:00+00:00"),
                format!("flt_map_{s:03}"),
            ],
        )
        .unwrap();
    }

    state.save_settings(&json!({
        "workout": {
            "ar_min": 9.3,
            "ar_max": 9.8,
            "cs_min": 3.8,
            "cs_max": 4.4,
            "bpm_min": 170,
            "bpm_max": 210
        }
    }));

    let ctx = state.coach_context();
    let w = coach_engine::generate_workout(&conn, "streams_push", 30, Some(11), "NM", &ctx)
        .unwrap();
    let phases = w["phases"].as_array().unwrap();
    let all_maps: Vec<&Value> = phases
        .iter()
        .flat_map(|ph| ph["maps"].as_array().unwrap().iter())
        .collect();
    assert!(all_maps.len() >= 4, "expected >= 4 maps, got {}", all_maps.len());
    for m in all_maps {
        let ar = m["ar"].as_f64().unwrap();
        let cs = m["cs"].as_f64().unwrap();
        let bpm = m["bpm"].as_f64().unwrap();
        assert!((9.3..=9.8).contains(&ar), "AR {ar} out of bounds");
        assert!((3.8..=4.4).contains(&cs), "CS {cs} out of bounds");
        assert!((170.0..=210.0).contains(&bpm), "BPM {bpm} out of bounds");
    }
    state.reset_settings();
}

#[tokio::test]
async fn test_settings_autodetect_reset_and_shutdown_guard() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app = build_router(state);

    let (st_auto, auto_body) = send_json(&app, "POST", "/api/settings/autodetect", json!({})).await;
    assert_eq!(st_auto, StatusCode::OK);
    assert_eq!(auto_body["ok"], true);
    assert!(auto_body.get("env").is_some());

    let (st_put, put_body) = send_json(
        &app,
        "PUT",
        "/api/settings",
        json!({ "workout": { "warn_ar_below": 9.2, "fresh_days": 7 } }),
    )
    .await;
    assert_eq!(st_put, StatusCode::OK);
    assert_eq!(put_body["settings"]["workout"]["warn_ar_below"], 9.2);
    assert_eq!(put_body["settings"]["workout"]["fresh_days"], 7);

    let (st_rst, rst_body) = send_json(&app, "POST", "/api/settings/reset", json!({})).await;
    assert_eq!(st_rst, StatusCode::OK);
    assert_eq!(rst_body["ok"], true);
    assert_eq!(rst_body["settings"]["workout"]["fresh_days"], 5);

    // Shutdown endpoint responds 200 OK without exiting test runner (allow_process_exit=false)
    let (st_sd, sd_body) = send_json(&app, "POST", "/api/system/shutdown", json!({})).await;
    assert_eq!(st_sd, StatusCode::OK);
    assert_eq!(sd_body["ok"], true);

    // Health reports platform, pid, app_version
    let (st_h, h_body) = get_json(&app, "/api/health").await;
    assert_eq!(st_h, StatusCode::OK);
    assert_eq!(h_body["status"], "ok");
    assert!(h_body["pid"].as_u64().unwrap_or(0) > 0);
    assert!(matches!(
        h_body["platform"].as_str(),
        Some("linux") | Some("windows")
    ));
}
