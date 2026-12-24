use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::i18n;
use crate::settings;

pub const TAGGER_VERSION: &str = "4";
pub const CALIBRATION_SCHEMA_VERSION: u32 = 1;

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
        let r4 = |v: f64| (v * 10000.0).round() / 10000.0;
        let jump_denom = (sig.jump_count as f64).max(1.0);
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
            bpm_norm: r4(((input.bpm - 120.0) / 140.0).clamp(0.0, 1.0)),
        }
    }

    fn weighted_dist_sq(&self, other: &Self) -> f64 {
        let terms = [
            (self.stream_ratio - other.stream_ratio, 2.2),
            (self.burst_ratio - other.burst_ratio, 1.4),
            (self.spaced_stream_ratio - other.spaced_stream_ratio, 1.5),
            (self.long_stream_norm - other.long_stream_norm, 0.8),
            (self.cutstream_norm - other.cutstream_norm, 0.8),
            (self.alt_ratio - other.alt_ratio, 2.2),
            (self.jump_ratio - other.jump_ratio, 2.0),
            (self.cross_jump_norm - other.cross_jump_norm, 1.0),
            (self.sharp_ratio - other.sharp_ratio, 1.2),
            (self.slider_ratio - other.slider_ratio, 1.8),
            (self.bpm_norm - other.bpm_norm, 1.0),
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
    fs::read_to_string(path)
        .ok()
        .and_then(|txt| serde_json::from_str::<TaggerCalibration>(&txt).ok())
        .unwrap_or_default()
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

    // Keep at most the top 2 highest-priority community tags
    tags.truncate(2);
    tags
}

#[derive(Default)]
struct OsuGeometrySignals {
    stream_notes: usize,
    burst_notes: usize,
    long_streams: usize,
    spaced_stream_notes: usize,
    cutstream_hits: usize,
    alt_steps: usize,
    jump_count: usize,
    cross_screen_jumps: usize,
    sharp_angles: usize,
    slider_count: usize,
    obj_count: usize,
}

fn scan_osu_geometry(osu_path: &Path, cs: f64) -> Option<OsuGeometrySignals> {
    let bytes = fs::read(osu_path).ok()?;
    let text = String::from_utf8_lossy(&bytes);

    let mut objs: Vec<(f64, f64, f64, bool)> = Vec::new();
    let mut in_ho = false;

    for raw in text.lines() {
        let s = raw.trim().trim_start_matches('\u{feff}');
        if s.is_empty() {
            continue;
        }
        if s.starts_with('[') {
            in_ho = s == "[HitObjects]";
            continue;
        }
        if !in_ho {
            continue;
        }
        let mut parts = s.split(',');
        let Some(p0) = parts.next() else { continue };
        let Some(p1) = parts.next() else { continue };
        let Some(p2) = parts.next() else { continue };
        let Some(p3) = parts.next() else { continue };

        let ot: i32 = p3.trim().parse().ok()?;
        if (ot & 8) != 0 {
            continue;
        }
        let x: f64 = p0.trim().parse().ok()?;
        let y: f64 = p1.trim().parse().ok()?;
        let t: f64 = p2.trim().parse().ok()?;
        objs.push((t, x, y, (ot & 2) != 0));
    }

    let mut sig = OsuGeometrySignals {
        obj_count: objs.len(),
        ..Default::default()
    };

    let radius = (54.4 - 4.48 * cs).max(12.0);
    let mut run_len = 0usize;
    let mut run_spaced = 0usize;
    let mut run_jump_like = 0usize;
    let mut run_jumps = 0usize;
    let mut run_cross = 0usize;
    let mut run_sharp = 0usize;
    let mut run_flow = 0usize;
    let mut run_dist_sum = 0.0_f64;
    let mut prev_vec: Option<(f64, f64)> = None;

    for i in 1..sig.obj_count {
        let (t0, x0, y0, prev_is_sl) = objs[i - 1];
        let (t1, x1, y1, is_sl) = objs[i];
        if is_sl {
            sig.slider_count += 1;
        }
        let dt = t1 - t0;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let dist = dx.hypot(dy);

        let mut step_cos_a: Option<f64> = None;
        if let Some((pvx, pvy)) = prev_vec {
            if dist > 20.0 {
                let plen = pvx.hypot(pvy);
                if plen > 20.0 {
                    step_cos_a = Some(((dx * pvx + dy * pvy) / (dist * plen)).clamp(-1.0, 1.0));
                }
            }
        }

        if (20.0..=145.0).contains(&dt) {
            // Slider-originated fast transitions (e.g. 1/4 alt sliders at 110–145ms) are alt/slidertech,
            // NOT circle streams or bursts.
            if prev_is_sl {
                if run_len > 0 {
                    let avg_dist = run_dist_sum / (run_len as f64);
                    let jump_like_frac = (run_jump_like as f64) / (run_len as f64);
                    let is_alt_jumps = jump_like_frac >= 0.45
                        && (run_flow < run_sharp || avg_dist >= 2.8 * radius);
                    if is_alt_jumps {
                        sig.alt_steps += run_len;
                        sig.jump_count += run_jumps;
                        sig.cross_screen_jumps += run_cross;
                        sig.sharp_angles += run_sharp;
                    } else if run_len >= 8 {
                        sig.stream_notes += run_len + 1;
                        sig.spaced_stream_notes += run_spaced;
                        sig.cutstream_hits += run_jump_like;
                        if run_len >= 16 {
                            sig.long_streams += 1;
                        }
                    } else if run_len >= 3 {
                        if avg_dist <= 2.3 * radius {
                            sig.burst_notes += run_len + 1;
                        } else {
                            sig.alt_steps += run_len;
                        }
                    }
                    run_len = 0;
                    run_spaced = 0;
                    run_jump_like = 0;
                    run_jumps = 0;
                    run_cross = 0;
                    run_sharp = 0;
                    run_flow = 0;
                    run_dist_sum = 0.0;
                }
                if dt >= 85.0 && dist >= 1.6 * radius {
                    sig.alt_steps += 1;
                }
            } else {
                run_len += 1;
                run_dist_sum += dist;
                if dist >= 1.9 * radius {
                    run_spaced += 1;
                }
                if dist >= 2.2 * radius {
                    run_jumps += 1;
                    if dist >= 280.0 {
                        run_cross += 1;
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
            if run_len > 0 {
                let avg_dist = run_dist_sum / (run_len as f64);
                let jump_like_frac = (run_jump_like as f64) / (run_len as f64);
                let is_alt_jumps =
                    jump_like_frac >= 0.45 && (run_flow < run_sharp || avg_dist >= 2.8 * radius);
                if is_alt_jumps {
                    sig.alt_steps += run_len;
                    sig.jump_count += run_jumps;
                    sig.cross_screen_jumps += run_cross;
                    sig.sharp_angles += run_sharp;
                } else if run_len >= 8 {
                    sig.stream_notes += run_len + 1;
                    sig.spaced_stream_notes += run_spaced;
                    sig.cutstream_hits += run_jump_like;
                    if run_len >= 16 {
                        sig.long_streams += 1;
                    }
                } else if run_len >= 3 {
                    if avg_dist <= 2.3 * radius {
                        sig.burst_notes += run_len + 1;
                    } else {
                        sig.alt_steps += run_len;
                    }
                }
                run_len = 0;
                run_spaced = 0;
                run_jump_like = 0;
                run_jumps = 0;
                run_cross = 0;
                run_sharp = 0;
                run_flow = 0;
                run_dist_sum = 0.0;
            }

            let jump_dist_min = if prev_is_sl { 4.2 * radius } else { 3.3 * radius };
            if (110.0..=420.0).contains(&dt) && dist >= jump_dist_min {
                sig.jump_count += 1;
                if dist >= 280.0 {
                    sig.cross_screen_jumps += 1;
                }
                if let Some(cos_a) = step_cos_a {
                    if cos_a < -0.55 {
                        sig.sharp_angles += 1;
                    }
                }
                prev_vec = Some((dx, dy));
            } else {
                prev_vec = None;
            }
        }
    }

    if run_len > 0 {
        let avg_dist = run_dist_sum / (run_len as f64);
        let jump_like_frac = (run_jump_like as f64) / (run_len as f64);
        let is_alt_jumps =
            jump_like_frac >= 0.45 && (run_flow < run_sharp || avg_dist >= 2.8 * radius);
        if is_alt_jumps {
            sig.alt_steps += run_len;
            sig.jump_count += run_jumps;
            sig.cross_screen_jumps += run_cross;
            sig.sharp_angles += run_sharp;
        } else if run_len >= 8 {
            sig.stream_notes += run_len + 1;
            sig.spaced_stream_notes += run_spaced;
            sig.cutstream_hits += run_jump_like;
            if run_len >= 16 {
                sig.long_streams += 1;
            }
        } else if run_len >= 3 {
            if avg_dist <= 2.3 * radius {
                sig.burst_notes += run_len + 1;
            } else {
                sig.alt_steps += run_len;
            }
        }
    }

    Some(sig)
}

/// Fast portable heuristic classifier for a single osu!std beatmap (1-to-1 port of `_classify_single_map`).
pub fn classify_single_map(input: &TaggerMapInput, files_dir: &Path) -> Vec<String> {
    let dur_min = input.length_ms / 60000.0;
    let comm_tags = map_community_user_tags(&input.user_tags_json, input.bpm, dur_min);

    let mut modifiers: Vec<&'static str> = Vec::new();
    if dur_min >= 4.0 && input.total_objects >= 600 {
        modifiers.push("*consistency/marathon");
    }
    if input.cs >= 5.0 {
        modifiers.push("*precision/high cs");
    }
    if input.ar <= 8.5 && input.sr >= 4.5 {
        modifiers.push("*skillset/reading");
    }

    if !comm_tags.is_empty() {
        let mut out: Vec<String> = comm_tags.into_iter().map(String::from).collect();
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

    let mut tags: BTreeSet<&'static str> = BTreeSet::new();

    let sig = if input.bm_hash.len() >= 2 {
        let osu_path = files_dir
            .join(&input.bm_hash[..1])
            .join(&input.bm_hash[..2])
            .join(&input.bm_hash);
        if osu_path.exists() {
            scan_osu_geometry(&osu_path, input.cs).unwrap_or_default()
        } else {
            OsuGeometrySignals::default()
        }
    } else {
        OsuGeometrySignals::default()
    };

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

    let is_alt_dominant = (alt_ratio >= 0.16 && stream_ratio < 0.16)
        || (input.bpm >= 210.0
            && (jump_ratio >= 0.12 || slider_ratio >= 0.38)
            && stream_ratio < 0.14);

    if is_alt_dominant {
        tags.insert("*skillset/alt");
        if slider_ratio >= 0.38 {
            tags.insert("*tech/aim control");
            if slider_ratio >= 0.46 {
                tags.insert("*tech/slider tech");
            }
        } else if jump_ratio >= 0.30 {
            let sharp_thresh = 16usize.max((sig.jump_count as f64 * 0.25) as usize);
            if sig.sharp_angles >= sharp_thresh {
                tags.insert("*jumps/sharp");
            } else {
                tags.insert("*jumps/wide & geometric");
            }
        }
    } else {
        // Streams family
        if stream_ratio >= 0.14 || sig.stream_notes >= 90 {
            tags.insert("*streams/flow aim");
            let spaced_thresh = 24usize.max((sig.stream_notes as f64 * 0.22) as usize);
            if sig.spaced_stream_notes >= spaced_thresh {
                tags.insert("*streams/spaced streams");
            }
            if sig.long_streams >= 3 || sig.stream_notes >= 240 {
                tags.insert("*streams/stamina");
            }
            if input.bpm >= 200.0 {
                tags.insert("*streams/speed");
            }
            if sig.cutstream_hits >= 14 {
                tags.insert("*streams/cutstreams");
            }
        } else if burst_ratio >= 0.15 || sig.burst_notes >= 50 {
            tags.insert("*streams/bursts");
        }

        let is_stream_dominant =
            (stream_ratio >= 0.22 || sig.stream_notes >= 160) && sig.stream_notes >= sig.jump_count;

        // Jumps family (suppressed on clearly stream-dominant maps so stream maps don't pollute jumps)
        if !is_stream_dominant
            && (jump_ratio >= 0.20 || (sig.jump_count >= 75 && sig.jump_count > sig.stream_notes))
        {
            if sig.cross_screen_jumps >= 18 {
                tags.insert("*jumps/cross-screen");
            }
            let sharp_thresh = 16usize.max((sig.jump_count as f64 * 0.25) as usize);
            if sig.sharp_angles >= sharp_thresh {
                tags.insert("*jumps/sharp");
            } else if jump_ratio >= 0.24 {
                tags.insert("*jumps/wide & geometric");
            } else {
                tags.insert("*jumps/linear");
            }
            if dur_min >= 2.8 && sig.jump_count >= 160 {
                tags.insert("*jumps/stamina");
            }
        }

        // Tech family
        if slider_ratio >= 0.44 {
            tags.insert("*tech/slider tech");
        }
        if (0.08..=0.28).contains(&burst_ratio) && slider_ratio >= 0.32 {
            tags.insert("*tech/finger control");
        }
        if slider_ratio >= 0.34 && sig.sharp_angles >= 16 && !is_stream_dominant {
            tags.insert("*tech/aim control");
        }
    }

    // Cap geometry style tags to at most 2, then append up to 1 objective modifier (total max 3)
    let mut final_tags: Vec<String> = tags.into_iter().take(2).map(String::from).collect();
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
        } else if slider_ratio >= 0.35 {
            final_tags.push("*tech/aim control".to_string());
        } else {
            final_tags.push("*jumps/linear".to_string());
        }
    }

    final_tags
}

fn scan_map_signals(input: &TaggerMapInput, files_dir: &Path) -> OsuGeometrySignals {
    if input.bm_hash.len() >= 2 {
        let osu_path = files_dir
            .join(&input.bm_hash[..1])
            .join(&input.bm_hash[..2])
            .join(&input.bm_hash);
        if osu_path.exists() {
            return scan_osu_geometry(&osu_path, input.cs).unwrap_or_default();
        }
    }
    OsuGeometrySignals::default()
}

/// Apply user calibration (exact md5 override + Gaussian k-NN adaptation for similar maps).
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

    let base_tags = classify_single_map(input, files_dir);
    let Some(c) = cal else {
        return base_tags;
    };
    if c.corrections.is_empty() {
        return base_tags;
    }

    let sig = scan_map_signals(input, files_dir);
    let feat = TaggerFeatures::from_signals(&sig, input);

    let sigma = 0.28_f64;
    let two_sig2 = 2.0 * sigma * sigma;
    let mut total_w = 0.0_f64;
    let mut max_w = 0.0_f64;
    let mut votes: HashMap<&str, f64> = HashMap::new();
    let mut best_neighbor_tags: Option<&[String]> = None;

    for corr in &c.corrections {
        let d2 = feat.weighted_dist_sq(&corr.features);
        let w = (-d2 / two_sig2).exp();
        if w < 0.25 {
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
            let delta = if prev_set.contains(t) { 0.4 * w } else { w };
            *votes.entry(*t).or_insert(0.0) += delta;
        }
        for t in &prev_set {
            if !user_set.contains(t) {
                *votes.entry(*t).or_insert(0.0) -= w;
            }
        }
    }

    if max_w < 0.45 || total_w <= 0.0 {
        return base_tags;
    }

    let mut out: BTreeSet<String> = base_tags.into_iter().collect();
    for (tag, score_sum) in &votes {
        let norm = *score_sum / total_w;
        if norm >= 0.45 && is_canonical_skillset(tag) {
            out.insert((*tag).to_string());
        } else if norm <= -0.45 {
            out.remove(*tag);
        }
    }

    if out.is_empty() {
        if let Some(ntags) = best_neighbor_tags {
            for t in ntags {
                if is_canonical_skillset(t) {
                    out.insert(t.clone());
                }
            }
        }
    }

    if out.is_empty() {
        out.insert("*jumps/linear".to_string());
    }
    if out.len() > 3 {
        let mut ranked: Vec<(f64, String)> = out
            .into_iter()
            .map(|t| {
                let score = votes.get(t.as_str()).copied().unwrap_or(0.0);
                (score, t)
            })
            .collect();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        return ranked.into_iter().take(3).map(|(_, t)| t).collect();
    }

    out.into_iter().collect()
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
    let cal_opt = cal_path
        .map(load_calibration)
        .filter(|c| !c.corrections.is_empty());
    let exact_map: Option<HashMap<&str, &[String]>> = cal_opt.as_ref().map(|c| {
        c.corrections
            .iter()
            .map(|x| (x.md5.as_str(), x.user_tags.as_slice()))
            .collect()
    });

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

    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let mut touched_cols: HashSet<&str> = HashSet::new();
    for (md5, tags) in &results {
        for tag in tags {
            pairs.push((md5.as_str(), tag.as_str()));
            touched_cols.insert(tag.as_str());
        }
    }

    let tx = conn.unchecked_transaction()?;
    if overwrite_existing {
        tx.execute(
            "DELETE FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'",
            [],
        )?;
        tx.execute(
            "DELETE FROM collections WHERE is_coach_tag = 1 AND LOWER(name) NOT LIKE '*coach/%'",
            [],
        )?;
    }

    {
        let mut ins_bc = tx.prepare(
            "INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, ?)",
        )?;
        for (md5, col) in &pairs {
            ins_bc.execute(params![md5, col])?;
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
    let mut clean_tags: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for t in raw_user_tags {
        let trimmed = t.trim();
        if is_canonical_skillset(trimmed) && seen.insert(trimmed.to_string()) {
            clean_tags.push(trimmed.to_string());
        }
    }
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
    let stock_tags = classify_single_map(&input, files_dir);

    let now_iso = Utc::now().to_rfc3339();
    let mut cal = load_calibration(cal_path);
    cal.schema_version = CALIBRATION_SCHEMA_VERSION;
    cal.tagger_version = TAGGER_VERSION.to_string();
    cal.updated_at = now_iso.clone();

    if let Some(existing) = cal.corrections.iter_mut().find(|c| c.md5 == md5) {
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
                 ORDER BY collection_name ASC",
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
