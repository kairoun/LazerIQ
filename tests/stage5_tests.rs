use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::db;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tower::ServiceExt;

#[allow(clippy::too_many_arguments)]
fn make_frame(
    state_num: i64,
    time_live: f64,
    acc: f64,
    ur: f64,
    misses: i64,
    hp: f64,
    md5: &str,
    title: &str,
    hits300: i64,
    score: i64,
    player_name: &str,
    profile_name: &str,
    mods_name: &str,
    failed: bool,
) -> Value {
    let mods_arr = if mods_name.is_empty() {
        json!([])
    } else {
        json!([{ "acronym": mods_name }])
    };
    json!({
        "state": {
            "number": state_num,
            "name": if state_num == 2 { "play" } else { "menu" }
        },
        "profile": { "name": profile_name },
        "beatmap": {
            "checksum": md5,
            "title": title,
            "artist": "Asterisk",
            "version": "moonl1ght",
            "time": { "live": time_live, "firstObject": 0, "lastObject": 100000 },
            "stats": {
                "stars": { "live": 5.84, "total": 5.84 },
                "bpm": { "common": 175 }
            }
        },
        "play": {
            "failed": failed,
            "playerName": player_name,
            "score": score,
            "accuracy": acc,
            "combo": { "current": 150, "max": 220 },
            "hits": {
                "300": hits300,
                "100": if hits300 > 0 { 4 } else { 0 },
                "50": 0,
                "0": misses
            },
            "unstableRate": ur,
            "pp": { "current": 180.0, "fc": 320.0 },
            "healthBar": { "normal": hp },
            "mods": { "name": mods_name, "array": mods_arr }
        }
    })
}

#[test]
fn test_live_monitor_attempt_state_machine_and_alerts() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let mon = Arc::clone(&state.live_monitor);

    let t0 = Utc.with_ymd_and_hms(2026, 12, 12, 18, 0, 0).unwrap();

    // Preview time bleed-through (76% with 0 hits) resetting to 0% must NOT log a retry!
    mon.process_tosu_frame(
        &make_frame(5, 76000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0),
    );
    mon.process_tosu_frame(
        &make_frame(2, 76000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::seconds(1)),
    );
    let no_retry = mon.process_tosu_frame(
        &make_frame(2, 500.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::seconds(2)),
    );
    assert!(no_retry.is_none());

    // Real gameplay progresses to 35% with hits
    mon.process_tosu_frame(
        &make_frame(2, 35000.0, 97.2, 96.0, 2, 180.0, "abc123", "Luna Lace", 120, 50000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::seconds(35)),
    );

    // Real retry: resets to start (time<=4s, hits=0, score=0)
    let fin_retry = mon
        .process_tosu_frame(
            &make_frame(2, 500.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(38)),
        )
        .expect("retry attempt expected");
    assert_eq!(fin_retry["outcome"], "retry");
    assert_eq!(fin_retry["progress_pct"], 35.0);

    // Trigger 3 more real retries -> mindblock alert
    for k in 0..3 {
        let base = t0 + Duration::minutes(1 + k);
        mon.process_tosu_frame(
            &make_frame(2, 28000.0, 96.5, 105.0, 3, 180.0, "abc123", "Luna Lace", 90, 50000, "kairoun", "kairoun", "", false),
            Some(base),
        );
        let fin = mon
            .process_tosu_frame(
                &make_frame(2, 400.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
                Some(base + Duration::seconds(3)),
            )
            .expect("retry expected");
        assert_eq!(fin["outcome"], "retry");
    }

    let alerts = mon.evaluate_alerts(Some(t0 + Duration::minutes(5)));
    assert!(
        alerts.iter().any(|a| a["type"] == "mindblock"),
        "expected mindblock alert, got: {alerts:?}"
    );

    // Complete a pass (playing -> results)
    mon.process_tosu_frame(
        &make_frame(2, 99000.0, 99.1, 84.0, 0, 180.0, "abc123", "Luna Lace", 400, 50000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(6)),
    );
    let fin_pass = mon
        .process_tosu_frame(
            &make_frame(7, 100000.0, 99.1, 84.0, 0, 180.0, "abc123", "Luna Lace", 400, 50000, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::minutes(6) + Duration::seconds(2)),
        )
        .expect("pass expected");
    assert_eq!(fin_pass["outcome"], "pass");

    // Quit mid-map
    mon.process_tosu_frame(
        &make_frame(2, 1000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(7)),
    );
    mon.process_tosu_frame(
        &make_frame(2, 22000.0, 98.5, 92.0, 0, 150.0, "abc123", "Luna Lace", 80, 50000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(7) + Duration::seconds(20)),
    );
    let fin_quit = mon
        .process_tosu_frame(
            &make_frame(5, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::minutes(7) + Duration::seconds(22)),
        )
        .expect("quit expected");
    assert_eq!(fin_quit["outcome"], "quit");

    // Fail mid-map (HP drops to 0 / failed=True)
    mon.process_tosu_frame(
        &make_frame(2, 1000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(8)),
    );
    mon.process_tosu_frame(
        &make_frame(2, 42000.0, 98.5, 92.0, 8, 0.0, "abc123", "Luna Lace", 120, 50000, "kairoun", "kairoun", "", true),
        Some(t0 + Duration::minutes(8) + Duration::seconds(40)),
    );
    let fin_fail = mon
        .process_tosu_frame(
            &make_frame(5, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::minutes(8) + Duration::seconds(42)),
        )
        .expect("fail expected");
    assert_eq!(fin_fail["outcome"], "fail");

    // Multiplayer pass: playing -> multiplayer (11) at 99.5% without state 7
    mon.process_tosu_frame(
        &make_frame(2, 1000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(8) + Duration::seconds(50)),
    );
    mon.process_tosu_frame(
        &make_frame(2, 99500.0, 98.6, 95.0, 4, 180.0, "abc123", "Luna Lace", 380, 50000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::minutes(9) + Duration::seconds(30)),
    );
    let fin_mp_pass = mon
        .process_tosu_frame(
            &make_frame(11, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::minutes(9) + Duration::seconds(32)),
        )
        .expect("multiplayer pass expected");
    assert_eq!(fin_mp_pass["outcome"], "pass");

    // Verify DB persistence: 4 retries + 1 pass + 1 quit + 1 fail + 1 multiplayer pass = 8
    let conn = db::get_conn(Some(&state.db_path)).unwrap();
    let cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM live_attempts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cnt, 8);

    // Sitting idle in menus for 15 minutes must NOT inflate gameplay session duration
    let dur_after_play = mon.get_session_elapsed_min(Some(t0 + Duration::minutes(10)));
    let dur_after_idle = mon.get_session_elapsed_min(Some(t0 + Duration::minutes(25)));
    assert!(dur_after_play > 0.0);
    assert_eq!(dur_after_idle, dur_after_play);
    assert!(dur_after_play < 6.0);
}

#[test]
fn test_replay_watching_and_scrubbing_ignored() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let mon = Arc::clone(&state.live_monitor);

    let t0 = Utc.with_ymd_and_hms(2026, 12, 12, 20, 0, 0).unwrap();

    // Case 1: Scrubbing timeline inside a replay must log ZERO attempts
    mon.process_tosu_frame(
        &make_frame(5, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0),
    );
    mon.process_tosu_frame(
        &make_frame(2, 80000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 400, 300000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::seconds(2)),
    );
    assert_eq!(mon.game_state(), "replay");
    assert!(mon
        .process_tosu_frame(
            &make_frame(2, 20000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 120, 90000, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(5)),
        )
        .is_none());
    assert!(mon
        .process_tosu_frame(
            &make_frame(2, 84000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 420, 320000, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(8)),
        )
        .is_none());
    assert!(mon
        .process_tosu_frame(
            &make_frame(2, 82000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 410, 310000, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(10)),
        )
        .is_none());
    assert!(mon
        .process_tosu_frame(
            &make_frame(5, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(12)),
        )
        .is_none());

    // Case 2: Watching another player's replay from 0% -> 100%
    mon.process_tosu_frame(
        &make_frame(2, 1000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 10, 50000, "mrekk", "kairoun", "", false),
        Some(t0 + Duration::minutes(1)),
    );
    assert_eq!(mon.game_state(), "replay");
    assert!(mon
        .process_tosu_frame(
            &make_frame(7, 100000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 500, 50000, "mrekk", "kairoun", "", false),
            Some(t0 + Duration::minutes(3)),
        )
        .is_none());

    // Case 3: Auto / Relax mod play
    mon.process_tosu_frame(
        &make_frame(2, 5000.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 30, 50000, "kairoun", "kairoun", "AT", false),
        Some(t0 + Duration::minutes(4)),
    );
    assert_eq!(mon.game_state(), "replay");
    assert!(mon
        .process_tosu_frame(
            &make_frame(5, 0.0, 98.5, 92.0, 0, 180.0, "abc123", "Luna Lace", 0, 0, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::minutes(5)),
        )
        .is_none());

    let conn = db::get_conn(Some(&state.db_path)).unwrap();
    let cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM live_attempts", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cnt, 0);
}

#[test]
fn test_precise_hit_errors_and_clear_attempts() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let mon = Arc::clone(&state.live_monitor);

    // Start a real play from the beginning, then receive precise hit errors (which filter |x| > 200)
    let t0 = Utc.with_ymd_and_hms(2026, 12, 12, 21, 0, 0).unwrap();
    mon.process_tosu_frame(
        &make_frame(2, 1000.0, 100.0, 0.0, 0, 180.0, "abc123", "Precise Map", 0, 0, "kairoun", "kairoun", "", false),
        Some(t0),
    );
    mon.process_precise_frame(&json!({
        "hitErrors": [-10.0, 10.0, -5.0, 5.0, -15.0, 15.0, 999.0, -350.0]
    }));
    mon.process_tosu_frame(
        &make_frame(2, 25000.0, 99.0, 0.0, 0, 180.0, "abc123", "Precise Map", 100, 50000, "kairoun", "kairoun", "", false),
        Some(t0 + Duration::seconds(24)),
    );
    let fin = mon
        .process_tosu_frame(
            &make_frame(7, 100000.0, 99.0, 0.0, 0, 180.0, "abc123", "Precise Map", 200, 50000, "kairoun", "kairoun", "", false),
            Some(t0 + Duration::seconds(90)),
        )
        .expect("pass expected");
    assert_eq!(fin["outcome"], "pass");
    assert!(fin["live_ur"].as_f64().unwrap_or(0.0) > 80.0);

    let deleted = mon.clear_attempts();
    assert_eq!(deleted, 1);
    assert_eq!(mon.get_snapshot()["session"]["total_attempts"], 0);
}

#[tokio::test]
async fn test_stage5_api_and_websocket() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let _conn = state.open_db().unwrap();
    let app = build_router(state.clone());

    // 1. GET /api/live/status
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/live/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let snap: Value = serde_json::from_slice(&body).unwrap();
    assert!(snap.get("tosu").is_some());
    assert!(snap.get("session").is_some());
    assert!(snap.get("alerts").is_some());
    assert_eq!(snap["game_state"], "offline");

    // 2. GET /api/tosu/status
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/tosu/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = resp2.into_body().collect().await.unwrap().to_bytes();
    let tosu_st: Value = serde_json::from_slice(&body2).unwrap();
    assert!(tosu_st.get("installed").is_some());
    assert!(tosu_st.get("autostart").is_some());
    assert!(tosu_st.get("install").is_some());

    // 3. DELETE /api/live/attempts
    let resp3 = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/live/attempts")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3 = resp3.into_body().collect().await.unwrap().to_bytes();
    let del_v: Value = serde_json::from_slice(&body3).unwrap();
    assert_eq!(del_v["ok"], true);

    // 4. Live WebSocket /ws/live over ephemeral TcpListener
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let ws_url = format!("ws://{addr}/ws/live");
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let first = ws_stream.next().await.unwrap().unwrap();
    let txt = match first {
        WsMsg::Text(t) => t.to_string(),
        other => panic!("Expected text frame, got {other:?}"),
    };
    let msg: Value = serde_json::from_str(&txt).unwrap();
    assert!(msg.get("tosu").is_some());
    assert!(msg.get("game_state").is_some());
    assert!(msg.get("session").is_some());

    // Trigger broadcast and verify subscriber receives live update
    state.live_monitor.broadcast_now();
    let second = tokio::time::timeout(std::time::Duration::from_secs(2), ws_stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let txt2 = match second {
        WsMsg::Text(t) => t.to_string(),
        other => panic!("Expected broadcast text frame, got {other:?}"),
    };
    let msg2: Value = serde_json::from_str(&txt2).unwrap();
    assert!(msg2.get("ts").is_some());

    server_handle.abort();
}

#[tokio::test]
async fn test_beatmap_bg_thumbnail_resize_and_cache() {
    let tmp = TempDir::new().unwrap();
    let osu_dir = tmp.path().join("osu");
    let bg_hash = "ab1234567890abcdef1234567890abcdef";
    let hashed_dir = osu_dir.join("files").join(&bg_hash[0..1]).join(&bg_hash[0..2]);
    std::fs::create_dir_all(&hashed_dir).unwrap();

    // Create a 1920x1080 PNG background in fake osu!lazer files/
    let img = image::RgbImage::from_pixel(1920, 1080, image::Rgb([40, 80, 160]));
    let src_path = hashed_dir.join(bg_hash);
    img.save_with_format(&src_path, image::ImageFormat::Png).unwrap();

    let state = AppState::for_test(tmp.path());
    let _ = lazeriq::settings::save_settings(
        &serde_json::json!({ "paths": { "osu_dir": osu_dir.to_string_lossy().to_string() } }),
        Some(&state.settings_path),
    );

    let conn = state.open_db().unwrap();
    conn.execute(
        "INSERT INTO beatmaps (md5, hash, title, diff_name, bg_hash) VALUES ('testmd5bg', 'h1', 'Test', 'Hard', ?1)",
        [bg_hash],
    )
    .unwrap();
    drop(conn);

    let app = build_router(state);

    // 1. Requesting w=512 returns a resized 512x288 JPEG and writes bg_thumbs cache
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bg/testmd5bg?w=512")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/jpeg");
    assert!(resp
        .headers()
        .get("cache-control")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("immutable"));
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let decoded = image::load_from_memory(&body).unwrap();
    assert_eq!(decoded.width(), 512);
    assert_eq!(decoded.height(), 288);

    let cached_file = tmp.path().join("bg_thumbs").join(format!("{bg_hash}_512.jpg"));
    assert!(cached_file.is_file(), "thumbnail must be cached on disk");

    // 2. Requesting w=160 snaps to 160px bucket (160x90)
    let resp_sm = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bg/testmd5bg?w=160")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_sm.status(), StatusCode::OK);
    let body_sm = resp_sm.into_body().collect().await.unwrap().to_bytes();
    let decoded_sm = image::load_from_memory(&body_sm).unwrap();
    assert_eq!(decoded_sm.width(), 160);
    assert_eq!(decoded_sm.height(), 90);

    // 3. Omitting w preserves original full-res PNG (for replay player compatibility)
    let resp_raw = app
        .oneshot(
            Request::builder()
                .uri("/api/bg/testmd5bg")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_raw.status(), StatusCode::OK);
    assert_eq!(resp_raw.headers().get("content-type").unwrap(), "image/png");
    let body_raw = resp_raw.into_body().collect().await.unwrap().to_bytes();
    let decoded_raw = image::load_from_memory(&body_raw).unwrap();
    assert_eq!(decoded_raw.width(), 1920);
    assert_eq!(decoded_raw.height(), 1080);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_tosu_stop_cleans_up_orphaned_and_pidfile_processes() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Command, Stdio};
    use lazeriq::autostart::AutostartManager;
    use lazeriq::tosu_manager::TosuManager;

    let tmp = TempDir::new().unwrap();
    let proj = tmp.path().join("proj");
    let data_dir = tmp.path().join("data");
    let tosu_dir = tmp.path().join("tosu_bin");
    std::fs::create_dir_all(&proj).unwrap();
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(&tosu_dir).unwrap();

    // Pick an unused high port so we never interfere with any real tosu on 24050
    let settings_path = data_dir.join("settings.json");
    let db_path = data_dir.join("osu_coach.db");
    std::fs::write(
        &settings_path,
        r#"{"service":{"tosu_port":24991,"tosu_autostart":false}}"#,
    )
    .unwrap();

    let fake_tosu = tosu_dir.join("tosu");
    std::fs::write(&fake_tosu, "#!/usr/bin/env bash\nexec -a \"$0\" sleep 30\n").unwrap();
    let mut perms = std::fs::metadata(&fake_tosu).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_tosu, perms).unwrap();

    let mut auto = AutostartManager::default();
    auto.xdg_autostart_dir = data_dir.join("xdg");
    auto.data_dir = data_dir.clone();

    let mgr = TosuManager::new(
        proj.clone(),
        data_dir.clone(),
        tosu_dir.clone(),
        settings_path.clone(),
        db_path.clone(),
        lazeriq::config::project_root().join("locales"),
        auto.clone(),
    );

    // 1. Spawn an ORPHANED process whose argv[0] is our managed `tosu` binary (proc_lock = None, no pidfile!)
    let mut orphan = Command::new(&fake_tosu)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let orphan_pid = orphan.id();
    std::thread::sleep(std::time::Duration::from_millis(120));
    assert!(orphan.try_wait().unwrap().is_none());

    // Simulate tracked PID file from a previous crashed LAZERIQ process
    std::fs::write(mgr.pid_file_path(), format!("{orphan_pid}\n")).unwrap();
    assert!(mgr.is_managed_running());

    // Calling stop_tosu_managed() must terminate the orphaned process and remove tosu.pid
    let res = mgr.stop_tosu_managed();
    assert_eq!(res["ok"], true);
    let _ = orphan.wait();
    assert!(!mgr.pid_file_path().exists());
    assert!(!mgr.is_managed_running());

    // 2. Spawn another orphaned process WITHOUT a pidfile (e.g. upgraded from older LAZERIQ)
    let mut orphan2 = Command::new(&fake_tosu)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(120));
    assert!(orphan2.try_wait().unwrap().is_none());

    // stop_tosu() (Settings / Live UI button) must find it by managed binary path and terminate it cleanly
    let res2 = mgr.stop_tosu();
    assert_eq!(res2["ok"], true);
    let _ = orphan2.wait();
    assert!(!mgr.is_managed_running());
}
