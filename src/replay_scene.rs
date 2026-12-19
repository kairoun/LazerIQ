use std::collections::HashSet;
use std::fs;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::osu_geometry::{apply_osu_stacking, compute_slider_curve, StackableObject};
use crate::pp_mods::{round1, round2};
use crate::replay_analyzer::{extract_mod_flags, parse_osr_frames};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModsMetadata {
    pub mods_list: Vec<Value>,
    pub has_hd: bool,
    pub has_fl: bool,
    pub mirror_x: bool,
    pub mirror_y: bool,
    pub da_ar: Option<f64>,
    pub da_cs: Option<f64>,
    pub da_od: Option<f64>,
}

fn json_as_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_as_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Extract mod acronyms + custom osu!lazer settings (`DA` ar/cs/od, `MR` reflection, `HD`, `FL`, `DT` speed).
pub fn parse_mods_metadata(mods_str: &str, mods_raw: &str) -> ModsMetadata {
    let mut acronyms: Vec<String> = Vec::new();
    let mut mods_list: Vec<Value> = Vec::new();
    let mut da_ar: Option<f64> = None;
    let mut da_cs: Option<f64> = None;
    let mut da_od: Option<f64> = None;
    let mut mirror_x = false;
    let mut mirror_y = false;

    if !mods_raw.is_empty() {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(mods_raw) {
            for item in arr {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let acr = obj
                    .get("acronym")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_uppercase();
                if acr.is_empty() || acr == "NM" {
                    continue;
                }
                let st = obj
                    .get("settings")
                    .and_then(Value::as_object);

                let mut entry = Map::new();
                entry.insert("acronym".to_string(), Value::String(acr.clone()));

                if let Some(st_map) = st {
                    if let Some(sc_val) = st_map.get("speed_change").and_then(json_as_f64) {
                        entry.insert("speed_change".to_string(), json!(round2(sc_val)));
                    }
                    if acr == "DA" {
                        if let Some(v) = st_map.get("approach_rate").and_then(json_as_f64) {
                            da_ar = Some(v);
                        }
                        if let Some(v) = st_map.get("circle_size").and_then(json_as_f64) {
                            da_cs = Some(v);
                        }
                        if let Some(v) = st_map.get("overall_difficulty").and_then(json_as_f64) {
                            da_od = Some(v);
                        }
                    }
                    if acr == "MR" {
                        let refl = st_map
                            .get("reflection")
                            .and_then(json_as_i64)
                            .unwrap_or(0);
                        // osu!lazer Mirror: 0 = Horizontal (flip X), 1 = Vertical (flip Y), 2 = Both
                        if refl == 0 || refl == 2 {
                            mirror_x = true;
                        }
                        if refl == 1 || refl == 2 {
                            mirror_y = true;
                        }
                    }
                }

                acronyms.push(acr);
                mods_list.push(Value::Object(entry));
            }
        }
    }

    if acronyms.is_empty() {
        let m = mods_str.trim().to_ascii_uppercase();
        if !m.is_empty() && m != "NM" {
            let chars: Vec<char> = m.chars().collect();
            for chunk in chars.chunks(2) {
                let tok: String = chunk.iter().collect();
                if !tok.is_empty() {
                    acronyms.push(tok.clone());
                    mods_list.push(json!({ "acronym": tok }));
                }
            }
            if acronyms.iter().any(|a| a == "MR") {
                mirror_x = true;
            }
        }
    }

    let acr_set: HashSet<&str> = acronyms.iter().map(|s| s.as_str()).collect();
    ModsMetadata {
        mods_list,
        has_hd: acr_set.contains("HD"),
        has_fl: acr_set.contains("FL"),
        mirror_x,
        mirror_y,
        da_ar,
        da_cs,
        da_od,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RawKind {
    Circle,
    Slider,
    Spinner,
}

#[derive(Debug, Clone)]
struct RawSceneObject {
    t: f64,
    end_t: f64,
    x: f64,
    y: f64,
    end_x: f64,
    end_y: f64,
    kind: RawKind,
    new_combo: bool,
    color_skip: i32,
    hs: i64,
    slides: i32,
    pixel_len: f64,
    curve: Option<Vec<[f64; 2]>>,
}

impl StackableObject for RawSceneObject {
    fn t(&self) -> f64 {
        self.t
    }
    fn end_t(&self) -> f64 {
        self.end_t
    }
    fn x(&self) -> f64 {
        self.x
    }
    fn y(&self) -> f64 {
        self.y
    }
    fn end_x(&self) -> f64 {
        self.end_x
    }
    fn end_y(&self) -> f64 {
        self.end_y
    }
    fn is_slider(&self) -> bool {
        self.kind == RawKind::Slider
    }
    fn is_spinner(&self) -> bool {
        self.kind == RawKind::Spinner
    }
    fn apply_stack_shift(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.end_x += dx;
        self.end_y += dy;
        if let Some(curve) = &mut self.curve {
            for pt in curve.iter_mut() {
                pt[0] = round1(pt[0] + dx);
                pt[1] = round1(pt[1] + dy);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OsuSceneOptions {
    pub is_hr: bool,
    pub is_ez: bool,
    pub da_ar: Option<f64>,
    pub da_cs: Option<f64>,
    pub da_od: Option<f64>,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactSceneObject {
    pub t: f64,
    pub e: f64,
    pub x: f64,
    pub y: f64,
    pub k: u8,
    pub c: i32,
    pub col: i32,
    pub hs: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sl: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pts: Option<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParsedOsuScene {
    pub cs: f64,
    pub ar: f64,
    pub od: f64,
    pub radius: f64,
    pub preempt: f64,
    pub fade_in: f64,
    pub w300: f64,
    pub w100: f64,
    pub w50: f64,
    pub duration_ms: f64,
    pub combo_colors: Vec<[i64; 3]>,
    pub objects: Vec<CompactSceneObject>,
}

/// Parse full beatmap geometry (circles, sliders with exact curves, timing, combo numbers, colors).
pub fn parse_osu_scene(osu_path: &Path, opts: &OsuSceneOptions) -> Result<ParsedOsuScene, String> {
    let raw_bytes = fs::read(osu_path).map_err(|e| format!("Failed to read .osu: {e}"))?;
    let text = String::from_utf8_lossy(&raw_bytes);

    let mut cs: f64 = 4.0;
    let mut od: f64 = 8.0;
    let mut ar: f64 = 9.0;
    let mut slider_mult: f64 = 1.4;
    let mut stack_leniency: f64 = 0.7;
    let mut combo_colors: Vec<[i64; 3]> = Vec::new();
    let mut timing_uninherited: Vec<(f64, f64)> = Vec::new();
    let mut timing_sv: Vec<(f64, f64)> = Vec::new();
    let mut raw_objects: Vec<RawSceneObject> = Vec::new();

    let flip_y = opts.is_hr ^ opts.mirror_y;
    let mirror_x = opts.mirror_x;

    let mut section = String::new();
    for raw_line in text.lines() {
        let s = raw_line.trim();
        if s.is_empty() || s.starts_with("//") {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            section = s.to_string();
            continue;
        }

        if section == "[General]" {
            if let Some(rest) = s.strip_prefix("StackLeniency:") {
                if let Ok(v) = rest.trim().parse::<f64>() {
                    stack_leniency = v;
                }
            }
        } else if section == "[Difficulty]" {
            if let Some(rest) = s.strip_prefix("CircleSize:") {
                if let Ok(v) = rest.trim().parse::<f64>() {
                    cs = v;
                }
            } else if let Some(rest) = s.strip_prefix("OverallDifficulty:") {
                if let Ok(v) = rest.trim().parse::<f64>() {
                    od = v;
                }
            } else if let Some(rest) = s.strip_prefix("ApproachRate:") {
                if let Ok(v) = rest.trim().parse::<f64>() {
                    ar = v;
                }
            } else if let Some(rest) = s.strip_prefix("SliderMultiplier:") {
                if let Ok(v) = rest.trim().parse::<f64>() {
                    slider_mult = v;
                }
            }
        } else if section == "[Colours]" {
            if s.to_ascii_lowercase().starts_with("combo") {
                if let Some((_, rhs)) = s.split_once(':') {
                    let mut vals: Vec<i64> = Vec::with_capacity(3);
                    for part in rhs.split(',').take(3) {
                        let t = part.trim();
                        if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
                            if let Ok(num) = t.parse::<i64>() {
                                vals.push(num);
                            }
                        }
                    }
                    if vals.len() == 3 {
                        combo_colors.push([vals[0], vals[1], vals[2]]);
                    }
                }
            }
        } else if section == "[TimingPoints]" {
            let p: Vec<&str> = s.split(',').collect();
            if p.len() >= 2 {
                if let (Ok(tt), Ok(bl)) = (p[0].trim().parse::<f64>(), p[1].trim().parse::<f64>()) {
                    let uninh = if p.len() >= 7 {
                        p[6].trim().parse::<i64>().map(|v| v == 1).unwrap_or(bl > 0.0)
                    } else {
                        bl > 0.0
                    };
                    if uninh && bl > 0.0 {
                        timing_uninherited.push((tt, bl));
                        timing_sv.push((tt, 1.0));
                    } else if bl < 0.0 {
                        let sv = (-100.0 / bl).clamp(0.1, 10.0);
                        timing_sv.push((tt, sv));
                    }
                }
            }
        } else if section == "[HitObjects]" {
            let p: Vec<&str> = s.split(',').collect();
            if p.len() < 5 {
                continue;
            }
            let (Ok(mut x), Ok(mut y), Ok(t), Ok(ot), Ok(hs)) = (
                p[0].trim().parse::<f64>(),
                p[1].trim().parse::<f64>(),
                p[2].trim().parse::<f64>(),
                p[3].trim().parse::<i64>(),
                p[4].trim().parse::<i64>(),
            ) else {
                continue;
            };

            if flip_y {
                y = 384.0 - y;
            }
            if mirror_x {
                x = 512.0 - x;
            }

            let is_slider = (ot & 2) != 0;
            let is_spinner = (ot & 8) != 0;
            let new_combo = (ot & 4) != 0;
            let color_skip = ((ot >> 4) & 7) as i32;

            let mut obj = RawSceneObject {
                t,
                end_t: t,
                x,
                y,
                end_x: x,
                end_y: y,
                kind: if is_spinner {
                    RawKind::Spinner
                } else if is_slider {
                    RawKind::Slider
                } else {
                    RawKind::Circle
                },
                new_combo,
                color_skip,
                hs,
                slides: 1,
                pixel_len: 100.0,
                curve: None,
            };

            if is_spinner && p.len() >= 6 {
                if let Ok(et) = p[5].trim().parse::<f64>() {
                    obj.end_t = t.max(et);
                }
            } else if is_slider && p.len() >= 8 {
                let parsed_slider = (|| -> Result<(i32, f64, Vec<[f64; 2]>), ()> {
                    let curve_parts: Vec<&str> = p[5].split('|').collect();
                    let ctype = curve_parts
                        .first()
                        .map(|s| s.trim().to_ascii_uppercase())
                        .unwrap_or_else(|| "B".to_string());
                    let mut ctrl: Vec<(f64, f64)> = vec![(x, y)];
                    for cp in curve_parts.iter().skip(1) {
                        if let Some((cx_s, cy_s)) = cp.split_once(':') {
                            let mut cx_v = cx_s.trim().parse::<f64>().map_err(|_| ())?;
                            let mut cy_v = cy_s.trim().parse::<f64>().map_err(|_| ())?;
                            if flip_y {
                                cy_v = 384.0 - cy_v;
                            }
                            if mirror_x {
                                cx_v = 512.0 - cx_v;
                            }
                            ctrl.push((cx_v, cy_v));
                        }
                    }
                    let slides = p[6].trim().parse::<i32>().map_err(|_| ())?.max(1);
                    let pix_len = p[7].trim().parse::<f64>().map_err(|_| ())?.max(1.0);
                    let curve = compute_slider_curve(&ctype, &ctrl, pix_len);
                    Ok((slides, pix_len, curve))
                })();

                match parsed_slider {
                    Ok((slides, pix_len, curve)) => {
                        obj.slides = slides;
                        obj.pixel_len = pix_len;
                        if slides % 2 == 1 {
                            if let Some(last) = curve.last() {
                                obj.end_x = last[0];
                                obj.end_y = last[1];
                            }
                        }
                        obj.curve = Some(curve);
                    }
                    Err(()) => {
                        obj.kind = RawKind::Circle;
                    }
                }
            }

            raw_objects.push(obj);
        }
    }

    if opts.is_hr {
        cs = (cs * 1.3).min(10.0);
        od = (od * 1.4).min(10.0);
        ar = (ar * 1.4).min(10.0);
    } else if opts.is_ez {
        cs = (cs * 0.5).max(0.0);
        od = (od * 0.5).max(0.0);
        ar = (ar * 0.5).max(0.0);
    }

    if let Some(v) = opts.da_cs {
        cs = v.clamp(0.0, 11.0);
    }
    if let Some(v) = opts.da_od {
        od = v.clamp(0.0, 11.0);
    }
    if let Some(v) = opts.da_ar {
        ar = v.clamp(0.0, 11.0);
    }

    let radius = (54.4 - 4.48 * cs).max(10.0);
    let preempt = if ar < 5.0 {
        1200.0 + 600.0 * (5.0 - ar) / 5.0
    } else {
        1200.0 - 750.0 * (ar - 5.0) / 5.0
    };
    let fade_in = if ar < 5.0 {
        800.0 + 400.0 * (5.0 - ar) / 5.0
    } else {
        800.0 - 500.0 * (ar - 5.0) / 5.0
    };

    timing_uninherited.sort_by(|a, b| a.0.total_cmp(&b.0));
    timing_sv.sort_by(|a, b| a.0.total_cmp(&b.0));
    raw_objects.sort_by(|a, b| a.t.total_cmp(&b.t));

    let beat_len_at = |tm: f64| -> f64 {
        let mut bl = timing_uninherited.first().map(|x| x.1).unwrap_or(333.33);
        for &(tt, v) in &timing_uninherited {
            if tt <= tm + 1.0 {
                bl = v;
            } else {
                break;
            }
        }
        bl
    };

    let sv_at = |tm: f64| -> f64 {
        let mut sv = 1.0;
        for &(tt, v) in &timing_sv {
            if tt <= tm + 1.0 {
                sv = v;
            } else {
                break;
            }
        }
        sv
    };

    for o in &mut raw_objects {
        if o.kind == RawKind::Slider {
            let bl = beat_len_at(o.t);
            let sv = sv_at(o.t);
            let dur_one = (o.pixel_len / (100.0 * slider_mult * sv).max(1.0)) * bl;
            o.end_t = o.t + dur_one * (o.slides as f64);
        }
    }

    apply_osu_stacking(&mut raw_objects, cs, ar, stack_leniency, opts.is_hr);

    let mut combo_num: i32 = 0;
    let mut combo_col: i32 = 0;
    let mut compact_objs: Vec<CompactSceneObject> = Vec::with_capacity(raw_objects.len());

    for (idx, o) in raw_objects.into_iter().enumerate() {
        if idx == 0 || o.new_combo || o.kind == RawKind::Spinner {
            combo_num = 1;
            if idx > 0 && o.kind != RawKind::Spinner {
                combo_col += 1 + o.color_skip;
            }
        } else {
            combo_num += 1;
        }

        let k = match o.kind {
            RawKind::Circle => 0,
            RawKind::Slider => 1,
            RawKind::Spinner => 2,
        };
        let (sl, pts) = if o.kind == RawKind::Slider {
            (Some(o.slides), o.curve)
        } else {
            (None, None)
        };

        compact_objs.push(CompactSceneObject {
            t: round1(o.t),
            e: round1(o.end_t),
            x: round1(o.x),
            y: round1(o.y),
            k,
            c: combo_num,
            col: combo_col,
            hs: o.hs,
            sl,
            pts,
        });
    }

    let w300 = 80.0 - 6.0 * od;
    let w100 = 140.0 - 8.0 * od;
    let w50 = 200.0 - 10.0 * od;
    let duration_ms = compact_objs
        .iter()
        .map(|o| o.e)
        .fold(0.0f64, f64::max)
        + 1500.0;

    Ok(ParsedOsuScene {
        cs: round2(cs),
        ar: round2(ar),
        od: round2(od),
        radius: round2(radius),
        preempt: round1(preempt),
        fade_in: round1(fade_in),
        w300: round1(w300),
        w100: round1(w100),
        w50: round1(w50),
        duration_ms: round1(duration_ms),
        combo_colors,
        objects: compact_objs,
    })
}

struct ScoreSceneRow {
    score_id: String,
    md5: String,
    mods: String,
    mods_raw: String,
    acc: f64,
    grade: String,
    nmiss: i64,
    replay_hash: String,
    bm_hash: String,
    bg_hash: String,
    audio_hash: String,
    title: String,
    artist: String,
    diff_name: String,
    star_rating: f64,
    ur: Option<f64>,
    error_events_json: String,
}

/// Build complete compact replay scene (beatmap objects + sliders + cursor frames + judgements + error events).
pub fn build_score_scene(
    conn: &Connection,
    files_dir: &Path,
    score_id: &str,
) -> Result<Option<Value>, String> {
    let row: Option<ScoreSceneRow> = conn
        .query_row(
            "SELECT s.score_id, s.md5, s.mods, s.mods_raw, s.acc, s.grade, s.nmiss, s.replay_hash,
                    COALESCE(NULLIF(b.hash, ''), s.bm_hash) AS bm_hash,
                    b.bg_hash, b.audio_hash, b.title, b.artist, b.diff_name, b.star_rating,
                    ra.ur, ra.error_events_json
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.md5
             LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
             WHERE s.score_id = ?",
            [score_id],
            |r| {
                Ok(ScoreSceneRow {
                    score_id: r.get::<_, String>(0)?,
                    md5: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    mods: r
                        .get::<_, Option<String>>(2)?
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "NM".to_string()),
                    mods_raw: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    acc: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    grade: r
                        .get::<_, Option<String>>(5)?
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "A".to_string()),
                    nmiss: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    replay_hash: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    bm_hash: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                    bg_hash: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                    audio_hash: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                    title: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                    artist: r.get::<_, Option<String>>(12)?.unwrap_or_default(),
                    diff_name: r.get::<_, Option<String>>(13)?.unwrap_or_default(),
                    star_rating: r.get::<_, Option<f64>>(14)?.unwrap_or(0.0),
                    ur: r.get::<_, Option<f64>>(15)?,
                    error_events_json: r
                        .get::<_, Option<String>>(16)?
                        .unwrap_or_else(|| "[]".to_string()),
                })
            },
        )
        .optional()
        .map_err(|e| format!("SQLite query failed: {e}"))?;

    let Some(row) = row else {
        return Ok(None);
    };

    if row.bm_hash.len() < 2 || row.replay_hash.len() < 2 {
        return Ok(None);
    }

    let osu_path = files_dir
        .join(&row.bm_hash[..1])
        .join(&row.bm_hash[..2])
        .join(&row.bm_hash);
    let osr_path = files_dir
        .join(&row.replay_hash[..1])
        .join(&row.replay_hash[..2])
        .join(&row.replay_hash);

    if !osu_path.exists() || !osr_path.exists() {
        return Ok(None);
    }

    let (is_hr, is_ez, clock_rate) = extract_mod_flags(&row.mods, &row.mods_raw);
    let mod_meta = parse_mods_metadata(&row.mods, &row.mods_raw);

    let bm_scene = parse_osu_scene(
        &osu_path,
        &OsuSceneOptions {
            is_hr,
            is_ez,
            da_ar: mod_meta.da_ar,
            da_cs: mod_meta.da_cs,
            da_od: mod_meta.da_od,
            mirror_x: mod_meta.mirror_x,
            mirror_y: mod_meta.mirror_y,
        },
    )?;

    let osr_bytes = fs::read(&osr_path).map_err(|e| format!("Failed to read .osr: {e}"))?;
    let (_, frames) = parse_osr_frames(&osr_bytes)?;

    let mut ft: Vec<f64> = Vec::with_capacity(frames.len());
    let mut fx: Vec<f64> = Vec::with_capacity(frames.len());
    let mut fy: Vec<f64> = Vec::with_capacity(frames.len());
    let mut fk: Vec<i64> = Vec::with_capacity(frames.len());
    for fr in &frames {
        ft.push(round1(fr.t));
        fx.push(round1(fr.x));
        fy.push(round1(fr.y));
        fk.push(fr.keys);
    }

    let radius = bm_scene.radius;
    let w300 = bm_scene.w300;
    let w100 = bm_scene.w100;
    let w50 = bm_scene.w50;

    let mut clicks: Vec<(f64, f64, f64)> = Vec::new();
    let mut prev_k1 = false;
    let mut prev_k2 = false;
    for fr in &frames {
        let k1 = (fr.keys & 5) != 0;
        let k2 = (fr.keys & 10) != 0;
        if (k1 && !prev_k1) || (k2 && !prev_k2) {
            clicks.push((fr.t, fr.x, fr.y));
        }
        prev_k1 = k1;
        prev_k2 = k2;
    }

    let n_c = clicks.len();
    let mut c_used = vec![false; n_c];
    let mut c_ptr: usize = 0;
    let mut judgements: Vec<Value> = Vec::with_capacity(bm_scene.objects.len());

    for o in &bm_scene.objects {
        if o.k == 2 {
            judgements.push(json!({
                "t": o.e,
                "j": 300,
                "err": Value::Null,
                "cb": 1,
            }));
            continue;
        }
        let ot = o.t;
        let ox = o.x;
        let oy = o.y;
        while c_ptr < n_c && clicks[c_ptr].0 < ot - w50 {
            c_ptr += 1;
        }
        let mut matched: Option<usize> = None;
        let mut j_idx = c_ptr;
        while j_idx < n_c && clicks[j_idx].0 <= ot + w50 {
            if !c_used[j_idx] && (clicks[j_idx].1 - ox).hypot(clicks[j_idx].2 - oy) <= radius {
                matched = Some(j_idx);
                break;
            }
            j_idx += 1;
        }

        if let Some(m_idx) = matched {
            c_used[m_idx] = true;
            let err_song = clicks[m_idx].0 - ot;
            let abs_err = err_song.abs();
            let val = if abs_err <= w300 {
                300
            } else if abs_err <= w100 {
                100
            } else {
                50
            };
            let slides = if o.k == 1 {
                o.sl.unwrap_or(1).max(1)
            } else {
                0
            };
            let end_t_val = if o.k == 1 { json!(o.e) } else { Value::Null };
            judgements.push(json!({
                "t": round1(clicks[m_idx].0),
                "j": val,
                "err": round1(err_song / clock_rate),
                "cb": 1 + slides,
                "end_t": end_t_val,
            }));
        } else {
            judgements.push(json!({
                "t": round1(ot),
                "j": 0,
                "err": Value::Null,
                "cb": 0,
            }));
        }
    }

    let errors: Value = serde_json::from_str(&row.error_events_json).unwrap_or_else(|_| json!([]));

    let has_audio = row.audio_hash.len() >= 2
        && files_dir
            .join(&row.audio_hash[..1])
            .join(&row.audio_hash[..2])
            .join(&row.audio_hash)
            .exists();
    let has_bg = row.bg_hash.len() >= 2;

    let meta = json!({
        "cs": bm_scene.cs,
        "ar": bm_scene.ar,
        "od": bm_scene.od,
        "radius": bm_scene.radius,
        "preempt": bm_scene.preempt,
        "fade_in": bm_scene.fade_in,
        "w300": bm_scene.w300,
        "w100": bm_scene.w100,
        "w50": bm_scene.w50,
        "duration_ms": bm_scene.duration_ms,
        "combo_colors": bm_scene.combo_colors,
    });

    Ok(Some(json!({
        "score": {
            "score_id": row.score_id,
            "md5": row.md5,
            "title": row.title,
            "artist": row.artist,
            "diff_name": row.diff_name,
            "mods": row.mods,
            "mods_raw": row.mods_raw,
            "mods_list": mod_meta.mods_list,
            "has_hd": mod_meta.has_hd,
            "has_fl": mod_meta.has_fl,
            "star_rating": round2(row.star_rating),
            "acc": round2(row.acc),
            "grade": row.grade,
            "nmiss": row.nmiss,
            "ur": row.ur,
            "clock_rate": clock_rate,
            "is_hr": is_hr,
            "has_audio": has_audio,
            "has_bg": has_bg,
        },
        "meta": meta,
        "objects": bm_scene.objects,
        "frames": {
            "t": ft,
            "x": fx,
            "y": fy,
            "k": fk,
        },
        "judgements": judgements,
        "errors": errors,
    })))
}
