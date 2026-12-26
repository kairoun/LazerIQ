use std::collections::{HashMap, HashSet};

use chrono::{Duration as ChronoDuration, Local, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::coach_engine::{
    self, CandPrefFeatures, CoachContext, FeedbackProfile, SimpleRng,
};
use crate::pp_mods::{
    self, py_round, round1, round2, BeatmapBaseRow, ModStats, ReverseSqlWorkoutFilter,
};
use crate::skillset_tagger;
use crate::sync::{format_python_isoformat, parse_iso_dt};

const FAMILY_KEY_MAP: &[(&str, &str)] = &[
    ("auto", "be.farm.fam_auto"),
    ("family:jumps", "be.farm.fam_jumps"),
    ("family:streams", "be.farm.fam_streams"),
    ("family:alt", "be.farm.fam_alt"),
    ("family:tech", "be.farm.fam_tech"),
    ("family:marathon", "be.farm.fam_marathon"),
];

pub fn get_farm_skillset_families(ctx: &CoachContext) -> Vec<Value> {
    FAMILY_KEY_MAP
        .iter()
        .map(|&(fid, tkey)| {
            json!({
                "id": fid,
                "label": ctx.t(tkey, &[]),
            })
        })
        .collect()
}

pub fn normalize_farm_skillset(skillset: Option<&str>) -> String {
    let raw = skillset.unwrap_or("").trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
        return "auto".to_string();
    }
    if FAMILY_KEY_MAP.iter().any(|&(fid, _)| fid == raw) {
        return raw.to_string();
    }
    if raw.starts_with('*') {
        raw.to_string()
    } else {
        format!("*{raw}")
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn skillset_requires_primary_rank(skillset_key: &str) -> bool {
    matches!(
        skillset_key,
        "family:streams" | "family:jumps" | "family:tech" | "family:alt"
    )
}

fn col_matches_farm_family(skillset_key: &str, col: &str) -> bool {
    match skillset_key {
        "family:jumps" => col.starts_with("*jumps/"),
        "family:streams" => col.starts_with("*streams/"),
        "family:tech" => col.starts_with("*tech/") || col == "*skillset/reading",
        "family:alt" => col == "*skillset/alt",
        "family:marathon" => col == "*consistency/marathon",
        _ => true,
    }
}

fn resolve_skillset_collections(
    conn: &Connection,
    skillset_key: &str,
    ctx: &CoachContext,
) -> (Option<Vec<String>>, String) {
    if skillset_key == "auto" {
        return (None, ctx.t("be.farm.fam_auto", &[]));
    }
    if skillset_key == "family:jumps" {
        let cols = query_distinct_cols(
            conn,
            "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*jumps/%'",
        );
        let list = if cols.is_empty() {
            vec![
                "*jumps/linear".to_string(),
                "*jumps/wide & geometric".to_string(),
                "*jumps/sharp".to_string(),
            ]
        } else {
            cols
        };
        return (Some(list), ctx.t("be.farm.fam_jumps", &[]));
    }
    if skillset_key == "family:streams" {
        let cols = query_distinct_cols(
            conn,
            "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*streams/%'",
        );
        let list = if cols.is_empty() {
            vec![
                "*streams/flow aim".to_string(),
                "*streams/bursts".to_string(),
                "*streams/stamina".to_string(),
                "*streams/speed".to_string(),
            ]
        } else {
            cols
        };
        return (Some(list), ctx.t("be.farm.fam_streams", &[]));
    }
    if skillset_key == "family:tech" {
        let cols = query_distinct_cols(
            conn,
            "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*tech/%' OR collection_name = '*skillset/reading'",
        );
        let list = if cols.is_empty() {
            vec![
                "*tech/aim control".to_string(),
                "*tech/slider tech".to_string(),
                "*tech/finger control".to_string(),
            ]
        } else {
            cols
        };
        return (Some(list), ctx.t("be.farm.fam_tech", &[]));
    }
    if skillset_key == "family:alt" {
        return (Some(vec!["*skillset/alt".to_string()]), ctx.t("be.farm.fam_alt", &[]));
    }
    if skillset_key == "family:marathon" {
        return (
            Some(vec!["*consistency/marathon".to_string()]),
            ctx.t("be.farm.fam_marathon", &[]),
        );
    }
    (
        Some(vec![skillset_key.to_string()]),
        ctx.localize_skillset(skillset_key),
    )
}

fn query_distinct_cols(conn: &Connection, sql: &str) -> Vec<String> {
    let Ok(mut stmt) = conn.prepare(sql) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

fn list_available_farm_skillsets(conn: &Connection, ctx: &CoachContext) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT bc.collection_name AS name, COUNT(DISTINCT b.md5) AS cnt
         FROM beatmap_collections bc
         JOIN beatmaps b ON b.md5 = bc.md5
         WHERE b.status IN (1, 2)
           AND bc.collection_name LIKE '*%'
           AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
           AND bc.collection_name NOT LIKE '*low-star%'
           AND bc.collection_name NOT LIKE '*other/%'
         GROUP BY bc.collection_name
         HAVING COUNT(DISTINCT b.md5) >= 3
         ORDER BY cnt DESC, name ASC",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) else {
        return Vec::new();
    };
    rows.flatten()
        .map(|(name, cnt)| {
            let lbl = ctx.localize_skillset(&name);
            json!({
                "id": name,
                "label": lbl,
                "ranked_count": cnt,
            })
        })
        .collect()
}

fn weighted_median(pairs: &[(f64, f64)], default: f64) -> f64 {
    if pairs.is_empty() {
        default
    } else {
        coach_engine::weighted_percentile(pairs, 50.0)
    }
}

#[derive(Debug, Clone)]
struct FormObs {
    md5: String,
    date_utc: String,
    acc: f64,
    nmiss: i64,
    rank_int: i64,
    mods: String,
    star_rating: f64,
    bpm: f64,
    ar: f64,
    cs: f64,
    od: f64,
    length_ms: f64,
}

#[derive(Debug, Clone)]
struct FarmForm {
    session_active: bool,
    session_plays: usize,
    week_plays: usize,
    window_label: String,
    session_phase: String,
    phase_label: String,
    hot_collections: Vec<Value>,
    sweet_sr: f64,
    sweet_bpm: f64,
    sweet_ar: f64,
    sweet_cs: f64,
    sweet_len_ms: f64,
    expected_acc: f64,
}

impl FarmForm {
    fn to_json(&self) -> Value {
        json!({
            "session_active": self.session_active,
            "session_plays": self.session_plays,
            "week_plays": self.week_plays,
            "window_label": self.window_label,
            "session_phase": self.session_phase,
            "phase_label": self.phase_label,
            "hot_collections": self.hot_collections,
            "sweet_sr": self.sweet_sr,
            "sweet_bpm": self.sweet_bpm,
            "sweet_ar": self.sweet_ar,
            "sweet_cs": self.sweet_cs,
            "sweet_len_ms": self.sweet_len_ms,
            "expected_acc": self.expected_acc,
        })
    }
}

fn query_score_obs(conn: &Connection, cutoff_iso: &str) -> Vec<FormObs> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT s.md5, s.date_utc, s.acc, s.nmiss, s.rank_int, s.mods,
                b.star_rating, b.bpm, b.ar, b.cs, b.od, b.length_ms
         FROM scores s
         JOIN beatmaps b ON b.md5 = s.md5
         WHERE s.source = 'local' AND s.date_utc >= ? AND b.star_rating > 0.5
         ORDER BY s.date_utc DESC
         LIMIT 250",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([cutoff_iso], |r| {
        Ok(FormObs {
            md5: r.get::<_, String>(0)?,
            date_utc: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            acc: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
            nmiss: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
            rank_int: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
            mods: r
                .get::<_, Option<String>>(5)?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "NM".to_string()),
            star_rating: r.get::<_, Option<f64>>(6)?.unwrap_or(5.5),
            bpm: r.get::<_, Option<f64>>(7)?.unwrap_or(180.0),
            ar: r.get::<_, Option<f64>>(8)?.unwrap_or(9.0),
            cs: r.get::<_, Option<f64>>(9)?.unwrap_or(4.0),
            od: r.get::<_, Option<f64>>(10)?.unwrap_or(8.5),
            length_ms: r.get::<_, Option<f64>>(11)?.unwrap_or(120_000.0),
        })
    }) else {
        return Vec::new();
    };
    rows.flatten().collect()
}

fn analyze_farm_form(conn: &Connection, ctx: &CoachContext) -> FarmForm {
    let now_utc = Utc::now().fixed_offset();
    let sess_cut = format_python_isoformat(now_utc - ChronoDuration::minutes(150));

    let last_dt: Option<String> = conn
        .query_row(
            "SELECT MAX(date_utc) AS last_dt FROM scores WHERE source = 'local'",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten();
    let ref_dt = last_dt.as_deref().and_then(parse_iso_dt).unwrap_or(now_utc);
    let week_cut = format_python_isoformat(ref_dt - ChronoDuration::days(7));

    let mut week_rows = query_score_obs(conn, &week_cut);
    let mut window_label = ctx.t("be.farm.win_7d", &[]);
    if week_rows.len() < 6 {
        let month_cut = format_python_isoformat(ref_dt - ChronoDuration::days(30));
        week_rows = query_score_obs(conn, &month_cut);
        window_label = ctx.t("be.farm.win_30d", &[]);
    }

    let mut sess_items: Vec<FormObs> = Vec::new();
    let mut seen_sess: HashSet<(String, String)> = HashSet::new();
    for r in &week_rows {
        if r.date_utc.as_str() >= sess_cut.as_str() {
            let key = (
                r.md5.clone(),
                r.date_utc.get(..16).unwrap_or(&r.date_utc).to_string(),
            );
            seen_sess.insert(key);
            sess_items.push(r.clone());
        }
    }

    if let Ok(mut stmt) = conn.prepare(
        "SELECT la.md5, la.started_at AS date_utc, la.live_acc AS acc, la.misses AS nmiss,
                la.mods, b.star_rating, b.bpm, b.ar, b.cs, b.od, b.length_ms
         FROM live_attempts la
         JOIN beatmaps b ON b.md5 = la.md5
         WHERE la.started_at >= ? AND la.progress_pct >= 35.0 AND b.star_rating > 0.5
         ORDER BY la.started_at DESC
         LIMIT 80",
    ) {
        if let Ok(rows) = stmt.query_map([&sess_cut], |r| {
            let acc = r.get::<_, Option<f64>>(2)?.unwrap_or(0.0);
            let nmiss = r.get::<_, Option<i64>>(3)?.unwrap_or(0);
            Ok(FormObs {
                md5: r.get::<_, String>(0)?,
                date_utc: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                acc,
                nmiss,
                rank_int: if acc >= 95.0 && nmiss == 0 { 4 } else { 2 },
                mods: r
                    .get::<_, Option<String>>(4)?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "NM".to_string()),
                star_rating: r.get::<_, Option<f64>>(5)?.unwrap_or(5.5),
                bpm: r.get::<_, Option<f64>>(6)?.unwrap_or(180.0),
                ar: r.get::<_, Option<f64>>(7)?.unwrap_or(9.0),
                cs: r.get::<_, Option<f64>>(8)?.unwrap_or(4.0),
                od: r.get::<_, Option<f64>>(9)?.unwrap_or(8.5),
                length_ms: r.get::<_, Option<f64>>(10)?.unwrap_or(120_000.0),
            })
        }) {
            for item in rows.flatten() {
                let key = (
                    item.md5.clone(),
                    item.date_utc.get(..16).unwrap_or(&item.date_utc).to_string(),
                );
                if seen_sess.insert(key) {
                    sess_items.push(item);
                }
            }
        }
    }

    let session_active = sess_items.len() >= 3;
    let w_sess = if session_active { 0.60 } else { 0.0 };
    let w_week = if session_active { 0.40 } else { 1.0 };

    let mut obs: Vec<(&FormObs, f64)> = Vec::new();
    if session_active {
        let per_w = w_sess / (sess_items.len().max(1) as f64);
        for item in &sess_items {
            obs.push((item, per_w));
        }
    }
    if !week_rows.is_empty() {
        let per_w = w_week / (week_rows.len().max(1) as f64);
        for r in &week_rows {
            obs.push((r, per_w));
        }
    }

    let all_md5s: Vec<String> = {
        let set: HashSet<&str> = obs
            .iter()
            .map(|(o, _)| o.md5.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        set.into_iter().map(String::from).collect()
    };

    let mut col_by_md5: HashMap<String, Vec<String>> = HashMap::new();
    for chunk in all_md5s.chunks(400) {
        let ph = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({ph})"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            let p: Vec<SqlValue> = chunk.iter().cloned().map(SqlValue::Text).collect();
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for (m, c) in rows.flatten() {
                    col_by_md5.entry(m).or_default().push(c);
                }
            }
        }
    }

    #[derive(Default)]
    struct ColStat {
        w: f64,
        acc: f64,
        miss: f64,
        cnt: f64,
        s_cnt: f64,
    }
    let mut col_stats: HashMap<String, ColStat> = HashMap::new();
    let mut clean_bpm: Vec<(f64, f64)> = Vec::new();
    let mut clean_ar: Vec<(f64, f64)> = Vec::new();
    let mut clean_cs: Vec<(f64, f64)> = Vec::new();
    let mut clean_len: Vec<(f64, f64)> = Vec::new();
    let mut clean_sr: Vec<(f64, f64)> = Vec::new();
    let mut acc_pairs: Vec<(f64, f64)> = Vec::new();

    for (o, w) in obs {
        let eff = pp_mods::effective_map_stats(
            o.ar,
            o.cs,
            o.od,
            5.0,
            o.bpm,
            o.length_ms,
            o.mods.as_str(),
        );
        let mut sr_val = if o.star_rating > 0.0 {
            o.star_rating
        } else {
            5.5
        };
        let (_, mlist) = pp_mods::normalize_mods(o.mods.as_str());
        if mlist.iter().any(|m| m == "DT") {
            sr_val *= 1.42;
        } else if mlist.iter().any(|m| m == "HR") {
            sr_val *= 1.07;
        }

        let clean_mult = if o.acc >= 97.5 && o.nmiss <= 2 {
            2.0
        } else if o.acc >= 96.0 && o.nmiss <= 5 {
            1.3
        } else {
            0.55
        };
        let cw = w * clean_mult;

        acc_pairs.push((o.acc, w));
        if eff.bpm > 60.0 {
            clean_bpm.push((eff.bpm, cw));
        }
        if eff.ar > 2.0 {
            clean_ar.push((eff.ar, cw));
        }
        if eff.cs > 1.0 {
            clean_cs.push((eff.cs, cw));
        }
        if eff.length_ms > 20_000.0 {
            clean_len.push((eff.length_ms, cw));
        }
        if sr_val > 0.5 {
            clean_sr.push((sr_val, cw));
        }

        let is_s = if o.rank_int >= 4 || (o.acc >= 96.0 && o.nmiss == 0) {
            1.0
        } else {
            0.0
        };
        if let Some(cols) = col_by_md5.get(&o.md5) {
            for col in cols {
                let st = col_stats.entry(col.clone()).or_default();
                st.w += w;
                st.acc += o.acc * w;
                st.miss += (o.nmiss as f64) * w;
                st.cnt += 1.0;
                st.s_cnt += is_s * w;
            }
        }
    }

    let mut ranked_cols: Vec<(f64, Value)> = Vec::new();
    for (col, st) in col_stats {
        if st.cnt < 2.0 || st.w <= 0.0 {
            continue;
        }
        let avg_acc = st.acc / st.w;
        let avg_miss = st.miss / st.w;
        let s_rate = (st.s_cnt / st.w) * 100.0;
        let score = avg_acc - avg_miss * 1.15 + s_rate * 0.04 + (st.cnt * 0.15).min(3.0);
        let lbl = ctx.localize_skillset(&col);
        ranked_cols.push((
            score,
            json!({
                "collection": col,
                "label": lbl,
                "avg_acc": round1(avg_acc),
                "avg_miss": round1(avg_miss),
                "s_rate": py_round(s_rate, 0),
                "plays": st.cnt as i64,
                "score": round2(score),
            }),
        ));
    }
    ranked_cols.sort_by(|a, b| b.0.total_cmp(&a.0));
    let hot_cols: Vec<Value> = ranked_cols.into_iter().take(3).map(|(_, v)| v).collect();

    let sweet_sr = round2(weighted_median(&clean_sr, 4.5));
    let sweet_bpm = py_round(weighted_median(&clean_bpm, 175.0), 0);
    let sweet_ar = round1(weighted_median(&clean_ar, 8.8));
    let sweet_cs = round1(weighted_median(&clean_cs, 4.0));
    let sweet_len_ms = py_round(weighted_median(&clean_len, 135_000.0), 0);

    let exp_acc = if !acc_pairs.is_empty() {
        round1(coach_engine::weighted_percentile(&acc_pairs, 72.0).clamp(92.0, 99.5))
    } else {
        97.5
    };

    let (session_phase, phase_label) = if session_active {
        let n_s = sess_items.len();
        let avg_sa = sess_items.iter().map(|x| x.acc).sum::<f64>() / (n_s.max(1) as f64);
        let avg_sm = sess_items.iter().map(|x| x.nmiss as f64).sum::<f64>() / (n_s.max(1) as f64);
        let p_str = n_s.to_string();
        let acc_s = format!("{avg_sa:.1}");
        let miss_s = format!("{avg_sm:.1}");
        if n_s <= 4 {
            (
                "warmup".to_string(),
                ctx.t("be.farm.phase_warmup", &[("plays", &p_str), ("acc", &acc_s)]),
            )
        } else if n_s >= 14 && avg_sm >= 6.0 {
            (
                "fatigue".to_string(),
                ctx.t("be.farm.phase_fatigue", &[("plays", &p_str), ("misses", &miss_s)]),
            )
        } else {
            (
                "peak".to_string(),
                ctx.t("be.farm.phase_peak", &[("plays", &p_str), ("acc", &acc_s)]),
            )
        }
    } else {
        (
            "idle".to_string(),
            ctx.t("be.farm.phase_idle", &[("window", &window_label)]),
        )
    };

    FarmForm {
        session_active,
        session_plays: sess_items.len(),
        week_plays: week_rows.len(),
        window_label,
        session_phase,
        phase_label,
        hot_collections: hot_cols,
        sweet_sr,
        sweet_bpm,
        sweet_ar,
        sweet_cs,
        sweet_len_ms,
        expected_acc: exp_acc,
    }
}

#[derive(Debug, Clone)]
struct BestMapScore {
    score_id: String,
    pp: f64,
    acc: f64,
    nmiss: i64,
    mods: String,
    is_clean_fc: bool,
}

impl BestMapScore {
    fn to_json(&self) -> Value {
        json!({
            "score_id": self.score_id,
            "pp": self.pp,
            "acc": self.acc,
            "nmiss": self.nmiss,
            "mods": self.mods,
            "is_clean_fc": self.is_clean_fc,
        })
    }
}

struct PpShelf {
    top_pps: Vec<f64>,
    top_count: usize,
    has_top: bool,
    pp_max: f64,
    pp_top15: f64,
    pp_median: f64,
    pp_floor: f64,
    best_by_md5: HashMap<String, BestMapScore>,
}

fn load_pp_shelf(conn: &Connection) -> PpShelf {
    let mut top_pps: Vec<f64> = {
        let mut out = Vec::new();
        if let Ok(mut stmt) = conn.prepare(
            "SELECT pp FROM scores WHERE online_top_rank IS NOT NULL AND pp > 0 ORDER BY pp DESC LIMIT 100",
        ) {
            if let Ok(rows) = stmt.query_map([], |r| r.get::<_, f64>(0)) {
                out.extend(rows.flatten().filter(|&p| p > 0.0));
            }
        }
        if out.is_empty() {
            if let Ok(mut stmt) = conn.prepare(
                "SELECT MAX(pp) AS pp FROM scores WHERE source = 'local' AND pp > 0 GROUP BY md5 ORDER BY pp DESC LIMIT 100",
            ) {
                if let Ok(rows) = stmt.query_map([], |r| r.get::<_, f64>(0)) {
                    out.extend(rows.flatten().filter(|&p| p > 0.0));
                }
            }
        }
        out
    };
    top_pps.sort_by(|a, b| b.total_cmp(a));

    let has_top = top_pps.len() >= 5;
    let pp_max = top_pps.first().copied().map(round1).unwrap_or(0.0);
    let pp_top15 = if !top_pps.is_empty() {
        round1(top_pps[14.min(top_pps.len() - 1)])
    } else {
        0.0
    };
    let pp_median = if !top_pps.is_empty() {
        round1(top_pps[top_pps.len() / 2])
    } else {
        0.0
    };
    let pp_floor = if top_pps.len() >= 100 {
        round1(top_pps[99])
    } else if let Some(&last) = top_pps.last() {
        round1(last * 0.85)
    } else {
        0.0
    };

    let mut best_by_md5: HashMap<String, BestMapScore> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT md5, score_id, pp, acc, nmiss, mods
         FROM scores
         WHERE md5 IS NOT NULL AND md5 != ''
         ORDER BY COALESCE(pp, 0) DESC, acc DESC",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                r.get::<_, Option<String>>(5)?
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "NM".to_string()),
            ))
        }) {
            for (md5, score_id, pp_val, acc_val, nmiss, mods) in rows.flatten() {
                if let Some(cur) = best_by_md5.get_mut(&md5) {
                    if pp_val > cur.pp {
                        cur.pp = round1(pp_val);
                    }
                    if nmiss == 0 && acc_val >= 98.8 {
                        cur.is_clean_fc = true;
                    }
                } else {
                    best_by_md5.insert(
                        md5,
                        BestMapScore {
                            score_id,
                            pp: round1(pp_val),
                            acc: round2(acc_val),
                            nmiss,
                            mods,
                            is_clean_fc: nmiss == 0 && acc_val >= 98.8,
                        },
                    );
                }
            }
        }
    }

    let top_count = top_pps.len();
    PpShelf {
        top_pps,
        top_count,
        has_top,
        pp_max,
        pp_top15,
        pp_median,
        pp_floor,
        best_by_md5,
    }
}

#[derive(Debug, Clone)]
struct FarmCandRow {
    md5: String,
    hash: String,
    online_id: i64,
    artist: String,
    title: String,
    diff_name: String,
    creator: String,
    star_rating: f64,
    bpm: f64,
    ar: f64,
    cs: f64,
    od: f64,
    hp: f64,
    length_ms: f64,
    total_objects: i64,
    bg_hash: String,
    collection_name: String,
}

#[derive(Debug, Clone)]
struct ChokeInfo {
    score_id: String,
    acc: f64,
    nmiss: i64,
    pp: f64,
    mods: String,
}

impl ChokeInfo {
    fn to_json(&self) -> Value {
        json!({
            "score_id": self.score_id,
            "acc": self.acc,
            "nmiss": self.nmiss,
            "pp": self.pp,
            "mods": self.mods,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn comfort_and_reason(
    cand: &FarmCandRow,
    ms: &ModStats,
    form: &FarmForm,
    hot_col_set: &HashSet<String>,
    mods_key: &str,
    fb_score: f64,
    choke_info: Option<&ChokeInfo>,
    selected_skillset_label: Option<&str>,
    ctx: &CoachContext,
) -> (f64, String) {
    let mut score = 52.0;
    let mut reasons: Vec<String> = Vec::new();

    let col = cand.collection_name.as_str();
    let col_clean_owned = ctx.localize_skillset(col);
    let col_clean = col_clean_owned.as_str();
    if let Some(sel_lbl) = selected_skillset_label {
        score += 14.0;
        if !col.is_empty() && hot_col_set.contains(col) {
            score += 6.0;
        }
        let nm = if col_clean.is_empty() { sel_lbl } else { col_clean };
        reasons.push(ctx.t("be.farm.reason_skill", &[("name", nm)]));
    } else if !col.is_empty() && hot_col_set.contains(col) {
        score += 18.0;
        reasons.push(ctx.t("be.farm.reason_hot", &[("name", col_clean)]));
    }

    let eff_bpm = ms.bpm;
    let bpm_diff = (eff_bpm - form.sweet_bpm).abs();
    if bpm_diff <= 12.0 {
        score += 12.0;
        if reasons.is_empty() {
            let b_s = (py_round(eff_bpm, 0) as i64).to_string();
            reasons.push(ctx.t("be.farm.reason_bpm", &[("bpm", &b_s)]));
        }
    } else if bpm_diff <= 25.0 {
        score += 5.0;
    } else if bpm_diff > 45.0 {
        score -= 10.0;
    }

    let eff_ar = ms.ar;
    let ar_diff = (eff_ar - form.sweet_ar).abs();
    if ar_diff <= 0.35 {
        score += 8.0;
    } else if ar_diff > 0.9 {
        score -= 9.0;
    }

    let eff_cs = ms.cs;
    let cs_diff = (eff_cs - form.sweet_cs).abs();
    if cs_diff <= 0.35 {
        score += 6.0;
    } else if cs_diff > 0.9 {
        score -= 8.0;
    }

    let eff_len = ms.length_ms;
    if (70_000.0..=185_000.0).contains(&eff_len) {
        score += 7.0;
        if form.session_phase == "fatigue" && eff_len <= 125_000.0 {
            score += 6.0;
            reasons.push(ctx.t("be.farm.reason_short_fat", &[]));
        }
    } else if eff_len > 260_000.0 {
        score -= if form.session_phase != "fatigue" {
            8.0
        } else {
            16.0
        };
    }

    score += (fb_score * 7.0).clamp(-15.0, 15.0);

    let reason = if let Some(ch) = choke_info {
        let ch_acc_s = format!("{:.1}", ch.acc);
        let miss_txt = ctx.plural_misses(ch.nmiss);
        score = (score + 10.0).clamp(35.0, 99.0);
        ctx.t(
            "be.farm.reason_choke",
            &[("acc", &ch_acc_s), ("misses", &miss_txt)],
        )
    } else {
        if reasons.is_empty() {
            if ar_diff <= 0.4 && cs_diff <= 0.4 {
                let ar_s = format!("{eff_ar:.1}");
                let cs_s = format!("{eff_cs:.1}");
                reasons.push(ctx.t("be.farm.reason_arcs", &[("ar", &ar_s), ("cs", &cs_s)]));
            } else {
                reasons.push(ctx.t("be.farm.reason_fit", &[]));
            }
        }
        if mods_key != "NM" {
            ctx.t(
                "be.farm.reason_modded",
                &[("mods", mods_key), ("reason", &reasons[0])],
            )
        } else {
            capitalize_first(&reasons[0])
        }
    };

    (round1(score.clamp(10.0, 99.0)), reason)
}

fn estimate_map_acc(base_exp_acc: f64, eff_od: f64, mods_list: &[String]) -> f64 {
    let mut acc = base_exp_acc - (eff_od - 8.8) * 0.22;
    if mods_list.iter().any(|m| m == "FL") {
        acc -= 0.7;
    } else if mods_list.iter().any(|m| m == "EZ") {
        acc += 0.35;
    }
    round1(acc.clamp(94.5, 99.6))
}

#[allow(clippy::too_many_arguments)]
fn format_farm_card(
    cand: &FarmCandRow,
    ms: &ModStats,
    mods_key: &str,
    est_acc: f64,
    expected_pp: f64,
    pp_gain: f64,
    comfort: f64,
    reason: &str,
    existing: Option<&BestMapScore>,
    choke_info: Option<&ChokeInfo>,
) -> Value {
    let eff_len = py_round(ms.length_ms, 0) as i64;
    let dur_m = ((eff_len as f64) / 60_000.0).max(0.8);
    let mut card = Map::new();
    card.insert("md5".to_string(), json!(cand.md5));
    card.insert("online_id".to_string(), json!(cand.online_id));
    card.insert("artist".to_string(), json!(cand.artist));
    card.insert("title".to_string(), json!(cand.title));
    card.insert("diff_name".to_string(), json!(cand.diff_name));
    card.insert("star_rating".to_string(), json!(round2(ms.sr)));
    card.insert("bpm".to_string(), json!(py_round(ms.bpm, 0)));
    card.insert("ar".to_string(), json!(round1(ms.ar)));
    card.insert("cs".to_string(), json!(round1(ms.cs)));
    card.insert("od".to_string(), json!(round1(ms.od)));
    card.insert("hp".to_string(), json!(round1(ms.hp)));
    card.insert("length_ms".to_string(), json!(eff_len));
    card.insert("total_objects".to_string(), json!(cand.total_objects));
    card.insert("duration_min".to_string(), json!(round1(dur_m)));
    card.insert("collection".to_string(), json!(cand.collection_name));
    card.insert("mods".to_string(), json!(mods_key));
    card.insert("expected_acc".to_string(), json!(est_acc));
    card.insert("expected_pp".to_string(), json!(round1(expected_pp)));
    card.insert("pp_gain".to_string(), json!(round1(pp_gain)));
    card.insert(
        "pp_curve".to_string(),
        json!({
            "95": round1(ms.pp_95),
            "98": round1(ms.pp_98),
            "99": round1(ms.pp_99),
            "100": round1(ms.pp_100),
        }),
    );
    card.insert("comfort_score".to_string(), json!(comfort));
    card.insert("reason".to_string(), json!(reason));
    card.insert(
        "prev_best".to_string(),
        existing.map(BestMapScore::to_json).unwrap_or(Value::Null),
    );
    card.insert(
        "choke".to_string(),
        choke_info.map(ChokeInfo::to_json).unwrap_or(Value::Null),
    );
    if mods_key != "NM" {
        card.insert(
            "base_stats".to_string(),
            json!({
                "sr": round2(cand.star_rating),
                "bpm": py_round(cand.bpm, 0),
                "ar": round1(cand.ar),
                "cs": round1(cand.cs),
                "od": round1(cand.od),
                "hp": round1(cand.hp),
                "length_ms": py_round(cand.length_ms, 0) as i64,
            }),
        );
    }
    Value::Object(card)
}

#[allow(clippy::too_many_arguments)]
fn collect_farm_candidates(
    conn: &Connection,
    form: &FarmForm,
    shelf: &PpShelf,
    mods_key: &str,
    mods_list: &[String],
    fb_profile: &FeedbackProfile,
    ctx: &CoachContext,
    used_md5s: &HashSet<String>,
    rng: &mut SimpleRng,
    target_cols: Option<&[String]>,
    skillset_key: &str,
    selected_skillset_label: Option<&str>,
) -> Result<(Vec<Value>, Vec<Value>, Vec<Value>), String> {
    let wcfg = &ctx.workout;
    let fcfg = &ctx.farm;
    let excluded_cols: HashSet<&str> = wcfg.excluded_collections.iter().map(String::as_str).collect();
    let hot_cols: Vec<String> = form
        .hot_collections
        .iter()
        .filter_map(|h| h.get("collection").and_then(Value::as_str))
        .filter(|c| !excluded_cols.contains(*c))
        .map(String::from)
        .collect();
    let hot_col_set: HashSet<String> = hot_cols.iter().cloned().collect();

    let center_sr = (form.sweet_sr + fcfg.sr_offset).clamp(1.2, 11.5);

    let mut pp_mod_factor = 1.0_f64;
    if mods_list.iter().any(|m| m == "HD") {
        pp_mod_factor *= 1.06;
    }
    if mods_list.iter().any(|m| m == "HR") {
        pp_mod_factor *= 1.07;
    }
    if mods_list.iter().any(|m| m == "FL") {
        pp_mod_factor *= 1.12;
    }
    if mods_list.iter().any(|m| m == "EZ") {
        pp_mod_factor *= 0.78;
    }

    let sr_for_pp = |target_pp: f64| -> f64 {
        if target_pp <= 15.0 {
            2.5
        } else {
            (target_pp / (1.58 * pp_mod_factor)).powf(1.0 / 2.95)
        }
    };

    let (target_sr_lo, target_sr_hi, ideal_farm_sr) = if shelf.has_top && shelf.pp_floor > 25.0 {
        let sr_floor_est = sr_for_pp(shelf.pp_floor * 0.90);
        let sr_med_est = sr_for_pp(shelf.pp_median.max(shelf.pp_floor * 1.05));
        let sr_top_est = sr_for_pp((shelf.pp_max * 1.08).max(shelf.pp_top15 * 1.12));
        (
            ((center_sr - 0.2).min(sr_floor_est - 0.35) + fcfg.sr_offset).max(1.0),
            ((center_sr + 1.0).max(sr_top_est + 0.45) + fcfg.sr_offset).min(12.0),
            center_sr.max(sr_med_est) + fcfg.sr_offset,
        )
    } else {
        (
            (center_sr - 0.85).max(1.0),
            (center_sr + 1.05).min(12.0),
            center_sr + 0.15,
        )
    };

    let filter = ReverseSqlWorkoutFilter {
        ar_min: fcfg.ar_min,
        ar_max: fcfg.ar_max,
        cs_min: fcfg.cs_min,
        cs_max: fcfg.cs_max,
        bpm_min: fcfg.bpm_min.map(|v| v as f64),
        bpm_max: fcfg.bpm_max.map(|v| v as f64),
        len_min_s: Some(fcfg.len_min_sec.unwrap_or(45) as f64),
        len_max_s: Some(fcfg.len_max_sec.unwrap_or(300) as f64),
    };
    let bnds = pp_mods::reverse_sql_bounds(target_sr_lo, target_sr_hi, mods_list, Some(&filter));

    let mut clauses = vec![
        "b.status IN (1, 2)".to_string(),
        "b.star_rating BETWEEN ? AND ?".to_string(),
        "b.total_objects >= 120".to_string(),
    ];
    let mut base_params: Vec<SqlValue> = vec![
        SqlValue::Real(if bnds.base_sr_lo > 0.0 {
            bnds.base_sr_lo
        } else {
            1.0
        }),
        SqlValue::Real(if bnds.base_sr_hi > 0.0 {
            bnds.base_sr_hi
        } else {
            11.0
        }),
    ];
    if let Some(v) = bnds.base_len_lo {
        clauses.push("b.length_ms >= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_len_hi {
        clauses.push("b.length_ms <= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_ar_lo {
        clauses.push("b.ar >= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_ar_hi {
        clauses.push("b.ar <= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_cs_lo {
        clauses.push("b.cs >= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_cs_hi {
        clauses.push("b.cs <= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_bpm_lo {
        clauses.push("b.bpm >= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }
    if let Some(v) = bnds.base_bpm_hi {
        clauses.push("b.bpm <= ?".to_string());
        base_params.push(SqlValue::Real(v));
    }

    let where_sql = clauses.join(" AND ");
    let decode_cand = |r: &rusqlite::Row<'_>| -> rusqlite::Result<FarmCandRow> {
        Ok(FarmCandRow {
            md5: r.get::<_, String>(0)?,
            hash: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            online_id: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
            artist: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            title: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
            diff_name: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            creator: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            star_rating: r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
            bpm: r.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
            ar: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
            cs: r.get::<_, Option<f64>>(10)?.unwrap_or(0.0),
            od: r.get::<_, Option<f64>>(11)?.unwrap_or(0.0),
            hp: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
            length_ms: r.get::<_, Option<f64>>(13)?.unwrap_or(0.0),
            total_objects: r.get::<_, Option<i64>>(14)?.unwrap_or(0),
            bg_hash: r.get::<_, Option<String>>(15)?.unwrap_or_default(),
            collection_name: r.get::<_, Option<String>>(16)?.unwrap_or_default(),
        })
    };

    let mut pool_by_md5: HashMap<String, FarmCandRow> = HashMap::new();
    let mut pool_order: Vec<String> = Vec::new();
    let mut insert_pool = |c: FarmCandRow| {
        if !pool_by_md5.contains_key(&c.md5) {
            pool_order.push(c.md5.clone());
            pool_by_md5.insert(c.md5.clone(), c);
        }
    };

    let require_primary = skillset_requires_primary_rank(skillset_key);

    if let Some(tcols) = target_cols.filter(|t| !t.is_empty()) {
        let ph_tc = vec!["?"; tcols.len()].join(",");
        let primary_sql = format!(
            "SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                    b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                    b.bg_hash, bc.collection_name
             FROM beatmap_collections bc
             JOIN beatmaps b ON b.md5 = bc.md5
             WHERE bc.collection_name IN ({ph_tc}) AND bc.tag_rank = 0 AND {where_sql}
             LIMIT 420"
        );
        let mut p: Vec<SqlValue> = tcols.iter().cloned().map(SqlValue::Text).collect();
        p.extend(base_params.iter().cloned());
        let mut primary_hits = 0usize;
        if let Ok(mut stmt) = conn.prepare(&primary_sql) {
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), decode_cand) {
                for c in rows.flatten() {
                    primary_hits += 1;
                    insert_pool(c);
                }
            }
        }

        // For non-primary filters (marathon modifier, exact sub-skillsets) or tiny libraries
        // with < 8 primary candidates, supplement with secondary matches. Never mix jump-primary
        // maps carrying only secondary `*streams/bursts` into `family:streams`.
        if !require_primary || primary_hits < 8 {
            let fallback_cols: Vec<String> = if skillset_key == "family:streams" {
                tcols
                    .iter()
                    .filter(|c| c.as_str() != "*streams/bursts")
                    .cloned()
                    .collect()
            } else {
                tcols.to_vec()
            };
            if !fallback_cols.is_empty() {
                let ph_fb = vec!["?"; fallback_cols.len()].join(",");
                let sec_sql = format!(
                    "SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                            b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                            b.bg_hash, bc.collection_name
                     FROM beatmap_collections bc
                     JOIN beatmaps b ON b.md5 = bc.md5
                     WHERE bc.collection_name IN ({ph_fb}) AND bc.tag_rank > 0 AND {where_sql}
                     ORDER BY bc.tag_rank ASC
                     LIMIT 420"
                );
                let mut p_sec: Vec<SqlValue> =
                    fallback_cols.iter().cloned().map(SqlValue::Text).collect();
                p_sec.extend(base_params.iter().cloned());
                if let Ok(mut stmt) = conn.prepare(&sec_sql) {
                    if let Ok(rows) = stmt.query_map(params_from_iter(p_sec.iter()), decode_cand) {
                        for c in rows.flatten() {
                            insert_pool(c);
                        }
                    }
                }
            }
        }
    } else {
        if !hot_cols.is_empty() {
            let ph_hc = vec!["?"; hot_cols.len()].join(",");
            let sql = format!(
                "SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                        b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                        b.bg_hash, bc.collection_name
                 FROM beatmap_collections bc
                 JOIN beatmaps b ON b.md5 = bc.md5
                 WHERE bc.collection_name IN ({ph_hc}) AND {where_sql}
                 ORDER BY bc.tag_rank ASC
                 LIMIT 260"
            );
            let mut p: Vec<SqlValue> = hot_cols.iter().cloned().map(SqlValue::Text).collect();
            p.extend(base_params.iter().cloned());
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), decode_cand) {
                    for c in rows.flatten() {
                        insert_pool(c);
                    }
                }
            }
        }

        let broad_sql = format!(
            "SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                    b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                    b.bg_hash,
                    (SELECT bc.collection_name FROM beatmap_collections bc
                     WHERE bc.md5 = b.md5 AND bc.collection_name LIKE '*%'
                       AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
                     ORDER BY bc.tag_rank ASC, bc.collection_name ASC LIMIT 1) AS collection_name
             FROM beatmaps b
             WHERE {where_sql}
             LIMIT 300"
        );
        if let Ok(mut stmt) = conn.prepare(&broad_sql) {
            if let Ok(rows) = stmt.query_map(params_from_iter(base_params.iter()), decode_cand) {
                for c in rows.flatten() {
                    if !c.collection_name.is_empty()
                        && excluded_cols.contains(c.collection_name.as_str())
                    {
                        continue;
                    }
                    insert_pool(c);
                }
            }
        }
    }

    // 2) Choke candidates
    let mut choke_meta_by_md5: HashMap<String, ChokeInfo> = HashMap::new();
    let decode_choke = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(ChokeInfo, FarmCandRow)> {
        let ch = ChokeInfo {
            score_id: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            acc: round2(r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)),
            nmiss: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
            pp: round1(r.get::<_, Option<f64>>(3)?.unwrap_or(0.0)),
            mods: r
                .get::<_, Option<String>>(4)?
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "NM".to_string()),
        };
        let cand = FarmCandRow {
            md5: r.get::<_, String>(0)?,
            hash: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
            online_id: r.get::<_, Option<i64>>(7)?.unwrap_or(0),
            artist: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
            title: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
            diff_name: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
            creator: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
            star_rating: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
            bpm: r.get::<_, Option<f64>>(13)?.unwrap_or(0.0),
            ar: r.get::<_, Option<f64>>(14)?.unwrap_or(0.0),
            cs: r.get::<_, Option<f64>>(15)?.unwrap_or(0.0),
            od: r.get::<_, Option<f64>>(16)?.unwrap_or(0.0),
            hp: r.get::<_, Option<f64>>(17)?.unwrap_or(0.0),
            length_ms: r.get::<_, Option<f64>>(18)?.unwrap_or(0.0),
            total_objects: r.get::<_, Option<i64>>(19)?.unwrap_or(0),
            bg_hash: r.get::<_, Option<String>>(20)?.unwrap_or_default(),
            collection_name: r.get::<_, Option<String>>(21)?.unwrap_or_default(),
        };
        Ok((ch, cand))
    };

    let choke_list: Vec<(ChokeInfo, FarmCandRow)> = if let Some(tcols) = target_cols.filter(|t| !t.is_empty()) {
        let ph_tc = vec!["?"; tcols.len()].join(",");
        let rank_clause = if require_primary {
            "AND bc.tag_rank = 0"
        } else {
            ""
        };
        let sql = format!(
            "SELECT s.md5, s.acc AS ch_acc, s.nmiss AS ch_miss, s.pp AS ch_pp, s.mods AS ch_mods, s.score_id AS ch_score_id,
                    b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                    b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                    bc.collection_name
             FROM scores s
             JOIN beatmaps b ON b.md5 = s.md5
             JOIN beatmap_collections bc ON bc.md5 = b.md5 AND bc.collection_name IN ({ph_tc}) {rank_clause}
             WHERE s.source = 'local' AND b.status IN (1, 2)
               AND s.nmiss BETWEEN 1 AND 5 AND s.acc >= 95.5
             ORDER BY bc.tag_rank ASC, COALESCE(s.pp, 0) DESC, s.acc DESC, s.nmiss ASC
             LIMIT 120"
        );
        let p: Vec<SqlValue> = tcols.iter().cloned().map(SqlValue::Text).collect();
        conn.prepare(&sql)
            .ok()
            .and_then(|mut s| s.query_map(params_from_iter(p.iter()), decode_choke).ok().map(|r| r.flatten().collect()))
            .unwrap_or_default()
    } else {
        let sql = "SELECT s.md5, s.acc AS ch_acc, s.nmiss AS ch_miss, s.pp AS ch_pp, s.mods AS ch_mods, s.score_id AS ch_score_id,
                          b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                          b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                          (SELECT bc.collection_name FROM beatmap_collections bc
                           WHERE bc.md5 = b.md5 AND bc.collection_name LIKE '*%'
                             AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
                           ORDER BY bc.tag_rank ASC, bc.collection_name ASC LIMIT 1) AS collection_name
                   FROM scores s
                   JOIN beatmaps b ON b.md5 = s.md5
                   WHERE s.source = 'local' AND b.status IN (1, 2)
                     AND s.nmiss BETWEEN 1 AND 5 AND s.acc >= 95.5
                   ORDER BY COALESCE(s.pp, 0) DESC, s.acc DESC, s.nmiss ASC
                   LIMIT 120";
        conn.prepare(sql)
            .ok()
            .and_then(|mut s| s.query_map([], decode_choke).ok().map(|r| r.flatten().collect()))
            .unwrap_or_default()
    };

    for (ch, cand) in choke_list {
        if fb_profile.disliked_md5s.contains(&cand.md5) || used_md5s.contains(&cand.md5) {
            continue;
        }
        if !pp_mods::score_matches_mods(Some(&ch.mods), mods_key, false) {
            continue;
        }
        if !choke_meta_by_md5.contains_key(&cand.md5) {
            choke_meta_by_md5.insert(cand.md5.clone(), ch);
            insert_pool(cand);
        }
    }

    // 3) Pre-rank shortlist for rosu-pp
    let mut est_sr_mult = 1.0_f64;
    if mods_list.iter().any(|m| m == "DT") {
        est_sr_mult *= 1.44;
    }
    if mods_list.iter().any(|m| m == "HR") {
        est_sr_mult *= 1.07;
    }
    if mods_list.iter().any(|m| m == "EZ") {
        est_sr_mult *= 0.88;
    }
    if mods_list.iter().any(|m| m == "FL") {
        est_sr_mult *= 1.14;
    }
    if mods_list.iter().any(|m| m == "HD") {
        est_sr_mult *= 1.03;
    }
    let ideal_base_sr = ideal_farm_sr / est_sr_mult;

    let mut pre_mid: Vec<(f64, &FarmCandRow)> = Vec::new();
    let mut pre_high: Vec<(f64, &FarmCandRow)> = Vec::new();
    let mut choke_cands: Vec<&FarmCandRow> = Vec::new();

    for md5 in &pool_order {
        if used_md5s.contains(md5) || fb_profile.disliked_md5s.contains(md5) {
            continue;
        }
        let Some(c) = pool_by_md5.get(md5) else {
            continue;
        };
        if choke_meta_by_md5.contains_key(md5) {
            choke_cands.push(c);
            continue;
        }
        let pf = CandPrefFeatures {
            collection: &c.collection_name,
            bpm: c.bpm,
            ar: c.ar,
            cs: c.cs,
            length_ms: c.length_ms,
            creator: &c.creator,
        };
        let pref = coach_engine::preference_score(&pf, &fb_profile.liked_feats, &fb_profile.disliked_feats);
        let hot_b = if hot_col_set.contains(&c.collection_name) {
            2.0
        } else {
            0.0
        };
        let bg_b = if !c.bg_hash.is_empty() { 0.35 } else { 0.0 };
        let sr_prox = (2.6 - (c.star_rating - ideal_base_sr).abs() * 2.1).max(-3.0);
        pre_mid.push((pref + hot_b + bg_b + sr_prox + rng.uniform(0.0, 1.8), c));
        if c.star_rating >= ideal_base_sr + 0.25 {
            let sr_hi_prox = (2.6 - (c.star_rating - (ideal_base_sr + 0.65)).abs() * 1.9).max(-3.0);
            pre_high.push((pref + hot_b + bg_b + sr_hi_prox + rng.uniform(0.0, 1.8), c));
        }
    }
    pre_mid.sort_by(|a, b| b.0.total_cmp(&a.0));
    pre_high.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut shortlist: Vec<&FarmCandRow> = Vec::new();
    let mut seen_sl: HashSet<&str> = HashSet::new();
    for c in choke_cands
        .into_iter()
        .take(25)
        .chain(pre_mid.into_iter().take(85).map(|(_, c)| c))
        .chain(pre_high.into_iter().take(45).map(|(_, c)| c))
    {
        if seen_sl.insert(c.md5.as_str()) {
            shortlist.push(c);
        }
    }

    let bm_rows: Vec<BeatmapBaseRow> = shortlist
        .iter()
        .map(|c| BeatmapBaseRow {
            md5: c.md5.clone(),
            hash: c.hash.clone(),
            star_rating: c.star_rating,
            ar: c.ar,
            cs: c.cs,
            od: c.od,
            hp: c.hp,
            bpm: c.bpm,
            length_ms: c.length_ms,
        })
        .collect();
    let mod_stats =
        pp_mods::compute_or_get_mod_stats_batch(conn, &ctx.osu_files_dir, &bm_rows, mods_key, 155);

    let ar_min = fcfg.ar_min;
    let ar_max = fcfg.ar_max;
    let cs_min = fcfg.cs_min;
    let cs_max = fcfg.cs_max;
    let bpm_min = fcfg.bpm_min.map(|v| v as f64);
    let bpm_max = fcfg.bpm_max.map(|v| v as f64);

    let mut comfortable_pool: Vec<(f64, Value)> = Vec::new();
    let mut chokes_pool: Vec<(f64, Value)> = Vec::new();
    let mut ceiling_pool: Vec<(f64, Value)> = Vec::new();

    for c in shortlist {
        let Some(ms) = mod_stats.get(&c.md5) else {
            continue;
        };
        let is_choke = choke_meta_by_md5.contains_key(&c.md5);
        if !is_choke {
            if ar_min.is_some_and(|v| ms.ar < v - 0.05) {
                continue;
            }
            if ar_max.is_some_and(|v| ms.ar > v + 0.05) {
                continue;
            }
            if cs_min.is_some_and(|v| ms.cs < v - 0.05) {
                continue;
            }
            if cs_max.is_some_and(|v| ms.cs > v + 0.05) {
                continue;
            }
            if bpm_min.is_some_and(|v| ms.bpm < v - 1.0) {
                continue;
            }
            if bpm_max.is_some_and(|v| ms.bpm > v + 1.0) {
                continue;
            }
        }

        let existing = shelf.best_by_md5.get(&c.md5);
        let choke_info = choke_meta_by_md5.get(&c.md5);
        if let Some(ex) = existing {
            if ex.is_clean_fc
                && !is_choke
                && pp_mods::score_matches_mods(Some(&ex.mods), mods_key, false)
            {
                continue;
            }
        }

        let mut est_acc = estimate_map_acc(form.expected_acc, ms.od, mods_list);
        if let Some(ch) = choke_info {
            est_acc = round1(est_acc.max((ch.acc + 0.3).min(99.6)));
        }
        let expected_pp = pp_mods::interpolate_pp(ms, est_acc);
        let existing_pp = existing.map(|e| e.pp);
        let pp_gain = pp_mods::compute_profile_pp_gain(&shelf.top_pps, expected_pp, existing_pp);

        let pf = CandPrefFeatures {
            collection: &c.collection_name,
            bpm: c.bpm,
            ar: c.ar,
            cs: c.cs,
            length_ms: c.length_ms,
            creator: &c.creator,
        };
        let fb_score =
            coach_engine::preference_score(&pf, &fb_profile.liked_feats, &fb_profile.disliked_feats);
        let (comfort, reason) = comfort_and_reason(
            c,
            ms,
            form,
            &hot_col_set,
            mods_key,
            fb_score,
            choke_info,
            selected_skillset_label,
            ctx,
        );

        let card = format_farm_card(
            c,
            ms,
            mods_key,
            est_acc,
            expected_pp,
            pp_gain,
            comfort,
            &reason,
            existing,
            choke_info,
        );

        if let Some(ch) = choke_info {
            let ch_pp = ch.pp;
            if !shelf.has_top
                || pp_gain >= 0.3
                || (expected_pp >= shelf.pp_floor * 0.90 && expected_pp - ch_pp >= 12.0)
            {
                let rank_val =
                    pp_gain * 4.0 + (expected_pp - ch_pp) * 0.15 + comfort * 0.25 + rng.uniform(0.0, 2.0);
                chokes_pool.push((rank_val, card));
            }
            continue;
        }

        if shelf.has_top {
            if expected_pp >= shelf.pp_top15 * 0.94
                && expected_pp <= (shelf.pp_max * 1.28).max(shelf.pp_top15 * 1.35)
                && pp_gain >= 1.5
            {
                let rank_val = pp_gain * 2.8 + comfort * 0.65 + rng.uniform(0.0, 4.0);
                ceiling_pool.push((rank_val, card.clone()));
            }
            if (pp_gain >= 0.4 || expected_pp >= shelf.pp_floor * 0.94)
                && expected_pp <= (shelf.pp_top15 * 1.08).max(shelf.pp_median * 1.15)
            {
                let rank_val = comfort * 1.25 + pp_gain * 2.2 + rng.uniform(0.0, 5.0);
                comfortable_pool.push((rank_val, card));
            }
        } else if ms.sr >= center_sr + 0.2 {
            ceiling_pool.push((expected_pp * 0.1 + comfort + rng.uniform(0.0, 4.0), card));
        } else {
            comfortable_pool.push((comfort * 1.2 + expected_pp * 0.08 + rng.uniform(0.0, 5.0), card));
        }
    }

    comfortable_pool.sort_by(|a, b| b.0.total_cmp(&a.0));
    chokes_pool.sort_by(|a, b| b.0.total_cmp(&a.0));
    ceiling_pool.sort_by(|a, b| b.0.total_cmp(&a.0));

    Ok((
        comfortable_pool.into_iter().map(|(_, c)| c).collect(),
        chokes_pool.into_iter().map(|(_, c)| c).collect(),
        ceiling_pool.into_iter().map(|(_, c)| c).collect(),
    ))
}

fn pick_unique(
    pool: &[Value],
    limit: usize,
    used_md5s: &mut HashSet<String>,
    seen_titles: &mut HashSet<String>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for card in pool {
        let Some(md5) = card.get("md5").and_then(Value::as_str) else {
            continue;
        };
        let tkey = card
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if used_md5s.contains(md5) || (!tkey.is_empty() && seen_titles.contains(&tkey)) {
            continue;
        }
        used_md5s.insert(md5.to_string());
        if !tkey.is_empty() {
            seen_titles.insert(tkey);
        }
        out.push(card.clone());
        if out.len() >= limit {
            break;
        }
    }
    out
}

fn annotate_farm_votes_and_progress(
    conn: &Connection,
    mut data: Value,
    created_at: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let Some(obj) = data.as_object_mut() else {
        return Ok(data);
    };
    let mods_in = obj
        .get("mods")
        .and_then(Value::as_str)
        .unwrap_or("NM")
        .to_string();
    let (mods_key, mods_list) = pp_mods::normalize_mods(&mods_in);
    obj.insert("mods".to_string(), json!(mods_key));
    obj.insert("mods_list".to_string(), json!(mods_list));

    let fb_votes = coach_engine::load_feedback_profile(conn, "farm")?.votes_by_md5;

    let mut md5s: Vec<String> = Vec::new();
    if let Some(secs) = obj.get("sections").and_then(Value::as_array) {
        for sec in secs {
            if let Some(maps) = sec.get("maps").and_then(Value::as_array) {
                for m in maps {
                    if let Some(mm) = m.get("md5").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        md5s.push(mm.to_string());
                    }
                }
            }
        }
    }

    let mut played_best: HashMap<String, Value> = HashMap::new();
    if !md5s.is_empty() {
        let ph = vec!["?"; md5s.len()].join(",");
        let sql = format!(
            "SELECT md5, score_id, acc, nmiss, pp, mods
             FROM scores
             WHERE source = 'local' AND md5 IN ({ph}) AND date_utc >= ?
             ORDER BY COALESCE(pp, 0) DESC, acc DESC"
        );
        let mut p: Vec<SqlValue> = md5s.iter().cloned().map(SqlValue::Text).collect();
        p.push(SqlValue::Text(created_at.to_string()));
        if let Ok(mut stmt) = conn.prepare(&sql) {
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                    r.get::<_, Option<String>>(5)?
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "NM".to_string()),
                ))
            }) {
                for (md5, sid, acc, nmiss, pp_v, sc_mods) in rows.flatten() {
                    if !pp_mods::score_matches_mods(Some(&sc_mods), &mods_key, true) {
                        continue;
                    }
                    played_best.entry(md5).or_insert_with(|| {
                        json!({
                            "score_id": sid,
                            "acc": round2(acc),
                            "nmiss": nmiss,
                            "pp": round1(pp_v),
                            "mods": sc_mods,
                        })
                    });
                }
            }
        }
    }

    let mut live_cols_by_md5: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    if !md5s.is_empty() {
        let ph = vec!["?"; md5s.len()].join(",");
        let sql = format!(
            "SELECT md5, collection_name, tag_rank FROM beatmap_collections
             WHERE md5 IN ({ph}) AND collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'
             ORDER BY tag_rank ASC, collection_name ASC"
        );
        if let Ok(mut stmt) = conn.prepare(&sql) {
            let p: Vec<SqlValue> = md5s.iter().cloned().map(SqlValue::Text).collect();
            if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            }) {
                for (m, c, rk) in rows.flatten() {
                    live_cols_by_md5.entry(m).or_default().push((c, rk));
                }
            }
        }
    }
    let skillset_key_str = obj
        .get("skillset")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let exact_skillset_col: Option<String> = if skillset_key_str.starts_with('*') {
        Some(skillset_key_str.clone())
    } else {
        None
    };

    let mut new_md5s: Vec<String> = Vec::new();
    if let Some(secs) = obj.get_mut("sections").and_then(Value::as_array_mut) {
        for sec in secs.iter_mut() {
            let Some(so) = sec.as_object_mut() else {
                continue;
            };
            let sid = so.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let (tk, sk) = match sid.as_str() {
                "comfortable" => (Some("be.farm.sec_comf_title"), Some("be.farm.sec_comf_sub")),
                "chokes" => (Some("be.farm.sec_chokes_title"), Some("be.farm.sec_chokes_sub")),
                "ceiling" => (Some("be.farm.sec_ceil_title"), Some("be.farm.sec_ceil_sub")),
                _ => (None, None),
            };
            if let (Some(t), Some(s)) = (tk, sk) {
                so.insert("title".to_string(), json!(ctx.t(t, &[])));
                so.insert("subtitle".to_string(), json!(ctx.t(s, &[])));
            }
            if let Some(maps) = so.get_mut("maps").and_then(Value::as_array_mut) {
                if let Some(ref req_col) = exact_skillset_col {
                    maps.retain(|m| {
                        let md5 = m.get("md5").and_then(Value::as_str).unwrap_or("");
                        if played_best.contains_key(md5) {
                            return true;
                        }
                        match live_cols_by_md5.get(md5) {
                            Some(cols) if !cols.is_empty() => cols.iter().any(|(c, _)| c == req_col),
                            _ => true,
                        }
                    });
                } else if skillset_key_str.starts_with("family:") {
                    let req_primary = skillset_requires_primary_rank(&skillset_key_str);
                    maps.retain(|m| {
                        let md5 = m.get("md5").and_then(Value::as_str).unwrap_or("");
                        if played_best.contains_key(md5) {
                            return true;
                        }
                        match live_cols_by_md5.get(md5) {
                            Some(cols) if !cols.is_empty() => {
                                if req_primary {
                                    cols.iter().any(|(c, rk)| {
                                        *rk == 0 && col_matches_farm_family(&skillset_key_str, c)
                                    })
                                } else {
                                    cols.iter()
                                        .any(|(c, _)| col_matches_farm_family(&skillset_key_str, c))
                                }
                            }
                            _ => true,
                        }
                    });
                }
                for m in maps.iter_mut() {
                    if let Some(mo) = m.as_object_mut() {
                        let md5 = mo
                            .get("md5")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        if !md5.is_empty() {
                            new_md5s.push(md5.clone());
                        }
                        if let Some(live_cols) = live_cols_by_md5.get(&md5) {
                            if !live_cols.is_empty() {
                                // Always expose all tags ordered by tag_rank (dominant first),
                                // and set `collection` to the dominant tag (respecting primary-ranked
                                // exact filter ties when multiple rows share tag_rank = 0).
                                let primary_col = exact_skillset_col
                                    .as_deref()
                                    .filter(|req| live_cols.iter().any(|(c, rk)| c == req && *rk == 0))
                                    .unwrap_or(live_cols[0].0.as_str());
                                let ordered_cols: Vec<String> = live_cols
                                    .iter()
                                    .take(3)
                                    .map(|(c, _)| c.clone())
                                    .collect();
                                mo.insert("collection".to_string(), json!(primary_col));
                                mo.insert("collections".to_string(), json!(ordered_cols));
                            }
                        }
                        mo.insert("vote".to_string(), json!(fb_votes.get(&md5).copied().unwrap_or(0)));
                        let pr = played_best.get(&md5).cloned();
                        mo.insert("played".to_string(), json!(pr.is_some()));
                        mo.insert("play_result".to_string(), pr.unwrap_or(Value::Null));
                    }
                }
            }
        }
    }

    let tot = new_md5s.len();
    obj.insert("lang".to_string(), json!(ctx.lang));
    obj.insert("md5s".to_string(), json!(new_md5s));
    obj.insert("total_maps".to_string(), json!(tot));
    obj.insert("export_collection_name".to_string(), json!("*coach/farm"));
    obj.insert(
        "highlight".to_string(),
        json!({
            "warn_ar_below": ctx.workout.warn_ar_below,
            "warn_cs_above": ctx.workout.warn_cs_above,
            "warn_cs_below": ctx.workout.warn_cs_below,
        }),
    );

    Ok(data)
}

pub fn generate_farm_recommendations(
    conn: &Connection,
    mods: &str,
    seed: Option<u64>,
    skillset: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let (mods_key, mods_list) = pp_mods::normalize_mods(mods);
    let skillset_key = normalize_farm_skillset(Some(skillset));
    let (target_cols, skillset_label) = resolve_skillset_collections(conn, &skillset_key, ctx);
    let mut rng = SimpleRng::new(seed);

    let form = analyze_farm_form(conn, ctx);
    let shelf = load_pp_shelf(conn);
    let fb_profile = coach_engine::load_feedback_profile(conn, "farm")?;

    let mut used_md5s: HashSet<String> = HashSet::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    let (comf_pool, choke_pool, ceil_pool) = collect_farm_candidates(
        conn,
        &form,
        &shelf,
        &mods_key,
        &mods_list,
        &fb_profile,
        ctx,
        &used_md5s,
        &mut rng,
        target_cols.as_deref(),
        &skillset_key,
        if target_cols.is_some() {
            Some(skillset_label.as_str())
        } else {
            None
        },
    )?;

    let comf_maps = pick_unique(&comf_pool, 6, &mut used_md5s, &mut seen_titles);
    let choke_maps = pick_unique(&choke_pool, 4, &mut used_md5s, &mut seen_titles);
    let ceil_maps = pick_unique(&ceil_pool, 4, &mut used_md5s, &mut seen_titles);

    let ranked_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM beatmaps WHERE status IN (1, 2)",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);

    let sections = vec![
        json!({
            "id": "comfortable",
            "title": ctx.t("be.farm.sec_comf_title", &[]),
            "subtitle": ctx.t("be.farm.sec_comf_sub", &[]),
            "maps": comf_maps,
        }),
        json!({
            "id": "chokes",
            "title": ctx.t("be.farm.sec_chokes_title", &[]),
            "subtitle": ctx.t("be.farm.sec_chokes_sub", &[]),
            "maps": choke_maps,
        }),
        json!({
            "id": "ceiling",
            "title": ctx.t("be.farm.sec_ceil_title", &[]),
            "subtitle": ctx.t("be.farm.sec_ceil_sub", &[]),
            "maps": ceil_maps,
        }),
    ];

    let all_md5s: Vec<String> = sections
        .iter()
        .filter_map(|s| s.get("maps").and_then(Value::as_array))
        .flatten()
        .filter_map(|m| m.get("md5").and_then(Value::as_str).map(String::from))
        .collect();

    Ok(json!({
        "lang": ctx.lang,
        "tagger_version": skillset_tagger::TAGGER_VERSION,
        "mods": mods_key,
        "mods_list": mods_list,
        "skillset": skillset_key,
        "skillset_label": skillset_label,
        "skillset_families": get_farm_skillset_families(ctx),
        "available_skillsets": list_available_farm_skillsets(conn, ctx),
        "ranked_maps_count": ranked_cnt,
        "form": form.to_json(),
        "shelf": {
            "has_top": shelf.has_top,
            "top_count": shelf.top_count,
            "pp_max": shelf.pp_max,
            "pp_top15": shelf.pp_top15,
            "pp_median": shelf.pp_median,
            "pp_floor": shelf.pp_floor,
        },
        "total_maps": all_md5s.len(),
        "md5s": all_md5s,
        "sections": sections,
    }))
}

fn farm_storage_key(today_local: &str, mods_key: &str, skillset_key: &str) -> String {
    if skillset_key == "auto" {
        format!("farm:{today_local}:{mods_key}")
    } else {
        format!("farm:{today_local}:{mods_key}:{skillset_key}")
    }
}

pub fn get_or_create_farm(
    conn: &Connection,
    mods: &str,
    refresh: bool,
    seed: Option<u64>,
    skillset: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let (mods_key, _) = pp_mods::normalize_mods(mods);
    let skillset_key = normalize_farm_skillset(Some(skillset));
    let (_, skillset_label) = resolve_skillset_collections(conn, &skillset_key, ctx);
    coach_engine::ensure_active_workouts_table(conn)?;

    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let fkey = farm_storage_key(&today_local, &mods_key, &skillset_key);

    if !refresh && seed.is_none() {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
                [&fkey],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("Failed to read active farm: {e}"))?;
        if let Some((created_at, w_json)) = row {
            if let Ok(mut saved) = serde_json::from_str::<Value>(&w_json) {
                let saved_cnt: usize = saved
                    .get("sections")
                    .and_then(Value::as_array)
                    .map(|secs| {
                        secs.iter()
                            .filter_map(|s| s.get("maps").and_then(Value::as_array).map(Vec::len))
                            .sum()
                    })
                    .unwrap_or(0);
                if saved_cnt > 0
                    && saved.get("lang").and_then(Value::as_str) == Some(ctx.lang.as_str())
                    && saved.get("tagger_version").and_then(Value::as_str)
                        == Some(skillset_tagger::TAGGER_VERSION)
                {
                    if let Some(obj) = saved.as_object_mut() {
                        obj.insert("form".to_string(), analyze_farm_form(conn, ctx).to_json());
                        obj.insert("skillset".to_string(), json!(skillset_key));
                        obj.insert("skillset_label".to_string(), json!(skillset_label));
                        obj.insert(
                            "skillset_families".to_string(),
                            json!(get_farm_skillset_families(ctx)),
                        );
                        obj.insert(
                            "available_skillsets".to_string(),
                            json!(list_available_farm_skillsets(conn, ctx)),
                        );
                    }
                    return annotate_farm_votes_and_progress(conn, saved, &created_at, ctx);
                }
            }
        }
    }

    let data = generate_farm_recommendations(conn, &mods_key, seed, &skillset_key, ctx)?;
    let now_utc = format_python_isoformat(Utc::now().fixed_offset());
    let annotated = annotate_farm_votes_and_progress(conn, data, &now_utc, ctx)?;
    let total_maps = annotated
        .get("total_maps")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if seed.is_none() && total_maps > 0 {
        if let Ok(serialized) = serde_json::to_string(&annotated) {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json)
                 VALUES (?, ?, ?)",
                params![fkey, now_utc, serialized],
            );
        }
    }
    Ok(annotated)
}

pub fn expand_farm_pool(
    conn: &Connection,
    mods: &str,
    section_id: Option<&str>,
    count: i64,
    skillset: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let (mods_key, mods_list) = pp_mods::normalize_mods(mods);
    let skillset_key = normalize_farm_skillset(Some(skillset));
    let (target_cols, skillset_label) = resolve_skillset_collections(conn, &skillset_key, ctx);
    let cnt = count.clamp(1, 6) as usize;

    let current = get_or_create_farm(conn, &mods_key, false, None, &skillset_key, ctx)?;
    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let fkey = farm_storage_key(&today_local, &mods_key, &skillset_key);
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
            [&fkey],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("Expand farm lookup failed: {e}"))?;

    let Some((created_at, w_json)) = row else {
        return Ok(json!({ "ok": true, "added": 0, "farm": current }));
    };

    let mut saved: Value = serde_json::from_str(&w_json)
        .map_err(|e| format!("Failed to parse saved farm: {e}"))?;
    let form = analyze_farm_form(conn, ctx);
    let shelf = load_pp_shelf(conn);
    let fb_profile = coach_engine::load_feedback_profile(conn, "farm")?;

    let mut used_md5s: HashSet<String> = HashSet::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    if let Some(secs) = saved.get("sections").and_then(Value::as_array) {
        for sec in secs {
            if let Some(maps) = sec.get("maps").and_then(Value::as_array) {
                for m in maps {
                    if let Some(md5) = m.get("md5").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        used_md5s.insert(md5.to_string());
                    }
                    let t = m
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_lowercase();
                    seen_titles.insert(t);
                }
            }
        }
    }

    let mut rng = SimpleRng::new(None);
    let (comf_pool, choke_pool, ceil_pool) = collect_farm_candidates(
        conn,
        &form,
        &shelf,
        &mods_key,
        &mods_list,
        &fb_profile,
        ctx,
        &used_md5s,
        &mut rng,
        target_cols.as_deref(),
        &skillset_key,
        if target_cols.is_some() {
            Some(skillset_label.as_str())
        } else {
            None
        },
    )?;

    let target_single = section_id.filter(|s| matches!(*s, "comfortable" | "chokes" | "ceiling"));
    let mut added_total: usize = 0;

    if let Some(secs) = saved.get_mut("sections").and_then(Value::as_array_mut) {
        for sec in secs.iter_mut() {
            let sid = sec.get("id").and_then(Value::as_str).unwrap_or("").to_string();
            let matches_target = match target_single {
                Some(t) => sid == t,
                None => matches!(sid.as_str(), "comfortable" | "chokes" | "ceiling"),
            };
            if !matches_target {
                continue;
            }
            let pool = match sid.as_str() {
                "comfortable" => &comf_pool,
                "chokes" => &choke_pool,
                "ceiling" => &ceil_pool,
                _ => continue,
            };
            let new_cards = pick_unique(pool, cnt, &mut used_md5s, &mut seen_titles);
            if !new_cards.is_empty() {
                added_total += new_cards.len();
                if let Some(maps) = sec.get_mut("maps").and_then(Value::as_array_mut) {
                    maps.extend(new_cards);
                }
            }
        }
    }

    if let Some(obj) = saved.as_object_mut() {
        obj.insert("form".to_string(), form.to_json());
        obj.insert("skillset".to_string(), json!(skillset_key));
        obj.insert("skillset_label".to_string(), json!(skillset_label));
        obj.insert(
            "skillset_families".to_string(),
            json!(get_farm_skillset_families(ctx)),
        );
        obj.insert(
            "available_skillsets".to_string(),
            json!(list_available_farm_skillsets(conn, ctx)),
        );
    }

    let annotated = annotate_farm_votes_and_progress(conn, saved, &created_at, ctx)?;
    if let Ok(serialized) = serde_json::to_string(&annotated) {
        let _ = conn.execute(
            "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
            params![serialized, fkey],
        );
    }

    Ok(json!({
        "ok": true,
        "added": added_total,
        "farm": annotated,
    }))
}

pub fn record_farm_feedback(
    conn: &Connection,
    md5: &str,
    vote: i64,
    collection: &str,
    mods: &str,
    skillset: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let (mods_key, _) = pp_mods::normalize_mods(mods);
    let skillset_key = normalize_farm_skillset(Some(skillset));
    coach_engine::ensure_feedback_table(conn)?;
    coach_engine::ensure_active_workouts_table(conn)?;

    let now_iso = format_python_isoformat(Utc::now().fixed_offset());
    let existing: Option<i64> = conn
        .query_row(
            "SELECT vote FROM workout_feedback WHERE md5 = ? AND goal = 'farm'",
            [md5],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Farm feedback lookup failed: {e}"))?;

    let final_vote = if vote == 1 && existing == Some(1) {
        0
    } else {
        vote
    };

    if final_vote == 0 {
        conn.execute(
            "DELETE FROM workout_feedback WHERE md5 = ? AND goal = 'farm'",
            [md5],
        )
        .map_err(|e| format!("Farm feedback delete failed: {e}"))?;
    } else {
        let bm: Option<(f64, f64, f64, f64, f64, f64, String)> = conn
            .query_row(
                "SELECT star_rating, bpm, ar, cs, od, length_ms, creator FROM beatmaps WHERE md5 = ?",
                [md5],
                |r| {
                    Ok((
                        r.get::<_, Option<f64>>(0)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                        r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    ))
                },
            )
            .optional()
            .map_err(|e| format!("Farm beatmap lookup failed: {e}"))?;
        let (sr, bpm, ar, cs, od, length_ms, creator) = bm.unwrap_or_default();
        conn.execute(
            "INSERT OR REPLACE INTO workout_feedback (
                 md5, goal, collection, vote, star_rating, bpm, ar, cs, od, length_ms, creator, updated_at
             ) VALUES (?, 'farm', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                md5,
                collection,
                if final_vote > 0 { 1i64 } else { -1i64 },
                sr,
                bpm,
                ar,
                cs,
                od,
                length_ms,
                creator,
                now_iso,
            ],
        )
        .map_err(|e| format!("Farm feedback upsert failed: {e}"))?;
    }

    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let fkey = farm_storage_key(&today_local, &mods_key, &skillset_key);
    let row: Option<String> = conn
        .query_row(
            "SELECT workout_json FROM active_workouts WHERE workout_key = ?",
            [&fkey],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Farm active lookup failed: {e}"))?;

    let mut removed = false;
    let mut removed_sec_id: Option<String> = None;
    if let Some(w_json) = row {
        if final_vote < 0 {
            if let Ok(mut saved) = serde_json::from_str::<Value>(&w_json) {
                if let Some(secs) = saved.get_mut("sections").and_then(Value::as_array_mut) {
                    for sec in secs.iter_mut() {
                        let sid = sec.get("id").and_then(Value::as_str).map(String::from);
                        if let Some(maps) = sec.get_mut("maps").and_then(Value::as_array_mut) {
                            let before_n = maps.len();
                            maps.retain(|m| m.get("md5").and_then(Value::as_str) != Some(md5));
                            if maps.len() < before_n {
                                removed = true;
                                if removed_sec_id.is_none() {
                                    removed_sec_id = sid;
                                }
                            }
                        }
                    }
                }
                if let Ok(serialized) = serde_json::to_string(&saved) {
                    let _ = conn.execute(
                        "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                        params![serialized, fkey],
                    );
                }
            }
        }
    }

    let farm = if let Some(ref sid) = removed_sec_id {
        match expand_farm_pool(conn, &mods_key, Some(sid.as_str()), 1, &skillset_key, ctx) {
            Ok(exp) => exp
                .get("farm")
                .cloned()
                .unwrap_or_else(|| {
                    get_or_create_farm(conn, &mods_key, false, None, &skillset_key, ctx)
                        .unwrap_or(Value::Null)
                }),
            Err(_) => get_or_create_farm(conn, &mods_key, false, None, &skillset_key, ctx)?,
        }
    } else {
        get_or_create_farm(conn, &mods_key, false, None, &skillset_key, ctx)?
    };
    Ok(json!({
        "ok": true,
        "vote": final_vote,
        "removed": removed,
        "farm": farm,
    }))
}
