use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, FixedOffset, NaiveDate, NaiveTime, Utc};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection, OptionalExtension, Row};
use serde_json::{json, Map, Number, Value};

use crate::sync::{format_python_isoformat, parse_iso_dt};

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
            "SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({placeholders})"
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
        .prepare("SELECT collection_name FROM beatmap_collections WHERE md5 = ? AND collection_name LIKE '*%'")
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
