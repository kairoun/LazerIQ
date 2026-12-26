use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, Timelike, Utc};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection, OptionalExtension, Row};
use serde_json::{json, Map, Number, Value};

use crate::i18n;
use crate::pp_mods::{py_round, round1, round2};
use crate::sync::{effective_score_play_sec, format_python_isoformat, parse_iso_dt};

#[derive(Debug, Clone)]
pub struct AnalyticsI18n<'a> {
    pub locales_dir: &'a Path,
    pub lang: &'a str,
}

impl<'a> AnalyticsI18n<'a> {
    pub fn t(&self, key: &str, args: &[(&str, &str)]) -> String {
        let bundle = i18n::get_bundle_in(self.locales_dir, Some(self.lang));
        let tmpl = if let Some(v) = bundle.get(key) {
            v.clone()
        } else {
            i18n::get_bundle_in(self.locales_dir, Some("en"))
                .get(key)
                .cloned()
                .unwrap_or_else(|| key.to_string())
        };
        i18n::format_safe_template(&tmpl, args)
    }
}

fn py_fmt_opt_f64(v: Option<f64>) -> String {
    match v {
        None => "None".to_string(),
        Some(f) => {
            let s = format!("{f}");
            if !s.contains('.') && !s.contains('e') && !s.contains('E') {
                format!("{s}.0")
            } else {
                s
            }
        }
    }
}

fn dt_ts_f64(dt: &DateTime<FixedOffset>) -> f64 {
    let secs = dt.timestamp() as f64;
    let micros = (dt.nanosecond() / 1_000) as f64;
    secs + micros / 1_000_000.0
}

/// Compensated summation (Neumaier) matching CPython 3.12+ `sum()` over floats.
fn py_sum_f64(iter: impl IntoIterator<Item = f64>) -> f64 {
    let mut sum = 0.0_f64;
    let mut comp = 0.0_f64;
    for x in iter {
        let t = sum + x;
        if sum.abs() >= x.abs() {
            comp += (sum - t) + x;
        } else {
            comp += (x - t) + sum;
        }
        sum = t;
    }
    sum + comp
}

fn safe_avg(vals: &[f64]) -> Option<f64> {
    if vals.is_empty() {
        return None;
    }
    let sum = py_sum_f64(vals.iter().copied());
    Some(round2(sum / (vals.len() as f64)))
}

fn fit_sr_linear(
    pts: &[(f64, f64)],
    default_slope: f64,
    default_intercept: f64,
    slope_lo: f64,
    slope_hi: f64,
) -> (f64, f64) {
    if pts.len() < 12 {
        return (default_slope, default_intercept);
    }
    let n = pts.len() as f64;
    let mx = pts.iter().map(|(x, _)| *x).sum::<f64>() / n;
    let my = pts.iter().map(|(_, y)| *y).sum::<f64>() / n;
    let den: f64 = pts.iter().map(|(x, _)| (x - mx).powi(2)).sum();
    if den < 1e-6 {
        return (default_slope, my - default_slope * mx);
    }
    let num: f64 = pts.iter().map(|(x, y)| (x - mx) * (y - my)).sum();
    let a = (num / den).clamp(slope_lo, slope_hi);
    (a, my - a * mx)
}

#[derive(Debug, Clone)]
struct FatigueBucket {
    bucket: String,
    lo_min: i64,
    hi_min: Option<i64>,
    plays: usize,
    sessions: usize,
    avg_acc: Option<f64>,
    avg_ur: Option<f64>,
    avg_sr: Option<f64>,
    avg_misses: Option<f64>,
    acc_vs_sr: Option<f64>,
    misses_vs_sr: Option<f64>,
    s_rate: Option<f64>,
}

impl FatigueBucket {
    fn to_json(&self) -> Value {
        json!({
            "bucket": self.bucket,
            "lo_min": self.lo_min,
            "hi_min": self.hi_min,
            "plays": self.plays,
            "sessions": self.sessions,
            "avg_acc": self.avg_acc,
            "avg_ur": self.avg_ur,
            "avg_sr": self.avg_sr,
            "avg_misses": self.avg_misses,
            "acc_vs_sr": self.acc_vs_sr,
            "misses_vs_sr": self.misses_vs_sr,
            "s_rate": self.s_rate,
        })
    }
}

fn derive_peak_window_from_curve(
    fatigue_curve: &[FatigueBucket],
    sessions_analyzed: usize,
    tr: &AnalyticsI18n<'_>,
) -> Value {
    let valid: Vec<&FatigueBucket> = fatigue_curve
        .iter()
        .filter(|b| b.plays >= 6 && b.avg_acc.is_some())
        .collect();

    if valid.len() < 2 || sessions_analyzed < 3 {
        return json!({
            "warmup_end": 15,
            "peak_end": 55,
            "scale_max": 90,
            "source": "fallback",
            "sessions_analyzed": sessions_analyzed,
            "peak_bucket": Value::Null,
            "peak_acc": Value::Null,
            "peak_misses": Value::Null,
            "reason": tr.t("be.analytics.fatigue_fallback", &[]),
        });
    }

    let tot_n_sr: usize = valid
        .iter()
        .filter(|b| b.avg_sr.is_some())
        .map(|b| b.plays)
        .sum();
    let sr_mean = if tot_n_sr > 0 {
        let weighted: f64 = valid
            .iter()
            .filter_map(|b| b.avg_sr.map(|sr| sr * (b.plays as f64)))
            .sum();
        Some(weighted / (tot_n_sr as f64))
    } else {
        None
    };

    let urs: Vec<f64> = valid.iter().filter_map(|b| b.avg_ur).collect();
    let ur_mean = if !urs.is_empty() {
        Some(urs.iter().sum::<f64>() / (urs.len() as f64))
    } else {
        None
    };

    let mut scored: Vec<(f64, &FatigueBucket, bool)> = Vec::with_capacity(valid.len());
    for &b in &valid {
        let n = b.plays;
        let nsess = if b.sessions > 0 {
            b.sessions
        } else {
            sessions_analyzed
        };
        let acc_res = b.acc_vs_sr.unwrap_or(0.0);
        let miss_res = b.misses_vs_sr.unwrap_or(0.0);
        let ur_imp = match (ur_mean, b.avg_ur) {
            (Some(um), Some(u)) => (um - u) * 0.08,
            _ => 0.0,
        };
        let sr_bonus = match (sr_mean, b.avg_sr) {
            (Some(sm), Some(sr)) => (sr - sm) * 0.55,
            _ => 0.0,
        };
        let raw_sc = acc_res * 1.5 + miss_res * 0.14 + ur_imp + sr_bonus;
        let conf = (n as f64) / ((n as f64) + 14.0);
        let sc = raw_sc * conf;
        let eligible = n >= 10 && nsess >= 2;
        scored.push((sc, b, eligible));
    }

    let elig_scored: Vec<(f64, &FatigueBucket)> = scored
        .iter()
        .filter(|(_, _, ok)| *ok)
        .map(|(sc, b, _)| (*sc, *b))
        .collect();
    let pool: Vec<(f64, &FatigueBucket)> = if !elig_scored.is_empty() {
        elig_scored
    } else {
        scored.iter().map(|(sc, b, _)| (*sc, *b)).collect()
    };

    let warmed: Vec<(f64, &FatigueBucket)> = pool
        .iter()
        .filter(|(sc, b)| b.lo_min >= 10 && *sc > -0.15)
        .copied()
        .collect();
    let best_candidates = if !warmed.is_empty() { &warmed } else { &pool };

    // Python max() preserves first element on tie
    let mut best_score = best_candidates[0].0;
    let mut best_b = best_candidates[0].1;
    for &(sc, b) in best_candidates.iter().skip(1) {
        if sc > best_score {
            best_score = sc;
            best_b = b;
        }
    }

    let mut pool_sorted = pool;
    pool_sorted.sort_by_key(|(_, b)| b.lo_min);
    let best_pos = pool_sorted
        .iter()
        .position(|(_, b)| b.lo_min == best_b.lo_min)
        .unwrap_or(0);

    let thr = (best_score - 0.45).max(-0.15);
    let mut lo_idx = best_pos;
    while lo_idx > 0
        && pool_sorted[lo_idx - 1].0 >= thr
        && pool_sorted[lo_idx - 1].1.lo_min >= 10
    {
        lo_idx -= 1;
    }
    let mut hi_idx = best_pos;
    while hi_idx + 1 < pool_sorted.len() && pool_sorted[hi_idx + 1].0 >= thr {
        hi_idx += 1;
    }

    let strong_buckets: Vec<&FatigueBucket> = pool_sorted[lo_idx..=hi_idx]
        .iter()
        .map(|(_, b)| *b)
        .collect();

    let first_strong_lo = strong_buckets.iter().map(|b| b.lo_min).min().unwrap_or(0);
    let warmup_end = (if first_strong_lo > 0 {
        first_strong_lo
    } else {
        10
    })
    .clamp(10, 30);

    let mut last_strong_hi: i64 = 0;
    for b in &strong_buckets {
        match b.hi_min {
            None => last_strong_hi = last_strong_hi.max(80),
            Some(hi) => last_strong_hi = last_strong_hi.max(hi),
        }
    }

    let peak_end = (if last_strong_hi > 0 {
        last_strong_hi
    } else {
        45
    })
    .min(90)
    .max(warmup_end + 20);
    let scale_max = 90.max(peak_end + 25);
    let peak_label = best_b.bucket.split(' ').next().unwrap_or("");

    let sess_str = sessions_analyzed.to_string();
    let acc_str = py_fmt_opt_f64(best_b.avg_acc);
    let sr_str = py_fmt_opt_f64(best_b.avg_sr);

    json!({
        "warmup_end": warmup_end,
        "peak_end": peak_end,
        "scale_max": scale_max,
        "source": "auto",
        "sessions_analyzed": sessions_analyzed,
        "peak_bucket": peak_label,
        "peak_acc": best_b.avg_acc,
        "peak_sr": best_b.avg_sr,
        "peak_misses": best_b.avg_misses,
        "reason": tr.t(
            "be.analytics.fatigue_auto",
            &[
                ("sessions", &sess_str),
                ("bucket", peak_label),
                ("acc", &acc_str),
                ("sr", &sr_str),
            ],
        ),
    })
}

/// Compute personal warmup/peak/fatigue boundaries from historical sessions (used by Live tab).
pub fn compute_personal_peak_window(
    conn: &Connection,
    range_days: i64,
    tr: &AnalyticsI18n<'_>,
) -> Result<Value, String> {
    let ov = get_overview(conn, range_days, None, None, tr)?;
    let pw = ov.get("peak_window").cloned().unwrap_or_else(|| json!({}));
    if pw.get("source").and_then(Value::as_str) == Some("auto") {
        return Ok(pw);
    }
    let ov_all = get_overview(conn, 0, None, None, tr)?;
    Ok(ov_all.get("peak_window").cloned().unwrap_or(pw))
}

pub fn family_of(col_name: &str) -> &'static str {
    let clean = col_name.trim_start_matches('*');
    let prefix = clean.split('/').next().unwrap_or("");
    match prefix {
        "jumps" => "jumps",
        "streams" => "streams",
        "tech" => "tech",
        "consistency" => "marathon",
        _ => match clean {
            "skillset/alt" => "alt",
            "skillset/reading" | "skillset/precision" => "reading/cs",
            _ => "other",
        },
    }
}

pub fn row_to_json_map(row: &Row<'_>, col_names: &[String]) -> rusqlite::Result<Map<String, Value>> {
    let mut map = Map::with_capacity(col_names.len());
    for (idx, name) in col_names.iter().enumerate() {
        let val = match row.get_ref(idx)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(i) => Value::Number(Number::from(i)),
            ValueRef::Real(f) => Number::from_f64(f)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            ValueRef::Text(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
            ValueRef::Blob(bytes) => Value::String(String::from_utf8_lossy(bytes).into_owned()),
        };
        map.insert(name.clone(), val);
    }
    Ok(map)
}

/// Return `(ref_dt, start_iso, end_iso, effective_span_days)` matching `backend/analytics.py::_resolve_date_window`.
pub fn resolve_date_window(
    conn: &Connection,
    range_days: i64,
    date_from: Option<&str>,
    date_to: Option<&str>,
) -> (DateTime<FixedOffset>, String, String, i64) {
    let utc_off = FixedOffset::east_opt(0).unwrap();
    let max_date: Option<String> = conn
        .query_row(
            "SELECT MAX(date_utc) AS d FROM scores WHERE source = 'local'",
            [],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten();

    let ref_dt: DateTime<FixedOffset> = max_date
        .as_deref()
        .and_then(parse_iso_dt)
        .unwrap_or_else(|| Utc::now().with_timezone(&utc_off));

    let date_from_clean = date_from.map(str::trim).filter(|s| !s.is_empty());
    let date_to_clean = date_to.map(str::trim).filter(|s| !s.is_empty());

    if date_from_clean.is_some() || date_to_clean.is_some() {
        let mut start_dt = if let Some(df) = date_from_clean {
            if let Ok(d) = NaiveDate::parse_from_str(df, "%Y-%m-%d") {
                let ndt = d.and_time(NaiveTime::from_hms_opt(0, 0, 0).unwrap());
                DateTime::from_naive_utc_and_offset(ndt, utc_off)
            } else {
                let fallback_days = if range_days > 0 { range_days.max(7) } else { 90 };
                ref_dt - Duration::days(fallback_days)
            }
        } else {
            let d = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            let ndt = d.and_time(NaiveTime::from_hms_opt(0, 0, 0).unwrap());
            DateTime::from_naive_utc_and_offset(ndt, utc_off)
        };

        let mut end_dt = if let Some(dt_s) = date_to_clean {
            if let Ok(d) = NaiveDate::parse_from_str(dt_s, "%Y-%m-%d") {
                let ndt = d.and_time(NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999).unwrap());
                DateTime::from_naive_utc_and_offset(ndt, utc_off)
            } else {
                ref_dt
            }
        } else {
            ref_dt
        };

        if start_dt > end_dt {
            let new_start = DateTime::from_naive_utc_and_offset(
                end_dt
                    .date_naive()
                    .and_time(NaiveTime::from_hms_opt(0, 0, 0).unwrap()),
                utc_off,
            );
            let new_end = DateTime::from_naive_utc_and_offset(
                start_dt
                    .date_naive()
                    .and_time(NaiveTime::from_hms_micro_opt(23, 59, 59, 999_999).unwrap()),
                utc_off,
            );
            start_dt = new_start;
            end_dt = new_end;
        }

        let span = ((end_dt - start_dt).num_seconds().div_euclid(86_400) + 1).max(1);
        let end_bound_iso = format!("{}+00:00", end_dt.format("%Y-%m-%dT23:59:59.9999999"));
        return (end_dt, format_python_isoformat(start_dt), end_bound_iso, span);
    }

    let end_bound_iso = format_python_isoformat(ref_dt + Duration::seconds(2));
    if range_days > 0 {
        let start_dt = ref_dt - Duration::days(range_days);
        return (ref_dt, format_python_isoformat(start_dt), end_bound_iso, range_days);
    }

    (
        ref_dt,
        "1970-01-01T00:00:00+00:00".to_string(),
        end_bound_iso,
        9999,
    )
}

#[derive(Debug, Clone)]
struct OverviewRow {
    date_utc: String,
    md5: String,
    mods: String,
    acc: f64,
    rank_int: i64,
    nmiss: i64,
    slider_breaks: i64,
    session_id: Option<i64>,
    sr: f64,
    length_ms: f64,
    ur: Option<f64>,
    ur_jumps: Option<f64>,
    ur_streams: Option<f64>,
    ur_bursts: Option<f64>,
    mean_offset_ms: Option<f64>,
    aim_misses: Option<i64>,
    tap_misses: i64,
    aim_ahead_misses: i64,
    aim_behind_misses: i64,
    undershoot_misses: i64,
    overshoot_misses: i64,
    overstream_misses: i64,
    understream_misses: i64,
    nerve_ur_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
struct FormBucketStats {
    plays: usize,
    acc: Option<f64>,
    sr: Option<f64>,
    ur: Option<f64>,
    misses: Option<f64>,
    s_rate: Option<f64>,
}

impl FormBucketStats {
    fn to_json(&self) -> Value {
        json!({
            "plays": self.plays,
            "acc": self.acc,
            "sr": self.sr,
            "ur": self.ur,
            "misses": self.misses,
            "s_rate": self.s_rate,
        })
    }
}

fn agg_form_bucket(bucket: &[&OverviewRow]) -> FormBucketStats {
    if bucket.is_empty() {
        return FormBucketStats {
            plays: 0,
            acc: None,
            sr: None,
            ur: None,
            misses: None,
            s_rate: None,
        };
    }
    let urs: Vec<f64> = bucket
        .iter()
        .filter_map(|x| x.ur.filter(|&u| (25.0..=300.0).contains(&u)))
        .collect();
    let n_b = bucket.len();
    let n_bf = n_b as f64;
    let s_cnt = bucket.iter().filter(|x| x.rank_int >= 4).count();
    FormBucketStats {
        plays: n_b,
        acc: Some(round2(py_sum_f64(bucket.iter().map(|x| x.acc)) / n_bf)),
        sr: Some(round2(py_sum_f64(bucket.iter().map(|x| x.sr)) / n_bf)),
        ur: if !urs.is_empty() {
            Some(round1(py_sum_f64(urs.iter().copied()) / (urs.len() as f64)))
        } else {
            None
        },
        misses: Some(round1(
            py_sum_f64(bucket.iter().map(|x| x.nmiss as f64)) / n_bf,
        )),
        s_rate: Some(round1(100.0 * (s_cnt as f64) / n_bf)),
    }
}

/// Return profile KPIs, form vs baseline by skillset, error anatomy, and session fatigue curve.
pub fn get_overview(
    conn: &Connection,
    range_days: i64,
    date_from: Option<&str>,
    date_to: Option<&str>,
    tr: &AnalyticsI18n<'_>,
) -> Result<Value, String> {
    let profile: Value = {
        let mut stmt = conn
            .prepare("SELECT * FROM profile_snapshots ORDER BY id DESC LIMIT 1")
            .map_err(|e| format!("Profile query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        let row_opt = stmt
            .query_row([], |r| row_to_json_map(r, &col_names))
            .optional()
            .map_err(|e| format!("Profile read failed: {e}"))?;
        match row_opt {
            Some(mut map) => {
                if let Some(raw) = map
                    .get("raw_json")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let extra: Value = serde_json::from_str(raw).unwrap_or_else(|_| json!({}));
                    map.insert("extra".to_string(), extra);
                }
                Value::Object(map)
            }
            None => Value::Null,
        }
    };

    let totals = json!({
        "beatmaps": conn.query_row("SELECT COUNT(*) FROM beatmaps", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
        "coach_collections": conn.query_row("SELECT COUNT(*) FROM collections WHERE is_coach_tag = 1", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
        "local_scores": conn.query_row("SELECT COUNT(*) FROM scores WHERE source = 'local'", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
        "analyzed_replays": conn.query_row("SELECT COUNT(*) FROM replay_analysis", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
        "sessions": conn.query_row("SELECT COUNT(*) FROM sessions", [], |r| r.get::<_, i64>(0)).unwrap_or(0),
    });

    let (ref_dt, start_iso, end_iso, span_days) =
        resolve_date_window(conn, range_days, date_from, date_to);

    let has_custom_dates = date_from.map(str::trim).is_some_and(|s| !s.is_empty())
        || date_to.map(str::trim).is_some_and(|s| !s.is_empty());

    let (form_start_iso, form_end_iso, form_label, base_end_dt) =
        if has_custom_dates || (range_days > 0 && range_days <= 45) {
            let lbl = if has_custom_dates {
                format!(
                    "{} — {}",
                    start_iso.get(..10).unwrap_or(&start_iso),
                    end_iso.get(..10).unwrap_or(&end_iso)
                )
            } else {
                let d_str = range_days.to_string();
                tr.t("be.analytics.form_days", &[("days", &d_str)])
            };
            let bed = parse_iso_dt(&start_iso).unwrap_or(ref_dt);
            (start_iso.clone(), end_iso.clone(), lbl, bed)
        } else {
            let bed = ref_dt - Duration::days(21);
            (
                format_python_isoformat(bed),
                end_iso.clone(),
                tr.t("be.analytics.form_21d", &[]),
                bed,
            )
        };

    let base_start_iso = format_python_isoformat(base_end_dt - Duration::days(120));
    let base_end_iso = format_python_isoformat(base_end_dt);

    let rows: Vec<OverviewRow> = {
        let mut stmt = conn
            .prepare(
                "SELECT s.date_utc, s.md5, s.mods, s.acc, s.rank_int, s.nmiss, s.slider_breaks,
                        s.session_id, COALESCE(b.star_rating, 0.0) AS sr, COALESCE(b.length_ms, 0.0) AS length_ms,
                        ra.ur, ra.ur_jumps, ra.ur_streams, ra.ur_bursts, ra.mean_offset_ms,
                        ra.aim_misses, ra.tap_misses, ra.aim_ahead_misses, ra.aim_behind_misses,
                        ra.undershoot_misses, ra.overshoot_misses, ra.overstream_misses, ra.understream_misses,
                        ra.nerve_ur_ratio
                 FROM scores s
                 LEFT JOIN beatmaps b ON b.md5 = s.md5
                 LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                 WHERE s.source = 'local'
                 ORDER BY s.date_utc ASC",
            )
            .map_err(|e| format!("Overview scores query failed: {e}"))?;
        let iter = stmt
            .query_map([], |r| {
                Ok(OverviewRow {
                    date_utc: r.get::<_, String>(0)?,
                    md5: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    mods: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    acc: r.get::<_, Option<f64>>(3)?.unwrap_or(0.0),
                    rank_int: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    nmiss: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    slider_breaks: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    session_id: r.get::<_, Option<i64>>(7)?,
                    sr: r.get::<_, Option<f64>>(8)?.unwrap_or(0.0),
                    length_ms: r.get::<_, Option<f64>>(9)?.unwrap_or(0.0),
                    ur: r.get::<_, Option<f64>>(10)?,
                    ur_jumps: r.get::<_, Option<f64>>(11)?,
                    ur_streams: r.get::<_, Option<f64>>(12)?,
                    ur_bursts: r.get::<_, Option<f64>>(13)?,
                    mean_offset_ms: r.get::<_, Option<f64>>(14)?,
                    aim_misses: r.get::<_, Option<i64>>(15)?,
                    tap_misses: r.get::<_, Option<i64>>(16)?.unwrap_or(0),
                    aim_ahead_misses: r.get::<_, Option<i64>>(17)?.unwrap_or(0),
                    aim_behind_misses: r.get::<_, Option<i64>>(18)?.unwrap_or(0),
                    undershoot_misses: r.get::<_, Option<i64>>(19)?.unwrap_or(0),
                    overshoot_misses: r.get::<_, Option<i64>>(20)?.unwrap_or(0),
                    overstream_misses: r.get::<_, Option<i64>>(21)?.unwrap_or(0),
                    understream_misses: r.get::<_, Option<i64>>(22)?.unwrap_or(0),
                    nerve_ur_ratio: r.get::<_, Option<f64>>(23)?,
                })
            })
            .map_err(|e| format!("Overview scores read failed: {e}"))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| format!("Overview row decode failed: {e}"))?);
        }
        out
    };

    let mut md5_cols: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'")
            .map_err(|e| format!("Collections query failed: {e}"))?;
        let iter = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("Collections read failed: {e}"))?;
        for pair in iter.flatten() {
            md5_cols.entry(pair.0).or_default().push(pair.1);
        }
    }

    let mut r_urs = Vec::new();
    let mut r_ur_j = Vec::new();
    let mut r_ur_s = Vec::new();
    let mut r_ur_b = Vec::new();
    let mut r_offs = Vec::new();
    let mut r_nerves = Vec::new();
    let mut r_accs = Vec::new();
    let mut r_srs = Vec::new();
    let mut r_misses = Vec::new();
    let mut r_s_ranks = Vec::new();
    let mut range_scores_count: usize = 0;

    let mut has_err_rows = false;
    let mut err_aim_misses: i64 = 0;
    let mut err_tap_misses: i64 = 0;
    let mut err_aim_ahead: i64 = 0;
    let mut err_aim_behind: i64 = 0;
    let mut err_undershoot: i64 = 0;
    let mut err_overshoot: i64 = 0;
    let mut err_overstream: i64 = 0;
    let mut err_understream: i64 = 0;
    let mut err_slider_breaks: i64 = 0;

    let mut col_recent: HashMap<&str, Vec<&OverviewRow>> = HashMap::new();
    let mut col_base: HashMap<&str, Vec<&OverviewRow>> = HashMap::new();
    let mut col_last_dt: HashMap<&str, DateTime<FixedOffset>> = HashMap::new();
    let mut col_all_cnt: HashMap<&str, usize> = HashMap::new();
    let mut col_first_seen: HashMap<&str, usize> = HashMap::new();
    let mut seen_seq: usize = 0;

    for r in &rows {
        let d_str = r.date_utc.as_str();
        let dt_opt = parse_iso_dt(d_str);
        if let Some(c_list) = md5_cols.get(&r.md5) {
            for c in c_list {
                if c.starts_with("*low-star") || c.starts_with("*other/") {
                    continue;
                }
                let cs = c.as_str();
                if !col_first_seen.contains_key(cs) {
                    col_first_seen.insert(cs, seen_seq);
                    seen_seq += 1;
                }
                *col_all_cnt.entry(cs).or_insert(0) += 1;
                if let Some(dt) = dt_opt {
                    col_last_dt
                        .entry(cs)
                        .and_modify(|prev| {
                            if dt > *prev {
                                *prev = dt;
                            }
                        })
                        .or_insert(dt);
                }
                if d_str >= form_start_iso.as_str() && d_str <= form_end_iso.as_str() {
                    col_recent.entry(cs).or_default().push(r);
                }
                if d_str >= base_start_iso.as_str() && d_str < base_end_iso.as_str() {
                    col_base.entry(cs).or_default().push(r);
                }
            }
        }

        if d_str >= start_iso.as_str() && d_str <= end_iso.as_str() {
            range_scores_count += 1;
            r_accs.push(r.acc);
            if r.sr > 0.0 {
                r_srs.push(r.sr);
            }
            r_misses.push(r.nmiss as f64);
            r_s_ranks.push(if r.rank_int >= 4 { 1.0 } else { 0.0 });
            if let Some(u) = r.ur.filter(|&v| (25.0..=300.0).contains(&v)) {
                r_urs.push(u);
            }
            if let Some(u) = r.ur_jumps.filter(|&v| (25.0..=300.0).contains(&v)) {
                r_ur_j.push(u);
            }
            if let Some(u) = r.ur_streams.filter(|&v| (25.0..=300.0).contains(&v)) {
                r_ur_s.push(u);
            }
            if let Some(u) = r.ur_bursts.filter(|&v| (25.0..=300.0).contains(&v)) {
                r_ur_b.push(u);
            }
            if let Some(off) = r.mean_offset_ms.filter(|&v| v.abs() <= 60.0) {
                r_offs.push(off);
            }
            if let Some(nv) = r.nerve_ur_ratio.filter(|&v| (0.4..=2.5).contains(&v)) {
                r_nerves.push(nv);
            }
            if let Some(am) = r.aim_misses {
                has_err_rows = true;
                err_aim_misses += am;
                err_tap_misses += r.tap_misses;
                err_aim_ahead += r.aim_ahead_misses;
                err_aim_behind += r.aim_behind_misses;
                err_undershoot += r.undershoot_misses;
                err_overshoot += r.overshoot_misses;
                err_overstream += r.overstream_misses;
                err_understream += r.understream_misses;
                err_slider_breaks += r.slider_breaks;
            }
        }
    }

    let latest_overall = col_last_dt.values().copied().max().unwrap_or(ref_dt);

    // Match Python's col_all_cnt.most_common() order (desc count, then first-seen tie-break)
    let mut cols_ordered: Vec<(&str, usize)> = col_all_cnt.into_iter().collect();
    cols_ordered.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| col_first_seen[a.0].cmp(&col_first_seen[b.0]))
    });

    struct FormItem {
        recent_plays: usize,
        total_plays: usize,
        days_idle: i64,
        val: Value,
    }

    let mut form_items: Vec<FormItem> = Vec::new();
    let mut neglected: Vec<FormItem> = Vec::new();
    let min_recent_for_status = if span_days <= 10 { 2 } else { 3 };

    for (c, total_c) in cols_ordered {
        if total_c < 15 {
            continue;
        }
        let rec = agg_form_bucket(col_recent.get(c).map(Vec::as_slice).unwrap_or(&[]));
        let bas = agg_form_bucket(col_base.get(c).map(Vec::as_slice).unwrap_or(&[]));
        let last_dt = col_last_dt.get(c).copied().unwrap_or(latest_overall);
        let diff_secs = dt_ts_f64(&latest_overall) - dt_ts_f64(&last_dt);
        let days_idle = ((diff_secs / 86_400.0).floor() as i64).max(0);

        let acc_delta = match (rec.acc, bas.acc) {
            (Some(r), Some(b)) => Some(round2(r - b)),
            _ => None,
        };
        let ur_delta = match (rec.ur, bas.ur) {
            (Some(r), Some(b)) => Some(round1(r - b)),
            _ => None,
        };
        let sr_delta = match (rec.sr, bas.sr) {
            (Some(r), Some(b)) => Some(round2(r - b)),
            _ => None,
        };
        let misses_delta = match (rec.misses, bas.misses) {
            (Some(r), Some(b)) => Some(round1(r - b)),
            _ => None,
        };

        let status = if days_idle >= 14 && rec.plays == 0 {
            "rusty"
        } else if rec.plays < min_recent_for_status {
            "low_data"
        } else {
            let mut score_dir = 0.0;
            if let Some(d) = acc_delta {
                score_dir += d * 1.3;
            }
            if let Some(d) = misses_delta {
                score_dir += (-d) * 0.25;
            }
            if let Some(d) = sr_delta {
                score_dir += d * 1.0;
            }
            if let Some(d) = ur_delta {
                score_dir += (-d) * 0.05;
            }
            if score_dir >= 0.65 {
                "hot"
            } else if score_dir <= -0.65 {
                "cold"
            } else {
                "stable"
            }
        };

        let val = json!({
            "collection": c,
            "family": family_of(c),
            "total_plays": total_c,
            "days_idle": days_idle,
            "status": status,
            "recent": rec.to_json(),
            "baseline": bas.to_json(),
            "acc_delta": acc_delta,
            "ur_delta": ur_delta,
            "sr_delta": sr_delta,
            "misses_delta": misses_delta,
        });

        if days_idle >= 12 && total_c >= 25 {
            neglected.push(FormItem {
                recent_plays: rec.plays,
                total_plays: total_c,
                days_idle,
                val: val.clone(),
            });
        }
        form_items.push(FormItem {
            recent_plays: rec.plays,
            total_plays: total_c,
            days_idle,
            val,
        });
    }

    form_items.sort_by(|a, b| {
        b.recent_plays
            .cmp(&a.recent_plays)
            .then_with(|| b.total_plays.cmp(&a.total_plays))
    });
    neglected.sort_by(|a, b| b.days_idle.cmp(&a.days_idle));

    // Session fatigue curve within selected window
    let mut valid_sids: HashSet<i64> = HashSet::new();
    {
        let mut stmt = conn
            .prepare("SELECT session_id FROM sessions WHERE plays_count >= 4")
            .map_err(|e| format!("Valid sessions query failed: {e}"))?;
        let iter = stmt
            .query_map([], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("Valid sessions read failed: {e}"))?;
        for sid in iter.flatten() {
            valid_sids.insert(sid);
        }
    }

    let buckets_def: Vec<(String, i64, i64)> = vec![
        (tr.t("be.analytics.bucket_0", &[]), 0, 10),
        (tr.t("be.analytics.bucket_1", &[]), 10, 25),
        (tr.t("be.analytics.bucket_2", &[]), 25, 45),
        (tr.t("be.analytics.bucket_3", &[]), 45, 70),
        (tr.t("be.analytics.bucket_4", &[]), 70, 9999),
    ];

    let win_sr_rows: Vec<&OverviewRow> = rows
        .iter()
        .filter(|r| {
            r.session_id.is_some_and(|sid| valid_sids.contains(&sid))
                && r.date_utc.as_str() >= start_iso.as_str()
                && r.date_utc.as_str() <= end_iso.as_str()
                && r.sr >= 2.0
        })
        .collect();
    let all_sr_rows: Vec<&OverviewRow>;
    let fit_src: &[&OverviewRow] = if win_sr_rows.len() >= 50 {
        &win_sr_rows
    } else {
        all_sr_rows = rows
            .iter()
            .filter(|r| r.session_id.is_some_and(|sid| valid_sids.contains(&sid)) && r.sr >= 2.0)
            .collect();
        &all_sr_rows
    };

    let acc_pts: Vec<(f64, f64)> = fit_src.iter().map(|r| (r.sr, r.acc)).collect();
    let miss_pts: Vec<(f64, f64)> = fit_src
        .iter()
        .map(|r| (r.sr, (r.nmiss as f64).min(40.0)))
        .collect();

    let (acc_slope, acc_int) = fit_sr_linear(&acc_pts, -0.65, 100.8, -3.5, -0.25);
    let (miss_slope, miss_int) = fit_sr_linear(&miss_pts, 4.5, -20.0, 0.5, 12.0);

    #[derive(Default)]
    struct BucketAcc {
        acc: Vec<f64>,
        ur: Vec<f64>,
        sr: Vec<f64>,
        s: Vec<f64>,
        miss: Vec<f64>,
        acc_res: Vec<f64>,
        miss_res: Vec<f64>,
        sids: HashSet<i64>,
    }

    let mut b_data: Vec<BucketAcc> = (0..buckets_def.len()).map(|_| BucketAcc::default()).collect();
    let mut used_sessions: HashSet<i64> = HashSet::new();
    let mut cum_play_min: HashMap<i64, f64> = HashMap::new();

    for r in &rows {
        let Some(sid_i) = r.session_id.filter(|sid| valid_sids.contains(sid)) else {
            continue;
        };
        let entry = cum_play_min.entry(sid_i).or_insert(0.0);
        let mins = *entry;
        *entry += effective_score_play_sec(Some(r.length_ms), Some(&r.mods)) / 60.0;

        if !(r.date_utc.as_str() >= start_iso.as_str() && r.date_utc.as_str() <= end_iso.as_str()) {
            continue;
        }
        used_sessions.insert(sid_i);
        let sr_v = r.sr;
        let acc_v = r.acc;
        let miss_v = r.nmiss as f64;
        for (bi, (_, lo, hi)) in buckets_def.iter().enumerate() {
            if mins >= (*lo as f64) && mins < (*hi as f64) {
                let bd = &mut b_data[bi];
                bd.sids.insert(sid_i);
                bd.acc.push(acc_v);
                bd.sr.push(sr_v);
                bd.s.push(if r.rank_int >= 4 { 1.0 } else { 0.0 });
                bd.miss.push(miss_v);
                if sr_v >= 2.0 {
                    bd.acc_res.push(acc_v - (acc_slope * sr_v + acc_int));
                    bd.miss_res
                        .push((miss_slope * sr_v + miss_int) - miss_v.min(40.0));
                }
                if let Some(u) = r.ur.filter(|&v| (25.0..=300.0).contains(&v)) {
                    bd.ur.push(u);
                }
                break;
            }
        }
    }

    let mut fatigue_curve: Vec<FatigueBucket> = Vec::with_capacity(buckets_def.len());
    for (bi, (lbl, lo, hi)) in buckets_def.into_iter().enumerate() {
        let d = &b_data[bi];
        let n = d.acc.len();
        fatigue_curve.push(FatigueBucket {
            bucket: lbl,
            lo_min: lo,
            hi_min: if hi < 9000 { Some(hi) } else { None },
            plays: n,
            sessions: d.sids.len(),
            avg_acc: safe_avg(&d.acc),
            avg_ur: safe_avg(&d.ur),
            avg_sr: safe_avg(&d.sr),
            avg_misses: safe_avg(&d.miss),
            acc_vs_sr: safe_avg(&d.acc_res),
            misses_vs_sr: safe_avg(&d.miss_res),
            s_rate: if n > 0 {
                Some(round1(100.0 * d.s.iter().sum::<f64>() / (n as f64)))
            } else {
                None
            },
        });
    }

    let peak_window = derive_peak_window_from_curve(&fatigue_curve, used_sessions.len(), tr);

    let errors_val = if has_err_rows {
        json!({
            "aim_misses": err_aim_misses,
            "tap_misses": err_tap_misses,
            "aim_ahead": err_aim_ahead,
            "aim_behind": err_aim_behind,
            "undershoot": err_undershoot,
            "overshoot": err_overshoot,
            "overstream": err_overstream,
            "understream": err_understream,
            "slider_breaks": err_slider_breaks,
        })
    } else {
        json!({})
    };

    let period_s_rate = if !r_s_ranks.is_empty() {
        Some(round1(
            100.0 * r_s_ranks.iter().sum::<f64>() / (r_s_ranks.len() as f64),
        ))
    } else {
        None
    };

    Ok(json!({
        "reference_date": format_python_isoformat(latest_overall),
        "window": {
            "start": start_iso.get(..10).unwrap_or(&start_iso),
            "end": end_iso.get(..10).unwrap_or(&end_iso),
            "span_days": span_days,
            "form_label": form_label,
        },
        "range_days": range_days,
        "range_scores": range_scores_count,
        "profile": profile,
        "totals": totals,
        "period_summary": {
            "avg_acc": safe_avg(&r_accs),
            "avg_sr": safe_avg(&r_srs),
            "avg_misses": safe_avg(&r_misses),
            "s_rate": period_s_rate,
            "sessions_in_window": used_sessions.len(),
        },
        "replay_summary": {
            "avg_ur": safe_avg(&r_urs),
            "avg_ur_jumps": safe_avg(&r_ur_j),
            "avg_ur_streams": safe_avg(&r_ur_s),
            "avg_ur_bursts": safe_avg(&r_ur_b),
            "avg_offset_ms": safe_avg(&r_offs),
            "avg_nerve_ratio": safe_avg(&r_nerves),
            "errors": errors_val,
        },
        "form": form_items.into_iter().map(|x| x.val).collect::<Vec<_>>(),
        "neglected": neglected.into_iter().take(6).map(|x| x.val).collect::<Vec<_>>(),
        "fatigue_curve": fatigue_curve.iter().map(FatigueBucket::to_json).collect::<Vec<_>>(),
        "peak_window": peak_window,
    }))
}

#[derive(Debug, Clone)]
struct TrendRow {
    date_utc: String,
    md5: String,
    acc: f64,
    rank_int: i64,
    nmiss: i64,
    sr: f64,
    ur: Option<f64>,
    mean_offset_ms: Option<f64>,
    aim_misses: Option<i64>,
    tap_misses: i64,
    nerve_ur_ratio: Option<f64>,
}

#[derive(Debug, Clone, Default)]
struct SliceStats {
    acc: Option<f64>,
    sr: Option<f64>,
    misses: Option<f64>,
    s_rate: Option<f64>,
    ur: Option<f64>,
}

fn slice_stats(rows: &[&TrendRow]) -> SliceStats {
    if rows.is_empty() {
        return SliceStats::default();
    }
    let n_s = rows.len() as f64;
    let urs_s: Vec<f64> = rows
        .iter()
        .filter_map(|x| x.ur.filter(|&u| (25.0..=300.0).contains(&u)))
        .collect();
    let srs_s: Vec<f64> = rows
        .iter()
        .filter(|x| x.sr > 0.0)
        .map(|x| x.sr)
        .collect();
    let s_cnt = rows.iter().filter(|x| x.rank_int >= 4).count() as f64;

    SliceStats {
        acc: Some(round2(py_sum_f64(rows.iter().map(|x| x.acc)) / n_s)),
        sr: if !srs_s.is_empty() {
            Some(round2(py_sum_f64(srs_s.iter().copied()) / (srs_s.len() as f64)))
        } else {
            None
        },
        misses: Some(round2(
            py_sum_f64(rows.iter().map(|x| x.nmiss as f64)) / n_s,
        )),
        s_rate: Some(round1(100.0 * s_cnt / n_s)),
        ur: if !urs_s.is_empty() {
            Some(round1(py_sum_f64(urs_s.iter().copied()) / (urs_s.len() as f64)))
        } else {
            None
        },
    }
}

/// Time-series trends (`day` / `week` / `month`) + focus drift across families.
pub fn get_trends(
    conn: &Connection,
    range_days: i64,
    group_by: &str,
    collection: Option<&str>,
    date_from: Option<&str>,
    date_to: Option<&str>,
) -> Result<Value, String> {
    let (_, start_iso, end_iso, span_days) =
        resolve_date_window(conn, range_days, date_from, date_to);

    let mut md5_cols: HashMap<String, Vec<String>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'")
            .map_err(|e| format!("Trends collections query failed: {e}"))?;
        let iter = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| format!("Trends collections read failed: {e}"))?;
        for pair in iter.flatten() {
            md5_cols.entry(pair.0).or_default().push(pair.1);
        }
    }

    let rows: Vec<TrendRow> = {
        let mut stmt = conn
            .prepare(
                "SELECT s.date_utc, s.md5, s.acc, s.rank_int, s.nmiss,
                        COALESCE(b.star_rating, 0.0) AS sr,
                        ra.ur, ra.mean_offset_ms, ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
                 FROM scores s
                 LEFT JOIN beatmaps b ON b.md5 = s.md5
                 LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                 WHERE s.source = 'local' AND s.date_utc >= ? AND s.date_utc <= ?
                 ORDER BY s.date_utc ASC",
            )
            .map_err(|e| format!("Trends scores query failed: {e}"))?;
        let iter = stmt
            .query_map([&start_iso, &end_iso], |r| {
                Ok(TrendRow {
                    date_utc: r.get::<_, String>(0)?,
                    md5: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    acc: r.get::<_, Option<f64>>(2)?.unwrap_or(0.0),
                    rank_int: r.get::<_, Option<i64>>(3)?.unwrap_or(0),
                    nmiss: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    sr: r.get::<_, Option<f64>>(5)?.unwrap_or(0.0),
                    ur: r.get::<_, Option<f64>>(6)?,
                    mean_offset_ms: r.get::<_, Option<f64>>(7)?,
                    aim_misses: r.get::<_, Option<i64>>(8)?,
                    tap_misses: r.get::<_, Option<i64>>(9)?.unwrap_or(0),
                    nerve_ur_ratio: r.get::<_, Option<f64>>(10)?,
                })
            })
            .map_err(|e| format!("Trends scores read failed: {e}"))?;
        let mut out = Vec::new();
        for item in iter {
            out.push(item.map_err(|e| format!("Trend row decode failed: {e}"))?);
        }
        out
    };

    let bucket_key = |dt: DateTime<FixedOffset>| -> String {
        match group_by {
            "day" => dt.format("%Y-%m-%d").to_string(),
            "month" => dt.format("%Y-%m").to_string(),
            _ => {
                let iso = dt.iso_week();
                format!("{}-W{:02}", iso.year(), iso.week())
            }
        }
    };

    #[derive(Default)]
    struct SeriesAcc {
        plays: usize,
        sr: Vec<f64>,
        acc: Vec<f64>,
        ur: Vec<f64>,
        off: Vec<f64>,
        miss: Vec<f64>,
        s: usize,
        aim_m: i64,
        tap_m: i64,
        nerve: Vec<f64>,
    }

    let mut series_acc: BTreeMap<String, SeriesAcc> = BTreeMap::new();
    let mut drift_buckets: BTreeMap<String, HashMap<&'static str, usize>> = BTreeMap::new();
    let mut filtered_rows: Vec<&TrendRow> = Vec::new();
    let mut col_rows_map: HashMap<&str, Vec<&TrendRow>> = HashMap::new();
    let mut col_order: Vec<&str> = Vec::new();

    let col_filter = collection.filter(|s| !s.is_empty());

    for r in &rows {
        let Some(dt) = parse_iso_dt(&r.date_utc) else {
            continue;
        };
        let bk = bucket_key(dt);
        let c_list = md5_cols.get(&r.md5).map(Vec::as_slice).unwrap_or(&[]);

        let mut fams: HashSet<&'static str> = HashSet::new();
        for c in c_list {
            if !c.starts_with("*low-star") && !c.starts_with("*other/") {
                fams.insert(family_of(c));
                let cs = c.as_str();
                if !col_rows_map.contains_key(cs) {
                    col_order.push(cs);
                }
                col_rows_map.entry(cs).or_default().push(r);
            }
        }
        if fams.is_empty() {
            fams.insert("other");
        }
        let db = drift_buckets.entry(bk.clone()).or_default();
        for f in fams {
            *db.entry(f).or_insert(0) += 1;
        }

        if let Some(target_col) = col_filter {
            if !c_list.iter().any(|c| c == target_col) {
                continue;
            }
        }

        filtered_rows.push(r);
        let st = series_acc.entry(bk).or_default();
        st.plays += 1;
        st.sr.push(r.sr);
        st.acc.push(r.acc);
        st.miss.push(r.nmiss as f64);
        if r.rank_int >= 4 {
            st.s += 1;
        }
        if let Some(u) = r.ur.filter(|&v| (25.0..=300.0).contains(&v)) {
            st.ur.push(u);
        }
        if let Some(off) = r.mean_offset_ms.filter(|&v| v.abs() <= 60.0) {
            st.off.push(off);
        }
        if let Some(am) = r.aim_misses {
            st.aim_m += am;
            st.tap_m += r.tap_misses;
        }
        if let Some(nv) = r.nerve_ur_ratio.filter(|&v| (0.4..=2.5).contains(&v)) {
            st.nerve.push(nv);
        }
    }

    let mut timeline = Vec::with_capacity(series_acc.len());
    for (bk, st) in series_acc {
        let tot_m = st.aim_m + st.tap_m;
        timeline.push(json!({
            "period": bk,
            "plays": st.plays,
            "avg_sr": safe_avg(&st.sr),
            "avg_acc": safe_avg(&st.acc),
            "avg_misses": safe_avg(&st.miss),
            "avg_ur": safe_avg(&st.ur),
            "avg_offset_ms": safe_avg(&st.off),
            "s_rate": if st.plays > 0 { round1(100.0 * (st.s as f64) / (st.plays as f64)) } else { 0.0 },
            "aim_miss_pct": if tot_m > 0 { Some(round1(100.0 * (st.aim_m as f64) / (tot_m as f64))) } else { None },
            "avg_nerve": safe_avg(&st.nerve),
        }));
    }

    let n_f = filtered_rows.len();
    let (early_st, late_st) = if n_f >= 6 {
        let cut = (py_round((n_f as f64) * 0.35, 0) as usize).max(3);
        (
            slice_stats(&filtered_rows[..cut]),
            slice_stats(&filtered_rows[n_f - cut..]),
        )
    } else {
        let st = slice_stats(&filtered_rows);
        (st.clone(), st)
    };

    let pair_val = |b: Option<f64>, a: Option<f64>, dec: u32| -> Value {
        let delta = match (a, b) {
            (Some(av), Some(bv)) if n_f >= 6 => Some(py_round(av - bv, dec)),
            _ => None,
        };
        json!({
            "before": b,
            "after": a,
            "delta": delta,
        })
    };

    let summary_deltas = json!({
        "plays": n_f,
        "acc": pair_val(early_st.acc, late_st.acc, 2),
        "sr": pair_val(early_st.sr, late_st.sr, 2),
        "misses": pair_val(early_st.misses, late_st.misses, 1),
        "s_rate": pair_val(early_st.s_rate, late_st.s_rate, 1),
        "ur": pair_val(early_st.ur, late_st.ur, 1),
    });

    struct SkillProgressItem {
        sort_key: f64,
        val: Value,
    }

    let mut skillset_progress: Vec<SkillProgressItem> = Vec::new();
    for c_name in col_order {
        let c_rows = &col_rows_map[c_name];
        if c_rows.len() < 6 {
            continue;
        }
        let c_cut = (c_rows.len() / 2).max(3);
        let st_b = slice_stats(&c_rows[..c_cut]);
        let st_a = slice_stats(&c_rows[c_rows.len() - c_cut..]);
        let (Some(acc_b), Some(acc_a)) = (st_b.acc, st_a.acc) else {
            continue;
        };
        let acc_delta = round2(acc_a - acc_b);
        let sr_delta = match (st_a.sr, st_b.sr) {
            (Some(sa), Some(sb)) if sa != 0.0 && sb != 0.0 => Some(round2(sa - sb)),
            _ => None,
        };
        let misses_delta = match (st_a.misses, st_b.misses) {
            (Some(ma), Some(mb)) => Some(round1(ma - mb)),
            _ => None,
        };
        let sort_key = acc_delta.abs() + sr_delta.unwrap_or(0.0).abs() * 1.5;

        skillset_progress.push(SkillProgressItem {
            sort_key,
            val: json!({
                "collection": c_name,
                "family": family_of(c_name),
                "plays": c_rows.len(),
                "acc_before": acc_b,
                "acc_after": acc_a,
                "acc_delta": acc_delta,
                "sr_before": st_b.sr,
                "sr_after": st_a.sr,
                "sr_delta": sr_delta,
                "misses_before": st_b.misses,
                "misses_after": st_a.misses,
                "misses_delta": misses_delta,
            }),
        });
    }
    skillset_progress.sort_by(|a, b| b.sort_key.total_cmp(&a.sort_key));

    let fams_order: [&str; 7] = [
        "jumps",
        "streams",
        "marathon",
        "tech",
        "alt",
        "reading/cs",
        "other",
    ];
    let mut focus_drift: Vec<Value> = Vec::with_capacity(drift_buckets.len());
    let mut fam_totals: HashMap<&str, usize> = HashMap::new();

    for (bk, cnts) in drift_buckets {
        let sum_cnts: usize = cnts.values().sum();
        let tot = sum_cnts.max(1);
        let mut entry = Map::new();
        entry.insert("period".to_string(), json!(bk));
        entry.insert("total".to_string(), json!(tot));
        for &f in &fams_order {
            let c = cnts.get(f).copied().unwrap_or(0);
            entry.insert(f.to_string(), json!(round1(100.0 * (c as f64) / (tot as f64))));
            *fam_totals.entry(f).or_insert(0) += c;
        }
        focus_drift.push(Value::Object(entry));
    }

    let tot_fam_all = fam_totals.values().sum::<usize>().max(1);
    let mut focus_totals = Vec::new();
    for &f in &fams_order {
        let c = fam_totals.get(f).copied().unwrap_or(0);
        if c > 0 {
            focus_totals.push(json!({
                "family": f,
                "plays": c,
                "pct": round1(100.0 * (c as f64) / (tot_fam_all as f64)),
            }));
        }
    }

    let mut collections = Vec::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT bc.collection_name AS name, COUNT(DISTINCT s.score_id) AS plays
                 FROM beatmap_collections bc
                 JOIN scores s ON s.md5 = bc.md5 AND s.source = 'local'
                 WHERE bc.collection_name LIKE '*%'
                 GROUP BY bc.collection_name
                 ORDER BY plays DESC",
            )
            .map_err(|e| format!("Trends collections summary failed: {e}"))?;
        let iter = stmt
            .query_map([], |r| {
                Ok(json!({
                    "name": r.get::<_, String>(0)?,
                    "plays": r.get::<_, i64>(1)?,
                }))
            })
            .map_err(|e| format!("Trends collections summary read failed: {e}"))?;
        for item in iter.flatten() {
            collections.push(item);
        }
    }

    Ok(json!({
        "range_days": range_days,
        "window": {
            "start": start_iso.get(..10).unwrap_or(&start_iso),
            "end": end_iso.get(..10).unwrap_or(&end_iso),
            "span_days": span_days,
        },
        "group_by": group_by,
        "collection": col_filter,
        "summary_deltas": summary_deltas,
        "skillset_progress": skillset_progress.into_iter().take(10).map(|x| x.val).collect::<Vec<_>>(),
        "focus_totals": focus_totals,
        "timeline": timeline,
        "focus_drift": focus_drift,
        "collections": collections,
    }))
}

pub fn get_sessions_list(
    conn: &Connection,
    limit: i64,
    range_days: i64,
    date_from: Option<&str>,
    date_to: Option<&str>,
) -> Result<Vec<Value>, String> {
    let has_filter = date_from.map(str::trim).is_some_and(|s| !s.is_empty())
        || date_to.map(str::trim).is_some_and(|s| !s.is_empty())
        || range_days > 0;

    let mut out = Vec::new();
    if has_filter {
        let (_, start_iso, end_iso, _) =
            resolve_date_window(conn, range_days, date_from, date_to);
        let mut stmt = conn
            .prepare(
                "SELECT * FROM sessions
                 WHERE started_at >= ? AND started_at <= ?
                 ORDER BY started_at DESC
                 LIMIT ?",
            )
            .map_err(|e| format!("Sessions query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        let iter = stmt
            .query_map(rusqlite::params![start_iso, end_iso, limit], |r| {
                row_to_json_map(r, &col_names)
            })
            .map_err(|e| format!("Sessions read failed: {e}"))?;
        for item in iter {
            out.push(Value::Object(
                item.map_err(|e| format!("Session row decode failed: {e}"))?,
            ));
        }
    } else {
        let mut stmt = conn
            .prepare("SELECT * FROM sessions ORDER BY started_at DESC LIMIT ?")
            .map_err(|e| format!("Sessions query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        let iter = stmt
            .query_map([limit], |r| row_to_json_map(r, &col_names))
            .map_err(|e| format!("Sessions read failed: {e}"))?;
        for item in iter {
            out.push(Value::Object(
                item.map_err(|e| format!("Session row decode failed: {e}"))?,
            ));
        }
    }

    Ok(out)
}

pub fn get_session_detail(conn: &Connection, session_id: i64) -> Result<Option<Value>, String> {
    let sess_map = {
        let mut stmt = conn
            .prepare("SELECT * FROM sessions WHERE session_id = ?")
            .map_err(|e| format!("Session detail query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        stmt.query_row([session_id], |r| row_to_json_map(r, &col_names))
            .optional()
            .map_err(|e| format!("Session detail read failed: {e}"))?
    };

    let Some(sess_map) = sess_map else {
        return Ok(None);
    };

    let start_dt = sess_map
        .get("started_at")
        .and_then(Value::as_str)
        .and_then(parse_iso_dt);

    let mut plays_raw: Vec<Map<String, Value>> = Vec::new();
    let mut md5_set: HashSet<String> = HashSet::new();
    {
        let mut stmt = conn
            .prepare(
                "SELECT s.score_id, s.date_utc, s.md5, s.mods, s.mods_raw, s.acc, s.pp, s.grade, s.max_combo,
                        s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
                        b.artist, b.title, b.diff_name, b.star_rating, b.bpm,
                        b.ar, b.cs, b.od, b.hp, b.length_ms,
                        ra.ur, ra.mean_offset_ms, ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
                 FROM scores s
                 LEFT JOIN beatmaps b ON b.md5 = s.md5
                 LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                 WHERE s.session_id = ?
                 ORDER BY s.date_utc ASC",
            )
            .map_err(|e| format!("Session plays query failed: {e}"))?;
        let col_names: Vec<String> = stmt
            .column_names()
            .into_iter()
            .map(ToString::to_string)
            .collect();
        let iter = stmt
            .query_map([session_id], |r| row_to_json_map(r, &col_names))
            .map_err(|e| format!("Session plays read failed: {e}"))?;
        for item in iter {
            let map = item.map_err(|e| format!("Session play decode failed: {e}"))?;
            if let Some(m) = map.get("md5").and_then(Value::as_str) {
                md5_set.insert(m.to_string());
            }
            plays_raw.push(map);
        }
    }

    let mut col_map: HashMap<String, Vec<String>> = HashMap::new();
    if !md5_set.is_empty() {
        let md5s: Vec<String> = md5_set.into_iter().collect();
        let placeholders = vec!["?"; md5s.len()].join(",");
        let sql = format!(
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({placeholders}) ORDER BY tag_rank ASC, collection_name ASC"
        );
        let mut cstmt = conn
            .prepare(&sql)
            .map_err(|e| format!("Session collections query failed: {e}"))?;
        let params: Vec<SqlValue> = md5s.into_iter().map(SqlValue::Text).collect();
        let iter = cstmt
            .query_map(params_from_iter(params.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("Session collections read failed: {e}"))?;
        for pair in iter.flatten() {
            col_map.entry(pair.0).or_default().push(pair.1);
        }
    }

    let mut plays = Vec::with_capacity(plays_raw.len());
    let mut cum_min = 0.0;
    for mut d in plays_raw {
        let length_ms = d.get("length_ms").and_then(Value::as_f64);
        let mods = d.get("mods").and_then(Value::as_str);
        let play_m = effective_score_play_sec(length_ms, mods) / 60.0;
        cum_min += play_m;
        d.insert("minute_offset".to_string(), json!(round1(cum_min)));

        let wall_min = match (
            start_dt,
            d.get("date_utc")
                .and_then(Value::as_str)
                .and_then(parse_iso_dt),
        ) {
            (Some(s_dt), Some(p_dt)) => round1((dt_ts_f64(&p_dt) - dt_ts_f64(&s_dt)) / 60.0),
            _ => 0.0,
        };
        d.insert("wall_minute_offset".to_string(), json!(wall_min));

        let cols = d
            .get("md5")
            .and_then(Value::as_str)
            .and_then(|m| col_map.get(m))
            .cloned()
            .unwrap_or_default();
        d.insert("collections".to_string(), json!(cols));
        plays.push(Value::Object(d));
    }

    Ok(Some(json!({
        "session": Value::Object(sess_map),
        "plays": plays,
    })))
}

#[derive(Debug, Clone)]
pub struct ScoresListQuery {
    pub collection: Option<String>,
    pub search: Option<String>,
    pub sort: String,
    pub limit: i64,
    pub only_analyzed: bool,
    pub range_days: i64,
    pub date_from: Option<String>,
    pub date_to: Option<String>,
}

impl Default for ScoresListQuery {
    fn default() -> Self {
        Self {
            collection: None,
            search: None,
            sort: "date".to_string(),
            limit: 80,
            only_analyzed: false,
            range_days: 0,
            date_from: None,
            date_to: None,
        }
    }
}

pub fn get_scores_list(conn: &Connection, q: &ScoresListQuery) -> Result<Vec<Value>, String> {
    let mut where_parts: Vec<&str> = vec!["s.source = 'local'"];
    let mut params: Vec<SqlValue> = Vec::new();

    let has_date_filter = q
        .date_from
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
        || q.date_to
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        || q.range_days > 0;

    if has_date_filter {
        let (_, start_iso, end_iso, _) = resolve_date_window(
            conn,
            q.range_days,
            q.date_from.as_deref(),
            q.date_to.as_deref(),
        );
        where_parts.push("s.date_utc >= ? AND s.date_utc <= ?");
        params.push(SqlValue::Text(start_iso));
        params.push(SqlValue::Text(end_iso));
    }

    if let Some(col) = q.collection.as_deref().filter(|s| !s.is_empty()) {
        where_parts.push(
            "EXISTS (SELECT 1 FROM beatmap_collections bc WHERE bc.md5 = s.md5 AND bc.collection_name = ?)",
        );
        params.push(SqlValue::Text(col.to_string()));
    }

    if let Some(search) = q.search.as_deref().filter(|s| !s.is_empty()) {
        let like = format!("%{}%", search.trim());
        where_parts.push("(b.title LIKE ? OR b.artist LIKE ? OR b.diff_name LIKE ?)");
        params.push(SqlValue::Text(like.clone()));
        params.push(SqlValue::Text(like.clone()));
        params.push(SqlValue::Text(like));
    }

    if q.only_analyzed {
        where_parts.push("ra.score_id IS NOT NULL");
    }

    let order_sql = match q.sort.as_str() {
        "date" => "s.date_utc DESC",
        "sr" => "COALESCE(b.star_rating, 0) DESC",
        "acc" => "s.acc DESC",
        "ur_asc" => "CASE WHEN ra.ur IS NULL THEN 9999 ELSE ra.ur END ASC",
        "ur_desc" => "COALESCE(ra.ur, 0) DESC",
        "pp" => "COALESCE(s.pp, 0) DESC, s.date_utc DESC",
        "misses" => "s.nmiss DESC",
        _ => "s.date_utc DESC",
    };

    params.push(SqlValue::Integer(q.limit));

    let sql = format!(
        "SELECT s.score_id, s.date_utc, s.md5, s.mods, s.mods_raw, s.acc, s.pp, s.online_top_rank,
                s.grade, s.max_combo, s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
                b.artist, b.title, b.diff_name, b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms,
                ra.ur, ra.ur_jumps, ra.ur_streams, ra.mean_offset_ms,
                ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
         FROM scores s
         LEFT JOIN beatmaps b ON b.md5 = s.md5
         LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
         WHERE {}
         ORDER BY {}
         LIMIT ?",
        where_parts.join(" AND "),
        order_sql
    );

    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("Failed to prepare scores query: {e}"))?;
    let col_names: Vec<String> = stmt
        .column_names()
        .into_iter()
        .map(ToString::to_string)
        .collect();

    let rows_iter = stmt
        .query_map(params_from_iter(params.iter()), |r| {
            row_to_json_map(r, &col_names)
        })
        .map_err(|e| format!("Failed to execute scores query: {e}"))?;

    let mut raw_rows: Vec<Map<String, Value>> = Vec::new();
    let mut md5_set: HashSet<String> = HashSet::new();
    for item in rows_iter {
        let map = item.map_err(|e| format!("Failed to read score row: {e}"))?;
        if let Some(m) = map.get("md5").and_then(Value::as_str) {
            md5_set.insert(m.to_string());
        }
        raw_rows.push(map);
    }

    let mut col_map: HashMap<String, Vec<String>> = HashMap::new();
    if !md5_set.is_empty() {
        let md5s: Vec<String> = md5_set.into_iter().collect();
        let placeholders = vec!["?"; md5s.len()].join(",");
        let col_sql = format!(
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({placeholders}) ORDER BY tag_rank ASC, collection_name ASC"
        );
        let mut cstmt = conn
            .prepare(&col_sql)
            .map_err(|e| format!("Failed to prepare collections query: {e}"))?;
        let col_params: Vec<SqlValue> = md5s.into_iter().map(SqlValue::Text).collect();
        let col_rows = cstmt
            .query_map(params_from_iter(col_params.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| format!("Failed to execute collections query: {e}"))?;
        for pair in col_rows {
            let (md5, cname) = pair.map_err(|e| format!("Failed to read collection row: {e}"))?;
            col_map.entry(md5).or_default().push(cname);
        }
    }

    let mut out = Vec::with_capacity(raw_rows.len());
    for mut map in raw_rows {
        let cols = map
            .get("md5")
            .and_then(Value::as_str)
            .and_then(|m| col_map.get(m))
            .cloned()
            .unwrap_or_default();
        map.insert("collections".to_string(), json!(cols));
        out.push(Value::Object(map));
    }

    Ok(out)
}

pub fn get_score_replay_detail(
    conn: &Connection,
    score_id: &str,
) -> Result<Option<Value>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.*, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                    b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects
             FROM scores s
             LEFT JOIN beatmaps b ON b.md5 = s.md5
             WHERE s.score_id = ?",
        )
        .map_err(|e| format!("Failed to prepare replay detail query: {e}"))?;
    let col_names: Vec<String> = stmt
        .column_names()
        .into_iter()
        .map(ToString::to_string)
        .collect();

    let score_opt = stmt
        .query_row([score_id], |r| row_to_json_map(r, &col_names))
        .optional()
        .map_err(|e| format!("Failed to fetch score detail: {e}"))?;

    let Some(mut score) = score_opt else {
        return Ok(None);
    };

    let md5 = score
        .get("md5")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let mut cstmt = conn
        .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ? AND collection_name LIKE '*%' ORDER BY tag_rank ASC, collection_name ASC")
        .map_err(|e| format!("Failed to prepare score collections query: {e}"))?;
    let cols_iter = cstmt
        .query_map([&md5], |r| r.get::<_, String>(0))
        .map_err(|e| format!("Failed to query score collections: {e}"))?;
    let mut cols = Vec::new();
    for c in cols_iter {
        cols.push(c.map_err(|e| format!("Failed to read collection name: {e}"))?);
    }
    score.insert("collections".to_string(), json!(cols));

    let mut rstmt = conn
        .prepare("SELECT * FROM replay_analysis WHERE score_id = ?")
        .map_err(|e| format!("Failed to prepare replay_analysis query: {e}"))?;
    let ra_cols: Vec<String> = rstmt
        .column_names()
        .into_iter()
        .map(ToString::to_string)
        .collect();
    let ra_opt = rstmt
        .query_row([score_id], |r| row_to_json_map(r, &ra_cols))
        .optional()
        .map_err(|e| format!("Failed to query replay_analysis: {e}"))?;

    let analysis = match ra_opt {
        Some(mut ra_map) => {
            let hist_str = ra_map
                .remove("histogram_json")
                .and_then(|v| v.as_str().map(ToString::to_string))
                .unwrap_or_else(|| "[]".to_string());
            let hist_val: Value = serde_json::from_str(&hist_str).unwrap_or_else(|_| json!([]));
            ra_map.insert("histogram".to_string(), hist_val);

            let err_str = ra_map
                .remove("error_events_json")
                .and_then(|v| v.as_str().map(ToString::to_string))
                .unwrap_or_else(|| "[]".to_string());
            let err_val: Value = serde_json::from_str(&err_str).unwrap_or_else(|_| json!([]));
            ra_map.insert("error_events".to_string(), err_val);

            Value::Object(ra_map)
        }
        None => Value::Null,
    };

    Ok(Some(json!({
        "score": Value::Object(score),
        "analysis": analysis,
    })))
}
