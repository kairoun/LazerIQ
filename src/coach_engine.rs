use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Duration as ChronoDuration, Local, Utc};
use rusqlite::types::Value as SqlValue;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::analytics::{self, row_to_json_map, AnalyticsI18n};
use crate::i18n;
use crate::platform_utils::{self, configure_hidden_command};
use crate::pp_mods::{
    self, py_round, round1, round2, round3, BeatmapBaseRow, ReverseSqlWorkoutFilter,
};
use crate::settings::{FarmSettings, WorkoutSettings};
use crate::sync::{format_python_isoformat, parse_iso_dt};

/// Deterministic fast PRNG (SplitMix64) used for controlled variety jitter in workouts & farm picks.
#[derive(Debug, Clone)]
pub struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    pub fn new(seed: Option<u64>) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
        let s = match seed {
            Some(v) => v ^ 0x517c_c1b7_2722_0a95,
            None => {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(1);
                let ctr = COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed);
                nanos ^ ctr ^ (std::process::id() as u64).rotate_left(17)
            }
        };
        Self { state: s }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    pub fn uniform(&mut self, lo: f64, hi: f64) -> f64 {
        // 53 bits of precision in [0.0, 1.0)
        let u = ((self.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
        lo + (hi - lo) * u
    }
}

pub struct WorkoutGoalDef {
    pub id: &'static str,
    pub warmup: &'static [&'static str],
    pub core: &'static [&'static str],
    pub push: &'static [&'static str],
}

pub const WORKOUT_GOALS: &[WorkoutGoalDef] = &[
    WorkoutGoalDef {
        id: "auto",
        warmup: &["*streams/flow aim", "*jumps/wide & geometric", "*streams/bursts"],
        core: &[],
        push: &["*streams/spaced streams", "*jumps/cross-screen", "*streams/stamina"],
    },
    WorkoutGoalDef {
        id: "aim_control",
        warmup: &["*jumps/linear", "*jumps/wide & geometric"],
        core: &["*tech/aim control", "*tech/slider tech", "*jumps/sharp"],
        push: &["*jumps/cross-screen", "*jumps/sharp"],
    },
    WorkoutGoalDef {
        id: "streams_push",
        warmup: &["*streams/bursts", "*streams/flow aim"],
        core: &["*streams/flow aim", "*streams/stamina"],
        push: &["*streams/spaced streams", "*streams/stamina"],
    },
    WorkoutGoalDef {
        id: "speed_up",
        warmup: &["*streams/bursts", "*skillset/alt"],
        core: &["*streams/cutstreams", "*streams/speed"],
        push: &["*streams/speed", "*streams/stamina"],
    },
    WorkoutGoalDef {
        id: "consistency",
        warmup: &["*streams/flow aim", "*jumps/stamina"],
        core: &["*consistency/marathon", "*jumps/stamina"],
        push: &["*consistency/marathon", "*streams/spaced streams"],
    },
    WorkoutGoalDef {
        id: "reading_tech",
        warmup: &["*skillset/reading", "*tech/finger control"],
        core: &["*tech/slider tech", "*tech/finger control", "*tech/aim control"],
        push: &["*tech/slider tech", "*skillset/reading"],
    },
];

pub fn find_goal_def(goal: &str) -> &'static WorkoutGoalDef {
    WORKOUT_GOALS
        .iter()
        .find(|g| g.id == goal)
        .unwrap_or(&WORKOUT_GOALS[0])
}

pub fn normalize_coach_goal(goal_in: &str) -> String {
    let raw = goal_in.trim();
    if WORKOUT_GOALS.iter().any(|g| g.id == raw) {
        return raw.to_string();
    }
    if raw.starts_with('*') && raw.len() > 1 {
        return raw.to_string();
    }
    "auto".to_string()
}

fn goal_label_for(goal: &str, ctx: &CoachContext) -> String {
    if goal.starts_with('*') {
        ctx.localize_skillset(goal)
    } else {
        ctx.t(&format!("be.coach.goal_{goal}_label"), &[])
    }
}

pub fn list_available_coach_skillsets(conn: &Connection, ctx: &CoachContext) -> Vec<Value> {
    let Ok(mut stmt) = conn.prepare(
        "SELECT bc.collection_name AS name, COUNT(DISTINCT b.md5) AS cnt
         FROM beatmap_collections bc
         JOIN beatmaps b ON b.md5 = bc.md5
         WHERE b.star_rating > 0.5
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
                "map_count": cnt,
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct CoachContext {
    pub workout: WorkoutSettings,
    pub farm: FarmSettings,
    pub osu_files_dir: PathBuf,
    pub realm_path: PathBuf,
    pub realm_bridge_bin: PathBuf,
    pub locales_dir: PathBuf,
    pub lang: String,
    pub override_osu_running: Option<bool>,
}

impl CoachContext {
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let bundle = i18n::get_bundle_in(&self.locales_dir, Some(&self.lang));
        let tmpl = if let Some(v) = bundle.get(key) {
            v.clone()
        } else {
            i18n::get_bundle_in(&self.locales_dir, Some("en"))
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_string())
        };
        i18n::format_safe_template(&tmpl, args)
    }

    pub fn analytics_i18n(&self) -> AnalyticsI18n<'_> {
        AnalyticsI18n {
            locales_dir: &self.locales_dir,
            lang: &self.lang,
        }
    }

    pub fn localize_skillset(&self, raw: &str) -> String {
        let stripped = raw.trim().trim_start_matches('*');
        if stripped.is_empty() {
            return String::new();
        }
        let key = format!("skillset.{}", stripped.to_lowercase());
        let res = self.t(&key, &[]);
        if res != key {
            res
        } else {
            stripped.to_string()
        }
    }

    pub fn plural_misses(&self, n: i64) -> String {
        let n_abs = n.unsigned_abs();
        let n_str = n_abs.to_string();
        if self.lang == "ru" {
            let mod10 = n_abs % 10;
            let mod100 = n_abs % 100;
            if mod10 == 1 && mod100 != 11 {
                return self.t("plural.miss_one", &[("n", &n_str)]);
            }
            if (2..=4).contains(&mod10) && !(12..=14).contains(&mod100) {
                return self.t("plural.miss_few", &[("n", &n_str)]);
            }
            return self.t("plural.miss_many", &[("n", &n_str)]);
        }
        if n_abs == 1 {
            self.t("plural.miss_one", &[("n", &n_str)])
        } else {
            self.t("plural.miss_other", &[("n", &n_str)])
        }
    }

    pub fn is_osu_running(&self) -> bool {
        self.override_osu_running
            .unwrap_or_else(platform_utils::is_osu_lazer_running)
    }
}

pub fn get_workout_goals_list(ctx: &CoachContext) -> Vec<Value> {
    WORKOUT_GOALS
        .iter()
        .map(|g| {
            json!({
                "id": g.id,
                "label": ctx.t(&format!("be.coach.goal_{}_label", g.id), &[]),
                "desc": ctx.t(&format!("be.coach.goal_{}_desc", g.id), &[]),
            })
        })
        .collect()
}

fn subtype_label(ctx: &CoachContext, sub: &str) -> String {
    let key = format!("miss.{sub}");
    let res = ctx.t(&key, &[]);
    if res != key {
        res
    } else if !sub.is_empty() {
        sub.to_string()
    } else {
        "miss".to_string()
    }
}

pub fn build_weekly_report(
    conn: &Connection,
    days: i64,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let tr = ctx.analytics_i18n();
    let ov_recent = analytics::get_overview(conn, days, None, None, &tr)?;
    let ov_base = analytics::get_overview(conn, 60, None, None, &tr)?;

    let rs_r = ov_recent
        .get("replay_summary")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let rs_b = ov_base
        .get("replay_summary")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let ur_r = rs_r.get("avg_ur").and_then(Value::as_f64);
    let ur_b = rs_b.get("avg_ur").and_then(Value::as_f64);
    let ur_delta = match (ur_r, ur_b) {
        (Some(r), Some(b)) => Some(round1(r - b)),
        _ => None,
    };

    let ref_dt_str = ov_recent
        .get("reference_date")
        .and_then(Value::as_str)
        .unwrap_or("");
    let ref_dt = parse_iso_dt(ref_dt_str).unwrap_or_else(|| Utc::now().fixed_offset());
    let cut_r = format_python_isoformat(ref_dt - ChronoDuration::days(days));
    let cut_b = format_python_isoformat(ref_dt - ChronoDuration::days(60));

    let (n_r, acc_r_raw, sr_r_raw, miss_r_raw, s_cnt_r): (i64, Option<f64>, Option<f64>, Option<f64>, i64) =
        conn.query_row(
            "SELECT COUNT(*) AS n, AVG(s.acc) AS acc, AVG(COALESCE(b.star_rating, 0)) AS sr,
                    AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
                    COALESCE(SUM(CASE WHEN s.rank_int >= 4 THEN 1 ELSE 0 END), 0) AS s_cnt
             FROM scores s LEFT JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.source = 'local' AND s.date_utc >= ?",
            [&cut_r],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| format!("Weekly recent query failed: {e}"))?;

    let (n_b, acc_b_raw, sr_b_raw, miss_b_raw, s_cnt_b): (i64, Option<f64>, Option<f64>, Option<f64>, i64) =
        conn.query_row(
            "SELECT COUNT(*) AS n, AVG(s.acc) AS acc, AVG(COALESCE(b.star_rating, 0)) AS sr,
                    AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
                    COALESCE(SUM(CASE WHEN s.rank_int >= 4 THEN 1 ELSE 0 END), 0) AS s_cnt
             FROM scores s LEFT JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.source = 'local' AND s.date_utc >= ? AND s.date_utc < ?",
            [&cut_b, &cut_r],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| format!("Weekly base query failed: {e}"))?;

    let (sess_count, sess_dur_min): (i64, f64) = conn
        .query_row(
            "SELECT COUNT(*), COALESCE(SUM(duration_min), 0.0) FROM sessions WHERE started_at >= ?",
            [&cut_r],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| format!("Weekly sessions query failed: {e}"))?;

    let acc_r = acc_r_raw.map(round2);
    let acc_b = acc_b_raw.map(round2);
    let sr_r = sr_r_raw.map(round2);
    let sr_b = sr_b_raw.map(round2);
    let miss_r = miss_r_raw.map(round1);
    let miss_b = miss_b_raw.map(round1);
    let s_rate_r = if n_r > 0 {
        Some(round1(100.0 * (s_cnt_r as f64) / (n_r as f64)))
    } else {
        None
    };
    let s_rate_b = if n_b > 0 {
        Some(round1(100.0 * (s_cnt_b as f64) / (n_b as f64)))
    } else {
        None
    };

    let form_items = ov_recent
        .get("form")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rising: Vec<Value> = form_items
        .iter()
        .filter(|f| f.get("status").and_then(Value::as_str) == Some("hot"))
        .take(3)
        .cloned()
        .collect();
    let declining: Vec<Value> = form_items
        .iter()
        .filter(|f| f.get("status").and_then(Value::as_str) == Some("cold"))
        .take(3)
        .cloned()
        .collect();
    let neglected = ov_recent
        .get("neglected")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut priorities: Vec<Value> = Vec::new();
    let err = rs_r
        .get("errors")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let get_err = |k: &str| -> i64 { err.get(k).and_then(Value::as_i64).unwrap_or(0) };
    let aim_m = get_err("aim_misses");
    let tap_m = get_err("tap_misses");
    let tot_err_m = aim_m + tap_m;
    let aim_ahead = get_err("aim_ahead");
    let aim_behind = get_err("aim_behind");
    let undershoot = get_err("undershoot");

    if aim_m > 0 && (aim_ahead as f64) / (aim_m.max(1) as f64) >= 0.42 {
        let pct = py_round(100.0 * (aim_ahead as f64) / (aim_m.max(1) as f64), 0) as i64;
        let pct_s = pct.to_string();
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_aim_ahead_title", &[("pct", &pct_s)]),
            "text": ctx.t("be.coach.prio_aim_ahead_text", &[]),
            "goal": "aim_control",
        }));
    } else if aim_m > 0 && ((undershoot + aim_behind) as f64) / (aim_m.max(1) as f64) >= 0.48 {
        let pct = py_round(
            100.0 * ((undershoot + aim_behind) as f64) / (aim_m.max(1) as f64),
            0,
        ) as i64;
        let pct_s = pct.to_string();
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_aim_late_title", &[("pct", &pct_s)]),
            "text": ctx.t("be.coach.prio_aim_late_text", &[]),
            "goal": "aim_control",
        }));
    }

    let push_cold_prio = |cold_item: &Value, priorities: &mut Vec<Value>| {
        let col_raw = cold_item
            .get("collection")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_start_matches('*');
        let col_label = ctx.localize_skillset(col_raw);
        let d_acc = cold_item.get("acc_delta").and_then(Value::as_f64);
        let d_miss = cold_item.get("misses_delta").and_then(Value::as_f64);
        let mut detail = Vec::new();
        if let Some(da) = d_acc {
            detail.push(format!("Acc {da:+.2}%"));
        }
        if let Some(dm) = d_miss {
            let dm_s = format!("{dm:+.1}");
            detail.push(ctx.t("overview.card_misses", &[("val", &dm_s)]));
        }
        let detail_str = if detail.is_empty() {
            ctx.t("be.coach.prio_cold_fallback", &[])
        } else {
            detail.join(", ")
        };
        let ref_sr = cold_item
            .get("recent")
            .and_then(|r| r.get("sr"))
            .and_then(Value::as_f64)
            .filter(|&v| v != 0.0)
            .or(sr_r.filter(|&v| v != 0.0))
            .or(sr_b.filter(|&v| v != 0.0))
            .unwrap_or(4.5);
        let sr_s = format!("{:.1}", (ref_sr - 0.35).max(1.0));
        let goal = if col_raw.contains("stream") {
            "streams_push"
        } else if col_raw.contains("tech") {
            "reading_tech"
        } else {
            "aim_control"
        };
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_cold_title", &[("col", &col_label)]),
            "text": ctx.t("be.coach.prio_cold_text", &[("detail", &detail_str), ("sr", &sr_s)]),
            "goal": goal,
        }));
    };

    if let Some(top_cold) = declining.first() {
        push_cold_prio(top_cold, &mut priorities);
    }

    if let (Some(mr), Some(mb)) = (miss_r, miss_b) {
        if (mr - mb) >= 1.2 {
            let cur_s = format!("{mr:.1}");
            let base_s = format!("{mb:.1}");
            priorities.push(json!({
                "title": ctx.t("be.coach.prio_misses_title", &[("cur", &cur_s), ("base", &base_s)]),
                "text": ctx.t("be.coach.prio_misses_text", &[]),
                "goal": "consistency",
            }));
        }
    }

    if priorities.len() < 3
        && tap_m > 0
        && tot_err_m >= 5
        && (tap_m as f64) / (tot_err_m.max(1) as f64) >= 0.40
    {
        let tap_pct = py_round(100.0 * (tap_m as f64) / (tot_err_m.max(1) as f64), 0) as i64;
        let pct_s = tap_pct.to_string();
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_tap_title", &[("pct", &pct_s)]),
            "text": ctx.t("be.coach.prio_tap_text", &[]),
            "goal": "streams_push",
        }));
    }

    if priorities.len() < 3 {
        if let Some(nerve_r) = rs_r.get("avg_nerve_ratio").and_then(Value::as_f64) {
            if nerve_r >= 1.15 {
                let ratio_s = format!("{nerve_r:.2}");
                priorities.push(json!({
                    "title": ctx.t("be.coach.prio_nerve_title", &[("ratio", &ratio_s)]),
                    "text": ctx.t("be.coach.prio_nerve_text", &[]),
                    "goal": "consistency",
                }));
            }
        }
    }

    if priorities.len() < 3 && declining.len() >= 2 {
        push_cold_prio(&declining[1], &mut priorities);
    }

    if priorities.len() < 3 {
        if let Some(top_rusty) = neglected.first() {
            let r_col = top_rusty
                .get("collection")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_start_matches('*');
            let r_col_label = ctx.localize_skillset(r_col);
            let days_idle = top_rusty
                .get("days_idle")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .to_string();
            let goal = if r_col.contains("stream") {
                "streams_push"
            } else if r_col.contains("tech") {
                "reading_tech"
            } else {
                "auto"
            };
            priorities.push(json!({
                "title": ctx.t("be.coach.prio_rusty_title", &[("col", &r_col_label), ("days", &days_idle)]),
                "text": ctx.t("be.coach.prio_rusty_text", &[("col", &r_col_label)]),
                "goal": goal,
            }));
        }
    }

    if priorities.len() < 3 {
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_steady_title", &[]),
            "text": ctx.t("be.coach.prio_steady_text", &[]),
            "goal": "auto",
        }));
    }

    if priorities.len() < 3 {
        priorities.push(json!({
            "title": ctx.t("be.coach.prio_push_title", &[]),
            "text": ctx.t("be.coach.prio_push_text", &[]),
            "goal": "auto",
        }));
    }

    let aim_miss_pct = if tot_err_m > 0 {
        Some(py_round(100.0 * (aim_m as f64) / (tot_err_m as f64), 0) as i64)
    } else {
        None
    };

    Ok(json!({
        "days": days,
        "window": ov_recent.get("window").cloned().unwrap_or_else(|| json!({})),
        "metrics": {
            "plays": n_r,
            "sessions": sess_count,
            "hours": round1(sess_dur_min / 60.0),
            "s_ranks": s_cnt_r,
            "s_rate": s_rate_r,
            "s_rate_delta": match (s_rate_r, s_rate_b) { (Some(r), Some(b)) => Some(round1(r - b)), _ => None },
            "avg_misses": miss_r,
            "misses_delta": match (miss_r, miss_b) { (Some(r), Some(b)) => Some(round1(r - b)), _ => None },
            "aim_miss_pct": aim_miss_pct,
            "avg_acc": acc_r,
            "acc_delta": match (acc_r, acc_b) { (Some(r), Some(b)) => Some(round2(r - b)), _ => None },
            "avg_sr": sr_r,
            "sr_delta": match (sr_r, sr_b) { (Some(r), Some(b)) => Some(round2(r - b)), _ => None },
            "avg_ur": ur_r,
            "ur_delta": ur_delta,
            "avg_offset_ms": rs_r.get("avg_offset_ms").cloned().unwrap_or(Value::Null),
            "avg_nerve_ratio": rs_r.get("avg_nerve_ratio").cloned().unwrap_or(Value::Null),
        },
        "rising": rising,
        "declining": declining,
        "neglected": neglected.into_iter().take(3).collect::<Vec<_>>(),
        "priorities": priorities.into_iter().take(3).collect::<Vec<_>>(),
    }))
}

pub fn build_session_debrief(
    conn: &Connection,
    session_id: Option<i64>,
    ctx: &CoachContext,
) -> Result<Option<Value>, String> {
    let target_sid = match session_id {
        Some(sid) => sid,
        None => {
            let sid_opt: Option<i64> = conn
                .query_row(
                    "SELECT session_id FROM sessions WHERE plays_count >= 2 ORDER BY started_at DESC LIMIT 1",
                    [],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| format!("Debrief latest session query failed: {e}"))?;
            match sid_opt {
                Some(s) => s,
                None => {
                    let fallback: Option<i64> = conn
                        .query_row(
                            "SELECT session_id FROM sessions ORDER BY started_at DESC LIMIT 1",
                            [],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| format!("Debrief fallback session query failed: {e}"))?;
                    let Some(s) = fallback else {
                        return Ok(None);
                    };
                    s
                }
            }
        }
    };

    let Some(detail) = analytics::get_session_detail(conn, target_sid)? else {
        return Ok(None);
    };

    let mut sess = detail
        .get("session")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let plays = detail
        .get("plays")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let (base_acc_raw, base_miss_raw, base_ur_raw): (Option<f64>, Option<f64>, Option<f64>) = conn
        .query_row(
            "SELECT AVG(s.acc) AS acc, AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
                    AVG(CASE WHEN ra.ur BETWEEN 25 AND 300 THEN ra.ur END) AS ur
             FROM scores s
             LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
             WHERE s.source = 'local'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(|e| format!("Debrief baseline query failed: {e}"))?;

    let base_ur = base_ur_raw.map(round1);
    let base_acc = base_acc_raw.map(round2);
    let base_miss = base_miss_raw.map(round1);

    let n_plays = plays.len();
    let sess_avg_miss = if n_plays > 0 {
        let sum_m: i64 = plays
            .iter()
            .map(|p| p.get("nmiss").and_then(Value::as_i64).unwrap_or(0))
            .sum();
        Some(round1((sum_m as f64) / (n_plays as f64)))
    } else {
        None
    };
    let sess_s_ranks: usize = plays
        .iter()
        .filter(|p| {
            matches!(
                p.get("grade").and_then(Value::as_str).unwrap_or(""),
                "S" | "SH" | "SS" | "SSH"
            )
        })
        .count();
    let sess_s_rate = if n_plays > 0 {
        round1(100.0 * (sess_s_ranks as f64) / (n_plays as f64))
    } else {
        0.0
    };

    let sess_avg_ur = sess.get("avg_ur").and_then(Value::as_f64);
    let sess_avg_acc = sess.get("avg_acc").and_then(Value::as_f64);

    let ur_delta = match (sess_avg_ur, base_ur) {
        (Some(su), Some(bu)) => Some(round1(su - bu)),
        _ => None,
    };
    let acc_delta = match (sess_avg_acc, base_acc) {
        (Some(sa), Some(ba)) => Some(round2(sa - ba)),
        _ => None,
    };
    let miss_delta = match (sess_avg_miss, base_miss) {
        (Some(sm), Some(bm)) => Some(round1(sm - bm)),
        _ => None,
    };

    // Best play: Python max() preserves first on tie
    let mut best_play: Option<&Value> = None;
    let mut best_play_score = f64::NEG_INFINITY;
    for p in &plays {
        let pp_v = p.get("pp").and_then(Value::as_f64).unwrap_or(0.0);
        let sr_v = p.get("star_rating").and_then(Value::as_f64).unwrap_or(0.0);
        let acc_v = p.get("acc").and_then(Value::as_f64).unwrap_or(0.0);
        let nm_v = p.get("nmiss").and_then(Value::as_f64).unwrap_or(0.0);
        let sc = pp_v * 0.02 + sr_v * (acc_v / 100.0) - nm_v * 0.12;
        if best_play.is_none() || sc > best_play_score {
            best_play_score = sc;
            best_play = Some(p);
        }
    }

    let plays_by_id: HashMap<&str, &Value> = plays
        .iter()
        .filter_map(|p| p.get("score_id").and_then(Value::as_str).map(|id| (id, p)))
        .collect();
    let score_ids: Vec<String> = plays
        .iter()
        .filter_map(|p| p.get("score_id").and_then(Value::as_str).map(String::from))
        .collect();

    let mut subtype_counts: HashMap<String, usize> = HashMap::new();
    let mut subtype_first: HashMap<String, usize> = HashMap::new();
    let mut pattern_counts: HashMap<String, usize> = HashMap::new();
    let mut pattern_first: HashMap<String, usize> = HashMap::new();
    let mut seq = 0usize;
    let mut moments: Vec<(f64, Value)> = Vec::new();

    if !score_ids.is_empty() {
        let ph = vec!["?"; score_ids.len()].join(",");
        let sql = format!(
            "SELECT score_id, error_events_json FROM replay_analysis WHERE score_id IN ({ph})"
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("Debrief replay query failed: {e}"))?;
        let params_v: Vec<SqlValue> = score_ids.into_iter().map(SqlValue::Text).collect();
        let rows = stmt
            .query_map(params_from_iter(params_v.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?
                        .unwrap_or_else(|| "[]".to_string()),
                ))
            })
            .map_err(|e| format!("Debrief replay read failed: {e}"))?;

        for item in rows.flatten() {
            let (sid, ev_json) = item;
            let Some(&p) = plays_by_id.get(sid.as_str()) else {
                continue;
            };
            let evs: Vec<Value> = serde_json::from_str(&ev_json).unwrap_or_default();
            for ev in &evs {
                let sub = ev
                    .get("subtype")
                    .and_then(Value::as_str)
                    .unwrap_or("other")
                    .to_string();
                let pat = ev
                    .get("pattern")
                    .and_then(Value::as_str)
                    .unwrap_or("other")
                    .to_string();
                subtype_first.entry(sub.clone()).or_insert_with(|| {
                    seq += 1;
                    seq
                });
                *subtype_counts.entry(sub).or_insert(0) += 1;
                pattern_first.entry(pat.clone()).or_insert_with(|| {
                    seq += 1;
                    seq
                });
                *pattern_counts.entry(pat).or_insert(0) += 1;
            }
            if !evs.is_empty() {
                let chosen = evs
                    .iter()
                    .find(|e| {
                        matches!(
                            e.get("pattern").and_then(Value::as_str),
                            Some("stream" | "jump" | "burst")
                        )
                    })
                    .unwrap_or(&evs[0]);
                let p_acc = p.get("acc").and_then(Value::as_f64).unwrap_or(0.0);
                let p_sr = p.get("star_rating").and_then(Value::as_f64).unwrap_or(0.0);
                let choke_score = p_acc + p_sr * 3.0 - (evs.len() as f64) * 0.5;
                let sub_str = chosen.get("subtype").and_then(Value::as_str).unwrap_or("");
                moments.push((
                    choke_score,
                    json!({
                        "score_id": p.get("score_id").cloned().unwrap_or(Value::Null),
                        "md5": p.get("md5").cloned().unwrap_or(Value::Null),
                        "title": p.get("title").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or("?"),
                        "diff_name": p.get("diff_name").and_then(Value::as_str).unwrap_or(""),
                        "star_rating": round2(p_sr),
                        "acc": round2(p_acc),
                        "ur": p.get("ur").cloned().unwrap_or(Value::Null),
                        "timestamp": chosen.get("timestamp").and_then(Value::as_str).unwrap_or("00:00:000"),
                        "pattern": chosen.get("pattern").and_then(Value::as_str).unwrap_or("other"),
                        "subtype": sub_str,
                        "reason_ru": subtype_label(ctx, sub_str),
                        "offset_ms": chosen.get("offset_ms").cloned().unwrap_or(Value::Null),
                    }),
                ));
            }
        }
    }

    moments.sort_by(|a, b| b.0.total_cmp(&a.0));
    let top_moments: Vec<Value> = moments.into_iter().take(3).map(|(_, v)| v).collect();

    let verdict = if acc_delta.is_some_and(|d| d >= 0.7)
        && miss_delta.map_or(true, |dm| dm <= 0.3)
    {
        let delta_s = format!("{:.2}", acc_delta.unwrap());
        let sr_s = sess_s_ranks.to_string();
        let tot_s = n_plays.to_string();
        ctx.t(
            "be.coach.debrief_strong",
            &[("delta", &delta_s), ("s_ranks", &sr_s), ("total", &tot_s)],
        )
    } else if miss_delta.is_some_and(|dm| dm <= -1.2) {
        let cur_s = format!("{:.1}", sess_avg_miss.unwrap_or(0.0));
        let delta_s = format!("{:.1}", miss_delta.unwrap().abs());
        ctx.t(
            "be.coach.debrief_clean",
            &[("cur", &cur_s), ("delta", &delta_s)],
        )
    } else if acc_delta.is_some_and(|da| da <= -1.0) || miss_delta.is_some_and(|dm| dm >= 2.0) {
        let acc_s = format!("{:.1}", sess_avg_acc.unwrap_or(0.0));
        let miss_s = format!("{:.1}", sess_avg_miss.unwrap_or(0.0));
        ctx.t(
            "be.coach.debrief_tough",
            &[("acc", &acc_s), ("misses", &miss_s)],
        )
    } else {
        let dom = sess
            .get("dominant_collection")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_start_matches('*');
        let focus = if dom.is_empty() {
            ctx.t("be.coach.debrief_mixed", &[])
        } else {
            ctx.localize_skillset(dom)
        };
        let plays_s = sess
            .get("plays_count")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .to_string();
        ctx.t(
            "be.coach.debrief_steady",
            &[("plays", &plays_s), ("focus", &focus)],
        )
    };

    let top_sub = subtype_counts
        .iter()
        .min_by(|(k1, c1), (k2, c2)| c2.cmp(c1).then_with(|| subtype_first[*k1].cmp(&subtype_first[*k2])))
        .map(|(k, &c)| (k.clone(), c));
    let top_pat = pattern_counts
        .iter()
        .min_by(|(k1, c1), (k2, c2)| c2.cmp(c1).then_with(|| pattern_first[*k1].cmp(&pattern_first[*k2])))
        .map(|(k, &c)| (k.clone(), c));

    let mut takeaways: Vec<String> = Vec::new();
    if let Some((sub, cnt)) = top_sub {
        let rsn = subtype_label(ctx, &sub);
        let cnt_s = cnt.to_string();
        takeaways.push(ctx.t(
            "be.coach.takeaway_sub",
            &[("reason", &rsn), ("count", &cnt_s)],
        ));
    }
    if let Some((pat, cnt)) = top_pat {
        if pat != "other" {
            let cnt_s = cnt.to_string();
            takeaways.push(ctx.t(
                "be.coach.takeaway_pat",
                &[("pattern", &pat), ("count", &cnt_s)],
            ));
        }
    }
    if let Some(fat_acc) = sess.get("fatigue_acc_delta").and_then(Value::as_f64) {
        if fat_acc <= -0.8 {
            let ds = format!("{:.1}", fat_acc.abs());
            takeaways.push(ctx.t("be.coach.takeaway_fat_drop", &[("delta", &ds)]));
        } else if fat_acc >= 0.6 {
            let ds = format!("{fat_acc:.1}");
            takeaways.push(ctx.t("be.coach.takeaway_fat_up", &[("delta", &ds)]));
        }
    }

    let recent_sessions: Vec<Value> = {
        let mut stmt = conn
            .prepare(
                "SELECT session_id, started_at, plays_count, duration_min, avg_acc, avg_ur, dominant_collection
                 FROM sessions ORDER BY started_at DESC LIMIT 20",
            )
            .map_err(|e| format!("Recent sessions query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        let iter = stmt
            .query_map([], |r| row_to_json_map(r, &col_names))
            .map_err(|e| format!("Recent sessions read failed: {e}"))?;
        let mut out = Vec::new();
        for item in iter.flatten() {
            out.push(Value::Object(item));
        }
        out
    };

    sess.insert("avg_misses".to_string(), json!(sess_avg_miss));
    sess.insert("s_ranks".to_string(), json!(sess_s_ranks));
    sess.insert("s_rate".to_string(), json!(sess_s_rate));

    Ok(Some(json!({
        "session": Value::Object(sess),
        "verdict": verdict,
        "takeaways": takeaways,
        "deltas": {
            "ur_delta": ur_delta,
            "acc_delta": acc_delta,
            "miss_delta": miss_delta,
            "base_ur": base_ur,
            "base_acc": base_acc,
            "base_miss": base_miss,
        },
        "best_play": best_play.cloned().unwrap_or(Value::Null),
        "top_moments": top_moments,
        "recent_sessions": recent_sessions,
    })))
}

// ---------------- FEEDBACK & PREFERENCE SCORING ----------------

pub fn ensure_feedback_table(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS workout_feedback (
            md5 TEXT NOT NULL,
            goal TEXT NOT NULL DEFAULT 'auto',
            collection TEXT DEFAULT '',
            vote INTEGER NOT NULL,
            star_rating REAL DEFAULT 0.0,
            bpm REAL DEFAULT 0.0,
            ar REAL DEFAULT 0.0,
            cs REAL DEFAULT 0.0,
            od REAL DEFAULT 0.0,
            length_ms REAL DEFAULT 0.0,
            creator TEXT DEFAULT '',
            updated_at TEXT NOT NULL,
            PRIMARY KEY (md5, goal)
        );",
    )
    .map_err(|e| format!("Failed to ensure workout_feedback table: {e}"))
}

pub fn ensure_active_workouts_table(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS active_workouts (
            workout_key TEXT PRIMARY KEY,
            created_at TEXT NOT NULL,
            workout_json TEXT NOT NULL
        );",
    )
    .map_err(|e| format!("Failed to ensure active_workouts table: {e}"))
}

#[derive(Debug, Clone)]
pub struct FeedbackFeat {
    pub goal: String,
    pub collection: String,
    pub sr: f64,
    pub bpm: f64,
    pub ar: f64,
    pub cs: f64,
    pub length_ms: f64,
    pub creator: String,
    pub same_goal: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FeedbackProfile {
    pub votes_by_md5: HashMap<String, i64>,
    pub disliked_md5s: HashSet<String>,
    pub liked_feats: Vec<FeedbackFeat>,
    pub disliked_feats: Vec<FeedbackFeat>,
}

pub fn load_feedback_profile(conn: &Connection, goal: &str) -> Result<FeedbackProfile, String> {
    ensure_feedback_table(conn)?;
    let mut stmt = conn
        .prepare(
            "SELECT md5, goal, collection, vote, star_rating, bpm, ar, cs, od, length_ms, creator
             FROM workout_feedback
             ORDER BY updated_at DESC",
        )
        .map_err(|e| format!("Feedback query failed: {e}"))?;

    let mut votes_for_goal: HashMap<String, i64> = HashMap::new();
    let mut disliked_md5s: HashSet<String> = HashSet::new();
    let mut disliked_counts: HashMap<String, usize> = HashMap::new();
    let mut liked_feats: Vec<FeedbackFeat> = Vec::new();
    let mut disliked_feats: Vec<FeedbackFeat> = Vec::new();

    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, i64>(3)?,
                r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(6)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                r.get::<_, Option<String>>(10)?.unwrap_or_default(),
            ))
        })
        .map_err(|e| format!("Feedback read failed: {e}"))?;

    for item in rows.flatten() {
        let (md5, g, col, v, sr, bpm, ar, cs, length_ms, creator) = item;
        if g == goal {
            votes_for_goal.insert(md5.clone(), v);
            if v < 0 {
                disliked_md5s.insert(md5.clone());
            }
        }
        if v < 0 {
            *disliked_counts.entry(md5).or_insert(0) += 1;
        }
        let same_goal = g == goal;
        let feat = FeedbackFeat {
            goal: g,
            collection: col,
            sr,
            bpm,
            ar,
            cs,
            length_ms,
            creator: creator.trim().to_lowercase(),
            same_goal,
        };
        if v > 0 {
            liked_feats.push(feat);
        } else if v < 0 && same_goal {
            disliked_feats.push(feat);
        }
    }

    for (md5, cnt) in disliked_counts {
        if cnt >= 2 {
            disliked_md5s.insert(md5);
        }
    }

    liked_feats.truncate(60);
    disliked_feats.truncate(60);

    Ok(FeedbackProfile {
        votes_by_md5: votes_for_goal,
        disliked_md5s,
        liked_feats,
        disliked_feats,
    })
}

pub struct CandPrefFeatures<'a> {
    pub collection: &'a str,
    pub bpm: f64,
    pub ar: f64,
    pub cs: f64,
    pub length_ms: f64,
    pub creator: &'a str,
}

pub fn preference_score(
    cand: &CandPrefFeatures<'_>,
    liked_feats: &[FeedbackFeat],
    disliked_feats: &[FeedbackFeat],
) -> f64 {
    if liked_feats.is_empty() && disliked_feats.is_empty() {
        return 0.0;
    }
    let creator_low = cand.creator.trim().to_lowercase();

    let sim = |f: &FeedbackFeat| -> f64 {
        let mut s = 0.0;
        if !cand.collection.is_empty() && f.collection == cand.collection {
            s += 1.0;
        }
        if cand.bpm > 0.0 && f.bpm > 0.0 {
            let diff_bpm = (cand.bpm - f.bpm).abs();
            if diff_bpm <= 12.0 {
                s += 0.9;
            } else if diff_bpm <= 25.0 {
                s += 0.4;
            }
        }
        if cand.ar > 0.0 && f.ar > 0.0 && (cand.ar - f.ar).abs() <= 0.4 {
            s += 0.45;
        }
        if cand.cs > 0.0 && f.cs > 0.0 && (cand.cs - f.cs).abs() <= 0.4 {
            s += 0.45;
        }
        if cand.length_ms > 0.0 && f.length_ms > 0.0 {
            let ratio = cand.length_ms.min(f.length_ms) / cand.length_ms.max(f.length_ms);
            if ratio >= 0.72 {
                s += 0.35;
            }
        }
        if !creator_low.is_empty() && !f.creator.is_empty() && creator_low == f.creator {
            s += 0.65;
        }
        s * if f.same_goal { 1.35 } else { 0.75 }
    };

    let boost = if !liked_feats.is_empty() {
        let mut sims: Vec<f64> = liked_feats.iter().map(&sim).collect();
        sims.sort_by(|a, b| b.total_cmp(a));
        let top = &sims[..sims.len().min(4)];
        top.iter().sum::<f64>() / (top.len().max(1) as f64)
    } else {
        0.0
    };

    let penalty = if !disliked_feats.is_empty() {
        let mut psims: Vec<f64> = disliked_feats.iter().map(&sim).collect();
        psims.sort_by(|a, b| b.total_cmp(a));
        let top = &psims[..psims.len().min(4)];
        (top.iter().sum::<f64>() / (top.len().max(1) as f64)) * 1.15
    } else {
        0.0
    };

    round3(boost - penalty)
}

// ---------------- 3-PHASE WORKOUT GENERATION ----------------

#[derive(Debug, Clone)]
struct CandidateRow {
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
    base_stats: Option<Value>,
}

struct PhaseSpec {
    title: String,
    collections: Vec<String>,
    sr_lo: f64,
    sr_hi: f64,
    target_sr: String,
    prefer_long: bool,
    dur_frac: f64,
}

#[allow(clippy::too_many_arguments)]
fn query_phase_maps(
    conn: &Connection,
    collections: &[String],
    sr_lo: f64,
    sr_hi: f64,
    used: &mut HashSet<String>,
    seen_titles: &mut HashSet<String>,
    recent_md5s: &HashSet<String>,
    fb_profile: &FeedbackProfile,
    ctx: &CoachContext,
    rng: &mut SimpleRng,
    prefer_long: bool,
    target_min: Option<f64>,
    max_count: Option<usize>,
    mods: &str,
) -> Result<Vec<Value>, String> {
    let wcfg = &ctx.workout;
    let excluded_cols: HashSet<&str> = wcfg.excluded_collections.iter().map(String::as_str).collect();
    let mut active_cols: Vec<String> = collections
        .iter()
        .filter(|c| !excluded_cols.contains(c.as_str()))
        .cloned()
        .collect();
    if active_cols.is_empty() {
        active_cols = collections.to_vec();
    }
    if active_cols.is_empty() {
        return Ok(Vec::new());
    }

    let ph = vec!["?"; active_cols.len()].join(",");
    let (mods_key, mods_list) = pp_mods::normalize_mods(mods);
    let is_modded = mods_key != "NM";
    let has_dt = mods_list.iter().any(|m| m == "DT");

    let ar_min = wcfg.ar_min;
    let ar_max = wcfg.ar_max;
    let cs_min = wcfg.cs_min;
    let cs_max = wcfg.cs_max;
    let bpm_min = wcfg.bpm_min.map(|v| v as f64);
    let bpm_max = wcfg.bpm_max.map(|v| v as f64);
    let len_min_sec = wcfg.len_min_sec;
    let len_max_sec = wcfg.len_max_sec;

    let eff_len_lo = match len_min_sec {
        Some(v) => (v as f64) * 1000.0,
        None if prefer_long => 180_000.0,
        None if has_dt => 55_000.0,
        None => 75_000.0,
    };
    let mut eff_len_hi = match len_max_sec {
        Some(v) => (v as f64) * 1000.0,
        None if prefer_long => 480_000.0,
        None => 270_000.0,
    };
    if eff_len_hi < eff_len_lo {
        eff_len_hi = eff_len_lo + 60_000.0;
    }

    let mut clauses: Vec<String> = Vec::new();
    let mut params_v: Vec<SqlValue> = Vec::new();

    if is_modded {
        let filter = ReverseSqlWorkoutFilter {
            ar_min,
            ar_max,
            cs_min,
            cs_max,
            bpm_min,
            bpm_max,
            len_min_s: Some(eff_len_lo / 1000.0),
            len_max_s: Some(eff_len_hi / 1000.0),
        };
        let bnds = pp_mods::reverse_sql_bounds(sr_lo, sr_hi, &mods_list, Some(&filter));
        let sql_sr_lo = if bnds.base_sr_lo > 0.0 {
            bnds.base_sr_lo
        } else {
            0.5
        };
        let sql_sr_hi = if bnds.base_sr_hi > 0.0 {
            bnds.base_sr_hi
        } else {
            12.0
        };
        let sql_len_lo = bnds
            .base_len_lo
            .unwrap_or_else(|| eff_len_lo * if has_dt { 1.4 } else { 1.0 });
        let sql_len_hi = bnds
            .base_len_hi
            .unwrap_or_else(|| eff_len_hi * if has_dt { 1.55 } else { 1.0 });

        clauses.push(format!("bc.collection_name IN ({ph})"));
        clauses.push("b.star_rating BETWEEN ? AND ?".to_string());
        clauses.push("b.length_ms BETWEEN ? AND ?".to_string());
        clauses.push("b.total_objects >= 150".to_string());
        for c in &active_cols {
            params_v.push(SqlValue::Text(c.clone()));
        }
        params_v.push(SqlValue::Real(sql_sr_lo));
        params_v.push(SqlValue::Real(sql_sr_hi));
        params_v.push(SqlValue::Real(sql_len_lo));
        params_v.push(SqlValue::Real(sql_len_hi));

        if let Some(v) = bnds.base_ar_lo {
            clauses.push("b.ar >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bnds.base_ar_hi {
            clauses.push("b.ar <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bnds.base_cs_lo {
            clauses.push("b.cs >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bnds.base_cs_hi {
            clauses.push("b.cs <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bnds.base_bpm_lo {
            clauses.push("b.bpm >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bnds.base_bpm_hi {
            clauses.push("b.bpm <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
    } else {
        clauses.push(format!("bc.collection_name IN ({ph})"));
        clauses.push("b.star_rating BETWEEN ? AND ?".to_string());
        clauses.push("b.length_ms BETWEEN ? AND ?".to_string());
        clauses.push("b.total_objects >= 150".to_string());
        for c in &active_cols {
            params_v.push(SqlValue::Text(c.clone()));
        }
        params_v.push(SqlValue::Real(sr_lo));
        params_v.push(SqlValue::Real(sr_hi));
        params_v.push(SqlValue::Real(eff_len_lo));
        params_v.push(SqlValue::Real(eff_len_hi));

        if let Some(v) = ar_min {
            clauses.push("b.ar >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = ar_max {
            clauses.push("b.ar <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = cs_min {
            clauses.push("b.cs >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = cs_max {
            clauses.push("b.cs <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bpm_min {
            clauses.push("b.bpm >= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
        if let Some(v) = bpm_max {
            clauses.push("b.bpm <= ?".to_string());
            params_v.push(SqlValue::Real(v));
        }
    }

    let decode_cand = |r: &rusqlite::Row<'_>| -> rusqlite::Result<CandidateRow> {
        Ok(CandidateRow {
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
            base_stats: None,
        })
    };

    let is_modifier_only = active_cols
        .iter()
        .all(|c| matches!(c.as_str(), "*consistency/marathon" | "*precision/high cs"));

    let mut rows: Vec<CandidateRow> = if !is_modifier_only {
        // Prefer beatmaps whose dominant skillset (tag_rank = 0) matches the phase collections
        // so e.g. jump-dominant maps with secondary `*streams/bursts` don't flood stream phases.
        let primary_sql = format!(
            "SELECT DISTINCT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                    b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash, bc.collection_name
             FROM beatmap_collections bc
             JOIN beatmaps b ON b.md5 = bc.md5
             WHERE bc.tag_rank = 0 AND {}
             LIMIT 500",
            clauses.join(" AND ")
        );
        let mut out: Vec<CandidateRow> = {
            let mut stmt = conn
                .prepare(&primary_sql)
                .map_err(|e| format!("Phase primary candidates query failed: {e}"))?;
            let iter = stmt
                .query_map(params_from_iter(params_v.iter()), decode_cand)
                .map_err(|e| format!("Phase primary candidates read failed: {e}"))?;
            iter.flatten().collect()
        };
        if out.len() < 12 {
            let seen_md5s: HashSet<String> = out.iter().map(|r| r.md5.clone()).collect();
            let sec_sql = format!(
                "SELECT DISTINCT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                        b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash, bc.collection_name
                 FROM beatmap_collections bc
                 JOIN beatmaps b ON b.md5 = bc.md5
                 WHERE bc.tag_rank > 0 AND {}
                 ORDER BY bc.tag_rank ASC
                 LIMIT 500",
                clauses.join(" AND ")
            );
            if let Ok(mut stmt) = conn.prepare(&sec_sql) {
                if let Ok(iter) = stmt.query_map(params_from_iter(params_v.iter()), decode_cand) {
                    for c in iter.flatten() {
                        if !seen_md5s.contains(&c.md5) {
                            out.push(c);
                        }
                    }
                }
            }
        }
        out
    } else {
        let sql = format!(
            "SELECT DISTINCT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                    b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash, bc.collection_name
             FROM beatmap_collections bc
             JOIN beatmaps b ON b.md5 = bc.md5
             WHERE {}
             ORDER BY bc.tag_rank ASC
             LIMIT 500",
            clauses.join(" AND ")
        );
        let mut stmt = conn
            .prepare(&sql)
            .map_err(|e| format!("Phase candidates query failed: {e}"))?;
        let iter = stmt
            .query_map(params_from_iter(params_v.iter()), decode_cand)
            .map_err(|e| format!("Phase candidates read failed: {e}"))?;
        iter.flatten().collect()
    };

    // Fallback: pick directly from beatmaps if no collection matches
    if rows.is_empty() {
        let fb_clauses = &clauses[1..];
        let fb_params = &params_v[active_cols.len()..];
        let fb_sql = format!(
            "SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                    b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                    COALESCE((SELECT bc2.collection_name FROM beatmap_collections bc2
                              WHERE bc2.md5 = b.md5 AND bc2.collection_name LIKE '*%'
                              AND LOWER(bc2.collection_name) NOT LIKE '*coach/%'
                              ORDER BY bc2.tag_rank ASC, bc2.collection_name ASC LIMIT 1), '') AS collection_name
             FROM beatmaps b
             WHERE {}
             LIMIT 500",
            fb_clauses.join(" AND ")
        );
        let mut stmt = conn
            .prepare(&fb_sql)
            .map_err(|e| format!("Phase fallback query failed: {e}"))?;
        let iter = stmt
            .query_map(params_from_iter(fb_params.iter()), decode_cand)
            .map_err(|e| format!("Phase fallback read failed: {e}"))?;
        rows = iter.flatten().collect();
    }

    let mut candidates: Vec<CandidateRow> = rows
        .iter()
        .filter(|r| {
            !used.contains(&r.md5)
                && !fb_profile.disliked_md5s.contains(&r.md5)
                && !recent_md5s.contains(&r.md5)
        })
        .cloned()
        .collect();
    if candidates.len() < 4 {
        candidates = rows
            .into_iter()
            .filter(|r| !used.contains(&r.md5) && !fb_profile.disliked_md5s.contains(&r.md5))
            .collect();
    }

    if is_modded && !candidates.is_empty() {
        let mut pre_ranked: Vec<(f64, CandidateRow)> = candidates
            .into_iter()
            .map(|c| {
                let pf = CandPrefFeatures {
                    collection: &c.collection_name,
                    bpm: c.bpm,
                    ar: c.ar,
                    cs: c.cs,
                    length_ms: c.length_ms,
                    creator: &c.creator,
                };
                let pref = preference_score(&pf, &fb_profile.liked_feats, &fb_profile.disliked_feats);
                let meta_bonus = (if !c.bg_hash.is_empty() { 0.45 } else { 0.0 })
                    + (if c.online_id > 0 { 0.25 } else { 0.0 });
                (pref + meta_bonus + rng.uniform(0.0, 1.5), c)
            })
            .collect();
        pre_ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
        let shortlist: Vec<CandidateRow> = pre_ranked.into_iter().take(75).map(|(_, c)| c).collect();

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
        let mod_map =
            pp_mods::compute_or_get_mod_stats_batch(conn, &ctx.osu_files_dir, &bm_rows, &mods_key, 75);

        let mut exact_cands: Vec<CandidateRow> = Vec::new();
        let mut relaxed_cands: Vec<CandidateRow> = Vec::new();

        for c in shortlist {
            let Some(ms) = mod_map.get(&c.md5) else {
                continue;
            };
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
            if ms.length_ms < eff_len_lo - 3000.0 || ms.length_ms > eff_len_hi + 3000.0 {
                continue;
            }

            let mut enriched = c.clone();
            enriched.base_stats = Some(json!({
                "sr": round2(c.star_rating),
                "bpm": py_round(c.bpm, 0),
                "ar": round1(c.ar),
                "cs": round1(c.cs),
                "od": round1(c.od),
                "hp": round1(c.hp),
                "length_ms": py_round(c.length_ms, 0) as i64,
            }));
            enriched.star_rating = ms.sr;
            enriched.ar = ms.ar;
            enriched.cs = ms.cs;
            enriched.od = ms.od;
            enriched.hp = ms.hp;
            enriched.bpm = ms.bpm;
            enriched.length_ms = ms.length_ms;

            if ms.sr >= sr_lo && ms.sr <= sr_hi {
                exact_cands.push(enriched);
            } else if ms.sr >= (sr_lo - 0.4) && ms.sr <= (sr_hi + 0.4) {
                relaxed_cands.push(enriched);
            }
        }

        candidates = if exact_cands.len() >= 3 {
            exact_cands
        } else {
            exact_cands.extend(relaxed_cands);
            exact_cands
        };
    }

    let mut scored_cands: Vec<(f64, CandidateRow)> = candidates
        .into_iter()
        .map(|c| {
            let pf = CandPrefFeatures {
                collection: &c.collection_name,
                bpm: c.bpm,
                ar: c.ar,
                cs: c.cs,
                length_ms: c.length_ms,
                creator: &c.creator,
            };
            let pref = preference_score(&pf, &fb_profile.liked_feats, &fb_profile.disliked_feats);
            let meta_bonus = (if !c.bg_hash.is_empty() { 0.45 } else { 0.0 })
                + (if c.online_id > 0 { 0.25 } else { 0.0 });
            let jitter = rng.uniform(0.0, 1.35);
            (pref + meta_bonus + jitter, c)
        })
        .collect();
    scored_cands.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut picked: Vec<Value> = Vec::new();
    let mut acc_min = 0.0;
    for (_, c) in scored_cands {
        let t_key = c.title.trim().to_lowercase();
        if seen_titles.contains(&t_key) {
            continue;
        }
        seen_titles.insert(t_key);
        used.insert(c.md5.clone());
        let len_for_dur = if c.length_ms > 0.0 { c.length_ms } else { 150_000.0 };
        let dur_m = (len_for_dur / 60_000.0).max(1.0);
        let mut item = Map::new();
        item.insert("md5".to_string(), json!(c.md5));
        item.insert("online_id".to_string(), json!(c.online_id));
        item.insert("artist".to_string(), json!(c.artist));
        item.insert("title".to_string(), json!(c.title));
        item.insert("diff_name".to_string(), json!(c.diff_name));
        item.insert("star_rating".to_string(), json!(round2(c.star_rating)));
        item.insert("bpm".to_string(), json!(py_round(c.bpm, 0)));
        item.insert("ar".to_string(), json!(round1(c.ar)));
        item.insert("cs".to_string(), json!(round1(c.cs)));
        item.insert("od".to_string(), json!(round1(c.od)));
        item.insert("hp".to_string(), json!(round1(c.hp)));
        item.insert("length_ms".to_string(), json!(py_round(c.length_ms, 0) as i64));
        item.insert("total_objects".to_string(), json!(c.total_objects));
        item.insert("duration_min".to_string(), json!(round1(dur_m)));
        item.insert("collection".to_string(), json!(c.collection_name));
        item.insert("mods".to_string(), json!(mods_key));
        if let Some(bs) = c.base_stats {
            item.insert("base_stats".to_string(), bs);
        }
        picked.push(Value::Object(item));
        acc_min += dur_m + 0.6;
        if let Some(mc) = max_count {
            if picked.len() >= mc {
                break;
            }
        }
        if let Some(tm) = target_min {
            if acc_min >= tm && picked.len() >= 2 {
                break;
            }
        }
    }

    Ok(picked)
}

fn resolve_phase_specs(
    conn: &Connection,
    goal: &str,
    base_sr: f64,
    ctx: &CoachContext,
) -> Result<(HashMap<&'static str, PhaseSpec>, String), String> {
    let norm_goal = normalize_coach_goal(goal);
    let excluded_cols: HashSet<&str> = ctx
        .workout
        .excluded_collections
        .iter()
        .map(String::as_str)
        .collect();

    let (warmup_cols, core_cols, push_cols, is_marathon, auto_reason) =
        if norm_goal.starts_with('*') {
            let single = vec![norm_goal.clone()];
            let label = ctx.localize_skillset(&norm_goal);
            let reason = ctx.t("be.coach.goal_skillset_desc", &[("skillset", &label)]);
            let marathon = norm_goal.to_lowercase().contains("marathon");
            (single.clone(), single.clone(), single, marathon, reason)
        } else {
            let def = find_goal_def(&norm_goal);
            let mut core_cols: Vec<String> = def.core.iter().map(|s| (*s).to_string()).collect();
            let mut auto_reason = ctx.t(&format!("be.coach.goal_{}_desc", def.id), &[]);

            if def.id == "auto" {
                let tr = ctx.analytics_i18n();
                let ov = analytics::get_overview(conn, 30, None, None, &tr)?;
                let form_all: Vec<&Value> = ov
                    .get("form")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter(|f| {
                                let col = f.get("collection").and_then(Value::as_str).unwrap_or("");
                                !excluded_cols.contains(col)
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let cold: Vec<String> = form_all
                    .iter()
                    .filter(|f| f.get("status").and_then(Value::as_str) == Some("cold"))
                    .filter_map(|f| f.get("collection").and_then(Value::as_str).map(String::from))
                    .take(2)
                    .collect();
                let rusty: Vec<String> = ov
                    .get("neglected")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|f| f.get("collection").and_then(Value::as_str))
                            .filter(|c| !excluded_cols.contains(*c))
                            .take(1)
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default();

                let mut seen = HashSet::new();
                core_cols = Vec::new();
                for c in cold.into_iter().chain(rusty) {
                    if seen.insert(c.clone()) {
                        core_cols.push(c);
                    }
                }

                if !core_cols.is_empty() {
                    let joined = core_cols
                        .iter()
                        .map(|c| ctx.localize_skillset(c))
                        .collect::<Vec<_>>()
                        .join(", ");
                    auto_reason = ctx.t("be.coach.auto_reason", &[("cols", &joined)]);
                } else {
                    let mut sorted_form = form_all;
                    sorted_form.sort_by(|a, b| {
                        let pa = a
                            .get("recent")
                            .and_then(|r| r.get("plays"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        let pb = b
                            .get("recent")
                            .and_then(|r| r.get("plays"))
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        pb.cmp(&pa)
                    });
                    let active_cols: Vec<String> = sorted_form
                        .into_iter()
                        .filter_map(|f| f.get("collection").and_then(Value::as_str).map(String::from))
                        .take(3)
                        .collect();
                    if !active_cols.is_empty() {
                        core_cols = active_cols;
                    } else {
                        let defaults: Vec<String> = [
                            "*jumps/wide & geometric",
                            "*streams/bursts",
                            "*skillset/alt",
                        ]
                        .iter()
                        .filter(|c| !excluded_cols.contains(**c))
                        .map(|s| (*s).to_string())
                        .collect();
                        core_cols = if defaults.is_empty() {
                            vec!["*jumps/wide & geometric".to_string()]
                        } else {
                            defaults
                        };
                    }
                    let joined = core_cols
                        .iter()
                        .map(|c| ctx.localize_skillset(c))
                        .collect::<Vec<_>>()
                        .join(", ");
                    auto_reason = ctx.t("be.coach.auto_reason_balanced", &[("cols", &joined)]);
                }
            }

            (
                def.warmup.iter().map(|s| (*s).to_string()).collect(),
                core_cols,
                def.push.iter().map(|s| (*s).to_string()).collect(),
                def.id == "consistency",
                auto_reason,
            )
        };

    let w_lo = (base_sr - 1.25).max(0.8);
    let w_hi = (base_sr - 0.45).max(w_lo + 0.45);
    let c_lo = (base_sr - 0.55).max(0.9);
    let c_hi = (base_sr + 0.25).max(c_lo + 0.55);
    let p_lo = (base_sr + 0.15).max(1.1);
    let p_hi = (base_sr + 0.95).max(p_lo + 0.65);

    let mut specs = HashMap::new();
    specs.insert(
        "warmup",
        PhaseSpec {
            title: ctx.t("be.coach.phase_warmup", &[]),
            collections: warmup_cols,
            sr_lo: w_lo,
            sr_hi: w_hi,
            target_sr: format!("{w_lo:.1}–{w_hi:.1}"),
            prefer_long: false,
            dur_frac: 0.25,
        },
    );
    specs.insert(
        "core",
        PhaseSpec {
            title: ctx.t("be.coach.phase_core", &[]),
            collections: core_cols,
            sr_lo: c_lo,
            sr_hi: c_hi,
            target_sr: format!("{c_lo:.1}–{c_hi:.1}"),
            prefer_long: is_marathon,
            dur_frac: 0.50,
        },
    );
    specs.insert(
        "push",
        PhaseSpec {
            title: ctx.t("be.coach.phase_push", &[]),
            collections: push_cols,
            sr_lo: p_lo,
            sr_hi: p_hi,
            target_sr: format!("{p_lo:.1}–{p_hi:.1}"),
            prefer_long: is_marathon,
            dur_frac: 0.25,
        },
    );

    Ok((specs, auto_reason))
}

pub fn generate_workout(
    conn: &Connection,
    goal_in: &str,
    duration_min: i64,
    seed: Option<u64>,
    mods: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let goal = normalize_coach_goal(goal_in);
    let (mods_key, mods_list) = pp_mods::normalize_mods(mods);
    let mut rng = SimpleRng::new(seed);

    let raw_sr: f64 = conn
        .query_row(
            "SELECT AVG(b.star_rating) AS avg_sr
             FROM (
                 SELECT md5 FROM scores WHERE source = 'local' ORDER BY date_utc DESC LIMIT 60
             ) recent
             LEFT JOIN beatmaps b ON b.md5 = recent.md5
             WHERE b.star_rating BETWEEN 0.8 AND 12.0",
            [],
            |r| r.get::<_, Option<f64>>(0),
        )
        .ok()
        .flatten()
        .filter(|&v| v > 0.0)
        .unwrap_or(4.5);

    let base_sr = (raw_sr + ctx.workout.sr_offset).clamp(1.2, 11.5);
    let (specs, auto_reason) = resolve_phase_specs(conn, &goal, base_sr, ctx)?;
    let fb_profile = load_feedback_profile(conn, &goal)?;

    let fresh_days = ctx.workout.fresh_days;
    let mut recent_md5s: HashSet<String> = HashSet::new();
    if fresh_days > 0 {
        let cut_recent =
            format_python_isoformat((Utc::now() - ChronoDuration::days(fresh_days)).fixed_offset());
        if let Ok(mut stmt) = conn.prepare("SELECT DISTINCT md5 FROM scores WHERE date_utc >= ?") {
            if let Ok(rows) = stmt.query_map([&cut_recent], |r| r.get::<_, String>(0)) {
                for m in rows.flatten() {
                    recent_md5s.insert(m);
                }
            }
        }
    }

    let mut used_md5s: HashSet<String> = HashSet::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    let dur = duration_min.clamp(20, 120);

    let mut phases: Vec<Value> = Vec::with_capacity(3);
    let mut all_maps: Vec<Value> = Vec::new();
    for pid in ["warmup", "core", "push"] {
        let sp = &specs[pid];
        let maps = query_phase_maps(
            conn,
            &sp.collections,
            sp.sr_lo,
            sp.sr_hi,
            &mut used_md5s,
            &mut seen_titles,
            &recent_md5s,
            &fb_profile,
            ctx,
            &mut rng,
            sp.prefer_long,
            Some((dur as f64) * sp.dur_frac),
            None,
            &mods_key,
        )?;
        all_maps.extend(maps.iter().cloned());
        phases.push(json!({
            "id": pid,
            "title": sp.title,
            "target_sr": sp.target_sr,
            "maps": maps,
        }));
    }

    let est_min_sum: f64 = all_maps
        .iter()
        .map(|m| m.get("duration_min").and_then(Value::as_f64).unwrap_or(2.0) + 0.5)
        .sum();
    let est_min = py_round(est_min_sum, 0) as i64;
    let md5s: Vec<String> = all_maps
        .iter()
        .filter_map(|m| m.get("md5").and_then(Value::as_str).map(String::from))
        .collect();

    Ok(json!({
        "goal": goal,
        "goal_label": goal_label_for(&goal, ctx),
        "lang": ctx.lang,
        "mods": mods_key,
        "mods_list": mods_list,
        "reason": auto_reason,
        "base_sr": round2(base_sr),
        "estimated_min": est_min,
        "total_maps": all_maps.len(),
        "completed_maps": 0,
        "md5s": md5s,
        "phases": phases,
    }))
}

// ---------------- ADAPTIVE PER-MAP CHALLENGES ----------------

/// Recency-weighted percentile `p` in `[0, 100]` over `(value, weight)` pairs.
pub fn weighted_percentile(pairs: &[(f64, f64)], p: f64) -> f64 {
    if pairs.is_empty() {
        return 0.0;
    }
    let mut s = pairs.to_vec();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    if s.len() == 1 {
        return s[0].0;
    }
    let total_w: f64 = s.iter().map(|&(_, w)| w.max(1e-6)).sum();
    let target = (p.clamp(0.0, 100.0) / 100.0) * total_w;
    let mut acc_w = 0.0;
    let mut prev_val = s[0].0;
    let mut prev_w = 0.0;
    for (val, w_raw) in &s {
        let w = w_raw.max(1e-6);
        let mid = acc_w + w * 0.5;
        if mid >= target {
            if acc_w == 0.0 {
                return *val;
            }
            let span = (mid - prev_w).max(1e-6);
            let frac = ((target - prev_w) / span).clamp(0.0, 1.0);
            return prev_val + (*val - prev_val) * frac;
        }
        prev_val = *val;
        prev_w = mid;
        acc_w += w;
    }
    s.last().unwrap().0
}

#[derive(Debug, Clone)]
struct ChallengeHistItem {
    sr: f64,
    acc: f64,
    miss_per_1k: f64,
    weight: f64,
    collections: HashSet<String>,
}

fn load_challenge_history(conn: &Connection) -> Result<Vec<ChallengeHistItem>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.md5, s.date_utc, s.acc, s.nmiss, COALESCE(b.star_rating, 0.0) AS sr,
                    COALESCE(b.total_objects, 0) AS total_objects
             FROM scores s
             JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.source = 'local' AND b.star_rating > 0.5
             ORDER BY s.date_utc DESC
             LIMIT 800",
        )
        .map_err(|e| format!("Challenge history query failed: {e}"))?;

    let rows: Vec<(String, String, f64, i64, f64, i64)> = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                r.get::<_, Option<f64>>(4)?.unwrap_or(0.0),
                r.get::<_, Option<i64>>(5)?.unwrap_or(0),
            ))
        })
        .map_err(|e| format!("Challenge history read failed: {e}"))?
        .flatten()
        .collect();

    if rows.is_empty() {
        return Ok(Vec::new());
    }

    let md5_set: HashSet<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let md5s: Vec<String> = md5_set.into_iter().map(String::from).collect();
    let mut col_map: HashMap<String, HashSet<String>> = HashMap::new();
    if !md5s.is_empty() {
        let ph = vec!["?"; md5s.len()].join(",");
        let sql = format!(
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({ph})"
        );
        let mut cstmt = conn
            .prepare(&sql)
            .map_err(|e| format!("Challenge col query failed: {e}"))?;
        let params_v: Vec<SqlValue> = md5s.into_iter().map(SqlValue::Text).collect();
        if let Ok(iter) = cstmt.query_map(params_from_iter(params_v.iter()), |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        }) {
            for (m, c) in iter.flatten() {
                col_map.entry(m).or_default().insert(c);
            }
        };
    }

    let ref_dt = parse_iso_dt(&rows[0].1).unwrap_or_else(|| Utc::now().fixed_offset());
    let mut out = Vec::with_capacity(rows.len());
    for (md5, date_utc, acc, nmiss_raw, sr, total_objects) in rows {
        let objs = if total_objects > 0 {
            total_objects.max(150)
        } else {
            500
        };
        let nmiss = nmiss_raw.max(0);
        let age_days = parse_iso_dt(&date_utc)
            .map(|dt| ((ref_dt - dt).num_seconds() as f64 / 86_400.0).max(0.0))
            .unwrap_or(0.0);
        let w = if age_days <= 14.0 {
            2.6
        } else if age_days <= 45.0 {
            1.6
        } else if age_days <= 90.0 {
            1.0
        } else {
            0.6
        };
        out.push(ChallengeHistItem {
            sr,
            acc,
            miss_per_1k: (nmiss as f64) * 1000.0 / (objs as f64),
            weight: w,
            collections: col_map.get(&md5).cloned().unwrap_or_default(),
        });
    }
    Ok(out)
}

pub fn compute_workout_adaptation(
    conn: &Connection,
    before_created_at: &str,
    challenge_mode: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let mode = if matches!(challenge_mode, "relaxed" | "auto" | "strict") {
        challenge_mode
    } else {
        "auto"
    };

    if mode == "relaxed" {
        return Ok(json!({
            "adapt_ver": 2,
            "lang": ctx.lang,
            "mode": "relaxed",
            "step": -1,
            "prev_rate": Value::Null,
            "prev_played": 0,
            "prev_completed": 0,
            "label": ctx.t("be.coach.adapt_relaxed", &[]),
        }));
    }
    if mode == "strict" {
        return Ok(json!({
            "adapt_ver": 2,
            "lang": ctx.lang,
            "mode": "strict",
            "step": 1,
            "prev_rate": Value::Null,
            "prev_played": 0,
            "prev_completed": 0,
            "label": ctx.t("be.coach.adapt_strict", &[]),
        }));
    }

    ensure_active_workouts_table(conn)?;
    let prev_rows: Vec<(String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT workout_key, created_at, workout_json
                 FROM active_workouts
                 WHERE created_at < ? AND workout_key NOT LIKE 'farm:%'
                 ORDER BY created_at DESC
                 LIMIT 40",
            )
            .map_err(|e| format!("Adaptation history query failed: {e}"))?;
        let res: Vec<(String, String, String)> = stmt
            .query_map([before_created_at], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(|e| format!("Adaptation history read failed: {e}"))?
            .flatten()
            .collect();
        res
    };

    let mut weighted_comp = 0.0;
    let mut weighted_played = 0.0;
    let mut raw_comp: i64 = 0;
    let mut raw_played: i64 = 0;
    let mut used_workouts: usize = 0;
    let mut seen_day_md5: HashSet<(String, String)> = HashSet::new();
    let recency_weights = [1.6_f64, 1.25, 1.0, 0.8, 0.65];

    for (wkey, p_created, w_json) in prev_rows {
        let Ok(pw) = serde_json::from_str::<Value>(&w_json) else {
            continue;
        };
        let w_mods = pw
            .get("mods")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("NM");
        let day_key_src = if !wkey.is_empty() {
            wkey.as_str()
        } else {
            p_created.as_str()
        };
        let day_key = day_key_src.get(..10).unwrap_or(day_key_src).to_string();

        let mut maps: Vec<&Value> = Vec::new();
        if let Some(phases) = pw.get("phases").and_then(Value::as_array) {
            for ph in phases {
                if let Some(ms) = ph.get("maps").and_then(Value::as_array) {
                    maps.extend(ms.iter());
                }
            }
        }
        let mut md5s: Vec<String> = Vec::new();
        let mut seen_m = HashSet::new();
        for m in &maps {
            if let Some(md5) = m.get("md5").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                if seen_m.insert(md5) {
                    md5s.push(md5.to_string());
                }
            }
        }
        if md5s.is_empty() {
            continue;
        }

        let end_dt = match parse_iso_dt(&p_created) {
            Some(dt) => {
                let end_18 = format_python_isoformat(dt + ChronoDuration::hours(18));
                if !before_created_at.is_empty() && before_created_at < end_18.as_str() {
                    before_created_at.to_string()
                } else {
                    end_18
                }
            }
            None => before_created_at.to_string(),
        };

        let ph = vec!["?"; md5s.len()].join(",");
        let mut passes_by_md5: HashMap<String, Vec<(f64, i64)>> = HashMap::new();
        {
            let sql = format!(
                "SELECT md5, acc, nmiss, mods FROM scores
                 WHERE source = 'local' AND md5 IN ({ph}) AND date_utc >= ? AND date_utc <= ?"
            );
            let mut params_v: Vec<SqlValue> = md5s.iter().cloned().map(SqlValue::Text).collect();
            params_v.push(SqlValue::Text(p_created.clone()));
            params_v.push(SqlValue::Text(end_dt.clone()));
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(params_v.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    ))
                }) {
                    for (md5, acc, nm, sc_mods) in rows.flatten() {
                        if pp_mods::score_matches_mods(Some(&sc_mods), w_mods, true) {
                            passes_by_md5.entry(md5).or_default().push((acc, nm));
                        }
                    }
                }
            }
        }

        let mut attempted_md5s: HashSet<String> = passes_by_md5.keys().cloned().collect();
        {
            let sql = format!(
                "SELECT md5, outcome, progress_pct, live_acc, misses, mods FROM live_attempts
                 WHERE md5 IN ({ph}) AND started_at >= ? AND started_at <= ?
                   AND (outcome = 'pass' OR progress_pct >= 20.0)"
            );
            let mut params_v: Vec<SqlValue> = md5s.iter().cloned().map(SqlValue::Text).collect();
            params_v.push(SqlValue::Text(p_created.clone()));
            params_v.push(SqlValue::Text(end_dt.clone()));
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(params_v.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                        r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    ))
                }) {
                    for (md5, outcome, live_acc, misses, la_mods) in rows.flatten() {
                        if !pp_mods::score_matches_mods(Some(&la_mods), w_mods, true) {
                            continue;
                        }
                        attempted_md5s.insert(md5.clone());
                        if outcome == "pass" && !passes_by_md5.contains_key(&md5) {
                            passes_by_md5.entry(md5).or_default().push((live_acc, misses));
                        }
                    }
                }
            }
        }

        let mut w_played: i64 = 0;
        let mut w_comp: i64 = 0;
        for m in maps {
            let md5 = m.get("md5").and_then(Value::as_str).unwrap_or("");
            if md5.is_empty() || !attempted_md5s.contains(md5) {
                continue;
            }
            if !seen_day_md5.insert((day_key.clone(), md5.to_string())) {
                continue;
            }
            w_played += 1;
            let ch = m.get("challenge");
            let t_acc = ch
                .and_then(|c| c.get("target_acc"))
                .and_then(Value::as_f64)
                .filter(|&v| v > 0.0)
                .unwrap_or(97.5);
            let t_miss = ch
                .and_then(|c| c.get("max_misses"))
                .and_then(Value::as_i64)
                .unwrap_or(4);
            if let Some(passes) = passes_by_md5.get(md5) {
                if passes.iter().any(|&(a, nm)| a >= t_acc && nm <= t_miss) {
                    w_comp += 1;
                }
            }
        }

        if w_played >= 1 {
            let rw = recency_weights[used_workouts.min(recency_weights.len() - 1)];
            weighted_played += (w_played as f64) * rw;
            weighted_comp += (w_comp as f64) * rw;
            raw_played += w_played;
            raw_comp += w_comp;
            used_workouts += 1;
            if used_workouts >= 5 || raw_played >= 24 {
                break;
            }
        }
    }

    if raw_played < 4 || weighted_played <= 0.0 {
        let comp_s = raw_comp.to_string();
        let played_s = raw_played.to_string();
        let lbl = if raw_played > 0 {
            ctx.t("be.coach.adapt_few", &[("comp", &comp_s), ("played", &played_s)])
        } else {
            ctx.t("be.coach.adapt_default", &[])
        };
        let prev_rate = if raw_played > 0 {
            Some(py_round(100.0 * (raw_comp as f64) / (raw_played as f64), 0) as i64)
        } else {
            None
        };
        return Ok(json!({
            "adapt_ver": 2,
            "lang": ctx.lang,
            "mode": "auto",
            "step": 0,
            "prev_rate": prev_rate,
            "prev_played": raw_played,
            "prev_completed": raw_comp,
            "label": lbl,
        }));
    }

    let rate = weighted_comp / weighted_played;
    let rate_pct = py_round(rate * 100.0, 0) as i64;
    let pct_s = rate_pct.to_string();
    let comp_s = raw_comp.to_string();
    let played_s = raw_played.to_string();

    let (step, lbl) = if rate < 0.30 {
        (
            -2,
            ctx.t(
                "be.coach.adapt_softer2",
                &[("pct", &pct_s), ("comp", &comp_s), ("played", &played_s)],
            ),
        )
    } else if rate < 0.50 {
        (
            -1,
            ctx.t(
                "be.coach.adapt_softer1",
                &[("pct", &pct_s), ("comp", &comp_s), ("played", &played_s)],
            ),
        )
    } else if rate > 0.80 && raw_played >= 6 {
        (
            1,
            ctx.t(
                "be.coach.adapt_harder1",
                &[("pct", &pct_s), ("comp", &comp_s), ("played", &played_s)],
            ),
        )
    } else {
        (
            0,
            ctx.t(
                "be.coach.adapt_optimal",
                &[("pct", &pct_s), ("comp", &comp_s), ("played", &played_s)],
            ),
        )
    };

    Ok(json!({
        "adapt_ver": 2,
        "lang": ctx.lang,
        "mode": "auto",
        "step": step,
        "prev_rate": rate_pct,
        "prev_played": raw_played,
        "prev_completed": raw_comp,
        "label": lbl,
    }))
}

fn build_map_challenge(
    phase_id: &str,
    m: &Map<String, Value>,
    base_sr: f64,
    history: &[ChallengeHistItem],
    prev_best: Option<&Value>,
    adaptation: &Value,
    ctx: &CoachContext,
) -> Value {
    let sr = m
        .get("star_rating")
        .and_then(Value::as_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(base_sr);
    let col = m.get("collection").and_then(Value::as_str).unwrap_or("");
    let col_clean = ctx.localize_skillset(col);
    let col_clean = col_clean.as_str();
    let tot_obj_raw = m.get("total_objects").and_then(Value::as_i64).unwrap_or(0);
    let dur_min = m
        .get("duration_min")
        .and_then(Value::as_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(2.0);
    let obj_cnt = if tot_obj_raw > 0 {
        tot_obj_raw.max(150)
    } else {
        (py_round(dur_min * 320.0, 0) as i64).max(150)
    };
    let step = adaptation.get("step").and_then(Value::as_i64).unwrap_or(0);

    let mut sample: Vec<&ChallengeHistItem> = Vec::new();
    let mut basis_scope = String::new();
    if !col.is_empty() {
        let s1: Vec<&ChallengeHistItem> = history
            .iter()
            .filter(|h| h.collections.contains(col) && (h.sr - sr).abs() <= 0.45)
            .collect();
        if s1.len() >= 12 {
            let n_s = s1.len().to_string();
            let lo_s = format!("{:.1}", (sr - 0.45).max(1.0));
            let hi_s = format!("{:.1}", sr + 0.45);
            basis_scope = ctx.t(
                "be.coach.basis_col",
                &[("n", &n_s), ("col", col_clean), ("lo", &lo_s), ("hi", &hi_s)],
            );
            sample = s1;
        } else {
            let s2: Vec<&ChallengeHistItem> = history
                .iter()
                .filter(|h| h.collections.contains(col) && (h.sr - sr).abs() <= 0.85)
                .collect();
            if s2.len() >= 10 {
                let n_s = s2.len().to_string();
                let lo_s = format!("{:.1}", (sr - 0.85).max(1.0));
                let hi_s = format!("{:.1}", sr + 0.85);
                basis_scope = ctx.t(
                    "be.coach.basis_col",
                    &[("n", &n_s), ("col", col_clean), ("lo", &lo_s), ("hi", &hi_s)],
                );
                sample = s2;
            }
        }
    }

    if sample.is_empty() {
        let s3: Vec<&ChallengeHistItem> = history
            .iter()
            .filter(|h| (h.sr - sr).abs() <= 0.35)
            .collect();
        if s3.len() >= 15 {
            let n_s = s3.len().to_string();
            let lo_s = format!("{:.1}", (sr - 0.35).max(1.0));
            let hi_s = format!("{:.1}", sr + 0.35);
            basis_scope = ctx.t(
                "be.coach.basis_sr",
                &[("n", &n_s), ("lo", &lo_s), ("hi", &hi_s)],
            );
            sample = s3;
        } else {
            let s4: Vec<&ChallengeHistItem> = history
                .iter()
                .filter(|h| (h.sr - sr).abs() <= 0.75)
                .collect();
            if s4.len() >= 8 {
                let n_s = s4.len().to_string();
                let lo_s = format!("{:.1}", (sr - 0.75).max(1.0));
                let hi_s = format!("{:.1}", sr + 0.75);
                basis_scope = ctx.t(
                    "be.coach.basis_sr",
                    &[("n", &n_s), ("lo", &lo_s), ("hi", &hi_s)],
                );
                sample = s4;
            }
        }
    }

    let (p_acc, p_miss, acc_bias, acc_cap, mut kind) = match phase_id {
        "warmup" => (35.0, 58.0, -0.20, 98.8, "clean_warmup"),
        "push" => (40.0, 56.0, -0.15, 98.6, "push_hold"),
        _ => (48.0, 50.0, 0.0, 99.1, "core_target"),
    };

    let acc_step_delta = (step as f64) * 0.35;
    let miss_mult = (1.0 - (step as f64) * 0.18).clamp(0.75, 1.45);

    let (med_acc, med_rate, mut target_acc, mut max_misses, mut basis) = if !sample.is_empty() {
        let acc_pairs: Vec<(f64, f64)> = sample.iter().map(|h| (h.acc, h.weight)).collect();
        let rate_pairs: Vec<(f64, f64)> = sample.iter().map(|h| (h.miss_per_1k, h.weight)).collect();
        let med_acc = round2(weighted_percentile(&acc_pairs, 50.0));
        let med_rate = round1(weighted_percentile(&rate_pairs, 50.0));
        let raw_acc = weighted_percentile(&acc_pairs, p_acc) + acc_bias + acc_step_delta;
        let raw_rate = weighted_percentile(&rate_pairs, p_miss) * miss_mult;
        let target_acc = round1(raw_acc.clamp(90.0, acc_cap));
        let expected_misses = raw_rate * ((obj_cnt as f64) / 1000.0);
        let mut max_misses = (py_round(expected_misses, 0) as i64).max(0);
        if phase_id == "warmup" && max_misses == 0 && med_rate >= 1.5 {
            max_misses = 1;
        } else if phase_id == "warmup" && max_misses < 2 && obj_cnt >= 450 && med_rate >= 3.5 {
            max_misses = 2;
        } else if phase_id == "push" && max_misses < 3 && sr >= base_sr + 0.25 {
            max_misses = 3;
        }
        let acc_s = format!("{med_acc:.1}");
        let rate_s = format!("{med_rate:.1}");
        let objs_s = obj_cnt.to_string();
        let basis = ctx.t(
            "be.coach.basis_detail",
            &[
                ("scope", &basis_scope),
                ("acc", &acc_s),
                ("rate", &rate_s),
                ("objs", &objs_s),
            ],
        );
        (med_acc, med_rate, target_acc, max_misses, basis)
    } else {
        let sr_diff = sr - base_sr;
        let med_acc = 96.5;
        let med_rate = 6.0;
        let target_acc = round1((96.2 - sr_diff.max(0.0) * 1.1 + acc_step_delta).clamp(92.0, 98.4));
        let max_misses = (py_round(6.0 * miss_mult * ((obj_cnt as f64) / 1000.0), 0) as i64).max(1);
        let objs_s = obj_cnt.to_string();
        let basis = ctx.t("be.coach.basis_low", &[("objs", &objs_s)]);
        (med_acc, med_rate, target_acc, max_misses, basis)
    };

    if let Some(pb) = prev_best {
        let pb_acc = pb.get("acc").and_then(Value::as_f64).unwrap_or(0.0);
        let pb_miss = pb.get("nmiss").and_then(Value::as_i64).unwrap_or(0);
        if phase_id == "core" && (pb_miss >= 2 || pb_acc < 98.5) {
            let new_acc = if pb_acc >= target_acc - 0.1 {
                round1(target_acc.max(pb_acc + 0.15).min(99.3))
            } else {
                target_acc
            };
            let new_miss = if pb_miss > 0 && pb_miss <= max_misses {
                max_misses.min((pb_miss - 1).max(0))
            } else {
                max_misses
            };
            if new_acc != target_acc || new_miss != max_misses {
                target_acc = new_acc;
                max_misses = new_miss;
                kind = "pb_beat";
                let pb_acc_s = format!("{pb_acc:.1}");
                let pb_m_s = ctx.plural_misses(pb_miss);
                basis.push_str(&ctx.t(
                    "be.coach.basis_pb",
                    &[("acc", &pb_acc_s), ("misses", &pb_m_s)],
                ));
            }
        } else if phase_id == "warmup" && pb_acc >= target_acc && pb_miss <= max_misses {
            target_acc = round1((pb_acc + 0.1).min(99.0));
            max_misses = max_misses.min(pb_miss);
        }
    }

    let miss_txt = if max_misses == 0 {
        ctx.t("be.coach.goal_fc", &[])
    } else {
        let word = if max_misses == 1 {
            ctx.t("be.coach.goal_miss_word_1", &[])
        } else {
            ctx.t("be.coach.goal_miss_word_n", &[])
        };
        let n_s = max_misses.to_string();
        ctx.t("be.coach.goal_max_misses", &[("n", &n_s), ("word", &word)])
    };
    let label = format!("≥{target_acc:.1}%, {miss_txt}");

    json!({
        "algo_ver": 4,
        "lang": ctx.lang,
        "challenge_mode": adaptation.get("mode").and_then(Value::as_str).unwrap_or("auto"),
        "adapt_step": step,
        "adapt_label": adaptation.get("label").and_then(Value::as_str).unwrap_or(""),
        "target_acc": target_acc,
        "max_misses": max_misses,
        "label": label,
        "kind": kind,
        "basis": basis,
        "sample_size": sample.len(),
        "sample_med_acc": med_acc,
        "sample_miss_per_1k": med_rate,
        "total_objects": obj_cnt,
        "prev_best": prev_best.cloned().unwrap_or(Value::Null),
    })
}

pub fn annotate_workout_progress(
    conn: &Connection,
    mut workout: Value,
    created_at: &str,
    workout_key: Option<&str>,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let Some(wo_obj) = workout.as_object_mut() else {
        return Ok(workout);
    };

    let md5s: Vec<String> = wo_obj
        .get("md5s")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let mods_in = wo_obj
        .get("mods")
        .and_then(Value::as_str)
        .unwrap_or("NM")
        .to_string();
    let (mods_key, mods_list) = pp_mods::normalize_mods(&mods_in);
    wo_obj.insert("mods".to_string(), json!(mods_key));
    wo_obj.insert("mods_list".to_string(), json!(mods_list));
    let is_modded = mods_key != "NM";

    let challenge_mode = if ctx.workout.challenge_mode.is_empty() {
        "auto"
    } else {
        ctx.workout.challenge_mode.as_str()
    };
    let base_sr = wo_obj
        .get("base_sr")
        .and_then(Value::as_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(6.0);

    let active_lang = ctx.lang.as_str();
    let lang_changed = wo_obj.get("lang").and_then(Value::as_str) != Some(active_lang);
    if lang_changed {
        let g = wo_obj
            .get("goal")
            .and_then(Value::as_str)
            .unwrap_or("auto")
            .to_string();
        wo_obj.insert("lang".to_string(), json!(active_lang));
        wo_obj.insert("goal_label".to_string(), json!(goal_label_for(&g, ctx)));
        if g == "auto" {
            let (_, reason) = resolve_phase_specs(conn, &g, base_sr, ctx)?;
            wo_obj.insert("reason".to_string(), json!(reason));
        } else if g.starts_with('*') {
            let lbl = ctx.localize_skillset(&g);
            wo_obj.insert(
                "reason".to_string(),
                json!(ctx.t("be.coach.goal_skillset_desc", &[("skillset", &lbl)])),
            );
        } else {
            wo_obj.insert(
                "reason".to_string(),
                json!(ctx.t(&format!("be.coach.goal_{g}_desc"), &[])),
            );
        }
    }

    let mut challenges_changed = lang_changed;
    let needs_adapt = match wo_obj.get("adaptation").and_then(Value::as_object) {
        Some(a) => {
            a.get("mode").and_then(Value::as_str) != Some(challenge_mode)
                || a.get("adapt_ver").and_then(Value::as_i64) != Some(2)
                || a.get("lang").and_then(Value::as_str) != Some(active_lang)
        }
        None => true,
    };

    let adaptation = if needs_adapt {
        let a = compute_workout_adaptation(conn, created_at, challenge_mode, ctx)?;
        wo_obj.insert("adaptation".to_string(), a.clone());
        challenges_changed = true;
        a
    } else {
        let mut a = wo_obj.get("adaptation").cloned().unwrap_or_else(|| json!({}));
        if let Some(lbl) = a.get("label").and_then(Value::as_str).map(String::from) {
            if lbl.contains('\u{00b7}') {
                let fixed = lbl.replace(" \u{00b7} ", ", ").replace('\u{00b7}', ",");
                if let Some(m) = a.as_object_mut() {
                    m.insert("label".to_string(), json!(fixed));
                }
                wo_obj.insert("adaptation".to_string(), a.clone());
                challenges_changed = true;
            }
        }
        a
    };

    struct BmMeta {
        ar: f64,
        cs: f64,
        od: f64,
        hp: f64,
        length_ms: i64,
        total_objects: i64,
    }
    let mut bm_meta: HashMap<String, BmMeta> = HashMap::new();
    let mut prev_best_by_md5: HashMap<String, Value> = HashMap::new();
    let mut attempts_by_md5: HashMap<String, Vec<Value>> = HashMap::new();

    if !md5s.is_empty() {
        let ph = vec!["?"; md5s.len()].join(",");
        let md5_params: Vec<SqlValue> = md5s.iter().cloned().map(SqlValue::Text).collect();

        {
            let sql = format!(
                "SELECT md5, ar, cs, od, hp, length_ms, total_objects FROM beatmaps WHERE md5 IN ({ph})"
            );
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(md5_params.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        BmMeta {
                            ar: round1(r.get::<_, Option<f64>>(1)?.unwrap_or(0.0)),
                            cs: round1(r.get::<_, Option<f64>>(2)?.unwrap_or(0.0)),
                            od: round1(r.get::<_, Option<f64>>(3)?.unwrap_or(0.0)),
                            hp: round1(r.get::<_, Option<f64>>(4)?.unwrap_or(0.0)),
                            length_ms: py_round(r.get::<_, Option<f64>>(5)?.unwrap_or(0.0), 0) as i64,
                            total_objects: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                        },
                    ))
                }) {
                    for (m, meta) in rows.flatten() {
                        bm_meta.insert(m, meta);
                    }
                }
            }
        }

        // Historical PB BEFORE this workout
        {
            let sql = format!(
                "SELECT md5, acc, grade, nmiss FROM scores
                 WHERE source = 'local' AND md5 IN ({ph}) AND date_utc < ?
                 ORDER BY acc DESC, nmiss ASC"
            );
            let mut p = md5_params.clone();
            p.push(SqlValue::Text(created_at.to_string()));
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                        r.get::<_, Option<String>>(2)?
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "A".to_string()),
                        r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    ))
                }) {
                    for (m, acc, grade, nmiss) in rows.flatten() {
                        prev_best_by_md5.entry(m).or_insert_with(|| {
                            json!({
                                "acc": round2(acc),
                                "grade": grade,
                                "nmiss": nmiss,
                            })
                        });
                    }
                }
            }
        }

        // Scores AFTER workout creation
        {
            let sql = format!(
                "SELECT s.md5, s.score_id, s.acc, s.grade, s.nmiss, s.mods, ra.ur
                 FROM scores s
                 LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                 WHERE s.source = 'local' AND s.md5 IN ({ph}) AND s.date_utc >= ?
                 ORDER BY s.date_utc DESC"
            );
            let mut p = md5_params.clone();
            p.push(SqlValue::Text(created_at.to_string()));
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                        r.get::<_, Option<String>>(3)?
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "A".to_string()),
                        r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                        r.get::<_, Option<String>>(5)?
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "NM".to_string()),
                        r.get::<_, Option<f64>>(6)?,
                    ))
                }) {
                    for (m, sid, acc, grade, nmiss, sc_mods, ur) in rows.flatten() {
                        if !pp_mods::score_matches_mods(Some(&sc_mods), &mods_key, true) {
                            continue;
                        }
                        attempts_by_md5.entry(m).or_default().push(json!({
                            "score_id": sid,
                            "acc": round2(acc),
                            "grade": grade,
                            "nmiss": nmiss,
                            "mods": sc_mods,
                            "ur": ur.map(round1),
                        }));
                    }
                }
            }
        }

        // Fallback to live_attempts passes if realm sync hasn't landed yet
        {
            let sql = format!(
                "SELECT md5, mods, live_acc, live_ur, misses
                 FROM live_attempts
                 WHERE outcome = 'pass' AND md5 IN ({ph}) AND started_at >= ?
                 ORDER BY id DESC"
            );
            let mut p = md5_params;
            p.push(SqlValue::Text(created_at.to_string()));
            if let Ok(mut stmt) = conn.prepare(&sql) {
                if let Ok(rows) = stmt.query_map(params_from_iter(p.iter()), |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "NM".to_string()),
                        r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                        r.get::<_, Option<f64>>(3)?,
                        r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    ))
                }) {
                    for (m, la_mods, live_acc, live_ur, misses) in rows.flatten() {
                        if !pp_mods::score_matches_mods(Some(&la_mods), &mods_key, true) {
                            continue;
                        }
                        if !attempts_by_md5.contains_key(&m) {
                            attempts_by_md5.entry(m).or_default().push(json!({
                                "score_id": Value::Null,
                                "acc": round2(live_acc),
                                "grade": "PASS",
                                "nmiss": misses,
                                "mods": la_mods,
                                "ur": live_ur.map(round1),
                            }));
                        }
                    }
                }
            }
        }
    }

    let goal_str = wo_obj
        .get("goal")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let fb_votes = load_feedback_profile(conn, &goal_str)?.votes_by_md5;

    let mut history: Option<Vec<ChallengeHistItem>> = None;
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
    let exact_goal_col: Option<String> = wo_obj
        .get("goal")
        .and_then(Value::as_str)
        .filter(|g| g.starts_with('*'))
        .map(String::from);

    let mut completed: usize = 0;
    let mut played_cnt: usize = 0;
    let mut new_md5s: Vec<String> = Vec::new();
    let mut est_min_sum = 0.0;

    if let Some(phases) = wo_obj.get_mut("phases").and_then(Value::as_array_mut) {
        for ph_val in phases.iter_mut() {
            let Some(ph_obj) = ph_val.as_object_mut() else {
                continue;
            };
            let ph_id = ph_obj
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("core")
                .to_string();
            if matches!(ph_id.as_str(), "warmup" | "core" | "push") {
                ph_obj.insert(
                    "title".to_string(),
                    json!(ctx.t(&format!("be.coach.phase_{ph_id}"), &[])),
                );
            }
            if let Some(tsr) = ph_obj
                .get("target_sr")
                .and_then(Value::as_str)
                .map(String::from)
            {
                if tsr.contains('\u{2605}') {
                    ph_obj.insert(
                        "target_sr".to_string(),
                        json!(tsr.replace('\u{2605}', "").trim()),
                    );
                    challenges_changed = true;
                }
            }

            let Some(maps) = ph_obj.get_mut("maps").and_then(Value::as_array_mut) else {
                continue;
            };
            if let Some(ref req_col) = exact_goal_col {
                let before_n = maps.len();
                maps.retain(|m_val| {
                    let md5 = m_val.get("md5").and_then(Value::as_str).unwrap_or("");
                    let has_attempts = attempts_by_md5.get(md5).map(|v| !v.is_empty()).unwrap_or(false);
                    if has_attempts {
                        return true;
                    }
                    match live_cols_by_md5.get(md5) {
                        Some(cols) if !cols.is_empty() => cols.iter().any(|(c, _)| c == req_col),
                        _ => true,
                    }
                });
                if maps.len() != before_n {
                    challenges_changed = true;
                }
            }
            for m_val in maps.iter_mut() {
                let Some(m) = m_val.as_object_mut() else {
                    continue;
                };
                let md5 = m
                    .get("md5")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                new_md5s.push(md5.clone());

                if let Some(live_cols) = live_cols_by_md5.get(&md5) {
                    if !live_cols.is_empty() {
                        let primary_col = exact_goal_col
                            .as_deref()
                            .filter(|req| live_cols.iter().any(|(c, rk)| c == req && *rk == 0))
                            .unwrap_or(live_cols[0].0.as_str());
                        let ordered_cols: Vec<String> = live_cols
                            .iter()
                            .take(3)
                            .map(|(c, _)| c.clone())
                            .collect();
                        if m.get("collection").and_then(Value::as_str) != Some(primary_col) {
                            m.insert("collection".to_string(), json!(primary_col));
                            challenges_changed = true;
                        }
                        m.insert("collections".to_string(), json!(ordered_cols));
                    }
                }

                if let Some(meta) = bm_meta.get(&md5) {
                    if !is_modded {
                        m.entry("ar".to_string()).or_insert_with(|| json!(meta.ar));
                        m.entry("cs".to_string()).or_insert_with(|| json!(meta.cs));
                        m.insert("od".to_string(), json!(meta.od));
                        m.insert("hp".to_string(), json!(meta.hp));
                        if meta.length_ms > 0 {
                            m.insert("length_ms".to_string(), json!(meta.length_ms));
                        }
                    } else {
                        m.entry("ar".to_string()).or_insert_with(|| json!(meta.ar));
                        m.entry("cs".to_string()).or_insert_with(|| json!(meta.cs));
                        m.entry("od".to_string()).or_insert_with(|| json!(meta.od));
                        m.entry("hp".to_string()).or_insert_with(|| json!(meta.hp));
                        if m.get("length_ms").and_then(Value::as_i64).unwrap_or(0) == 0
                            && meta.length_ms > 0
                        {
                            m.insert("length_ms".to_string(), json!(meta.length_ms));
                        }
                    }
                    if meta.total_objects > 0 {
                        m.insert("total_objects".to_string(), json!(meta.total_objects));
                    }
                }
                m.entry("mods".to_string())
                    .or_insert_with(|| json!(mods_key));
                m.insert("vote".to_string(), json!(fb_votes.get(&md5).copied().unwrap_or(0)));

                let dur_m = m
                    .get("duration_min")
                    .and_then(Value::as_f64)
                    .filter(|&v| v > 0.0)
                    .unwrap_or(2.0);
                est_min_sum += dur_m + 0.5;

                let needs_ch = match m.get("challenge").and_then(Value::as_object) {
                    Some(c) => {
                        c.get("algo_ver").and_then(Value::as_i64) != Some(4)
                            || c.get("challenge_mode").and_then(Value::as_str)
                                != Some(challenge_mode)
                            || c.get("lang").and_then(Value::as_str) != Some(active_lang)
                    }
                    None => true,
                };

                if needs_ch {
                    if history.is_none() {
                        history = Some(load_challenge_history(conn)?);
                    }
                    let ch = build_map_challenge(
                        &ph_id,
                        m,
                        base_sr,
                        history.as_deref().unwrap_or(&[]),
                        prev_best_by_md5.get(&md5),
                        &adaptation,
                        ctx,
                    );
                    m.insert("challenge".to_string(), ch);
                    challenges_changed = true;
                } else if let Some(ch_obj) = m.get_mut("challenge").and_then(Value::as_object_mut) {
                    if let Some(al) = ch_obj
                        .get("adapt_label")
                        .and_then(Value::as_str)
                        .map(String::from)
                    {
                        if al.contains('\u{00b7}') {
                            ch_obj.insert(
                                "adapt_label".to_string(),
                                json!(al.replace(" \u{00b7} ", ", ").replace('\u{00b7}', ",")),
                            );
                            challenges_changed = true;
                        }
                    }
                }

                let t_acc = m
                    .get("challenge")
                    .and_then(|c| c.get("target_acc"))
                    .and_then(Value::as_f64)
                    .unwrap_or(97.5);
                let max_m = m
                    .get("challenge")
                    .and_then(|c| c.get("max_misses"))
                    .and_then(Value::as_i64)
                    .unwrap_or(4);

                let atts = attempts_by_md5.get(&md5).map(Vec::as_slice).unwrap_or(&[]);
                if atts.is_empty() {
                    m.insert("status".to_string(), json!("pending"));
                    m.insert("played".to_string(), json!(false));
                    m.insert("challenge_passed".to_string(), json!(false));
                    m.insert("play_result".to_string(), Value::Null);
                    m.insert("gap_text".to_string(), Value::Null);
                    continue;
                }

                played_cnt += 1;
                let passing: Vec<&Value> = atts
                    .iter()
                    .filter(|a| {
                        let a_acc = a.get("acc").and_then(Value::as_f64).unwrap_or(0.0);
                        let a_nm = a.get("nmiss").and_then(Value::as_i64).unwrap_or(0);
                        a_acc >= t_acc && a_nm <= max_m
                    })
                    .collect();

                if !passing.is_empty() {
                    let mut best = passing[0];
                    let mut best_k = (
                        best.get("acc").and_then(Value::as_f64).unwrap_or(0.0),
                        -best.get("nmiss").and_then(Value::as_i64).unwrap_or(0),
                    );
                    for &cand in passing.iter().skip(1) {
                        let k = (
                            cand.get("acc").and_then(Value::as_f64).unwrap_or(0.0),
                            -cand.get("nmiss").and_then(Value::as_i64).unwrap_or(0),
                        );
                        if k.0 > best_k.0 || (k.0 == best_k.0 && k.1 > best_k.1) {
                            best = cand;
                            best_k = k;
                        }
                    }
                    m.insert("status".to_string(), json!("completed"));
                    m.insert("played".to_string(), json!(true));
                    m.insert("challenge_passed".to_string(), json!(true));
                    m.insert("play_result".to_string(), best.clone());
                    m.insert("gap_text".to_string(), Value::Null);
                    completed += 1;
                } else {
                    let mut best = &atts[0];
                    let score_of = |a: &Value| -> f64 {
                        a.get("acc").and_then(Value::as_f64).unwrap_or(0.0)
                            - (a.get("nmiss").and_then(Value::as_f64).unwrap_or(0.0)) * 0.6
                    };
                    let mut best_sc = score_of(best);
                    for cand in atts.iter().skip(1) {
                        let sc = score_of(cand);
                        if sc > best_sc {
                            best = cand;
                            best_sc = sc;
                        }
                    }
                    let b_acc = best.get("acc").and_then(Value::as_f64).unwrap_or(0.0);
                    let b_nm = best.get("nmiss").and_then(Value::as_i64).unwrap_or(0);
                    let mut gaps = Vec::new();
                    if b_acc < t_acc {
                        let ds = format!("{:.1}", t_acc - b_acc);
                        gaps.push(ctx.t("be.coach.gap_acc", &[("delta", &ds)]));
                    }
                    if b_nm > max_m {
                        let ms = ctx.plural_misses(b_nm - max_m);
                        gaps.push(ctx.t("be.coach.gap_misses", &[("misses", &ms)]));
                    }
                    let gap_text = if gaps.is_empty() {
                        Value::Null
                    } else {
                        let sep = ctx.t("be.coach.gap_and", &[]);
                        let joined = gaps.join(&sep);
                        json!(ctx.t("be.coach.gap_need", &[("gaps", &joined)]))
                    };
                    m.insert("status".to_string(), json!("attempted"));
                    m.insert("played".to_string(), json!(true));
                    m.insert("challenge_passed".to_string(), json!(false));
                    m.insert("play_result".to_string(), best.clone());
                    m.insert("gap_text".to_string(), gap_text);
                }
            }
        }
    }

    let total_maps = new_md5s.len();
    wo_obj.insert("completed_maps".to_string(), json!(completed));
    wo_obj.insert("played_maps".to_string(), json!(played_cnt));
    wo_obj.insert("total_maps".to_string(), json!(total_maps));
    wo_obj.insert("md5s".to_string(), json!(new_md5s));
    wo_obj.insert(
        "estimated_min".to_string(),
        json!(py_round(est_min_sum, 0) as i64),
    );
    wo_obj.insert("created_at".to_string(), json!(created_at));
    let export_col = if ctx.workout.export_collection_name.is_empty() {
        "*coach/today"
    } else {
        ctx.workout.export_collection_name.as_str()
    };
    wo_obj.insert("export_collection_name".to_string(), json!(export_col));
    wo_obj.insert(
        "highlight".to_string(),
        json!({
            "warn_ar_below": ctx.workout.warn_ar_below,
            "warn_cs_above": ctx.workout.warn_cs_above,
            "warn_cs_below": ctx.workout.warn_cs_below,
        }),
    );

    if challenges_changed {
        if let Some(wkey) = workout_key {
            if let Ok(serialized) = serde_json::to_string(&workout) {
                let _ = conn.execute(
                    "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                    params![serialized, wkey],
                );
            }
        }
    }

    if let Some(wo_obj) = workout.as_object_mut() {
        wo_obj.insert(
            "available_skillsets".to_string(),
            json!(list_available_coach_skillsets(conn, ctx)),
        );
    }

    Ok(workout)
}

fn workout_storage_key(today_local: &str, goal: &str, dur: i64, mods_key: &str) -> String {
    if mods_key == "NM" {
        format!("{today_local}:{goal}:{dur}")
    } else {
        format!("{today_local}:{goal}:{dur}:{mods_key}")
    }
}

pub fn get_or_create_workout(
    conn: &Connection,
    goal_in: &str,
    duration_min: i64,
    refresh: bool,
    seed: Option<u64>,
    mods: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let goal = normalize_coach_goal(goal_in);
    let (mods_key, _) = pp_mods::normalize_mods(mods);
    let dur = duration_min.clamp(20, 120);
    ensure_active_workouts_table(conn)?;

    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let wkey = workout_storage_key(&today_local, &goal, dur, &mods_key);

    if !refresh && seed.is_none() {
        let row: Option<(String, String)> = conn
            .query_row(
                "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
                [&wkey],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("Failed to read active workout: {e}"))?;
        if let Some((created_at, w_json)) = row {
            if let Ok(saved) = serde_json::from_str::<Value>(&w_json) {
                let saved_cnt: usize = saved
                    .get("phases")
                    .and_then(Value::as_array)
                    .map(|phases| {
                        phases
                            .iter()
                            .filter_map(|p| p.get("maps").and_then(Value::as_array).map(Vec::len))
                            .sum()
                    })
                    .unwrap_or(0);
                if saved_cnt > 0 {
                    return annotate_workout_progress(conn, saved, &created_at, Some(&wkey), ctx);
                }
            }
        }
    }

    let workout = generate_workout(conn, &goal, dur, seed, &mods_key, ctx)?;
    let now_utc = format_python_isoformat(Utc::now().fixed_offset());
    let annotated = annotate_workout_progress(conn, workout, &now_utc, None, ctx)?;
    let total_maps = annotated
        .get("total_maps")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if seed.is_none() && total_maps > 0 {
        if let Ok(serialized) = serde_json::to_string(&annotated) {
            let _ = conn.execute(
                "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json)
                 VALUES (?, ?, ?)",
                params![wkey, now_utc, serialized],
            );
        }
    }
    Ok(annotated)
}

#[allow(clippy::too_many_arguments)]
pub fn record_workout_feedback(
    conn: &Connection,
    md5: &str,
    goal_in: &str,
    duration_min: i64,
    vote: i64,
    collection: &str,
    mods: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let goal = normalize_coach_goal(goal_in);
    let (mods_key, _) = pp_mods::normalize_mods(mods);
    let dur = duration_min.clamp(20, 120);
    ensure_feedback_table(conn)?;
    ensure_active_workouts_table(conn)?;

    let now_iso = format_python_isoformat(Utc::now().fixed_offset());
    let existing: Option<i64> = conn
        .query_row(
            "SELECT vote FROM workout_feedback WHERE md5 = ? AND goal = ?",
            params![md5, &goal],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Feedback lookup failed: {e}"))?;

    let final_vote = if vote == 1 && existing == Some(1) {
        0
    } else {
        vote
    };

    if final_vote == 0 {
        conn.execute(
            "DELETE FROM workout_feedback WHERE md5 = ? AND goal = ?",
            params![md5, &goal],
        )
        .map_err(|e| format!("Feedback delete failed: {e}"))?;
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
            .map_err(|e| format!("Feedback beatmap lookup failed: {e}"))?;

        let (sr, bpm, ar, cs, od, length_ms, creator) = bm.unwrap_or_default();
        conn.execute(
            "INSERT OR REPLACE INTO workout_feedback (
                 md5, goal, collection, vote, star_rating, bpm, ar, cs, od, length_ms, creator, updated_at
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                md5,
                &goal,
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
        .map_err(|e| format!("Feedback upsert failed: {e}"))?;
    }

    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let wkey = workout_storage_key(&today_local, &goal, dur, &mods_key);
    let row: Option<String> = conn
        .query_row(
            "SELECT workout_json FROM active_workouts WHERE workout_key = ?",
            [&wkey],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("Active workout lookup failed: {e}"))?;

    let mut removed = false;
    let mut removed_phase_id: Option<String> = None;
    if let Some(w_json) = row {
        if final_vote < 0 {
            if let Ok(mut saved) = serde_json::from_str::<Value>(&w_json) {
                let mut new_md5s = Vec::new();
                if let Some(phases) = saved.get_mut("phases").and_then(Value::as_array_mut) {
                    for ph_val in phases.iter_mut() {
                        let pid = ph_val
                            .get("id")
                            .and_then(Value::as_str)
                            .map(String::from);
                        if let Some(maps) = ph_val.get_mut("maps").and_then(Value::as_array_mut) {
                            let before_n = maps.len();
                            maps.retain(|m| m.get("md5").and_then(Value::as_str) != Some(md5));
                            if maps.len() < before_n {
                                removed = true;
                                if removed_phase_id.is_none() {
                                    removed_phase_id = pid;
                                }
                            }
                            for m in maps.iter() {
                                if let Some(mm) = m.get("md5").and_then(Value::as_str) {
                                    new_md5s.push(mm.to_string());
                                }
                            }
                        }
                    }
                }
                if let Some(obj) = saved.as_object_mut() {
                    let tot = new_md5s.len();
                    obj.insert("md5s".to_string(), json!(new_md5s));
                    obj.insert("total_maps".to_string(), json!(tot));
                }
                if let Ok(serialized) = serde_json::to_string(&saved) {
                    let _ = conn.execute(
                        "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                        params![serialized, wkey],
                    );
                }
            }
        }
    }

    let workout = if let Some(ref pid) = removed_phase_id {
        match expand_workout_pool(conn, &goal, dur, Some(pid.as_str()), 1, &mods_key, ctx) {
            Ok(exp) => exp
                .get("workout")
                .cloned()
                .unwrap_or_else(|| {
                    get_or_create_workout(conn, &goal, dur, false, None, &mods_key, ctx)
                        .unwrap_or(Value::Null)
                }),
            Err(_) => get_or_create_workout(conn, &goal, dur, false, None, &mods_key, ctx)?,
        }
    } else {
        get_or_create_workout(conn, &goal, dur, false, None, &mods_key, ctx)?
    };
    Ok(json!({
        "ok": true,
        "vote": final_vote,
        "removed": removed,
        "workout": workout,
    }))
}

pub fn expand_workout_pool(
    conn: &Connection,
    goal_in: &str,
    duration_min: i64,
    phase_id: Option<&str>,
    count: i64,
    mods: &str,
    ctx: &CoachContext,
) -> Result<Value, String> {
    let goal = normalize_coach_goal(goal_in);
    let (mods_key, _) = pp_mods::normalize_mods(mods);
    let dur = duration_min.clamp(20, 120);
    let cnt = count.clamp(1, 6) as usize;

    let workout = get_or_create_workout(conn, &goal, dur, false, None, &mods_key, ctx)?;
    let today_local = Local::now().format("%Y-%m-%d").to_string();
    let wkey = workout_storage_key(&today_local, &goal, dur, &mods_key);
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
            [&wkey],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| format!("Expand lookup failed: {e}"))?;

    let Some((created_at, w_json)) = row else {
        return Ok(json!({ "ok": true, "added": 0, "workout": workout }));
    };

    let mut saved: Value = serde_json::from_str(&w_json)
        .map_err(|e| format!("Failed to parse saved workout: {e}"))?;
    let base_sr = saved
        .get("base_sr")
        .and_then(Value::as_f64)
        .filter(|&v| v > 0.0)
        .unwrap_or(6.0);
    let (specs, _) = resolve_phase_specs(conn, &goal, base_sr, ctx)?;
    let fb_profile = load_feedback_profile(conn, &goal)?;

    let mut used_md5s: HashSet<String> = HashSet::new();
    let mut seen_titles: HashSet<String> = HashSet::new();
    if let Some(phases) = saved.get("phases").and_then(Value::as_array) {
        for ph in phases {
            if let Some(maps) = ph.get("maps").and_then(Value::as_array) {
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

    let fresh_days = ctx.workout.fresh_days;
    let mut recent_md5s: HashSet<String> = HashSet::new();
    if fresh_days > 0 {
        let cut_recent =
            format_python_isoformat((Utc::now() - ChronoDuration::days(fresh_days)).fixed_offset());
        if let Ok(mut stmt) = conn.prepare("SELECT DISTINCT md5 FROM scores WHERE date_utc >= ?") {
            if let Ok(rows) = stmt.query_map([&cut_recent], |r| r.get::<_, String>(0)) {
                for m in rows.flatten() {
                    recent_md5s.insert(m);
                }
            }
        }
    }

    let mut rng = SimpleRng::new(None);
    let target_single = phase_id.filter(|p| matches!(*p, "warmup" | "core" | "push"));
    let per_phase_cnt = if target_single.is_some() {
        cnt
    } else {
        (cnt / 2).max(1)
    };

    let mut added_total: usize = 0;
    let mut new_md5s: Vec<String> = Vec::new();
    if let Some(phases) = saved.get_mut("phases").and_then(Value::as_array_mut) {
        for ph_val in phases.iter_mut() {
            let pid = ph_val
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let matches_target = match target_single {
                Some(t) => pid == t,
                None => matches!(pid.as_str(), "warmup" | "core" | "push"),
            };
            if matches_target {
                if let Some(sp) = specs.get(pid.as_str()) {
                    let new_maps = query_phase_maps(
                        conn,
                        &sp.collections,
                        sp.sr_lo,
                        sp.sr_hi,
                        &mut used_md5s,
                        &mut seen_titles,
                        &recent_md5s,
                        &fb_profile,
                        ctx,
                        &mut rng,
                        sp.prefer_long,
                        None,
                        Some(per_phase_cnt),
                        &mods_key,
                    )?;
                    if !new_maps.is_empty() {
                        added_total += new_maps.len();
                        if let Some(maps) = ph_val.get_mut("maps").and_then(Value::as_array_mut) {
                            maps.extend(new_maps);
                        }
                    }
                }
            }
            if let Some(maps) = ph_val.get("maps").and_then(Value::as_array) {
                for m in maps {
                    if let Some(mm) = m.get("md5").and_then(Value::as_str) {
                        new_md5s.push(mm.to_string());
                    }
                }
            }
        }
    }

    if let Some(obj) = saved.as_object_mut() {
        let tot = new_md5s.len();
        obj.insert("md5s".to_string(), json!(new_md5s));
        obj.insert("total_maps".to_string(), json!(tot));
    }

    let annotated = annotate_workout_progress(conn, saved, &created_at, Some(&wkey), ctx)?;
    if let Ok(serialized) = serde_json::to_string(&annotated) {
        let _ = conn.execute(
            "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
            params![serialized, wkey],
        );
    }

    Ok(json!({
        "ok": true,
        "added": added_total,
        "workout": annotated,
    }))
}

pub fn export_collection_to_realm(
    md5s: &[String],
    collection_name: Option<&str>,
    realm_path_override: Option<&Path>,
    ctx: &CoachContext,
) -> Value {
    let cname = collection_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let s = ctx.workout.export_collection_name.trim();
            if s.is_empty() {
                None
            } else {
                Some(s)
            }
        })
        .unwrap_or("*coach/today");

    let rpath = realm_path_override.unwrap_or(&ctx.realm_path);

    if md5s.is_empty() {
        return json!({
            "ok": false,
            "error": ctx.t("be.coach.export_empty", &[]),
        });
    }
    if !rpath.exists() {
        let p_str = rpath.to_string_lossy();
        return json!({
            "ok": false,
            "error": ctx.t("be.coach.export_no_realm", &[("path", &p_str)]),
        });
    }
    if !ctx.realm_bridge_bin.exists() {
        return json!({
            "ok": false,
            "error": ctx.t("be.coach.export_no_bridge", &[]),
        });
    }
    if ctx.is_osu_running() {
        return json!({
            "ok": false,
            "osu_running": true,
            "error": ctx.t("be.coach.export_osu_running", &[("collection", cname)]),
        });
    }

    let backup_path = rpath.with_file_name("client.realm.coach_bak");
    if let Err(e) = fs::copy(rpath, &backup_path) {
        return json!({
            "ok": false,
            "error": ctx.t("be.coach.export_realm_err", &[("err", &e.to_string())]),
        });
    }

    let mut dedup_md5s = Vec::new();
    let mut seen = HashSet::new();
    for m in md5s {
        if seen.insert(m.as_str()) {
            dedup_md5s.push(m.clone());
        }
    }

    static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let json_path = env::temp_dir().join(format!(
        "lazeriq_export_{}_{}_{}.json",
        std::process::id(),
        nanos,
        seq
    ));

    if let Err(e) = fs::write(&json_path, serde_json::to_string(&dedup_md5s).unwrap_or_default()) {
        return json!({
            "ok": false,
            "error": ctx.t("be.coach.export_realm_err", &[("err", &e.to_string())]),
        });
    }

    let mut cmd = Command::new(&ctx.realm_bridge_bin);
    cmd.args([
        "upsert-collection",
        rpath.to_string_lossy().as_ref(),
        cname,
        json_path.to_string_lossy().as_ref(),
    ])
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    configure_hidden_command(&mut cmd);

    let res = match cmd.spawn() {
        Ok(mut child) => {
            let deadline = Instant::now() + Duration::from_secs(25);
            let done = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Some(st),
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break None,
                }
            };
            match done {
                Some(_) => match child.wait_with_output() {
                    Ok(out) => {
                        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        if !out.status.success() {
                            let err = if !stderr.is_empty() { stderr } else { stdout };
                            json!({
                                "ok": false,
                                "error": ctx.t("be.coach.export_realm_err", &[("err", &err)]),
                            })
                        } else {
                            json!({
                                "ok": true,
                                "collection": cname,
                                "maps_count": dedup_md5s.len(),
                                "backup": backup_path.to_string_lossy(),
                                "message": stdout,
                            })
                        }
                    }
                    Err(e) => json!({
                        "ok": false,
                        "error": ctx.t("be.coach.export_realm_err", &[("err", &e.to_string())]),
                    }),
                },
                None => json!({
                    "ok": false,
                    "error": ctx.t("be.coach.export_realm_err", &[("err", "RealmBridge timeout")]),
                }),
            }
        }
        Err(e) => json!({
            "ok": false,
            "error": ctx.t("be.coach.export_realm_err", &[("err", &e.to_string())]),
        }),
    };

    let _ = fs::remove_file(&json_path);
    res
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportCollectionRequest {
    pub md5s: Vec<String>,
    #[serde(default = "default_export_col_name")]
    pub collection_name: String,
}

fn default_export_col_name() -> String {
    "*coach/today".to_string()
}
