use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::autostart::{AutostartManager, XDG_AUTOSTART_NAME};
use lazeriq::config;
use lazeriq::db;
use lazeriq::i18n;
use lazeriq::platform_utils;
use lazeriq::settings;
use rusqlite::Connection;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = if let Some(p) = payload {
        builder = builder.header("content-type", "application/json");
        Body::from(p.to_string())
    } else {
        Body::empty()
    };
    let resp = app.clone().oneshot(builder.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed = serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null);
    (status, parsed)
}

#[test]
fn test_locale_files_have_identical_keys_and_valid_json() {
    let locales_dir = config::locales_dir();
    let en = i18n::get_bundle_in(&locales_dir, Some("en"));
    let ru = i18n::get_bundle_in(&locales_dir, Some("ru"));

    assert!(en.len() > 200, "en.json should have >200 keys");
    assert!(ru.len() > 200, "ru.json should have >200 keys");

    let en_keys: HashSet<&String> = en.keys().collect();
    let ru_keys: HashSet<&String> = ru.keys().collect();

    let missing_in_ru: Vec<&&String> = en_keys.difference(&ru_keys).collect();
    let extra_in_ru: Vec<&&String> = ru_keys.difference(&en_keys).collect();

    assert!(
        missing_in_ru.is_empty(),
        "Keys missing in ru.json: {:?}",
        missing_in_ru
    );
    assert!(
        extra_in_ru.is_empty(),
        "Extra keys in ru.json: {:?}",
        extra_in_ru
    );
}

#[test]
fn test_detect_system_language_linux_and_windows_and_plurals() {
    let env_ru = HashMap::from([("LANG".to_string(), "ru_RU.UTF-8".to_string())]);
    assert_eq!(
        i18n::detect_system_language_with(false, None, |k| env_ru.get(k).cloned()),
        "ru"
    );

    let env_en = HashMap::from([("LANG".to_string(), "en_US.UTF-8".to_string())]);
    assert_eq!(
        i18n::detect_system_language_with(false, None, |k| env_en.get(k).cloned()),
        "en"
    );

    // LC_ALL=C.UTF-8 takes precedence over LANG=ru_RU.UTF-8
    let env_c = HashMap::from([
        ("LANG".to_string(), "ru_RU.UTF-8".to_string()),
        ("LC_ALL".to_string(), "C.UTF-8".to_string()),
    ]);
    assert_eq!(
        i18n::detect_system_language_with(false, None, |k| env_c.get(k).cloned()),
        "en"
    );

    // Windows primary lang ID 0x19 (0x0419 ru-RU) vs 0x09 (0x0409 en-US)
    assert_eq!(
        i18n::detect_system_language_with(true, Some(0x0419), |_| None),
        "ru"
    );
    assert_eq!(
        i18n::detect_system_language_with(true, Some(0x0409), |_| None),
        "en"
    );

    // Pluralization parity
    assert!(i18n::plural_misses(1, Some("en")).contains("1"));
    assert!(i18n::plural_misses(5, Some("en")).contains("5"));
    assert_ne!(
        i18n::plural_misses(1, Some("ru")),
        i18n::plural_misses(2, Some("ru"))
    );
    assert_ne!(
        i18n::plural_misses(2, Some("ru")),
        i18n::plural_misses(5, Some("ru"))
    );
    assert_eq!(
        i18n::plural_misses(11, Some("ru")).split_whitespace().nth(1),
        i18n::plural_misses(5, Some("ru")).split_whitespace().nth(1)
    );
}

#[test]
fn test_settings_sanitize_save_and_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let sp = tmp.path().join("settings.json");
    let db_p = tmp.path().join("empty.db");

    let cfg = settings::get_settings_with_db(Some(&sp), Some(&db_p));
    assert!(sp.exists());
    assert_eq!(cfg.workout.ar_min, None);
    assert_eq!(cfg.workout.export_collection_name, "*coach/today");

    let updated = settings::save_settings_with_db(
        &json!({
            "profile": { "user_id": 123456, "username": "testplayer", "online_sync": false },
            "workout": {
                "ar_min": 9.2,
                "ar_max": 10.0,
                "cs_max": 4.5,
                "sr_offset": -0.4,
                "excluded_collections": ["*skillset/reading"],
                "export_collection_name": "*my/train"
            },
            "live": { "session_gap_minutes": 45, "mindblock_retries": 6, "alert_fatigue": false }
        }),
        Some(&sp),
        Some(&db_p),
    );

    assert_eq!(updated.profile.user_id, 123456);
    assert!(!updated.profile.online_sync);
    assert_eq!(updated.workout.ar_min, Some(9.2));
    assert_eq!(updated.workout.sr_offset, -0.4);
    assert_eq!(updated.workout.export_collection_name, "*my/train");
    assert_eq!(updated.live.session_gap_minutes, 45);
    assert!(!updated.live.alert_fatigue);

    let reloaded = settings::get_settings_with_db(Some(&sp), Some(&db_p));
    assert_eq!(reloaded.workout.ar_min, Some(9.2));

    let fresh = settings::reset_settings_with_db(Some(&sp), Some(&db_p));
    assert_eq!(fresh.workout.ar_min, None);
    assert_eq!(fresh.live.session_gap_minutes, 35);
}

#[test]
fn test_appimage_and_windows_writable_data_dir_resolution_and_share_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("proj");
    let home = tmp.path().join("home");

    // 1. Linux AppImage -> $XDG_DATA_HOME/lazeriq/data
    let xdg = tmp.path().join("xdg_data");
    let appimage_env = HashMap::from([
        (
            "APPIMAGE".to_string(),
            "/tmp/LAZERIQ-v1.0.0-x86_64.AppImage".to_string(),
        ),
        (
            "XDG_DATA_HOME".to_string(),
            xdg.to_string_lossy().into_owned(),
        ),
    ]);
    let resolved_linux =
        settings::resolve_data_dir_with(false, &root, &home, |k| appimage_env.get(k).cloned());
    assert_eq!(resolved_linux, xdg.join("lazeriq").join("data"));

    // 2. Packaged Windows -> %LOCALAPPDATA%\LAZERIQ\data
    let local_app = tmp.path().join("LocalApp");
    let win_env = HashMap::from([
        ("LAZERIQ_PACKAGED".to_string(), "1".to_string()),
        (
            "LOCALAPPDATA".to_string(),
            local_app.to_string_lossy().into_owned(),
        ),
    ]);
    let resolved_win =
        settings::resolve_data_dir_with(true, &root, &home, |k| win_env.get(k).cloned());
    assert_eq!(resolved_win, local_app.join("LAZERIQ").join("data"));

    // 3. Share-read file copy works cleanly
    let src = tmp.path().join("src.bin");
    let dst = tmp.path().join("dst.bin");
    let payload = b"LAZERIQ_REALM_BYTES_".repeat(512);
    fs::write(&src, &payload).unwrap();
    platform_utils::copy_file_share_read(&src, &dst).unwrap();
    assert_eq!(fs::read(&dst).unwrap(), payload);
}

#[test]
fn test_parse_launcher_command_env_vars_and_appimage_env_cleanup() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_app = tmp.path().join("osu.AppImage");
    fs::write(&fake_app, "#!/bin/sh\n").unwrap();
    let fake_app_str = fake_app.to_string_lossy().into_owned();

    // 1. `/usr/bin/env PIPEWIRE_LATENCY=32/44100 "/path/osu.AppImage" %u`
    let (env1, argv1, res1) = settings::parse_launcher_command(&format!(
        "/usr/bin/env PIPEWIRE_LATENCY=32/44100 \"{fake_app_str}\" %u"
    ));
    assert_eq!(
        env1.get("PIPEWIRE_LATENCY").map(String::as_str),
        Some("32/44100")
    );
    assert_eq!(argv1, vec![fake_app_str.clone()]);
    assert_eq!(res1.as_deref(), Some(fake_app_str.as_str()));

    // 2. Direct `PIPEWIRE_LATENCY=32/44100 "/path/osu.AppImage"` without `/usr/bin/env`
    let (env2, argv2, res2) = settings::parse_launcher_command(&format!(
        "PIPEWIRE_LATENCY=32/44100 \"{fake_app_str}\""
    ));
    assert_eq!(
        env2.get("PIPEWIRE_LATENCY").map(String::as_str),
        Some("32/44100")
    );
    assert_eq!(argv2, vec![fake_app_str.clone()]);
    assert_eq!(res2.as_deref(), Some(fake_app_str.as_str()));

    // 2b. Outer-quoted command with env var and Cyrillic path
    // e.g. `"PIPEWIRE_LATENCY=32/44100 /home/mpkal/Загрузки/osu.AppImage"`
    let cyr_dir = tmp.path().join("Загрузки");
    fs::create_dir_all(&cyr_dir).unwrap();
    let cyr_app = cyr_dir.join("osu.AppImage");
    fs::write(&cyr_app, "#!/bin/sh\n").unwrap();
    let cyr_app_str = cyr_app.to_string_lossy().into_owned();
    let (env2b, argv2b, res2b) = settings::parse_launcher_command(&format!(
        "\"PIPEWIRE_LATENCY=32/44100 {cyr_app_str}\""
    ));
    assert_eq!(
        env2b.get("PIPEWIRE_LATENCY").map(String::as_str),
        Some("32/44100")
    );
    assert_eq!(argv2b, vec![cyr_app_str.clone()]);
    assert_eq!(res2b.as_deref(), Some(cyr_app_str.as_str()));

    // 3. Direct path with spaces
    let spaced_dir = tmp.path().join("My Games");
    fs::create_dir_all(&spaced_dir).unwrap();
    let spaced_exe = spaced_dir.join("osu!.exe");
    fs::write(&spaced_exe, "").unwrap();
    let spaced_str = spaced_exe.to_string_lossy().into_owned();
    let (env3, argv3, res3) = settings::parse_launcher_command(&spaced_str);
    assert!(env3.is_empty());
    assert_eq!(argv3, vec![spaced_str.clone()]);
    assert_eq!(res3.as_deref(), Some(spaced_str.as_str()));

    // 4. Clean AppImage env strips LAZERIQ's APPDIR/LD_LIBRARY_PATH while preserving extra_env
    let base_env = HashMap::from([
        ("APPDIR".to_string(), "/tmp/.mount_LAZERI123".to_string()),
        (
            "APPIMAGE".to_string(),
            "/home/user/LAZERIQ.AppImage".to_string(),
        ),
        (
            "LD_LIBRARY_PATH".to_string(),
            "/tmp/.mount_LAZERI123/usr/lib:/usr/local/lib".to_string(),
        ),
    ]);
    let cleaned = platform_utils::clean_env_map(base_env, false, Some(&env1));
    assert!(!cleaned.contains_key("APPDIR"));
    assert!(!cleaned.contains_key("APPIMAGE"));
    assert_eq!(
        cleaned.get("LD_LIBRARY_PATH").map(String::as_str),
        Some("/usr/local/lib")
    );
    assert_eq!(
        cleaned.get("PIPEWIRE_LATENCY").map(String::as_str),
        Some("32/44100")
    );
}

#[test]
fn test_extract_launcher_from_proc_skips_shell_wrappers() {
    let tmp = tempfile::tempdir().unwrap();
    let wrapper = tmp.path().join("osu-lazer");
    let appimg = tmp.path().join("osu.AppImage");
    fs::write(&wrapper, "#!/bin/sh\n").unwrap();
    fs::write(&appimg, "").unwrap();

    // 1. `/bin/sh /path/to/osu-lazer` must return `/path/to/osu-lazer`, NEVER `/bin/sh`!
    let p1 = vec!["/bin/sh".to_string(), wrapper.to_string_lossy().into_owned()];
    assert_eq!(
        settings::extract_launcher_from_proc_parts(&p1, None),
        Some(wrapper.to_string_lossy().into_owned())
    );

    // 2. `/usr/bin/env VAR=1 /path/to/osu.AppImage` must return `/path/to/osu.AppImage`, NEVER `/usr/bin/env`!
    let p2 = vec![
        "/usr/bin/env".to_string(),
        "PIPEWIRE_LATENCY=32/44100".to_string(),
        appimg.to_string_lossy().into_owned(),
    ];
    assert_eq!(
        settings::extract_launcher_from_proc_parts(&p2, None),
        Some(appimg.to_string_lossy().into_owned())
    );

    // 3. `bash -c "... osu-lazer ..."` without an executable path must return None, never `/bin/bash`
    let p3 = vec![
        "/bin/bash".to_string(),
        "-c".to_string(),
        "echo osu-lazer".to_string(),
    ];
    assert_eq!(settings::extract_launcher_from_proc_parts(&p3, None), None);

    // 4. Mounted AppImage process prefers APPIMAGE env var over `/tmp/.mount_...`
    let p4 = vec!["/tmp/.mount_osu1234/osu!".to_string()];
    assert_eq!(
        settings::extract_launcher_from_proc_parts(&p4, Some(&appimg.to_string_lossy())),
        Some(appimg.to_string_lossy().into_owned())
    );
}

#[test]
fn test_autostart_xdg_and_appimage_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let old_app = tmp.path().join("LAZERIQ-v1.0.3-x86_64.AppImage");
    let new_app = tmp.path().join("LAZERIQ-v1.0.7-x86_64.AppImage");
    fs::write(&old_app, "#!/bin/sh\n").unwrap();
    fs::write(&new_app, "#!/bin/sh\n").unwrap();

    let fake_autostart = tmp.path().join("xdg_autostart");
    let mgr = AutostartManager {
        is_windows: false,
        xdg_autostart_dir: fake_autostart.clone(),
        data_dir: tmp.path().join("data"),
        project_root: config::project_root(),
    };

    // 1. Enabling autostart writes ~/.config/autostart/lazeriq.desktop
    let old_canon = fs::canonicalize(&old_app).unwrap();
    let res_on = mgr.set_autostart_with(true, Some(old_app.to_str().unwrap()), 8765);
    assert_eq!(res_on["ok"], json!(true));
    let desktop_file = fake_autostart.join(XDG_AUTOSTART_NAME);
    assert!(desktop_file.is_file());
    let content1 = fs::read_to_string(&desktop_file).unwrap();
    assert!(content1.contains(&format!("Exec=\"{}\" --headless", old_canon.display())));
    assert!(mgr.get_autostart_status().enabled);
    assert_eq!(mgr.get_autostart_status().backend, "xdg");

    // 2. Running a newer AppImage updates lazeriq.desktop Exec path
    let new_canon = fs::canonicalize(&new_app).unwrap();
    assert!(mgr.sync_autostart_path_with(Some(new_app.to_str().unwrap()), 8765));
    let content2 = fs::read_to_string(&desktop_file).unwrap();
    assert!(content2.contains(&format!("Exec=\"{}\" --headless", new_canon.display())));
    // Second call is a no-op
    assert!(!mgr.sync_autostart_path_with(Some(new_app.to_str().unwrap()), 8765));

    // 3. Disabling autostart removes the .desktop file
    let res = mgr.set_autostart_with(false, None, 8765);
    assert_eq!(res["ok"], json!(true));
    assert!(!desktop_file.exists());
    assert!(!mgr.get_autostart_status().enabled);
}

#[test]
fn test_sqlite_schema_1_to_1_and_legacy_migrations() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("legacy.db");

    // Simulate an older DB missing migrated columns on beatmaps and live_attempts
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE beatmaps (md5 TEXT PRIMARY KEY, hash TEXT NOT NULL);
             CREATE TABLE live_attempts (id INTEGER PRIMARY KEY AUTOINCREMENT, started_at TEXT NOT NULL);",
        )
        .unwrap();
    }

    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();

    // Verify all 11 tables exist
    let expected_tables = [
        "beatmaps",
        "collections",
        "beatmap_collections",
        "sessions",
        "scores",
        "replay_analysis",
        "profile_snapshots",
        "live_attempts",
        "coach_reports",
        "active_workouts",
        "workout_feedback",
        "beatmap_mod_cache",
    ];
    for tbl in expected_tables {
        let count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?",
                [tbl],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "Table {tbl} must exist");
    }

    // Verify migrated columns exist
    let mut stmt = conn.prepare("PRAGMA table_info(beatmaps)").unwrap();
    let bm_cols: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(bm_cols.contains("bg_hash"));
    assert!(bm_cols.contains("audio_hash"));
    assert!(bm_cols.contains("status"));

    let mut la_stmt = conn.prepare("PRAGMA table_info(live_attempts)").unwrap();
    let la_cols: HashSet<String> = la_stmt
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for c in [
        "diff_name",
        "max_combo",
        "pp",
        "star_rating",
        "artist",
        "n300",
        "n100",
        "n50",
        "pp_fc",
        "bpm",
        "play_sec",
    ] {
        assert!(la_cols.contains(c), "live_attempts must contain migrated column {c}");
    }
}

#[tokio::test]
async fn test_http_endpoints_settings_i18n_static_and_embedded_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let mut state = AppState::for_test(tmp.path());
    let app = build_router(state.clone());

    // 1. Health endpoint
    let (st, health) = send_json(&app, Method::GET, "/api/health", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(health["status"], json!("ok"));
    assert!(health["pid"].as_u64().unwrap_or(0) > 0);
    assert!(!health["app_version"].as_str().unwrap_or("").is_empty());

    // 2. Settings GET / AUTODETECT / PUT / RESET
    let (st, s_get) = send_json(&app, Method::GET, "/api/settings", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(s_get.get("settings").is_some());
    assert!(s_get.get("env").is_some());
    assert!(s_get.get("collections").is_some());

    let (st, s_auto) = send_json(&app, Method::POST, "/api/settings/autodetect", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_auto["ok"], json!(true));

    let (st, s_put) = send_json(
        &app,
        Method::PUT,
        "/api/settings",
        Some(json!({ "workout": { "warn_ar_below": 9.2, "fresh_days": 7 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(s_put["settings"]["workout"]["warn_ar_below"], json!(9.2));
    assert_eq!(s_put["settings"]["workout"]["fresh_days"], json!(7));

    // 3. i18n switching en <-> ru
    let (_, put_en) = send_json(
        &app,
        Method::PUT,
        "/api/settings",
        Some(json!({ "ui": { "language": "en" } })),
    )
    .await;
    assert_eq!(put_en["ok"], json!(true));

    let (st, r_en) = send_json(&app, Method::GET, "/api/i18n", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r_en["lang"], json!("en"));
    assert_eq!(r_en["configured"], json!("en"));
    assert_eq!(r_en["strings"]["nav.overview"], json!("Overview"));

    let (_, put_ru) = send_json(
        &app,
        Method::PUT,
        "/api/settings",
        Some(json!({ "ui": { "language": "ru" } })),
    )
    .await;
    assert_eq!(put_ru["ok"], json!(true));
    assert_eq!(put_ru["language_changed"], json!(true));

    let (_, r_ru) = send_json(&app, Method::GET, "/api/i18n", None).await;
    assert_eq!(r_ru["lang"], json!("ru"));
    assert_eq!(r_ru["strings"]["nav.overview"], json!("Обзор"));
    assert_eq!(r_ru["strings"]["nav.coach"], json!("Коуч"));
    assert!(r_ru["info"].get("editable_ru_path").is_none());

    // 4. Static HTML + JS serving & rust-embed fallback when disk folders are absent
    state.frontend_dir = PathBuf::from("/nonexistent_dev_frontend_dir");
    state.locales_dir = PathBuf::from("/nonexistent_dev_locales_dir");
    let embedded_app = build_router(state);

    let index_resp = embedded_app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(index_resp.status(), StatusCode::OK);
    let index_html = String::from_utf8(
        index_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(index_html.contains("/static/app.js?v="));
    assert!(index_html.contains("/static/styles.css?v="));

    let js_resp = embedded_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/static/i18n.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js_resp.status(), StatusCode::OK);
    assert_eq!(
        js_resp.headers().get("cache-control").unwrap(),
        "no-cache, must-revalidate"
    );

    // 5. Shutdown endpoint (test guard prevents process exit)
    let (st_sd, r_sd) = send_json(&embedded_app, Method::POST, "/api/system/shutdown", None).await;
    assert_eq!(st_sd, StatusCode::OK);
    assert_eq!(r_sd["ok"], json!(true));
}
