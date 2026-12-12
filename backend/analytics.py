from __future__ import annotations

import json
import sqlite3
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from typing import Any

from .sync import parse_iso_dt


def _safe_avg(vals: list[float]) -> float | None:
    if not vals:
        return None
    return round(sum(vals) / len(vals), 2)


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
        form_label = f"{start_iso[:10]} — {end_iso[:10]}" if (date_from or date_to) else f"{range_days} дн."
        base_end_dt = parse_iso_dt(start_iso)
    else:
        form_start_iso = (ref_dt - timedelta(days=21)).isoformat()
        form_end_iso = end_iso
        form_label = "21 день"
        base_end_dt = ref_dt - timedelta(days=21)

    base_start_iso = (base_end_dt - timedelta(days=120)).isoformat()
    base_end_iso = base_end_dt.isoformat()

    rows = conn.execute(
        """
        SELECT s.score_id, s.date_utc, s.md5, s.acc, s.rank_int, s.nmiss, s.slider_breaks,
               s.session_id, COALESCE(b.star_rating, 0.0) AS sr,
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
            return {"plays": 0, "acc": None, "sr": None, "ur": None}
        urs = [float(x["ur"]) for x in bucket if x["ur"] is not None and 25 <= float(x["ur"]) <= 300]
        return {
            "plays": len(bucket),
            "acc": round(sum(float(x["acc"]) for x in bucket) / len(bucket), 2),
            "sr": round(sum(float(x["sr"]) for x in bucket) / len(bucket), 2),
            "ur": round(sum(urs) / len(urs), 1) if urs else None,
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

        if days_idle >= 14 and rec["plays"] == 0:
            status = "rusty"
        elif rec["plays"] < min_recent_for_status:
            status = "low_data"
        else:
            score_dir = 0.0
            if acc_delta is not None:
                score_dir += acc_delta * 1.2
            if ur_delta is not None:
                score_dir += (-ur_delta) * 0.12
            if sr_delta is not None:
                score_dir += sr_delta * 1.0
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
        }
        form_items.append(item)
        if days_idle >= 12 and total_c >= 25:
            neglected.append(item)

    form_items.sort(key=lambda x: (x["recent"]["plays"], x["total_plays"]), reverse=True)
    neglected.sort(key=lambda x: x["days_idle"], reverse=True)

    # Session fatigue curve within selected window
    sess_starts = {
        r["session_id"]: parse_iso_dt(r["started_at"])
        for r in conn.execute("SELECT session_id, started_at FROM sessions WHERE plays_count >= 4")
    }
    buckets = [
        ("0–15м (разминка)", 0, 15),
        ("15–30м (вход)", 15, 30),
        ("30–60м (пик)", 30, 60),
        ("60–90м (нагрузка)", 60, 90),
        ("90м+ (усталость)", 90, 9999),
    ]
    b_data: dict[str, dict[str, list[float]]] = {
        lbl: {"acc": [], "ur": [], "sr": [], "s": []} for lbl, _, _ in buckets
    }
    for r in rows:
        if not (start_iso <= r["date_utc"] <= end_iso):
            continue
        sid = r["session_id"]
        if sid not in sess_starts:
            continue
        mins = (parse_iso_dt(r["date_utc"]) - sess_starts[sid]).total_seconds() / 60.0
        for lbl, lo, hi in buckets:
            if lo <= mins < hi:
                b_data[lbl]["acc"].append(float(r["acc"]))
                b_data[lbl]["sr"].append(float(r["sr"]))
                b_data[lbl]["s"].append(1.0 if int(r["rank_int"]) >= 4 else 0.0)
                if r["ur"] is not None and 25 <= float(r["ur"]) <= 300:
                    b_data[lbl]["ur"].append(float(r["ur"]))
                break

    fatigue_curve = []
    for lbl, _, _ in buckets:
        d = b_data[lbl]
        n = len(d["acc"])
        fatigue_curve.append({
            "bucket": lbl,
            "plays": n,
            "avg_acc": _safe_avg(d["acc"]),
            "avg_ur": _safe_avg(d["ur"]),
            "avg_sr": _safe_avg(d["sr"]),
            "s_rate": round(100.0 * sum(d["s"]) / n, 1) if n else None,
        })

    return {
        "reference_date": latest_overall.isoformat(),
        "window": {"start": start_iso[:10], "end": end_iso[:10], "span_days": span_days, "form_label": form_label},
        "range_days": range_days,
        "range_scores": range_scores_count,
        "profile": profile,
        "totals": totals,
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
        SELECT s.date_utc, s.md5, s.acc, s.rank_int,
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
        lambda: {"plays": 0, "sr": [], "acc": [], "ur": [], "off": [], "s": 0, "aim_m": 0, "tap_m": 0, "nerve": []}
    )
    drift_buckets: dict[str, Counter[str]] = defaultdict(Counter)

    for r in rows:
        dt = parse_iso_dt(r["date_utc"])
        bk = bucket_key(dt)
        c_list = md5_cols.get(r["md5"], [])

        fams = set(_family_of(c) for c in c_list if not c.startswith("*low-star") and not c.startswith("*other/"))
        if not fams:
            fams = {"other"}
        for f in fams:
            drift_buckets[bk][f] += 1

        if collection and collection not in c_list:
            continue

        st = series_acc[bk]
        st["plays"] += 1
        st["sr"].append(float(r["sr"]))
        st["acc"].append(float(r["acc"]))
        if int(r["rank_int"]) >= 4:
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
            "avg_ur": _safe_avg(st["ur"]),
            "avg_offset_ms": _safe_avg(st["off"]),
            "s_rate": round(100.0 * st["s"] / st["plays"], 1) if st["plays"] else 0.0,
            "aim_miss_pct": round(100.0 * st["aim_m"] / tot_m, 1) if tot_m > 0 else None,
            "avg_nerve": _safe_avg(st["nerve"]),
        })

    fams_order = ["jumps", "streams", "marathon", "tech", "alt", "reading/cs", "other"]
    focus_drift = []
    for bk in sorted(drift_buckets.keys()):
        cnts = drift_buckets[bk]
        tot = max(1, sum(cnts.values()))
        entry: dict[str, Any] = {"period": bk, "total": tot}
        for f in fams_order:
            entry[f] = round(100.0 * cnts[f] / tot, 1)
        focus_drift.append(entry)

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
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.acc, s.pp, s.grade, s.max_combo,
               s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
               b.artist, b.title, b.diff_name, b.star_rating, b.bpm,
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
    for r in plays_rows:
        d = dict(r)
        d["minute_offset"] = round((parse_iso_dt(r["date_utc"]) - start_dt).total_seconds() / 60.0, 1)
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
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.acc, s.pp, s.online_top_rank,
               s.grade, s.max_combo, s.n300, s.n100, s.n50, s.nmiss, s.slider_breaks,
               b.artist, b.title, b.diff_name, b.star_rating, b.bpm, b.ar, b.cs, b.od,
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
