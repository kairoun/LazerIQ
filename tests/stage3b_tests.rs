use std::fs;
use std::io::{Cursor, Write};
use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;
use zip::write::SimpleFileOptions;

use lazeriq::api::{build_router, read_osu_preview_time_ms, AppState};
use lazeriq::db;
use lazeriq::osu_geometry::compute_slider_curve;
use lazeriq::replay_analyzer::analyze_pending_replays;
use lazeriq::replay_scene::{parse_mods_metadata, parse_osu_scene, OsuSceneOptions};
use lazeriq::skin_manager::{
    get_skin_config, import_osk_bytes, resolve_skin_asset_path, SkinContext,
};

fn build_test_osk(include_traversal: bool) -> Vec<u8> {
    let png_1x1: &[u8] = &[
        0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
        b'D', b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00,
        0x1f, 0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0a, b'I', b'D', b'A', b'T', b'x', 0x9c, b'c',
        0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, b'\r', b'\n', b'-', 0xb4, 0x00, 0x00, 0x00, 0x00,
        b'I', b'E', b'N', b'D', 0xae, b'B', b'`', 0x82,
    ];
    let ini_txt = "[General]\nName: Test Neon\nAuthor: tester\nCursorExpand: 0\n\
                   [Colours]\nCombo1: 10, 200, 255\nSliderBorder: 255, 100, 150\n";

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zf = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();

        zf.start_file("skin.ini", opts).unwrap();
        zf.write_all(ini_txt.as_bytes()).unwrap();

        zf.start_file("hitcircle@2x.png", opts).unwrap();
        zf.write_all(png_1x1).unwrap();

        zf.start_file("cursor.png", opts).unwrap();
        zf.write_all(png_1x1).unwrap();

        zf.start_file("normal-hitnormal.wav", opts).unwrap();
        zf.write_all(b"RIFF0000WAVE").unwrap();

        if include_traversal {
            zf.start_file("../escape.txt", opts).unwrap();
            zf.write_all(b"nope").unwrap();
        }
        zf.finish().unwrap();
    }
    buf.into_inner()
}

fn write_uleb128(out: &mut Vec<u8>, mut val: usize) {
    loop {
        let mut b = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        out.push(b);
        if val == 0 {
            break;
        }
    }
}

fn write_osu_str(out: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        out.push(0x00);
        return;
    }
    out.push(0x0b);
    let bytes = s.as_bytes();
    write_uleb128(out, bytes.len());
    out.extend_from_slice(bytes);
}

fn build_synthetic_osr(md5: &str, frames: &[(i64, f64, f64, i64)]) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(0u8); // mode = osu!
    out.extend_from_slice(&20240101u32.to_le_bytes()); // version
    write_osu_str(&mut out, md5);
    write_osu_str(&mut out, "tester");
    write_osu_str(&mut out, "replaymd5");
    out.extend_from_slice(&10u16.to_le_bytes()); // n300
    out.extend_from_slice(&0u16.to_le_bytes()); // n100
    out.extend_from_slice(&0u16.to_le_bytes()); // n50
    out.extend_from_slice(&0u16.to_le_bytes()); // geki
    out.extend_from_slice(&0u16.to_le_bytes()); // katu
    out.extend_from_slice(&0u16.to_le_bytes()); // nmiss
    out.extend_from_slice(&100000u32.to_le_bytes()); // score
    out.extend_from_slice(&10u16.to_le_bytes()); // combo
    out.push(1u8); // perfect
    out.extend_from_slice(&0u32.to_le_bytes()); // mods
    write_osu_str(&mut out, ""); // lifebar
    out.extend_from_slice(&0u64.to_le_bytes()); // timestamp

    let mut raw_frames = String::new();
    let mut prev_t = 0i64;
    for &(t, x, y, k) in frames {
        let dt = t - prev_t;
        prev_t = t;
        raw_frames.push_str(&format!("{dt}|{x}|{y}|{k},"));
    }
    raw_frames.push_str("-12345|0|0|0,");

    let mut compressed = Vec::new();
    lzma_rs::lzma_compress(&mut Cursor::new(raw_frames.as_bytes()), &mut compressed).unwrap();

    out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
    out.extend_from_slice(&compressed);
    out.extend_from_slice(&0u64.to_le_bytes()); // online score id
    out
}

async fn send_req(app: axum::Router, req: Request<Body>) -> (StatusCode, Value) {
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
    (status, json)
}

#[test]
fn test_slider_curves_linear_bezier_perfect_catmull() {
    let lin = compute_slider_curve("L", &[(0.0, 0.0), (100.0, 0.0)], 60.0);
    assert_eq!(lin[0], [0.0, 0.0]);
    assert_eq!(*lin.last().unwrap(), [60.0, 0.0]);

    let bez = compute_slider_curve("B", &[(0.0, 0.0), (50.0, 100.0), (100.0, 0.0)], 120.0);
    assert!(bez.len() >= 6);
    assert_eq!(bez[0], [0.0, 0.0]);

    let perf = compute_slider_curve("P", &[(0.0, 0.0), (50.0, 50.0), (100.0, 0.0)], 140.0);
    assert!(perf.len() >= 8);
    assert_eq!(perf[0], [0.0, 0.0]);

    let cat = compute_slider_curve("C", &[(0.0, 0.0), (40.0, 40.0), (80.0, 0.0)], 80.0);
    assert!(cat.len() >= 5);
}

#[test]
fn test_mods_metadata_and_scene_transforms() {
    let raw_hd_dt = json!([
        {"acronym": "HD", "settings": {}},
        {"acronym": "DT", "settings": {"speed_change": 1.25}},
        {"acronym": "DA", "settings": {"approach_rate": 9.8, "circle_size": 4.5, "overall_difficulty": 9.2}},
        {"acronym": "MR", "settings": {"reflection": 0}},
    ])
    .to_string();

    let md = parse_mods_metadata("HDDTDAMR", &raw_hd_dt);
    assert!(md.has_hd);
    assert!(!md.has_fl);
    let dt_entry = md
        .mods_list
        .iter()
        .find(|m| m.get("acronym").and_then(Value::as_str) == Some("DT"))
        .unwrap();
    assert!((dt_entry["speed_change"].as_f64().unwrap() - 1.25).abs() < 1e-4);
    assert_eq!(md.da_ar, Some(9.8));
    assert_eq!(md.da_cs, Some(4.5));
    assert_eq!(md.da_od, Some(9.2));
    assert!(md.mirror_x);
    assert!(!md.mirror_y);

    let tmp = TempDir::new().unwrap();
    let osu_file = tmp.path().join("mini.osu");
    fs::write(
        &osu_file,
        "osu file format v14\n\n\
         [General]\nStackLeniency: 0.7\n\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
         [TimingPoints]\n0,500,4,2,1,100,1,0\n\n\
         [HitObjects]\n100,100,1000,1,0,0:0:0:0:\n400,250,1500,1,0,0:0:0:0:\n",
    )
    .unwrap();

    let scene_nm = parse_osu_scene(&osu_file, &OsuSceneOptions::default()).unwrap();
    let scene_mr_da = parse_osu_scene(
        &osu_file,
        &OsuSceneOptions {
            is_hr: false,
            is_ez: false,
            da_ar: md.da_ar,
            da_cs: md.da_cs,
            da_od: md.da_od,
            mirror_x: md.mirror_x,
            mirror_y: md.mirror_y,
        },
    )
    .unwrap();

    assert_eq!(scene_nm.ar, 9.0);
    assert_eq!(scene_mr_da.ar, 9.8);
    assert_eq!(scene_mr_da.cs, 4.5);
    assert_eq!(scene_nm.objects[0].x, 100.0);
    assert_eq!(scene_mr_da.objects[0].x, 412.0); // 512 - 100 horizontal mirror
    assert_eq!(scene_mr_da.objects[0].y, 100.0);
}

#[test]
fn test_read_osu_preview_time_ms() {
    let tmp = TempDir::new().unwrap();
    let f1 = tmp.path().join("with_preview.osu");
    fs::write(
        &f1,
        "osu file format v14\n[General]\nAudioFilename: a.mp3\nPreviewTime: 48250\n[Metadata]\nTitle: X\n",
    )
    .unwrap();
    assert_eq!(read_osu_preview_time_ms(&f1), Some(48250));

    let f2 = tmp.path().join("neg_preview.osu");
    fs::write(&f2, "osu file format v14\n[General]\nPreviewTime: -1\n").unwrap();
    assert_eq!(read_osu_preview_time_ms(&f2), None);
}

#[test]
fn test_skin_ini_and_osk_import_with_traversal_guard() {
    let tmp = TempDir::new().unwrap();
    let ctx = SkinContext {
        custom_skins_dir: tmp.path().join("skins"),
        skins_cache_path: tmp.path().join("skins_cache.json"),
        realm_path: tmp.path().join("nonexistent.realm"),
        osu_files_dir: tmp.path().join("files"),
        realm_bridge_bin: PathBuf::from("/nonexistent"),
        locales_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("locales"),
        lang: "en".to_string(),
    };

    let osk_bytes = build_test_osk(true);
    let res = import_osk_bytes(&ctx, "My Test Skin.osk", &osk_bytes);
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["name"], json!("Test Neon"));
    assert_eq!(res["files_extracted"], json!(4)); // ../escape.txt must be skipped!
    assert!(!tmp.path().join("skins/escape.txt").exists());

    let skin_id = res["skin_id"].as_str().unwrap();
    let cfg = get_skin_config(&ctx, skin_id);
    assert!(!cfg.ini.cursor_expand);
    assert_eq!(cfg.ini.combo_colors, vec![[10, 200, 255]]);
    assert!(cfg.assets["hitcircle"].is2x);
    assert!(!cfg.assets["cursor"].is2x);
    assert!(cfg.hitsounds.contains_key("normal-hitnormal"));

    let asset_p = resolve_skin_asset_path(&ctx, skin_id, "hitcircle@2x.png");
    assert!(asset_p.as_ref().is_some_and(|p| p.exists()));

    // Verify hit100 / hit50 / animated hit0-0 judgement sprites are resolved
    let skin_dir = asset_p.unwrap().parent().unwrap().to_path_buf();
    std::fs::write(skin_dir.join("hit100@2x.png"), b"\x89PNG").unwrap();
    std::fs::write(skin_dir.join("hit50.png"), b"\x89PNG").unwrap();
    std::fs::write(skin_dir.join("hit0-0@2x.png"), b"\x89PNG").unwrap();
    let cfg_judg = get_skin_config(&ctx, skin_id);
    assert_eq!(cfg_judg.assets["hit100"].file, "hit100@2x.png");
    assert!(cfg_judg.assets["hit100"].is2x);
    assert_eq!(cfg_judg.assets["hit50"].file, "hit50.png");
    assert!(!cfg_judg.assets["hit50"].is2x);
    assert_eq!(cfg_judg.assets["hit0"].file, "hit0-0@2x.png");
    assert!(cfg_judg.assets["hit0"].is2x);

    // Bad zip rejection
    let bad = import_osk_bytes(&ctx, "broken.osk", b"not a zip file");
    assert_eq!(bad["ok"], json!(false));
}

#[tokio::test]
async fn test_skins_http_endpoints_import_config_and_asset() {
    let tmp = TempDir::new().unwrap();
    let state = AppState::for_test(tmp.path());
    let app = build_router(state);

    // 1. Upload .osk via POST /api/skins/import with X-Skin-Filename
    let osk_bytes = build_test_osk(false);
    let (st, imported) = send_req(
        app.clone(),
        Request::builder()
            .method("POST")
            .uri("/api/skins/import")
            .header("x-skin-filename", "My%20Neon%20Skin.osk")
            .body(Body::from(osk_bytes))
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(imported["ok"], json!(true));
    let skin_id = imported["skin_id"].as_str().unwrap().to_string();

    // 2. GET /api/skins lists builtin + imported custom skin
    let (st, list_body) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/skins")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let skins = list_body["skins"].as_array().unwrap();
    assert_eq!(skins[0]["id"], json!("builtin"));
    assert!(skins.iter().any(|s| s["id"] == json!(skin_id)));

    // 3. GET /api/skins/{skin_id}/config
    let encoded_id = urlencoding::encode(&skin_id);
    let (st, cfg_body) = send_req(
        app.clone(),
        Request::builder()
            .uri(format!("/api/skins/{encoded_id}/config"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(cfg_body["source"], json!("custom"));
    assert_eq!(cfg_body["assets"]["hitcircle"]["is2x"], json!(true));

    // 4. GET /api/skins/{skin_id}/asset/hitcircle@2x.png
    let resp = app
        .oneshot(
            Request::builder()
                .uri(format!("/api/skins/{encoded_id}/asset/hitcircle@2x.png"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let png_bytes = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(png_bytes.starts_with(b"\x89PNG"));
}

#[tokio::test]
async fn test_scores_replay_and_scene_http_endpoints() {
    let tmp = TempDir::new().unwrap();
    let osu_dir = tmp.path().join("osu");
    let files_dir = osu_dir.join("files");
    let bm_hash = "aa11223344556677889900aabbccddeeff001122";
    let rp_hash = "bb11223344556677889900aabbccddeeff001122";
    let au_hash = "cc11223344556677889900aabbccddeeff001122";

    let bm_path = files_dir.join(&bm_hash[..1]).join(&bm_hash[..2]).join(bm_hash);
    let rp_path = files_dir.join(&rp_hash[..1]).join(&rp_hash[..2]).join(rp_hash);
    let au_path = files_dir.join(&au_hash[..1]).join(&au_hash[..2]).join(au_hash);
    fs::create_dir_all(bm_path.parent().unwrap()).unwrap();
    fs::create_dir_all(rp_path.parent().unwrap()).unwrap();
    fs::create_dir_all(au_path.parent().unwrap()).unwrap();

    // Write synthetic beatmap with 10 alternating circles + 1 slider
    let mut osu_txt = String::from(
        "osu file format v14\n\n\
         [General]\nAudioFilename: audio.mp3\nPreviewTime: 12345\nStackLeniency: 0.7\n\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
         [TimingPoints]\n0,500,4,2,1,100,1,0\n\n\
         [HitObjects]\n",
    );
    let mut frames: Vec<(i64, f64, f64, i64)> = vec![(0, 256.0, 192.0, 0)];
    for i in 0..10 {
        let t = 1000 + i * 300;
        let x = if i % 2 == 0 { 150.0 } else { 350.0 };
        let y = 192.0;
        osu_txt.push_str(&format!("{},{},{},1,0,0:0:0:0:\n", x as i64, y as i64, t));
        frames.push((t - 50, x, y, 0));
        frames.push((t + 5, x, y, 5));
        frames.push((t + 40, x, y, 0));
    }
    osu_txt.push_str("200,200,4500,2,0,L|300:200,1,100\n");
    frames.push((4450, 200.0, 200.0, 0));
    frames.push((4500, 200.0, 200.0, 5));
    frames.push((4800, 300.0, 200.0, 0));

    fs::write(&bm_path, &osu_txt).unwrap();
    fs::write(&rp_path, build_synthetic_osr("md5_test_1", &frames)).unwrap();
    fs::write(&au_path, b"ID3dummy_mp3_data_0123456789").unwrap();

    let state = AppState::for_test(tmp.path());
    state.save_settings(&json!({
        "paths": { "osu_dir": osu_dir.to_string_lossy() }
    }));

    {
        let conn = db::get_conn(Some(&state.db_path)).unwrap();
        db::init_db(&conn).unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, audio_hash, title, artist, diff_name, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects)
             VALUES ('md5_test_1', ?, ?, 'Test Song', 'Test Artist', 'Insane', 5.25, 180.0, 9.0, 4.0, 8.0, 5.0, 90000.0, 11)",
            rusqlite::params![bm_hash, au_hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_test_1', '*jumps/aim')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scores (score_id, date_utc, md5, bm_hash, mods, mods_raw, acc, pp, grade, max_combo, n300, n100, n50, nmiss, replay_hash, source)
             VALUES ('sc_1', '2026-01-10T12:00:00+00:00', 'md5_test_1', ?, 'NM', '[]', 99.12, 240.5, 'S', 11, 11, 0, 0, 0, ?, 'local')",
            rusqlite::params![bm_hash, rp_hash],
        )
        .unwrap();
        let rep = analyze_pending_replays(&conn, &files_dir, None).unwrap();
        assert_eq!(rep["analyzed"], json!(1));
    }

    let app = build_router(state);

    // 1. GET /api/scores
    let (st, scores_res) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/scores?sort=date&limit=20&collection=*jumps/aim")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let scores = scores_res["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["score_id"], json!("sc_1"));
    assert_eq!(scores[0]["collections"], json!(["*jumps/aim"]));

    // 2. GET /api/scores/sc_1/replay
    let (st, replay_res) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/scores/sc_1/replay")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(replay_res["score"]["title"], json!("Test Song"));
    assert!(replay_res["analysis"]["histogram"].is_array());
    assert!(replay_res["analysis"]["error_events"].is_array());
    assert!(replay_res["analysis"].get("histogram_json").is_none());

    // 3. GET /api/scores/sc_1/scene
    let (st, scene_res) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/scores/sc_1/scene")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(scene_res["score"]["has_audio"], json!(true));
    assert_eq!(scene_res["objects"].as_array().unwrap().len(), 11);
    assert_eq!(scene_res["judgements"].as_array().unwrap().len(), 11);
    assert!(scene_res["frames"]["t"].as_array().unwrap().len() >= 30);

    // 4. GET /api/audio/md5_test_1/preview-info
    let (st, prev_res) = send_req(
        app.clone(),
        Request::builder()
            .uri("/api/audio/md5_test_1/preview-info")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(prev_res["has_audio"], json!(true));
    assert_eq!(prev_res["preview_ms"], json!(12345));
}
