use std::fs;
use std::io::Cursor;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use lazeriq::api::{build_router, AppState};
use lazeriq::pp_mods::round2;
use lazeriq::replay_analyzer::{
    analyze_replay_data, extract_mod_flags, parse_osr_frames, parse_osu_hitobjects,
    AnalyzerHitObject, ParsedBeatmap, ReplayFrame,
};
use serde_json::{json, Value};
use tower::ServiceExt;

fn encode_osu_string(buf: &mut Vec<u8>, s: &str) {
    if s.is_empty() {
        buf.push(0x00);
        return;
    }
    buf.push(0x0b);
    let bytes = s.as_bytes();
    let mut len = bytes.len();
    loop {
        let mut b = (len & 0x7f) as u8;
        len >>= 7;
        if len != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if len == 0 {
            break;
        }
    }
    buf.extend_from_slice(bytes);
}

fn build_synthetic_osr(bm_md5: &str, player: &str, frames: &[(i64, f64, f64, i64)]) -> Vec<u8> {
    let mut raw = Vec::new();
    raw.push(0u8); // mode = osu!std
    raw.extend_from_slice(&20260101u32.to_le_bytes());
    encode_osu_string(&mut raw, bm_md5);
    encode_osu_string(&mut raw, player);
    encode_osu_string(&mut raw, "rep_md5_test");
    for v in [18u16, 0, 0, 0, 0, 0] {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    raw.extend_from_slice(&100000u32.to_le_bytes());
    raw.extend_from_slice(&18u16.to_le_bytes());
    raw.push(1u8); // perfect
    raw.extend_from_slice(&0u32.to_le_bytes()); // mods
    encode_osu_string(&mut raw, ""); // lifebar
    raw.extend_from_slice(&0i64.to_le_bytes()); // timestamp

    let mut replay_text = String::new();
    for &(dt, x, y, keys) in frames {
        replay_text.push_str(&format!("{dt}|{x}|{y}|{keys},"));
    }
    replay_text.push_str("-12345|0|0|0");

    let mut comp = Vec::new();
    let mut input = Cursor::new(replay_text.as_bytes());
    lzma_rs::lzma_compress(&mut input, &mut comp).unwrap();

    raw.extend_from_slice(&(comp.len() as u32).to_le_bytes());
    raw.extend_from_slice(&comp);
    raw
}

#[test]
fn test_synthetic_replay_ur_and_miss_classification() {
    let objs: Vec<AnalyzerHitObject> = (0..20)
        .map(|i| {
            AnalyzerHitObject::simple(
                1000.0 + (i as f64) * 300.0,
                120.0 + ((i % 4) as f64) * 100.0,
                if i % 2 == 0 { 150.0 } else { 260.0 },
                false,
                "jump",
            )
        })
        .collect();
    let bm = ParsedBeatmap {
        cs: 4.0,
        od: 8.0,
        ar: 9.0,
        radius: 36.48,
        stack_leniency: 0.7,
        objects: objs.clone(),
    };

    let mut frames = vec![ReplayFrame {
        t: 0.0,
        x: 120.0,
        y: 150.0,
        keys: 0,
    }];
    for i in 0..18 {
        let ot = objs[i].t;
        let ox = objs[i].x;
        let oy = objs[i].y;
        let off = if i % 2 == 0 { 15.0 } else { -15.0 };
        frames.push(ReplayFrame {
            t: ot + off - 10.0,
            x: ox,
            y: oy,
            keys: 0,
        });
        frames.push(ReplayFrame {
            t: ot + off,
            x: ox,
            y: oy,
            keys: 5,
        });
        frames.push(ReplayFrame {
            t: ot + off + 20.0,
            x: ox,
            y: oy,
            keys: 0,
        });
    }

    // Object 18: aim miss (undershoot halfway along vector from obj 17 -> obj 18)
    let o17 = &objs[17];
    let o18 = &objs[18];
    let ux = o17.x + 0.45 * (o18.x - o17.x);
    let uy = o17.y + 0.45 * (o18.y - o17.y);
    frames.push(ReplayFrame {
        t: o18.t - 40.0,
        x: ux,
        y: uy,
        keys: 0,
    });
    frames.push(ReplayFrame {
        t: o18.t - 5.0,
        x: ux,
        y: uy,
        keys: 0,
    });
    frames.push(ReplayFrame {
        t: o18.t,
        x: ux,
        y: uy,
        keys: 5,
    });
    frames.push(ReplayFrame {
        t: o18.t + 40.0,
        x: ux,
        y: uy,
        keys: 0,
    });

    // Object 19: tap miss (cursor on target, click 160ms too early -> overstream)
    let o19 = &objs[19];
    frames.push(ReplayFrame {
        t: o19.t - 160.0,
        x: o19.x,
        y: o19.y,
        keys: 5,
    });
    frames.push(ReplayFrame {
        t: o19.t - 140.0,
        x: o19.x,
        y: o19.y,
        keys: 0,
    });
    frames.push(ReplayFrame {
        t: o19.t,
        x: o19.x,
        y: o19.y,
        keys: 0,
    });
    frames.push(ReplayFrame {
        t: o19.t + 100.0,
        x: o19.x,
        y: o19.y,
        keys: 0,
    });

    let res = analyze_replay_data(&bm, &frames, 1.0, 1).unwrap();
    assert!(res.ok);
    assert_eq!(res.matched_hits, 18);
    assert!((res.ur - 150.0).abs() < 0.5);
    assert!(res.mean_offset_ms.abs() < 0.5);
    assert_eq!(res.aim_misses, 1);
    assert_eq!(res.undershoot_misses, 1);
    assert_eq!(res.tap_misses, 1);
    assert_eq!(res.overstream_misses, 1);
    assert_eq!(res.slider_breaks, 1);
    assert_eq!(res.error_events.len(), 2);
}

#[test]
fn test_exact_osu_ur_without_percentile_trimming() {
    let mut offsets: Vec<f64> = Vec::with_capacity(100);
    for _ in 0..49 {
        offsets.push(5.0);
        offsets.push(-5.0);
    }
    offsets.push(35.0);
    offsets.push(-35.0);

    let objs: Vec<AnalyzerHitObject> = (0..offsets.len())
        .map(|i| AnalyzerHitObject::simple(1000.0 + (i as f64) * 250.0, 200.0, 200.0, false, "jump"))
        .collect();
    let bm = ParsedBeatmap {
        cs: 4.0,
        od: 9.0,
        ar: 9.0,
        radius: 36.48,
        stack_leniency: 0.7,
        objects: objs.clone(),
    };
    let mut frames = vec![ReplayFrame {
        t: 0.0,
        x: 200.0,
        y: 200.0,
        keys: 0,
    }];
    for (o, &off) in objs.iter().zip(offsets.iter()) {
        frames.push(ReplayFrame {
            t: o.t + off - 10.0,
            x: 200.0,
            y: 200.0,
            keys: 0,
        });
        frames.push(ReplayFrame {
            t: o.t + off,
            x: 200.0,
            y: 200.0,
            keys: 5,
        });
        frames.push(ReplayFrame {
            t: o.t + off + 15.0,
            x: 200.0,
            y: 200.0,
            keys: 0,
        });
    }

    let res = analyze_replay_data(&bm, &frames, 1.0, 0).unwrap();
    let mean = offsets.iter().sum::<f64>() / (offsets.len() as f64);
    let var = offsets.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (offsets.len() as f64);
    let expected_ur = round2(10.0 * var.sqrt());

    assert!(res.ok);
    assert_eq!(res.ur, expected_ur);
    assert_eq!(res.ur_jumps, Some(expected_ur));
}

#[test]
fn test_pixel_edge_miss_and_no_stream_click_stealing() {
    let r = 36.48;
    let objs: Vec<AnalyzerHitObject> = (0..15)
        .map(|i| {
            AnalyzerHitObject::simple(
                1000.0 + (i as f64) * 75.0,
                60.0 + ((i % 10) as f64) * 42.0,
                200.0,
                false,
                "stream",
            )
        })
        .collect();
    let bm = ParsedBeatmap {
        cs: 4.0,
        od: 8.5,
        ar: 9.2,
        radius: r,
        stack_leniency: 0.7,
        objects: objs.clone(),
    };

    let mut frames = vec![ReplayFrame {
        t: 0.0,
        x: 60.0,
        y: 200.0,
        keys: 0,
    }];
    for (i, o) in objs.iter().enumerate() {
        let cy = o.y + if i == 7 { r * 1.005 } else { 0.0 };
        let key = if i % 2 == 0 { 5 } else { 10 };
        frames.push(ReplayFrame {
            t: o.t - 10.0,
            x: o.x,
            y: cy,
            keys: 0,
        });
        frames.push(ReplayFrame {
            t: o.t,
            x: o.x,
            y: cy,
            keys: key,
        });
        frames.push(ReplayFrame {
            t: o.t + 15.0,
            x: o.x,
            y: cy,
            keys: 0,
        });
    }

    let res = analyze_replay_data(&bm, &frames, 1.0, 0).unwrap();
    assert!(res.ok);
    assert_eq!(res.matched_hits, 14);
    assert_eq!(res.aim_misses, 1);
    assert_eq!(res.tap_misses, 0);
    assert_eq!(res.error_events.len(), 1);
    assert_eq!(res.error_events[0].time_ms, objs[7].t as i64);
}

#[test]
fn test_stream_aim_ahead_cascade_not_mislabeled_understream() {
    // Reproduces a real stream aim-ahead cascade:
    // On note 8, cursor moves 1.5px past circle edge onto note 9 right at note 8's timestamp (+3ms).
    // Note 9 consumes that click (-65ms early), note 10 consumes the next click, leaving an extra
    // trailing click +140ms later. Note 8 must be diagnosed as aim_ahead (+3ms), NOT understream (+140ms)!
    let r = 37.38; // CS 3.8
    let mut objs = Vec::new();
    for i in 0..15 {
        objs.push(AnalyzerHitObject::simple(
            1000.0 + (i as f64) * 68.0,
            60.0 + (i as f64) * 52.0,
            200.0,
            false,
            "stream",
        ));
    }
    let bm = ParsedBeatmap {
        cs: 3.8,
        od: 9.3,
        ar: 9.6,
        radius: r,
        stack_leniency: 0.7,
        objects: objs.clone(),
    };

    let mut frames = vec![ReplayFrame {
        t: 0.0,
        x: 60.0,
        y: 200.0,
        keys: 0,
    }];
    for (i, o) in objs.iter().enumerate() {
        let key = if i % 2 == 0 { 5 } else { 10 };
        let (click_t, click_x) = if i == 8 {
            // Cursor raced ahead by 39px (> 37.38px radius) onto note 9 (52px away -> 13px from note 9!)
            (o.t + 3.0, o.x + 39.0)
        } else if i == 9 {
            // Next click lands on note 10
            (o.t + 12.0, objs[10].x)
        } else if i == 10 {
            // Leftover trailing click +140ms after note 8, near note 10
            (objs[8].t + 140.0, objs[10].x + 10.0)
        } else {
            (o.t, o.x)
        };
        frames.push(ReplayFrame {
            t: click_t - 8.0,
            x: click_x,
            y: 200.0,
            keys: 0,
        });
        frames.push(ReplayFrame {
            t: click_t,
            x: click_x,
            y: 200.0,
            keys: key,
        });
        frames.push(ReplayFrame {
            t: click_t + 12.0,
            x: click_x,
            y: 200.0,
            keys: 0,
        });
    }

    let res = analyze_replay_data(&bm, &frames, 1.0, 0).unwrap();
    assert!(res.ok);
    assert_eq!(res.error_events.len(), 1);
    let ev = &res.error_events[0];
    assert_eq!(ev.time_ms, objs[8].t as i64);
    assert_eq!(ev.category, "aim_miss");
    assert_eq!(ev.subtype, "aim_ahead");
    assert_eq!(ev.offset_ms, Some(3.0));
    assert!((ev.dist_px - 39.0).abs() < 0.2);
    assert_eq!(res.understream_misses, 0);
    assert_eq!(res.aim_ahead_misses, 1);
}

#[test]
fn test_mod_flags_and_dt_scaling() {
    let (is_hr, is_ez, rate) = extract_mod_flags("HRDT", "");
    assert!(is_hr);
    assert!(!is_ez);
    assert_eq!(rate, 1.5);

    let raw = json!([{ "acronym": "DT", "settings": { "speed_change": 1.25 } }]).to_string();
    let (_, _, rate2) = extract_mod_flags("DT", &raw);
    assert!((rate2 - 1.25).abs() < 1e-6);
}

#[test]
fn test_slider_end_negative_stacking_matches_osu_lazer() {
    let tmp = tempfile::tempdir().unwrap();
    let osu_file = tmp.path().join("slider_stack.osu");
    fs::write(
        &osu_file,
        [
            "osu file format v14",
            "[General]",
            "StackLeniency: 0.7",
            "[Difficulty]",
            "CircleSize:3.8",
            "OverallDifficulty:9.2",
            "ApproachRate:9.7",
            "SliderMultiplier:2.0",
            "[TimingPoints]",
            "0,300,4,1,0,100,1,0",
            "[HitObjects]",
            "100,100,1000,2,0,L|200:100,1,100",
            "200,100,1200,1,0",
        ]
        .join("\n"),
    )
    .unwrap();

    let bm = parse_osu_hitobjects(&osu_file, false, false).unwrap();
    let scale = (1.0 - 0.7 * (3.8 - 5.0) / 5.0) / 2.0;
    let expected_shift = 6.4 * scale;

    let c = &bm.objects[1];
    assert!((c.x - (200.0 + expected_shift)).abs() < 0.05);
    assert!((c.y - (100.0 + expected_shift)).abs() < 0.05);
}

#[tokio::test]
async fn test_osr_binary_roundtrip_and_reanalyze_endpoint() {
    let tmp = tempfile::tempdir().unwrap();
    let osu_dir = tmp.path().join("osu");
    let files_dir = osu_dir.join("files");

    let bm_hash = "ab11111111111111";
    let rep_hash = "cd22222222222222";
    let bm_path = files_dir.join("a").join("ab").join(bm_hash);
    let rep_path = files_dir.join("c").join("cd").join(rep_hash);
    fs::create_dir_all(bm_path.parent().unwrap()).unwrap();
    fs::create_dir_all(rep_path.parent().unwrap()).unwrap();

    // Write a 15-circle beatmap
    let mut osu_lines = vec![
        "osu file format v14".to_string(),
        "[Difficulty]".to_string(),
        "CircleSize:4".to_string(),
        "OverallDifficulty:8".to_string(),
        "ApproachRate:9".to_string(),
        "[HitObjects]".to_string(),
    ];
    let mut raw_frames: Vec<(i64, f64, f64, i64)> = vec![(0, 120.0, 150.0, 0)];
    let mut prev_t = 0i64;
    for i in 0..15 {
        let t = 1000 + i * 250;
        let x = 120 + (i % 4) * 90;
        let y = if i % 2 == 0 { 150 } else { 260 };
        osu_lines.push(format!("{x},{y},{t},1,0"));
        let xf = x as f64;
        let yf = y as f64;
        let off = if i % 2 == 0 { 10 } else { -10 };
        let t_pre = t + off - 10;
        let t_hit = t + off;
        let t_rel = t + off + 15;
        raw_frames.push((t_pre - prev_t, xf, yf, 0));
        raw_frames.push((t_hit - t_pre, xf, yf, 5));
        raw_frames.push((t_rel - t_hit, xf, yf, 0));
        prev_t = t_rel;
    }
    fs::write(&bm_path, osu_lines.join("\n")).unwrap();

    let osr_bytes = build_synthetic_osr("md5_osr_1", "kairoun", &raw_frames);
    let (hdr, parsed_frames) = parse_osr_frames(&osr_bytes).unwrap();
    assert_eq!(hdr.bm_md5, "md5_osr_1");
    assert_eq!(hdr.player, "kairoun");
    assert_eq!(parsed_frames.len(), raw_frames.len());
    fs::write(&rep_path, &osr_bytes).unwrap();

    let state = AppState::for_test(tmp.path());
    state.save_settings(&json!({
        "paths": { "osu_dir": osu_dir.to_string_lossy() }
    }));

    {
        let conn = state.open_db().unwrap();
        conn.execute(
            "INSERT INTO beatmaps (md5, hash, title, star_rating, length_ms) VALUES ('md5_osr_1', ?, 'OSR Test', 5.0, 10000.0)",
            [bm_hash],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO scores (score_id, date_utc, md5, bm_hash, mods, acc, rank_int, grade, replay_hash, source)
             VALUES ('sc_osr_1', '2026-12-10T18:00:00+00:00', 'md5_osr_1', ?, 'NM', 99.5, 4, 'S', ?, 'local')",
            [bm_hash, rep_hash],
        )
        .unwrap();
    }

    let app = build_router(state.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/maintenance/reanalyze-replays")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let res: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(res["ok"], json!(true));
    assert_eq!(res["replays"]["analyzed"], json!(1));
    assert_eq!(res["sessions_rebuilt"], json!(1));

    let conn = state.open_db().unwrap();
    let ur: f64 = conn
        .query_row(
            "SELECT ur FROM replay_analysis WHERE score_id = 'sc_osr_1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!((ur - 100.0).abs() < 0.5);
}
