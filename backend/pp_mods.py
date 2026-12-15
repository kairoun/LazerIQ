from __future__ import annotations

import logging
import re
import sqlite3
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Iterable

from . import settings as _settings

logger = logging.getLogger(__name__)

try:
    import rosu_pp_py as _rosu
except Exception:  # pragma: no cover
    _rosu = None

SUPPORTED_MODS: tuple[str, ...] = ("HD", "HR", "EZ", "DT", "FL")
_MOD_ALIASES: dict[str, str] = {
    "NC": "DT",
}
_GAMEPLAY_MODS_SET = {"HD", "HR", "EZ", "DT", "NC", "FL", "HT", "DC", "NF", "SO", "DA", "MR"}
_NON_MANUAL_MODS_SET = {"AT", "CN", "RX", "AP", "AUTO", "CINEMA", "RELAX", "AUTOPILOT"}
_DIFFICULTY_REDUCING_MODS_SET = {"EZ", "HT", "DC"}


def normalize_mods(mods_in: str | Iterable[str] | None) -> tuple[str, list[str]]:
    """Canonicalize mod string or list into (mods_key, ordered_mod_list).

    Rules:
    - Only supported customization mods (HD, HR, EZ, DT, FL) are retained; NC maps to DT.
    - HR and EZ are mutually exclusive (if both are provided, HR wins unless EZ appeared last in a list/string).
    - Empty / 'NM' -> ('NM', []).
    """
    if not mods_in:
        return "NM", []

    tokens: list[str] = []
    if isinstance(mods_in, str):
        raw = mods_in.strip().upper()
        if not raw or raw == "NM":
            return "NM", []
        # Split on non-alpha first; if glued like 'HDDT', chunk by 2 letters
        for part in re.split(r"[^A-Z]+", raw):
            if not part or part == "NM":
                continue
            if len(part) <= 2:
                tokens.append(part)
            else:
                for i in range(0, len(part), 2):
                    chunk = part[i : i + 2]
                    if len(chunk) == 2:
                        tokens.append(chunk)
    else:
        for item in mods_in:
            if not item:
                continue
            s = str(item).strip().upper()
            if s and s != "NM":
                tokens.append(s)

    seen: set[str] = set()
    for tok in tokens:
        canon = _MOD_ALIASES.get(tok, tok)
        if canon not in SUPPORTED_MODS:
            continue
        if canon == "HR":
            seen.discard("EZ")
        elif canon == "EZ":
            seen.discard("HR")
        seen.add(canon)

    if not seen:
        return "NM", []

    ordered = [m for m in SUPPORTED_MODS if m in seen]
    return "".join(ordered), ordered


def _parse_score_mods(mods_str: str | None) -> set[str]:
    if not mods_str:
        return set()
    raw = str(mods_str).strip().upper()
    if not raw or raw == "NM":
        return set()
    out: set[str] = set()
    for part in re.split(r"[^A-Z]+", raw):
        if not part or part == "NM":
            continue
        if len(part) <= 2:
            out.add(_MOD_ALIASES.get(part, part))
        else:
            for i in range(0, len(part), 2):
                ch = part[i : i + 2]
                if len(ch) == 2:
                    out.add(_MOD_ALIASES.get(ch, ch))
    # Ignore cosmetic / classic / scoreboard-neutral mods like CL
    out.discard("CL")
    out.discard("NM")
    return out


def score_matches_mods(
    score_mods_str: str | None,
    required_mods_key: str,
    allow_harder_for_nm: bool = False,
) -> bool:
    """Return True if a score's mods satisfy the requested training/farm mod filter.

    When `allow_harder_for_nm=True` (used for workout/farm goal completion), playing with
    difficulty-neutral or difficulty-increasing mods (HD, HR, DT/NC, FL, SD, PF, MR, CL)
    counts toward an NM target as well, while non-manual mods (AT/CN/RX/AP) and
    unrequested difficulty-reducing mods (EZ/HT/DC) do not.
    """
    req_key, req_list = normalize_mods(required_mods_key)
    played = _parse_score_mods(score_mods_str)
    if played & _NON_MANUAL_MODS_SET:
        return False
    if req_key == "NM":
        if allow_harder_for_nm:
            return not bool(played & _DIFFICULTY_REDUCING_MODS_SET)
        # Strict NM match (e.g. for matching NM chokes): no major difficulty-altering mods
        return not bool(played & _GAMEPLAY_MODS_SET)
    req_set = set(req_list)
    if not req_set.issubset(played):
        return False
    unrequested_easier = (played & _DIFFICULTY_REDUCING_MODS_SET) - req_set
    if unrequested_easier:
        return False
    return True


def _ar_to_preempt_ms(ar: float) -> float:
    if ar < 5.0:
        return 1200.0 + 600.0 * (5.0 - ar) / 5.0
    if ar == 5.0:
        return 1200.0
    return 1200.0 - 750.0 * (ar - 5.0) / 5.0


def _preempt_ms_to_ar(ms: float) -> float:
    if ms > 1200.0:
        return 5.0 - (ms - 1200.0) / 120.0
    return 5.0 + (1200.0 - ms) / 150.0


def _od_to_w300_ms(od: float) -> float:
    return 80.0 - 6.0 * od


def _w300_ms_to_od(ms: float) -> float:
    return (80.0 - ms) / 6.0


def effective_map_stats(
    ar: float,
    cs: float,
    od: float,
    hp: float,
    bpm: float,
    length_ms: float,
    mods_list: list[str] | str,
) -> dict[str, float]:
    """Compute effective osu! map parameters under given mods (exact analytic formulas)."""
    if isinstance(mods_list, str):
        _, mlist = normalize_mods(mods_list)
    else:
        _, mlist = normalize_mods(mods_list)
    mset = set(mlist)

    eff_ar = float(ar or 0.0)
    eff_cs = float(cs or 0.0)
    eff_od = float(od or 0.0)
    eff_hp = float(hp or 0.0)
    eff_bpm = float(bpm or 0.0)
    eff_len = float(length_ms or 0.0)

    if "HR" in mset:
        eff_cs = min(10.0, eff_cs * 1.3)
        eff_ar = min(10.0, eff_ar * 1.4)
        eff_od = min(10.0, eff_od * 1.4)
        eff_hp = min(10.0, eff_hp * 1.4)
    elif "EZ" in mset:
        eff_cs = eff_cs * 0.5
        eff_ar = eff_ar * 0.5
        eff_od = eff_od * 0.5
        eff_hp = eff_hp * 0.5

    if "DT" in mset:
        eff_bpm = eff_bpm * 1.5
        eff_len = eff_len / 1.5
        eff_ar = _preempt_ms_to_ar(_ar_to_preempt_ms(eff_ar) / 1.5)
        eff_od = _w300_ms_to_od(_od_to_w300_ms(eff_od) / 1.5)

    return {
        "ar": round(eff_ar, 2),
        "cs": round(eff_cs, 2),
        "od": round(eff_od, 2),
        "hp": round(eff_hp, 2),
        "bpm": round(eff_bpm, 1),
        "length_ms": round(eff_len, 1),
    }


def reverse_sql_bounds(
    target_sr_lo: float,
    target_sr_hi: float,
    mods_in: str | list[str],
    wcfg: dict[str, Any] | None = None,
) -> dict[str, float | None]:
    """Compute safe, broad SQL pre-filter bounds on BASE (NM) beatmap columns
    so that after applying `mods_in` the resulting maps cover [target_sr_lo, target_sr_hi]
    and user's effective AR/CS/BPM/length preferences.
    """
    _, mlist = normalize_mods(mods_in)
    mset = set(mlist)

    # Reverse SR multiplier ranges (intentionally generous so rosu-pp does exact filtering)
    mult_lo = 1.0
    mult_hi = 1.0
    if "DT" in mset:
        mult_lo *= 1.24
        mult_hi *= 1.68
    if "HR" in mset:
        mult_lo *= 1.01
        mult_hi *= 1.18
    if "EZ" in mset:
        mult_lo *= 0.72
        mult_hi *= 1.03
    if "FL" in mset:
        mult_lo *= 1.02
        mult_hi *= 1.32
    if "HD" in mset:
        mult_lo *= 1.00
        mult_hi *= 1.09

    base_sr_lo = max(0.5, target_sr_lo / mult_hi)
    base_sr_hi = max(base_sr_lo + 0.5, target_sr_hi / mult_lo)

    bounds: dict[str, float | None] = {
        "base_sr_lo": round(base_sr_lo, 3),
        "base_sr_hi": round(base_sr_hi, 3),
        "base_ar_lo": None,
        "base_ar_hi": None,
        "base_cs_lo": None,
        "base_cs_hi": None,
        "base_bpm_lo": None,
        "base_bpm_hi": None,
        "base_len_lo": None,
        "base_len_hi": None,
    }

    if not wcfg:
        return bounds

    def _inv_ar(eff_ar: float) -> float:
        a = eff_ar
        if "DT" in mset:
            a = _preempt_ms_to_ar(_ar_to_preempt_ms(a) * 1.5)
        if "HR" in mset:
            a = a / 1.4
        elif "EZ" in mset:
            a = a * 2.0
        return a

    ar_min = wcfg.get("ar_min")
    ar_max = wcfg.get("ar_max")
    if ar_min is not None:
        bounds["base_ar_lo"] = max(0.0, round(_inv_ar(float(ar_min)) - 0.35, 2))
    if ar_max is not None:
        # Note: HR caps AR at 10.0, so if ar_max >= 10 with HR, any base AR >= 7.15 produces 10
        if "HR" in mset and float(ar_max) >= 10.0 and "DT" not in mset:
            bounds["base_ar_hi"] = 10.0
        else:
            bounds["base_ar_hi"] = min(10.0, round(_inv_ar(float(ar_max)) + 0.35, 2))

    cs_min = wcfg.get("cs_min")
    cs_max = wcfg.get("cs_max")
    if cs_min is not None:
        v = float(cs_min)
        if "HR" in mset:
            v = v / 1.3
        elif "EZ" in mset:
            v = v * 2.0
        bounds["base_cs_lo"] = max(0.0, round(v - 0.2, 2))
    if cs_max is not None:
        v = float(cs_max)
        if "HR" in mset:
            v = v / 1.3
        elif "EZ" in mset:
            v = v * 2.0
        bounds["base_cs_hi"] = min(10.0, round(v + 0.2, 2))

    bpm_min = wcfg.get("bpm_min")
    bpm_max = wcfg.get("bpm_max")
    bpm_div = 1.5 if "DT" in mset else 1.0
    if bpm_min is not None:
        bounds["base_bpm_lo"] = max(40.0, round(float(bpm_min) / bpm_div - 5.0, 1))
    if bpm_max is not None:
        bounds["base_bpm_hi"] = round(float(bpm_max) / bpm_div + 5.0, 1)

    len_min = wcfg.get("len_min_s")
    len_max = wcfg.get("len_max_s")
    len_mult = 1.5 if "DT" in mset else 1.0
    if len_min is not None:
        bounds["base_len_lo"] = max(10000.0, float(len_min) * 1000.0 * len_mult - 2000.0)
    if len_max is not None:
        bounds["base_len_hi"] = float(len_max) * 1000.0 * len_mult + 2000.0

    return bounds


def _osu_path_for_hash(file_hash: str) -> Path | None:
    if not file_hash or len(file_hash) < 3:
        return None
    files_dir = _settings.get_osu_files_dir()
    p = files_dir / file_hash[0] / file_hash[:2] / file_hash
    return p if p.exists() else None


def _estimate_fallback_stats(bm: dict[str, Any], mods_list: list[str]) -> dict[str, float]:
    """Analytic fallback when `.osu` file is unavailable (e.g., synthetic tests)."""
    eff = effective_map_stats(
        bm.get("ar", 9.0),
        bm.get("cs", 4.0),
        bm.get("od", 8.5),
        bm.get("hp", 5.0),
        bm.get("bpm", 180.0),
        bm.get("length_ms", 120000.0),
        mods_list,
    )
    base_sr = float(bm.get("star_rating", 0.0) or 0.0)
    mset = set(mods_list)
    sr_mult = 1.0
    pp_bonus = 1.0
    if "DT" in mset:
        sr_mult *= 1.44
    if "HR" in mset:
        sr_mult *= 1.08
        pp_bonus *= 1.06
    if "EZ" in mset:
        sr_mult *= 0.88
        pp_bonus *= 0.72
    if "HD" in mset:
        sr_mult *= 1.03
        pp_bonus *= 1.06
    if "FL" in mset:
        sr_mult *= 1.14
        pp_bonus *= 1.10

    eff_sr = round(base_sr * sr_mult, 3)
    # Approximate osu! standard SS PP curve from SR
    pp_100 = max(10.0, (eff_sr ** 2.95) * 1.48 * pp_bonus)
    return {
        "sr": eff_sr,
        "ar": eff["ar"],
        "cs": eff["cs"],
        "od": eff["od"],
        "hp": eff["hp"],
        "bpm": eff["bpm"],
        "length_ms": eff["length_ms"],
        "pp_95": round(pp_100 * 0.78, 1),
        "pp_98": round(pp_100 * 0.89, 1),
        "pp_99": round(pp_100 * 0.94, 1),
        "pp_100": round(pp_100, 1),
        "_estimated": 1.0,
    }


def _compute_single_rosu(osu_path: Path, bm: dict[str, Any], mods_key: str, mods_list: list[str]) -> dict[str, float] | None:
    if _rosu is None:
        return None
    try:
        rosu_mods: str | int = 0 if mods_key == "NM" else mods_key
        rosu_bm = _rosu.Beatmap(path=str(osu_path))
        diff = _rosu.Difficulty(mods=rosu_mods, lazer=True).calculate(rosu_bm)
        attr = _rosu.BeatmapAttributesBuilder(map=rosu_bm, mods=rosu_mods).build()

        pps: dict[int, float] = {}
        for acc in (95, 98, 99, 100):
            res = _rosu.Performance(mods=rosu_mods, accuracy=float(acc), lazer=True).calculate(diff)
            pps[acc] = round(float(res.pp or 0.0), 1)

        clock = float(attr.clock_rate or 1.0)
        base_bpm = float(bm.get("bpm", 0.0) or 0.0)
        base_len = float(bm.get("length_ms", 0.0) or 0.0)

        return {
            "sr": round(float(diff.stars or 0.0), 3),
            "ar": round(float(attr.ar), 2),
            "cs": round(float(attr.cs), 2),
            "od": round(float(attr.od), 2),
            "hp": round(float(attr.hp), 2),
            "bpm": round(base_bpm * clock, 1),
            "length_ms": round(base_len / clock, 1) if clock > 0 else base_len,
            "pp_95": pps[95],
            "pp_98": pps[98],
            "pp_99": pps[99],
            "pp_100": pps[100],
        }
    except Exception as exc:
        logger.debug("rosu-pp calculation failed for %s (%s): %s", bm.get("md5"), mods_key, exc)
        return None


def compute_or_get_mod_stats_batch(
    conn: sqlite3.Connection,
    bm_rows: Iterable[dict[str, Any]],
    mods_in: str | list[str],
    max_compute: int = 160,
) -> dict[str, dict[str, float]]:
    """Return modded difficulty, effective stats and PP curve for a batch of beatmaps.

    Reads from `beatmap_mod_cache` first, computes missing entries via `rosu-pp-py`
    (up to `max_compute` new files per call to guarantee snappy response times),
    and persists newly computed rows to SQLite.
    """
    mods_key, mods_list = normalize_mods(mods_in)
    rows_list = [dict(r) for r in bm_rows]
    if not rows_list:
        return {}

    md5s = [str(r["md5"]) for r in rows_list if r.get("md5")]
    result: dict[str, dict[str, float]] = {}

    # Batch load cached entries (chunked to stay well under SQLite 999 parameter limit)
    for i in range(0, len(md5s), 400):
        chunk = md5s[i : i + 400]
        ph = ",".join("?" * len(chunk))
        cached = conn.execute(
            f"""
            SELECT md5, sr, ar, cs, od, hp, bpm, length_ms, pp_95, pp_98, pp_99, pp_100
            FROM beatmap_mod_cache
            WHERE mods_key = ? AND md5 IN ({ph})
            """,
            [mods_key, *chunk],
        ).fetchall()
        for c in cached:
            result[c["md5"]] = {
                "sr": float(c["sr"]),
                "ar": float(c["ar"]),
                "cs": float(c["cs"]),
                "od": float(c["od"]),
                "hp": float(c["hp"]),
                "bpm": float(c["bpm"]),
                "length_ms": float(c["length_ms"]),
                "pp_95": float(c["pp_95"]),
                "pp_98": float(c["pp_98"]),
                "pp_99": float(c["pp_99"]),
                "pp_100": float(c["pp_100"]),
            }

    now_iso = datetime.now(timezone.utc).isoformat()
    to_insert: list[tuple[Any, ...]] = []
    computed_count = 0

    for bm in rows_list:
        md5 = str(bm.get("md5") or "")
        if not md5 or md5 in result:
            continue

        osu_path = _osu_path_for_hash(str(bm.get("hash") or ""))
        stats: dict[str, float] | None = None
        if osu_path is not None and computed_count < max_compute:
            stats = _compute_single_rosu(osu_path, bm, mods_key, mods_list)
            if stats is not None:
                computed_count += 1
                to_insert.append(
                    (
                        md5,
                        mods_key,
                        stats["sr"],
                        stats["ar"],
                        stats["cs"],
                        stats["od"],
                        stats["hp"],
                        stats["bpm"],
                        stats["length_ms"],
                        stats["pp_95"],
                        stats["pp_98"],
                        stats["pp_99"],
                        stats["pp_100"],
                        now_iso,
                    )
                )

        if stats is None:
            stats = _estimate_fallback_stats(bm, mods_list)

        result[md5] = stats

    if to_insert:
        try:
            conn.executemany(
                """
                INSERT OR REPLACE INTO beatmap_mod_cache
                (md5, mods_key, sr, ar, cs, od, hp, bpm, length_ms, pp_95, pp_98, pp_99, pp_100, updated_at)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                to_insert,
            )
            conn.commit()
        except Exception as exc:
            logger.warning("Failed to persist beatmap_mod_cache batch: %s", exc)

    return result


def interpolate_pp(stats: dict[str, float], acc: float) -> float:
    """Smooth piecewise-linear interpolation of PP at a given accuracy percentage."""
    a = max(85.0, min(100.0, float(acc)))
    p95 = float(stats.get("pp_95", 0.0) or 0.0)
    p98 = float(stats.get("pp_98", 0.0) or 0.0)
    p99 = float(stats.get("pp_99", 0.0) or 0.0)
    p100 = float(stats.get("pp_100", 0.0) or 0.0)

    if a >= 99.0:
        t = (a - 99.0) / 1.0
        val = p99 + t * (p100 - p99)
    elif a >= 98.0:
        t = (a - 98.0) / 1.0
        val = p98 + t * (p99 - p98)
    elif a >= 95.0:
        t = (a - 95.0) / 3.0
        val = p95 + t * (p98 - p95)
    else:
        slope = (p98 - p95) / 3.0
        val = max(0.0, p95 - (95.0 - a) * slope * 0.9)
    return round(max(0.0, val), 1)


def compute_profile_pp_gain(
    top_pps: list[float],
    candidate_pp: float,
    existing_map_pp: float | None = None,
) -> float:
    """Compute exact net profile PP gain using osu!'s 0.95^i weighting over Top-100 plays."""
    cand = float(candidate_pp or 0.0)
    if cand <= 0.0:
        return 0.0

    base_list = sorted([float(p) for p in top_pps if p and p > 0], reverse=True)[:100]
    if not base_list:
        return round(cand, 1)

    old_total = sum(p * (0.95 ** i) for i, p in enumerate(base_list))

    new_list = list(base_list)
    if existing_map_pp is not None and existing_map_pp > 0:
        if cand <= existing_map_pp:
            return 0.0
        # Replace closest matching existing score in top list if present
        replaced = False
        for idx, p in enumerate(new_list):
            if abs(p - existing_map_pp) < 0.25:
                new_list[idx] = cand
                replaced = True
                break
        if not replaced:
            new_list.append(cand)
    else:
        new_list.append(cand)

    new_list.sort(reverse=True)
    new_list = new_list[:100]
    new_total = sum(p * (0.95 ** i) for i, p in enumerate(new_list))
    return round(max(0.0, new_total - old_total), 1)
