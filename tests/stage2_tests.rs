use std::collections::HashSet;
use std::fs;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::db;
use lazeriq::pp_mods::{self, BeatmapBaseRow, ReverseSqlWorkoutFilter};
use lazeriq::skillset_tagger;
use lazeriq::sync::{self, RealmSnapshot};
use rusqlite::params;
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
fn test_normalize_mods_exclusivity_and_score_matching() {
    assert_eq!(
        pp_mods::normalize_mods(None::<&str>),
        ("NM".to_string(), Vec::<String>::new())
    );
    assert_eq!(
        pp_mods::normalize_mods("NM"),
        ("NM".to_string(), Vec::<String>::new())
    );
    assert_eq!(
        pp_mods::normalize_mods("dt,hd"),
        (
            "HDDT".to_string(),
            vec!["HD".to_string(), "DT".to_string()]
        )
    );
    assert_eq!(
        pp_mods::normalize_mods("NC"),
        ("DT".to_string(), vec!["DT".to_string()])
    );
    // HR and EZ mutually exclusive: last one wins
    assert_eq!(
        pp_mods::normalize_mods(&["HR", "EZ"]),
        ("EZ".to_string(), vec!["EZ".to_string()])
    );
    assert_eq!(
        pp_mods::normalize_mods(&["EZ", "HR", "HD"]),
        (
            "HDHR".to_string(),
            vec!["HD".to_string(), "HR".to_string()]
        )
    );

    assert!(pp_mods::score_matches_mods(Some("HDDT"), "DT", false));
    assert!(pp_mods::score_matches_mods(Some("NC"), "DT", false));
    assert!(!pp_mods::score_matches_mods(Some("NM"), "DT", false));
    assert!(pp_mods::score_matches_mods(Some("CL"), "NM", false));

    // Workout goal completion (`allow_harder_for_nm = true`) vs strict choke matching (`false`)
    assert!(pp_mods::score_matches_mods(Some("HD"), "NM", true));
    assert!(pp_mods::score_matches_mods(Some("HR"), "NM", true));
    assert!(pp_mods::score_matches_mods(Some("HDDT"), "NM", true));
    assert!(!pp_mods::score_matches_mods(Some("EZ"), "NM", true));
    assert!(!pp_mods::score_matches_mods(Some("HT"), "NM", true));
    assert!(!pp_mods::score_matches_mods(Some("AT"), "NM", true));
    assert!(pp_mods::score_matches_mods(Some("EZ"), "EZ", true));
    assert!(!pp_mods::score_matches_mods(Some("HD"), "NM", false));
}

#[test]
fn test_effective_stats_reverse_bounds_and_pp_gain() {
    let dt_stats = pp_mods::effective_map_stats(9.0, 4.0, 8.0, 5.0, 160.0, 150000.0, &["DT"]);
    assert_eq!(dt_stats.bpm, 240.0);
    assert_eq!(dt_stats.length_ms, 100000.0);
    assert!(dt_stats.ar > 10.2);
    assert_eq!(dt_stats.cs, 4.0);

    let hr_stats = pp_mods::effective_map_stats(9.0, 4.0, 8.0, 5.0, 180.0, 120000.0, &["HR"]);
    assert_eq!(hr_stats.ar, 10.0);
    assert_eq!(hr_stats.cs, 5.2);
    assert_eq!(hr_stats.od, 10.0);

    let ez_stats = pp_mods::effective_map_stats(9.0, 4.0, 8.0, 5.0, 180.0, 120000.0, &["EZ"]);
    assert_eq!(ez_stats.ar, 4.5);
    assert_eq!(ez_stats.cs, 2.0);

    let rev = pp_mods::reverse_sql_bounds(
        6.0,
        6.8,
        "HDDT",
        Some(&ReverseSqlWorkoutFilter {
            ar_min: Some(10.0),
            ar_max: Some(10.5),
            bpm_min: Some(240.0),
            ..Default::default()
        }),
    );
    assert!(rev.base_sr_lo < 5.0 && rev.base_sr_hi > 5.0);
    assert!(rev.base_ar_lo.unwrap() < 9.0);
    assert!(rev.base_bpm_lo.unwrap() <= 156.0);

    let top_100: Vec<f64> = (0..100).map(|i| 500.0 - (i as f64) * 0.5).collect();
    let gain_big = pp_mods::compute_profile_pp_gain(&top_100, 550.0, None);
    let gain_below_floor = pp_mods::compute_profile_pp_gain(&top_100, 400.0, None);
    assert!(gain_big > 20.0);
    assert_eq!(gain_below_floor, 0.0);
}

#[test]
fn test_native_rosu_pp_and_beatmap_mod_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("mod_cache.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();

    let files_dir = tmp.path().join("files");
    let file_hash = "ab1234567890abcdef";
    let osu_dir = files_dir.join("a").join("ab");
    fs::create_dir_all(&osu_dir).unwrap();
    let osu_path = osu_dir.join(file_hash);

    let mut osu_lines = vec![
        "osu file format v14".to_string(),
        "[General]".to_string(),
        "Mode: 0".to_string(),
        "[Difficulty]".to_string(),
        "HPDrainRate:5".to_string(),
        "CircleSize:4".to_string(),
        "OverallDifficulty:8.5".to_string(),
        "ApproachRate:9.2".to_string(),
        "SliderMultiplier:1.4".to_string(),
        "SliderTickRate:1".to_string(),
        "[TimingPoints]".to_string(),
        "0,333.333333333333,4,2,0,60,1,0".to_string(),
        "[HitObjects]".to_string(),
    ];
    for i in 0..40 {
        let x = 100 + (i % 4) * 90;
        let y = if i % 2 == 0 { 140 } else { 260 };
        let t = 1000 + i * 166;
        osu_lines.push(format!("{x},{y},{t},1,0"));
    }
    fs::write(&osu_path, osu_lines.join("\n")).unwrap();

    let row = BeatmapBaseRow {
        md5: "md5_rosu_1".to_string(),
        hash: file_hash.to_string(),
        star_rating: 4.5,
        ar: 9.2,
        cs: 4.0,
        od: 8.5,
        hp: 5.0,
        bpm: 180.0,
        length_ms: 8000.0,
    };

    let nm_batch =
        pp_mods::compute_or_get_mod_stats_batch(&conn, &files_dir, &[row.clone()], "NM", 16);
    let dt_batch =
        pp_mods::compute_or_get_mod_stats_batch(&conn, &files_dir, &[row.clone()], "HDDT", 16);

    let nm = nm_batch.get("md5_rosu_1").unwrap();
    let dt = dt_batch.get("md5_rosu_1").unwrap();
    assert!(!nm.estimated);
    assert!(!dt.estimated);
    assert!(dt.sr > nm.sr);
    assert!(dt.pp_100 > nm.pp_100);
    assert_eq!(dt.bpm, 270.0);
    assert!(dt.ar > 10.3);

    // Verify rows were persisted to beatmap_mod_cache and subsequent call reads from SQLite even with max_compute=0
    let cached_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM beatmap_mod_cache", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cached_cnt, 2);

    let dt_from_cache =
        pp_mods::compute_or_get_mod_stats_batch(&conn, &files_dir, &[row], "HDDT", 0);
    assert_eq!(dt_from_cache.get("md5_rosu_1").unwrap(), dt);
}

#[tokio::test]
async fn test_portable_local_skillset_tagger_and_api_endpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::for_test(tmp.path());
    {
        let conn = state.open_db().unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects)
             VALUES
               ('m1', '', 1, 'A', 'Marathon Map', 'Extra', 6.2, 180, 9.2, 4.0, 8.5, 6.0, 300000, 1200),
               ('m2', '', 2, 'B', 'Precision Low AR', 'Insane', 5.8, 175, 8.0, 5.5, 8.0, 5.0, 120000, 450)",
            [],
        )
        .unwrap();
    }

    let app = build_router(state.clone());
    let (st, res) = send_json(
        &app,
        Method::POST,
        "/api/maintenance/tag-skillsets",
        Some(json!({ "overwrite": false })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["classified"], json!(2));

    let conn = state.open_db().unwrap();
    let query_tags = |md5: &str| -> HashSet<String> {
        let mut stmt = conn
            .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ?")
            .unwrap();
        stmt.query_map([md5], |r| r.get::<_, String>(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    };

    let tags_m1 = query_tags("m1");
    let tags_m2 = query_tags("m2");
    assert!(tags_m1.contains("*consistency/marathon"));
    assert!(tags_m2.contains("*precision/high cs"));
    assert!(tags_m2.contains("*skillset/reading"));

    // Calling again with overwrite=false classifies 0 maps
    let res2 =
        skillset_tagger::tag_beatmaps_locally(&conn, tmp.path(), Some("en"), false).unwrap();
    assert_eq!(res2["classified"], json!(0));
}

#[test]
fn test_sync_preserves_local_skillsets_and_auto_tags_without_realm_collections() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("no_col_user.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();

    let beatmaps: Vec<Value> = (0..18)
        .map(|i| {
            json!({
                "md5": format!("nc_m_{i}"),
                "hash": "",
                "bgHash": "",
                "audioHash": "",
                "onlineId": 5000 + i,
                "setOnlineId": 500 + i,
                "status": 1,
                "artist": "Artist",
                "title": format!("NoCol Map {i}"),
                "diffName": "Extra",
                "creator": "Mapper",
                "starRating": 4.8 + ((i % 6) as f64) * 0.45,
                "bpm": 180.0 + ((i % 4) as f64) * 10.0,
                "ar": 9.2,
                "cs": 4.0,
                "od": 8.5,
                "hp": 5.0,
                "sliderMult": 1.4,
                "lengthMs": 135000.0,
                "totalObjects": 550,
                "userTags": [],
            })
        })
        .collect();

    let snap = RealmSnapshot {
        beatmaps,
        collections: vec![
            json!({ "name": "Favorites", "md5s": ["nc_m_0", "nc_m_1"] }),
            json!({ "name": "*coach/today", "md5s": ["nc_m_2"] }),
            // Personal Realm `*`-prefixed collections must be ignored so all users get identical tagging
            json!({ "name": "*custom/should_ignore", "md5s": ["nc_m_0", "nc_m_1", "nc_m_2"] }),
            json!({ "name": "*custom/ignore_2", "md5s": ["nc_m_3", "nc_m_4"] }),
            json!({ "name": "*custom/ignore_3", "md5s": ["nc_m_5", "nc_m_6"] }),
        ],
        scores: vec![],
        stdout: String::new(),
    };

    // 1st sync: auto-tags all 18 maps locally and ignores personal Realm `*` collections
    let res1 =
        sync::apply_realm_snapshot(&conn, &snap, None, 0, tmp.path(), 35, Some("en")).unwrap();
    assert_eq!(res1["beatmaps"], json!(18));
    assert_eq!(res1["auto_tagged"], json!(18));

    let ignored_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM beatmap_collections WHERE collection_name LIKE '*custom/%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ignored_cnt, 0, "Personal Realm * collections must never be imported");

    let star_cnt_1: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(star_cnt_1 >= 18);

    // 2nd sync: local `*` tags MUST survive and tagger_version avoids full retag!
    let res2 =
        sync::apply_realm_snapshot(&conn, &snap, None, 0, tmp.path(), 35, Some("en")).unwrap();
    assert_eq!(res2["auto_tagged"], json!(0));

    let star_cnt_2: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(star_cnt_2, star_cnt_1);
}

#[test]
fn test_tagger_v2_community_tags_and_stream_dominance() {
    let tmp = tempfile::tempdir().unwrap();
    let files_dir = tmp.path().join("files");

    // 1. Community user_tags_json takes priority (like Xevel / Ascension to Heaven)
    let comm_tags = skillset_tagger::classify_single_map(
        &skillset_tagger::TaggerMapInput {
            md5: "xevel".to_string(),
            bm_hash: String::new(),
            sr: 6.84,
            bpm: 185.0,
            ar: 9.4,
            cs: 4.0,
            length_ms: 124_000.0,
            total_objects: 900,
            user_tags_json: r#"["streams/flow aim", "skillset/streams", "streams/spaced streams"]"#
                .to_string(),
        },
        &files_dir,
    );
    assert!(comm_tags.contains(&"*streams/flow aim".to_string()));
    assert!(comm_tags.contains(&"*streams/spaced streams".to_string()));
    assert!(
        !comm_tags.iter().any(|t| t.starts_with("*jumps/")),
        "stream map with community tags must not get jump tags: {comm_tags:?}"
    );

    // 2. Geometry-only stream map with 1/2 filler notes between streams must NOT get *jumps/sharp
    let h = "11223344556677889900aabbccddeeff";
    let p = files_dir.join(&h[..1]).join(&h[..2]).join(h);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[HitObjects]".to_string(),
    ];
    let mut t = 1000.0_f64;
    for s_idx in 0..16 {
        // 16-note 200 BPM stream (75ms apart, smooth curve)
        for i in 0..16 {
            let ang = (i as f64) * 0.25 + (s_idx as f64) * 0.5;
            let x = (256.0 + 70.0 * ang.cos()).round() as i32;
            let y = (192.0 + 70.0 * ang.sin()).round() as i32;
            lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
            t += 75.0;
        }
        // 1/2-beat normal movement filler (150ms apart, ~95px)
        t += 150.0;
        for f in 0..4 {
            let x = if f % 2 == 0 { 200 } else { 295 };
            let y = if f % 2 == 0 { 160 } else { 190 };
            lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
            t += 150.0;
        }
    }
    std::fs::write(&p, lines.join("\n")).unwrap();

    let geom_tags = skillset_tagger::classify_single_map(
        &skillset_tagger::TaggerMapInput {
            md5: "stream_geom".to_string(),
            bm_hash: h.to_string(),
            sr: 6.5,
            bpm: 200.0,
            ar: 9.3,
            cs: 4.0,
            length_ms: 150_000.0,
            total_objects: 320,
            user_tags_json: String::new(),
        },
        &files_dir,
    );
    assert!(
        geom_tags.iter().any(|t| t.starts_with("*streams/")),
        "expected stream tags, got {geom_tags:?}"
    );
    assert!(
        !geom_tags.iter().any(|t| t.starts_with("*jumps/")),
        "stream-dominant map must not get jump tags: {geom_tags:?}"
    );

    // 3. Half-BPM alt+slider map (136 BPM, 1/4 = 110ms sliders & spaced circles, like Haze Haseru Haterumade [Spiral])
    let h_alt = "aabbccddeeff00112233445566778899";
    let p_alt = files_dir.join(&h_alt[..1]).join(&h_alt[..2]).join(h_alt);
    std::fs::create_dir_all(p_alt.parent().unwrap()).unwrap();
    let mut alt_lines = vec![
        "osu file format v14".to_string(),
        "[HitObjects]".to_string(),
    ];
    let mut ta = 1000.0_f64;
    let pts = [(100, 90), (260, 260), (410, 110), (200, 290)];
    for i in 0..240 {
        let (x, y) = pts[i % pts.len()];
        let is_slider = i % 2 == 0;
        if is_slider {
            alt_lines.push(format!("{x},{y},{},2,0,L|{}:{},1,80", ta.round() as i64, x + 40, y + 20));
        } else {
            alt_lines.push(format!("{x},{y},{},1,0,0:0:0:0:", ta.round() as i64));
        }
        ta += 110.0; // 1/4 at 136 BPM = 272 BPM 1/2 alt
    }
    std::fs::write(&p_alt, alt_lines.join("\n")).unwrap();

    let alt_tags = skillset_tagger::classify_single_map(
        &skillset_tagger::TaggerMapInput {
            md5: "haze_alt".to_string(),
            bm_hash: h_alt.to_string(),
            sr: 6.15,
            bpm: 136.0,
            ar: 9.4,
            cs: 4.0,
            length_ms: 237_000.0,
            total_objects: 240,
            user_tags_json: String::new(),
        },
        &files_dir,
    );
    assert!(
        alt_tags.contains(&"*skillset/alt".to_string()),
        "half-BPM alt+slider map must get *skillset/alt, got {alt_tags:?}"
    );
    assert!(
        !alt_tags.contains(&"*streams/bursts".to_string()),
        "half-BPM alt+slider map must NOT get *streams/bursts, got {alt_tags:?}"
    );
}

#[tokio::test]
async fn test_adaptive_calibration_correct_export_and_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::for_test(tmp.path());
    let files_dir = tmp.path().join("osu_files");
    {
        let mut cfg = state.load_settings();
        cfg.paths.osu_dir = tmp.path().to_string_lossy().to_string();
        std::fs::create_dir_all(tmp.path().join("files")).unwrap();
        let _ = lazeriq::settings::save_settings_with_db(
            &serde_json::to_value(&cfg).unwrap(),
            Some(&state.settings_path),
            Some(&state.db_path),
        );
    }
    let osu_files = tmp.path().join("files");
    let _ = files_dir;

    // Create two geometrically identical jump maps (m_a, m_b) and one unrelated 200 BPM stream map (m_c)
    let write_osu = |h: &str, body: &str| {
        let p = osu_files.join(&h[..1]).join(&h[..2]).join(h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
    };

    let mut jump_lines = vec!["osu file format v14".to_string(), "[HitObjects]".to_string()];
    let mut tj = 1000.0;
    let jpts = [(80, 70), (420, 310), (95, 300), (410, 80)];
    for i in 0..160 {
        let (x, y) = jpts[i % jpts.len()];
        jump_lines.push(format!("{x},{y},{},1,0,0:0:0:0:", tj as i64));
        tj += 180.0;
    }
    let jump_body = jump_lines.join("\n");
    write_osu("aaa00011122233344455566677788899", &jump_body);
    write_osu("bbb00011122233344455566677788899", &jump_body);

    let mut stream_lines = vec!["osu file format v14".to_string(), "[HitObjects]".to_string()];
    let mut ts = 1000.0;
    for s in 0..16 {
        for i in 0..16 {
            let ang = (i as f64) * 0.25 + (s as f64) * 0.4;
            let x = (256.0 + 65.0 * ang.cos()).round() as i32;
            let y = (192.0 + 65.0 * ang.sin()).round() as i32;
            stream_lines.push(format!("{x},{y},{},1,0,0:0:0:0:", ts as i64));
            ts += 75.0;
        }
        ts += 500.0;
    }
    write_osu("ccc00011122233344455566677788899", &stream_lines.join("\n"));

    {
        let conn = state.open_db().unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, set_online_id, artist, title, diff_name, creator, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, status)
             VALUES
             ('m_a', 'aaa00011122233344455566677788899', 101, 10, 'Art', 'Jump A', 'Extra', 'Mapper', 6.2, 166.0, 9.4, 4.0, 9.0, 5.0, 140000, 160, 1),
             ('m_b', 'bbb00011122233344455566677788899', 102, 11, 'Art', 'Jump B', 'Extra', 'Mapper', 6.2, 166.0, 9.4, 4.0, 9.0, 5.0, 140000, 160, 1),
             ('m_c', 'ccc00011122233344455566677788899', 103, 12, 'Art', 'Stream C', 'Extra', 'Mapper', 6.8, 200.0, 9.3, 4.0, 9.0, 5.0, 150000, 256, 1)",
            [],
        )
        .unwrap();
    }

    let app = build_router(state.clone());

    // User corrects m_a -> *skillset/alt + *tech/aim control
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/skillsets/correct")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({ "md5": "m_a", "tags": ["*skillset/alt", "*tech/aim control"] }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["corrections_count"], json!(1));
    assert!(state.calibration_path().is_file());

    // Verify m_a exact override, m_b k-NN adaptation, and m_c unaffected (still streams!)
    {
        let conn = state.open_db().unwrap();
        let tags_of = |md5: &str| -> HashSet<String> {
            let mut stmt = conn
                .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ?")
                .unwrap();
            stmt.query_map([md5], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let ta = tags_of("m_a");
        let tb = tags_of("m_b");
        let tc = tags_of("m_c");
        assert!(ta.contains("*skillset/alt") && ta.contains("*tech/aim control"));
        assert!(
            tb.contains("*skillset/alt") && tb.contains("*tech/aim control"),
            "similar map m_b should adapt to user correction: {tb:?}"
        );
        assert!(
            tc.contains("*streams/flow aim") && !tc.contains("*skillset/alt"),
            "unrelated stream map m_c must remain untouched: {tc:?}"
        );
    }

    // Export calibration JSON for developer
    let exp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/skillsets/calibration/export")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exp.status(), StatusCode::OK);
    let exp_bytes = exp.into_body().collect().await.unwrap().to_bytes();
    let exp_json: Value = serde_json::from_slice(&exp_bytes).unwrap();
    assert_eq!(exp_json["corrections"].as_array().unwrap().len(), 1);
    assert_eq!(exp_json["corrections"][0]["online_id"], json!(101));

    // Reset calibration restores stock tags
    let rst = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/skillsets/calibration")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rst.status(), StatusCode::OK);
    assert!(!state.calibration_path().exists());
}

#[test]
fn test_online_top100_does_not_overwrite_worse_local_score_pp() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("top100_match.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();

    let snap = RealmSnapshot {
        beatmaps: vec![json!({
            "md5": "map_top_1",
            "hash": "",
            "bgHash": "",
            "audioHash": "",
            "onlineId": 7777,
            "setOnlineId": 777,
            "status": 1,
            "artist": "Artist",
            "title": "Top Map",
            "diffName": "Extra",
            "creator": "Mapper",
            "starRating": 6.8,
            "bpm": 190.0,
            "ar": 9.4,
            "cs": 4.0,
            "od": 9.0,
            "hp": 5.0,
            "sliderMult": 1.6,
            "lengthMs": 150000.0,
            "totalObjects": 800,
            "userTags": [],
        })],
        collections: vec![],
        scores: vec![
            // Worse local score on the same map (94.2%, 8 misses, 210x combo)
            json!({
                "scoreId": "local_worse",
                "date": "2026-12-20T12:00:00Z",
                "bmMd5": "map_top_1",
                "bmHash": "",
                "bmOnlineId": 7777,
                "mods": "[]",
                "acc": 0.942,
                "pp": null,
                "rank": 3,
                "maxCombo": 210,
                "totalScore": 450000,
                "stats": "{\"great\":720,\"ok\":65,\"meh\":7,\"miss\":8}",
                "pausesCount": 0,
            }),
        ],
        stdout: String::new(),
    };

    let online = lazeriq::sync::OnlineProfileAndTop {
        profile: None,
        top100: vec![json!({
            "id": 999001,
            "beatmap": { "id": 7777, "checksum": "map_top_1" },
            "pp": 442.5,
            "accuracy": 0.9912,
            "max_combo": 1120,
            "rank": "S",
            "mods": [],
            "statistics": { "great": 790, "ok": 10, "meh": 0, "miss": 0 },
            "ended_at": "2026-11-10T10:00:00Z",
        })],
    };

    sync::apply_realm_snapshot(&conn, &snap, Some(&online), 0, tmp.path(), 35, Some("en")).unwrap();

    // 1. Worse local score must NOT receive Top-100 pp or online_top_rank
    let (local_pp, local_rank, local_miss): (Option<f64>, Option<i64>, i64) = conn
        .query_row(
            "SELECT pp, online_top_rank, nmiss FROM scores WHERE score_id = 'local_worse'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(local_pp, None, "worse local score must not get Top-100 pp");
    assert_eq!(local_rank, None, "worse local score must not get Top-100 rank");
    assert_eq!(local_miss, 8);

    // 2. Top-100 score must exist as its own online row with its true stats and pp
    let (on_pp, on_rank, on_combo, on_miss): (f64, i64, i64, i64) = conn
        .query_row(
            "SELECT pp, online_top_rank, max_combo, nmiss FROM scores WHERE score_id = 'online_999001'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .unwrap();
    assert_eq!(on_pp, 442.5);
    assert_eq!(on_rank, 1);
    assert_eq!(on_combo, 1120);
    assert_eq!(on_miss, 0);
}

#[tokio::test]
async fn test_session_segmentation_dotnet_timestamps_and_gameplay_duration() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::for_test(tmp.path());
    {
        let conn = state.open_db().unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od, length_ms)
             VALUES ('md5_a', 'hash_a', 12345, 'Asterisk', 'Luna Lace', 'moonl1ght', 5.84, 175.0, 9.4, 4.2, 8.5, 140000.0)",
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

        // Session 1 (6 scores over 50 minutes) + Session 2 (2 scores 3h later with .NET 7-digit timestamps & DT mod)
        let entries = [
            ("2026-12-01T18:00:00+00:00", "NM"),
            ("2026-12-01T18:10:00+00:00", "NM"),
            ("2026-12-01T18:20:00+00:00", "NM"),
            ("2026-12-01T18:30:00+00:00", "NM"),
            ("2026-12-01T18:40:00+00:00", "NM"),
            ("2026-12-01T18:50:00+00:00", "NM"),
            ("2026-12-01T22:00:00.1234567+00:00", "NM"),
            ("2026-12-01T22:20:00.8009438+00:00", "DT"),
        ];

        for (idx, (t, mods)) in entries.iter().enumerate() {
            let sid = format!("sc_{idx}");
            let acc = 98.5 - (idx as f64) * 0.2;
            let ur = 85.0 + (idx as f64) * 3.0;
            conn.execute(
                "INSERT INTO scores (score_id, date_utc, md5, mods, acc, pp, rank_int, grade, max_combo, n300, n100, n50, nmiss, source)
                 VALUES (?, ?, 'md5_a', ?, ?, 450.0, 4, 'S', 900, 900, 10, 0, 1, 'local')",
                params![sid, t, mods, acc],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO replay_analysis (
                    score_id, analyzed_at, frames_count, matched_hits, ur, ur_streams, mean_offset_ms,
                    aim_misses, tap_misses, early_ur, late_ur, nerve_ur_ratio, histogram_json, error_events_json
                 ) VALUES (?, ?, 10000, 900, ?, ?, -3.2, 1, 0, 82.0, 90.0, 1.098, '[]', '[]')",
                params![sid, t, ur, ur - 4.0],
            )
            .unwrap();
        }

        let n_sessions = sync::rebuild_sessions(&conn, 35).unwrap();
        assert_eq!(n_sessions, 2);

        // Session 1 has 6 plays -> positive fatigue_ur_delta and negative fatigue_acc_delta
        let (fat_ur, fat_acc): (Option<f64>, Option<f64>) = conn
            .query_row(
                "SELECT fatigue_ur_delta, fatigue_acc_delta FROM sessions WHERE session_id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert!(fat_ur.unwrap() > 0.0);
        assert!(fat_acc.unwrap() < 0.0);

        // Session 2 has 140s NM + 140s/1.5 DT = 233.3s = 3.9 min (NOT 20.0 min AFK wall-clock!), and truncated 6-digit microseconds
        let (started_2, ended_2, dur_2): (String, String, f64) = conn
            .query_row(
                "SELECT started_at, ended_at, duration_min FROM sessions WHERE session_id = 2",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(started_2, "2026-12-01T22:00:00.123456+00:00");
        assert_eq!(ended_2, "2026-12-01T22:20:00.800943+00:00");
        assert!((3.5..=4.3).contains(&dur_2));
    }

    // Changing session_gap_minutes via PUT /api/settings triggers rebuild_sessions automatically
    let app = build_router(state);
    let (st, put_res) = send_json(
        &app,
        Method::PUT,
        "/api/settings",
        Some(json!({ "live": { "session_gap_minutes": 180 } })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    // Gap between 18:50 and 22:00 is 190 min > 180 min -> still 2 sessions, rebuilt_sessions == 2
    assert_eq!(put_res["rebuilt_sessions"], json!(2));
}

#[test]
fn test_tagger_v7_confidence_ranking_timing_sliders_and_rhythm() {
    let tmp = tempfile::tempdir().unwrap();
    let files_dir = tmp.path().join("files");

    let write_osu = |h: &str, body: &str| {
        let p = files_dir.join(&h[..1]).join(&h[..2]).join(h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
    };

    // 1. Confidence-ranked stream tags (no alphabetical BTreeSet truncation):
    // 240 BPM long deathstreams (10 x 24 notes) with 14 cutstream hits must prioritize speed + stamina
    // over alphabetically earlier *streams/cutstreams and *streams/flow aim.
    {
        let h = "d00100112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[TimingPoints]".to_string(),
            "0,250,4,1,0,100,1,0".to_string(), // 240 BPM (1/4 = 62.5 ms)
            "[HitObjects]".to_string(),
        ];
        let mut t = 1000.0_f64;
        for s in 0..10 {
            for i in 0..24 {
                let (x, y) = if i == 10 || (s < 4 && i == 18) {
                    // 14 total cutstream jumps inside streams
                    (430, 320)
                } else {
                    let ang = (i as f64) * 0.25 + (s as f64) * 0.4;
                    (
                        (200.0 + 48.0 * ang.cos()).round() as i32,
                        (180.0 + 48.0 * ang.sin()).round() as i32,
                    )
                };
                lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
                t += 62.5;
            }
            t += 450.0;
        }
        write_osu(h, &lines.join("\n"));

        let tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "deathstream_240".to_string(),
                bm_hash: h.to_string(),
                sr: 7.4,
                bpm: 240.0,
                ar: 9.6,
                cs: 4.0,
                length_ms: 150_000.0,
                total_objects: 240,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            tags.contains(&"*streams/speed".to_string())
                && tags.contains(&"*streams/stamina".to_string()),
            "240 BPM deathstream should rank speed + stamina over alphabetical cutstreams/flow: {tags:?}"
        );
    }

    // 2. Timing-aware 220 BPM 1/2 jumps (dt = 136.4 ms < 145 ms) must stay in Jumps, not Streams/Alt.
    {
        let h = "d00200112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[TimingPoints]".to_string(),
            "0,272.727,4,1,0,100,1,0".to_string(), // 220 BPM (1/2 = 136.36 ms)
            "[HitObjects]".to_string(),
        ];
        let mut t = 1000.0_f64;
        let pts = [(90, 80), (410, 300), (100, 290), (400, 90)];
        for i in 0..160 {
            let (x, y) = pts[i % pts.len()];
            lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
            t += 136.36;
        }
        write_osu(h, &lines.join("\n"));

        let tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "jumps_220bpm".to_string(),
                bm_hash: h.to_string(),
                sr: 6.7,
                bpm: 220.0,
                ar: 9.5,
                cs: 4.0,
                length_ms: 95_000.0,
                total_objects: 160,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            tags.iter().any(|t| t.starts_with("*jumps/")),
            "220 BPM 1/2 jumps must be tagged as jumps, got {tags:?}"
        );
        assert!(
            !tags.iter().any(|t| t.starts_with("*streams/")),
            "220 BPM 1/2 jumps must not be tagged as streams: {tags:?}"
        );
    }

    // 3. Curved/repeat/SV sliders trigger *tech/slider tech; plain straight sliders do not.
    {
        let h_tech = "d00300112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[Difficulty]".to_string(),
            "SliderMultiplier:1.8".to_string(),
            "[TimingPoints]".to_string(),
            "0,333.333,4,1,0,100,1,0".to_string(), // 180 BPM
        ];
        // Frequent green SV changes
        for k in 0..16 {
            let sv_val = if k % 2 == 0 { -50.0 } else { -140.0 };
            lines.push(format!("{},{},4,1,0,100,0,0", 1000 + k * 2000, sv_val));
        }
        lines.push("[HitObjects]".to_string());
        let mut t = 1000.0_f64;
        for i in 0..140 {
            if i % 2 == 0 {
                // Curved Bezier slider with red anchor kink + 2 repeats
                lines.push(format!(
                    "160,140,{},2,0,B|260:110|260:110|210:250|130:220,2,210",
                    t.round() as i64
                ));
                t += 500.0;
            } else {
                lines.push(format!("210,190,{},1,0,0:0:0:0:", t.round() as i64));
                t += 250.0;
            }
        }
        write_osu(h_tech, &lines.join("\n"));

        let tech_tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "slidertech_real".to_string(),
                bm_hash: h_tech.to_string(),
                sr: 6.1,
                bpm: 180.0,
                ar: 9.3,
                cs: 4.0,
                length_ms: 120_000.0,
                total_objects: 140,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            tech_tags.contains(&"*tech/slider tech".to_string()),
            "curved/SV/repeat slider map must get *tech/slider tech, got {tech_tags:?}"
        );

        // Plain straight 2-point sliders (no curves, no repeats, no SV changes)
        let h_plain = "d00400112233445566778899aabbccdd";
        let mut plines = vec![
            "osu file format v14".to_string(),
            "[Difficulty]".to_string(),
            "SliderMultiplier:1.4".to_string(),
            "[TimingPoints]".to_string(),
            "0,333.333,4,1,0,100,1,0".to_string(),
            "[HitObjects]".to_string(),
        ];
        let mut tp = 1000.0_f64;
        for i in 0..140 {
            if i % 2 == 0 {
                plines.push(format!(
                    "140,180,{},2,0,L|220:180,1,80",
                    tp.round() as i64
                ));
            } else {
                plines.push(format!("240,180,{},1,0,0:0:0:0:", tp.round() as i64));
            }
            tp += 333.33;
        }
        write_osu(h_plain, &plines.join("\n"));

        let plain_tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "plain_sliders".to_string(),
                bm_hash: h_plain.to_string(),
                sr: 5.0,
                bpm: 180.0,
                ar: 9.2,
                cs: 4.0,
                length_ms: 110_000.0,
                total_objects: 140,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            !plain_tags.contains(&"*tech/slider tech".to_string()),
            "plain straight low-SV sliders must NOT get *tech/slider tech, got {plain_tags:?}"
        );
    }

    // 4. Finger control map with mixed rhythms (1/4 bursts, 1/3 triplets, 3/4 syncopation, 1/2 gaps).
    {
        let h = "d00500112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[TimingPoints]".to_string(),
            "0,352.941,4,1,0,100,1,0".to_string(), // 170 BPM (1/4 = 88.2 ms, 1/3 = 117.6 ms, 1/2 = 176.5 ms, 3/4 = 264.7 ms)
            "[HitObjects]".to_string(),
        ];
        let mut t = 1000.0_f64;
        for block in 0..24 {
            let bx = 180 + (block % 4) * 35;
            // 5-note 1/4 burst
            for k in 0..5 {
                lines.push(format!("{},{},{},1,0,0:0:0:0:", bx + k * 14, 180, t.round() as i64));
                t += 88.235;
            }
            // 3/4 syncopated jump + 1/3 triplet + 1/2 circle + 1/1 gap
            t += 264.706;
            for k in 0..3 {
                lines.push(format!("{},{},{},1,0,0:0:0:0:", bx + k * 16, 220, t.round() as i64));
                t += 117.647;
            }
            t += 176.47;
            lines.push(format!("{},{},{},1,0,0:0:0:0:", bx + 20, 150, t.round() as i64));
            t += 352.941;
        }
        write_osu(h, &lines.join("\n"));

        let fc_tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "finger_control_rhythm".to_string(),
                bm_hash: h.to_string(),
                sr: 6.2,
                bpm: 170.0,
                ar: 9.3,
                cs: 4.0,
                length_ms: 115_000.0,
                total_objects: 216,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            fc_tags.contains(&"*tech/finger control".to_string()),
            "high-entropy mixed-rhythm burst map must get *tech/finger control, got {fc_tags:?}"
        );
    }

    // 5. Slider-tail aim control: long sliders with head_dt = 500ms, end_t = t + 333ms, aim_dt = 167ms,
    // and large jump measured from the slider TAIL (400, 300) to next head (110, 90).
    {
        let h = "d00600112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[Difficulty]".to_string(),
            "SliderMultiplier:2.4".to_string(),
            "[TimingPoints]".to_string(),
            "0,333.333,4,1,0,100,1,0".to_string(), // 180 BPM: 240px @ SM 2.4 = 1 beat = 333.3ms
            "[HitObjects]".to_string(),
        ];
        let mut t = 1000.0_f64;
        for i in 0..120 {
            if i % 2 == 0 {
                // Starts at (120, 100), ends at (360, 100) after 333ms -> next object at (130, 300) at +500ms (aim_dt = 167ms!)
                lines.push(format!(
                    "120,100,{},2,0,L|360:100,1,240",
                    t.round() as i64
                ));
                t += 500.0;
            } else {
                // Starts at (130, 300), ends at (370, 300) after 333ms -> next at (120, 100) (aim_dt = 167ms!)
                lines.push(format!(
                    "130,300,{},2,0,L|370:300,1,240",
                    t.round() as i64
                ));
                t += 500.0;
            }
        }
        write_osu(h, &lines.join("\n"));

        let ac_tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "slider_tail_aim_control".to_string(),
                bm_hash: h.to_string(),
                sr: 6.3,
                bpm: 180.0,
                ar: 9.4,
                cs: 4.0,
                length_ms: 90_000.0,
                total_objects: 120,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            ac_tags.contains(&"*tech/aim control".to_string()),
            "slider-tail jump map must get *tech/aim control, got {ac_tags:?}"
        );
    }

    // 6. Geometric reading: AR 9.0 (above old <= 8.5 rule) with heavy delayed overlaps.
    {
        let h = "d00700112233445566778899aabbccdd";
        let mut lines = vec![
            "osu file format v14".to_string(),
            "[TimingPoints]".to_string(),
            "0,333.333,4,1,0,100,1,0".to_string(),
            "[HitObjects]".to_string(),
        ];
        let mut t = 1000.0_f64;
        // Alternate two tight clusters 220ms apart so every note overlaps a still-visible earlier note (preempt @ AR9 = 600ms)
        let pts = [(220, 190), (275, 190), (225, 195), (270, 185)];
        for i in 0..140 {
            let (x, y) = pts[i % pts.len()];
            lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
            t += 166.67;
        }
        write_osu(h, &lines.join("\n"));

        let read_tags = skillset_tagger::classify_single_map(
            &skillset_tagger::TaggerMapInput {
                md5: "reading_overlaps_ar9".to_string(),
                bm_hash: h.to_string(),
                sr: 5.5,
                bpm: 180.0,
                ar: 9.0,
                cs: 4.0,
                length_ms: 85_000.0,
                total_objects: 140,
                user_tags_json: String::new(),
            },
            &files_dir,
        );
        assert!(
            read_tags.contains(&"*skillset/reading".to_string()),
            "AR 9.0 dense overlap map must get *skillset/reading geometrically, got {read_tags:?}"
        );
    }
}

#[tokio::test]
async fn test_tagger_v7_calibration_guards_and_v1_migration() {
    let tmp = tempfile::tempdir().unwrap();
    let state = AppState::for_test(tmp.path());
    {
        let mut cfg = state.load_settings();
        cfg.paths.osu_dir = tmp.path().to_string_lossy().to_string();
        std::fs::create_dir_all(tmp.path().join("files")).unwrap();
        let _ = lazeriq::settings::save_settings_with_db(
            &serde_json::to_value(&cfg).unwrap(),
            Some(&state.settings_path),
            Some(&state.db_path),
        );
    }
    let osu_files = tmp.path().join("files");
    let write_osu = |h: &str, body: &str| {
        let p = osu_files.join(&h[..1]).join(&h[..2]).join(h);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
    };

    let mut jump_lines = vec![
        "osu file format v14".to_string(),
        "[TimingPoints]".to_string(),
        "0,361.446,4,1,0,100,1,0".to_string(),
        "[HitObjects]".to_string(),
    ];
    let mut tj = 1000.0;
    let jpts = [(80, 70), (420, 310), (95, 300), (410, 80)];
    for i in 0..160 {
        let (x, y) = jpts[i % jpts.len()];
        jump_lines.push(format!("{x},{y},{},1,0,0:0:0:0:", tj as i64));
        tj += 180.0;
    }
    let jump_body = jump_lines.join("\n");
    write_osu("e1100011122233344455566677788899", &jump_body);
    write_osu("e2200011122233344455566677788899", &jump_body);
    write_osu("e3300011122233344455566677788899", &jump_body);
    write_osu("e4400011122233344455566677788899", &jump_body);

    {
        let conn = state.open_db().unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, online_id, set_online_id, artist, title, diff_name, creator, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, user_tags_json, status)
             VALUES
             ('g_edit', 'e1100011122233344455566677788899', 201, 20, 'Art', 'Edit Target', 'Extra', 'Mapper', 6.2, 166.0, 9.4, 4.0, 9.0, 5.0, 140000, 160, '[]', 1),
             ('g_peer', 'e2200011122233344455566677788899', 202, 21, 'Art', 'Identical Peer', 'Extra', 'Mapper', 6.2, 166.0, 9.4, 4.0, 9.0, 5.0, 140000, 160, '[]', 1),
             ('g_comm', 'e3300011122233344455566677788899', 203, 22, 'Art', 'Community Tagged', 'Extra', 'Mapper', 6.2, 166.0, 9.4, 4.0, 9.0, 5.0, 140000, 160, '[\"jumps/sharp\"]', 1),
             ('g_diff', 'e4400011122233344455566677788899', 204, 23, 'Art', 'Different Stats', 'Extra', 'Mapper', 7.8, 220.0, 9.8, 5.6, 9.5, 6.0, 320000, 1100, '[]', 1)",
            [],
        )
        .unwrap();
    }

    let app = build_router(state.clone());

    // User manually assigns objective modifiers + reading + alt to g_edit (AR 9.4, CS 4.0, 2:20).
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/skillsets/correct")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "md5": "g_edit",
                        "tags": ["*skillset/alt", "*precision/high cs", "*consistency/marathon", "*skillset/reading"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    {
        let conn = state.open_db().unwrap();
        let tags_of = |md5: &str| -> HashSet<String> {
            let mut stmt = conn
                .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ?")
                .unwrap();
            stmt.query_map([md5], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };

        // 1. Exact edited map gets every tag the user picked.
        let t_edit = tags_of("g_edit");
        assert!(t_edit.contains("*skillset/alt"));
        assert!(t_edit.contains("*precision/high cs"));
        assert!(t_edit.contains("*consistency/marathon"));
        assert!(t_edit.contains("*skillset/reading"));

        // 2. Identical peer adapts to *skillset/alt, but NEVER inherits objective modifiers
        //    (*precision/high cs, *consistency/marathon) nor incompatible *skillset/reading on AR 9.4!
        let t_peer = tags_of("g_peer");
        assert!(
            t_peer.contains("*skillset/alt"),
            "identical peer should inherit style tag *skillset/alt: {t_peer:?}"
        );
        assert!(
            !t_peer.contains("*precision/high cs") && !t_peer.contains("*consistency/marathon"),
            "objective modifiers must never propagate via k-NN: {t_peer:?}"
        );
        assert!(
            !t_peer.contains("*skillset/reading"),
            "reading tag must not propagate to sparse high-AR peer: {t_peer:?}"
        );

        // 3. Community-tagged peer is protected against a single neighbor edit.
        let t_comm = tags_of("g_comm");
        assert!(
            t_comm.contains("*jumps/sharp") && !t_comm.contains("*skillset/alt"),
            "single k-NN correction must not overwrite community tags: {t_comm:?}"
        );

        // 4. Stat-divergent map (higher BPM/AR/CS/length/SR) must not be hijacked by g_edit.
        let t_diff = tags_of("g_diff");
        assert!(
            !t_diff.contains("*skillset/alt"),
            "stat-divergent map should not adapt from g_edit: {t_diff:?}"
        );
    }

    // 5. Legacy v1 calibration JSON (only 11 TaggerFeatures fields, schema_version: 1) loads & works cleanly.
    let v1_json = json!({
        "schema_version": 1,
        "tagger_version": "6",
        "updated_at": "2026-01-01T00:00:00Z",
        "corrections": [{
            "md5": "g_edit",
            "online_id": 201,
            "set_online_id": 20,
            "artist": "Art",
            "title": "Edit Target",
            "diff_name": "Extra",
            "creator": "Mapper",
            "star_rating": 6.2,
            "bpm": 166.0,
            "ar": 9.4,
            "cs": 4.0,
            "length_sec": 140,
            "total_objects": 160,
            "previous_tags": ["*jumps/cross-screen", "*jumps/sharp"],
            "user_tags": ["*tech/aim control"],
            "features": {
                "stream_ratio": 0.0,
                "burst_ratio": 0.0,
                "spaced_stream_ratio": 0.0,
                "long_stream_norm": 0.0,
                "cutstream_norm": 0.0,
                "alt_ratio": 0.0,
                "jump_ratio": 0.99,
                "cross_jump_norm": 1.0,
                "sharp_ratio": 0.99,
                "slider_ratio": 0.0,
                "bpm_norm": 0.3286
            },
            "updated_at": "2026-01-01T00:00:00Z"
        }]
    });
    std::fs::write(
        state.calibration_path(),
        serde_json::to_string_pretty(&v1_json).unwrap(),
    )
    .unwrap();

    let loaded = skillset_tagger::load_calibration(&state.calibration_path());
    assert_eq!(loaded.corrections.len(), 1);
    assert!(
        loaded.corrections[0].features.ar_norm > 0.5
            && loaded.corrections[0].features.cs_norm > 0.3,
        "v1 calibration should backfill metadata-derived v2 features"
    );

    let conn = state.open_db().unwrap();
    skillset_tagger::tag_beatmaps_locally_with_calibration(
        &conn,
        &osu_files,
        Some(&state.calibration_path()),
        Some("en"),
        true,
    )
    .unwrap();
    let mut stmt = conn
        .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ?")
        .unwrap();
    let peer_after_v1: HashSet<String> = stmt
        .query_map(["g_peer"], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(
        peer_after_v1.contains("*tech/aim control"),
        "legacy v1 calibration should migrate and still adapt identical peer: {peer_after_v1:?}"
    );
}

#[test]
fn test_tagger_v8_primary_tag_rank_and_community_dominance() {
    let tmp = tempfile::tempdir().unwrap();
    let files_dir = tmp.path().join("files");
    let db_path = tmp.path().join("tag_rank.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();

    // Jump-dominant beatmap with cross-screen jumps whose community tags list `streams/bursts`
    // BEFORE `jumps/cross-screen` (exact scenario of KILLER [NEVER GIVE UP!]).
    let h = "f00100112233445566778899aabbccdd";
    let p = files_dir.join(&h[..1]).join(&h[..2]).join(h);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[TimingPoints]".to_string(),
        "0,306.122,4,1,0,100,1,0".to_string(), // 196 BPM
        "[HitObjects]".to_string(),
    ];
    let mut t = 1000.0_f64;
    let jpts = [(70, 60), (440, 320), (80, 310), (430, 70)];
    for i in 0..160 {
        let (x, y) = jpts[i % jpts.len()];
        lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
        t += 153.06; // 1/2 jumps
    }
    std::fs::write(&p, lines.join("\n")).unwrap();

    conn.execute(
        "INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, user_tags_json, status)
         VALUES ('killer_md5', ?1, 999, 'MMJ', 'KILLER', 'NEVER GIVE UP!', 7.56, 196.0, 9.7, 4.0, 9.4, 6.0, 173265.0, 1099,
                 '[\"expression/simple\", \"skillset/jumps\", \"streams/bursts\", \"jumps/cross-screen\"]', 1)",
        [h],
    )
    .unwrap();

    skillset_tagger::tag_beatmaps_locally_with_calibration(&conn, &files_dir, None, Some("en"), true)
        .unwrap();

    let mut stmt = conn
        .prepare(
            "SELECT collection_name, tag_rank FROM beatmap_collections
             WHERE md5 = 'killer_md5' AND collection_name LIKE '*%'
             ORDER BY tag_rank ASC, collection_name ASC",
        )
        .unwrap();
    let rows: Vec<(String, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        vec![
            ("*jumps/cross-screen".to_string(), 0),
            ("*streams/bursts".to_string(), 1),
        ],
        "dominant jump tag must be stored at tag_rank=0 ahead of secondary *streams/bursts"
    );
}
