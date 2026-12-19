use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use lazeriq::analytics::{compute_personal_peak_window, AnalyticsI18n};
use lazeriq::api::{build_router, AppState};
use lazeriq::db;
use lazeriq::sync;

async fn get_json(app: axum::Router, uri: &str) -> (StatusCode, Value) {
    let resp = app
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let val: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, val)
}

#[tokio::test]
async fn test_session_segmentation_and_analytics_endpoints() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());

    {
        let conn = db::get_conn(Some(&state.db_path)).unwrap();
        db::init_db(&conn).unwrap();

        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od)
             VALUES ('md5_a', 'hash_a', 12345, 'Asterisk', 'Luna Lace', 'moonl1ght', 5.84, 175.0, 9.4, 4.2, 8.5)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO collections (name, is_coach_tag, map_count) VALUES ('*streams/flow aim', 1, 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_a', '*streams/flow aim')",
            [],
        )
        .unwrap();

        let times = [
            "2026-12-01T18:00:00+00:00",
            "2026-12-01T18:10:00+00:00",
            "2026-12-01T18:20:00+00:00",
            "2026-12-01T18:30:00+00:00",
            "2026-12-01T18:40:00+00:00",
            "2026-12-01T18:50:00+00:00",
            // Session 2 (3 hours later, 7-digit .NET fractional seconds)
            "2026-12-01T22:00:00.1234567+00:00",
            "2026-12-01T22:10:00.8009438+00:00",
        ];

        for (idx, t) in times.iter().enumerate() {
            let sid = format!("sc_{idx}");
            let acc = 98.5 - (idx as f64) * 0.2;
            let ur = 85.0 + (idx as f64) * 3.0;
            conn.execute(
                "INSERT INTO scores (score_id, date_utc, md5, mods, acc, pp, rank_int, grade, max_combo, n300, n100, n50, nmiss, source)
                 VALUES (?, ?, 'md5_a', 'NM', ?, 450.0, 4, 'S', 900, 900, 10, 0, 1, 'local')",
                rusqlite::params![sid, t, acc],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO replay_analysis (
                    score_id, analyzed_at, frames_count, matched_hits, ur, ur_streams, mean_offset_ms,
                    aim_misses, tap_misses, early_ur, late_ur, nerve_ur_ratio, histogram_json, error_events_json
                 ) VALUES (?, ?, 10000, 900, ?, ?, -3.2, 1, 0, 82.0, 90.0, 1.098, '[]', '[]')",
                rusqlite::params![sid, t, ur, ur - 4.0],
            )
            .unwrap();
        }

        let n_sessions = sync::rebuild_sessions(&conn, 35).unwrap();
        assert_eq!(n_sessions, 2);

        let tr = AnalyticsI18n {
            locales_dir: &state.locales_dir,
            lang: "en",
        };
        let pw = compute_personal_peak_window(&conn, 120, &tr).unwrap();
        assert_eq!(pw["source"], json!("fallback"));
        assert_eq!(pw["warmup_end"], json!(15));
        assert_eq!(pw["peak_end"], json!(55));
    }

    let app = build_router(state);

    let (st, _) = get_json(app.clone(), "/api/health").await;
    assert_eq!(st, StatusCode::OK);

    let (st, ov) = get_json(app.clone(), "/api/overview?range_days=90").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov["totals"]["sessions"], json!(2));
    assert_eq!(ov["totals"]["analyzed_replays"], json!(8));
    assert!(ov["replay_summary"]["avg_ur"].is_number());
    assert_eq!(ov["replay_summary"]["errors"]["aim_misses"], json!(8));

    let (st, tr) = get_json(app.clone(), "/api/trends?range_days=90&group_by=week").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!tr["timeline"].as_array().unwrap().is_empty());
    assert!(!tr["focus_drift"].as_array().unwrap().is_empty());

    let (st, sess_body) = get_json(app.clone(), "/api/sessions").await;
    assert_eq!(st, StatusCode::OK);
    let sess_list = sess_body["sessions"].as_array().unwrap();
    assert_eq!(sess_list.len(), 2);

    let s1_id = sess_list[1]["session_id"].as_i64().unwrap();
    let (st, s_det) = get_json(app.clone(), &format!("/api/sessions/{s1_id}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_det["plays"].as_array().unwrap().len(), 6);
    assert!(s_det["session"]["fatigue_ur_delta"].as_f64().unwrap() > 0.0);

    // 404 on unknown session
    let (st, _) = get_json(app.clone(), "/api/sessions/99999").await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, sc_body) = get_json(app.clone(), "/api/scores?search=Luna").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sc_body["scores"].as_array().unwrap().len(), 8);

    let (st, rep) = get_json(app.clone(), "/api/scores/sc_0/replay").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rep["score"]["title"], json!("Luna Lace"));
    assert_eq!(rep["analysis"]["ur"], json!(85.0));

    // 7-day range and custom calendar ranges
    let (st, ov7) = get_json(app.clone(), "/api/overview?range_days=7").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov7["range_scores"], json!(8));

    let (st, ov_cal) = get_json(
        app.clone(),
        "/api/overview?range_days=0&date_from=2026-12-01&date_to=2026-12-01",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov_cal["range_scores"], json!(8));
    assert_eq!(ov_cal["window"]["start"], json!("2026-12-01"));
    assert_eq!(ov_cal["window"]["end"], json!("2026-12-01"));

    let (st, ov_empty) = get_json(
        app.clone(),
        "/api/overview?range_days=0&date_from=2026-12-05&date_to=2026-12-10",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ov_empty["range_scores"], json!(0));
    assert_eq!(ov_empty["replay_summary"]["errors"], json!({}));

    let (st, tr_day) = get_json(
        app.clone(),
        "/api/trends?range_days=0&date_from=2026-12-01&date_to=2026-12-01&group_by=day",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let tl = tr_day["timeline"].as_array().unwrap();
    assert_eq!(tl.len(), 1);
    assert_eq!(tl[0]["period"], json!("2026-12-01"));

    let (st, sc_cal) = get_json(
        app.clone(),
        "/api/scores?range_days=0&date_from=2026-12-05&date_to=2026-12-10",
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sc_cal["scores"].as_array().unwrap().len(), 0);

    // Invalid group_by returns 422
    let (st, _) = get_json(app.clone(), "/api/trends?group_by=year").await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
}
