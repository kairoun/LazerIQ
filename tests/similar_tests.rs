use std::fs;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use rusqlite::{params, Connection};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

use lazeriq::api::{build_router, AppState};
use lazeriq::coach_engine::CoachContext;
use lazeriq::db;
use lazeriq::settings::{FarmSettings, WorkoutSettings};
use lazeriq::similar_engine::{
    extract_osu_features, find_similar_beatmaps, parse_beatmap_query_ids, recent_played_beatmaps,
    search_beatmaps, BmRow, SimilarQuery,
};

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

fn write_osu_file(files_dir: &Path, file_hash: &str, body: &str) -> PathBuf {
    let dir = files_dir.join(&file_hash[..1]).join(&file_hash[..2]);
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(file_hash);
    fs::write(&p, body).unwrap();
    p
}

fn build_stream_osu(bpm: f64, cs: f64, ar: f64) -> String {
    let beat = 60_000.0 / bpm;
    let step = beat / 4.0; // 1/4 streams
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[Difficulty]".to_string(),
        format!("CircleSize:{cs}"),
        format!("OverallDifficulty:8.5"),
        format!("ApproachRate:{ar}"),
        "HPDrainRate:5".to_string(),
        "SliderMultiplier:1.6".to_string(),
        "SliderTickRate:1".to_string(),
        "[TimingPoints]".to_string(),
        format!("0,{beat:.4},4,2,1,50,1,0"),
        "[HitObjects]".to_string(),
    ];
    let mut t = 1000.0_f64;
    for chunk in 0..8 {
        for i in 0..24 {
            let ang = (i as f64) * 0.28 + (chunk as f64) * 0.7;
            let x = (256.0 + 110.0 * ang.cos()).round() as i32;
            let y = (192.0 + 95.0 * ang.sin()).round() as i32;
            lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
            t += step;
        }
        t += beat * 2.0;
    }
    lines.join("\n")
}

fn build_sharp_jump_osu(bpm: f64, cs: f64, ar: f64) -> String {
    let beat = 60_000.0 / bpm;
    let step = beat / 2.0; // 1/2 jumps
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[Difficulty]".to_string(),
        format!("CircleSize:{cs}"),
        "OverallDifficulty:8.5".to_string(),
        format!("ApproachRate:{ar}"),
        "HPDrainRate:5".to_string(),
        "SliderMultiplier:1.6".to_string(),
        "SliderTickRate:1".to_string(),
        "[TimingPoints]".to_string(),
        format!("0,{beat:.4},4,2,1,50,1,0"),
        "[HitObjects]".to_string(),
    ];
    let mut t = 1000.0_f64;
    let pts = [(80, 70), (430, 310), (95, 300), (420, 80)];
    for i in 0..160 {
        let (x, y) = pts[i % pts.len()];
        lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
        t += step;
    }
    lines.join("\n")
}

fn build_slider_tech_osu(bpm: f64, cs: f64, ar: f64) -> String {
    let beat = 60_000.0 / bpm;
    let step = beat / 2.0;
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[Difficulty]".to_string(),
        format!("CircleSize:{cs}"),
        "OverallDifficulty:8.5".to_string(),
        format!("ApproachRate:{ar}"),
        "HPDrainRate:5".to_string(),
        "SliderMultiplier:1.8".to_string(),
        "SliderTickRate:1".to_string(),
        "[TimingPoints]".to_string(),
        format!("0,{beat:.4},4,2,1,50,1,0"),
        "1000,-100,4,2,1,50,0,0".to_string(),
        "4000,-55,4,2,1,50,0,0".to_string(),
        "8000,-140,4,2,1,50,0,0".to_string(),
        "12000,-60,4,2,1,50,0,0".to_string(),
        "[HitObjects]".to_string(),
    ];
    let mut t = 1000.0_f64;
    for i in 0..110 {
        let x = 110 + ((i * 67) % 280);
        let y = 80 + ((i * 53) % 220);
        let x2 = (x + 70).min(470);
        let y2 = (y + 35).min(340);
        let slides = if i % 3 == 0 { 2 } else { 1 };
        lines.push(format!(
            "{x},{y},{},2,0,L|{x2}:{y2},{slides},75",
            t.round() as i64
        ));
        t += if i % 5 == 0 { beat / 3.0 } else { step };
    }
    lines.join("\n")
}

#[test]
fn test_parse_beatmap_query_ids() {
    assert_eq!(
        parse_beatmap_query_ids("https://osu.ppy.sh/beatmapsets/12345#osu/67890"),
        (Some(67890), Some(12345))
    );
    assert_eq!(
        parse_beatmap_query_ids("https://osu.ppy.sh/beatmaps/998877"),
        (Some(998877), None)
    );
    assert_eq!(
        parse_beatmap_query_ids("https://osu.ppy.sh/b/554433"),
        (Some(554433), None)
    );
    assert_eq!(
        parse_beatmap_query_ids("https://osu.ppy.sh/s/223344"),
        (None, Some(223344))
    );
    assert_eq!(parse_beatmap_query_ids("424242"), (Some(424242), Some(424242)));
    assert_eq!(parse_beatmap_query_ids("freedom dive"), (None, None));
}

#[test]
fn test_osu_feature_extraction_and_style_ranking() {
    let tmp = TempDir::new().unwrap();
    let ctx = make_ctx(&tmp);
    let conn = db::get_conn(Some(&tmp.path().join("sim.db"))).unwrap();
    db::init_db(&conn).unwrap();

    let h_seed = "aaa1111111111111111111111111111111111111";
    let h_stream_match = "bbb2222222222222222222222222222222222222";
    let h_same_set = "bbb3333333333333333333333333333333333333";
    let h_jump = "ccc4444444444444444444444444444444444444";
    let h_slider = "ddd5555555555555555555555555555555555555";
    let h_dt_stream = "eee6666666666666666666666666666666666666";

    let p_seed = write_osu_file(&ctx.osu_files_dir, h_seed, &build_stream_osu(190.0, 4.0, 9.3));
    let p_stream_match = write_osu_file(
        &ctx.osu_files_dir,
        h_stream_match,
        &build_stream_osu(192.0, 4.0, 9.3),
    );
    write_osu_file(&ctx.osu_files_dir, h_same_set, &build_stream_osu(190.0, 4.0, 9.3));
    let p_jump = write_osu_file(&ctx.osu_files_dir, h_jump, &build_sharp_jump_osu(190.0, 4.0, 9.3));
    let p_slider = write_osu_file(
        &ctx.osu_files_dir,
        h_slider,
        &build_slider_tech_osu(190.0, 4.0, 9.3),
    );
    write_osu_file(
        &ctx.osu_files_dir,
        h_dt_stream,
        &build_stream_osu(128.0, 4.0, 7.6),
    );

    // Quick sanity check on extracted DNA features
    let dummy_row = |md5: &str, bpm: f64| BmRow {
        md5: md5.to_string(),
        hash: String::new(),
        online_id: 1,
        set_online_id: 1,
        artist: "A".to_string(),
        title: "T".to_string(),
        diff_name: "D".to_string(),
        creator: "M".to_string(),
        star_rating: 6.0,
        bpm,
        ar: 9.3,
        cs: 4.0,
        od: 8.5,
        hp: 5.0,
        slider_mult: 1.6,
        length_ms: 120_000.0,
        total_objects: 192,
        status: 1,
    };
    let f_seed = extract_osu_features(&p_seed, &dummy_row("seed", 190.0));
    let f_jump = extract_osu_features(&p_jump, &dummy_row("jump", 190.0));
    let f_slider = extract_osu_features(&p_slider, &dummy_row("slider", 190.0));
    let _ = p_stream_match;

    assert!(f_seed.stream_ratio > 0.7, "stream map should have high stream_ratio: {}", f_seed.stream_ratio);
    assert!(f_jump.jump_ratio > 0.7, "jump map should have high jump_ratio: {}", f_jump.jump_ratio);
    assert!(f_jump.sharp_angle_ratio > 0.5, "sharp jump map should have sharp angles: {}", f_jump.sharp_angle_ratio);
    assert!(f_slider.slider_ratio > 0.9, "slider tech map should have high slider_ratio: {}", f_slider.slider_ratio);

    // Compute exact rosu-pp stars so synthetic DB rows match their .osu files accurately
    let rosu_stars = |hash: &str| -> f64 {
        let p = ctx.osu_files_dir.join(&hash[..1]).join(&hash[..2]).join(hash);
        let bm = rosu_pp::Beatmap::from_path(&p).unwrap();
        rosu_pp::Difficulty::new().lazer(true).calculate(&bm).stars()
    };

    let sr_seed = rosu_stars(h_seed);
    let sr_match = rosu_stars(h_stream_match);
    let sr_jump = rosu_stars(h_jump);
    let sr_slider = rosu_stars(h_slider);
    let sr_dt_base = rosu_stars(h_dt_stream);

    let rows = [
        ("md5_seed", h_seed, 10001i64, 501i64, 1i64, "Xi", "Stream Seed", "Extra", "MapperA", sr_seed, 190.0, 9.3, 4.0, 120_000.0, 192i64),
        ("md5_same_set", h_same_set, 10002, 501, 1, "Xi", "Stream Seed", "Another", "MapperA", sr_seed, 190.0, 9.3, 4.0, 120_000.0, 192),
        ("md5_stream_match", h_stream_match, 20001, 502, 1, "Demetori", "Flow Stream Match", "Expert", "MapperB", sr_match, 192.0, 9.3, 4.0, 122_000.0, 192),
        ("md5_jump", h_jump, 30001, 503, 1, "SotarksArtist", "Sharp Jump Trap", "Insane", "MapperC", sr_jump, 190.0, 9.3, 4.0, 120_000.0, 160),
        ("md5_slider", h_slider, 40001, 504, 4, "Camellia", "Slider Tech Trap", "Tech", "MapperD", sr_slider, 190.0, 9.3, 4.0, 120_000.0, 110),
        ("md5_dt_stream", h_dt_stream, 50001, 505, 1, "SlowArtist", "DT Stream Candidate", "Hard", "MapperE", sr_dt_base, 128.0, 7.6, 4.0, 180_000.0, 192),
    ];

    for r in rows {
        conn.execute(
            "INSERT INTO beatmaps
             (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
              star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 8.5, 5.0, 1.6, ?, ?)",
            params![r.0, r.1, r.2, r.3, r.4, r.5, r.6, r.7, r.8, r.9, r.10, r.11, r.12, r.13, r.14],
        )
        .unwrap();
    }

    conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_seed', '*streams/flow aim')", []).unwrap();
    conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_stream_match', '*streams/flow aim')", []).unwrap();
    conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_dt_stream', '*streams/flow aim')", []).unwrap();
    conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_jump', '*jumps/sharp')", []).unwrap();
    conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_slider', '*tech/slider tech')", []).unwrap();

    // 1. NM similarity: stream match must beat jump & slider traps, and same-set diff must be excluded!
    let res = find_similar_beatmaps(
        &conn,
        &SimilarQuery {
            md5: "md5_seed".to_string(),
            sr_mode: "any".to_string(),
            ..Default::default()
        },
        &ctx,
    )
    .unwrap();
    let items = res["items"].as_array().unwrap();
    assert!(!items.is_empty());
    assert_eq!(items[0]["md5"], "md5_stream_match");
    assert!(
        !items.iter().any(|i| i["md5"] == "md5_same_set"),
        "other diffs from the same beatmapset must be excluded"
    );

    // Features must have been cached into beatmap_features
    let cached_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM beatmap_features", [], |r| r.get(0))
        .unwrap();
    assert!(cached_cnt >= 3);

    // 2. Ranked-only filter excludes Loved slider map (status=4)
    let res_ranked = find_similar_beatmaps(
        &conn,
        &SimilarQuery {
            md5: "md5_seed".to_string(),
            sr_mode: "any".to_string(),
            ranked_only: true,
            ..Default::default()
        },
        &ctx,
    )
    .unwrap();
    assert!(
        !res_ranked["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["md5"] == "md5_slider")
    );

    // 3. Mod-aware search: target_mods = DT finds the 128 BPM base map (192 BPM under DT!)
    let res_dt = find_similar_beatmaps(
        &conn,
        &SimilarQuery {
            md5: "md5_seed".to_string(),
            seed_mods: "NM".to_string(),
            target_mods: "DT".to_string(),
            sr_mode: "wide".to_string(),
            ..Default::default()
        },
        &ctx,
    )
    .unwrap();
    let dt_items = res_dt["items"].as_array().unwrap();
    let dt_pick = dt_items
        .iter()
        .find(|i| i["md5"] == "md5_dt_stream")
        .expect("128 BPM stream map should match 190 BPM NM seed under DT");
    assert_eq!(dt_pick["mods"], "DT");
    assert!(dt_pick["bpm"].as_f64().unwrap() > 185.0);
    assert!(dt_pick["base_stats"].is_object());
}

#[tokio::test]
async fn test_similar_http_endpoints() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let conn: Connection = state.open_db().unwrap();

    conn.execute(
        "INSERT INTO beatmaps
         (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
          star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects)
         VALUES
         ('m1', 'h1', 111222, 9001, 1, 'xi', 'FREEDOM DiVE', 'FOUR DIMENSIONS', 'Nakagawa-Kanon', 7.5, 222.22, 9.0, 4.0, 8.0, 6.0, 1.6, 250000.0, 1983),
         ('m2', 'h2', 333444, 9002, 1, 'xi', 'Blue Zenith', 'FOUR DIMENSIONS', 'Asphyxia', 7.4, 200.0, 9.4, 4.0, 9.0, 6.0, 1.6, 240000.0, 1800)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO scores (score_id, date_utc, md5, mods, acc, nmiss, source)
         VALUES ('s1', '2026-12-20T12:00:00+00:00', 'm1', 'HD', 98.5, 2, 'local')",
        [],
    )
    .unwrap();

    // Direct helper checks
    let srch_id = search_beatmaps(&conn, "https://osu.ppy.sh/beatmaps/111222", 10).unwrap();
    assert_eq!(srch_id["items"][0]["md5"], "m1");
    let rec = recent_played_beatmaps(&conn, 5).unwrap();
    assert_eq!(rec["items"][0]["md5"], "m1");
    assert_eq!(rec["items"][0]["last_mods"], "HD");

    let app = build_router(state);

    // GET /api/similar/search
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/similar/search?q=freedom")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(v["items"][0]["md5"], "m1");

    // GET /api/similar/recent
    let resp2 = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/similar/recent?limit=5")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = resp2.into_body().collect().await.unwrap().to_bytes();
    let v2: Value = serde_json::from_slice(&body2).unwrap();
    assert_eq!(v2["items"][0]["md5"], "m1");

    // GET /api/similar/find
    let resp3 = app
        .oneshot(
            Request::builder()
                .uri("/api/similar/find?md5=m1&sr_mode=wide")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp3.status(), StatusCode::OK);
    let body3 = resp3.into_body().collect().await.unwrap().to_bytes();
    let v3: Value = serde_json::from_slice(&body3).unwrap();
    assert_eq!(v3["seed"]["md5"], "m1");
    assert_eq!(v3["items"][0]["md5"], "m2");
    assert!(v3["items"][0]["similarity_pct"].as_i64().unwrap() > 0);
}

#[test]
fn test_triplet_alt_jumps_not_mislabeled_spaced_streams_and_nm_sr_preserved() {
    let tmp = TempDir::new().unwrap();
    let files_dir = tmp.path().join("files");

    // 154 BPM map with 1/3-beat sharp wide jumps (like Peach Pit and Cyanide [Taste of Love])
    let beat = 60_000.0 / 154.0;
    let step = beat / 3.0; // ~129.9 ms
    let mut lines = vec![
        "osu file format v14".to_string(),
        "[Difficulty]".to_string(),
        "CircleSize:4".to_string(),
        "OverallDifficulty:9.6".to_string(),
        "ApproachRate:9.6".to_string(),
        "HPDrainRate:5.5".to_string(),
        "SliderMultiplier:2.4".to_string(),
        "SliderTickRate:1".to_string(),
        "[TimingPoints]".to_string(),
        format!("0,{beat:.4},4,2,1,50,1,0"),
        "[HitObjects]".to_string(),
    ];
    let pts = [(80, 70), (420, 310), (100, 300), (410, 80)];
    let mut t = 1000.0_f64;
    for i in 0..180 {
        let (x, y) = pts[i % pts.len()];
        lines.push(format!("{x},{y},{},1,0,0:0:0:0:", t.round() as i64));
        t += step;
    }
    let osu_txt = lines.join("\n");
    let h = "fa8e17425cecc2fffe7d6f15beb34a0008f2427eb8ccce8b72f268d7023cbb98";
    let p = files_dir.join(&h[..1]).join(&h[..2]).join(h);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, &osu_txt).unwrap();

    let bm = BmRow {
        md5: "peach_md5".to_string(),
        hash: h.to_string(),
        online_id: 5405913,
        set_online_id: 2468654,
        artist: "Mili".to_string(),
        title: "Peach Pit and Cyanide".to_string(),
        diff_name: "Taste of Love".to_string(),
        creator: "vetoed".to_string(),
        star_rating: 7.1723,
        bpm: 154.0,
        ar: 9.6,
        cs: 4.0,
        od: 9.6,
        hp: 5.5,
        slider_mult: 2.4,
        length_ms: 185_454.0,
        total_objects: 180,
        status: 1,
    };

    let feat = extract_osu_features(&p, &bm);
    assert!(
        feat.stream_ratio < 0.05 && feat.spaced_stream_ratio < 0.02,
        "1/3 alt jumps must not be classified as streams: stream={} spaced={}",
        feat.stream_ratio,
        feat.spaced_stream_ratio
    );
    assert!(
        feat.jump_ratio >= 0.50,
        "1/3 alt jumps should count as jumps: jump_ratio={}",
        feat.jump_ratio
    );

    // Also verify skillset_tagger does not assign *streams/spaced streams
    let tags = lazeriq::skillset_tagger::classify_single_map(
        &lazeriq::skillset_tagger::TaggerMapInput {
            md5: bm.md5.clone(),
            bm_hash: bm.hash.clone(),
            sr: bm.star_rating,
            bpm: bm.bpm,
            ar: bm.ar,
            cs: bm.cs,
            length_ms: bm.length_ms,
            total_objects: bm.total_objects,
            user_tags_json: String::new(),
        },
        &files_dir,
    );
    assert!(
        !tags.iter().any(|t| t.contains("spaced streams") || t.contains("flow aim")),
        "skillset_tagger misclassified 1/3 alt jumps as streams: {tags:?}"
    );

    // Verify NM seed card preserves exact osu!lazer SR (7.17) and has no spaced-streams style tag
    let db_path = tmp.path().join("sim_peach.db");
    let conn = db::get_conn(Some(&db_path)).unwrap();
    db::init_db(&conn).unwrap();
    conn.execute(
        "INSERT INTO beatmaps (md5, hash, online_id, set_online_id, artist, title, diff_name, creator,
            star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, status)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, 1)",
        rusqlite::params![
            bm.md5, bm.hash, bm.online_id, bm.set_online_id, bm.artist, bm.title, bm.diff_name,
            bm.creator, bm.star_rating, bm.bpm, bm.ar, bm.cs, bm.od, bm.hp, bm.slider_mult,
            bm.length_ms, bm.total_objects
        ],
    )
    .unwrap();

    let ctx = make_ctx(&tmp);
    let res = find_similar_beatmaps(
        &conn,
        &SimilarQuery {
            md5: bm.md5.clone(),
            ..Default::default()
        },
        &ctx,
    )
    .unwrap();
    assert_eq!(res["seed"]["star_rating"].as_f64().unwrap(), 7.17);
    let style_tags: Vec<String> = res["seed"]["style_tags"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(String::from))
        .collect();
    assert!(
        !style_tags.iter().any(|t| t.to_lowercase().contains("stream")),
        "unexpected stream tag on 1/3 alt jump seed: {style_tags:?}"
    );
}
