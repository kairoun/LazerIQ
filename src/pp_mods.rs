use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use chrono::Utc;
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

pub const SUPPORTED_MODS: &[&str] = &["HD", "HR", "EZ", "DT", "FL"];

const GAMEPLAY_MODS: &[&str] = &[
    "HD", "HR", "EZ", "DT", "NC", "FL", "HT", "DC", "NF", "SO", "DA", "MR",
];
const NON_MANUAL_MODS: &[&str] = &[
    "AT", "CN", "RX", "AP", "AUTO", "CINEMA", "RELAX", "AUTOPILOT",
];
const DIFFICULTY_REDUCING_MODS: &[&str] = &["EZ", "HT", "DC"];

#[derive(Debug, Clone)]
pub enum ModsArg {
    None,
    Str(String),
    List(Vec<String>),
}

impl From<Option<&str>> for ModsArg {
    fn from(v: Option<&str>) -> Self {
        match v {
            Some(s) => Self::Str(s.to_string()),
            None => Self::None,
        }
    }
}

impl From<&str> for ModsArg {
    fn from(v: &str) -> Self {
        Self::Str(v.to_string())
    }
}

impl From<&String> for ModsArg {
    fn from(v: &String) -> Self {
        Self::Str(v.clone())
    }
}

impl From<String> for ModsArg {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}

impl From<&[&str]> for ModsArg {
    fn from(v: &[&str]) -> Self {
        Self::List(v.iter().map(|s| (*s).to_string()).collect())
    }
}

impl<const N: usize> From<&[&str; N]> for ModsArg {
    fn from(v: &[&str; N]) -> Self {
        Self::List(v.iter().map(|s| (*s).to_string()).collect())
    }
}

impl From<&[String]> for ModsArg {
    fn from(v: &[String]) -> Self {
        Self::List(v.to_vec())
    }
}

impl From<&Vec<String>> for ModsArg {
    fn from(v: &Vec<String>) -> Self {
        Self::List(v.clone())
    }
}

fn non_alpha_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[^A-Z]+").unwrap())
}

fn alias_mod(tok: &str) -> &str {
    match tok {
        "NC" => "DT",
        other => other,
    }
}

/// Exact IEEE-754 binary64 decimal rounding with ties-to-even, matching CPython's `round(val, digits)`.
pub fn py_round(val: f64, digits: u32) -> f64 {
    if !val.is_finite() || val == 0.0 {
        return val;
    }
    let neg = val.is_sign_negative();
    let bits = val.abs().to_bits();
    let exp_bits = ((bits >> 52) & 0x7ff) as i32;
    let frac_bits = bits & ((1u64 << 52) - 1);

    let (mant, exp2) = if exp_bits == 0 {
        (frac_bits as u128, 1 - 1023 - 52)
    } else {
        ((frac_bits | (1u64 << 52)) as u128, exp_bits - 1023 - 52)
    };

    let pow10 = 10u128.pow(digits.min(12));
    if exp2 >= 0 {
        let scale = 10_f64.powi(digits as i32);
        return (val * scale).round_ties_even() / scale;
    }

    let shift = (-exp2) as u32;
    if shift < 128 {
        if let Some(scaled) = mant.checked_mul(pow10) {
            let mut q = scaled >> shift;
            let mask = (1u128 << shift) - 1;
            let rem = scaled & mask;
            let half = 1u128 << (shift - 1);
            if rem > half || (rem == half && (q & 1) == 1) {
                q += 1;
            }
            let int_part = q / pow10;
            let frac_part = q % pow10;
            let s = if digits == 0 {
                format!("{int_part}")
            } else {
                let width = digits as usize;
                format!("{int_part}.{frac_part:0width$}")
            };
            if let Ok(parsed) = s.parse::<f64>() {
                return if neg { -parsed } else { parsed };
            }
        }
    }

    let scale = 10_f64.powi(digits as i32);
    (val * scale).round_ties_even() / scale
}

pub fn round1(v: f64) -> f64 {
    py_round(v, 1)
}

pub fn round2(v: f64) -> f64 {
    py_round(v, 2)
}

pub fn round3(v: f64) -> f64 {
    py_round(v, 3)
}

pub fn round4(v: f64) -> f64 {
    py_round(v, 4)
}

/// Canonicalize mod string or list into `(mods_key, ordered_mod_list)`.
///
/// Rules:
/// - Only supported customization mods (`HD`, `HR`, `EZ`, `DT`, `FL`) are retained; `NC` maps to `DT`.
/// - `HR` and `EZ` are mutually exclusive (last one wins).
/// - Empty / `"NM"` -> `("NM", [])`.
pub fn normalize_mods(mods_in: impl Into<ModsArg>) -> (String, Vec<String>) {
    let mut tokens: Vec<String> = Vec::new();
    match mods_in.into() {
        ModsArg::None => return ("NM".to_string(), Vec::new()),
        ModsArg::Str(s) => {
            let raw = s.trim().to_uppercase();
            if raw.is_empty() || raw == "NM" {
                return ("NM".to_string(), Vec::new());
            }
            for part in non_alpha_re().split(&raw) {
                if part.is_empty() || part == "NM" {
                    continue;
                }
                if part.len() <= 2 {
                    tokens.push(part.to_string());
                } else {
                    let bytes = part.as_bytes();
                    let mut i = 0;
                    while i + 2 <= bytes.len() {
                        tokens.push(part[i..i + 2].to_string());
                        i += 2;
                    }
                }
            }
        }
        ModsArg::List(items) => {
            for item in items {
                let s = item.trim().to_uppercase();
                if !s.is_empty() && s != "NM" {
                    tokens.push(s);
                }
            }
        }
    }

    let mut seen: HashSet<&'static str> = HashSet::new();
    for tok in &tokens {
        let canon = alias_mod(tok.as_str());
        let Some(&supported) = SUPPORTED_MODS.iter().find(|&&m| m == canon) else {
            continue;
        };
        if supported == "HR" {
            seen.remove("EZ");
        } else if supported == "EZ" {
            seen.remove("HR");
        }
        seen.insert(supported);
    }

    if seen.is_empty() {
        return ("NM".to_string(), Vec::new());
    }

    let ordered: Vec<String> = SUPPORTED_MODS
        .iter()
        .filter(|&&m| seen.contains(m))
        .map(|&m| m.to_string())
        .collect();
    (ordered.join(""), ordered)
}

pub fn parse_score_mods(mods_str: Option<&str>) -> HashSet<String> {
    let Some(s) = mods_str else {
        return HashSet::new();
    };
    let raw = s.trim().to_uppercase();
    if raw.is_empty() || raw == "NM" {
        return HashSet::new();
    }
    let mut out = HashSet::new();
    for part in non_alpha_re().split(&raw) {
        if part.is_empty() || part == "NM" {
            continue;
        }
        if part.len() <= 2 {
            out.insert(alias_mod(part).to_string());
        } else {
            let bytes = part.as_bytes();
            let mut i = 0;
            while i + 2 <= bytes.len() {
                let ch = &part[i..i + 2];
                out.insert(alias_mod(ch).to_string());
                i += 2;
            }
        }
    }
    out.remove("CL");
    out.remove("NM");
    out
}

/// Return `true` if a score's mods satisfy the requested training/farm mod filter.
pub fn score_matches_mods(
    score_mods_str: Option<&str>,
    required_mods_key: &str,
    allow_harder_for_nm: bool,
) -> bool {
    let (req_key, req_list) = normalize_mods(required_mods_key);
    let played = parse_score_mods(score_mods_str);

    if played
        .iter()
        .any(|m| NON_MANUAL_MODS.contains(&m.as_str()))
    {
        return false;
    }

    if req_key == "NM" {
        if allow_harder_for_nm {
            return !played
                .iter()
                .any(|m| DIFFICULTY_REDUCING_MODS.contains(&m.as_str()));
        }
        return !played
            .iter()
            .any(|m| GAMEPLAY_MODS.contains(&m.as_str()));
    }

    let req_set: HashSet<&str> = req_list.iter().map(String::as_str).collect();
    if !req_set.iter().all(|req| played.contains(*req)) {
        return false;
    }

    let has_unrequested_easier = played
        .iter()
        .any(|m| DIFFICULTY_REDUCING_MODS.contains(&m.as_str()) && !req_set.contains(m.as_str()));
    !has_unrequested_easier
}

fn ar_to_preempt_ms(ar: f64) -> f64 {
    if ar < 5.0 {
        1200.0 + 600.0 * (5.0 - ar) / 5.0
    } else if (ar - 5.0).abs() < f64::EPSILON {
        1200.0
    } else {
        1200.0 - 750.0 * (ar - 5.0) / 5.0
    }
}

fn preempt_ms_to_ar(ms: f64) -> f64 {
    if ms > 1200.0 {
        5.0 - (ms - 1200.0) / 120.0
    } else {
        5.0 + (1200.0 - ms) / 150.0
    }
}

fn od_to_w300_ms(od: f64) -> f64 {
    80.0 - 6.0 * od
}

fn w300_ms_to_od(ms: f64) -> f64 {
    (80.0 - ms) / 6.0
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct EffectiveMapStats {
    pub ar: f64,
    pub cs: f64,
    pub od: f64,
    pub hp: f64,
    pub bpm: f64,
    pub length_ms: f64,
}

/// Compute effective osu! map parameters under given mods (exact analytic formulas).
pub fn effective_map_stats(
    ar: f64,
    cs: f64,
    od: f64,
    hp: f64,
    bpm: f64,
    length_ms: f64,
    mods_in: impl Into<ModsArg>,
) -> EffectiveMapStats {
    let (_, mlist) = normalize_mods(mods_in);
    let mset: HashSet<&str> = mlist.iter().map(String::as_str).collect();

    let mut eff_ar = ar;
    let mut eff_cs = cs;
    let mut eff_od = od;
    let mut eff_hp = hp;
    let mut eff_bpm = bpm;
    let mut eff_len = length_ms;

    if mset.contains("HR") {
        eff_cs = (eff_cs * 1.3).min(10.0);
        eff_ar = (eff_ar * 1.4).min(10.0);
        eff_od = (eff_od * 1.4).min(10.0);
        eff_hp = (eff_hp * 1.4).min(10.0);
    } else if mset.contains("EZ") {
        eff_cs *= 0.5;
        eff_ar *= 0.5;
        eff_od *= 0.5;
        eff_hp *= 0.5;
    }

    if mset.contains("DT") {
        eff_bpm *= 1.5;
        eff_len /= 1.5;
        eff_ar = preempt_ms_to_ar(ar_to_preempt_ms(eff_ar) / 1.5);
        eff_od = w300_ms_to_od(od_to_w300_ms(eff_od) / 1.5);
    }

    EffectiveMapStats {
        ar: round2(eff_ar),
        cs: round2(eff_cs),
        od: round2(eff_od),
        hp: round2(eff_hp),
        bpm: round1(eff_bpm),
        length_ms: round1(eff_len),
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReverseSqlWorkoutFilter {
    pub ar_min: Option<f64>,
    pub ar_max: Option<f64>,
    pub cs_min: Option<f64>,
    pub cs_max: Option<f64>,
    pub bpm_min: Option<f64>,
    pub bpm_max: Option<f64>,
    pub len_min_s: Option<f64>,
    pub len_max_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReverseSqlBounds {
    pub base_sr_lo: f64,
    pub base_sr_hi: f64,
    pub base_ar_lo: Option<f64>,
    pub base_ar_hi: Option<f64>,
    pub base_cs_lo: Option<f64>,
    pub base_cs_hi: Option<f64>,
    pub base_bpm_lo: Option<f64>,
    pub base_bpm_hi: Option<f64>,
    pub base_len_lo: Option<f64>,
    pub base_len_hi: Option<f64>,
}

pub fn reverse_sql_bounds(
    target_sr_lo: f64,
    target_sr_hi: f64,
    mods_in: impl Into<ModsArg>,
    wcfg: Option<&ReverseSqlWorkoutFilter>,
) -> ReverseSqlBounds {
    let (_, mlist) = normalize_mods(mods_in);
    let mset: HashSet<&str> = mlist.iter().map(String::as_str).collect();

    let mut mult_lo = 1.0_f64;
    let mut mult_hi = 1.0_f64;
    if mset.contains("DT") {
        mult_lo *= 1.24;
        mult_hi *= 1.68;
    }
    if mset.contains("HR") {
        mult_lo *= 1.01;
        mult_hi *= 1.18;
    }
    if mset.contains("EZ") {
        mult_lo *= 0.72;
        mult_hi *= 1.03;
    }
    if mset.contains("FL") {
        mult_lo *= 1.02;
        mult_hi *= 1.32;
    }
    if mset.contains("HD") {
        mult_lo *= 1.00;
        mult_hi *= 1.09;
    }

    let base_sr_lo = (target_sr_lo / mult_hi).max(0.5);
    let base_sr_hi = (target_sr_hi / mult_lo).max(base_sr_lo + 0.5);

    let mut bounds = ReverseSqlBounds {
        base_sr_lo: round3(base_sr_lo),
        base_sr_hi: round3(base_sr_hi),
        base_ar_lo: None,
        base_ar_hi: None,
        base_cs_lo: None,
        base_cs_hi: None,
        base_bpm_lo: None,
        base_bpm_hi: None,
        base_len_lo: None,
        base_len_hi: None,
    };

    let Some(cfg) = wcfg else {
        return bounds;
    };

    let inv_ar = |eff_ar: f64| -> f64 {
        let mut a = eff_ar;
        if mset.contains("DT") {
            a = preempt_ms_to_ar(ar_to_preempt_ms(a) * 1.5);
        }
        if mset.contains("HR") {
            a /= 1.4;
        } else if mset.contains("EZ") {
            a *= 2.0;
        }
        a
    };

    if let Some(ar_min) = cfg.ar_min {
        bounds.base_ar_lo = Some(round2(inv_ar(ar_min) - 0.35).max(0.0));
    }
    if let Some(ar_max) = cfg.ar_max {
        if mset.contains("HR") && ar_max >= 10.0 && !mset.contains("DT") {
            bounds.base_ar_hi = Some(10.0);
        } else {
            bounds.base_ar_hi = Some(round2(inv_ar(ar_max) + 0.35).min(10.0));
        }
    }

    if let Some(cs_min) = cfg.cs_min {
        let mut v = cs_min;
        if mset.contains("HR") {
            v /= 1.3;
        } else if mset.contains("EZ") {
            v *= 2.0;
        }
        bounds.base_cs_lo = Some(round2(v - 0.2).max(0.0));
    }
    if let Some(cs_max) = cfg.cs_max {
        let mut v = cs_max;
        if mset.contains("HR") {
            v /= 1.3;
        } else if mset.contains("EZ") {
            v *= 2.0;
        }
        bounds.base_cs_hi = Some(round2(v + 0.2).min(10.0));
    }

    let bpm_div = if mset.contains("DT") { 1.5 } else { 1.0 };
    if let Some(bpm_min) = cfg.bpm_min {
        bounds.base_bpm_lo = Some(round1(bpm_min / bpm_div - 5.0).max(40.0));
    }
    if let Some(bpm_max) = cfg.bpm_max {
        bounds.base_bpm_hi = Some(round1(bpm_max / bpm_div + 5.0));
    }

    let len_mult = if mset.contains("DT") { 1.5 } else { 1.0 };
    if let Some(len_min) = cfg.len_min_s {
        bounds.base_len_lo = Some((len_min * 1000.0 * len_mult - 2000.0).max(10000.0));
    }
    if let Some(len_max) = cfg.len_max_s {
        bounds.base_len_hi = Some(len_max * 1000.0 * len_mult + 2000.0);
    }

    bounds
}

#[derive(Debug, Clone)]
pub struct BeatmapBaseRow {
    pub md5: String,
    pub hash: String,
    pub star_rating: f64,
    pub ar: f64,
    pub cs: f64,
    pub od: f64,
    pub hp: f64,
    pub bpm: f64,
    pub length_ms: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct ModStats {
    pub sr: f64,
    pub ar: f64,
    pub cs: f64,
    pub od: f64,
    pub hp: f64,
    pub bpm: f64,
    pub length_ms: f64,
    pub pp_95: f64,
    pub pp_98: f64,
    pub pp_99: f64,
    pub pp_100: f64,
    pub estimated: bool,
}

fn osu_path_for_hash(files_dir: &Path, file_hash: &str) -> Option<PathBuf> {
    if file_hash.len() < 3 {
        return None;
    }
    let p = files_dir
        .join(&file_hash[..1])
        .join(&file_hash[..2])
        .join(file_hash);
    if p.exists() {
        Some(p)
    } else {
        None
    }
}

pub fn mods_to_legacy_bits(mods_list: &[String]) -> u32 {
    let mut bits = 0u32;
    for m in mods_list {
        match m.as_str() {
            "EZ" => bits |= 1 << 1,
            "HD" => bits |= 1 << 3,
            "HR" => bits |= 1 << 4,
            "DT" => bits |= 1 << 6,
            "FL" => bits |= 1 << 10,
            _ => {}
        }
    }
    bits
}

pub fn estimate_fallback_stats(bm: &BeatmapBaseRow, mods_list: &[String]) -> ModStats {
    let eff = effective_map_stats(
        bm.ar,
        bm.cs,
        bm.od,
        bm.hp,
        bm.bpm,
        bm.length_ms,
        mods_list,
    );
    let mset: HashSet<&str> = mods_list.iter().map(String::as_str).collect();
    let mut sr_mult = 1.0_f64;
    let mut pp_bonus = 1.0_f64;
    if mset.contains("DT") {
        sr_mult *= 1.44;
    }
    if mset.contains("HR") {
        sr_mult *= 1.08;
        pp_bonus *= 1.06;
    }
    if mset.contains("EZ") {
        sr_mult *= 0.88;
        pp_bonus *= 0.72;
    }
    if mset.contains("HD") {
        sr_mult *= 1.03;
        pp_bonus *= 1.06;
    }
    if mset.contains("FL") {
        sr_mult *= 1.14;
        pp_bonus *= 1.10;
    }

    let eff_sr = round3(bm.star_rating * sr_mult);
    let pp_100 = (eff_sr.powf(2.95) * 1.48 * pp_bonus).max(10.0);

    ModStats {
        sr: eff_sr,
        ar: eff.ar,
        cs: eff.cs,
        od: eff.od,
        hp: eff.hp,
        bpm: eff.bpm,
        length_ms: eff.length_ms,
        pp_95: round1(pp_100 * 0.78),
        pp_98: round1(pp_100 * 0.89),
        pp_99: round1(pp_100 * 0.94),
        pp_100: round1(pp_100),
        estimated: true,
    }
}

/// Compute exact modded difficulty attributes and PP curve using native `rosu-pp` (lazer mode).
pub fn compute_single_rosu(
    osu_path: &Path,
    bm: &BeatmapBaseRow,
    mods_list: &[String],
) -> Option<ModStats> {
    let rosu_bm = rosu_pp::Beatmap::from_path(osu_path).ok()?;
    if rosu_bm.check_suspicion().is_err() {
        return None;
    }

    let bits = mods_to_legacy_bits(mods_list);
    let diff = rosu_pp::Difficulty::new()
        .mods(bits)
        .lazer(true)
        .calculate(&rosu_bm);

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

    Some(ModStats {
        sr: round3(diff.stars()),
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
    })
}

/// Return modded difficulty, effective stats and PP curve for a batch of beatmaps.
///
/// Reads from `beatmap_mod_cache` first, computes missing entries via native `rosu-pp`
/// (up to `max_compute` new files per call), and persists newly computed rows to SQLite.
pub fn compute_or_get_mod_stats_batch(
    conn: &Connection,
    files_dir: &Path,
    bm_rows: &[BeatmapBaseRow],
    mods_in: impl Into<ModsArg>,
    max_compute: usize,
) -> HashMap<String, ModStats> {
    let (mods_key, mods_list) = normalize_mods(mods_in);
    let mut result: HashMap<String, ModStats> = HashMap::new();
    if bm_rows.is_empty() {
        return result;
    }

    let md5s: Vec<&str> = bm_rows
        .iter()
        .map(|r| r.md5.as_str())
        .filter(|s| !s.is_empty())
        .collect();

    for chunk in md5s.chunks(400) {
        let placeholders = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT md5, sr, ar, cs, od, hp, bpm, length_ms, pp_95, pp_98, pp_99, pp_100
             FROM beatmap_mod_cache
             WHERE mods_key = ? AND md5 IN ({placeholders})"
        );
        let Ok(mut stmt) = conn.prepare(&sql) else {
            continue;
        };
        let mut bind_params: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(1 + chunk.len());
        bind_params.push(&mods_key);
        for m in chunk {
            bind_params.push(m);
        }
        if let Ok(rows) = stmt.query_map(bind_params.as_slice(), |r| {
            Ok((
                r.get::<_, String>(0)?,
                ModStats {
                    sr: r.get(1)?,
                    ar: r.get(2)?,
                    cs: r.get(3)?,
                    od: r.get(4)?,
                    hp: r.get(5)?,
                    bpm: r.get(6)?,
                    length_ms: r.get(7)?,
                    pp_95: r.get(8)?,
                    pp_98: r.get(9)?,
                    pp_99: r.get(10)?,
                    pp_100: r.get(11)?,
                    estimated: false,
                },
            ))
        }) {
            for item in rows.flatten() {
                result.insert(item.0, item.1);
            }
        };
    }

    let now_iso = Utc::now().to_rfc3339();
    let mut to_insert: Vec<(String, ModStats)> = Vec::new();
    let mut computed_count = 0usize;

    for bm in bm_rows {
        if bm.md5.is_empty() || result.contains_key(&bm.md5) {
            continue;
        }
        let mut computed: Option<ModStats> = None;
        if computed_count < max_compute {
            if let Some(osu_path) = osu_path_for_hash(files_dir, &bm.hash) {
                if let Some(st) = compute_single_rosu(&osu_path, bm, &mods_list) {
                    computed_count += 1;
                    to_insert.push((bm.md5.clone(), st));
                    computed = Some(st);
                }
            }
        }
        let final_stats = computed.unwrap_or_else(|| estimate_fallback_stats(bm, &mods_list));
        result.insert(bm.md5.clone(), final_stats);
    }

    if !to_insert.is_empty() {
        if let Ok(tx) = conn.unchecked_transaction() {
            if let Ok(mut stmt) = tx.prepare(
                "INSERT OR REPLACE INTO beatmap_mod_cache
                 (md5, mods_key, sr, ar, cs, od, hp, bpm, length_ms, pp_95, pp_98, pp_99, pp_100, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            ) {
                for (md5, st) in &to_insert {
                    let _ = stmt.execute(params![
                        md5,
                        &mods_key,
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

    result
}

/// Smooth piecewise-linear interpolation of PP at a given accuracy percentage.
pub fn interpolate_pp(stats: &ModStats, acc: f64) -> f64 {
    let a = acc.clamp(85.0, 100.0);
    let p95 = stats.pp_95;
    let p98 = stats.pp_98;
    let p99 = stats.pp_99;
    let p100 = stats.pp_100;

    let val = if a >= 99.0 {
        let t = (a - 99.0) / 1.0;
        p99 + t * (p100 - p99)
    } else if a >= 98.0 {
        let t = (a - 98.0) / 1.0;
        p98 + t * (p99 - p98)
    } else if a >= 95.0 {
        let t = (a - 95.0) / 3.0;
        p95 + t * (p98 - p95)
    } else {
        let slope = (p98 - p95) / 3.0;
        (p95 - (95.0 - a) * slope * 0.9).max(0.0)
    };
    round1(val.max(0.0))
}

/// Compute exact net profile PP gain using osu!'s `0.95^i` weighting over Top-100 plays.
pub fn compute_profile_pp_gain(
    top_pps: &[f64],
    candidate_pp: f64,
    existing_map_pp: Option<f64>,
) -> f64 {
    if candidate_pp <= 0.0 {
        return 0.0;
    }

    let mut base_list: Vec<f64> = top_pps.iter().copied().filter(|&p| p > 0.0).collect();
    base_list.sort_by(|a, b| b.total_cmp(a));
    base_list.truncate(100);

    if base_list.is_empty() {
        return round1(candidate_pp);
    }

    let old_total: f64 = base_list
        .iter()
        .enumerate()
        .map(|(i, &p)| p * 0.95_f64.powi(i as i32))
        .sum();

    let mut new_list = base_list;
    if let Some(existing) = existing_map_pp.filter(|&p| p > 0.0) {
        if candidate_pp <= existing {
            return 0.0;
        }
        let mut replaced = false;
        for p in &mut new_list {
            if (*p - existing).abs() < 0.25 {
                *p = candidate_pp;
                replaced = true;
                break;
            }
        }
        if !replaced {
            new_list.push(candidate_pp);
        }
    } else {
        new_list.push(candidate_pp);
    }

    new_list.sort_by(|a, b| b.total_cmp(a));
    new_list.truncate(100);

    let new_total: f64 = new_list
        .iter()
        .enumerate()
        .map(|(i, &p)| p * 0.95_f64.powi(i as i32))
        .sum();

    round1((new_total - old_total).max(0.0))
}
