from __future__ import annotations

import json
import sqlite3
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from typing import Any

from . import i18n
from .sync import effective_score_play_sec, parse_iso_dt


def _safe_avg(vals: list[float]) -> float | None:
    if not vals:
        return None
    return round(sum(vals) / len(vals), 2)


def _fit_sr_linear(
    pts: list[tuple[float, float]],
    default_slope: float,
    default_intercept: float,
    slope_lo: float,
    slope_hi: float,
) -> tuple[float, float]:
    """Fit bounded linear baseline y = a * SR + b for SR-adjusted fatigue comparison."""
    if len(pts) < 12:
        return default_slope, default_intercept
    mx = sum(x for x, _ in pts) / len(pts)
    my = sum(y for _, y in pts) / len(pts)
    den = sum((x - mx) ** 2 for x, _ in pts)
    if den < 1e-6:
        return default_slope, my - default_slope * mx
    num = sum((x - mx) * (y - my) for x, y in pts)
    a = max(slope_lo, min(slope_hi, num / den))
    return a, my - a * mx


def _derive_peak_window_from_curve(
    fatigue_curve: list[dict[str, Any]],
    sessions_analyzed: int = 0,
) -> dict[str, Any]:
    """Derive personal warmup_end and peak_end (in pure gameplay minutes) from session fatigue buckets.

    Uses SR-normalized accuracy & miss residuals + UR stability with Bayesian shrinkage
    so easy warmup maps and tiny tail buckets on short windows (e.g. 7d) cannot skew the peak.
    """
    valid = [b for b in fatigue_curve if int(b.get("plays") or 0) >= 6 and b.get("avg_acc") is not None]
    if len(valid) < 2 or sessions_analyzed < 3:
        return {
            "warmup_end": 15,
            "peak_end": 55,
            "scale_max": 90,
            "source": "fallback",
            "sessions_analyzed": sessions_analyzed,
            "peak_bucket": None,
            "peak_acc": None,
            "peak_misses": None,
            "reason": i18n.t("be.analytics.fatigue_fallback"),
        }

    # Weighted means for UR and SR across populated buckets
    tot_n_sr = sum(int(b["plays"]) for b in valid if b.get("avg_sr") is not None)
    sr_mean = (
        sum(float(b["avg_sr"]) * int(b["plays"]) for b in valid if b.get("avg_sr") is not None) / tot_n_sr
        if tot_n_sr > 0
        else None
    )
    urs = [float(b["avg_ur"]) for b in valid if b.get("avg_ur") is not None]
    ur_mean = (sum(urs) / len(urs)) if urs else None

    scored: list[tuple[float, dict[str, Any], bool]] = []
    for b in valid:
        n = int(b.get("plays") or 0)
        nsess = int(b.get("sessions") or sessions_analyzed)
        acc_res = float(b.get("acc_vs_sr") or 0.0)
        miss_res = float(b.get("misses_vs_sr") or 0.0)
        ur_imp = (ur_mean - float(b["avg_ur"])) * 0.08 if (ur_mean is not None and b.get("avg_ur") is not None) else 0.0
        sr_bonus = (float(b["avg_sr"]) - sr_mean) * 0.55 if (sr_mean is not None and b.get("avg_sr") is not None) else 0.0
        raw_sc = acc_res * 1.5 + miss_res * 0.14 + ur_imp + sr_bonus
        # Empirical Bayes shrinkage damps tiny tail buckets (e.g. 8 plays at 70m+ on 7d)
        conf = n / (n + 14.0)
        sc = raw_sc * conf
        eligible = n >= 10 and nsess >= 2
        scored.append((sc, b, eligible))

    elig_scored = [(sc, b) for sc, b, ok in scored if ok]
    pool = elig_scored if elig_scored else [(sc, b) for sc, b, _ in scored]

    # Prefer warmed-up buckets (lo_min >= 10) whenever at least one holds solid form
    warmed = [(sc, b) for sc, b in pool if int(b.get("lo_min") or 0) >= 10 and sc > -0.15]
    best_score, best_b = max(warmed or pool, key=lambda x: x[0])

    # Strong zone: contiguous buckets around peak that stay within 0.45 pts of peak (and above fatigue)
    pool_sorted = sorted(pool, key=lambda x: int(x[1].get("lo_min") or 0))
    best_pos = next((i for i, (_, b) in enumerate(pool_sorted) if b is best_b), 0)
    thr = max(best_score - 0.45, -0.15)
    lo_idx = best_pos
    while lo_idx > 0 and pool_sorted[lo_idx - 1][0] >= thr and int(pool_sorted[lo_idx - 1][1].get("lo_min") or 0) >= 10:
        lo_idx -= 1
    hi_idx = best_pos
    while hi_idx + 1 < len(pool_sorted) and pool_sorted[hi_idx + 1][0] >= thr:
        hi_idx += 1
    strong_buckets = [b for _, b in pool_sorted[lo_idx : hi_idx + 1]]

    first_strong_lo = min(int(b.get("lo_min") or 0) for b in strong_buckets)
    warmup_end = max(10, min(30, first_strong_lo if first_strong_lo > 0 else 10))

    last_strong_hi = 0
    for b in strong_buckets:
        hi = b.get("hi_min")
        if hi is None:
            last_strong_hi = max(last_strong_hi, 80)
        else:
            last_strong_hi = max(last_strong_hi, int(hi))

    peak_end = max(warmup_end + 20, min(90, last_strong_hi or 45))
    scale_max = max(90, peak_end + 25)
    peak_label = (best_b.get("bucket") or "").split(" ")[0]

    return {
        "warmup_end": warmup_end,
        "peak_end": peak_end,
        "scale_max": scale_max,
        "source": "auto",
        "sessions_analyzed": sessions_analyzed,
        "peak_bucket": peak_label,
        "peak_acc": best_b.get("avg_acc"),
        "peak_sr": best_b.get("avg_sr"),
        "peak_misses": best_b.get("avg_misses"),
        "reason": i18n.t(
            "be.analytics.fatigue_auto",
            sessions=sessions_analyzed,
            bucket=peak_label,
            acc=best_b.get("avg_acc"),
            sr=best_b.get("avg_sr"),
        ),
    }


def compute_personal_peak_window(conn: sqlite3.Connection, range_days: int = 120) -> dict[str, Any]:
    """Compute personal warmup/peak/fatigue boundaries from historical sessions (used by Live tab)."""
    ov = get_overview(conn, range_days=range_days)
    pw = ov.get("peak_window") or {}
    if pw.get("source") == "auto":
        return pw
    # Fall back to all history if recent 120d has too few long sessions
    ov_all = get_overview(conn, range_days=0)
    return ov_all.get("peak_window") or pw


def _family_of(col_name: str) -> str:
    clean = col_name.lstrip("*")
    prefix = clean.split("/", 1)[0]
    if prefix in ("jumps", "streams", "tech"):
        return prefix
    if prefix == "consistency":
        return "marathon"
    if clean == "skillset/alt":
        return "alt"
    if clean in ("skillset/reading", "skillset/precision"):
        return "reading/cs"
    return "other"


def _resolve_date_window(
    conn: sqlite3.Connection,
    range_days: int = 90,
    date_from: str | None = None,
    date_to: str | None = None,
) -> tuple[datetime, str, str, int]:
    """Return (ref_dt, start_iso, end_iso, effective_span_days)."""
    max_date_row = conn.execute("SELECT MAX(date_utc) AS d FROM scores WHERE source = 'local'").fetchone()
    ref_dt = parse_iso_dt(max_date_row["d"]) if (max_date_row and max_date_row["d"]) else datetime.now(timezone.utc)

    if date_from or date_to:
        try:
            start_dt = (
                datetime.strptime(date_from.strip(), "%Y-%m-%d").replace(tzinfo=timezone.utc)
                if date_from
                else datetime(1970, 1, 1, tzinfo=timezone.utc)
            )
        except ValueError:
            start_dt = ref_dt - timedelta(days=max(7, range_days or 90))
        try:
            end_dt = (
                datetime.strptime(date_to.strip(), "%Y-%m-%d").replace(
                    hour=23, minute=59, second=59, microsecond=999999, tzinfo=timezone.utc
                )
                if date_to
                else ref_dt
            )
        except ValueError:
            end_dt = ref_dt
        if start_dt > end_dt:
            start_dt, end_dt = end_dt.replace(hour=0, minute=0, second=0, microsecond=0), start_dt.replace(
                hour=23, minute=59, second=59, microsecond=999999
            )
        span = max(1, int((end_dt - start_dt).total_seconds() // 86400) + 1)
        end_bound_iso = end_dt.strftime("%Y-%m-%dT23:59:59.9999999+00:00")
        return end_dt, start_dt.isoformat(), end_bound_iso, span

    end_bound_iso = (ref_dt + timedelta(seconds=2)).isoformat()
    if range_days > 0:
        start_dt = ref_dt - timedelta(days=range_days)
        return ref_dt, start_dt.isoformat(), end_bound_iso, range_days

    return ref_dt, "1970-01-01T00:00:00+00:00", end_bound_iso, 9999


def get_overview(
    conn: sqlite3.Connection,
    range_days: int = 90,
    date_from: str | None = None,
    date_to: str | None = None,
) -> dict[str, Any]:
    """Return profile KPIs, form vs baseline by skillset, error anatomy, and session fatigue curve."""
    prof_row = conn.execute("SELECT * FROM profile_snapshots ORDER BY id DESC LIMIT 1").fetchone()
    profile = dict(prof_row) if prof_row else None
    if profile and profile.get("raw_json"):
        try:
            profile["extra"] = json.loads(profile["raw_json"])
        except Exception:
            profile["extra"] = {}

    totals = {
        "beatmaps": conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0],
        "coach_collections": conn.execute("SELECT COUNT(*) FROM collections WHERE is_coach_tag = 1").fetchone()[0],
        "local_scores": conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0],
        "analyzed_replays": conn.execute("SELECT COUNT(*) FROM replay_analysis").fetchone()[0],
        "sessions": conn.execute("SELECT COUNT(*) FROM sessions").fetchone()[0],
    }

    ref_dt, start_iso, end_iso, span_days = _resolve_date_window(conn, range_days, date_from, date_to)

    # Form comparison window:
    # - If user picked a short/custom window (<= 45 days), compare THAT exact window against preceding 120d baseline
    # - Otherwise compare recent 21 days ending at end_iso against preceding 120d baseline
    if date_from or date_to or (0 < range_days <= 45):
        form_start_iso = start_iso
        form_end_iso = end_iso
        form_label = f"{start_iso[:10]} — {end_iso[:10]}" if (date_from or date_to) else i18n.t("be.analytics.form_days", days=range_days)
        base_end_dt = parse_iso_dt(start_iso)
    else:
        form_start_iso = (ref_dt - timedelta(days=21)).isoformat()
        form_end_iso = end_iso
        form_label = i18n.t("be.analytics.form_21d")
        base_end_dt = ref_dt - timedelta(days=21)

    base_start_iso = (base_end_dt - timedelta(days=120)).isoformat()
    base_end_iso = base_end_dt.isoformat()

    rows = conn.execute(
        """
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.acc, s.rank_int, s.nmiss, s.slider_breaks,
               s.session_id, COALESCE(b.star_rating, 0.0) AS sr, COALESCE(b.length_ms, 0.0) AS length_ms,
               ra.ur, ra.ur_jumps, ra.ur_streams, ra.ur_bursts, ra.mean_offset_ms,
               ra.aim_misses, ra.tap_misses, ra.aim_ahead_misses, ra.aim_behind_misses,
               ra.undershoot_misses, ra.overshoot_misses, ra.overstream_misses, ra.understream_misses,
               ra.nerve_ur_ratio
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.source = 'local'
        ORDER BY s.date_utc ASC
        """
    ).fetchall()

    md5_cols: dict[str, list[str]] = defaultdict(list)
    for r in conn.execute("SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'"):
        md5_cols[r["md5"]].append(r["collection_name"])

    r_urs, r_ur_j, r_ur_s, r_ur_b, r_offs, r_nerves = [], [], [], [], [], []
    r_accs, r_srs, r_misses, r_s_ranks = [], [], [], []
    err_totals = Counter()
    range_scores_count = 0

    col_recent: dict[str, list[sqlite3.Row]] = defaultdict(list)
    col_base: dict[str, list[sqlite3.Row]] = defaultdict(list)
    col_last_dt: dict[str, datetime] = {}
    col_all_cnt: Counter[str] = Counter()

    for r in rows:
        d_str = r["date_utc"]
        dt = parse_iso_dt(d_str)
        c_list = md5_cols.get(r["md5"], [])

        for c in c_list:
            if c.startswith("*low-star") or c.startswith("*other/"):
                continue
            col_all_cnt[c] += 1
            if c not in col_last_dt or dt > col_last_dt[c]:
                col_last_dt[c] = dt
            if form_start_iso <= d_str <= form_end_iso:
                col_recent[c].append(r)
            if base_start_iso <= d_str < base_end_iso:
                col_base[c].append(r)

        if start_iso <= d_str <= end_iso:
            range_scores_count += 1
            r_accs.append(float(r["acc"]))
            if float(r["sr"] or 0) > 0:
                r_srs.append(float(r["sr"]))
            r_misses.append(float(r["nmiss"] or 0))
            r_s_ranks.append(1.0 if int(r["rank_int"] or 0) >= 4 else 0.0)
            if r["ur"] is not None and 25.0 <= float(r["ur"]) <= 300.0:
                r_urs.append(float(r["ur"]))
            if r["ur_jumps"] is not None and 25.0 <= float(r["ur_jumps"]) <= 300.0:
                r_ur_j.append(float(r["ur_jumps"]))
            if r["ur_streams"] is not None and 25.0 <= float(r["ur_streams"]) <= 300.0:
                r_ur_s.append(float(r["ur_streams"]))
            if r["ur_bursts"] is not None and 25.0 <= float(r["ur_bursts"]) <= 300.0:
                r_ur_b.append(float(r["ur_bursts"]))
            if r["mean_offset_ms"] is not None and abs(float(r["mean_offset_ms"])) <= 60.0:
                r_offs.append(float(r["mean_offset_ms"]))
            if r["nerve_ur_ratio"] is not None and 0.4 <= float(r["nerve_ur_ratio"]) <= 2.5:
                r_nerves.append(float(r["nerve_ur_ratio"]))
            if r["aim_misses"] is not None:
                err_totals["aim_misses"] += int(r["aim_misses"])
                err_totals["tap_misses"] += int(r["tap_misses"])
                err_totals["aim_ahead"] += int(r["aim_ahead_misses"])
                err_totals["aim_behind"] += int(r["aim_behind_misses"])
                err_totals["undershoot"] += int(r["undershoot_misses"])
                err_totals["overshoot"] += int(r["overshoot_misses"])
                err_totals["overstream"] += int(r["overstream_misses"])
                err_totals["understream"] += int(r["understream_misses"])
                err_totals["slider_breaks"] += int(r["slider_breaks"] or 0)

    def _agg(bucket: list[sqlite3.Row]) -> dict[str, Any]:
        if not bucket:
            return {"plays": 0, "acc": None, "sr": None, "ur": None, "misses": None, "s_rate": None}
        urs = [float(x["ur"]) for x in bucket if x["ur"] is not None and 25 <= float(x["ur"]) <= 300]
        n_b = len(bucket)
        s_cnt = sum(1 for x in bucket if int(x["rank_int"] or 0) >= 4)
        return {
            "plays": n_b,
            "acc": round(sum(float(x["acc"]) for x in bucket) / n_b, 2),
            "sr": round(sum(float(x["sr"]) for x in bucket) / n_b, 2),
            "ur": round(sum(urs) / len(urs), 1) if urs else None,
            "misses": round(sum(float(x["nmiss"] or 0) for x in bucket) / n_b, 1),
            "s_rate": round(100.0 * s_cnt / n_b, 1),
        }

    # Global latest date for accurate idle days
    latest_overall = max(col_last_dt.values()) if col_last_dt else ref_dt

    form_items = []
    neglected = []
    min_recent_for_status = 2 if span_days <= 10 else 3
    for c, total_c in col_all_cnt.most_common():
        if total_c < 15:
            continue
        rec = _agg(col_recent[c])
        bas = _agg(col_base[c])
        days_idle = max(0, int((latest_overall - col_last_dt[c]).total_seconds() // 86400))

        acc_delta = round(rec["acc"] - bas["acc"], 2) if (rec["acc"] is not None and bas["acc"] is not None) else None
        ur_delta = round(rec["ur"] - bas["ur"], 1) if (rec["ur"] is not None and bas["ur"] is not None) else None
        sr_delta = round(rec["sr"] - bas["sr"], 2) if (rec["sr"] is not None and bas["sr"] is not None) else None
        misses_delta = round(rec["misses"] - bas["misses"], 1) if (rec["misses"] is not None and bas["misses"] is not None) else None

        if days_idle >= 14 and rec["plays"] == 0:
            status = "rusty"
        elif rec["plays"] < min_recent_for_status:
            status = "low_data"
        else:
            score_dir = 0.0
            if acc_delta is not None:
                score_dir += acc_delta * 1.3
            if misses_delta is not None:
                score_dir += (-misses_delta) * 0.25
            if sr_delta is not None:
                score_dir += sr_delta * 1.0
            if ur_delta is not None:
                score_dir += (-ur_delta) * 0.05
            status = "hot" if score_dir >= 0.65 else ("cold" if score_dir <= -0.65 else "stable")

        item = {
            "collection": c,
            "family": _family_of(c),
            "total_plays": total_c,
            "days_idle": days_idle,
            "status": status,
            "recent": rec,
            "baseline": bas,
            "acc_delta": acc_delta,
            "ur_delta": ur_delta,
            "sr_delta": sr_delta,
            "misses_delta": misses_delta,
        }
        form_items.append(item)
        if days_idle >= 12 and total_c >= 25:
            neglected.append(item)

    form_items.sort(key=lambda x: (x["recent"]["plays"], x["total_plays"]), reverse=True)
    neglected.sort(key=lambda x: x["days_idle"], reverse=True)

    # Session fatigue curve within selected window (pure active gameplay minutes + SR-expected baselines)
    valid_sids = {
        int(r["session_id"])
        for r in conn.execute("SELECT session_id FROM sessions WHERE plays_count >= 4")
    }
    buckets = [
        (i18n.t("be.analytics.bucket_0"), 0, 10),
        (i18n.t("be.analytics.bucket_1"), 10, 25),
        (i18n.t("be.analytics.bucket_2"), 25, 45),
        (i18n.t("be.analytics.bucket_3"), 45, 70),
        (i18n.t("be.analytics.bucket_4"), 70, 9999),
    ]
    # Fit player's own expected accuracy & miss count vs SR inside the selected window (fallback to all-time if small)
    win_sr_rows = [
        r for r in rows
        if r["session_id"] is not None
        and int(r["session_id"]) in valid_sids
        and start_iso <= r["date_utc"] <= end_iso
        and float(r["sr"] or 0.0) >= 2.0
    ]
    fit_src = win_sr_rows if len(win_sr_rows) >= 50 else [
        r for r in rows
        if r["session_id"] is not None and int(r["session_id"]) in valid_sids and float(r["sr"] or 0.0) >= 2.0
    ]
    acc_slope, acc_int = _fit_sr_linear(
        [(float(r["sr"]), float(r["acc"])) for r in fit_src],
        default_slope=-0.65,
        default_intercept=100.8,
        slope_lo=-3.5,
        slope_hi=-0.25,
    )
    miss_slope, miss_int = _fit_sr_linear(
        [(float(r["sr"]), min(40.0, float(r["nmiss"] or 0))) for r in fit_src],
        default_slope=4.5,
        default_intercept=-20.0,
        slope_lo=0.5,
        slope_hi=12.0,
    )

    b_data: dict[str, dict[str, Any]] = {
        lbl: {"acc": [], "ur": [], "sr": [], "s": [], "miss": [], "acc_res": [], "miss_res": [], "sids": set()}
        for lbl, _, _ in buckets
    }
    used_sessions: set[int] = set()
    cum_play_min: dict[int, float] = defaultdict(float)
    for r in rows:
        sid = r["session_id"]
        if sid is None or int(sid) not in valid_sids:
            continue
        sid_i = int(sid)
        mins = cum_play_min[sid_i]
        cum_play_min[sid_i] += effective_score_play_sec(r["length_ms"], r["mods"]) / 60.0
        if not (start_iso <= r["date_utc"] <= end_iso):
            continue
        used_sessions.add(sid_i)
        sr_v = float(r["sr"] or 0.0)
        acc_v = float(r["acc"])
        miss_v = float(r["nmiss"] or 0)
        for lbl, lo, hi in buckets:
            if lo <= mins < hi:
                bd = b_data[lbl]
                bd["sids"].add(sid_i)
                bd["acc"].append(acc_v)
                bd["sr"].append(sr_v)
                bd["s"].append(1.0 if int(r["rank_int"] or 0) >= 4 else 0.0)
                bd["miss"].append(miss_v)
                if sr_v >= 2.0:
                    bd["acc_res"].append(acc_v - (acc_slope * sr_v + acc_int))
                    bd["miss_res"].append((miss_slope * sr_v + miss_int) - min(40.0, miss_v))
                if r["ur"] is not None and 25 <= float(r["ur"]) <= 300:
                    bd["ur"].append(float(r["ur"]))
                break

    fatigue_curve = []
    for lbl, lo, hi in buckets:
        d = b_data[lbl]
        n = len(d["acc"])
        fatigue_curve.append({
            "bucket": lbl,
            "lo_min": lo,
            "hi_min": hi if hi < 9000 else None,
            "plays": n,
            "sessions": len(d["sids"]),
            "avg_acc": _safe_avg(d["acc"]),
            "avg_ur": _safe_avg(d["ur"]),
            "avg_sr": _safe_avg(d["sr"]),
            "avg_misses": _safe_avg(d["miss"]),
            "acc_vs_sr": _safe_avg(d["acc_res"]),
            "misses_vs_sr": _safe_avg(d["miss_res"]),
            "s_rate": round(100.0 * sum(d["s"]) / n, 1) if n else None,
        })

    peak_window = _derive_peak_window_from_curve(fatigue_curve, len(used_sessions))

    return {
        "reference_date": latest_overall.isoformat(),
        "window": {"start": start_iso[:10], "end": end_iso[:10], "span_days": span_days, "form_label": form_label},
        "range_days": range_days,
        "range_scores": range_scores_count,
        "profile": profile,
        "totals": totals,
        "period_summary": {
            "avg_acc": _safe_avg(r_accs),
            "avg_sr": _safe_avg(r_srs),
            "avg_misses": _safe_avg(r_misses),
            "s_rate": round(100.0 * sum(r_s_ranks) / len(r_s_ranks), 1) if r_s_ranks else None,
            "sessions_in_window": len(used_sessions),
        },
        "replay_summary": {
            "avg_ur": _safe_avg(r_urs),
            "avg_ur_jumps": _safe_avg(r_ur_j),
            "avg_ur_streams": _safe_avg(r_ur_s),
            "avg_ur_bursts": _safe_avg(r_ur_b),
            "avg_offset_ms": _safe_avg(r_offs),
            "avg_nerve_ratio": _safe_avg(r_nerves),
            "errors": dict(err_totals),
        },
        "form": form_items,
        "neglected": neglected[:6],
        "fatigue_curve": fatigue_curve,
        "peak_window": peak_window,
    }


def get_trends(
    conn: sqlite3.Connection,
    range_days: int = 180,
    group_by: str = "week",
    collection: str | None = None,
    date_from: str | None = None,
    date_to: str | None = None,
) -> dict[str, Any]:
    """Time-series trends (day/week/month) + focus drift across families."""
    _, start_iso, end_iso, span_days = _resolve_date_window(conn, range_days, date_from, date_to)

    md5_cols: dict[str, list[str]] = defaultdict(list)
    for r in conn.execute("SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'"):
        md5_cols[r["md5"]].append(r["collection_name"])

    rows = conn.execute(
        """
        SELECT s.date_utc, s.md5, s.acc, s.rank_int, s.nmiss,
               COALESCE(b.star_rating, 0.0) AS sr,
               ra.ur, ra.mean_offset_ms, ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.source = 'local' AND s.date_utc >= ? AND s.date_utc <= ?
        ORDER BY s.date_utc ASC
        """,
        (start_iso, end_iso),
    ).fetchall()

    def bucket_key(dt: datetime) -> str:
        if group_by == "day":
            return dt.strftime("%Y-%m-%d")
        if group_by == "month":
            return dt.strftime("%Y-%m")
        iso = dt.isocalendar()
        return f"{iso.year}-W{iso.week:02d}"

    series_acc: dict[str, dict[str, Any]] = defaultdict(
        lambda: {"plays": 0, "sr": [], "acc": [], "ur": [], "off": [], "miss": [], "s": 0, "aim_m": 0, "tap_m": 0, "nerve": []}
    )
    drift_buckets: dict[str, Counter[str]] = defaultdict(Counter)
    filtered_rows: list[sqlite3.Row] = []
    col_rows_map: dict[str, list[sqlite3.Row]] = defaultdict(list)

    for r in rows:
        dt = parse_iso_dt(r["date_utc"])
        bk = bucket_key(dt)
        c_list = md5_cols.get(r["md5"], [])

        fams = set(_family_of(c) for c in c_list if not c.startswith("*low-star") and not c.startswith("*other/"))
        if not fams:
            fams = {"other"}
        for f in fams:
            drift_buckets[bk][f] += 1

        for c in c_list:
            if not c.startswith("*low-star") and not c.startswith("*other/"):
                col_rows_map[c].append(r)

        if collection and collection not in c_list:
            continue

        filtered_rows.append(r)
        st = series_acc[bk]
        st["plays"] += 1
        st["sr"].append(float(r["sr"]))
        st["acc"].append(float(r["acc"]))
        st["miss"].append(float(r["nmiss"] or 0))
        if int(r["rank_int"] or 0) >= 4:
            st["s"] += 1
        if r["ur"] is not None and 25 <= float(r["ur"]) <= 300:
            st["ur"].append(float(r["ur"]))
        if r["mean_offset_ms"] is not None and abs(float(r["mean_offset_ms"])) <= 60:
            st["off"].append(float(r["mean_offset_ms"]))
        if r["aim_misses"] is not None:
            st["aim_m"] += int(r["aim_misses"])
            st["tap_m"] += int(r["tap_misses"])
        if r["nerve_ur_ratio"] is not None and 0.4 <= float(r["nerve_ur_ratio"]) <= 2.5:
            st["nerve"].append(float(r["nerve_ur_ratio"]))

    timeline = []
    for bk in sorted(series_acc.keys()):
        st = series_acc[bk]
        tot_m = st["aim_m"] + st["tap_m"]
        timeline.append({
            "period": bk,
            "plays": st["plays"],
            "avg_sr": _safe_avg(st["sr"]),
            "avg_acc": _safe_avg(st["acc"]),
            "avg_misses": _safe_avg(st["miss"]),
            "avg_ur": _safe_avg(st["ur"]),
            "avg_offset_ms": _safe_avg(st["off"]),
            "s_rate": round(100.0 * st["s"] / st["plays"], 1) if st["plays"] else 0.0,
            "aim_miss_pct": round(100.0 * st["aim_m"] / tot_m, 1) if tot_m > 0 else None,
            "avg_nerve": _safe_avg(st["nerve"]),
        })

    # Period delta summary: compare early slice vs recent slice of plays in this window
    def _slice_stats(slice_rows: list[sqlite3.Row]) -> dict[str, float | None]:
        if not slice_rows:
            return {"acc": None, "sr": None, "misses": None, "s_rate": None, "ur": None}
        n_s = len(slice_rows)
        urs_s = [float(x["ur"]) for x in slice_rows if x["ur"] is not None and 25 <= float(x["ur"]) <= 300]
        srs_s = [float(x["sr"]) for x in slice_rows if float(x["sr"] or 0) > 0]
        return {
            "acc": round(sum(float(x["acc"]) for x in slice_rows) / n_s, 2),
            "sr": round(sum(srs_s) / len(srs_s), 2) if srs_s else None,
            "misses": round(sum(float(x["nmiss"] or 0) for x in slice_rows) / n_s, 2),
            "s_rate": round(100.0 * sum(1 for x in slice_rows if int(x["rank_int"] or 0) >= 4) / n_s, 1),
            "ur": round(sum(urs_s) / len(urs_s), 1) if urs_s else None,
        }

    n_f = len(filtered_rows)
    if n_f >= 6:
        cut = max(3, int(round(n_f * 0.35)))
        early_st = _slice_stats(filtered_rows[:cut])
        late_st = _slice_stats(filtered_rows[-cut:])
    else:
        early_st = _slice_stats(filtered_rows)
        late_st = early_st

    def _pair(k: str, dec: int = 2) -> dict[str, float | None]:
        b, a = early_st[k], late_st[k]
        return {
            "before": b,
            "after": a,
            "delta": round(a - b, dec) if (a is not None and b is not None and n_f >= 6) else None,
        }

    summary_deltas = {
        "plays": n_f,
        "acc": _pair("acc", 2),
        "sr": _pair("sr", 2),
        "misses": _pair("misses", 1),
        "s_rate": _pair("s_rate", 1),
        "ur": _pair("ur", 1),
    }

    # Skillset progress (before -> after inside this window) + total family shares
    skillset_progress = []
    for c_name, c_rows in col_rows_map.items():
        if len(c_rows) < 6:
            continue
        c_cut = max(3, len(c_rows) // 2)
        st_b = _slice_stats(c_rows[:c_cut])
        st_a = _slice_stats(c_rows[-c_cut:])
        if st_b["acc"] is None or st_a["acc"] is None:
            continue
        skillset_progress.append({
            "collection": c_name,
            "family": _family_of(c_name),
            "plays": len(c_rows),
            "acc_before": st_b["acc"],
            "acc_after": st_a["acc"],
            "acc_delta": round(st_a["acc"] - st_b["acc"], 2),
            "sr_before": st_b["sr"],
            "sr_after": st_a["sr"],
            "sr_delta": round(st_a["sr"] - st_b["sr"], 2) if (st_a["sr"] and st_b["sr"]) else None,
            "misses_before": st_b["misses"],
            "misses_after": st_a["misses"],
            "misses_delta": round(st_a["misses"] - st_b["misses"], 1) if (st_a["misses"] is not None and st_b["misses"] is not None) else None,
        })
    skillset_progress.sort(key=lambda x: abs(x["acc_delta"]) + (abs(x["sr_delta"] or 0) * 1.5), reverse=True)

    fams_order = ["jumps", "streams", "marathon", "tech", "alt", "reading/cs", "other"]
    focus_drift = []
    fam_totals: Counter[str] = Counter()
    for bk in sorted(drift_buckets.keys()):
        cnts = drift_buckets[bk]
        tot = max(1, sum(cnts.values()))
        entry: dict[str, Any] = {"period": bk, "total": tot}
        for f in fams_order:
            entry[f] = round(100.0 * cnts[f] / tot, 1)
            fam_totals[f] += cnts[f]
        focus_drift.append(entry)

    tot_fam_all = max(1, sum(fam_totals.values()))
    focus_totals = [
        {"family": f, "plays": fam_totals[f], "pct": round(100.0 * fam_totals[f] / tot_fam_all, 1)}
        for f in fams_order
        if fam_totals[f] > 0
    ]

    col_counts = conn.execute(
        """
        SELECT bc.collection_name AS name, COUNT(DISTINCT s.score_id) AS plays
        FROM beatmap_collections bc
        JOIN scores s ON s.md5 = bc.md5 AND s.source = 'local'
        WHERE bc.collection_name LIKE '*%'
        GROUP BY bc.collection_name
        ORDER BY plays DESC
        """
    ).fetchall()

    return {
        "range_days": range_days,
        "window": {"start": start_iso[:10], "end": end_iso[:10], "span_days": span_days},
        "group_by": group_by,
        "collection": collection,
        "summary_deltas": summary_deltas,
        "skillset_progress": skillset_progress[:10],
        "focus_totals": focus_totals,
        "timeline": timeline,
        "focus_drift": focus_drift,
        "collections": [{"name": r["name"], "plays": r["plays"]} for r in col_counts],
    }


def get_sessions_list(
    conn: sqlite3.Connection,
    limit: int = 80,
    range_days: int = 0,
    date_from: str | None = None,
    date_to: str | None = None,
) -> list[dict[str, Any]]:
    if date_from or date_to or range_days > 0:
        _, start_iso, end_iso, _ = _resolve_date_window(conn, range_days, date_from, date_to)
        rows = conn.execute(
            """
            SELECT * FROM sessions
            WHERE started_at >= ? AND started_at <= ?
            ORDER BY started_at DESC
            LIMIT ?
            """,
            (start_iso, end_iso, limit),
        ).fetchall()
    else:
        rows = conn.execute(
            "SELECT * FROM sessions ORDER BY started_at DESC LIMIT ?",
            (limit,),
        ).fetchall()
    return [dict(r) for r in rows]


def get_session_detail(conn: sqlite3.Connection, session_id: int) -> dict[str, Any] | None:
    sess = conn.execute("SELECT * FROM sessions WHERE session_id = ?", (session_id,)).fetchone()
    if not sess:
        return None
    start_dt = parse_iso_dt(sess["started_at"])

    plays_rows = conn.execute(
        """
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.mods_raw, s.acc, s.pp, s.grade, s.max_combo,
               s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
               b.artist, b.title, b.diff_name, b.star_rating, b.bpm,
               b.ar, b.cs, b.od, b.hp, b.length_ms,
               ra.ur, ra.mean_offset_ms, ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.session_id = ?
        ORDER BY s.date_utc ASC
        """,
        (session_id,),
    ).fetchall()

    md5s = list({r["md5"] for r in plays_rows})
    col_map: dict[str, list[str]] = defaultdict(list)
    if md5s:
        placeholders = ",".join("?" for _ in md5s)
        for r in conn.execute(
            f"SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({placeholders})",
            md5s,
        ):
            col_map[r["md5"]].append(r["collection_name"])

    plays = []
    cum_min = 0.0
    for r in plays_rows:
        d = dict(r)
        play_m = effective_score_play_sec(r["length_ms"], r["mods"]) / 60.0
        cum_min += play_m
        d["minute_offset"] = round(cum_min, 1)
        d["wall_minute_offset"] = round((parse_iso_dt(r["date_utc"]) - start_dt).total_seconds() / 60.0, 1)
        d["collections"] = col_map.get(r["md5"], [])
        plays.append(d)

    return {"session": dict(sess), "plays": plays}


def get_scores_list(
    conn: sqlite3.Connection,
    collection: str | None = None,
    search: str | None = None,
    sort: str = "date",
    limit: int = 80,
    only_analyzed: bool = False,
    range_days: int = 0,
    date_from: str | None = None,
    date_to: str | None = None,
) -> list[dict[str, Any]]:
    where = ["s.source = 'local'"]
    params: list[Any] = []

    if date_from or date_to or range_days > 0:
        _, start_iso, end_iso, _ = _resolve_date_window(conn, range_days, date_from, date_to)
        where.append("s.date_utc >= ? AND s.date_utc <= ?")
        params.extend([start_iso, end_iso])
    if collection:
        where.append("EXISTS (SELECT 1 FROM beatmap_collections bc WHERE bc.md5 = s.md5 AND bc.collection_name = ?)")
        params.append(collection)
    if search:
        like = f"%{search.strip()}%"
        where.append("(b.title LIKE ? OR b.artist LIKE ? OR b.diff_name LIKE ?)")
        params.extend([like, like, like])
    if only_analyzed:
        where.append("ra.score_id IS NOT NULL")

    order_map = {
        "date": "s.date_utc DESC",
        "sr": "COALESCE(b.star_rating, 0) DESC",
        "acc": "s.acc DESC",
        "ur_asc": "CASE WHEN ra.ur IS NULL THEN 9999 ELSE ra.ur END ASC",
        "ur_desc": "COALESCE(ra.ur, 0) DESC",
        "pp": "COALESCE(s.pp, 0) DESC, s.date_utc DESC",
        "misses": "s.nmiss DESC",
    }
    order_sql = order_map.get(sort, "s.date_utc DESC")
    params.append(limit)

    rows = conn.execute(
        f"""
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.mods_raw, s.acc, s.pp, s.online_top_rank,
               s.grade, s.max_combo, s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
               b.artist, b.title, b.diff_name, b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms,
               ra.ur, ra.ur_jumps, ra.ur_streams, ra.mean_offset_ms,
               ra.aim_misses, ra.tap_misses, ra.nerve_ur_ratio
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE {" AND ".join(where)}
        ORDER BY {order_sql}
        LIMIT ?
        """,
        params,
    ).fetchall()

    md5s = list({r["md5"] for r in rows})
    col_map: dict[str, list[str]] = defaultdict(list)
    if md5s:
        placeholders = ",".join("?" for _ in md5s)
        for r in conn.execute(
            f"SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({placeholders})",
            md5s,
        ):
            col_map[r["md5"]].append(r["collection_name"])

    out = []
    for r in rows:
        d = dict(r)
        d["collections"] = col_map.get(r["md5"], [])
        out.append(d)
    return out


def get_score_replay_detail(conn: sqlite3.Connection, score_id: str) -> dict[str, Any] | None:
    row = conn.execute(
        """
        SELECT s.*, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
               b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.score_id = ?
        """,
        (score_id,),
    ).fetchone()
    if not row:
        return None

    score = dict(row)
    cols = [
        r["collection_name"]
        for r in conn.execute(
            "SELECT collection_name FROM beatmap_collections WHERE md5 = ? AND collection_name LIKE '*%'",
            (score["md5"],),
        )
    ]
    score["collections"] = cols

    ra_row = conn.execute("SELECT * FROM replay_analysis WHERE score_id = ?", (score_id,)).fetchone()
    analysis = None
    if ra_row:
        analysis = dict(ra_row)
        try:
            analysis["histogram"] = json.loads(analysis.pop("histogram_json", "[]"))
        except Exception:
            analysis["histogram"] = []
        try:
            analysis["error_events"] = json.loads(analysis.pop("error_events_json", "[]"))
        except Exception:
            analysis["error_events"] = []

    return {"score": score, "analysis": analysis}
