use std::collections::HashSet;
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use lazeriq::api::{build_router, AppState};
use lazeriq::coach_engine::{
    compute_workout_adaptation, get_or_create_workout, list_available_coach_skillsets,
    normalize_coach_goal, CoachContext,
};
use lazeriq::db;
use lazeriq::farm_engine::{expand_farm_pool, get_or_create_farm, record_farm_feedback};
use lazeriq::settings::{sanitize_settings, FarmSettings, WorkoutSettings};

fn make_ctx(tmp: &TempDir) -> CoachContext {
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

fn make_synthetic_farm_db(tmp: &TempDir) -> Connection {
    let conn = db::get_conn(Some(&tmp.path().join("test_farm.db"))).unwrap();
    db::init_db(&conn).unwrap();
    let now = Utc::now();

    let beatmaps: &[(&str, &str, i64, i64, i64, &str, &str, &str, &str, f64, f64, f64, f64, f64, f64, f64, i64, &str)] = &[
        ("m_rank_1", "h1", 1001, 101, 1, "ArtistA", "Ranked Flow One", "Extra", "Mapper1", 5.8, 185.0, 9.2, 4.0, 8.5, 5.0, 140000.0, 620, "bg1"),
        ("m_rank_2", "h2", 1002, 102, 1, "ArtistB", "Ranked Jump Two", "Insane", "Mapper2", 6.1, 190.0, 9.3, 4.0, 8.7, 5.0, 130000.0, 580, "bg2"),
        ("m_rank_3", "h3", 1003, 103, 1, "ArtistC", "Ranked Push Three", "Expert", "Mapper3", 6.9, 195.0, 9.5, 4.0, 9.0, 5.5, 145000.0, 710, "bg3"),
        ("m_rank_4", "h4", 1004, 104, 2, "ArtistD", "Approved Choke Four", "Another", "Mapper4", 6.4, 188.0, 9.3, 4.0, 8.8, 5.0, 135000.0, 650, "bg4"),
        ("m_rank_5", "h5", 1005, 105, 1, "ArtistE", "DT Base Five", "Insane", "Mapper5", 4.5, 130.0, 8.4, 4.0, 8.0, 5.0, 175000.0, 510, "bg5"),
        ("m_rank_6", "h6", 1006, 106, 1, "ArtistF", "DT Base Six", "Hyper", "Mapper6", 4.8, 135.0, 8.6, 4.0, 8.2, 5.0, 165000.0, 540, "bg6"),
        ("m_rank_7", "h7", 1007, 107, 1, "ArtistG", "DT Push Seven", "Extra", "Mapper7", 5.1, 140.0, 8.8, 4.0, 8.4, 5.0, 155000.0, 560, "bg7"),
        ("m_rank_8", "h8", 1008, 108, 1, "ArtistH", "HR Base Eight", "Expert", "Mapper8", 5.6, 185.0, 8.8, 3.8, 8.2, 5.0, 140000.0, 600, "bg8"),
        ("m_rank_9", "h9", 1009, 109, 1, "ArtistI", "Ranked Farm Nine", "Extra", "Mapper9", 6.3, 186.0, 9.3, 4.0, 8.8, 5.0, 132000.0, 610, "bg9"),
        ("m_rank_10", "h10", 1010, 110, 1, "ArtistJ", "Ranked Farm Ten", "Extra", "Mapper10", 6.6, 192.0, 9.4, 4.0, 8.9, 5.0, 138000.0, 640, "bg10"),
        // Loved and Graveyard trap maps that MUST NEVER appear in Farm PP
        ("m_loved_1", "h11", 1011, 111, 4, "ArtistK", "Loved Trap Map", "Extra", "Mapper11", 6.3, 188.0, 9.3, 4.0, 8.8, 5.0, 130000.0, 600, "bg11"),
        ("m_grave_1", "h12", 1012, 112, -2, "ArtistL", "Graveyard Trap Map", "Extra", "Mapper12", 6.3, 188.0, 9.3, 4.0, 8.8, 5.0, 130000.0, 600, "bg12"),
    ];

    for b in beatmaps {
        conn.execute(
            "INSERT INTO beatmaps
             (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
              star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, bg_hash)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![b.0, b.1, b.2, b.3, b.4, b.5, b.6, b.7, b.8, b.9, b.10, b.11, b.12, b.13, b.14, b.15, b.16, b.17],
        )
        .unwrap();
    }

    let cols = [
        "*streams/flow aim",
        "*jumps/wide & geometric",
        "*streams/bursts",
        "*tech/aim control",
        "*streams/spaced streams",
    ];
    for c in cols {
        conn.execute(
            "INSERT INTO collections (name, is_coach_tag, map_count) VALUES (?, 1, 10)",
            [c],
        )
        .unwrap();
    }
    for b in beatmaps {
        for c in &cols[..3] {
            conn.execute(
                "INSERT INTO beatmap_collections (md5, collection_name) VALUES (?, ?)",
                params![b.0, c],
            )
            .unwrap();
        }
    }

    for i in 0..8 {
        let dt = (now - Duration::days(1) - Duration::hours(i)).to_rfc3339();
        conn.execute(
            "INSERT INTO scores
             (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade,
              mods, n300, n100, n50, nmiss, online_top_rank)
             VALUES (?, 'local', 'm_rank_1', ?, 98.6, 600, 900000, ?, 4, 'S', 'NM', 590, 8, 0, 0, ?)",
            params![format!("sc_top_{i}"), dt, 290.0 + (i as f64) * 12.0, i + 1],
        )
        .unwrap();
    }

    let choke_dt = (now - Duration::hours(3)).to_rfc3339();
    conn.execute(
        "INSERT INTO scores
         (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade,
          mods, n300, n100, n50, nmiss, online_top_rank)
         VALUES ('sc_choke_4', 'local', 'm_rank_4', ?, 98.2, 420, 810000, 250.0, 3, 'A', 'NM', 630, 12, 0, 2, NULL)",
        [choke_dt],
    )
    .unwrap();

    conn
}

#[test]
fn test_farm_only_ranked_chokes_dislike_expand_and_dt() {
    let tmp = TempDir::new().unwrap();
    let ctx = make_ctx(&tmp);
    let conn = make_synthetic_farm_db(&tmp);

    let farm_nm = get_or_create_farm(&conn, "NM", false, None, "auto", &ctx).unwrap();
    let all_md5s: HashSet<&str> = farm_nm["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["maps"].as_array().unwrap())
        .filter_map(|m| m["md5"].as_str())
        .collect();
    assert!(!all_md5s.is_empty());
    assert!(!all_md5s.contains("m_loved_1"));
    assert!(!all_md5s.contains("m_grave_1"));

    let chokes_sec = farm_nm["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["id"] == "chokes")
        .unwrap();
    assert!(chokes_sec["maps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["md5"] == "m_rank_4"));

    // Dislike removes map immediately
    let first_md5 = all_md5s.iter().next().unwrap().to_string();
    let fb_res = record_farm_feedback(&conn, &first_md5, -1, "", "NM", "auto", &ctx).unwrap();
    assert_eq!(fb_res["ok"], json!(true));
    assert_eq!(fb_res["removed"], json!(true));
    let after_md5s: HashSet<&str> = fb_res["farm"]["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["maps"].as_array().unwrap())
        .filter_map(|m| m["md5"].as_str())
        .collect();
    assert!(!after_md5s.contains(first_md5.as_str()));

    // Expand pool works cleanly
    let exp_res = expand_farm_pool(&conn, "NM", Some("comfortable"), 2, "auto", &ctx).unwrap();
    assert_eq!(exp_res["ok"], json!(true));

    // DT farm uses modded stats & positive expected_pp
    let farm_dt = get_or_create_farm(&conn, "DT", false, None, "auto", &ctx).unwrap();
    assert_eq!(farm_dt["mods"], json!("DT"));
    for sec in farm_dt["sections"].as_array().unwrap() {
        for m in sec["maps"].as_array().unwrap() {
            assert_eq!(m["mods"], json!("DT"));
            assert!(m["expected_pp"].as_f64().unwrap() > 0.0);
        }
    }
}

#[test]
fn test_farm_skillset_selector_and_honest_adaptation() {
    let tmp = TempDir::new().unwrap();
    let ctx = make_ctx(&tmp);
    let conn = make_synthetic_farm_db(&tmp);

    for md5 in ["m_rank_8", "m_rank_9", "m_rank_10"] {
        conn.execute(
            "INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, '*tech/aim control')",
            [md5],
        )
        .unwrap();
    }

    let farm_tech = get_or_create_farm(&conn, "NM", true, None, "*tech/aim control", &ctx).unwrap();
    assert_eq!(farm_tech["skillset"], json!("*tech/aim control"));
    assert_eq!(farm_tech["skillset_label"], json!("Tech / Aim Control"));

    let mut ctx_ru = ctx.clone();
    ctx_ru.lang = "ru".to_string();
    assert_eq!(ctx_ru.localize_skillset("*streams/bursts"), "Стримы / Бёрсты");
    assert_eq!(ctx_ru.localize_skillset("*tech/aim control"), "Тек / Аим-контроль");
    assert_eq!(ctx_ru.localize_skillset("*custom/my-maps"), "custom/my-maps");
    assert!(farm_tech["available_skillsets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["id"] == "*tech/aim control"));
    let picked: HashSet<&str> = farm_tech["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["maps"].as_array().unwrap())
        .filter_map(|m| m["md5"].as_str())
        .collect();
    assert!(!picked.is_empty());
    let allowed: HashSet<&str> = ["m_rank_8", "m_rank_9", "m_rank_10"].into_iter().collect();
    assert!(picked.is_subset(&allowed));

    // Modded workout with DT & separate keys
    let w_nm = get_or_create_workout(&conn, "auto", 30, false, None, "NM", &ctx).unwrap();
    let w_dt = get_or_create_workout(&conn, "auto", 30, false, None, "DT", &ctx).unwrap();
    assert_eq!(w_nm["mods"], json!("NM"));
    assert_eq!(w_dt["mods"], json!("DT"));
    let dt_maps: Vec<&Value> = w_dt["phases"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|ph| ph["maps"].as_array().unwrap())
        .collect();
    assert!(!dt_maps.is_empty());
    for m in dt_maps {
        assert_eq!(m["mods"], json!("DT"));
        assert!(m["bpm"].as_f64().unwrap() > m["base_stats"]["bpm"].as_f64().unwrap());
    }

    // Honest adaptation counts mid-map quits in live_attempts & scans past empty workouts
    let base_dt = chrono::DateTime::parse_from_rfc3339("2026-12-13T12:00:00+00:00").unwrap();
    let past_wo = json!({
        "goal": "auto",
        "mods": "NM",
        "phases": [{
            "id": "core",
            "maps": [
                {"md5": "m_rank_1", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                {"md5": "m_rank_2", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                {"md5": "m_rank_3", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                {"md5": "m_rank_4", "challenge": {"target_acc": 97.5, "max_misses": 3}},
            ],
        }],
    });
    conn.execute(
        "INSERT INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
        params!["2026-12-13:auto:30", base_dt.to_rfc3339(), past_wo.to_string()],
    )
    .unwrap();
    for i in 0..10 {
        let dt_i = (base_dt + Duration::hours(20) + Duration::minutes(i)).to_rfc3339();
        conn.execute(
            "INSERT INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
            params![format!("2026-12-14:empty_{i}:30"), dt_i, json!({"goal":"auto","mods":"NM","phases":[{"id":"core","maps":[{"md5":"m_rank_9"}]}]}).to_string()],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss)
         VALUES ('ad_1', 'local', 'm_rank_1', ?, 98.8, 500, 900000, 4, 'S', 'NM', 1)",
        [(base_dt + Duration::minutes(10)).to_rfc3339()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss)
         VALUES ('ad_2', 'local', 'm_rank_2', ?, 99.0, 500, 900000, 4, 'S', 'HD', 0)",
        [(base_dt + Duration::minutes(15)).to_rfc3339()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss)
         VALUES ('ad_3', 'local', 'm_rank_3', ?, 95.2, 300, 700000, 3, 'A', 'NM', 8)",
        [(base_dt + Duration::minutes(20)).to_rfc3339()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO live_attempts (started_at, ended_at, md5, title, mods, outcome, progress_pct, live_acc, misses)
         VALUES (?, ?, 'm_rank_4', 'Map4', 'NM', 'quit', 45.0, 94.0, 9)",
        params![
            (base_dt + Duration::minutes(25)).to_rfc3339(),
            (base_dt + Duration::minutes(26)).to_rfc3339()
        ],
    )
    .unwrap();

    let adapt = compute_workout_adaptation(&conn, &(base_dt + Duration::days(2)).to_rfc3339(), "auto", &ctx).unwrap();
    assert_eq!(adapt["prev_played"], json!(4));
    assert_eq!(adapt["prev_completed"], json!(2));
    assert_eq!(adapt["prev_rate"], json!(50));
    assert!(adapt["label"].as_str().unwrap().contains("2/4"));
}

#[tokio::test]
async fn test_farm_http_endpoints() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    {
        let src = make_synthetic_farm_db(&tmp);
        drop(src);
        std::fs::copy(tmp.path().join("test_farm.db"), &state.db_path).unwrap();
    }

    let app = build_router(state);
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/farm/recommendations?mods=NM&seed=7")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["mods"], json!("NM"));
    assert_eq!(body["sections"].as_array().unwrap().len(), 3);
    assert!(body["total_maps"].as_u64().unwrap() > 0);
}

#[test]
fn test_coach_exact_skillset_workout_and_available_list() {
    let tmp = TempDir::new().unwrap();
    let conn = make_synthetic_farm_db(&tmp);
    let ctx = make_ctx(&tmp);

    assert_eq!(normalize_coach_goal("streams_push"), "streams_push");
    assert_eq!(normalize_coach_goal("*streams/bursts"), "*streams/bursts");
    assert_eq!(normalize_coach_goal("nonexistent"), "auto");

    let avail = list_available_coach_skillsets(&conn, &ctx);
    assert!(
        avail.iter().any(|s| s["id"] == json!("*streams/bursts")),
        "expected *streams/bursts in available coach skillsets: {avail:?}"
    );

    let wo = get_or_create_workout(&conn, "*streams/bursts", 30, true, Some(42), "NM", &ctx).unwrap();
    assert_eq!(wo["goal"], json!("*streams/bursts"));
    assert!(wo["total_maps"].as_u64().unwrap() > 0);
    assert!(wo["available_skillsets"].as_array().unwrap().iter().any(|s| s["id"] == json!("*streams/bursts")));

    for ph in wo["phases"].as_array().unwrap() {
        for m in ph["maps"].as_array().unwrap() {
            assert_eq!(
                m["collection"],
                json!("*streams/bursts"),
                "expected exact skillset map, got {m}"
            );
        }
    }
}

#[test]
fn test_separate_coach_and_farm_filter_settings_and_engines() {
    // 1. Legacy migration: workout present, farm absent -> farm inherits workout bounds
    let legacy = sanitize_settings(
        &json!({
            "workout": { "ar_min": 9.2, "bpm_max": 210, "sr_offset": 0.3 }
        }),
        None,
    );
    assert_eq!(legacy.workout.ar_min, Some(9.2));
    assert_eq!(legacy.farm.ar_min, Some(9.2));
    assert_eq!(legacy.farm.bpm_max, Some(210));
    assert_eq!(legacy.farm.sr_offset, 0.3);

    // 2. Partial update to farm leaves workout untouched and vice versa
    let updated_farm = sanitize_settings(
        &json!({ "farm": { "ar_min": 9.8, "bpm_min": 185, "sr_offset": -0.2 } }),
        Some(&legacy),
    );
    assert_eq!(updated_farm.workout.ar_min, Some(9.2));
    assert_eq!(updated_farm.workout.bpm_min, None);
    assert_eq!(updated_farm.farm.ar_min, Some(9.8));
    assert_eq!(updated_farm.farm.bpm_min, Some(185));
    assert_eq!(updated_farm.farm.sr_offset, -0.2);

    let updated_wo = sanitize_settings(
        &json!({ "workout": { "ar_min": 8.5, "bpm_min": 160 } }),
        Some(&updated_farm),
    );
    assert_eq!(updated_wo.workout.ar_min, Some(8.5));
    assert_eq!(updated_wo.workout.bpm_min, Some(160));
    assert_eq!(updated_wo.farm.ar_min, Some(9.8));
    assert_eq!(updated_wo.farm.bpm_min, Some(185));

    // 3. Engine isolation: restrictive workout.bpm_min does not block Farm, and restrictive farm.bpm_min filters Farm
    let tmp = TempDir::new().unwrap();
    let conn = make_synthetic_farm_db(&tmp);
    let mut ctx = make_ctx(&tmp);
    ctx.workout.bpm_min = Some(350); // impossible for Coach
    ctx.farm.bpm_min = None; // unrestricted for Farm

    let farm_ok = get_or_create_farm(&conn, "NM", true, Some(11), "auto", &ctx).unwrap();
    assert!(
        farm_ok["total_maps"].as_u64().unwrap() > 0,
        "Farm should ignore workout.bpm_min and use farm.bpm_min"
    );

    ctx.workout.bpm_min = None;
    ctx.farm.bpm_min = Some(350); // impossible for Farm
    let wo_ok = get_or_create_workout(&conn, "auto", 30, true, Some(11), "NM", &ctx).unwrap();
    assert!(
        wo_ok["total_maps"].as_u64().unwrap() > 0,
        "Coach should ignore farm.bpm_min and use workout.bpm_min"
    );
}

#[test]
fn test_farm_family_streams_excludes_jump_primary_burst_maps_and_shows_dominant_tag() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("farm_primary_rank.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();
    let ctx = make_ctx(&tmp);

    // 4 jump-primary maps that also carry secondary *streams/bursts (like KILLER [NEVER GIVE UP!])
    // and 4 true stream-primary maps that also carry *consistency/marathon (alphabetically earlier!).
    for i in 1..=4 {
        let md5 = format!("jump_burst_{i}");
        conn.execute(
            "INSERT INTO beatmaps
             (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
              star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, bg_hash)
             VALUES (?1, '', ?2, ?2, 1, 'JumpArt', ?3, 'NEVER GIVE UP!', 'Mapper', 6.4, 196.0, 9.5, 4.0, 9.0, 5.5, 165000.0, 900, '')",
            params![md5, 2000 + i, format!("KILLER Jump {i}")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?1, '*jumps/cross-screen', 0)",
            [&md5],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?1, '*streams/bursts', 1)",
            [&md5],
        )
        .unwrap();
    }

    for i in 1..=4 {
        let md5 = format!("true_stream_{i}");
        conn.execute(
            "INSERT INTO beatmaps
             (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
              star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, bg_hash)
             VALUES (?1, '', ?2, ?2, 1, 'StreamArt', ?3, 'Extra', 'Mapper', 6.3, 190.0, 9.3, 4.0, 8.8, 5.5, 295000.0, 1400, '')",
            params![md5, 3000 + i, format!("True Stream {i}")],
        )
        .unwrap();
        // Alphabetically `*consistency/marathon` < `*streams/flow aim` < `*streams/stamina`,
        // so without tag_rank ordering the card would falsely display `*consistency/marathon`!
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?1, '*streams/flow aim', 0)",
            [&md5],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?1, '*streams/stamina', 1)",
            [&md5],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?1, '*consistency/marathon', 2)",
            [&md5],
        )
        .unwrap();
    }

    let now = Utc::now();
    for i in 0..6 {
        conn.execute(
            "INSERT INTO scores
             (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade,
              mods, n300, n100, n50, nmiss, online_top_rank)
             VALUES (?1, 'local', 'true_stream_1', ?2, 98.5, 900, 900000, ?3, 4, 'S', 'NM', 900, 10, 0, 0, ?4)",
            params![
                format!("top_s_{i}"),
                (now - Duration::days(1)).to_rfc3339(),
                310.0 + (i as f64) * 10.0,
                i + 1
            ],
        )
        .unwrap();
    }

    // 1. Selecting family:streams MUST return ONLY true stream-primary maps, NEVER jump_burst_* maps!
    let farm_streams = get_or_create_farm(&conn, "NM", true, Some(5), "family:streams", &ctx).unwrap();
    let stream_cards: Vec<&Value> = farm_streams["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["maps"].as_array().unwrap())
        .collect();
    assert!(!stream_cards.is_empty());
    for card in &stream_cards {
        let md5 = card["md5"].as_str().unwrap();
        assert!(
            md5.starts_with("true_stream_"),
            "family:streams must not include jump-primary map with secondary *streams/bursts: {card}"
        );
        assert_eq!(
            card["collection"],
            json!("*streams/flow aim"),
            "dominant tag must be primary *streams/flow aim, not alphabetical *consistency/marathon: {card}"
        );
        assert_eq!(
            card["collections"],
            json!(["*streams/flow aim", "*streams/stamina", "*consistency/marathon"])
        );
    }

    // 2. Selecting auto shows dominant tag first on every card (jump_burst_* -> *jumps/cross-screen,
    //    true_stream_* -> *streams/flow aim, NEVER alphabetical *consistency/marathon).
    let farm_auto = get_or_create_farm(&conn, "NM", true, Some(5), "auto", &ctx).unwrap();
    let auto_cards: Vec<&Value> = farm_auto["sections"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|s| s["maps"].as_array().unwrap())
        .collect();
    assert!(!auto_cards.is_empty());
    for card in &auto_cards {
        let md5 = card["md5"].as_str().unwrap();
        if md5.starts_with("jump_burst_") {
            assert_eq!(card["collection"], json!("*jumps/cross-screen"));
            assert_eq!(
                card["collections"],
                json!(["*jumps/cross-screen", "*streams/bursts"])
            );
        } else if md5.starts_with("true_stream_") {
            assert_eq!(card["collection"], json!("*streams/flow aim"));
            assert_eq!(
                card["collections"],
                json!(["*streams/flow aim", "*streams/stamina", "*consistency/marathon"])
            );
        }
    }

    // 3. Stale cached farm from an older tagger_version (missing `tagger_version` field) is auto-regenerated.
    let today_local = chrono::Local::now().format("%Y-%m-%d").to_string();
    let stale_key = format!("farm:{today_local}:NM:family:streams");
    let stale_payload = json!({
        "lang": "en",
        "mods": "NM",
        "skillset": "family:streams",
        "sections": [{
            "id": "comfortable",
            "maps": [{"md5": "jump_burst_1", "collection": "*streams/bursts"}]
        }]
    });
    conn.execute(
        "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
        params![stale_key, now.to_rfc3339(), stale_payload.to_string()],
    )
    .unwrap();
    let refreshed = get_or_create_farm(&conn, "NM", false, None, "family:streams", &ctx).unwrap();
    assert_eq!(
        refreshed["tagger_version"],
        json!(lazeriq::skillset_tagger::TAGGER_VERSION)
    );
    for sec in refreshed["sections"].as_array().unwrap() {
        for card in sec["maps"].as_array().unwrap() {
            assert!(
                card["md5"].as_str().unwrap().starts_with("true_stream_"),
                "stale pre-v8 cached farm should auto-regenerate without jump_burst_1: {card}"
            );
        }
    }
}
