use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::Utc;
use rayon::prelude::*;
use regex::Regex;
use rosu_pp::any::DifficultyAttributes;
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::coach_engine::CoachContext;
use crate::pp_mods::{
    self, mods_to_legacy_bits, normalize_mods, py_round, reverse_sql_bounds, round1, round2,
    round3, BeatmapBaseRow, ModStats,
};

pub const FEATURE_SCHEMA_VER: i64 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BeatmapFeatures {
    pub md5: String,
    pub schema_ver: i64,
    pub obj_count: i64,
    pub stream_ratio: f64,
    pub burst_ratio: f64,
    pub spaced_stream_ratio: f64,
    pub cutstream_ratio: f64,
    pub max_stream_len: i64,
    pub jump_ratio: f64,
    pub cross_screen_ratio: f64,
    pub jump_spacing_px: f64,
    pub jump_spacing_p90_px: f64,
    pub sharp_angle_ratio: f64,
    pub flow_ratio: f64,
    pub slider_ratio: f64,
    pub short_slider_ratio: f64,
    pub repeat_slider_ratio: f64,
    pub sv_med: f64,
    pub sv_changes_per_min: f64,
    pub rhythm_complexity: f64,
    pub bpm_changes: i64,
    pub density_ops: f64,
    pub drain_ratio: f64,
    pub aim_share: f64,
    pub speed_share: f64,
    pub slider_factor: f64,
    pub aim_slider_weight: f64,
    pub speed_note_ratio: f64,
    pub strain_concentration: f64,
}

impl Default for BeatmapFeatures {
    fn default() -> Self {
        Self {
            md5: String::new(),
            schema_ver: FEATURE_SCHEMA_VER,
            obj_count: 0,
            stream_ratio: 0.0,
            burst_ratio: 0.0,
            spaced_stream_ratio: 0.0,
            cutstream_ratio: 0.0,
            max_stream_len: 0,
            jump_ratio: 0.0,
            cross_screen_ratio: 0.0,
            jump_spacing_px: 0.0,
            jump_spacing_p90_px: 0.0,
            sharp_angle_ratio: 0.0,
            flow_ratio: 0.0,
            slider_ratio: 0.0,
            short_slider_ratio: 0.0,
            repeat_slider_ratio: 0.0,
            sv_med: 1.0,
            sv_changes_per_min: 0.0,
            rhythm_complexity: 0.0,
            bpm_changes: 0,
            density_ops: 0.0,
            drain_ratio: 1.0,
            aim_share: 0.5,
            speed_share: 0.5,
            slider_factor: 1.0,
            aim_slider_weight: 0.0,
            speed_note_ratio: 0.0,
            strain_concentration: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RosuProfile {
    pub aim_share: f64,
    pub speed_share: f64,
    pub slider_factor: f64,
    pub aim_slider_weight: f64,
    pub speed_note_ratio: f64,
    pub strain_concentration: f64,
}

impl Default for RosuProfile {
    fn default() -> Self {
        Self {
            aim_share: 0.5,
            speed_share: 0.5,
            slider_factor: 1.0,
            aim_slider_weight: 0.0,
            speed_note_ratio: 0.0,
            strain_concentration: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BmRow {
    pub md5: String,
    pub hash: String,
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
    pub od: f64,
    pub hp: f64,
    pub slider_mult: f64,
    pub length_ms: f64,
    pub total_objects: i64,
    pub status: i64,
}

impl BmRow {
    fn to_base_row(&self) -> BeatmapBaseRow {
        BeatmapBaseRow {
            md5: self.md5.clone(),
            hash: self.hash.clone(),
            star_rating: self.star_rating,
            ar: self.ar,
            cs: self.cs,
            od: self.od,
            hp: self.hp,
            bpm: self.bpm,
            length_ms: self.length_ms,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SimilarQuery {
    pub md5: String,
    pub seed_mods: String,
    pub target_mods: String,
    pub sr_mode: String,
    pub ranked_only: bool,
    pub same_mapper: bool,
    pub exclude_played: bool,
    pub limit: usize,
    pub offset: usize,
}

impl Default for SimilarQuery {
    fn default() -> Self {
        Self {
            md5: String::new(),
            seed_mods: "NM".to_string(),
            target_mods: "NM".to_string(),
            sr_mode: "exact".to_string(),
            ranked_only: false,
            same_mapper: false,
            exclude_played: false,
            limit: 18,
            offset: 0,
        }
    }
}

fn osu_path_for_hash(files_dir: &Path, file_hash: &str) -> Option<PathBuf> {
    if file_hash.len() < 3 {
        return None;
    }
    let p = files_dir
        .join(&file_hash[..1])
        .join(&file_hash[..2])
        .join(file_hash);
    if p.is_file() {
        Some(p)
    } else {
        None
    }
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = ((p.clamp(0.0, 1.0)) * ((sorted.len() - 1) as f64)).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn extract_rosu_profile_from_attrs(
    attrs: &rosu_pp::osu::OsuDifficultyAttributes,
    total_objects: i64,
) -> RosuProfile {
    let aim = attrs.aim.max(0.0);
    let speed = attrs.speed.max(0.0);
    let sum = (aim + speed).max(1e-6);
    let n_obj = (attrs.n_objects() as f64).max(total_objects as f64).max(1.0);
    let aim_share = (aim / sum).clamp(0.0, 1.0);
    let speed_share = (speed / sum).clamp(0.0, 1.0);
    let slider_factor = attrs.slider_factor.clamp(0.4, 1.0);
    let aim_slider_weight = attrs.aim_top_weighted_slider_factor.clamp(0.0, 1.0);
    let speed_note_ratio = (attrs.speed_note_count / n_obj).clamp(0.0, 1.0);
    let total_strains = (attrs.aim_difficult_strain_count + attrs.speed_difficult_strain_count).max(0.0);
    let strain_concentration = (total_strains / n_obj.sqrt()).clamp(0.0, 20.0) / 20.0;

    RosuProfile {
        aim_share,
        speed_share,
        slider_factor,
        aim_slider_weight,
        speed_note_ratio,
        strain_concentration,
    }
}

fn compute_rosu_mod_and_profile(
    osu_path: &Path,
    bm: &BmRow,
    mods_list: &[String],
) -> Option<(ModStats, RosuProfile)> {
    let rosu_bm = rosu_pp::Beatmap::from_path(osu_path).ok()?;
    if rosu_bm.check_suspicion().is_err() {
        return None;
    }
    let bits = mods_to_legacy_bits(mods_list);
    let diff = rosu_pp::Difficulty::new()
        .mods(bits)
        .lazer(true)
        .calculate(&rosu_bm);

    let profile = match &diff {
        DifficultyAttributes::Osu(o) => extract_rosu_profile_from_attrs(o, bm.total_objects),
        _ => RosuProfile::default(),
    };

    let mut attr_builder = rosu_bm.attributes();
    attr_builder.mods(bits);
    let raw_attrs = attr_builder.build();
    let clock = if raw_attrs.clock_rate() > 0.0 {
        raw_attrs.clock_rate()
    } else {
        1.0
    };
    let adj = raw_attrs.apply_clock_rate();

    let calc_pp = |acc: f64| -> f64 {
        let res = rosu_pp::Performance::new(diff.clone())
            .mods(bits)
            .lazer(true)
            .accuracy(acc)
            .calculate();
        round1(res.pp())
    };

    let sr_val = if mods_list.is_empty() && bm.star_rating > 0.0 {
        round3(bm.star_rating)
    } else {
        round3(diff.stars())
    };
    let stats = ModStats {
        sr: sr_val,
        ar: round2(adj.ar),
        cs: round2(f64::from(adj.cs)),
        od: round2(adj.od),
        hp: round2(f64::from(adj.hp)),
        bpm: round1(bm.bpm * clock),
        length_ms: if clock > 0.0 {
            round1(bm.length_ms / clock)
        } else {
            bm.length_ms
        },
        pp_95: calc_pp(95.0),
        pp_98: calc_pp(98.0),
        pp_99: calc_pp(99.0),
        pp_100: calc_pp(100.0),
        estimated: false,
    };

    Some((stats, profile))
}

#[derive(Debug, Clone, Copy)]
struct TimingPt {
    time: f64,
    beat_len: f64,
    uninherited: bool,
}

#[derive(Debug, Clone, Copy)]
struct ParsedHitObj {
    t: f64,
    x: f64,
    y: f64,
    is_slider: bool,
    slides: i32,
    pixel_len: f64,
}

/// Extract beat-relative mapping style & pattern DNA directly from a `.osu` file (plus base NM `rosu-pp` profile).
pub fn extract_osu_features(osu_path: &Path, bm: &BmRow) -> BeatmapFeatures {
    let mut feat = BeatmapFeatures {
        md5: bm.md5.clone(),
        schema_ver: FEATURE_SCHEMA_VER,
        ..Default::default()
    };

    let Ok(bytes) = fs::read(osu_path) else {
        return feat;
    };
    let text = String::from_utf8_lossy(&bytes);

    let mut section = "";
    let mut slider_mult = if bm.slider_mult > 0.1 {
        bm.slider_mult
    } else {
        1.4
    };
    let mut timing_pts: Vec<TimingPt> = Vec::new();
    let mut objs: Vec<ParsedHitObj> = Vec::new();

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
                            if parsed > 0.1 && parsed < 20.0 {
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
                let Ok(time) = p0.trim().parse::<f64>() else {
                    continue;
                };
                let Ok(beat_len) = p1.trim().parse::<f64>() else {
                    continue;
                };
                // 7th field (index 6) is uninherited flag (1 = red line, 0 = green SV line)
                let uninherited_field = parts.nth(4).and_then(|v| v.trim().parse::<i32>().ok());
                let uninherited = match uninherited_field {
                    Some(u) => u != 0 && beat_len > 0.0,
                    None => beat_len > 0.0,
                };
                timing_pts.push(TimingPt {
                    time,
                    beat_len,
                    uninherited,
                });
            }
            "[HitObjects]" => {
                let parts: Vec<&str> = s.split(',').collect();
                if parts.len() < 4 {
                    continue;
                }
                let Ok(ot) = parts[3].trim().parse::<i32>() else {
                    continue;
                };
                if (ot & 8) != 0 {
                    // Spinner
                    continue;
                }
                let (Ok(x), Ok(y), Ok(t)) = (
                    parts[0].trim().parse::<f64>(),
                    parts[1].trim().parse::<f64>(),
                    parts[2].trim().parse::<f64>(),
                ) else {
                    continue;
                };
                let is_slider = (ot & 2) != 0;
                let slides = if is_slider && parts.len() >= 7 {
                    parts[6].trim().parse::<i32>().unwrap_or(1).max(1)
                } else {
                    1
                };
                let pixel_len = if is_slider && parts.len() >= 8 {
                    parts[7].trim().parse::<f64>().unwrap_or(0.0).max(0.0)
                } else {
                    0.0
                };
                objs.push(ParsedHitObj {
                    t,
                    x,
                    y,
                    is_slider,
                    slides,
                    pixel_len,
                });
            }
            _ => {}
        }
    }

    let n = objs.len();
    feat.obj_count = n as i64;
    if n < 2 {
        return feat;
    }

    let default_bl = if bm.bpm > 10.0 {
        60_000.0 / bm.bpm
    } else {
        333.33
    };
    let mut red_lines: Vec<(f64, f64)> = Vec::new();
    let mut sv_lines: Vec<(f64, f64)> = Vec::new();
    let mut bpm_changes = 0i64;
    let mut last_bpm = 0.0_f64;

    for tp in &timing_pts {
        if tp.uninherited && tp.beat_len > 10.0 && tp.beat_len < 6000.0 {
            red_lines.push((tp.time, tp.beat_len));
            let cur_bpm = 60_000.0 / tp.beat_len;
            if last_bpm > 0.0 && (cur_bpm - last_bpm).abs() >= 4.0 {
                bpm_changes += 1;
            }
            last_bpm = cur_bpm;
        } else if !tp.uninherited && tp.beat_len < 0.0 {
            let sv = (-100.0 / tp.beat_len).clamp(0.1, 10.0);
            sv_lines.push((tp.time, sv));
        }
    }
    if red_lines.is_empty() {
        red_lines.push((0.0, default_bl));
    }

    let mut sv_changes = 0usize;
    let mut last_sv_val = 1.0_f64;
    for &(_, sv) in &sv_lines {
        if (sv - last_sv_val).abs() / last_sv_val.max(0.2) >= 0.18 {
            sv_changes += 1;
        }
        last_sv_val = sv;
    }

    let cs = if bm.cs > 0.0 { bm.cs } else { 4.0 };
    let radius = (54.4 - 4.48 * cs).max(12.0);

    let mut red_idx = 0usize;
    let mut sv_idx = 0usize;

    let mut stream_notes = 0usize;
    let mut burst_notes = 0usize;
    let mut spaced_stream_notes = 0usize;
    let mut cutstream_hits = 0usize;
    let mut max_stream_len = 0usize;
    let mut run_len = 0usize;
    let mut run_spaced = 0usize;
    let mut run_jump_like = 0usize;
    let mut run_sharp = 0usize;
    let mut run_flow = 0usize;
    let mut run_dist_sum = 0.0_f64;
    let mut run_jump_dists: Vec<f64> = Vec::new();
    let mut run_cross = 0usize;

    let mut jump_count = 0usize;
    let mut cross_screen_jumps = 0usize;
    let mut jump_dists: Vec<f64> = Vec::new();

    let mut angle_total = 0usize;
    let mut sharp_angles = 0usize;
    let mut flow_angles = 0usize;
    let mut prev_vec: Option<(f64, f64)> = None;

    let mut slider_count = 0usize;
    let mut short_sliders = 0usize;
    let mut repeat_sliders = 0usize;
    let mut sv_samples: Vec<f64> = Vec::new();

    let mut non_std_snaps = 0usize;
    let mut snap_transitions = 0usize;
    let mut last_snap_bucket: i32 = -1;
    let mut active_dt_ms = 0.0_f64;

    if objs[0].is_slider {
        slider_count += 1;
        if objs[0].slides > 1 {
            repeat_sliders += 1;
        }
    }

    for i in 1..n {
        let o0 = objs[i - 1];
        let o1 = objs[i];

        while red_idx + 1 < red_lines.len() && red_lines[red_idx + 1].0 <= o1.t + 2.0 {
            red_idx += 1;
        }
        while sv_idx + 1 < sv_lines.len() && sv_lines[sv_idx + 1].0 <= o1.t + 2.0 {
            sv_idx += 1;
        }
        let beat_len = red_lines[red_idx].1;
        let cur_sv = if !sv_lines.is_empty() && sv_lines[sv_idx].0 <= o1.t + 2.0 {
            sv_lines[sv_idx].1
        } else {
            1.0
        };

        if o1.is_slider {
            slider_count += 1;
            sv_samples.push(cur_sv);
            if o1.slides > 1 {
                repeat_sliders += 1;
            }
            let single_slide_beats = o1.pixel_len / (100.0 * slider_mult * cur_sv).max(1.0);
            if single_slide_beats <= 0.62 {
                short_sliders += 1;
            }
        }

        let dt = (o1.t - o0.t).max(0.0);
        if dt <= 2500.0 {
            active_dt_ms += dt;
        }
        let beats = dt / beat_len.max(40.0);
        let dx = o1.x - o0.x;
        let dy = o1.y - o0.y;
        let dist = dx.hypot(dy);

        // Classify snap bucket for rhythm complexity
        let snap_bucket = if beats < 0.19 {
            1 // 1/6 or 1/8
        } else if (0.19..=0.31).contains(&beats) {
            2 // 1/4
        } else if (0.31..=0.41).contains(&beats) {
            3 // 1/3
        } else if (0.41..=0.60).contains(&beats) {
            4 // 1/2
        } else if (0.60..=0.86).contains(&beats) {
            5 // 3/4
        } else if (0.86..=1.18).contains(&beats) {
            6 // 1/1
        } else {
            0 // break / slow
        };
        if matches!(snap_bucket, 1 | 3 | 5) {
            non_std_snaps += 1;
        }
        if snap_bucket > 0 && last_snap_bucket > 0 && snap_bucket != last_snap_bucket {
            snap_transitions += 1;
        }
        if snap_bucket > 0 {
            last_snap_bucket = snap_bucket;
        }

        // Angle analysis for non-overlapping consecutive moves within active rhythm
        let mut step_cos_a: Option<f64> = None;
        if dt <= beat_len * 1.15 && dist > 18.0 {
            if let Some((pvx, pvy)) = prev_vec {
                let plen = pvx.hypot(pvy);
                if plen > 18.0 {
                    let cos_a = ((dx * pvx + dy * pvy) / (dist * plen)).clamp(-1.0, 1.0);
                    step_cos_a = Some(cos_a);
                    angle_total += 1;
                    if cos_a < -0.50 {
                        sharp_angles += 1;
                    } else if cos_a > 0.35 {
                        flow_angles += 1;
                    }
                }
            }
            prev_vec = Some((dx, dy));
        } else if dt > beat_len * 1.4 {
            prev_vec = None;
        }

        // Beat-relative stream / burst detection (1/4 or 1/3 dense tapping, capped to plausible ms range).
        // Distinguish real streams/bursts from 1/3-beat or half-BPM alt-jump chains using per-run geometry.
        let is_fast_tap = (0.14..=0.34).contains(&beats) && (20.0..=185.0).contains(&dt);
        if is_fast_tap {
            run_len += 1;
            run_dist_sum += dist;
            if dist >= 1.85 * radius {
                run_spaced += 1;
            }
            if dist >= 3.1 * radius {
                run_jump_like += 1;
            }
            if dist >= 1.9 * radius {
                run_jump_dists.push(dist);
                if dist >= 270.0 {
                    run_cross += 1;
                }
            }
            if let Some(ca) = step_cos_a {
                if ca < -0.35 {
                    run_sharp += 1;
                } else if ca > 0.25 {
                    run_flow += 1;
                }
            }
        } else {
            if run_len > 0 {
                let avg_dist = run_dist_sum / (run_len as f64);
                let jump_like_frac = (run_jump_like as f64) / (run_len as f64);
                let is_alt_jumps = jump_like_frac >= 0.45
                    && (run_flow < run_sharp || avg_dist >= 2.8 * radius);
                if is_alt_jumps {
                    jump_count += run_jump_dists.len();
                    cross_screen_jumps += run_cross;
                    jump_dists.extend(run_jump_dists.iter().copied());
                } else if run_len >= 7 {
                    let run_notes = run_len + 1;
                    stream_notes += run_notes;
                    spaced_stream_notes += run_spaced;
                    cutstream_hits += run_jump_like;
                    if run_notes > max_stream_len {
                        max_stream_len = run_notes;
                    }
                } else if run_len >= 2 {
                    burst_notes += run_len + 1;
                }
                run_len = 0;
                run_spaced = 0;
                run_jump_like = 0;
                run_sharp = 0;
                run_flow = 0;
                run_dist_sum = 0.0;
                run_jump_dists.clear();
                run_cross = 0;
            }

            // Beat-relative jump detection (1/2 beat or 3/4 beat with clear spacing)
            if (0.36..=0.85).contains(&beats) && dist >= 1.9 * radius {
                jump_count += 1;
                jump_dists.push(dist);
                if dist >= 270.0 {
                    cross_screen_jumps += 1;
                }
            }
        }
    }

    if run_len > 0 {
        let avg_dist = run_dist_sum / (run_len as f64);
        let jump_like_frac = (run_jump_like as f64) / (run_len as f64);
        let is_alt_jumps =
            jump_like_frac >= 0.45 && (run_flow < run_sharp || avg_dist >= 2.8 * radius);
        if is_alt_jumps {
            jump_count += run_jump_dists.len();
            cross_screen_jumps += run_cross;
            jump_dists.extend(run_jump_dists.iter().copied());
        } else if run_len >= 7 {
            let run_notes = run_len + 1;
            stream_notes += run_notes;
            spaced_stream_notes += run_spaced;
            cutstream_hits += run_jump_like;
            if run_notes > max_stream_len {
                max_stream_len = run_notes;
            }
        } else if run_len >= 2 {
            burst_notes += run_len + 1;
        }
    }

    jump_dists.sort_by(|a, b| a.total_cmp(b));
    sv_samples.sort_by(|a, b| a.total_cmp(b));

    let nf = n as f64;
    let total_span_ms = (objs[n - 1].t - objs[0].t).max(1000.0);
    let drain_sec = (active_dt_ms / 1000.0).max(5.0);
    let total_min = (total_span_ms / 60_000.0).max(0.25);

    feat.stream_ratio = round4_local(stream_notes as f64 / nf);
    feat.burst_ratio = round4_local(burst_notes as f64 / nf);
    feat.spaced_stream_ratio = round4_local(spaced_stream_notes as f64 / nf);
    feat.cutstream_ratio = round4_local(cutstream_hits as f64 / nf);
    feat.max_stream_len = max_stream_len as i64;
    feat.jump_ratio = round4_local(jump_count as f64 / nf);
    feat.cross_screen_ratio = round4_local(cross_screen_jumps as f64 / nf);
    feat.jump_spacing_px = round1(percentile_sorted(&jump_dists, 0.50));
    feat.jump_spacing_p90_px = round1(percentile_sorted(&jump_dists, 0.90));
    feat.sharp_angle_ratio = if angle_total > 0 {
        round4_local(sharp_angles as f64 / angle_total as f64)
    } else {
        0.0
    };
    feat.flow_ratio = if angle_total > 0 {
        round4_local(flow_angles as f64 / angle_total as f64)
    } else {
        0.0
    };
    feat.slider_ratio = round4_local(slider_count as f64 / nf);
    feat.short_slider_ratio = if slider_count > 0 {
        round4_local(short_sliders as f64 / slider_count as f64)
    } else {
        0.0
    };
    feat.repeat_slider_ratio = if slider_count > 0 {
        round4_local(repeat_sliders as f64 / slider_count as f64)
    } else {
        0.0
    };
    feat.sv_med = if sv_samples.is_empty() {
        1.0
    } else {
        round3(percentile_sorted(&sv_samples, 0.50))
    };
    feat.sv_changes_per_min = round2(sv_changes as f64 / total_min);
    let non_std_share = non_std_snaps as f64 / nf;
    let trans_share = snap_transitions as f64 / nf;
    feat.rhythm_complexity = round4_local((non_std_share * 1.8 + trans_share * 0.55).clamp(0.0, 1.5));
    feat.bpm_changes = bpm_changes;
    feat.density_ops = round2(nf / drain_sec);
    feat.drain_ratio = round3((active_dt_ms / total_span_ms).clamp(0.1, 1.0));

    // Enrich with base NM rosu-pp difficulty profile
    if let Some((_, prof)) = compute_rosu_mod_and_profile(osu_path, bm, &[]) {
        feat.aim_share = round4_local(prof.aim_share);
        feat.speed_share = round4_local(prof.speed_share);
        feat.slider_factor = round4_local(prof.slider_factor);
        feat.aim_slider_weight = round4_local(prof.aim_slider_weight);
        feat.speed_note_ratio = round4_local(prof.speed_note_ratio);
        feat.strain_concentration = round4_local(prof.strain_concentration);
    }

    feat
}

fn round4_local(v: f64) -> f64 {
    py_round(v, 4)
}

fn load_features_batch(conn: &Connection, md5s: &[String]) -> HashMap<String, BeatmapFeatures> {
    let mut out = HashMap::new();
    if md5s.is_empty() {
        return out;
    }
    for chunk in md5s.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT md5, schema_ver, obj_count, stream_ratio, burst_ratio, spaced_stream_ratio,
                    cutstream_ratio, max_stream_len, jump_ratio, cross_screen_ratio,
                    jump_spacing_px, jump_spacing_p90_px, sharp_angle_ratio, flow_ratio,
                    slider_ratio, short_slider_ratio, repeat_slider_ratio, sv_med,
                    sv_changes_per_min, rhythm_complexity, bpm_changes, density_ops, drain_ratio,
                    aim_share, speed_share, slider_factor, aim_slider_weight, speed_note_ratio,
                    strain_concentration
             FROM beatmap_features
             WHERE schema_ver = ? AND md5 IN ({ph})"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let mut p: Vec<SqlValue> = Vec::with_capacity(1 + chunk.len());
        p.push(SqlValue::Integer(FEATURE_SCHEMA_VER));
        for m in chunk {
            p.push(SqlValue::Text(m.clone()));
        }
        if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
            Ok(BeatmapFeatures {
                md5: r.get(0)?,
                schema_ver: r.get(1)?,
                obj_count: r.get(2)?,
                stream_ratio: r.get(3)?,
                burst_ratio: r.get(4)?,
                spaced_stream_ratio: r.get(5)?,
                cutstream_ratio: r.get(6)?,
                max_stream_len: r.get(7)?,
                jump_ratio: r.get(8)?,
                cross_screen_ratio: r.get(9)?,
                jump_spacing_px: r.get(10)?,
                jump_spacing_p90_px: r.get(11)?,
                sharp_angle_ratio: r.get(12)?,
                flow_ratio: r.get(13)?,
                slider_ratio: r.get(14)?,
                short_slider_ratio: r.get(15)?,
                repeat_slider_ratio: r.get(16)?,
                sv_med: r.get(17)?,
                sv_changes_per_min: r.get(18)?,
                rhythm_complexity: r.get(19)?,
                bpm_changes: r.get(20)?,
                density_ops: r.get(21)?,
                drain_ratio: r.get(22)?,
                aim_share: r.get(23)?,
                speed_share: r.get(24)?,
                slider_factor: r.get(25)?,
                aim_slider_weight: r.get(26)?,
                speed_note_ratio: r.get(27)?,
                strain_concentration: r.get(28)?,
            })
        }) {
            for f in rows.flatten() {
                out.insert(f.md5.clone(), f);
            }
        };
    }
    out
}

fn save_features_batch(conn: &Connection, items: &[BeatmapFeatures]) {
    if items.is_empty() {
        return;
    }
    let now_iso = Utc::now().to_rfc3339();
    if let Ok(tx) = conn.unchecked_transaction() {
        if let Ok(mut stmt) = tx.prepare(
            "INSERT OR REPLACE INTO beatmap_features (
                md5, schema_ver, obj_count, stream_ratio, burst_ratio, spaced_stream_ratio,
                cutstream_ratio, max_stream_len, jump_ratio, cross_screen_ratio,
                jump_spacing_px, jump_spacing_p90_px, sharp_angle_ratio, flow_ratio,
                slider_ratio, short_slider_ratio, repeat_slider_ratio, sv_med,
                sv_changes_per_min, rhythm_complexity, bpm_changes, density_ops, drain_ratio,
                aim_share, speed_share, slider_factor, aim_slider_weight, speed_note_ratio,
                strain_concentration, updated_at
             ) VALUES (
                ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
             )",
        ) {
            for f in items {
                let _ = stmt.execute(params![
                    f.md5,
                    f.schema_ver,
                    f.obj_count,
                    f.stream_ratio,
                    f.burst_ratio,
                    f.spaced_stream_ratio,
                    f.cutstream_ratio,
                    f.max_stream_len,
                    f.jump_ratio,
                    f.cross_screen_ratio,
                    f.jump_spacing_px,
                    f.jump_spacing_p90_px,
                    f.sharp_angle_ratio,
                    f.flow_ratio,
                    f.slider_ratio,
                    f.short_slider_ratio,
                    f.repeat_slider_ratio,
                    f.sv_med,
                    f.sv_changes_per_min,
                    f.rhythm_complexity,
                    f.bpm_changes,
                    f.density_ops,
                    f.drain_ratio,
                    f.aim_share,
                    f.speed_share,
                    f.slider_factor,
                    f.aim_slider_weight,
                    f.speed_note_ratio,
                    f.strain_concentration,
                    &now_iso,
                ]);
            }
        }
        let _ = tx.commit();
    }
}

fn load_collections_batch(conn: &Connection, md5s: &[String]) -> HashMap<String, Vec<String>> {
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    if md5s.is_empty() {
        return out;
    }
    for chunk in md5s.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT md5, collection_name FROM beatmap_collections
             WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'
               AND md5 IN ({ph})
             ORDER BY tag_rank ASC, collection_name ASC"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for (m, c) in rows.flatten() {
                    out.entry(m).or_default().push(c);
                }
            }
        }
    }
    out
}

fn load_best_scores_batch(conn: &Connection, md5s: &[String]) -> HashMap<String, Value> {
    let mut out: HashMap<String, Value> = HashMap::new();
    if md5s.is_empty() {
        return out;
    }
    for chunk in md5s.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT md5, score_id, acc, nmiss, mods, grade, pp, date_utc
             FROM scores
             WHERE source = 'local' AND md5 IN ({ph})
             ORDER BY acc DESC, nmiss ASC, date_utc DESC"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    json!({
                        "score_id": r.get::<_, String>(1)?,
                        "acc": round2(r.get::<_, Option<f64>>(2)?.unwrap_or(0.0)),
                        "nmiss": r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                        "mods": r.get::<_, Option<String>>(4)?.unwrap_or_else(|| "NM".to_string()),
                        "grade": r.get::<_, Option<String>>(5)?.unwrap_or_else(|| "A".to_string()),
                        "pp": r.get::<_, Option<f64>>(6)?,
                        "date_utc": r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    }),
                ))
            }) {
                for (md5, val) in rows.flatten() {
                    out.entry(md5).or_insert(val);
                }
            }
        }
    }
    out
}

fn fetch_bm_row(conn: &Connection, md5: &str) -> rusqlite::Result<Option<BmRow>> {
    conn.query_row(
        "SELECT md5, hash, online_id, set_online_id, artist, title, diff_name, creator,
                star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, status
         FROM beatmaps WHERE md5 = ?",
        [md5],
        row_to_bm,
    )
    .optional()
}

fn row_to_bm(r: &rusqlite::Row<'_>) -> rusqlite::Result<BmRow> {
    Ok(BmRow {
        md5: r.get(0)?,
        hash: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        online_id: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        set_online_id: r.get::<_, Option<i64>>(3)?.unwrap_or(-1),
        artist: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
        title: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
        diff_name: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
        creator: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
        star_rating: r.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
        bpm: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
        ar: r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
        cs: r.get::<_, Option<f64>>(11)?.unwrap_or(4.0),
        od: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
        hp: r.get::<_, Option<f64>>(13)?.unwrap_or(0.0),
        slider_mult: r.get::<_, Option<f64>>(14)?.unwrap_or(1.4),
        length_ms: r.get::<_, Option<f64>>(15)?.unwrap_or(0.0),
        total_objects: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
        status: r.get::<_, Option<i64>>(17)?.unwrap_or(0),
    })
}

/// Extract `(beatmap_id_opt, beatmapset_id_opt)` if user pasted an osu! URL or raw numeric ID.
pub fn parse_beatmap_query_ids(raw: &str) -> (Option<i64>, Option<i64>) {
    static SET_AND_BM_RE: OnceLock<Regex> = OnceLock::new();
    static BM_ONLY_RE: OnceLock<Regex> = OnceLock::new();
    static SET_ONLY_RE: OnceLock<Regex> = OnceLock::new();
    static DIGITS_RE: OnceLock<Regex> = OnceLock::new();

    let s = raw.trim();
    if s.is_empty() {
        return (None, None);
    }

    let re_set_bm = SET_AND_BM_RE
        .get_or_init(|| Regex::new(r"(?i)beatmapsets/(\d+)#[a-z]+/(\d+)").unwrap());
    if let Some(c) = re_set_bm.captures(s) {
        let sid = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok());
        let bid = c.get(2).and_then(|m| m.as_str().parse::<i64>().ok());
        return (bid, sid);
    }

    let re_bm = BM_ONLY_RE
        .get_or_init(|| Regex::new(r"(?i)(?:beatmaps|b)/(\d+)").unwrap());
    if let Some(c) = re_bm.captures(s) {
        let bid = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok());
        return (bid, None);
    }

    let re_set = SET_ONLY_RE
        .get_or_init(|| Regex::new(r"(?i)(?:beatmapsets|s)/(\d+)").unwrap());
    if let Some(c) = re_set.captures(s) {
        let sid = c.get(1).and_then(|m| m.as_str().parse::<i64>().ok());
        return (None, sid);
    }

    let re_digits = DIGITS_RE.get_or_init(|| Regex::new(r"^\d{1,10}$").unwrap());
    if re_digits.is_match(s) {
        if let Ok(id) = s.parse::<i64>() {
            return (Some(id), Some(id));
        }
    }

    (None, None)
}

/// Fast local library search by title, artist, difficulty name, mapper, beatmap ID, beatmapset ID, URL, or MD5.
pub fn search_beatmaps(conn: &Connection, query: &str, limit: usize) -> Result<Value, String> {
    let lim = limit.clamp(1, 50);
    let q = query.trim();
    if q.is_empty() {
        return Ok(json!({ "query": q, "items": [] }));
    }

    let is_md5 = q.len() == 32 && q.chars().all(|c| c.is_ascii_hexdigit());
    let (bm_id_opt, set_id_opt) = parse_beatmap_query_ids(q);
    let is_url = q.to_lowercase().contains("osu.ppy.sh");

    let mut rows: Vec<BmRow> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if is_md5 {
        if let Some(bm) = fetch_bm_row(conn, &q.to_lowercase()).map_err(|e| e.to_string())? {
            seen.insert(bm.md5.clone());
            rows.push(bm);
        }
    }

    if let Some(bid) = bm_id_opt {
        if let Ok(mut stmt) = conn.prepare(
            "SELECT md5, hash, online_id, set_online_id, artist, title, diff_name, creator,
                    star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, status
             FROM beatmaps WHERE online_id = ? ORDER BY star_rating DESC LIMIT ?",
        ) {
            if let Ok(iter) = stmt.query_map(params![bid, lim as i64], row_to_bm) {
                for bm in iter.flatten() {
                    if seen.insert(bm.md5.clone()) {
                        rows.push(bm);
                    }
                }
            }
        }
    }

    if rows.len() < lim {
        if let Some(sid) = set_id_opt {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT md5, hash, online_id, set_online_id, artist, title, diff_name, creator,
                        star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, status
                 FROM beatmaps WHERE set_online_id = ? ORDER BY star_rating DESC LIMIT ?",
            ) {
                if let Ok(iter) = stmt.query_map(params![sid, lim as i64], row_to_bm) {
                    for bm in iter.flatten() {
                        if seen.insert(bm.md5.clone()) {
                            rows.push(bm);
                        }
                    }
                }
            }
        }
    }

    if !is_url && !is_md5 && rows.len() < lim {
        let tokens: Vec<String> = q
            .split_whitespace()
            .filter(|t| !t.is_empty())
            .take(6)
            .map(|t| format!("%{}%", t.to_lowercase()))
            .collect();
        if !tokens.is_empty() {
            let mut clauses = Vec::with_capacity(tokens.len());
            let mut sql_params: Vec<SqlValue> = Vec::new();
            for tok in &tokens {
                clauses.push(
                    "(LOWER(b.title) LIKE ? OR LOWER(b.artist) LIKE ? OR LOWER(b.diff_name) LIKE ? OR LOWER(b.creator) LIKE ?)",
                );
                sql_params.push(SqlValue::Text(tok.clone()));
                sql_params.push(SqlValue::Text(tok.clone()));
                sql_params.push(SqlValue::Text(tok.clone()));
                sql_params.push(SqlValue::Text(tok.clone()));
            }
            let q_prefix = format!("{}%", q.to_lowercase());
            let q_like = format!("%{}%", q.to_lowercase());
            sql_params.push(SqlValue::Text(q_prefix));
            sql_params.push(SqlValue::Text(q_like));
            sql_params.push(SqlValue::Integer((lim * 2) as i64));

            let sql = format!(
                "SELECT b.md5, b.hash, b.online_id, b.set_online_id, b.artist, b.title, b.diff_name, b.creator,
                        b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.slider_mult, b.length_ms, b.total_objects, b.status
                 FROM beatmaps b
                 WHERE {}
                 ORDER BY
                    CASE WHEN LOWER(b.title) LIKE ? THEN 0
                         WHEN LOWER(b.title) LIKE ? THEN 1
                         ELSE 2 END,
                    b.star_rating DESC
                 LIMIT ?",
                clauses.join(" AND ")
            );
            let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
            let iter = stmt
                .query_map(params_from_iter(sql_params.iter()), row_to_bm)
                .map_err(|e| e.to_string())?;
            for bm in iter.flatten() {
                if seen.insert(bm.md5.clone()) {
                    rows.push(bm);
                    if rows.len() >= lim {
                        break;
                    }
                }
            }
        }
    }

    rows.truncate(lim);
    let md5s: Vec<String> = rows.iter().map(|r| r.md5.clone()).collect();
    let cols_map = load_collections_batch(conn, &md5s);
    let best_map = load_best_scores_batch(conn, &md5s);

    let items: Vec<Value> = rows
        .into_iter()
        .map(|b| {
            let cols = cols_map.get(&b.md5).cloned().unwrap_or_default();
            let best = best_map.get(&b.md5).cloned().unwrap_or(Value::Null);
            json!({
                "md5": b.md5,
                "online_id": b.online_id,
                "set_online_id": b.set_online_id,
                "artist": b.artist,
                "title": b.title,
                "diff_name": b.diff_name,
                "creator": b.creator,
                "star_rating": round2(b.star_rating),
                "bpm": round1(b.bpm),
                "ar": round1(b.ar),
                "cs": round1(b.cs),
                "od": round1(b.od),
                "hp": round1(b.hp),
                "length_ms": b.length_ms,
                "status": b.status,
                "collections": cols.into_iter().take(3).collect::<Vec<_>>(),
                "best_play": best,
            })
        })
        .collect();

    Ok(json!({ "query": q, "items": items }))
}

/// Return recently played distinct local beatmaps for quick zero-typing selection.
pub fn recent_played_beatmaps(conn: &Connection, limit: usize) -> Result<Value, String> {
    let lim = limit.clamp(1, 20);
    let mut stmt = conn
        .prepare(
            "SELECT b.md5, b.hash, b.online_id, b.set_online_id, b.artist, b.title, b.diff_name, b.creator,
                    b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.slider_mult, b.length_ms, b.total_objects, b.status,
                    s.mods, s.acc, s.nmiss, s.date_utc
             FROM scores s
             JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.source = 'local' AND b.star_rating > 0.2
             ORDER BY s.date_utc DESC
             LIMIT 120",
        )
        .map_err(|e| e.to_string())?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut picks: Vec<(BmRow, String, f64, i64, String)> = Vec::new();
    let rows = stmt
        .query_map([], |r| {
            let bm = row_to_bm(r)?;
            let mods = r
                .get::<_, Option<String>>(18)?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "NM".to_string());
            let acc = r.get::<_, Option<f64>>(19)?.unwrap_or(0.0);
            let nmiss = r.get::<_, Option<i64>>(20)?.unwrap_or(0);
            let date_utc = r.get::<_, Option<String>>(21)?.unwrap_or_default();
            Ok((bm, mods, acc, nmiss, date_utc))
        })
        .map_err(|e| e.to_string())?;

    for item in rows.flatten() {
        if seen.insert(item.0.md5.clone()) {
            picks.push(item);
            if picks.len() >= lim {
                break;
            }
        }
    }

    let md5s: Vec<String> = picks.iter().map(|p| p.0.md5.clone()).collect();
    let cols_map = load_collections_batch(conn, &md5s);

    let items: Vec<Value> = picks
        .into_iter()
        .map(|(b, mods, acc, nmiss, date_utc)| {
            let (norm_mods, _) = normalize_mods(&mods);
            let cols = cols_map.get(&b.md5).cloned().unwrap_or_default();
            json!({
                "md5": b.md5,
                "online_id": b.online_id,
                "set_online_id": b.set_online_id,
                "artist": b.artist,
                "title": b.title,
                "diff_name": b.diff_name,
                "creator": b.creator,
                "star_rating": round2(b.star_rating),
                "bpm": round1(b.bpm),
                "ar": round1(b.ar),
                "cs": round1(b.cs),
                "od": round1(b.od),
                "hp": round1(b.hp),
                "length_ms": b.length_ms,
                "status": b.status,
                "last_mods": norm_mods,
                "last_acc": round2(acc),
                "last_misses": nmiss,
                "last_played": date_utc,
                "collections": cols.into_iter().take(2).collect::<Vec<_>>(),
            })
        })
        .collect();

    Ok(json!({ "items": items }))
}

fn gauss_sim(a: f64, b: f64, scale: f64) -> f64 {
    let d = (a - b) / scale.max(1e-6);
    (-0.5 * d * d).exp()
}

fn cosine_sim(a: &[f64], b: &[f64]) -> f64 {
    let mut dot = 0.0;
    let mut na = 0.0;
    let mut nb = 0.0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na < 1e-9 || nb < 1e-9 {
        return 0.5;
    }
    (dot / (na.sqrt() * nb.sqrt())).clamp(0.0, 1.0)
}

fn jaccard_tags(a: &[String], b: &[String]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 0.5;
    }
    let sa: HashSet<&str> = a.iter().map(String::as_str).collect();
    let sb: HashSet<&str> = b.iter().map(String::as_str).collect();
    let inter = sa.intersection(&sb).count() as f64;
    let uni = sa.union(&sb).count() as f64;
    if uni <= 0.0 {
        0.0
    } else {
        inter / uni
    }
}

fn bpm_proximity(a: f64, b: f64) -> f64 {
    let a = a.max(40.0);
    let b = b.max(40.0);
    let log_d = (a.ln() - b.ln()).abs();
    let direct = (-0.5 * (log_d / 0.11).powi(2)).exp();
    // Slight partial credit for exact double/half BPM (e.g. 100 BPM vs 200 BPM alt)
    let log_2 = ((a * 2.0).ln() - b.ln())
        .abs()
        .min((a.ln() - (b * 2.0).ln()).abs());
    let harmonic = 0.55 * (-0.5 * (log_2 / 0.06).powi(2)).exp();
    direct.max(harmonic)
}

struct EffectiveProfile {
    stats: ModStats,
    rosu: RosuProfile,
    clock_rate: f64,
    eff_radius: f64,
}

fn build_effective_profile(
    bm: &BmRow,
    feat: &BeatmapFeatures,
    mods_list: &[String],
    rosu_override: Option<(ModStats, RosuProfile)>,
    cached_mod_stats: Option<ModStats>,
) -> EffectiveProfile {
    let has_dt = mods_list.iter().any(|m| m == "DT");
    let clock_rate = if has_dt { 1.5 } else { 1.0 };

    let (stats, rosu) = if let Some((st, prof)) = rosu_override {
        (st, prof)
    } else if mods_list.is_empty() {
        let base_st = ModStats {
            sr: round3(bm.star_rating),
            ar: round2(bm.ar),
            cs: round2(bm.cs),
            od: round2(bm.od),
            hp: round2(bm.hp),
            bpm: round1(bm.bpm),
            length_ms: round1(bm.length_ms),
            pp_95: 0.0,
            pp_98: 0.0,
            pp_99: 0.0,
            pp_100: 0.0,
            estimated: false,
        };
        let prof = RosuProfile {
            aim_share: feat.aim_share,
            speed_share: feat.speed_share,
            slider_factor: feat.slider_factor,
            aim_slider_weight: feat.aim_slider_weight,
            speed_note_ratio: feat.speed_note_ratio,
            strain_concentration: feat.strain_concentration,
        };
        (base_st, prof)
    } else {
        let st = cached_mod_stats
            .unwrap_or_else(|| pp_mods::estimate_fallback_stats(&bm.to_base_row(), mods_list));
        let prof = RosuProfile {
            aim_share: feat.aim_share,
            speed_share: feat.speed_share,
            slider_factor: feat.slider_factor,
            aim_slider_weight: feat.aim_slider_weight,
            speed_note_ratio: feat.speed_note_ratio,
            strain_concentration: feat.strain_concentration,
        };
        (st, prof)
    };

    let eff_radius = (54.4 - 4.48 * stats.cs).max(10.0);
    EffectiveProfile {
        stats,
        rosu,
        clock_rate,
        eff_radius,
    }
}

fn score_similarity(
    seed_bm: &BmRow,
    seed_feat: &BeatmapFeatures,
    seed_eff: &EffectiveProfile,
    seed_cols: &[String],
    cand_bm: &BmRow,
    cand_feat: &BeatmapFeatures,
    cand_eff: &EffectiveProfile,
    cand_cols: &[String],
    sr_mode: &str,
    ctx: &CoachContext,
) -> (f64, Vec<String>) {
    // 1. Pattern DNA (42% weight)
    let seed_sp_med = seed_feat.jump_spacing_px / seed_eff.eff_radius;
    let cand_sp_med = cand_feat.jump_spacing_px / cand_eff.eff_radius;
    let seed_sp_p90 = seed_feat.jump_spacing_p90_px / seed_eff.eff_radius;
    let cand_sp_p90 = cand_feat.jump_spacing_p90_px / cand_eff.eff_radius;

    let seed_vec = [
        seed_feat.stream_ratio * 2.2,
        seed_feat.burst_ratio * 1.8,
        seed_feat.jump_ratio * 1.8,
        seed_feat.slider_ratio * 1.2,
        seed_feat.rhythm_complexity * 1.1,
        seed_feat.short_slider_ratio * 0.9,
    ];
    let cand_vec = [
        cand_feat.stream_ratio * 2.2,
        cand_feat.burst_ratio * 1.8,
        cand_feat.jump_ratio * 1.8,
        cand_feat.slider_ratio * 1.2,
        cand_feat.rhythm_complexity * 1.1,
        cand_feat.short_slider_ratio * 0.9,
    ];
    let pat_cos = cosine_sim(&seed_vec, &cand_vec);

    let pat_axes = [
        (gauss_sim(seed_feat.stream_ratio, cand_feat.stream_ratio, 0.14), 2.2),
        (gauss_sim(seed_feat.burst_ratio, cand_feat.burst_ratio, 0.12), 1.3),
        (
            gauss_sim(
                seed_feat.spaced_stream_ratio,
                cand_feat.spaced_stream_ratio,
                0.08,
            ),
            1.4,
        ),
        (
            gauss_sim(seed_feat.cutstream_ratio, cand_feat.cutstream_ratio, 0.05),
            0.9,
        ),
        (
            gauss_sim(
                ((seed_feat.max_stream_len + 1) as f64).ln(),
                ((cand_feat.max_stream_len + 1) as f64).ln(),
                0.95,
            ),
            1.0,
        ),
        (gauss_sim(seed_feat.jump_ratio, cand_feat.jump_ratio, 0.15), 2.0),
        (
            gauss_sim(
                seed_feat.cross_screen_ratio,
                cand_feat.cross_screen_ratio,
                0.08,
            ),
            1.1,
        ),
        (gauss_sim(seed_sp_med, cand_sp_med, 1.4), 1.4),
        (gauss_sim(seed_sp_p90, cand_sp_p90, 2.0), 1.0),
        (
            gauss_sim(seed_feat.sharp_angle_ratio, cand_feat.sharp_angle_ratio, 0.14),
            1.5,
        ),
        (gauss_sim(seed_feat.flow_ratio, cand_feat.flow_ratio, 0.15), 1.5),
        (gauss_sim(seed_feat.slider_ratio, cand_feat.slider_ratio, 0.15), 1.7),
        (
            gauss_sim(
                seed_feat.short_slider_ratio,
                cand_feat.short_slider_ratio,
                0.20,
            ),
            1.2,
        ),
        (
            gauss_sim(
                seed_feat.repeat_slider_ratio,
                cand_feat.repeat_slider_ratio,
                0.15,
            ),
            0.8,
        ),
        (
            gauss_sim(
                (seed_feat.sv_changes_per_min + 1.0).ln(),
                (cand_feat.sv_changes_per_min + 1.0).ln(),
                0.9,
            ),
            0.9,
        ),
        (
            gauss_sim(
                seed_feat.rhythm_complexity,
                cand_feat.rhythm_complexity,
                0.18,
            ),
            1.8,
        ),
    ];
    let pat_w_sum: f64 = pat_axes.iter().map(|(_, w)| *w).sum();
    let pat_axis_score: f64 = pat_axes.iter().map(|(s, w)| s * w).sum::<f64>() / pat_w_sum;
    let pattern_sim = 0.65 * pat_axis_score + 0.35 * pat_cos;

    // 2. rosu-pp Difficulty Profile (24% weight)
    let rosu_axes = [
        (
            gauss_sim(seed_eff.rosu.aim_share, cand_eff.rosu.aim_share, 0.10),
            2.6,
        ),
        (
            gauss_sim(
                seed_eff.rosu.slider_factor,
                cand_eff.rosu.slider_factor,
                0.055,
            ),
            1.8,
        ),
        (
            gauss_sim(
                seed_eff.rosu.aim_slider_weight,
                cand_eff.rosu.aim_slider_weight,
                0.14,
            ),
            1.3,
        ),
        (
            gauss_sim(
                seed_eff.rosu.speed_note_ratio,
                cand_eff.rosu.speed_note_ratio,
                0.12,
            ),
            2.0,
        ),
        (
            gauss_sim(
                seed_eff.rosu.strain_concentration,
                cand_eff.rosu.strain_concentration,
                0.14,
            ),
            1.1,
        ),
    ];
    let rosu_w_sum: f64 = rosu_axes.iter().map(|(_, w)| *w).sum();
    let rosu_sim = rosu_axes.iter().map(|(s, w)| s * w).sum::<f64>() / rosu_w_sum;

    // 3. Feel & Mechanics (22% weight)
    let target_sr = if sr_mode == "harder" {
        seed_eff.stats.sr + 0.45
    } else {
        seed_eff.stats.sr
    };
    let sr_scale = match sr_mode {
        "exact" => 0.36,
        "wide" => 0.72,
        "harder" => 0.42,
        _ => 1.80,
    };
    let sr_sim = gauss_sim(target_sr, cand_eff.stats.sr, sr_scale);
    let bpm_sim = bpm_proximity(seed_eff.stats.bpm, cand_eff.stats.bpm);
    let ar_sim = gauss_sim(seed_eff.stats.ar, cand_eff.stats.ar, 0.75);
    let cs_sim = gauss_sim(seed_eff.stats.cs, cand_eff.stats.cs, 0.75);
    let od_sim = gauss_sim(seed_eff.stats.od, cand_eff.stats.od, 1.25);

    let seed_dens = seed_feat.density_ops * seed_eff.clock_rate;
    let cand_dens = cand_feat.density_ops * cand_eff.clock_rate;
    let dens_sim = gauss_sim(seed_dens.max(0.5).ln(), cand_dens.max(0.5).ln(), 0.25);

    let seed_len = seed_eff.stats.length_ms.max(15_000.0);
    let cand_len = cand_eff.stats.length_ms.max(15_000.0);
    let len_sim = gauss_sim(seed_len.ln(), cand_len.ln(), 0.48);

    let sr_weight = if sr_mode == "any" { 0.45 } else { 2.0 };
    let mech_axes = [
        (sr_sim, sr_weight),
        (bpm_sim, 2.2),
        (ar_sim, 1.2),
        (cs_sim, 1.4),
        (od_sim, 0.6),
        (dens_sim, 1.4),
        (len_sim, 1.0),
    ];
    let mech_w_sum: f64 = mech_axes.iter().map(|(_, w)| *w).sum();
    let mech_sim = mech_axes.iter().map(|(s, w)| s * w).sum::<f64>() / mech_w_sum;

    // 4. Skillset Tags & Mapper (12% weight)
    let tag_sim = jaccard_tags(seed_cols, cand_cols);
    let same_creator = !seed_bm.creator.is_empty()
        && seed_bm.creator.eq_ignore_ascii_case(&cand_bm.creator);
    let mapper_bonus = if same_creator { 0.03 } else { 0.0 };

    // Combine with a soft penalty if one map is heavy stream and the other is pure jump
    let archetype_mismatch =
        ((seed_feat.stream_ratio - cand_feat.stream_ratio).abs() > 0.28
            && (seed_eff.rosu.aim_share - cand_eff.rosu.aim_share).abs() > 0.16)
            || ((seed_feat.slider_ratio - cand_feat.slider_ratio).abs() > 0.34);
    let mismatch_penalty = if archetype_mismatch { 0.07 } else { 0.0 };

    let raw = (0.42 * pattern_sim + 0.24 * rosu_sim + 0.22 * mech_sim + 0.12 * tag_sim
        + mapper_bonus
        - mismatch_penalty)
        .clamp(0.0, 0.995);

    // Human-readable concise match tags (max 3)
    let mut scored_reasons: Vec<(f64, String)> = Vec::new();
    if seed_feat.stream_ratio >= 0.15 && cand_feat.stream_ratio >= 0.13 {
        if seed_feat.spaced_stream_ratio >= 0.05 && cand_feat.spaced_stream_ratio >= 0.04 {
            scored_reasons.push((0.96, ctx.t("be.similar.r_spaced_streams", &[])));
        } else {
            scored_reasons.push((0.94, ctx.t("be.similar.r_streams", &[])));
        }
    } else if seed_feat.burst_ratio >= 0.14 && cand_feat.burst_ratio >= 0.12 {
        scored_reasons.push((0.86, ctx.t("be.similar.r_bursts", &[])));
    }

    if seed_feat.jump_ratio >= 0.18 && cand_feat.jump_ratio >= 0.16 {
        if seed_feat.sharp_angle_ratio >= 0.26 && cand_feat.sharp_angle_ratio >= 0.24 {
            scored_reasons.push((0.92, ctx.t("be.similar.r_sharp_jumps", &[])));
        } else if seed_feat.cross_screen_ratio >= 0.06 && cand_feat.cross_screen_ratio >= 0.05 {
            scored_reasons.push((0.91, ctx.t("be.similar.r_wide_jumps", &[])));
        } else {
            scored_reasons.push((0.88, ctx.t("be.similar.r_jumps", &[])));
        }
    }

    if seed_feat.slider_ratio >= 0.36 && cand_feat.slider_ratio >= 0.32 {
        if seed_eff.rosu.slider_factor < 0.965 && cand_eff.rosu.slider_factor < 0.97 {
            scored_reasons.push((0.93, ctx.t("be.similar.r_slider_tech", &[])));
        } else if seed_feat.short_slider_ratio >= 0.45 && cand_feat.short_slider_ratio >= 0.40 {
            scored_reasons.push((0.87, ctx.t("be.similar.r_finger_control", &[])));
        }
    }

    if seed_feat.rhythm_complexity >= 0.30 && cand_feat.rhythm_complexity >= 0.26 {
        scored_reasons.push((0.90, ctx.t("be.similar.r_tech_rhythm", &[])));
    }

    if seed_feat.flow_ratio >= 0.38
        && cand_feat.flow_ratio >= 0.34
        && (seed_feat.flow_ratio - cand_feat.flow_ratio).abs() <= 0.12
    {
        scored_reasons.push((0.84, ctx.t("be.similar.r_flow_aim", &[])));
    }

    if seed_eff.stats.cs >= 4.8 && (seed_eff.stats.cs - cand_eff.stats.cs).abs() <= 0.6 {
        scored_reasons.push((0.83, ctx.t("be.similar.r_precision", &[])));
    }
    if seed_eff.stats.ar <= 8.6 && cand_eff.stats.ar <= 8.9 {
        scored_reasons.push((0.83, ctx.t("be.similar.r_reading", &[])));
    }
    if same_creator {
        scored_reasons.push((0.89, ctx.t("be.similar.r_same_mapper", &[])));
    }
    if (seed_eff.stats.bpm - cand_eff.stats.bpm).abs() <= 10.0 && cand_eff.stats.bpm > 0.0 {
        let bpm_s = format!("{}", cand_eff.stats.bpm.round() as i64);
        scored_reasons.push((0.76, ctx.t("be.similar.r_bpm", &[("bpm", &bpm_s)])));
    }
    if seed_len >= 210_000.0 && cand_len >= 190_000.0 {
        scored_reasons.push((0.79, ctx.t("be.similar.r_marathon", &[])));
    }

    scored_reasons.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut reasons = Vec::new();
    let mut seen_r = HashSet::new();
    for (_, r) in scored_reasons {
        if seen_r.insert(r.clone()) {
            reasons.push(r);
            if reasons.len() >= 3 {
                break;
            }
        }
    }

    (raw, reasons)
}

/// Find beatmaps in the local library most similar to a seed map by mapping style, pattern DNA, `rosu-pp` profile, and skillset.
pub fn find_similar_beatmaps(
    conn: &Connection,
    q: &SimilarQuery,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let seed_md5 = q.md5.trim();
    if seed_md5.is_empty() {
        return Err(ctx.t("be.similar.missing_seed", &[]));
    }

    let seed_bm = fetch_bm_row(conn, seed_md5)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| ctx.t("be.similar.seed_not_found", &[]))?;

    let (seed_mods_key, seed_mods_list) = normalize_mods(&q.seed_mods);
    let (target_mods_key, target_mods_list) = normalize_mods(&q.target_mods);
    let sr_mode = match q.sr_mode.as_str() {
        "exact" | "wide" | "harder" | "any" => q.sr_mode.as_str(),
        _ => "exact",
    };

    // 1. Seed features & effective modded profile
    let mut cached_feats = load_features_batch(conn, &[seed_bm.md5.clone()]);
    let mut newly_extracted: Vec<BeatmapFeatures> = Vec::new();
    let seed_feat = if let Some(f) = cached_feats.remove(&seed_bm.md5) {
        f
    } else if let Some(p) = osu_path_for_hash(&ctx.osu_files_dir, &seed_bm.hash) {
        let f = extract_osu_features(&p, &seed_bm);
        newly_extracted.push(f.clone());
        f
    } else {
        BeatmapFeatures {
            md5: seed_bm.md5.clone(),
            ..Default::default()
        }
    };

    let seed_rosu_override = if !seed_mods_list.is_empty() {
        osu_path_for_hash(&ctx.osu_files_dir, &seed_bm.hash)
            .and_then(|p| compute_rosu_mod_and_profile(&p, &seed_bm, &seed_mods_list))
    } else {
        None
    };
    let seed_mod_cached = if seed_rosu_override.is_none() && seed_mods_key != "NM" {
        pp_mods::compute_or_get_mod_stats_batch(
            conn,
            &ctx.osu_files_dir,
            &[seed_bm.to_base_row()],
            &seed_mods_key,
            1,
        )
        .remove(&seed_bm.md5)
    } else {
        None
    };
    let seed_eff = build_effective_profile(
        &seed_bm,
        &seed_feat,
        &seed_mods_list,
        seed_rosu_override,
        seed_mod_cached,
    );

    let seed_cols = load_collections_batch(conn, &[seed_bm.md5.clone()])
        .remove(&seed_bm.md5)
        .unwrap_or_default();

    // 2. Stage-1 SQLite candidate window
    let (eff_sr_lo, eff_sr_hi) = match sr_mode {
        "exact" => ((seed_eff.stats.sr - 0.50).max(0.5), seed_eff.stats.sr + 0.50),
        "wide" => ((seed_eff.stats.sr - 1.05).max(0.5), seed_eff.stats.sr + 1.05),
        "harder" => (seed_eff.stats.sr + 0.10, seed_eff.stats.sr + 1.05),
        _ => ((seed_eff.stats.sr - 2.60).max(0.5), seed_eff.stats.sr + 2.60),
    };
    let sql_bounds = reverse_sql_bounds(eff_sr_lo, eff_sr_hi, &target_mods_key, None);

    let mut where_parts = vec![
        "b.md5 != ?".to_string(),
        "b.star_rating >= ?".to_string(),
        "b.star_rating <= ?".to_string(),
        "b.total_objects >= 25".to_string(),
    ];
    let mut sql_params: Vec<SqlValue> = vec![
        SqlValue::Text(seed_bm.md5.clone()),
        SqlValue::Real(sql_bounds.base_sr_lo),
        SqlValue::Real(sql_bounds.base_sr_hi),
    ];

    if seed_bm.set_online_id > 0 {
        where_parts.push("b.set_online_id != ?".to_string());
        sql_params.push(SqlValue::Integer(seed_bm.set_online_id));
    }
    if q.ranked_only {
        where_parts.push("b.status IN (1, 2)".to_string());
    }
    if q.same_mapper && !seed_bm.creator.is_empty() {
        where_parts.push("LOWER(b.creator) = LOWER(?)".to_string());
        sql_params.push(SqlValue::Text(seed_bm.creator.clone()));
    }
    if q.exclude_played {
        where_parts.push(
            "NOT EXISTS (SELECT 1 FROM scores s WHERE s.md5 = b.md5 AND s.source = 'local')"
                .to_string(),
        );
    }

    let sql = format!(
        "SELECT b.md5, b.hash, b.online_id, b.set_online_id, b.artist, b.title, b.diff_name, b.creator,
                b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.slider_mult, b.length_ms, b.total_objects, b.status
         FROM beatmaps b
         WHERE {}
         LIMIT 6000",
        where_parts.join(" AND ")
    );

    let raw_cands: Vec<BmRow> = {
        let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let iter = stmt
            .query_map(params_from_iter(sql_params.iter()), row_to_bm)
            .map_err(|e| e.to_string())?;
        iter.flatten().collect()
    };

    let cand_md5s: Vec<String> = raw_cands.iter().map(|b| b.md5.clone()).collect();
    let cand_cols_map = load_collections_batch(conn, &cand_md5s);
    let existing_feats = load_features_batch(conn, &cand_md5s);

    // Fast coarse Stage-1 pre-ranking to select top ~220 diverse candidates for full .osu + rosu-pp DNA comparison
    let target_sr_mid = if sr_mode == "harder" {
        seed_eff.stats.sr + 0.45
    } else {
        seed_eff.stats.sr
    };
    let mut pre_scored: Vec<(f64, usize)> = raw_cands
        .iter()
        .enumerate()
        .map(|(idx, b)| {
            let est = if target_mods_key == "NM" {
                ModStats {
                    sr: b.star_rating,
                    ar: b.ar,
                    cs: b.cs,
                    od: b.od,
                    hp: b.hp,
                    bpm: b.bpm,
                    length_ms: b.length_ms,
                    pp_95: 0.0,
                    pp_98: 0.0,
                    pp_99: 0.0,
                    pp_100: 0.0,
                    estimated: true,
                }
            } else {
                pp_mods::estimate_fallback_stats(&b.to_base_row(), &target_mods_list)
            };
            let sr_s = gauss_sim(
                target_sr_mid,
                est.sr,
                if sr_mode == "any" { 1.9 } else { 0.65 },
            );
            let bpm_s = bpm_proximity(seed_eff.stats.bpm, est.bpm);
            let cs_s = gauss_sim(seed_eff.stats.cs, est.cs, 0.9);
            let ar_s = gauss_sim(seed_eff.stats.ar, est.ar, 0.9);
            let len_s = gauss_sim(
                seed_eff.stats.length_ms.max(15_000.0).ln(),
                est.length_ms.max(15_000.0).ln(),
                0.55,
            );
            let ccols = cand_cols_map.get(&b.md5).map(Vec::as_slice).unwrap_or(&[]);
            let tag_s = jaccard_tags(&seed_cols, ccols);

            let feat_s = if let Some(cf) = existing_feats.get(&b.md5) {
                let s_str = gauss_sim(seed_feat.stream_ratio, cf.stream_ratio, 0.16);
                let s_jmp = gauss_sim(seed_feat.jump_ratio, cf.jump_ratio, 0.16);
                let s_sl = gauss_sim(seed_feat.slider_ratio, cf.slider_ratio, 0.18);
                let s_aim = gauss_sim(seed_feat.aim_share, cf.aim_share, 0.12);
                0.30 * s_str + 0.25 * s_jmp + 0.20 * s_sl + 0.25 * s_aim
            } else {
                tag_s
            };

            let same_m = if !seed_bm.creator.is_empty()
                && seed_bm.creator.eq_ignore_ascii_case(&b.creator)
            {
                0.04
            } else {
                0.0
            };

            let coarse = 0.24 * sr_s
                + 0.20 * bpm_s
                + 0.10 * cs_s
                + 0.08 * ar_s
                + 0.06 * len_s
                + 0.14 * tag_s
                + 0.18 * feat_s
                + same_m;
            (coarse, idx)
        })
        .collect();

    pre_scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    // Keep top 220 unique beatmapsets (or maps if set_online_id <= 0) for Stage-2 full DNA + rosu-pp analysis
    let mut shortlist: Vec<BmRow> = Vec::with_capacity(220);
    let mut shortlist_sets: HashMap<i64, usize> = HashMap::new();
    for (_, idx) in pre_scored {
        let bm = &raw_cands[idx];
        if bm.set_online_id > 0 {
            let cnt = shortlist_sets.entry(bm.set_online_id).or_insert(0);
            if *cnt >= 2 {
                continue;
            }
            *cnt += 1;
        }
        shortlist.push(bm.clone());
        if shortlist.len() >= 220 {
            break;
        }
    }

    let shortlist_md5s: Vec<String> = shortlist.iter().map(|b| b.md5.clone()).collect();
    let cached_mod_map = if target_mods_key != "NM" {
        pp_mods::compute_or_get_mod_stats_batch(
            conn,
            &ctx.osu_files_dir,
            &shortlist.iter().map(BmRow::to_base_row).collect::<Vec<_>>(),
            &target_mods_key,
            0, // only read cache here; Stage 2 computes rosu-pp in parallel with rayon
        )
    } else {
        HashMap::new()
    };

    // 3. Stage-2 Parallel `.osu` DNA + `rosu-pp` scoring via rayon
    let files_dir = ctx.osu_files_dir.clone();
    let stage2_results: Vec<(BmRow, BeatmapFeatures, bool, EffectiveProfile, Option<ModStats>)> =
        shortlist
            .into_par_iter()
            .map(|bm| {
                let osu_path = osu_path_for_hash(&files_dir, &bm.hash);
                let (feat, was_new) = if let Some(cached) = existing_feats.get(&bm.md5) {
                    (cached.clone(), false)
                } else if let Some(ref p) = osu_path {
                    (extract_osu_features(p, &bm), true)
                } else {
                    (
                        BeatmapFeatures {
                            md5: bm.md5.clone(),
                            ..Default::default()
                        },
                        false,
                    )
                };

                let mut newly_computed_mod: Option<ModStats> = None;
                let rosu_override = if !target_mods_list.is_empty() {
                    if let Some(ref p) = osu_path {
                        let calc = compute_rosu_mod_and_profile(p, &bm, &target_mods_list);
                        if let Some((st, _)) = calc {
                            if !cached_mod_map
                                .get(&bm.md5)
                                .map(|m| !m.estimated)
                                .unwrap_or(false)
                            {
                                newly_computed_mod = Some(st);
                            }
                        }
                        calc
                    } else {
                        None
                    }
                } else {
                    None
                };

                let cached_st = cached_mod_map.get(&bm.md5).copied();
                let eff = build_effective_profile(
                    &bm,
                    &feat,
                    &target_mods_list,
                    rosu_override,
                    cached_st,
                );
                (bm, feat, was_new, eff, newly_computed_mod)
            })
            .collect();

    // Persist newly extracted features & newly computed mod stats in one batch
    let mut mod_to_save: Vec<(String, ModStats)> = Vec::new();
    for (bm, feat, was_new, _, new_mod) in &stage2_results {
        if *was_new {
            newly_extracted.push(feat.clone());
        }
        if let Some(st) = new_mod {
            mod_to_save.push((bm.md5.clone(), *st));
        }
    }
    save_features_batch(conn, &newly_extracted);
    if !mod_to_save.is_empty() && target_mods_key != "NM" {
        let now_iso = Utc::now().to_rfc3339();
        if let Ok(tx) = conn.unchecked_transaction() {
            if let Ok(mut stmt) = tx.prepare(
                "INSERT OR REPLACE INTO beatmap_mod_cache
                 (md5, mods_key, sr, ar, cs, od, hp, bpm, length_ms, pp_95, pp_98, pp_99, pp_100, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            ) {
                for (md5, st) in &mod_to_save {
                    let _ = stmt.execute(params![
                        md5,
                        &target_mods_key,
                        st.sr,
                        st.ar,
                        st.cs,
                        st.od,
                        st.hp,
                        st.bpm,
                        st.length_ms,
                        st.pp_95,
                        st.pp_98,
                        st.pp_99,
                        st.pp_100,
                        &now_iso,
                    ]);
                }
            }
            let _ = tx.commit();
        }
    }

    // Score & enforce exact effective SR bounds
    let mut ranked: Vec<(f64, BmRow, EffectiveProfile, Vec<String>, Vec<String>)> = Vec::new();
    for (bm, feat, _, eff, _) in stage2_results {
        if eff.stats.sr < eff_sr_lo - 0.15 || eff.stats.sr > eff_sr_hi + 0.15 {
            continue;
        }
        let ccols = cand_cols_map.get(&bm.md5).cloned().unwrap_or_default();
        let (sim, reasons) = score_similarity(
            &seed_bm,
            &seed_feat,
            &seed_eff,
            &seed_cols,
            &bm,
            &feat,
            &eff,
            &ccols,
            sr_mode,
            ctx,
        );
        ranked.push((sim, bm, eff, ccols, reasons));
    }

    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));

    // Deduplicate to max 1 diff per beatmapset
    let mut deduped = Vec::with_capacity(ranked.len());
    let mut seen_sets: HashSet<i64> = HashSet::new();
    for item in ranked {
        if item.1.set_online_id > 0 && !seen_sets.insert(item.1.set_online_id) {
            continue;
        }
        deduped.push(item);
    }

    let total_matches = deduped.len();
    let offset = q.offset.min(total_matches);
    let limit = q.limit.clamp(1, 60);
    let page: Vec<_> = deduped.into_iter().skip(offset).take(limit).collect();
    let has_more = offset + page.len() < total_matches;

    let page_md5s: Vec<String> = page.iter().map(|i| i.1.md5.clone()).collect();
    let best_plays = load_best_scores_batch(conn, &page_md5s);
    let seed_best = load_best_scores_batch(conn, &[seed_bm.md5.clone()])
        .remove(&seed_bm.md5)
        .unwrap_or(Value::Null);

    let seed_style_tags = summarize_seed_style(&seed_feat, &seed_eff, ctx);

    let items: Vec<Value> = page
        .into_iter()
        .map(|(sim, b, eff, cols, reasons)| {
            let pct = py_round(sim * 100.0, 0).clamp(1.0, 99.0) as i64;
            let best_play = best_plays.get(&b.md5).cloned().unwrap_or(Value::Null);
            let base_stats = if target_mods_key != "NM" {
                json!({
                    "sr": round2(b.star_rating),
                    "bpm": round1(b.bpm),
                    "ar": round1(b.ar),
                    "cs": round1(b.cs),
                    "od": round1(b.od),
                })
            } else {
                Value::Null
            };

            json!({
                "md5": b.md5,
                "online_id": b.online_id,
                "set_online_id": b.set_online_id,
                "artist": b.artist,
                "title": b.title,
                "diff_name": b.diff_name,
                "creator": b.creator,
                "mods": target_mods_key,
                "star_rating": round2(eff.stats.sr),
                "bpm": round1(eff.stats.bpm),
                "ar": round1(eff.stats.ar),
                "cs": round1(eff.stats.cs),
                "od": round1(eff.stats.od),
                "hp": round1(eff.stats.hp),
                "length_ms": eff.stats.length_ms,
                "status": b.status,
                "collection": cols.first().cloned().unwrap_or_default(),
                "collections": cols.into_iter().take(3).collect::<Vec<_>>(),
                "similarity_pct": pct,
                "reasons": reasons,
                "base_stats": base_stats,
                "best_play": best_play,
            })
        })
        .collect();

    let seed_base_stats = if seed_mods_key != "NM" {
        json!({
            "sr": round2(seed_bm.star_rating),
            "bpm": round1(seed_bm.bpm),
            "ar": round1(seed_bm.ar),
            "cs": round1(seed_bm.cs),
            "od": round1(seed_bm.od),
        })
    } else {
        Value::Null
    };

    let _ = shortlist_md5s;

    Ok(json!({
        "seed": {
            "md5": seed_bm.md5,
            "online_id": seed_bm.online_id,
            "set_online_id": seed_bm.set_online_id,
            "artist": seed_bm.artist,
            "title": seed_bm.title,
            "diff_name": seed_bm.diff_name,
            "creator": seed_bm.creator,
            "mods": seed_mods_key,
            "star_rating": round2(seed_eff.stats.sr),
            "bpm": round1(seed_eff.stats.bpm),
            "ar": round1(seed_eff.stats.ar),
            "cs": round1(seed_eff.stats.cs),
            "od": round1(seed_eff.stats.od),
            "hp": round1(seed_eff.stats.hp),
            "length_ms": seed_eff.stats.length_ms,
            "status": seed_bm.status,
            "collections": seed_cols.into_iter().take(4).collect::<Vec<_>>(),
            "style_tags": seed_style_tags,
            "base_stats": seed_base_stats,
            "best_play": seed_best,
        },
        "target_mods": target_mods_key,
        "sr_mode": sr_mode,
        "ranked_only": q.ranked_only,
        "same_mapper": q.same_mapper,
        "exclude_played": q.exclude_played,
        "total_matches": total_matches,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
        "export_collection_name": "*coach/similar",
        "items": items,
        "highlight": {
            "warn_ar_below": ctx.workout.warn_ar_below,
            "warn_cs_above": ctx.workout.warn_cs_above,
            "warn_cs_below": ctx.workout.warn_cs_below,
        }
    }))
}

fn summarize_seed_style(
    feat: &BeatmapFeatures,
    eff: &EffectiveProfile,
    ctx: &CoachContext,
) -> Vec<String> {
    let mut tags = Vec::new();
    if feat.stream_ratio >= 0.16 {
        if feat.spaced_stream_ratio >= 0.05 {
            tags.push(ctx.t("be.similar.r_spaced_streams", &[]));
        } else {
            tags.push(ctx.t("be.similar.r_streams", &[]));
        }
    } else if feat.burst_ratio >= 0.15 {
        tags.push(ctx.t("be.similar.r_bursts", &[]));
    }

    if feat.jump_ratio >= 0.18 {
        if feat.sharp_angle_ratio >= 0.26 {
            tags.push(ctx.t("be.similar.r_sharp_jumps", &[]));
        } else if feat.cross_screen_ratio >= 0.06 {
            tags.push(ctx.t("be.similar.r_wide_jumps", &[]));
        } else {
            tags.push(ctx.t("be.similar.r_jumps", &[]));
        }
    }

    if feat.slider_ratio >= 0.36 && eff.rosu.slider_factor < 0.965 {
        tags.push(ctx.t("be.similar.r_slider_tech", &[]));
    } else if feat.short_slider_ratio >= 0.45 && feat.slider_ratio >= 0.28 {
        tags.push(ctx.t("be.similar.r_finger_control", &[]));
    }

    if feat.rhythm_complexity >= 0.30 {
        tags.push(ctx.t("be.similar.r_tech_rhythm", &[]));
    } else if feat.flow_ratio >= 0.38 {
        tags.push(ctx.t("be.similar.r_flow_aim", &[]));
    }

    if eff.stats.cs >= 5.0 {
        tags.push(ctx.t("be.similar.r_precision", &[]));
    }
    if eff.stats.ar <= 8.5 {
        tags.push(ctx.t("be.similar.r_reading", &[]));
    }

    tags.truncate(4);
    tags
}
