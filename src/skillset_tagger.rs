use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::i18n;
use crate::osu_geometry::compute_slider_curve;
use crate::settings;

pub const TAGGER_VERSION: &str = "8";
pub const CALIBRATION_SCHEMA_VERSION: u32 = 2;

pub const CANONICAL_SKILLSETS: &[&str] = &[
    "*streams/flow aim",
    "*streams/spaced streams",
    "*streams/stamina",
    "*streams/speed",
    "*streams/cutstreams",
    "*streams/bursts",
    "*jumps/cross-screen",
    "*jumps/sharp",
    "*jumps/wide & geometric",
    "*jumps/linear",
    "*jumps/stamina",
    "*skillset/alt",
    "*tech/slider tech",
    "*tech/finger control",
    "*tech/aim control",
    "*skillset/reading",
    "*precision/high cs",
    "*consistency/marathon",
];

fn is_objective_modifier(tag: &str) -> bool {
    matches!(tag, "*consistency/marathon" | "*precision/high cs")
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaggerFeatures {
    pub stream_ratio: f64,
    pub burst_ratio: f64,
    pub spaced_stream_ratio: f64,
    pub long_stream_norm: f64,
    pub cutstream_norm: f64,
    pub alt_ratio: f64,
    pub jump_ratio: f64,
    pub cross_jump_norm: f64,
    pub sharp_ratio: f64,
    pub slider_ratio: f64,
    pub bpm_norm: f64,
    #[serde(default)]
    pub ar_norm: f64,
    #[serde(default)]
    pub cs_norm: f64,
    #[serde(default)]
    pub length_norm: f64,
    #[serde(default)]
    pub sr_norm: f64,
    #[serde(default)]
    pub slider_tech_norm: f64,
    #[serde(default)]
    pub slider_jump_ratio: f64,
    #[serde(default)]
    pub rhythm_complexity: f64,
    #[serde(default)]
    pub reading_density: f64,
}

fn r4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn norm_ar(ar: f64) -> f64 {
    r4(((ar - 6.0) / 4.5).clamp(0.0, 1.0))
}

fn norm_cs(cs: f64) -> f64 {
    r4(((cs - 2.0) / 5.0).clamp(0.0, 1.0))
}

fn norm_length_sec(length_sec: f64) -> f64 {
    r4((length_sec / 360.0).clamp(0.0, 1.0))
}

fn norm_sr(sr: f64) -> f64 {
    r4(((sr - 2.0) / 7.0).clamp(0.0, 1.0))
}

impl TaggerFeatures {
    fn from_signals(sig: &OsuGeometrySignals, input: &TaggerMapInput) -> Self {
        let n = if sig.obj_count > 0 {
            sig.obj_count as f64
        } else if input.total_objects > 0 {
            input.total_objects as f64
        } else {
            1.0
        }
        .max(1.0);
        let jump_denom = (sig.jump_count as f64).max(1.0);
        let slider_denom = (sig.slider_count as f64).max(1.0);
        let curved_ratio = (sig.curved_sliders as f64 / slider_denom).clamp(0.0, 1.0);
        let repeat_ratio = (sig.repeat_sliders as f64 / slider_denom).clamp(0.0, 1.0);
        let sv_intensity = ((sig.sv_changes as f64 / 12.0).clamp(0.0, 1.0) * 0.55
            + (sig.fast_sv_sliders as f64 / slider_denom).clamp(0.0, 1.0) * 0.45)
            .clamp(0.0, 1.0);
        let slider_tech_norm = if sig.slider_count > 0 {
            (curved_ratio * 0.50 + repeat_ratio * 0.25 + sv_intensity * 0.25).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let rhythm_switch_ratio = (sig.rhythm_transitions as f64 / n).clamp(0.0, 1.0);
        let syncopation_ratio = (sig.syncopated_notes as f64 / n).clamp(0.0, 1.0);
        let rhythm_complexity = (sig.rhythm_entropy * 0.55
            + (rhythm_switch_ratio * 2.0).clamp(0.0, 1.0) * 0.25
            + (syncopation_ratio * 3.0).clamp(0.0, 1.0) * 0.20)
            .clamp(0.0, 1.0);
        let overlap_ratio = (sig.overlap_count as f64 / n).clamp(0.0, 1.0);
        let reading_density = ((overlap_ratio * 3.0).clamp(0.0, 1.0) * 0.60
            + ((sig.concurrent_density - 3.0).max(0.0) / 7.0).clamp(0.0, 1.0) * 0.40)
            .clamp(0.0, 1.0);
        let eff_bpm = if sig.effective_stream_bpm > 40.0 && sig.stream_notes >= 40 {
            sig.effective_stream_bpm
        } else {
            input.bpm
        };

        Self {
            stream_ratio: r4((sig.stream_notes as f64 / n).clamp(0.0, 1.0)),
            burst_ratio: r4((sig.burst_notes as f64 / n).clamp(0.0, 1.0)),
            spaced_stream_ratio: r4((sig.spaced_stream_notes as f64 / n).clamp(0.0, 1.0)),
            long_stream_norm: r4((sig.long_streams as f64 / 5.0).clamp(0.0, 1.0)),
            cutstream_norm: r4((sig.cutstream_hits as f64 / 25.0).clamp(0.0, 1.0)),
            alt_ratio: r4((sig.alt_steps as f64 / n).clamp(0.0, 1.0)),
            jump_ratio: r4((sig.jump_count as f64 / n).clamp(0.0, 1.0)),
            cross_jump_norm: r4((sig.cross_screen_jumps as f64 / 35.0).clamp(0.0, 1.0)),
            sharp_ratio: r4((sig.sharp_angles as f64 / jump_denom).clamp(0.0, 1.0)),
            slider_ratio: r4((sig.slider_count as f64 / n).clamp(0.0, 1.0)),
            bpm_norm: r4(((eff_bpm - 120.0) / 140.0).clamp(0.0, 1.0)),
            ar_norm: norm_ar(input.ar),
            cs_norm: norm_cs(input.cs),
            length_norm: norm_length_sec(input.length_ms / 1000.0),
            sr_norm: norm_sr(input.sr),
            slider_tech_norm: r4(slider_tech_norm),
            slider_jump_ratio: r4((sig.slider_jumps as f64 / n).clamp(0.0, 1.0)),
            rhythm_complexity: r4(rhythm_complexity),
            reading_density: r4(reading_density),
        }
    }

    fn weighted_dist_sq(&self, other: &Self) -> f64 {
        let terms = [
            (self.stream_ratio - other.stream_ratio, 2.2),
            (self.burst_ratio - other.burst_ratio, 1.3),
            (self.spaced_stream_ratio - other.spaced_stream_ratio, 1.4),
            (self.long_stream_norm - other.long_stream_norm, 0.8),
            (self.cutstream_norm - other.cutstream_norm, 0.8),
            (self.alt_ratio - other.alt_ratio, 2.2),
            (self.jump_ratio - other.jump_ratio, 2.0),
            (self.cross_jump_norm - other.cross_jump_norm, 0.9),
            (self.sharp_ratio - other.sharp_ratio, 1.1),
            (self.slider_ratio - other.slider_ratio, 1.6),
            (self.bpm_norm - other.bpm_norm, 1.1),
            (self.ar_norm - other.ar_norm, 1.0),
            (self.cs_norm - other.cs_norm, 1.0),
            (self.length_norm - other.length_norm, 0.9),
            (self.sr_norm - other.sr_norm, 0.7),
            (self.slider_tech_norm - other.slider_tech_norm, 1.4),
            (self.slider_jump_ratio - other.slider_jump_ratio, 1.2),
            (self.rhythm_complexity - other.rhythm_complexity, 1.4),
            (self.reading_density - other.reading_density, 1.0),
        ];
        let w_sum: f64 = terms.iter().map(|(_, w)| *w).sum();
        let num: f64 = terms.iter().map(|(d, w)| d * d * w).sum();
        num / w_sum
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CalibrationCorrection {
    pub md5: String,
    pub online_id: i64,
    pub set_online_id: i64,
    pub artist: String,
    pub title: String,
    pub diff_name: String,
    pub creator: String,
    pub star_rating: f64,
    pub bpm: f64,
    pub ar: f64,
    pub cs: f64,
    pub length_sec: i64,
    pub total_objects: i64,
    pub previous_tags: Vec<String>,
    pub user_tags: Vec<String>,
    pub features: TaggerFeatures,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaggerCalibration {
    pub schema_version: u32,
    pub tagger_version: String,
    pub updated_at: String,
    pub corrections: Vec<CalibrationCorrection>,
}

impl Default for TaggerCalibration {
    fn default() -> Self {
        Self {
            schema_version: CALIBRATION_SCHEMA_VERSION,
            tagger_version: TAGGER_VERSION.to_string(),
            updated_at: String::new(),
            corrections: Vec::new(),
        }
    }
}

pub fn default_calibration_path() -> PathBuf {
    settings::resolve_data_dir().join("tagger_calibration.json")
}

pub fn load_calibration(path: &Path) -> TaggerCalibration {
    if !path.is_file() {
        return TaggerCalibration::default();
    }
    let mut cal = fs::read_to_string(path)
        .ok()
        .and_then(|txt| serde_json::from_str::<TaggerCalibration>(&txt).ok())
        .unwrap_or_default();
    if cal.schema_version < CALIBRATION_SCHEMA_VERSION {
        // Backfill metadata-derived v2 feature fields from persisted correction metadata
        // so legacy v1 calibration files remain usable without losing user edits.
        for corr in &mut cal.corrections {
            if corr.features.ar_norm == 0.0 && corr.ar > 0.0 {
                corr.features.ar_norm = norm_ar(corr.ar);
            }
            if corr.features.cs_norm == 0.0 && corr.cs > 0.0 {
                corr.features.cs_norm = norm_cs(corr.cs);
            }
            if corr.features.length_norm == 0.0 && corr.length_sec > 0 {
                corr.features.length_norm = norm_length_sec(corr.length_sec as f64);
            }
            if corr.features.sr_norm == 0.0 && corr.star_rating > 0.0 {
                corr.features.sr_norm = norm_sr(corr.star_rating);
            }
        }
    }
    cal
}

pub fn save_calibration(path: &Path, cal: &TaggerCalibration) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let serialized = serde_json::to_string_pretty(cal).map_err(std::io::Error::other)?;
    fs::write(&tmp, serialized)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn is_canonical_skillset(tag: &str) -> bool {
    CANONICAL_SKILLSETS.contains(&tag)
}

#[derive(Debug, Clone)]
pub struct TaggerMapInput {
    pub md5: String,
    pub bm_hash: String,
    pub sr: f64,
    pub bpm: f64,
    pub ar: f64,
    pub cs: f64,
    pub length_ms: f64,
    pub total_objects: i64,
    pub user_tags_json: String,
}

pub fn needs_retag(conn: &Connection) -> bool {
    let cur: Option<String> = conn
        .query_row(
            "SELECT value FROM app_meta WHERE key = 'tagger_version'",
            [],
            |r| r.get(0),
        )
        .ok();
    cur.as_deref() != Some(TAGGER_VERSION)
}

fn map_community_user_tags(
    user_tags_json: &str,
    bpm: f64,
    dur_min: f64,
) -> Vec<&'static str> {
    let mut tags: Vec<&'static str> = Vec::new();
    let trimmed = user_tags_json.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return tags;
    }
    let Ok(raw_tags) = serde_json::from_str::<Vec<String>>(trimmed) else {
        return tags;
    };

    let mut push_unique = |t: &'static str| {
        if !tags.contains(&t) {
            tags.push(t);
        }
    };

    let mut has_generic_streams = false;
    let mut has_specific_streams = false;
    let mut has_generic_jumps = false;
    let mut has_specific_jumps = false;

    for raw in raw_tags {
        let t = raw.trim().to_lowercase();
        match t.as_str() {
            "streams/flow aim" => {
                push_unique("*streams/flow aim");
                has_specific_streams = true;
            }
            "streams/spaced streams" => {
                push_unique("*streams/spaced streams");
                has_specific_streams = true;
            }
            "streams/stamina" => {
                push_unique("*streams/stamina");
                has_specific_streams = true;
            }
            "streams/speed" => {
                push_unique("*streams/speed");
                has_specific_streams = true;
            }
            "streams/cutstreams" => {
                push_unique("*streams/cutstreams");
                has_specific_streams = true;
            }
            "streams/bursts" => {
                push_unique("*streams/bursts");
                has_specific_streams = true;
            }
            "skillset/streams" => {
                has_generic_streams = true;
            }
            "jumps/cross-screen" => {
                push_unique("*jumps/cross-screen");
                has_specific_jumps = true;
            }
            "jumps/sharp" | "jumps/sharp angles" => {
                push_unique("*jumps/sharp");
                has_specific_jumps = true;
            }
            "jumps/wide" | "jumps/geometric" | "jumps/wide & geometric" => {
                push_unique("*jumps/wide & geometric");
                has_specific_jumps = true;
            }
            "jumps/linear" => {
                push_unique("*jumps/linear");
                has_specific_jumps = true;
            }
            "jumps/stamina" => {
                push_unique("*jumps/stamina");
                has_specific_jumps = true;
            }
            "skillset/jumps" | "jumps/aim" => {
                has_generic_jumps = true;
            }
            "tech/slider tech" | "tech/slidertech" => {
                push_unique("*tech/slider tech");
            }
            "tech/finger control" => {
                push_unique("*tech/finger control");
            }
            "tech/aim control" => {
                push_unique("*tech/aim control");
            }
            "skillset/alt" => {
                push_unique("*skillset/alt");
            }
            "skillset/reading"
            | "reading/low ar"
            | "reading/overlaps"
            | "reading/visually dense" => {
                push_unique("*skillset/reading");
            }
            "skillset/precision" => {
                push_unique("*precision/high cs");
            }
            "consistency/marathon" => {
                push_unique("*consistency/marathon");
            }
            _ => {}
        }
    }

    if has_generic_streams && !has_specific_streams {
        push_unique("*streams/flow aim");
        if bpm >= 200.0 {
            push_unique("*streams/speed");
        } else if dur_min >= 3.0 {
            push_unique("*streams/stamina");
        }
    }
    if has_generic_jumps && !has_specific_jumps {
        push_unique("*jumps/wide & geometric");
    }

    // Return all mapped unique community tags; dominance ordering happens in classify_with_signals.
    tags
}

#[derive(Default)]
struct OsuGeometrySignals {
    stream_notes: usize,
    burst_notes: usize,
    short_bursts: usize,
    long_streams: usize,
    spaced_stream_notes: usize,
    cutstream_hits: usize,
    effective_stream_bpm: f64,
    alt_steps: usize,
    jump_count: usize,
    cross_screen_jumps: usize,
    sharp_angles: usize,
    wide_jumps: usize,
    linear_jumps: usize,
    awkward_angles: usize,
    slider_count: usize,
    curved_sliders: usize,
    repeat_sliders: usize,
    short_sliders: usize,
    fast_sv_sliders: usize,
    sv_changes: usize,
    slider_jumps: usize,
    rhythm_transitions: usize,
    syncopated_notes: usize,
    rhythm_entropy: f64,
    overlap_count: usize,
    concurrent_density: f64,
    obj_count: usize,
}

#[derive(Clone, Copy)]
struct ParsedTimingPt {
    time: f64,
    beat_len: f64,
    uninherited: bool,
}

#[derive(Clone, Copy)]
struct ParsedHitObject {
    t: f64,
    end_t: f64,
    x: f64,
    y: f64,
    end_x: f64,
    end_y: f64,
    exit_vec: Option<(f64, f64)>,
    is_slider: bool,
    slides: i32,
    pixel_len: f64,
    is_curved: bool,
}

fn parse_slider_geometry(
    x: f64,
    y: f64,
    curve_field: &str,
    slides: i32,
    pixel_len: f64,
) -> ((f64, f64), Option<(f64, f64)>, bool) {
    let mut curve_parts = curve_field.split('|');
    let ctype = curve_parts
        .next()
        .map(|s| s.trim().to_ascii_uppercase())
        .unwrap_or_else(|| "B".to_string());

    let mut ctrl: Vec<(f64, f64)> = Vec::with_capacity(6);
    ctrl.push((x, y));
    for cp in curve_parts {
        if let Some((cx_s, cy_s)) = cp.split_once(':') {
            if let (Ok(cx), Ok(cy)) = (cx_s.trim().parse::<f64>(), cy_s.trim().parse::<f64>()) {
                ctrl.push((cx, cy));
            }
        }
    }
    if ctrl.len() < 2 || pixel_len <= 0.0 {
        return ((x, y), None, false);
    }

    // Fast path: 2-point straight slider (no heap allocation for curve sampling).
    if ctrl.len() == 2 {
        let dx = ctrl[1].0 - x;
        let dy = ctrl[1].1 - y;
        let seg = dx.hypot(dy);
        if seg < 1e-5 {
            return ((x, y), None, false);
        }
        let frac = (pixel_len / seg).min(1.0);
        let tail = (x + dx * frac, y + dy * frac);
        let end = if slides % 2 == 0 { (x, y) } else { tail };
        let exit = if pixel_len > 15.0 {
            if slides % 2 == 0 {
                Some((-dx, -dy))
            } else {
                Some((dx, dy))
            }
        } else {
            None
        };
        return (end, exit, false);
    }

    // Inspect control points for red anchors (duplicate adjacent control points) and sharp kinks.
    let mut has_red_anchor = false;
    let mut has_sharp_ctrl_turn = false;
    let mut prev_seg_vec: Option<(f64, f64)> = None;
    for w in ctrl.windows(2) {
        let dx = w[1].0 - w[0].0;
        let dy = w[1].1 - w[0].1;
        let len = dx.hypot(dy);
        if len < 1e-3 {
            has_red_anchor = true;
            continue;
        }
        if let Some((pvx, pvy)) = prev_seg_vec {
            let plen = pvx.hypot(pvy);
            if plen > 8.0 && len > 8.0 {
                let cos_a = ((dx * pvx + dy * pvy) / (len * plen)).clamp(-1.0, 1.0);
                if cos_a < 0.25 {
                    has_sharp_ctrl_turn = true;
                }
            }
        }
        prev_seg_vec = Some((dx, dy));
    }

    // Fast path for multi-segment linear sliders (`L`).
    if ctype == "L" {
        let mut acc = 0.0;
        let mut tail = ctrl[0];
        let mut last_vec = (ctrl[1].0 - x, ctrl[1].1 - y);
        for w in ctrl.windows(2) {
            let dx = w[1].0 - w[0].0;
            let dy = w[1].1 - w[0].1;
            let seg = dx.hypot(dy);
            if seg < 1e-5 {
                continue;
            }
            last_vec = (dx, dy);
            if acc + seg >= pixel_len {
                let rem = pixel_len - acc;
                let frac = (rem / seg).clamp(0.0, 1.0);
                tail = (w[0].0 + dx * frac, w[0].1 + dy * frac);
                break;
            }
            acc += seg;
            tail = w[1];
        }
        let chord = (tail.0 - x).hypot(tail.1 - y);
        let is_curved = has_sharp_ctrl_turn || (pixel_len > 30.0 && chord / pixel_len < 0.82);
        let end = if slides % 2 == 0 { (x, y) } else { tail };
        let exit = if pixel_len > 15.0 {
            if slides % 2 == 0 {
                Some((x - ctrl[1].0, y - ctrl[1].1))
            } else {
                Some(last_vec)
            }
        } else {
            None
        };
        return (end, exit, is_curved);
    }

    // Bezier / Perfect / Catmull sliders with >= 3 control points: use exact osu_geometry curve.
    let curve = compute_slider_curve(&ctype, &ctrl, pixel_len);
    let tail = curve.last().map(|p| (p[0], p[1])).unwrap_or((x, y));
    let chord = (tail.0 - x).hypot(tail.1 - y);
    let is_curved = has_red_anchor
        || has_sharp_ctrl_turn
        || ctrl.len() >= 5
        || (pixel_len > 30.0 && chord / pixel_len < 0.80);

    let end = if slides % 2 == 0 { (x, y) } else { tail };
    let exit = if pixel_len > 15.0 && curve.len() >= 2 {
        if slides % 2 == 0 {
            Some((curve[0][0] - curve[1][0], curve[0][1] - curve[1][1]))
        } else {
            let n = curve.len();
            Some((
                curve[n - 1][0] - curve[n - 2][0],
                curve[n - 1][1] - curve[n - 2][1],
            ))
        }
    } else {
        None
    };

    (end, exit, is_curved)
}

fn ar_preempt_ms(ar: f64) -> f64 {
    let ar = ar.clamp(0.0, 11.0);
    if ar < 5.0 {
        1200.0 + 600.0 * (5.0 - ar) / 5.0
    } else {
        1200.0 - 750.0 * (ar - 5.0) / 5.0
    }
}

fn scan_osu_geometry(osu_path: &Path, input: &TaggerMapInput) -> Option<OsuGeometrySignals> {
    let bytes = fs::read(osu_path).ok()?;
    let text = String::from_utf8_lossy(&bytes);

    let mut section = "";
    let mut slider_mult = 1.4_f64;
    let mut timing_pts: Vec<ParsedTimingPt> = Vec::new();
    let mut objs: Vec<ParsedHitObject> = Vec::new();

    for raw in text.lines() {
        let s = raw.trim().trim_start_matches('\u{feff}');
        if s.is_empty() || s.starts_with("//") {
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            section = s;
            continue;
        }

        match section {
            "[Difficulty]" => {
                if let Some((k, v)) = s.split_once(':') {
                    if k.trim().eq_ignore_ascii_case("SliderMultiplier") {
                        if let Ok(parsed) = v.trim().parse::<f64>() {
                            if (0.1..=20.0).contains(&parsed) {
                                slider_mult = parsed;
                            }
                        }
                    }
                }
            }
            "[TimingPoints]" => {
                let mut parts = s.split(',');
                let (Some(p0), Some(p1)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let (Ok(time), Ok(beat_len)) = (p0.trim().parse::<f64>(), p1.trim().parse::<f64>())
                else {
                    continue;
                };
                // 7th field (index 6) is uninherited flag (1 = red BPM line, 0 = green SV line)
                let uninherited_field = parts.nth(4).and_then(|v| v.trim().parse::<i32>().ok());
                let uninherited = match uninherited_field {
                    Some(u) => u != 0 && beat_len > 0.0,
                    None => beat_len > 0.0,
                };
                timing_pts.push(ParsedTimingPt {
                    time,
                    beat_len,
                    uninherited,
                });
            }
            "[HitObjects]" => {
                let mut parts = s.split(',');
                let Some(p0) = parts.next() else { continue };
                let Some(p1) = parts.next() else { continue };
                let Some(p2) = parts.next() else { continue };
                let Some(p3) = parts.next() else { continue };

                let Ok(ot) = p3.trim().parse::<i32>() else {
                    continue;
                };
                if (ot & 8) != 0 {
                    // Spinner
                    continue;
                }
                let (Ok(x), Ok(y), Ok(t)) = (
                    p0.trim().parse::<f64>(),
                    p1.trim().parse::<f64>(),
                    p2.trim().parse::<f64>(),
                ) else {
                    continue;
                };
                let is_slider = (ot & 2) != 0;
                let mut end_x = x;
                let mut end_y = y;
                let mut exit_vec = None;
                let mut slides = 1i32;
                let mut pixel_len = 0.0_f64;
                let mut is_curved = false;

                if is_slider {
                    let _hit_sound = parts.next();
                    let curve_field = parts.next().unwrap_or("");
                    slides = parts
                        .next()
                        .and_then(|v| v.trim().parse::<i32>().ok())
                        .unwrap_or(1)
                        .max(1);
                    pixel_len = parts
                        .next()
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .unwrap_or(0.0)
                        .max(0.0);
                    let ((ex, ey), ev, curved) =
                        parse_slider_geometry(x, y, curve_field, slides, pixel_len);
                    end_x = ex;
                    end_y = ey;
                    exit_vec = ev;
                    is_curved = curved;
                }

                objs.push(ParsedHitObject {
                    t,
                    end_t: t,
                    x,
                    y,
                    end_x,
                    end_y,
                    exit_vec,
                    is_slider,
                    slides,
                    pixel_len,
                    is_curved,
                });
            }
            _ => {}
        }
    }

    let mut sig = OsuGeometrySignals {
        obj_count: objs.len(),
        ..Default::default()
    };
    if objs.is_empty() {
        return Some(sig);
    }

    let default_bl = if input.bpm > 10.0 {
        60_000.0 / input.bpm
    } else {
        333.33
    };
    let mut red_lines: Vec<(f64, f64)> = Vec::new();
    let mut sv_lines: Vec<(f64, f64)> = Vec::new();
    for tp in &timing_pts {
        if tp.uninherited && tp.beat_len > 10.0 && tp.beat_len < 6000.0 {
            red_lines.push((tp.time, tp.beat_len));
        } else if !tp.uninherited && tp.beat_len < 0.0 {
            let sv = (-100.0 / tp.beat_len).clamp(0.1, 10.0);
            sv_lines.push((tp.time, sv));
        }
    }
    if red_lines.is_empty() {
        red_lines.push((0.0, default_bl));
    }

    let mut last_sv = 1.0_f64;
    for &(_, sv) in &sv_lines {
        if (sv - last_sv).abs() / last_sv.max(0.2) >= 0.20 {
            sig.sv_changes += 1;
        }
        last_sv = sv;
    }

    // Resolve slider durations & slider metadata in a first linear pass with timing pointers.
    let mut red_idx = 0usize;
    let mut sv_idx = 0usize;
    for obj in &mut objs {
        while red_idx + 1 < red_lines.len() && red_lines[red_idx + 1].0 <= obj.t + 2.0 {
            red_idx += 1;
        }
        while sv_idx + 1 < sv_lines.len() && sv_lines[sv_idx + 1].0 <= obj.t + 2.0 {
            sv_idx += 1;
        }
        let beat_len = red_lines[red_idx].1;
        let cur_sv = if !sv_lines.is_empty() && sv_lines[sv_idx].0 <= obj.t + 2.0 {
            sv_lines[sv_idx].1
        } else {
            1.0
        };
        if obj.is_slider {
            sig.slider_count += 1;
            if obj.is_curved {
                sig.curved_sliders += 1;
            }
            if obj.slides > 1 {
                sig.repeat_sliders += 1;
            }
            let eff_sv = slider_mult * cur_sv;
            if eff_sv >= 2.2 {
                sig.fast_sv_sliders += 1;
            }
            let single_slide_beats = obj.pixel_len / (100.0 * eff_sv).max(1.0);
            if single_slide_beats <= 0.55 {
                sig.short_sliders += 1;
            }
            let duration_ms = (single_slide_beats * beat_len * (obj.slides as f64)).clamp(0.0, 30_000.0);
            obj.end_t = obj.t + duration_ms;
        }
    }

    if objs.len() < 2 {
        return Some(sig);
    }

    let cs = if input.cs > 0.0 { input.cs } else { 4.0 };
    let radius = (54.4 - 4.48 * cs).max(12.0);
    let preempt = ar_preempt_ms(if input.ar > 0.0 { input.ar } else { 9.0 });

    // Reading / visual density pass (O(n) sliding window over preempt_ms).
    let mut win_start = 0usize;
    let mut visible_sum = 0usize;
    for i in 0..objs.len() {
        let cur = objs[i];
        while win_start < i && cur.t - objs[win_start].t > preempt {
            win_start += 1;
        }
        visible_sum += i - win_start;
        let check_from = win_start.max(i.saturating_sub(16));
        for prev in &objs[check_from..i] {
            let dt_vis = cur.t - prev.t;
            if dt_vis >= 200.0 {
                let d_head = (cur.x - prev.x).hypot(cur.y - prev.y);
                let d_tail = if prev.is_slider {
                    (cur.x - prev.end_x).hypot(cur.y - prev.end_y)
                } else {
                    d_head
                };
                if d_head.min(d_tail) <= 1.5 * radius {
                    sig.overlap_count += 1;
                    break;
                }
            }
        }
    }
    sig.concurrent_density = visible_sum as f64 / (objs.len() as f64);

    // Main pattern + rhythm pass.
    let mut run_len = 0usize;
    let mut run_spaced = 0usize;
    let mut run_jump_like = 0usize;
    let mut run_jumps = 0usize;
    let mut run_cross = 0usize;
    let mut run_sharp = 0usize;
    let mut run_wide = 0usize;
    let mut run_flow = 0usize;
    let mut run_dist_sum = 0.0_f64;
    let mut run_dt_sum = 0.0_f64;
    let mut stream_bpm_weighted_sum = 0.0_f64;
    let mut stream_bpm_weight = 0.0_f64;
    let mut prev_vec: Option<(f64, f64)> = None;

    let mut snap_counts = [0usize; 6];
    let mut last_snap_bucket: i32 = -1;

    red_idx = 0;

    let flush_run = |run_len: &mut usize,
                     run_spaced: &mut usize,
                     run_jump_like: &mut usize,
                     run_jumps: &mut usize,
                     run_cross: &mut usize,
                     run_sharp: &mut usize,
                     run_wide: &mut usize,
                     run_flow: &mut usize,
                     run_dist_sum: &mut f64,
                     run_dt_sum: &mut f64,
                     stream_bpm_weighted_sum: &mut f64,
                     stream_bpm_weight: &mut f64,
                     sig: &mut OsuGeometrySignals| {
        if *run_len == 0 {
            return;
        }
        let rl = *run_len;
        let avg_dist = *run_dist_sum / (rl as f64);
        let avg_dt = (*run_dt_sum / (rl as f64)).max(15.0);
        let jump_like_frac = (*run_jump_like as f64) / (rl as f64);
        let is_alt_jumps =
            jump_like_frac >= 0.45 && (*run_flow < *run_sharp || avg_dist >= 2.8 * radius);

        if is_alt_jumps {
            sig.alt_steps += rl;
            sig.jump_count += *run_jumps;
            sig.cross_screen_jumps += *run_cross;
            sig.sharp_angles += *run_sharp;
            sig.wide_jumps += *run_wide;
        } else if rl >= 8 {
            sig.stream_notes += rl + 1;
            sig.spaced_stream_notes += *run_spaced;
            sig.cutstream_hits += *run_jump_like;
            if rl >= 16 {
                sig.long_streams += 1;
            }
            let run_bpm = (15_000.0 / avg_dt).clamp(60.0, 420.0);
            *stream_bpm_weighted_sum += run_bpm * (rl as f64);
            *stream_bpm_weight += rl as f64;
        } else if rl >= 3 {
            if avg_dist <= 2.3 * radius {
                sig.burst_notes += rl + 1;
                sig.short_bursts += 1;
            } else {
                sig.alt_steps += rl;
            }
        } else if avg_dist <= 2.2 * radius {
            // Tight doubles (rl == 1) and triples (rl == 2) feed finger-control detection.
            sig.short_bursts += 1;
        }

        *run_len = 0;
        *run_spaced = 0;
        *run_jump_like = 0;
        *run_jumps = 0;
        *run_cross = 0;
        *run_sharp = 0;
        *run_wide = 0;
        *run_flow = 0;
        *run_dist_sum = 0.0;
        *run_dt_sum = 0.0;
    };

    for i in 1..objs.len() {
        let o0 = objs[i - 1];
        let o1 = objs[i];

        while red_idx + 1 < red_lines.len() && red_lines[red_idx + 1].0 <= o1.t + 2.0 {
            red_idx += 1;
        }
        let beat_len = red_lines[red_idx].1;

        let head_dt = (o1.t - o0.t).max(0.0);
        let aim_dt = if o0.is_slider && o0.end_t < o1.t - 5.0 {
            o1.t - o0.end_t
        } else {
            head_dt
        };
        let beats = head_dt / beat_len.max(40.0);

        // Measure physical cursor travel from o0's actual end (tail if slider) to o1's head.
        let dx = o1.x - o0.end_x;
        let dy = o1.y - o0.end_y;
        let dist = dx.hypot(dy);

        // Rhythm snap bucket tracking (excludes long breaks).
        let snap_bucket: i32 = if beats < 0.19 {
            0 // 1/6 or 1/8
        } else if beats <= 0.31 {
            1 // 1/4
        } else if beats <= 0.41 {
            2 // 1/3
        } else if beats <= 0.60 {
            3 // 1/2
        } else if beats <= 0.88 {
            4 // 3/4
        } else if beats <= 1.25 {
            5 // 1/1
        } else {
            -1 // break / long pause
        };
        if snap_bucket >= 0 {
            snap_counts[snap_bucket as usize] += 1;
            if matches!(snap_bucket, 0 | 2 | 4) {
                sig.syncopated_notes += 1;
            }
            if last_snap_bucket >= 0 && last_snap_bucket != snap_bucket {
                sig.rhythm_transitions += 1;
            }
        }
        last_snap_bucket = snap_bucket;

        // Incoming cursor vector for angle checks: prefer slider's exit vector when leaving a slider.
        let incoming_vec = if o0.is_slider {
            o0.exit_vec.or(prev_vec)
        } else {
            prev_vec
        };
        let mut step_cos_a: Option<f64> = None;
        if let Some((pvx, pvy)) = incoming_vec {
            if dist > 20.0 {
                let plen = pvx.hypot(pvy);
                if plen > 20.0 {
                    step_cos_a = Some(((dx * pvx + dy * pvy) / (dist * plen)).clamp(-1.0, 1.0));
                }
            }
        }

        // Slider-tail jump detection (works across both 1/4 and 1/2 post-slider gaps).
        if o0.is_slider && (20.0..=300.0).contains(&aim_dt) && dist >= 2.6 * radius {
            sig.slider_jumps += 1;
        }

        // Timing-aware fast-tapping detection:
        // - genuine <= 1/4 snaps in physical tapping range (18..=185 ms)
        // - fast 1/3 triplets (18..=155 ms)
        // - double-BPM mapped 1/2 tight flow (<= 130 ms and tight circle spacing <= 2.4 * radius)
        let is_fast_tap = (beats <= 0.31 && (18.0..=185.0).contains(&head_dt))
            || ((0.31..=0.41).contains(&beats) && (18.0..=155.0).contains(&head_dt))
            || ((18.0..=130.0).contains(&head_dt) && beats <= 0.60 && dist <= 2.4 * radius);

        if is_fast_tap {
            if o0.is_slider {
                flush_run(
                    &mut run_len,
                    &mut run_spaced,
                    &mut run_jump_like,
                    &mut run_jumps,
                    &mut run_cross,
                    &mut run_sharp,
                    &mut run_wide,
                    &mut run_flow,
                    &mut run_dist_sum,
                    &mut run_dt_sum,
                    &mut stream_bpm_weighted_sum,
                    &mut stream_bpm_weight,
                    &mut sig,
                );
                if head_dt >= 85.0 && dist >= 1.6 * radius {
                    sig.alt_steps += 1;
                }
            } else {
                run_len += 1;
                run_dist_sum += dist;
                run_dt_sum += head_dt;
                if dist >= 1.9 * radius {
                    run_spaced += 1;
                }
                if dist >= 2.2 * radius {
                    run_jumps += 1;
                    if dist >= 280.0 {
                        run_cross += 1;
                    }
                    if dist >= 4.2 * radius {
                        run_wide += 1;
                    }
                }
                if dist >= 3.2 * radius {
                    run_jump_like += 1;
                }
                if let Some(ca) = step_cos_a {
                    if ca < -0.50 {
                        run_sharp += 1;
                    } else if ca > 0.25 {
                        run_flow += 1;
                    }
                }
            }
            prev_vec = if dist > 20.0 { Some((dx, dy)) } else { None };
        } else {
            flush_run(
                &mut run_len,
                &mut run_spaced,
                &mut run_jump_like,
                &mut run_jumps,
                &mut run_cross,
                &mut run_sharp,
                &mut run_wide,
                &mut run_flow,
                &mut run_dist_sum,
                &mut run_dt_sum,
                &mut stream_bpm_weighted_sum,
                &mut stream_bpm_weight,
                &mut sig,
            );

            // Fast alternating post-slider transitions on high-BPM 1/2 maps (e.g. 210+ BPM alt)
            if o0.is_slider && (85.0..=145.0).contains(&head_dt) && dist >= 1.6 * radius {
                sig.alt_steps += 1;
            }

            let jump_dist_min = if o0.is_slider {
                3.4 * radius
            } else {
                3.3 * radius
            };
            if (95.0..=420.0).contains(&aim_dt) && dist >= jump_dist_min {
                sig.jump_count += 1;
                if dist >= 280.0 {
                    sig.cross_screen_jumps += 1;
                }
                if dist >= 4.2 * radius {
                    sig.wide_jumps += 1;
                }
                if let Some(cos_a) = step_cos_a {
                    if cos_a < -0.55 {
                        sig.sharp_angles += 1;
                    } else if cos_a <= 0.25 {
                        sig.awkward_angles += 1;
                    } else if cos_a >= 0.45 {
                        sig.linear_jumps += 1;
                    }
                }
                prev_vec = Some((dx, dy));
            } else {
                if dist >= 2.2 * radius && (95.0..=360.0).contains(&aim_dt) {
                    if let Some(cos_a) = step_cos_a {
                        if (-0.55..=0.20).contains(&cos_a) {
                            sig.awkward_angles += 1;
                        }
                    }
                }
                prev_vec = if dist > 20.0 && aim_dt <= 450.0 {
                    Some((dx, dy))
                } else {
                    None
                };
            }
        }
    }

    flush_run(
        &mut run_len,
        &mut run_spaced,
        &mut run_jump_like,
        &mut run_jumps,
        &mut run_cross,
        &mut run_sharp,
        &mut run_wide,
        &mut run_flow,
        &mut run_dist_sum,
        &mut run_dt_sum,
        &mut stream_bpm_weighted_sum,
        &mut stream_bpm_weight,
        &mut sig,
    );

    if stream_bpm_weight > 0.0 {
        sig.effective_stream_bpm = stream_bpm_weighted_sum / stream_bpm_weight;
    }

    let snap_total: usize = snap_counts.iter().sum();
    if snap_total > 0 {
        let mut h = 0.0_f64;
        for &cnt in &snap_counts {
            if cnt > 0 {
                let p = (cnt as f64) / (snap_total as f64);
                h -= p * p.ln();
            }
        }
        sig.rhythm_entropy = (h / (6.0_f64).ln()).clamp(0.0, 1.0);
    }

    Some(sig)
}

fn scan_map_signals(input: &TaggerMapInput, files_dir: &Path) -> OsuGeometrySignals {
    if input.bm_hash.len() >= 2 {
        let osu_path = files_dir
            .join(&input.bm_hash[..1])
            .join(&input.bm_hash[..2])
            .join(&input.bm_hash);
        if osu_path.exists() {
            return scan_osu_geometry(&osu_path, input).unwrap_or_default();
        }
    }
    OsuGeometrySignals::default()
}

fn compute_objective_modifiers(input: &TaggerMapInput, dur_min: f64) -> Vec<&'static str> {
    let mut modifiers: Vec<&'static str> = Vec::new();
    if dur_min >= 5.0 && input.total_objects >= 1000 {
        modifiers.push("*consistency/marathon");
    }
    if input.cs >= 5.0 {
        modifiers.push("*precision/high cs");
    }
    if input.ar <= 8.5 && input.sr >= 4.5 {
        modifiers.push("*skillset/reading");
    }
    modifiers
}

fn score_geometry_style_tags(
    input: &TaggerMapInput,
    sig: &OsuGeometrySignals,
) -> HashMap<&'static str, f64> {
    let dur_min = input.length_ms / 60000.0;
    let n = if sig.obj_count > 0 {
        sig.obj_count as f64
    } else if input.total_objects > 0 {
        input.total_objects as f64
    } else {
        1.0
    }
    .max(1.0);

    let stream_ratio = sig.stream_notes as f64 / n;
    let burst_ratio = sig.burst_notes as f64 / n;
    let spaced_stream_ratio = sig.spaced_stream_notes as f64 / n;
    let spaced_of_stream = sig.spaced_stream_notes as f64 / (sig.stream_notes as f64).max(1.0);
    let alt_ratio = sig.alt_steps as f64 / n;
    let jump_ratio = sig.jump_count as f64 / n;
    let slider_ratio = sig.slider_count as f64 / n;
    let slider_denom = (sig.slider_count as f64).max(1.0);
    let curved_slider_ratio = sig.curved_sliders as f64 / slider_denom;
    let repeat_slider_ratio = sig.repeat_sliders as f64 / slider_denom;
    let fast_sv_ratio = sig.fast_sv_sliders as f64 / slider_denom;
    let sv_intensity = (sig.sv_changes as f64 / 12.0).min(1.0) * 0.55 + fast_sv_ratio * 0.45;
    let slider_complexity =
        curved_slider_ratio * 0.45 + repeat_slider_ratio * 0.25 + sv_intensity * 0.30;
    let slider_jump_ratio = sig.slider_jumps as f64 / n;
    let rhythm_switch_ratio = sig.rhythm_transitions as f64 / n;
    let syncopation_ratio = sig.syncopated_notes as f64 / n;
    let overlap_ratio = sig.overlap_count as f64 / n;
    let stream_bpm = if sig.effective_stream_bpm > 40.0 {
        sig.effective_stream_bpm
    } else {
        input.bpm
    };

    // Confidence-scored style candidates (ranked by score rather than alphabetical order).
    let mut style_scores: HashMap<&'static str, f64> = HashMap::new();
    let mut add_score = |tag: &'static str, score: f64| {
        let entry = style_scores.entry(tag).or_insert(0.0);
        if score > *entry {
            *entry = score;
        }
    };

    let is_alt_dominant = (alt_ratio >= 0.16 && stream_ratio < 0.16)
        || (input.bpm >= 235.0 && jump_ratio >= 0.15 && stream_ratio < 0.14)
        || (input.bpm >= 210.0 && slider_ratio >= 0.36 && stream_ratio < 0.14);

    if is_alt_dominant {
        let alt_score = 1.05
            + alt_ratio * 2.4
            + if input.bpm >= 210.0 { 0.22 } else { 0.0 };
        add_score("*skillset/alt", alt_score);

        if slider_ratio >= 0.34 && (slider_complexity >= 0.28 || slider_ratio >= 0.46) {
            add_score(
                "*tech/slider tech",
                0.70 + slider_ratio * 0.80 + slider_complexity * 1.05,
            );
        }
        if slider_ratio >= 0.30 && (slider_jump_ratio >= 0.08 || slider_ratio >= 0.38) {
            add_score(
                "*tech/aim control",
                0.68 + slider_jump_ratio * 2.0 + slider_ratio * 0.60,
            );
        } else if jump_ratio >= 0.28 {
            let sharp_thresh = 16usize.max((sig.jump_count as f64 * 0.25) as usize);
            let jump_denom = (sig.jump_count as f64).max(1.0);
            if sig.sharp_angles >= sharp_thresh {
                let sharp_frac = sig.sharp_angles as f64 / jump_denom;
                add_score("*jumps/sharp", 0.72 + sharp_frac * 1.2 + jump_ratio * 0.5);
            } else {
                let wide_frac = sig.wide_jumps as f64 / jump_denom;
                add_score(
                    "*jumps/wide & geometric",
                    0.66 + wide_frac * 1.0 + jump_ratio * 0.6,
                );
            }
        }
    } else {
        // Streams family
        if stream_ratio >= 0.14 || sig.stream_notes >= 90 {
            let s_base =
                (stream_ratio / 0.25).min(1.3) + (sig.stream_notes as f64 / 250.0).min(0.7);
            add_score("*streams/flow aim", 0.75 + 0.25 * s_base);

            let spaced_thresh = 24usize.max((sig.stream_notes as f64 * 0.22) as usize);
            if sig.spaced_stream_notes >= spaced_thresh {
                add_score(
                    "*streams/spaced streams",
                    0.78 + spaced_of_stream * 1.40 + (spaced_stream_ratio * 1.2).min(0.40),
                );
            }
            if sig.long_streams >= 3 || sig.stream_notes >= 240 {
                add_score(
                    "*streams/stamina",
                    0.65 + (sig.long_streams as f64 / 6.0).min(0.50)
                        + (sig.stream_notes as f64 / 500.0).min(0.45),
                );
            }
            if stream_bpm >= 200.0 {
                add_score(
                    "*streams/speed",
                    0.65 + ((stream_bpm - 195.0) / 45.0).clamp(0.0, 1.15) * 0.90,
                );
            }
            if sig.cutstream_hits >= 14 {
                let cut_frac = sig.cutstream_hits as f64 / (sig.stream_notes as f64).max(1.0);
                add_score("*streams/cutstreams", 0.68 + (cut_frac * 4.5).min(0.95));
            }
        } else if burst_ratio >= 0.14 || sig.burst_notes >= 50 {
            add_score(
                "*streams/bursts",
                0.68 + burst_ratio * 2.1 + (sig.burst_notes as f64 / 180.0).min(0.40),
            );
        }

        let is_stream_dominant =
            (stream_ratio >= 0.22 || sig.stream_notes >= 160) && sig.stream_notes >= sig.jump_count;

        // Jumps family (suppressed on clearly stream-dominant maps so stream maps don't pollute jumps)
        if !is_stream_dominant
            && (jump_ratio >= 0.18 || (sig.jump_count >= 70 && sig.jump_count > sig.stream_notes))
        {
            let jump_denom = (sig.jump_count as f64).max(1.0);
            let sharp_frac = sig.sharp_angles as f64 / jump_denom;
            let cross_frac = sig.cross_screen_jumps as f64 / jump_denom;
            let wide_frac = sig.wide_jumps as f64 / jump_denom;
            let linear_frac = sig.linear_jumps as f64 / jump_denom;

            if sig.cross_screen_jumps >= 18 {
                add_score(
                    "*jumps/cross-screen",
                    0.74 + cross_frac * 1.55 + (sig.cross_screen_jumps as f64 / 50.0).min(0.45),
                );
            }
            let sharp_thresh = 16usize.max((sig.jump_count as f64 * 0.25) as usize);
            let has_sharp = sig.sharp_angles >= sharp_thresh;
            if has_sharp {
                add_score(
                    "*jumps/sharp",
                    0.74 + sharp_frac * 1.45 + jump_ratio * 0.55,
                );
            }
            if jump_ratio >= 0.24 || wide_frac >= 0.30 {
                add_score(
                    "*jumps/wide & geometric",
                    0.64 + wide_frac * 1.15 + jump_ratio * 0.72,
                );
            }
            if (!has_sharp && jump_ratio < 0.24) || (linear_frac >= 0.40 && sharp_frac < 0.22) {
                add_score(
                    "*jumps/linear",
                    0.62 + linear_frac * 0.90 + jump_ratio * 0.48,
                );
            }
            if dur_min >= 2.8 && sig.jump_count >= 160 {
                add_score(
                    "*jumps/stamina",
                    0.70 + ((dur_min - 2.5) / 3.0).clamp(0.0, 0.55)
                        + (sig.jump_count as f64 / 350.0).min(0.45),
                );
            }
        }

        // Tech family (slider complexity, rhythm entropy/syncopation, slider-tail aim control)
        if (slider_ratio >= 0.34 && slider_complexity >= 0.30)
            || (slider_ratio >= 0.46 && slider_complexity >= 0.16)
            || (slider_ratio >= 0.28 && sig.sv_changes >= 10 && curved_slider_ratio >= 0.25)
        {
            add_score(
                "*tech/slider tech",
                0.70 + slider_ratio * 0.95 + slider_complexity * 1.15,
            );
        }
        if (sig.rhythm_entropy >= 0.56
            && rhythm_switch_ratio >= 0.18
            && (burst_ratio >= 0.06 || sig.short_bursts >= 14))
            || (syncopation_ratio >= 0.10 && (burst_ratio >= 0.08 || sig.short_bursts >= 12))
            || ((0.08..=0.28).contains(&burst_ratio)
                && slider_ratio >= 0.30
                && sig.rhythm_entropy >= 0.45)
        {
            add_score(
                "*tech/finger control",
                0.68 + sig.rhythm_entropy * 0.78
                    + rhythm_switch_ratio * 0.90
                    + syncopation_ratio * 1.25
                    + (burst_ratio * 1.1).min(0.35),
            );
        }
        if !is_stream_dominant
            && ((slider_ratio >= 0.28
                && (slider_jump_ratio >= 0.10
                    || (sig.awkward_angles >= 24 && sig.sharp_angles >= 14)))
                || (slider_ratio >= 0.34 && sig.sharp_angles >= 16)
                || (slider_jump_ratio >= 0.14 && sv_intensity >= 0.25))
        {
            add_score(
                "*tech/aim control",
                0.68 + slider_jump_ratio * 2.2
                    + (sig.awkward_angles as f64 / n) * 1.4
                    + slider_ratio * 0.55,
            );
        }

        // Geometric reading signal (delayed overlaps + concurrent visual density)
        if input.sr >= 4.2
            && input.ar <= 9.2
            && (overlap_ratio >= 0.15
                || (overlap_ratio >= 0.08 && sig.concurrent_density >= 6.5))
        {
            add_score(
                "*skillset/reading",
                0.64 + overlap_ratio * 2.0
                    + ((sig.concurrent_density - 5.0).max(0.0) / 8.0).min(0.45),
            );
        }
    }

    // On jump-dominant maps that also contain occasional bursts, keep jumps as the primary tag
    // so *streams/bursts stays secondary rather than hijacking the primary skillset.
    if !is_alt_dominant && jump_ratio >= 0.24 && sig.jump_count > sig.burst_notes {
        let max_jump_score = style_scores
            .iter()
            .filter(|(k, _)| k.starts_with("*jumps/"))
            .map(|(_, v)| *v)
            .fold(0.0_f64, f64::max);
        if max_jump_score > 0.0 {
            if let Some(bs) = style_scores.get_mut("*streams/bursts") {
                *bs = bs.min((max_jump_score - 0.12).max(0.50));
            }
        }
    }

    style_scores
}

fn rank_community_tags(
    comm_tags: &[&'static str],
    input: &TaggerMapInput,
    sig: &OsuGeometrySignals,
    geom_scores: &HashMap<&'static str, f64>,
) -> Vec<String> {
    let n = if sig.obj_count > 0 {
        sig.obj_count as f64
    } else if input.total_objects > 0 {
        input.total_objects as f64
    } else {
        1.0
    }
    .max(1.0);
    let stream_ratio = sig.stream_notes as f64 / n;
    let burst_ratio = sig.burst_notes as f64 / n;
    let alt_ratio = sig.alt_steps as f64 / n;
    let jump_ratio = sig.jump_count as f64 / n;
    let slider_ratio = sig.slider_count as f64 / n;
    let slider_denom = (sig.slider_count as f64).max(1.0);
    let curved_ratio = sig.curved_sliders as f64 / slider_denom;
    let repeat_ratio = sig.repeat_sliders as f64 / slider_denom;
    let slider_jump_ratio = sig.slider_jumps as f64 / n;
    let overlap_ratio = sig.overlap_count as f64 / n;
    let has_geom = sig.obj_count > 0;

    let mut style_comm: Vec<(f64, usize, &'static str)> = Vec::new();
    let mut mod_comm: Vec<&'static str> = Vec::new();

    for (idx, &tag) in comm_tags.iter().enumerate() {
        if is_objective_modifier(tag) {
            mod_comm.push(tag);
            continue;
        }
        let score = if has_geom {
            let exact_geom = geom_scores.get(tag).copied().unwrap_or(0.0);
            let family_affinity = match tag {
                "*streams/bursts" => 0.30 + burst_ratio * 1.7 + stream_ratio * 0.4,
                t if t.starts_with("*streams/") => 0.55 + stream_ratio * 2.4 + burst_ratio * 0.3,
                t if t.starts_with("*jumps/") => 0.55 + jump_ratio * 2.4,
                "*skillset/alt" => 0.50 + alt_ratio * 2.4,
                "*tech/slider tech" => {
                    0.45 + slider_ratio * 1.1 + curved_ratio * 0.7 + repeat_ratio * 0.4
                }
                "*tech/finger control" => {
                    0.45 + sig.rhythm_entropy * 0.9 + burst_ratio * 1.0
                }
                "*tech/aim control" => {
                    0.45 + slider_jump_ratio * 2.2 + slider_ratio * 0.6
                }
                "*skillset/reading" => {
                    0.30 + overlap_ratio * 2.0 + if input.ar <= 8.5 { 0.45 } else { 0.0 }
                }
                _ => 0.35,
            };
            exact_geom * 0.65 + family_affinity - (idx as f64) * 0.005
        } else {
            // Without `.osu` geometry, rank primary style tags ahead of secondary bursts/reading
            // while preserving osu! community tag order within the same tier.
            let tier = match tag {
                "*streams/bursts" => 0.70,
                "*skillset/reading" => 0.60,
                _ => 1.00,
            };
            tier - (idx as f64) * 0.01
        };
        style_comm.push((score, idx, tag));
    }

    style_comm.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    let mut out: Vec<String> = style_comm
        .into_iter()
        .take(2)
        .map(|(_, _, t)| t.to_string())
        .collect();
    for m in mod_comm {
        if out.len() >= 3 {
            break;
        }
        if !out.iter().any(|x| x == m) {
            out.push(m.to_string());
        }
    }
    out
}

fn classify_with_signals(input: &TaggerMapInput, sig: &OsuGeometrySignals) -> Vec<String> {
    let dur_min = input.length_ms / 60000.0;
    let comm_tags = map_community_user_tags(&input.user_tags_json, input.bpm, dur_min);
    let modifiers = compute_objective_modifiers(input, dur_min);
    let style_scores = score_geometry_style_tags(input, sig);

    if !comm_tags.is_empty() {
        let mut out = rank_community_tags(&comm_tags, input, sig, &style_scores);
        for m in modifiers {
            if out.len() >= 3 {
                break;
            }
            if !out.iter().any(|x| x == m) {
                out.push(m.to_string());
            }
        }
        return out;
    }

    let n = if sig.obj_count > 0 {
        sig.obj_count as f64
    } else if input.total_objects > 0 {
        input.total_objects as f64
    } else {
        1.0
    }
    .max(1.0);
    let alt_ratio = sig.alt_steps as f64 / n;
    let slider_ratio = sig.slider_count as f64 / n;

    // Rank style tags by confidence score (descending), deterministic tie-break by name, take top 2.
    let mut ranked_styles: Vec<(&'static str, f64)> = style_scores.into_iter().collect();
    ranked_styles.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));

    let mut final_tags: Vec<String> = ranked_styles
        .into_iter()
        .take(2)
        .map(|(tag, _)| tag.to_string())
        .collect();

    for m in modifiers {
        if final_tags.len() >= 3 {
            break;
        }
        if !final_tags.iter().any(|x| x == m) {
            final_tags.push(m.to_string());
        }
    }

    // Ensure every std map gets at least 1 sensible tag
    if final_tags.is_empty() {
        if sig.stream_notes >= sig.jump_count && sig.stream_notes > 0 {
            final_tags.push("*streams/bursts".to_string());
        } else if alt_ratio >= 0.12 {
            final_tags.push("*skillset/alt".to_string());
        } else if slider_ratio >= 0.35 {
            final_tags.push("*tech/aim control".to_string());
        } else {
            final_tags.push("*jumps/linear".to_string());
        }
    }

    final_tags
}

/// Fast portable heuristic classifier for a single osu!std beatmap.
pub fn classify_single_map(input: &TaggerMapInput, files_dir: &Path) -> Vec<String> {
    let sig = scan_map_signals(input, files_dir);
    classify_with_signals(input, &sig)
}

/// Apply user calibration (exact md5 override + safeguarded Gaussian k-NN adaptation for similar maps).
pub fn classify_single_map_with_calibration(
    input: &TaggerMapInput,
    files_dir: &Path,
    cal: Option<&TaggerCalibration>,
    exact_map: Option<&HashMap<&str, &[String]>>,
) -> Vec<String> {
    if let Some(em) = exact_map {
        if let Some(override_tags) = em.get(input.md5.as_str()) {
            if !override_tags.is_empty() {
                return override_tags.to_vec();
            }
        }
    } else if let Some(c) = cal {
        if let Some(hit) = c.corrections.iter().find(|x| x.md5 == input.md5) {
            if !hit.user_tags.is_empty() {
                return hit.user_tags.clone();
            }
        }
    }

    // Parse `.osu` once and reuse signals for both base classification and k-NN features.
    let sig = scan_map_signals(input, files_dir);
    let base_tags = classify_with_signals(input, &sig);
    let Some(c) = cal else {
        return base_tags;
    };
    if c.corrections.is_empty() {
        return base_tags;
    }

    let dur_min = input.length_ms / 60000.0;
    let has_comm_tags = !map_community_user_tags(&input.user_tags_json, input.bpm, dur_min).is_empty();
    let feat = TaggerFeatures::from_signals(&sig, input);

    // Narrow Gaussian kernel calibrated for the 19-feature vector (accounting for sparse
    // zero features on single-skillset maps) + Bayesian prior shrinkage so a single
    // correction only adapts genuinely close beatmaps while 2+ agreeing edits generalize.
    let sigma = 0.11_f64;
    let two_sig2 = 2.0 * sigma * sigma;
    let w_min = 0.35_f64;
    let mut total_w = 0.0_f64;
    let mut max_w = 0.0_f64;
    let mut votes: HashMap<&str, f64> = HashMap::new();
    let mut best_neighbor_tags: Option<&[String]> = None;

    for corr in &c.corrections {
        let d2 = feat.weighted_dist_sq(&corr.features);
        let w = (-d2 / two_sig2).exp();
        if w < w_min {
            continue;
        }
        total_w += w;
        if w > max_w {
            max_w = w;
            best_neighbor_tags = Some(corr.user_tags.as_slice());
        }
        let prev_set: HashSet<&str> = corr.previous_tags.iter().map(String::as_str).collect();
        let user_set: HashSet<&str> = corr.user_tags.iter().map(String::as_str).collect();
        for t in &user_set {
            if is_objective_modifier(t) {
                continue;
            }
            let delta = if prev_set.contains(t) { 0.4 * w } else { w };
            *votes.entry(*t).or_insert(0.0) += delta;
        }
        for t in &prev_set {
            if is_objective_modifier(t) {
                continue;
            }
            if !user_set.contains(t) {
                *votes.entry(*t).or_insert(0.0) -= w;
            }
        }
    }

    let (min_max_w, prior_lambda, vote_thresh) = if has_comm_tags {
        // Community-tagged maps require strong multi-correction consensus (never a single edit).
        (0.70_f64, 1.60_f64, 0.55_f64)
    } else {
        // Uncurated maps adapt from 1 very close edit (w >= 0.60) or 2+ agreeing edits (w >= 0.45).
        (0.45_f64, 0.60_f64, 0.50_f64)
    };

    if max_w < min_max_w || total_w <= 0.0 {
        return base_tags;
    }

    let obj_low_ar_reading = input.ar <= 8.5 && input.sr >= 4.5;
    let reading_compatible = input.ar <= 9.3 || feat.reading_density >= 0.25;

    let mut removed: HashSet<&str> = HashSet::new();
    let mut added: Vec<(f64, usize, String)> = Vec::new();
    let neighbor_pos = |tag: &str| -> usize {
        best_neighbor_tags
            .and_then(|nt| nt.iter().position(|x| x == tag))
            .unwrap_or(99)
    };

    for (tag, score_sum) in &votes {
        if is_objective_modifier(tag) {
            continue;
        }
        let norm = *score_sum / (total_w + prior_lambda);
        if norm >= vote_thresh && is_canonical_skillset(tag) {
            if *tag == "*skillset/reading" && !reading_compatible {
                continue;
            }
            added.push((norm, neighbor_pos(tag), (*tag).to_string()));
        } else if norm <= -vote_thresh {
            if *tag == "*skillset/reading" && obj_low_ar_reading {
                continue;
            }
            removed.insert(*tag);
        }
    }

    // Preserve priority ordering (dominant style tags first, objective modifiers last)
    // instead of alphabetically re-sorting via BTreeSet.
    let mut style_out: Vec<(f64, usize, String)> = Vec::new();
    let mut mod_out: Vec<String> = Vec::new();
    let mut seen_out: HashSet<String> = HashSet::new();

    for (base_idx, tag) in base_tags.iter().enumerate() {
        if removed.contains(tag.as_str()) {
            continue;
        }
        if is_objective_modifier(tag) {
            if seen_out.insert(tag.clone()) {
                mod_out.push(tag.clone());
            }
        } else if seen_out.insert(tag.clone()) {
            let norm = votes.get(tag.as_str()).copied().unwrap_or(0.0) / (total_w + prior_lambda);
            // Surviving base primary tag gets a gentle anchor unless a calibrated tag strongly outvotes it.
            let rank_score = norm + if base_idx == 0 { 0.15 } else { 0.05 };
            style_out.push((rank_score, 100 + base_idx, tag.clone()));
        }
    }

    for (norm, npos, tag) in added {
        if seen_out.insert(tag.clone()) {
            style_out.push((norm, npos, tag));
        }
    }

    style_out.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });

    let mut out: Vec<String> = style_out.into_iter().take(2).map(|(_, _, t)| t).collect();
    for m in mod_out {
        if out.len() >= 3 {
            break;
        }
        out.push(m);
    }

    if out.is_empty() {
        if let Some(ntags) = best_neighbor_tags {
            for t in ntags {
                if is_canonical_skillset(t)
                    && !is_objective_modifier(t)
                    && (t != "*skillset/reading" || reading_compatible)
                    && !out.contains(t)
                {
                    out.push(t.clone());
                    if out.len() >= 3 {
                        break;
                    }
                }
            }
        }
    }

    if out.is_empty() {
        return base_tags;
    }

    out
}

/// Classify local beatmaps into `*`-prefixed skillset collections inside SQLite only (never mutates `client.realm`).
pub fn tag_beatmaps_locally(
    conn: &Connection,
    files_dir: &Path,
    lang: Option<&str>,
    overwrite_existing: bool,
) -> rusqlite::Result<Value> {
    let default_cal = default_calibration_path();
    tag_beatmaps_locally_with_calibration(conn, files_dir, Some(&default_cal), lang, overwrite_existing)
}

pub fn tag_beatmaps_locally_with_calibration(
    conn: &Connection,
    files_dir: &Path,
    cal_path: Option<&Path>,
    lang: Option<&str>,
    overwrite_existing: bool,
) -> rusqlite::Result<Value> {
    let mut cal_opt = cal_path
        .map(load_calibration)
        .filter(|c| !c.corrections.is_empty());

    let sql = if overwrite_existing {
        "SELECT md5, hash, star_rating, bpm, ar, cs, length_ms, total_objects, COALESCE(user_tags_json, '[]') FROM beatmaps"
    } else {
        "SELECT b.md5, b.hash, b.star_rating, b.bpm, b.ar, b.cs, b.length_ms, b.total_objects, COALESCE(b.user_tags_json, '[]')
         FROM beatmaps b
         WHERE NOT EXISTS (
             SELECT 1 FROM beatmap_collections bc
             WHERE bc.md5 = b.md5
               AND bc.collection_name LIKE '*%'
               AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
         )"
    };

    let tasks: Vec<TaggerMapInput> = {
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], |r| {
            let cs_raw: f64 = r.get::<_, Option<f64>>(5)?.unwrap_or(0.0);
            let cs = if cs_raw == 0.0 { 4.0 } else { cs_raw };
            Ok(TaggerMapInput {
                md5: r.get(0)?,
                bm_hash: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                sr: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                bpm: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                ar: r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                cs,
                length_ms: r.get::<_, Option<f64>>(6)?.unwrap_or(0.0),
                total_objects: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
                user_tags_json: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
            })
        })?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        out
    };

    if tasks.is_empty() {
        return Ok(json!({
            "ok": true,
            "classified": 0,
            "collections_updated": 0,
            "message": i18n::t_lang("be.tagger.all_tagged", lang, &[]),
        }));
    }

    // If an older calibration schema is loaded, refresh correction feature vectors in memory
    // from available local `.osu` files so k-NN compares identical v2 feature spaces.
    if let Some(ref mut cal) = cal_opt {
        if cal.schema_version < CALIBRATION_SCHEMA_VERSION {
            let task_by_md5: HashMap<&str, &TaggerMapInput> =
                tasks.iter().map(|t| (t.md5.as_str(), t)).collect();
            for corr in &mut cal.corrections {
                if let Some(inp) = task_by_md5.get(corr.md5.as_str()) {
                    let sig = scan_map_signals(inp, files_dir);
                    if sig.obj_count > 0 {
                        corr.features = TaggerFeatures::from_signals(&sig, inp);
                    }
                }
            }
        }
    }

    let exact_map: Option<HashMap<&str, &[String]>> = cal_opt.as_ref().map(|c| {
        c.corrections
            .iter()
            .map(|x| (x.md5.as_str(), x.user_tags.as_slice()))
            .collect()
    });

    let cal_ref = cal_opt.as_ref();
    let exact_ref = exact_map.as_ref();
    let results: Vec<(String, Vec<String>)> = if tasks.len() < 64 {
        tasks
            .iter()
            .map(|t| {
                (
                    t.md5.clone(),
                    classify_single_map_with_calibration(t, files_dir, cal_ref, exact_ref),
                )
            })
            .collect()
    } else {
        tasks
            .par_iter()
            .map(|t| {
                (
                    t.md5.clone(),
                    classify_single_map_with_calibration(t, files_dir, cal_ref, exact_ref),
                )
            })
            .collect()
    };

    let mut pairs: Vec<(&str, &str, i64)> = Vec::new();
    let mut touched_cols: HashSet<&str> = HashSet::new();
    for (md5, tags) in &results {
        for (rank, tag) in tags.iter().enumerate() {
            pairs.push((md5.as_str(), tag.as_str(), rank as i64));
            touched_cols.insert(tag.as_str());
        }
    }

    let tx = conn.unchecked_transaction()?;
    if overwrite_existing {
        tx.execute(
            "DELETE FROM beatmap_collections WHERE collection_name LIKE '*%'",
            [],
        )?;
        tx.execute(
            "DELETE FROM collections WHERE is_coach_tag = 1 OR LOWER(name) LIKE '*coach/%'",
            [],
        )?;
    }

    {
        let mut ins_bc = tx.prepare(
            "INSERT OR REPLACE INTO beatmap_collections (md5, collection_name, tag_rank) VALUES (?, ?, ?)",
        )?;
        for (md5, col, rank) in &pairs {
            ins_bc.execute(params![md5, col, rank])?;
        }
    }

    let all_star_counts: Vec<(String, i64)> = {
        let mut cnt_stmt = tx.prepare(
            "SELECT collection_name, COUNT(*) AS cnt
             FROM beatmap_collections
             WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'
             GROUP BY collection_name",
        )?;
        let rows = cnt_stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item?);
        }
        out
    };

    {
        let mut ins_col = tx.prepare(
            "INSERT OR REPLACE INTO collections (name, is_coach_tag, map_count) VALUES (?, 1, ?)",
        )?;
        for (cname, cnt) in &all_star_counts {
            ins_col.execute(params![cname, cnt])?;
        }
    }
    let _ = tx.execute(
        "INSERT OR REPLACE INTO app_meta (key, value) VALUES ('tagger_version', ?)",
        [TAGGER_VERSION],
    );
    tx.commit()?;

    let maps_fmt = format_with_commas(results.len());
    let cols_cnt = touched_cols.len();
    let cols_fmt = cols_cnt.to_string();

    Ok(json!({
        "ok": true,
        "classified": results.len(),
        "tags_added": pairs.len(),
        "collections_updated": cols_cnt,
        "calibration_corrections": cal_opt.as_ref().map(|c| c.corrections.len()).unwrap_or(0),
        "message": i18n::t_lang(
            "be.tagger.tagged_msg",
            lang,
            &[("maps", &maps_fmt), ("cols", &cols_fmt)],
        ),
    }))
}

fn format_with_commas(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    let len = s.len();
    for (idx, ch) in s.chars().enumerate() {
        if idx > 0 && (len - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn record_correction(
    conn: &Connection,
    files_dir: &Path,
    cal_path: &Path,
    md5: &str,
    raw_user_tags: &[String],
    lang: Option<&str>,
) -> Result<Value, String> {
    let mut clean_styles: Vec<String> = Vec::new();
    let mut clean_mods: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for t in raw_user_tags {
        let trimmed = t.trim();
        if is_canonical_skillset(trimmed) && seen.insert(trimmed.to_string()) {
            if is_objective_modifier(trimmed) {
                clean_mods.push(trimmed.to_string());
            } else {
                clean_styles.push(trimmed.to_string());
            }
        }
    }
    clean_styles.extend(clean_mods);
    let clean_tags = clean_styles;
    if clean_tags.is_empty() {
        return Err("At least one valid skillset tag is required".to_string());
    }

    let row = conn
        .query_row(
            "SELECT md5, hash, online_id, set_online_id, artist, title, diff_name, creator,
                    star_rating, bpm, ar, cs, length_ms, total_objects, COALESCE(user_tags_json, '[]')
             FROM beatmaps WHERE md5 = ?",
            [md5],
            |r| {
                let cs_raw: f64 = r.get::<_, Option<f64>>(11)?.unwrap_or(0.0);
                let cs = if cs_raw == 0.0 { 4.0 } else { cs_raw };
                Ok((
                    TaggerMapInput {
                        md5: r.get(0)?,
                        bm_hash: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        sr: r.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
                        bpm: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                        ar: r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                        cs,
                        length_ms: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
                        total_objects: r.get::<_, Option<i64>>(13)?.unwrap_or(0),
                        user_tags_json: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                    },
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                ))
            },
        )
        .map_err(|_| format!("Beatmap not found: {md5}"))?;

    let (input, online_id, set_online_id, artist, title, diff_name, creator) = row;
    let sig = scan_map_signals(&input, files_dir);
    let features = TaggerFeatures::from_signals(&sig, &input);
    let stock_tags = classify_with_signals(&input, &sig);

    let now_iso = Utc::now().to_rfc3339();
    let mut cal = load_calibration(cal_path);
    cal.schema_version = CALIBRATION_SCHEMA_VERSION;
    cal.tagger_version = TAGGER_VERSION.to_string();
    cal.updated_at = now_iso.clone();

    if let Some(existing) = cal.corrections.iter_mut().find(|c| c.md5 == md5) {
        existing.previous_tags = stock_tags;
        existing.user_tags = clean_tags.clone();
        existing.features = features;
        existing.updated_at = now_iso;
    } else {
        cal.corrections.push(CalibrationCorrection {
            md5: input.md5.clone(),
            online_id,
            set_online_id,
            artist,
            title,
            diff_name,
            creator,
            star_rating: (input.sr * 100.0).round() / 100.0,
            bpm: (input.bpm * 10.0).round() / 10.0,
            ar: (input.ar * 10.0).round() / 10.0,
            cs: (input.cs * 10.0).round() / 10.0,
            length_sec: (input.length_ms / 1000.0).round() as i64,
            total_objects: input.total_objects,
            previous_tags: stock_tags,
            user_tags: clean_tags.clone(),
            features,
            updated_at: now_iso,
        });
    }

    save_calibration(cal_path, &cal).map_err(|e| format!("Failed to save calibration: {e}"))?;
    let retagged = tag_beatmaps_locally_with_calibration(conn, files_dir, Some(cal_path), lang, true)
        .map_err(|e| format!("Failed to retag library: {e}"))?;

    Ok(json!({
        "ok": true,
        "md5": md5,
        "user_tags": clean_tags,
        "corrections_count": cal.corrections.len(),
        "calibration_path": cal_path.to_string_lossy(),
        "retagged": retagged,
    }))
}

pub fn reset_calibration(
    conn: &Connection,
    files_dir: &Path,
    cal_path: &Path,
    lang: Option<&str>,
) -> Result<Value, String> {
    if cal_path.exists() {
        let _ = fs::remove_file(cal_path);
    }
    let retagged = tag_beatmaps_locally_with_calibration(conn, files_dir, Some(cal_path), lang, true)
        .map_err(|e| format!("Failed to retag library: {e}"))?;
    Ok(json!({
        "ok": true,
        "corrections_count": 0,
        "retagged": retagged,
    }))
}

pub fn get_calibration_summary(conn: &Connection, cal_path: &Path, md5: Option<&str>) -> Value {
    let cal = load_calibration(cal_path);
    let mut map_info = Value::Null;
    if let Some(m) = md5.filter(|s| !s.is_empty()) {
        if let Ok((title, diff_name, artist, creator, sr, bpm, ar, cs, od, hp, length_ms)) = conn
            .query_row(
                "SELECT title, diff_name, artist, creator, star_rating, bpm, ar, cs, od, hp, length_ms
                 FROM beatmaps WHERE md5 = ?",
                [m],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(6)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
                    ))
                },
            )
        {
            let mut current_tags: Vec<String> = Vec::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT collection_name FROM beatmap_collections
                 WHERE md5 = ? AND collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'
                 ORDER BY tag_rank ASC, collection_name ASC",
            ) {
                if let Ok(rows) = stmt.query_map([m], |r| r.get::<_, String>(0)) {
                    current_tags = rows.flatten().collect();
                }
            }
            map_info = json!({
                "md5": m,
                "title": title,
                "diff_name": diff_name,
                "artist": artist,
                "creator": creator,
                "star_rating": (sr * 100.0).round() / 100.0,
                "bpm": (bpm * 10.0).round() / 10.0,
                "ar": (ar * 10.0).round() / 10.0,
                "cs": (cs * 10.0).round() / 10.0,
                "od": (od * 10.0).round() / 10.0,
                "hp": (hp * 10.0).round() / 10.0,
                "length_ms": length_ms,
                "current_tags": current_tags,
            });
        }
    }
    json!({
        "ok": true,
        "tagger_version": TAGGER_VERSION,
        "corrections_count": cal.corrections.len(),
        "calibration_path": cal_path.to_string_lossy(),
        "canonical_skillsets": CANONICAL_SKILLSETS,
        "map": map_info,
    })
}
