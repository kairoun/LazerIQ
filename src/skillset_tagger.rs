use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;

use rayon::prelude::*;
use rusqlite::{params, Connection};
use serde_json::{json, Value};

use crate::i18n;

pub const TAGGER_VERSION: &str = "3";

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
) -> BTreeSet<&'static str> {
    let mut tags: BTreeSet<&'static str> = BTreeSet::new();
    let trimmed = user_tags_json.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return tags;
    }
    let Ok(raw_tags) = serde_json::from_str::<Vec<String>>(trimmed) else {
        return tags;
    };

    let mut has_generic_streams = false;
    let mut has_specific_streams = false;
    let mut has_generic_jumps = false;
    let mut has_specific_jumps = false;

    for raw in raw_tags {
        let t = raw.trim().to_lowercase();
        match t.as_str() {
            "streams/flow aim" => {
                tags.insert("*streams/flow aim");
                has_specific_streams = true;
            }
            "streams/spaced streams" => {
                tags.insert("*streams/spaced streams");
                has_specific_streams = true;
            }
            "streams/stamina" => {
                tags.insert("*streams/stamina");
                has_specific_streams = true;
            }
            "streams/speed" => {
                tags.insert("*streams/speed");
                has_specific_streams = true;
            }
            "streams/cutstreams" => {
                tags.insert("*streams/cutstreams");
                has_specific_streams = true;
            }
            "streams/bursts" => {
                tags.insert("*streams/bursts");
                has_specific_streams = true;
            }
            "skillset/streams" => {
                has_generic_streams = true;
            }
            "jumps/cross-screen" => {
                tags.insert("*jumps/cross-screen");
                has_specific_jumps = true;
            }
            "jumps/sharp" | "jumps/sharp angles" => {
                tags.insert("*jumps/sharp");
                has_specific_jumps = true;
            }
            "jumps/wide" | "jumps/geometric" | "jumps/wide & geometric" => {
                tags.insert("*jumps/wide & geometric");
                has_specific_jumps = true;
            }
            "jumps/linear" => {
                tags.insert("*jumps/linear");
                has_specific_jumps = true;
            }
            "jumps/stamina" => {
                tags.insert("*jumps/stamina");
                has_specific_jumps = true;
            }
            "skillset/jumps" | "jumps/aim" => {
                has_generic_jumps = true;
            }
            "tech/slider tech" | "tech/slidertech" => {
                tags.insert("*tech/slider tech");
            }
            "tech/finger control" => {
                tags.insert("*tech/finger control");
            }
            "tech/aim control" => {
                tags.insert("*tech/aim control");
            }
            "skillset/alt" => {
                tags.insert("*skillset/alt");
            }
            "skillset/reading"
            | "reading/low ar"
            | "reading/overlaps"
            | "reading/visually dense" => {
                tags.insert("*skillset/reading");
            }
            "skillset/precision" => {
                tags.insert("*precision/high cs");
            }
            "consistency/marathon" => {
                tags.insert("*consistency/marathon");
            }
            _ => {}
        }
    }

    if has_generic_streams && !has_specific_streams {
        tags.insert("*streams/flow aim");
        if bpm >= 200.0 {
            tags.insert("*streams/speed");
        }
        if dur_min >= 3.0 {
            tags.insert("*streams/stamina");
        }
    }
    if has_generic_jumps && !has_specific_jumps {
        tags.insert("*jumps/wide & geometric");
    }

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
    let mut tags: BTreeSet<&'static str> =
        map_community_user_tags(&input.user_tags_json, input.bpm, dur_min);
    let has_community_tags = !tags.is_empty();

    if dur_min >= 4.0 && input.total_objects >= 600 {
        tags.insert("*consistency/marathon");
    }
    if input.cs >= 5.0 {
        tags.insert("*precision/high cs");
    }
    if input.ar <= 8.5 && input.sr >= 4.5 {
        tags.insert("*skillset/reading");
    }

    if has_community_tags {
        return tags.into_iter().map(String::from).collect();
    }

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

    // Ensure every std map gets at least 1 sensible tag
    if tags.is_empty() {
        if sig.stream_notes >= sig.jump_count && sig.stream_notes > 0 {
            tags.insert("*streams/bursts");
        } else if slider_ratio >= 0.35 {
            tags.insert("*tech/aim control");
        } else {
            tags.insert("*jumps/linear");
        }
    }

    tags.into_iter().map(String::from).collect()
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

/// Classify local beatmaps into `*`-prefixed skillset collections inside SQLite only (never mutates `client.realm`).
pub fn tag_beatmaps_locally(
    conn: &Connection,
    files_dir: &Path,
    lang: Option<&str>,
    overwrite_existing: bool,
) -> rusqlite::Result<Value> {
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

    let results: Vec<(String, Vec<String>)> = if tasks.len() < 64 {
        tasks
            .iter()
            .map(|t| (t.md5.clone(), classify_single_map(t, files_dir)))
            .collect()
    } else {
        tasks
            .par_iter()
            .map(|t| (t.md5.clone(), classify_single_map(t, files_dir)))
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
        "message": i18n::t_lang(
            "be.tagger.tagged_msg",
            lang,
            &[("maps", &maps_fmt), ("cols", &cols_fmt)],
        ),
    }))
}
