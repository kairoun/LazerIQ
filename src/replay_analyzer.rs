use std::fs;
use std::io::Cursor;
use std::path::Path;

use chrono::Utc;
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::osu_geometry::{apply_osu_stacking, compute_slider_curve, StackableObject};
use crate::pp_mods::{py_round, round1, round2, round3};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OsrHeader {
    pub mode: u8,
    pub version: u32,
    pub bm_md5: String,
    pub player: String,
    pub n300: u16,
    pub n100: u16,
    pub n50: u16,
    pub nmiss: u16,
    pub combo: u16,
    pub mods_int: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayFrame {
    pub t: f64,
    pub x: f64,
    pub y: f64,
    pub keys: i64,
}

#[derive(Debug, Clone)]
pub struct AnalyzerHitObject {
    pub t: f64,
    pub end_t: f64,
    pub x: f64,
    pub y: f64,
    pub end_x: f64,
    pub end_y: f64,
    pub is_slider: bool,
    pub is_spinner: bool,
    pub pattern: &'static str,
    slides: i32,
    pix_len: Option<f64>,
}

impl StackableObject for AnalyzerHitObject {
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
        self.is_slider
    }
    fn is_spinner(&self) -> bool {
        self.is_spinner
    }
    fn apply_stack_shift(&mut self, dx: f64, dy: f64) {
        self.x += dx;
        self.y += dy;
        self.end_x += dx;
        self.end_y += dy;
    }
}

impl AnalyzerHitObject {
    pub fn simple(t: f64, x: f64, y: f64, is_slider: bool, pattern: &'static str) -> Self {
        Self {
            t,
            end_t: t,
            x,
            y,
            end_x: x,
            end_y: y,
            is_slider,
            is_spinner: false,
            pattern,
            slides: 1,
            pix_len: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedBeatmap {
    pub cs: f64,
    pub od: f64,
    pub ar: f64,
    pub radius: f64,
    pub stack_leniency: f64,
    pub objects: Vec<AnalyzerHitObject>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistogramBin {
    pub from: i64,
    pub to: i64,
    pub count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorEvent {
    pub time_ms: i64,
    pub timestamp: String,
    pub pattern: String,
    pub category: String,
    pub subtype: String,
    pub offset_ms: Option<f64>,
    pub dist_px: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayAnalysisResult {
    pub ok: bool,
    pub frames_count: usize,
    pub matched_hits: usize,
    pub ur: f64,
    pub ur_jumps: Option<f64>,
    pub ur_streams: Option<f64>,
    pub ur_bursts: Option<f64>,
    pub mean_offset_ms: f64,
    pub median_offset_ms: f64,
    pub std_offset_ms: f64,
    pub aim_misses: i64,
    pub tap_misses: i64,
    pub aim_ahead_misses: i64,
    pub aim_behind_misses: i64,
    pub undershoot_misses: i64,
    pub overshoot_misses: i64,
    pub overstream_misses: i64,
    pub understream_misses: i64,
    pub slider_breaks: i64,
    pub early_ur: Option<f64>,
    pub late_ur: Option<f64>,
    pub nerve_ur_ratio: Option<f64>,
    pub early_miss_rate: f64,
    pub late_miss_rate: f64,
    pub histogram: Vec<HistogramBin>,
    pub error_events: Vec<ErrorEvent>,
}

pub fn format_timestamp(ms: f64) -> String {
    let ms_i = (py_round(ms, 0) as i64).max(0);
    let m = ms_i / 60_000;
    let s = (ms_i % 60_000) / 1_000;
    let r = ms_i % 1_000;
    format!("{m:02}:{s:02}:{r:03}")
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8, String> {
    if *pos >= buf.len() {
        return Err("Unexpected EOF reading u8".to_string());
    }
    let v = buf[*pos];
    *pos += 1;
    Ok(v)
}

fn read_u16_le(buf: &[u8], pos: &mut usize) -> Result<u16, String> {
    if *pos + 2 > buf.len() {
        return Err("Unexpected EOF reading u16".to_string());
    }
    let v = u16::from_le_bytes([buf[*pos], buf[*pos + 1]]);
    *pos += 2;
    Ok(v)
}

fn read_u32_le(buf: &[u8], pos: &mut usize) -> Result<u32, String> {
    if *pos + 4 > buf.len() {
        return Err("Unexpected EOF reading u32".to_string());
    }
    let v = u32::from_le_bytes([buf[*pos], buf[*pos + 1], buf[*pos + 2], buf[*pos + 3]]);
    *pos += 4;
    Ok(v)
}

fn read_i64_le(buf: &[u8], pos: &mut usize) -> Result<i64, String> {
    if *pos + 8 > buf.len() {
        return Err("Unexpected EOF reading i64".to_string());
    }
    let v = i64::from_le_bytes([
        buf[*pos],
        buf[*pos + 1],
        buf[*pos + 2],
        buf[*pos + 3],
        buf[*pos + 4],
        buf[*pos + 5],
        buf[*pos + 6],
        buf[*pos + 7],
    ]);
    *pos += 8;
    Ok(v)
}

fn read_uleb128(buf: &[u8], pos: &mut usize) -> usize {
    let mut res: usize = 0;
    let mut shift: u32 = 0;
    while *pos < buf.len() {
        let b = buf[*pos];
        *pos += 1;
        if shift < usize::BITS {
            res |= ((b & 0x7F) as usize) << shift;
        }
        if (b & 0x80) == 0 {
            break;
        }
        shift = shift.saturating_add(7);
    }
    res
}

fn read_osu_string(buf: &[u8], pos: &mut usize) -> String {
    if *pos >= buf.len() {
        return String::new();
    }
    let flag = buf[*pos];
    *pos += 1;
    if flag == 0 {
        return String::new();
    }
    let length = read_uleb128(buf, pos);
    let end = (*pos).saturating_add(length).min(buf.len());
    let s = String::from_utf8_lossy(&buf[*pos..end]).into_owned();
    *pos = end;
    s
}

/// Parse an osu! `.osr` binary replay into header metadata + absolute-time `(t, x, y, keys)` frames.
pub fn parse_osr_frames(raw: &[u8]) -> Result<(OsrHeader, Vec<ReplayFrame>), String> {
    let mut pos = 0usize;
    let mode = read_u8(raw, &mut pos)?;
    let version = read_u32_le(raw, &mut pos)?;
    let bm_md5 = read_osu_string(raw, &mut pos);
    let player = read_osu_string(raw, &mut pos);
    let _rep_md5 = read_osu_string(raw, &mut pos);

    let n300 = read_u16_le(raw, &mut pos)?;
    let n100 = read_u16_le(raw, &mut pos)?;
    let n50 = read_u16_le(raw, &mut pos)?;
    let _geki = read_u16_le(raw, &mut pos)?;
    let _katu = read_u16_le(raw, &mut pos)?;
    let nmiss = read_u16_le(raw, &mut pos)?;

    let _score = read_u32_le(raw, &mut pos)?;
    let combo = read_u16_le(raw, &mut pos)?;
    let _perfect = read_u8(raw, &mut pos)?;
    let mods_int = read_u32_le(raw, &mut pos)?;
    let _lifebar = read_osu_string(raw, &mut pos);
    let _timestamp = read_i64_le(raw, &mut pos)?;
    let comp_len = read_u32_le(raw, &mut pos)? as usize;

    let end = pos.saturating_add(comp_len).min(raw.len());
    let comp_data = &raw[pos..end];

    let mut decomp_bytes = Vec::new();
    let mut cursor = Cursor::new(comp_data);
    lzma_rs::lzma_decompress(&mut cursor, &mut decomp_bytes)
        .map_err(|e| format!("LZMA decompress failed: {e}"))?;

    let decomp = String::from_utf8_lossy(&decomp_bytes);
    let mut frames = Vec::with_capacity(decomp.len() / 20);
    let mut cur_t = 0.0_f64;

    for token in decomp.split(',') {
        if token.is_empty() {
            continue;
        }
        let mut parts = token.split('|');
        let (Some(p0), Some(p1), Some(p2), Some(p3), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            continue;
        };
        let (Ok(dt), Ok(x), Ok(y), Ok(keys)) = (
            p0.parse::<f64>(),
            p1.parse::<f64>(),
            p2.parse::<f64>(),
            p3.parse::<i64>(),
        ) else {
            continue;
        };
        if (dt as i64) == -12345 {
            continue;
        }
        cur_t += dt;
        frames.push(ReplayFrame {
            t: cur_t,
            x,
            y,
            keys,
        });
    }

    let header = OsrHeader {
        mode,
        version,
        bm_md5,
        player,
        n300,
        n100,
        n50,
        nmiss,
        combo,
        mods_int,
    };
    Ok((header, frames))
}

/// Return `(is_hr, is_ez, clock_rate)`.
pub fn extract_mod_flags(mods_str: &str, mods_raw: &str) -> (bool, bool, f64) {
    let m = mods_str.to_uppercase();
    let mut is_hr = m.contains("HR");
    let mut is_ez = m.contains("EZ");
    let mut rate = if m.contains("DT") || m.contains("NC") {
        1.5
    } else if m.contains("HT") || m.contains("DC") {
        0.75
    } else {
        1.0
    };

    if !mods_raw.trim().is_empty() {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(mods_raw) {
            for item in arr {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let acr = obj
                    .get("acronym")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_uppercase();
                if acr == "HR" {
                    is_hr = true;
                } else if acr == "EZ" {
                    is_ez = true;
                }
                if let Some(settings) = obj.get("settings").and_then(Value::as_object) {
                    if let Some(sc) = settings.get("speed_change").and_then(Value::as_f64) {
                        if (0.4..=2.5).contains(&sc) {
                            rate = sc;
                        }
                    }
                }
            }
        }
    }

    (is_hr, is_ez, rate)
}

/// Parse circles/sliders from `.osu`, apply HR/EZ transforms, exact osu! stacking, and tag pattern contexts.
pub fn parse_osu_hitobjects(
    osu_path: &Path,
    is_hr: bool,
    is_ez: bool,
) -> Result<ParsedBeatmap, String> {
    let raw_bytes = fs::read(osu_path).map_err(|e| format!("Failed to read .osu: {e}"))?;
    let text = String::from_utf8_lossy(&raw_bytes);

    let mut cs = 4.0_f64;
    let mut od = 8.0_f64;
    let mut ar = 9.0_f64;
    let mut slider_mult = 1.4_f64;
    let mut stack_leniency = 0.7_f64;
    let mut timing_uninherited: Vec<(f64, f64)> = Vec::new();
    let mut timing_sv: Vec<(f64, f64)> = Vec::new();
    let mut objs: Vec<AnalyzerHitObject> = Vec::new();
    let mut section = String::new();

    for raw in text.lines() {
        let s = raw.trim().trim_start_matches('\u{feff}');
        if s.is_empty() || s.starts_with("//") {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            section = s.to_string();
            continue;
        }

        if section == "[General]" {
            if let Some(v) = s.strip_prefix("StackLeniency:") {
                if let Ok(parsed) = v.trim().parse::<f64>() {
                    stack_leniency = parsed;
                }
            }
        } else if section == "[Difficulty]" {
            if let Some(v) = s.strip_prefix("CircleSize:") {
                if let Ok(parsed) = v.trim().parse::<f64>() {
                    cs = parsed;
                }
            } else if let Some(v) = s.strip_prefix("OverallDifficulty:") {
                if let Ok(parsed) = v.trim().parse::<f64>() {
                    od = parsed;
                }
            } else if let Some(v) = s.strip_prefix("ApproachRate:") {
                if let Ok(parsed) = v.trim().parse::<f64>() {
                    ar = parsed;
                }
            } else if let Some(v) = s.strip_prefix("SliderMultiplier:") {
                if let Ok(parsed) = v.trim().parse::<f64>() {
                    slider_mult = parsed;
                }
            }
        } else if section == "[TimingPoints]" {
            let p: Vec<&str> = s.split(',').collect();
            if p.len() >= 2 {
                if let (Ok(tt), Ok(bl)) = (p[0].trim().parse::<f64>(), p[1].trim().parse::<f64>()) {
                    let uninh = if p.len() >= 7 {
                        p[6].trim().parse::<i32>().map(|v| v == 1).unwrap_or(bl > 0.0)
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
            let (Ok(x), Ok(mut y), Ok(t), Ok(ot)) = (
                p[0].trim().parse::<f64>(),
                p[1].trim().parse::<f64>(),
                p[2].trim().parse::<f64>(),
                p[3].trim().parse::<i32>(),
            ) else {
                continue;
            };
            let is_spinner = (ot & 8) != 0;
            let is_slider = (ot & 2) != 0;
            if is_hr {
                y = 384.0 - y;
            }

            let mut obj = AnalyzerHitObject {
                t,
                end_t: t,
                x,
                y,
                end_x: x,
                end_y: y,
                is_slider,
                is_spinner,
                pattern: "other",
                slides: 1,
                pix_len: None,
            };

            if is_spinner && p.len() >= 6 {
                if let Ok(et) = p[5].trim().parse::<f64>() {
                    obj.end_t = t.max(et);
                }
            } else if is_slider && p.len() >= 8 {
                if let (Ok(slides_raw), Ok(pix_raw)) =
                    (p[6].trim().parse::<i32>(), p[7].trim().parse::<f64>())
                {
                    let curve_parts: Vec<&str> = p[5].split('|').collect();
                    let ctype = curve_parts
                        .first()
                        .map(|c| c.trim().to_uppercase())
                        .unwrap_or_else(|| "B".to_string());
                    let mut ctrl: Vec<(f64, f64)> = vec![(x, y)];
                    let mut valid_ctrl = true;
                    for cp in curve_parts.iter().skip(1) {
                        if let Some((cx_s, cy_s)) = cp.split_once(':') {
                            if let (Ok(cx_v), Ok(mut cy_v)) =
                                (cx_s.trim().parse::<f64>(), cy_s.trim().parse::<f64>())
                            {
                                if is_hr {
                                    cy_v = 384.0 - cy_v;
                                }
                                ctrl.push((cx_v, cy_v));
                            } else {
                                valid_ctrl = false;
                                break;
                            }
                        }
                    }
                    if valid_ctrl {
                        let slides = slides_raw.max(1);
                        let pix_len = pix_raw.max(1.0);
                        obj.slides = slides;
                        obj.pix_len = Some(pix_len);
                        if slides % 2 == 1 {
                            let curve = compute_slider_curve(&ctype, &ctrl, pix_len);
                            if let Some(last) = curve.last() {
                                obj.end_x = last[0];
                                obj.end_y = last[1];
                            }
                        }
                    }
                }
            }

            objs.push(obj);
        }
    }

    if is_hr {
        cs = (cs * 1.3).min(10.0);
        od = (od * 1.4).min(10.0);
        ar = (ar * 1.4).min(10.0);
    } else if is_ez {
        cs = (cs * 0.5).max(0.0);
        od = (od * 0.5).max(0.0);
        ar = (ar * 0.5).max(0.0);
    }

    timing_uninherited.sort_by(|a, b| a.0.total_cmp(&b.0));
    timing_sv.sort_by(|a, b| a.0.total_cmp(&b.0));
    objs.sort_by(|a, b| a.t.total_cmp(&b.t));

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

    for o in &mut objs {
        if o.is_slider {
            if let Some(pix_len) = o.pix_len {
                let dur_one =
                    (pix_len / (100.0 * slider_mult * sv_at(o.t)).max(1.0)) * beat_len_at(o.t);
                o.end_t = o.t + dur_one * f64::from(o.slides);
            }
        }
    }

    let radius = (54.4 - 4.48 * cs).max(10.0);

    apply_osu_stacking(&mut objs, cs, ar, stack_leniency, is_hr);

    objs.retain(|o| !o.is_spinner);
    let n = objs.len();

    if n >= 2 {
        let mut run_start: Option<usize> = None;
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for i in 1..n {
            let dt = objs[i].t - objs[i - 1].t;
            if (20.0..=145.0).contains(&dt) {
                if run_start.is_none() {
                    run_start = Some(i - 1);
                }
            } else if let Some(rs) = run_start.take() {
                runs.push((rs, i - 1));
            }
        }
        if let Some(rs) = run_start {
            runs.push((rs, n - 1));
        }

        for (rs, re) in runs {
            let rlen = re - rs + 1;
            let pat = if rlen >= 8 {
                "stream"
            } else if rlen >= 3 {
                "burst"
            } else {
                "other"
            };
            if pat != "other" {
                for o in &mut objs[rs..=re] {
                    o.pattern = pat;
                }
            }
        }

        for i in 1..n {
            if objs[i].pattern != "other" {
                continue;
            }
            let dt = objs[i].t - objs[i - 1].t;
            let dist = (objs[i].x - objs[i - 1].x).hypot(objs[i].y - objs[i - 1].y);
            if (110.0..=420.0).contains(&dt) && dist >= 2.2 * radius {
                objs[i].pattern = "jump";
            }
        }
    }

    Ok(ParsedBeatmap {
        cs,
        od,
        ar,
        radius,
        stack_leniency,
        objects: objs,
    })
}

fn interp_linear(tq: f64, t_mono: &[f64], v_mono: &[f64]) -> f64 {
    let n = t_mono.len();
    if n == 0 {
        return 0.0;
    }
    if tq <= t_mono[0] {
        return v_mono[0];
    }
    if tq >= t_mono[n - 1] {
        return v_mono[n - 1];
    }
    // First index `hi` such that `t_mono[hi] > tq` (matches numpy.interp behavior on duplicate timestamps)
    let hi = t_mono.partition_point(|&t| t <= tq);
    if hi == 0 {
        return v_mono[0];
    }
    if hi >= n {
        return v_mono[n - 1];
    }
    let lo = hi - 1;
    let dt = t_mono[hi] - t_mono[lo];
    if dt <= 0.0 {
        return v_mono[lo];
    }
    let frac = (tq - t_mono[lo]) / dt;
    v_mono[lo] + frac * (v_mono[hi] - v_mono[lo])
}

fn pop_std(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    let n = vals.len() as f64;
    let mean = vals.iter().sum::<f64>() / n;
    let var = vals.iter().map(|&v| (v - mean).powi(2)).sum::<f64>() / n;
    var.sqrt()
}

fn median(vals: &[f64]) -> f64 {
    if vals.is_empty() {
        return 0.0;
    }
    let mut s = vals.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        0.5 * (s[n / 2 - 1] + s[n / 2])
    }
}

/// Core replay-to-beatmap matching & error classification engine (pure, testable).
pub fn analyze_replay_data(
    beatmap_data: &ParsedBeatmap,
    frames: &[ReplayFrame],
    clock_rate: f64,
    slider_breaks_reported: i64,
) -> Option<ReplayAnalysisResult> {
    let objs = &beatmap_data.objects;
    let n_obj = objs.len();
    if n_obj == 0 || frames.len() < 5 {
        return None;
    }

    let od = beatmap_data.od;
    let radius = beatmap_data.radius;
    let hit_radius = radius;

    let w50 = 200.0 - 10.0 * od;

    // Extract rising-edge click events on K1/M1 (bits 1|4=5) and K2/M2 (bits 2|8=10)
    let mut clicks_t: Vec<f64> = Vec::new();
    let mut clicks_x: Vec<f64> = Vec::new();
    let mut clicks_y: Vec<f64> = Vec::new();
    let mut prev_ch1 = false;
    let mut prev_ch2 = false;

    for (idx, f) in frames.iter().enumerate() {
        let ch1 = (f.keys & 5) != 0;
        let ch2 = (f.keys & 10) != 0;
        let rise1 = ch1 && (idx > 0 && !prev_ch1 || idx == 0 && false);
        let rise2 = ch2 && (idx > 0 && !prev_ch2 || idx == 0 && false);
        // Note: numpy `np.concatenate(([False], ~ch1[:-1]))` has False at index 0 ->
        // index 0 is never a rising edge unless `~ch1` was True; wait: at idx == 0, `[False]` -> False!
        if rise1 || rise2 {
            clicks_t.push(f.t);
            clicks_x.push(f.x);
            clicks_y.push(f.y);
        }
        prev_ch1 = ch1;
        prev_ch2 = ch2;
    }
    let mut click_used = vec![false; clicks_t.len()];

    // Stable sort frames by timestamp for cursor interpolation (matches `np.argsort(t_arr, kind="mergesort")`)
    let mut order: Vec<usize> = (0..frames.len()).collect();
    order.sort_by(|&a, &b| frames[a].t.total_cmp(&frames[b].t));
    let t_mono: Vec<f64> = order.iter().map(|&i| frames[i].t).collect();
    let x_mono: Vec<f64> = order.iter().map(|&i| frames[i].x).collect();
    let y_mono: Vec<f64> = order.iter().map(|&i| frames[i].y).collect();

    let cursor_at = |tq: f64| -> (f64, f64) {
        (
            interp_linear(tq, &t_mono, &x_mono),
            interp_linear(tq, &t_mono, &y_mono),
        )
    };

    let mut hit_errors_rt: Vec<f64> = Vec::new();
    let mut hit_errors_idx: Vec<usize> = Vec::new();
    let mut pat_jumps: Vec<f64> = Vec::new();
    let mut pat_streams: Vec<f64> = Vec::new();
    let mut pat_bursts: Vec<f64> = Vec::new();

    let mut aim_misses = 0i64;
    let mut tap_misses = 0i64;
    let mut aim_ahead = 0i64;
    let mut aim_behind = 0i64;
    let mut undershoot = 0i64;
    let mut overshoot = 0i64;
    let mut overstream = 0i64;
    let mut understream = 0i64;

    let mut miss_indices: Vec<usize> = Vec::new();
    let mut error_events: Vec<ErrorEvent> = Vec::new();

    let n_clicks = clicks_t.len();
    let mut click_owner: Vec<Option<usize>> = vec![None; n_clicks];
    let mut c_ptr = 0usize;

    // PASS 1: Match true hits first (exact osu! radius)
    for (i, obj) in objs.iter().enumerate() {
        let lo_t = obj.t - w50;
        let hi_t = obj.t + w50;
        while c_ptr < n_clicks && clicks_t[c_ptr] < lo_t {
            c_ptr += 1;
        }

        let mut matched_c: Option<usize> = None;
        let mut j = c_ptr;
        while j < n_clicks && clicks_t[j] <= hi_t {
            if !click_used[j] {
                let d = (clicks_x[j] - obj.x).hypot(clicks_y[j] - obj.y);
                if d <= hit_radius {
                    matched_c = Some(j);
                    break;
                }
            }
            j += 1;
        }

        if let Some(mc) = matched_c {
            click_used[mc] = true;
            click_owner[mc] = Some(i);
            let err_rt = (clicks_t[mc] - obj.t) / clock_rate;
            hit_errors_rt.push(err_rt);
            hit_errors_idx.push(i);
            match obj.pattern {
                "jump" => pat_jumps.push(err_rt),
                "stream" => pat_streams.push(err_rt),
                "burst" => pat_bursts.push(err_rt),
                _ => {}
            }
        } else {
            miss_indices.push(i);
        }
    }

    // PASS 2: Diagnose each missed object using ONLY remaining unused clicks
    let mut m_ptr = 0usize;
    for &i in &miss_indices {
        let obj = &objs[i];
        let lo_t = obj.t - w50;
        let hi_t = obj.t + w50;
        while m_ptr < n_clicks && clicks_t[m_ptr] < lo_t {
            m_ptr += 1;
        }

        let mut best_near_miss_c: Option<usize> = None;
        let mut best_near_miss_dist = 1e9_f64;
        let mut best_stolen_ahead_c: Option<usize> = None;
        let mut best_stolen_ahead_dt = 1e9_f64;
        let mut best_stolen_ahead_dist = 1e9_f64;
        let mut j = m_ptr;
        while j < n_clicks && clicks_t[j] <= hi_t {
            let d = (clicks_x[j] - obj.x).hypot(clicks_y[j] - obj.y);
            if !click_used[j] {
                if d < best_near_miss_dist {
                    best_near_miss_dist = d;
                    best_near_miss_c = Some(j);
                }
            } else if let Some(owner_i) = click_owner[j] {
                // Stream/burst aim-ahead cascade: click was timed for THIS note,
                // but cursor had already moved ahead onto a later note (owner_i > i).
                if owner_i > i && d <= radius * 2.5 {
                    let dt_self = (clicks_t[j] - obj.t).abs();
                    let dt_owner = (clicks_t[j] - objs[owner_i].t).abs();
                    if dt_self < dt_owner && dt_self < best_stolen_ahead_dt {
                        best_stolen_ahead_dt = dt_self;
                        best_stolen_ahead_dist = d;
                        best_stolen_ahead_c = Some(j);
                    }
                }
            }
            j += 1;
        }

        let (cx0, cy0) = cursor_at(obj.t);
        let dist_at_t = (cx0 - obj.x).hypot(cy0 - obj.y);

        if let Some(nmc) = best_near_miss_c.filter(|_| best_near_miss_dist <= radius * 4.5) {
            aim_misses += 1;
            click_used[nmc] = true;
            let ct = clicks_t[nmc];
            let cx_c = clicks_x[nmc];
            let cy_c = clicks_y[nmc];

            let (cx_pre, cy_pre) = cursor_at(ct - 35.0);
            let (cx_post, cy_post) = cursor_at(ct + 35.0);
            let d_pre = (cx_pre - obj.x).hypot(cy_pre - obj.y);
            let d_post = (cx_post - obj.x).hypot(cy_post - obj.y);

            let subtype = if d_pre <= hit_radius && d_pre < best_near_miss_dist - 6.0 {
                aim_ahead += 1;
                "aim_ahead"
            } else if d_post <= hit_radius && d_post < best_near_miss_dist - 6.0 {
                aim_behind += 1;
                "aim_behind"
            } else if i > 0 {
                let px = objs[i - 1].x;
                let py = objs[i - 1].y;
                let vx = obj.x - px;
                let vy = obj.y - py;
                let vlen = vx.hypot(vy);
                if vlen > 10.0 {
                    let proj = ((cx_c - px) * vx + (cy_c - py) * vy) / vlen;
                    if proj < vlen {
                        undershoot += 1;
                        "undershoot"
                    } else {
                        overshoot += 1;
                        "overshoot"
                    }
                } else {
                    undershoot += 1;
                    "undershoot"
                }
            } else {
                undershoot += 1;
                "undershoot"
            };

            error_events.push(ErrorEvent {
                time_ms: py_round(obj.t, 0) as i64,
                timestamp: format_timestamp(obj.t),
                pattern: obj.pattern.to_string(),
                category: "aim_miss".to_string(),
                subtype: subtype.to_string(),
                offset_ms: Some(round1((ct - obj.t) / clock_rate)),
                dist_px: round1(best_near_miss_dist),
            });
        } else if let Some(sc) = best_stolen_ahead_c {
            aim_misses += 1;
            aim_ahead += 1;
            let ct = clicks_t[sc];
            error_events.push(ErrorEvent {
                time_ms: py_round(obj.t, 0) as i64,
                timestamp: format_timestamp(obj.t),
                pattern: obj.pattern.to_string(),
                category: "aim_miss".to_string(),
                subtype: "aim_ahead".to_string(),
                offset_ms: Some(round1((ct - obj.t) / clock_rate)),
                dist_px: round1(best_stolen_ahead_dist),
            });
        } else {
            tap_misses += 1;
            let mut near_err: Option<f64> = None;
            let mut k = m_ptr.saturating_sub(4);
            let mut best_dt = 1e9_f64;
            while k < n_clicks && clicks_t[k] <= obj.t + 260.0 {
                if !click_used[k] && clicks_t[k] >= obj.t - 260.0 {
                    let d_k = (clicks_x[k] - obj.x).hypot(clicks_y[k] - obj.y);
                    if d_k <= radius * 2.5 {
                        let dt_k = clicks_t[k] - obj.t;
                        if dt_k.abs() < best_dt.abs() {
                            best_dt = dt_k;
                        }
                    }
                }
                k += 1;
            }

            let subtype = if best_dt.abs() <= 260.0 && dist_at_t <= radius * 1.4 {
                near_err = Some(best_dt / clock_rate);
                if best_dt < -w50 {
                    overstream += 1;
                    "overstream"
                } else if best_dt > w50 {
                    understream += 1;
                    "understream"
                } else {
                    "tap_timing"
                }
            } else if dist_at_t <= radius * 1.5 {
                "notelock_or_read"
            } else {
                "aim_and_tap"
            };

            error_events.push(ErrorEvent {
                time_ms: py_round(obj.t, 0) as i64,
                timestamp: format_timestamp(obj.t),
                pattern: obj.pattern.to_string(),
                category: "tap_miss".to_string(),
                subtype: subtype.to_string(),
                offset_ms: near_err.map(round1),
                dist_px: round1(dist_at_t),
            });
        }
    }

    if hit_errors_rt.len() < 10 {
        return None;
    }

    let std_ms = pop_std(&hit_errors_rt);
    let ur = round2(10.0 * std_ms);
    let mean_off = round2(hit_errors_rt.iter().sum::<f64>() / (hit_errors_rt.len() as f64));
    let med_off = round2(median(&hit_errors_rt));

    let pat_ur = |arr: &[f64]| -> Option<f64> {
        if arr.len() < 12 {
            None
        } else {
            Some(round2(10.0 * pop_std(arr)))
        }
    };

    let cut_early = ((n_obj as f64) * 0.70) as usize;
    let cut_late = ((n_obj as f64) * 0.80) as usize;

    let early_errs: Vec<f64> = hit_errors_rt
        .iter()
        .zip(hit_errors_idx.iter())
        .filter_map(|(&e, &idx)| if idx < cut_early { Some(e) } else { None })
        .collect();
    let late_errs: Vec<f64> = hit_errors_rt
        .iter()
        .zip(hit_errors_idx.iter())
        .filter_map(|(&e, &idx)| if idx >= cut_late { Some(e) } else { None })
        .collect();

    let early_ur = if early_errs.len() >= 15 {
        Some(round2(10.0 * pop_std(&early_errs)))
    } else {
        None
    };
    let late_ur = if late_errs.len() >= 12 {
        Some(round2(10.0 * pop_std(&late_errs)))
    } else {
        None
    };
    let nerve_ratio = match (early_ur, late_ur) {
        (Some(eu), Some(lu)) if eu > 5.0 && lu != 0.0 => Some(round3(lu / eu)),
        _ => None,
    };

    let early_misses = miss_indices.iter().filter(|&&idx| idx < cut_early).count();
    let late_misses = miss_indices.iter().filter(|&&idx| idx >= cut_late).count();
    let early_miss_rate = round3(100.0 * (early_misses as f64) / (cut_early.max(1) as f64));
    let late_miss_rate =
        round3(100.0 * (late_misses as f64) / (n_obj.saturating_sub(cut_late).max(1) as f64));

    // Hit-error histogram: 24 bins across [-60, +60] ms (5 ms each)
    let mut hist_counts = [0i64; 24];
    for &e in &hit_errors_rt {
        let clamped = e.clamp(-60.0, 60.0);
        let idx = (((clamped + 60.0) / 5.0).floor() as usize).min(23);
        hist_counts[idx] += 1;
    }
    let histogram: Vec<HistogramBin> = (0..24)
        .map(|k| {
            let from = -60 + (k as i64) * 5;
            HistogramBin {
                from,
                to: from + 5,
                count: hist_counts[k],
            }
        })
        .collect();

    error_events.truncate(80);

    Some(ReplayAnalysisResult {
        ok: true,
        frames_count: frames.len(),
        matched_hits: hit_errors_rt.len(),
        ur,
        ur_jumps: pat_ur(&pat_jumps),
        ur_streams: pat_ur(&pat_streams),
        ur_bursts: pat_ur(&pat_bursts),
        mean_offset_ms: mean_off,
        median_offset_ms: med_off,
        std_offset_ms: round2(std_ms),
        aim_misses,
        tap_misses,
        aim_ahead_misses: aim_ahead,
        aim_behind_misses: aim_behind,
        undershoot_misses: undershoot,
        overshoot_misses: overshoot,
        overstream_misses: overstream,
        understream_misses: understream,
        slider_breaks: slider_breaks_reported,
        early_ur,
        late_ur,
        nerve_ur_ratio: nerve_ratio,
        early_miss_rate,
        late_miss_rate,
        histogram,
        error_events,
    })
}

struct PendingReplayTask {
    score_id: String,
    bm_hash: String,
    replay_hash: String,
    mods: String,
    mods_raw: String,
    sb_reported: i64,
}

fn analyze_single_task(task: &PendingReplayTask, files_dir: &Path) -> Option<ReplayAnalysisResult> {
    if task.bm_hash.len() < 2 || task.replay_hash.len() < 2 {
        return None;
    }
    let osu_path = files_dir
        .join(&task.bm_hash[..1])
        .join(&task.bm_hash[..2])
        .join(&task.bm_hash);
    let osr_path = files_dir
        .join(&task.replay_hash[..1])
        .join(&task.replay_hash[..2])
        .join(&task.replay_hash);
    if !osu_path.exists() || !osr_path.exists() {
        return None;
    }

    let (is_hr, is_ez, clock_rate) = extract_mod_flags(&task.mods, &task.mods_raw);
    let raw_osr = fs::read(&osr_path).ok()?;
    let (_, frames) = parse_osr_frames(&raw_osr).ok()?;
    let bm_data = parse_osu_hitobjects(&osu_path, is_hr, is_ez).ok()?;
    analyze_replay_data(&bm_data, &frames, clock_rate, task.sb_reported)
}

/// Analyze all unanalyzed scores that have a `replay_hash` in parallel via `rayon` and persist into SQLite.
pub fn analyze_pending_replays(
    conn: &Connection,
    files_dir: &Path,
    limit: Option<usize>,
) -> rusqlite::Result<Value> {
    let mut sql = String::from(
        "SELECT s.score_id, COALESCE(NULLIF(b.hash, ''), s.bm_hash) AS bm_hash,
                s.replay_hash, s.mods, s.mods_raw, s.slider_breaks
         FROM scores s
         LEFT JOIN beatmaps b ON b.md5 = s.md5
         LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
         WHERE ra.score_id IS NULL
           AND s.replay_hash IS NOT NULL
           AND s.replay_hash != ''
         ORDER BY s.date_utc DESC",
    );
    if let Some(lim) = limit {
        sql.push_str(&format!(" LIMIT {lim}"));
    }

    let tasks: Vec<PendingReplayTask> = {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok(PendingReplayTask {
                score_id: r.get(0)?,
                bm_hash: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                replay_hash: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                mods: r.get::<_, Option<String>>(3)?.unwrap_or_else(|| "NM".to_string()),
                mods_raw: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                sb_reported: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        out
    };

    if tasks.is_empty() {
        return Ok(json!({ "pending": 0, "analyzed": 0, "failed": 0 }));
    }

    let results: Vec<(&str, Option<ReplayAnalysisResult>)> = if tasks.len() < 8 {
        tasks
            .iter()
            .map(|t| (t.score_id.as_str(), analyze_single_task(t, files_dir)))
            .collect()
    } else {
        tasks
            .par_iter()
            .map(|t| (t.score_id.as_str(), analyze_single_task(t, files_dir)))
            .collect()
    };

    let now_iso = Utc::now().to_rfc3339();
    let mut analyzed = 0usize;
    let mut failed = 0usize;

    let tx = conn.unchecked_transaction()?;
    {
        let mut ins = tx.prepare(
            "INSERT OR REPLACE INTO replay_analysis (
                score_id, analyzed_at, frames_count, matched_hits,
                ur, ur_jumps, ur_streams, ur_bursts,
                mean_offset_ms, median_offset_ms, std_offset_ms,
                aim_misses, tap_misses, aim_ahead_misses, aim_behind_misses,
                undershoot_misses, overshoot_misses, overstream_misses, understream_misses,
                slider_breaks, early_ur, late_ur, nerve_ur_ratio,
                early_miss_rate, late_miss_rate, histogram_json, error_events_json
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )?;
        for (score_id, res_opt) in &results {
            let Some(res) = res_opt else {
                failed += 1;
                continue;
            };
            let hist_json = serde_json::to_string(&res.histogram).unwrap_or_else(|_| "[]".to_string());
            let events_json =
                serde_json::to_string(&res.error_events).unwrap_or_else(|_| "[]".to_string());
            ins.execute(params![
                score_id,
                &now_iso,
                res.frames_count as i64,
                res.matched_hits as i64,
                res.ur,
                res.ur_jumps,
                res.ur_streams,
                res.ur_bursts,
                res.mean_offset_ms,
                res.median_offset_ms,
                res.std_offset_ms,
                res.aim_misses,
                res.tap_misses,
                res.aim_ahead_misses,
                res.aim_behind_misses,
                res.undershoot_misses,
                res.overshoot_misses,
                res.overstream_misses,
                res.understream_misses,
                res.slider_breaks,
                res.early_ur,
                res.late_ur,
                res.nerve_ur_ratio,
                res.early_miss_rate,
                res.late_miss_rate,
                hist_json,
                events_json,
            ])?;
            analyzed += 1;
        }
    }
    tx.commit()?;

    Ok(json!({
        "pending": tasks.len(),
        "analyzed": analyzed,
        "failed": failed,
    }))
}
