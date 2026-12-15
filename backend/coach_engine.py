from __future__ import annotations

import json
import os
import random
import shutil
import sqlite3
import subprocess
import tempfile
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from . import analytics, i18n, platform_utils, pp_mods
from .config import REALM_BRIDGE_BIN
from .settings import get_client_realm_path, get_settings
from .sync import parse_iso_dt

WORKOUT_GOALS: dict[str, dict[str, Any]] = {
    "auto": {
        "label": "Smart Pick",
        "desc": "Automatically targets slumping skillsets and your top miss patterns.",
        "warmup": ["*streams/flow aim", "*jumps/wide & geometric", "*streams/bursts"],
        "core": [],  # dynamically resolved from cold/weak skillsets
        "push": ["*streams/spaced streams", "*jumps/cross-screen", "*streams/stamina"],
    },
    "aim_control": {
        "label": "Aim Control",
        "desc": "Fixes leaving circles early and sharpens snap control on jumps & tech.",
        "warmup": ["*jumps/linear", "*jumps/wide & geometric"],
        "core": ["*tech/aim control", "*tech/slider tech", "*jumps/sharp"],
        "push": ["*jumps/cross-screen", "*jumps/sharp"],
    },
    "streams_push": {
        "label": "Streams & Stamina",
        "desc": "Builds flow aim, spacing control, and endurance on longer streams.",
        "warmup": ["*streams/bursts", "*streams/flow aim"],
        "core": ["*streams/flow aim", "*streams/stamina"],
        "push": ["*streams/spaced streams", "*streams/stamina"],
    },
    "speed_up": {
        "label": "Speed Push",
        "desc": "Ramps up tapping speed through fast bursts, cutstreams, and high-BPM maps.",
        "warmup": ["*streams/bursts", "*skillset/alt"],
        "core": ["*streams/cutstreams", "*streams/speed"],
        "push": ["*streams/speed", "*streams/stamina"],
    },
    "consistency": {
        "label": "Consistency & Marathons",
        "desc": "Long 4–6+ min maps for steady accuracy and nerve control on endings.",
        "warmup": ["*streams/flow aim", "*jumps/stamina"],
        "core": ["*consistency/marathon", "*jumps/stamina"],
        "push": ["*consistency/marathon", "*streams/spaced streams"],
    },
    "reading_tech": {
        "label": "Tech & Reading",
        "desc": "Sharpens slidertech, finger control, and complex reading patterns.",
        "warmup": ["*skillset/reading", "*tech/finger control"],
        "core": ["*tech/slider tech", "*tech/finger control", "*tech/aim control"],
        "push": ["*tech/slider tech", "*skillset/reading"],
    },
}


def get_workout_goals_list() -> list[dict[str, str]]:
    return [
        {
            "id": k,
            "label": i18n.t(f"be.coach.goal_{k}_label"),
            "desc": i18n.t(f"be.coach.goal_{k}_desc"),
        }
        for k in WORKOUT_GOALS
    ]


def _subtype_label(sub: str) -> str:
    key = f"miss.{sub}"
    res = i18n.t(key)
    return res if res != key else (sub or "miss")


def is_osu_lazer_running() -> bool:
    """Safely detect a running native osu!lazer process (Linux /proc or Windows tasklist)."""
    return platform_utils.is_osu_lazer_running()


def _avg(vals: list[float]) -> float | None:
    return round(sum(vals) / len(vals), 2) if vals else None


def build_weekly_report(conn: sqlite3.Connection, days: int = 7) -> dict[str, Any]:
    """Compare last `days` vs preceding 30 days and synthesize concrete coaching priorities."""
    ov_recent = analytics.get_overview(conn, range_days=days)
    ov_base = analytics.get_overview(conn, range_days=60)

    rs_r = ov_recent["replay_summary"]
    rs_b = ov_base["replay_summary"]

    ur_r, ur_b = rs_r.get("avg_ur"), rs_b.get("avg_ur")
    ur_delta = round(ur_r - ur_b, 1) if (ur_r is not None and ur_b is not None) else None

    # Compute avg acc and SR in recent window vs 60d window directly from scores
    ref_dt = parse_iso_dt(ov_recent["reference_date"])
    cut_r = (ref_dt - timedelta(days=days)).isoformat()
    cut_b = (ref_dt - timedelta(days=60)).isoformat()

    r_stats = conn.execute(
        """
        SELECT COUNT(*) AS n, AVG(s.acc) AS acc, AVG(COALESCE(b.star_rating, 0)) AS sr,
               AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
               SUM(CASE WHEN s.rank_int >= 4 THEN 1 ELSE 0 END) AS s_cnt
        FROM scores s LEFT JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.source = 'local' AND s.date_utc >= ?
        """,
        (cut_r,),
    ).fetchone()
    b_stats = conn.execute(
        """
        SELECT COUNT(*) AS n, AVG(s.acc) AS acc, AVG(COALESCE(b.star_rating, 0)) AS sr,
               AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
               SUM(CASE WHEN s.rank_int >= 4 THEN 1 ELSE 0 END) AS s_cnt
        FROM scores s LEFT JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.source = 'local' AND s.date_utc >= ? AND s.date_utc < ?
        """,
        (cut_b, cut_r),
    ).fetchone()

    sess_cnt = conn.execute(
        "SELECT COUNT(*), COALESCE(SUM(duration_min), 0) FROM sessions WHERE started_at >= ?",
        (cut_r,),
    ).fetchone()

    acc_r = round(float(r_stats["acc"]), 2) if r_stats["acc"] is not None else None
    acc_b = round(float(b_stats["acc"]), 2) if b_stats["acc"] is not None else None
    sr_r = round(float(r_stats["sr"]), 2) if r_stats["sr"] is not None else None
    sr_b = round(float(b_stats["sr"]), 2) if b_stats["sr"] is not None else None
    miss_r = round(float(r_stats["avg_miss"]), 1) if r_stats["avg_miss"] is not None else None
    miss_b = round(float(b_stats["avg_miss"]), 1) if b_stats["avg_miss"] is not None else None
    n_r = int(r_stats["n"] or 0)
    n_b = int(b_stats["n"] or 0)
    s_rate_r = round(100.0 * int(r_stats["s_cnt"] or 0) / n_r, 1) if n_r > 0 else None
    s_rate_b = round(100.0 * int(b_stats["s_cnt"] or 0) / n_b, 1) if n_b > 0 else None

    form_items = ov_recent.get("form") or []
    rising = [f for f in form_items if f["status"] == "hot"][:3]
    declining = [f for f in form_items if f["status"] == "cold"][:3]
    neglected = ov_recent.get("neglected") or []

    # Synthesize 3 crisp, concrete coaching priorities from actual telemetry (balanced: aim/tap, accuracy, form, cleanliness)
    priorities: list[dict[str, Any]] = []
    err = rs_r.get("errors") or {}
    aim_m = int(err.get("aim_misses", 0))
    tap_m = int(err.get("tap_misses", 0))
    tot_err_m = aim_m + tap_m
    aim_ahead = int(err.get("aim_ahead", 0))
    aim_behind = int(err.get("aim_behind", 0))
    undershoot = int(err.get("undershoot", 0))

    if aim_m > 0 and aim_ahead / max(1, aim_m) >= 0.42:
        pct = round(100 * aim_ahead / max(1, aim_m))
        priorities.append({
            "title": i18n.t("be.coach.prio_aim_ahead_title", pct=pct),
            "text": i18n.t("be.coach.prio_aim_ahead_text"),
            "goal": "aim_control",
        })
    elif aim_m > 0 and (undershoot + aim_behind) / max(1, aim_m) >= 0.48:
        pct = round(100 * (undershoot + aim_behind) / max(1, aim_m))
        priorities.append({
            "title": i18n.t("be.coach.prio_aim_late_title", pct=pct),
            "text": i18n.t("be.coach.prio_aim_late_text"),
            "goal": "aim_control",
        })

    if declining:
        top_cold = declining[0]
        col_clean = top_cold["collection"].lstrip("*")
        d_acc = top_cold.get("acc_delta")
        d_miss = top_cold.get("misses_delta")
        detail = []
        if d_acc is not None:
            detail.append(f"Acc {d_acc:+.2f}%")
        if d_miss is not None:
            detail.append(i18n.t("overview.card_misses", val=f"{d_miss:+.1f}"))
        ref_sr = top_cold["recent"].get("sr") or sr_r or sr_b or 4.5
        priorities.append({
            "title": i18n.t("be.coach.prio_cold_title", col=col_clean),
            "text": i18n.t(
                "be.coach.prio_cold_text",
                detail=", ".join(detail) or i18n.t("be.coach.prio_cold_fallback"),
                sr=f"{max(1.0, float(ref_sr) - 0.35):.1f}",
            ),
            "goal": "streams_push" if "stream" in col_clean else ("reading_tech" if "tech" in col_clean else "aim_control"),
        })

    if miss_r is not None and miss_b is not None and (miss_r - miss_b) >= 1.2:
        priorities.append({
            "title": i18n.t("be.coach.prio_misses_title", cur=f"{miss_r:.1f}", base=f"{miss_b:.1f}"),
            "text": i18n.t("be.coach.prio_misses_text"),
            "goal": "consistency",
        })

    if len(priorities) < 3 and tap_m > 0 and tot_err_m >= 5 and (tap_m / max(1, tot_err_m)) >= 0.40:
        tap_pct = round(100 * tap_m / max(1, tot_err_m))
        priorities.append({
            "title": i18n.t("be.coach.prio_tap_title", pct=tap_pct),
            "text": i18n.t("be.coach.prio_tap_text"),
            "goal": "streams_push",
        })

    nerve_r = rs_r.get("avg_nerve_ratio")
    if len(priorities) < 3 and nerve_r is not None and float(nerve_r) >= 1.15:
        priorities.append({
            "title": i18n.t("be.coach.prio_nerve_title", ratio=f"{float(nerve_r):.2f}"),
            "text": i18n.t("be.coach.prio_nerve_text"),
            "goal": "consistency",
        })

    if len(priorities) < 3 and len(declining) >= 2:
        sec_cold = declining[1]
        col2 = sec_cold["collection"].lstrip("*")
        d_acc2 = sec_cold.get("acc_delta")
        d_miss2 = sec_cold.get("misses_delta")
        detail2 = []
        if d_acc2 is not None:
            detail2.append(f"Acc {d_acc2:+.2f}%")
        if d_miss2 is not None:
            detail2.append(i18n.t("overview.card_misses", val=f"{d_miss2:+.1f}"))
        ref_sr2 = sec_cold["recent"].get("sr") or sr_r or sr_b or 4.5
        priorities.append({
            "title": i18n.t("be.coach.prio_cold_title", col=col2),
            "text": i18n.t(
                "be.coach.prio_cold_text",
                detail=", ".join(detail2) or i18n.t("be.coach.prio_cold_fallback"),
                sr=f"{max(1.0, float(ref_sr2) - 0.35):.1f}",
            ),
            "goal": "streams_push" if "stream" in col2 else ("reading_tech" if "tech" in col2 else "aim_control"),
        })

    if len(priorities) < 3 and neglected:
        top_rusty = neglected[0]
        r_col = top_rusty["collection"].lstrip("*")
        priorities.append({
            "title": i18n.t("be.coach.prio_rusty_title", col=r_col, days=int(top_rusty.get("days_idle") or 0)),
            "text": i18n.t("be.coach.prio_rusty_text", col=r_col),
            "goal": "streams_push" if "stream" in r_col else ("reading_tech" if "tech" in r_col else "auto"),
        })

    if len(priorities) < 3:
        priorities.append({
            "title": i18n.t("be.coach.prio_steady_title"),
            "text": i18n.t("be.coach.prio_steady_text"),
            "goal": "auto",
        })

    if len(priorities) < 3:
        priorities.append({
            "title": i18n.t("be.coach.prio_push_title"),
            "text": i18n.t("be.coach.prio_push_text"),
            "goal": "auto",
        })

    return {
        "days": days,
        "window": ov_recent["window"],
        "metrics": {
            "plays": n_r,
            "sessions": int(sess_cnt[0] or 0),
            "hours": round(float(sess_cnt[1] or 0) / 60.0, 1),
            "s_ranks": int(r_stats["s_cnt"] or 0),
            "s_rate": s_rate_r,
            "s_rate_delta": round(s_rate_r - s_rate_b, 1) if (s_rate_r is not None and s_rate_b is not None) else None,
            "avg_misses": miss_r,
            "misses_delta": round(miss_r - miss_b, 1) if (miss_r is not None and miss_b is not None) else None,
            "aim_miss_pct": round(100.0 * aim_m / tot_err_m) if tot_err_m > 0 else None,
            "avg_acc": acc_r,
            "acc_delta": round(acc_r - acc_b, 2) if (acc_r is not None and acc_b is not None) else None,
            "avg_sr": sr_r,
            "sr_delta": round(sr_r - sr_b, 2) if (sr_r is not None and sr_b is not None) else None,
            "avg_ur": ur_r,
            "ur_delta": ur_delta,
            "avg_offset_ms": rs_r.get("avg_offset_ms"),
            "avg_nerve_ratio": rs_r.get("avg_nerve_ratio"),
        },
        "rising": rising,
        "declining": declining,
        "neglected": neglected[:3],
        "priorities": priorities[:3],
    }


def build_session_debrief(conn: sqlite3.Connection, session_id: int | None = None) -> dict[str, Any] | None:
    """Produce a structured coaching debrief for the latest (or specified) gaming session."""
    if session_id is None:
        row = conn.execute(
            "SELECT session_id FROM sessions WHERE plays_count >= 2 ORDER BY started_at DESC LIMIT 1"
        ).fetchone()
        if not row:
            row = conn.execute("SELECT session_id FROM sessions ORDER BY started_at DESC LIMIT 1").fetchone()
        if not row:
            return None
        session_id = int(row["session_id"])

    detail = analytics.get_session_detail(conn, session_id)
    if not detail:
        return None

    sess = detail["session"]
    plays = detail["plays"]

    # Baseline Acc, Misses & UR for comparison
    base_row = conn.execute(
        """
        SELECT AVG(s.acc) AS acc, AVG(COALESCE(s.nmiss, 0)) AS avg_miss,
               AVG(CASE WHEN ra.ur BETWEEN 25 AND 300 THEN ra.ur END) AS ur
        FROM scores s
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.source = 'local'
        """
    ).fetchone()
    base_ur = round(float(base_row["ur"]), 1) if (base_row and base_row["ur"] is not None) else None
    base_acc = round(float(base_row["acc"]), 2) if (base_row and base_row["acc"] is not None) else None
    base_miss = round(float(base_row["avg_miss"]), 1) if (base_row and base_row["avg_miss"] is not None) else None

    sess_avg_miss = round(sum(int(p.get("nmiss") or 0) for p in plays) / max(1, len(plays)), 1) if plays else None
    sess_s_ranks = sum(1 for p in plays if (p.get("grade") or "") in ("S", "SH", "SS", "SSH"))
    sess_s_rate = round(100.0 * sess_s_ranks / max(1, len(plays)), 1) if plays else 0.0

    ur_delta = round(float(sess["avg_ur"]) - base_ur, 1) if (sess.get("avg_ur") is not None and base_ur is not None) else None
    acc_delta = round(float(sess["avg_acc"]) - base_acc, 2) if (sess.get("avg_acc") is not None and base_acc is not None) else None
    miss_delta = round(sess_avg_miss - base_miss, 1) if (sess_avg_miss is not None and base_miss is not None) else None

    # Best play of the session (highest SR weighted by accuracy & low misses)
    best_play = None
    if plays:
        best_play = max(
            plays,
            key=lambda p: (float(p.get("pp") or 0) * 0.02) + float(p.get("star_rating") or 0) * (float(p.get("acc") or 0) / 100.0) - float(p.get("nmiss") or 0) * 0.12,
        )

    # Aggregate replay errors across this session to extract top 3 concrete problem moments
    score_ids = [p["score_id"] for p in plays]
    subtype_counter: Counter[str] = Counter()
    pattern_counter: Counter[str] = Counter()
    moments: list[dict[str, Any]] = []
    plays_by_id = {p["score_id"]: p for p in plays}

    if score_ids:
        ph = ",".join("?" for _ in score_ids)
        ra_rows = conn.execute(
            f"""
            SELECT score_id, ur, aim_misses, tap_misses, aim_ahead_misses, aim_behind_misses,
                   undershoot_misses, overshoot_misses, overstream_misses, understream_misses,
                   error_events_json
            FROM replay_analysis WHERE score_id IN ({ph})
            """,
            score_ids,
        ).fetchall()

        for ra in ra_rows:
            p = plays_by_id.get(ra["score_id"])
            if not p:
                continue
            try:
                evs = json.loads(ra["error_events_json"] or "[]")
            except Exception:
                evs = []
            for ev in evs:
                subtype_counter[ev.get("subtype", "other")] += 1
                pattern_counter[ev.get("pattern", "other")] += 1

            # Pick the most representative error cluster / moment on high-acc runs (chokes/key misses!)
            if evs:
                # Prefer stream/jump misses on good runs (acc >= 94%)
                priority_evs = [e for e in evs if e.get("pattern") in ("stream", "jump", "burst")] or evs
                chosen = priority_evs[0]
                choke_score = float(p.get("acc") or 0) + float(p.get("star_rating") or 0) * 3.0 - len(evs) * 0.5
                moments.append({
                    "score_id": p["score_id"],
                    "md5": p["md5"],
                    "title": p.get("title") or "?",
                    "diff_name": p.get("diff_name") or "",
                    "star_rating": round(float(p.get("star_rating") or 0), 2),
                    "acc": round(float(p.get("acc") or 0), 2),
                    "ur": p.get("ur"),
                    "timestamp": chosen.get("timestamp", "00:00:000"),
                    "pattern": chosen.get("pattern", "other"),
                    "subtype": chosen.get("subtype", ""),
                    "reason_ru": _subtype_label(chosen.get("subtype", "")),
                    "offset_ms": chosen.get("offset_ms"),
                    "_rank": choke_score,
                })

    moments.sort(key=lambda m: m["_rank"], reverse=True)
    top_moments = [{k: v for k, v in m.items() if k != "_rank"} for m in moments[:3]]

    # Build crisp 1-line headline verdict focused on accuracy, cleanliness & difficulty (not UR-only)
    if acc_delta is not None and acc_delta >= 0.7 and (miss_delta is None or miss_delta <= 0.3):
        verdict = i18n.t("be.coach.debrief_strong", delta=f"{acc_delta:.2f}", s_ranks=sess_s_ranks, total=len(plays))
    elif miss_delta is not None and miss_delta <= -1.2:
        verdict = i18n.t("be.coach.debrief_clean", cur=f"{sess_avg_miss:.1f}", delta=f"{abs(miss_delta):.1f}")
    elif (acc_delta is not None and acc_delta <= -1.0) or (miss_delta is not None and miss_delta >= 2.0):
        verdict = i18n.t("be.coach.debrief_tough", acc=f"{(sess.get('avg_acc') or 0):.1f}", misses=f"{sess_avg_miss:.1f}")
    else:
        focus = (sess.get("dominant_collection") or "").lstrip("*") or i18n.t("be.coach.debrief_mixed")
        verdict = i18n.t("be.coach.debrief_steady", plays=sess["plays_count"], focus=focus)

    top_sub = subtype_counter.most_common(1)[0] if subtype_counter else None
    top_pat = pattern_counter.most_common(1)[0] if pattern_counter else None
    takeaways: list[str] = []
    if top_sub:
        takeaways.append(i18n.t("be.coach.takeaway_sub", reason=_subtype_label(top_sub[0]), count=top_sub[1]))
    if top_pat and top_pat[0] != "other":
        takeaways.append(i18n.t("be.coach.takeaway_pat", pattern=top_pat[0], count=top_pat[1]))
    fat_acc = sess.get("fatigue_acc_delta")
    if fat_acc is not None:
        if fat_acc <= -0.8:
            takeaways.append(i18n.t("be.coach.takeaway_fat_drop", delta=f"{abs(fat_acc):.1f}"))
        elif fat_acc >= 0.6:
            takeaways.append(i18n.t("be.coach.takeaway_fat_up", delta=f"{fat_acc:.1f}"))

    # Recent sessions dropdown list (for switching debriefs)
    recent_sessions = [
        dict(r)
        for r in conn.execute(
            "SELECT session_id, started_at, plays_count, duration_min, avg_acc, avg_ur, dominant_collection FROM sessions ORDER BY started_at DESC LIMIT 20"
        ).fetchall()
    ]

    return {
        "session": {**sess, "avg_misses": sess_avg_miss, "s_ranks": sess_s_ranks, "s_rate": sess_s_rate},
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
        "best_play": best_play,
        "top_moments": top_moments,
        "recent_sessions": recent_sessions,
    }


def _ensure_feedback_table(conn: sqlite3.Connection) -> None:
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS workout_feedback (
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
        )
        """
    )


def _load_feedback_profile(conn: sqlite3.Connection, goal: str) -> dict[str, Any]:
    """Load user's liked & disliked beatmaps and feature profiles for preference-aware recommendations."""
    _ensure_feedback_table(conn)
    rows = conn.execute(
        """
        SELECT md5, goal, collection, vote, star_rating, bpm, ar, cs, od, length_ms, creator
        FROM workout_feedback
        ORDER BY updated_at DESC
        """
    ).fetchall()

    votes_for_goal: dict[str, int] = {}
    disliked_md5s: set[str] = set()
    disliked_counts: Counter[str] = Counter()
    liked_feats: list[dict[str, Any]] = []
    disliked_feats: list[dict[str, Any]] = []

    for r in rows:
        md5 = r["md5"]
        v = int(r["vote"])
        g = r["goal"]
        if g == goal:
            votes_for_goal[md5] = v
            if v < 0:
                disliked_md5s.add(md5)
        if v < 0:
            disliked_counts[md5] += 1
        feat = {
            "goal": g,
            "collection": r["collection"] or "",
            "sr": float(r["star_rating"] or 0.0),
            "bpm": float(r["bpm"] or 0.0),
            "ar": float(r["ar"] or 0.0),
            "cs": float(r["cs"] or 0.0),
            "length_ms": float(r["length_ms"] or 0.0),
            "creator": (r["creator"] or "").lower().strip(),
            "same_goal": g == goal,
        }
        if v > 0:
            liked_feats.append(feat)
        elif v < 0 and g == goal:
            disliked_feats.append(feat)

    # Maps disliked in 2+ goals are globally excluded
    for md5, cnt in disliked_counts.items():
        if cnt >= 2:
            disliked_md5s.add(md5)

    return {
        "votes_by_md5": votes_for_goal,
        "disliked_md5s": disliked_md5s,
        "liked_feats": liked_feats[:60],
        "disliked_feats": disliked_feats[:60],
    }


def _preference_score(
    cand: dict[str, Any],
    liked_feats: list[dict[str, Any]],
    disliked_feats: list[dict[str, Any]],
) -> float:
    """Compute similarity boost (+) to liked maps and penalty (-) for disliked map patterns."""
    if not liked_feats and not disliked_feats:
        return 0.0
    col = cand.get("collection_name") or cand.get("collection") or ""
    bpm = float(cand.get("bpm") or 0.0)
    ar = float(cand.get("ar") or 0.0)
    cs = float(cand.get("cs") or 0.0)
    length_ms = float(cand.get("length_ms") or 0.0)
    creator = (cand.get("creator") or "").lower().strip()

    def _sim(f: dict[str, Any]) -> float:
        s = 0.0
        if col and f["collection"] == col:
            s += 1.0
        if bpm > 0 and f["bpm"] > 0:
            diff_bpm = abs(bpm - f["bpm"])
            if diff_bpm <= 12:
                s += 0.9
            elif diff_bpm <= 25:
                s += 0.4
        if ar > 0 and f["ar"] > 0 and abs(ar - f["ar"]) <= 0.4:
            s += 0.45
        if cs > 0 and f["cs"] > 0 and abs(cs - f["cs"]) <= 0.4:
            s += 0.45
        if length_ms > 0 and f["length_ms"] > 0:
            ratio = min(length_ms, f["length_ms"]) / max(length_ms, f["length_ms"])
            if ratio >= 0.72:
                s += 0.35
        if creator and f["creator"] and creator == f["creator"]:
            s += 0.65
        return s * (1.35 if f.get("same_goal") else 0.75)

    boost = 0.0
    if liked_feats:
        sims = sorted((_sim(f) for f in liked_feats), reverse=True)[:4]
        boost = sum(sims) / max(1, len(sims))

    penalty = 0.0
    if disliked_feats:
        psims = sorted((_sim(f) for f in disliked_feats), reverse=True)[:4]
        penalty = (sum(psims) / max(1, len(psims))) * 1.15

    return round(boost - penalty, 3)


def _query_phase_maps(
    conn: sqlite3.Connection,
    collections: list[str],
    sr_lo: float,
    sr_hi: float,
    used: set[str],
    seen_titles: set[str],
    recent_md5s: set[str],
    fb_profile: dict[str, Any],
    wcfg: dict[str, Any],
    rng: random.Random,
    prefer_long: bool = False,
    target_min: float | None = None,
    max_count: int | None = None,
    mods: str = "NM",
) -> list[dict[str, Any]]:
    excluded_cols = set(wcfg.get("excluded_collections") or [])
    active_cols = [c for c in collections if c not in excluded_cols] or collections
    if not active_cols:
        return []
    ph = ",".join("?" for _ in active_cols)
    mods_key, mods_list = pp_mods.normalize_mods(mods)
    is_modded = mods_key != "NM"
    has_dt = "DT" in mods_list

    ar_min, ar_max = wcfg.get("ar_min"), wcfg.get("ar_max")
    cs_min, cs_max = wcfg.get("cs_min"), wcfg.get("cs_max")
    bpm_min, bpm_max = wcfg.get("bpm_min"), wcfg.get("bpm_max")
    len_min_sec, len_max_sec = wcfg.get("len_min_sec"), wcfg.get("len_max_sec")

    # Effective target length range
    eff_len_lo = float(len_min_sec * 1000) if len_min_sec is not None else (180000.0 if prefer_long else (55000.0 if has_dt else 75000.0))
    eff_len_hi = float(len_max_sec * 1000) if len_max_sec is not None else (480000.0 if prefer_long else 270000.0)
    if eff_len_hi < eff_len_lo:
        eff_len_hi = eff_len_lo + 60000.0

    if is_modded:
        wcfg_bounds = {
            "ar_min": ar_min,
            "ar_max": ar_max,
            "cs_min": cs_min,
            "cs_max": cs_max,
            "bpm_min": bpm_min,
            "bpm_max": bpm_max,
            "len_min_s": eff_len_lo / 1000.0,
            "len_max_s": eff_len_hi / 1000.0,
        }
        bnds = pp_mods.reverse_sql_bounds(sr_lo, sr_hi, mods_list, wcfg_bounds)
        sql_sr_lo = float(bnds["base_sr_lo"] or 0.5)
        sql_sr_hi = float(bnds["base_sr_hi"] or 12.0)
        sql_len_lo = float(bnds["base_len_lo"] or (eff_len_lo * (1.4 if has_dt else 1.0)))
        sql_len_hi = float(bnds["base_len_hi"] or (eff_len_hi * (1.55 if has_dt else 1.0)))
        clauses = [
            f"bc.collection_name IN ({ph})",
            "b.star_rating BETWEEN ? AND ?",
            "b.length_ms BETWEEN ? AND ?",
            "b.total_objects >= 150",
        ]
        params: list[Any] = [*active_cols, sql_sr_lo, sql_sr_hi, sql_len_lo, sql_len_hi]
        if bnds["base_ar_lo"] is not None:
            clauses.append("b.ar >= ?")
            params.append(float(bnds["base_ar_lo"]))
        if bnds["base_ar_hi"] is not None:
            clauses.append("b.ar <= ?")
            params.append(float(bnds["base_ar_hi"]))
        if bnds["base_cs_lo"] is not None:
            clauses.append("b.cs >= ?")
            params.append(float(bnds["base_cs_lo"]))
        if bnds["base_cs_hi"] is not None:
            clauses.append("b.cs <= ?")
            params.append(float(bnds["base_cs_hi"]))
        if bnds["base_bpm_lo"] is not None:
            clauses.append("b.bpm >= ?")
            params.append(float(bnds["base_bpm_lo"]))
        if bnds["base_bpm_hi"] is not None:
            clauses.append("b.bpm <= ?")
            params.append(float(bnds["base_bpm_hi"]))
    else:
        clauses = [
            f"bc.collection_name IN ({ph})",
            "b.star_rating BETWEEN ? AND ?",
            "b.length_ms BETWEEN ? AND ?",
            "b.total_objects >= 150",
        ]
        params = [*active_cols, sr_lo, sr_hi, eff_len_lo, eff_len_hi]
        if ar_min is not None:
            clauses.append("b.ar >= ?")
            params.append(float(ar_min))
        if ar_max is not None:
            clauses.append("b.ar <= ?")
            params.append(float(ar_max))
        if cs_min is not None:
            clauses.append("b.cs >= ?")
            params.append(float(cs_min))
        if cs_max is not None:
            clauses.append("b.cs <= ?")
            params.append(float(cs_max))
        if bpm_min is not None:
            clauses.append("b.bpm >= ?")
            params.append(float(bpm_min))
        if bpm_max is not None:
            clauses.append("b.bpm <= ?")
            params.append(float(bpm_max))

    rows = conn.execute(
        f"""
        SELECT DISTINCT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
               b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash, bc.collection_name
        FROM beatmap_collections bc
        JOIN beatmaps b ON b.md5 = bc.md5
        WHERE {' AND '.join(clauses)}
        LIMIT 500
        """,
        params,
    ).fetchall()

    # Fallback: if the user has no `*` skillset collections at all (or none match this phase),
    # pick directly from `beatmaps` by SR / length / AR / CS / BPM so Coach NEVER goes empty!
    if not rows:
        fb_clauses = clauses[1:]
        fb_params = params[len(active_cols):]
        rows = conn.execute(
            f"""
            SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator, b.star_rating,
                   b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                   COALESCE((SELECT bc2.collection_name FROM beatmap_collections bc2
                             WHERE bc2.md5 = b.md5 AND bc2.collection_name LIKE '*%'
                             AND LOWER(bc2.collection_name) NOT LIKE '*coach/%' LIMIT 1), '') AS collection_name
            FROM beatmaps b
            WHERE {' AND '.join(fb_clauses)}
            LIMIT 500
            """,
            fb_params,
        ).fetchall()

    disliked = fb_profile.get("disliked_md5s") or set()
    liked_feats = fb_profile.get("liked_feats") or []
    disliked_feats = fb_profile.get("disliked_feats") or []

    candidates = [
        dict(r) for r in rows
        if r["md5"] not in used and r["md5"] not in disliked and r["md5"] not in recent_md5s
    ]
    if len(candidates) < 4:
        candidates = [
            dict(r) for r in rows
            if r["md5"] not in used and r["md5"] not in disliked
        ]

    # When modded, shortlist top candidates and compute exact modded SR/AR/CS/OD/HP/BPM via rosu-pp-py
    if is_modded and candidates:
        # Pre-rank with slight variety before calling rosu-pp on up to 75 candidates
        pre_ranked: list[tuple[float, dict[str, Any]]] = []
        for c in candidates:
            pref = _preference_score(c, liked_feats, disliked_feats)
            meta_bonus = (0.45 if c["bg_hash"] else 0.0) + (0.25 if (c["online_id"] or 0) > 0 else 0.0)
            pre_ranked.append((pref + meta_bonus + rng.uniform(0.0, 1.5), c))
        pre_ranked.sort(key=lambda x: x[0], reverse=True)
        shortlist = [c for _, c in pre_ranked[:75]]
        mod_map = pp_mods.compute_or_get_mod_stats_batch(conn, shortlist, mods_key, max_compute=75)

        exact_cands: list[dict[str, Any]] = []
        relaxed_cands: list[dict[str, Any]] = []
        for c in shortlist:
            ms = mod_map.get(c["md5"])
            if not ms:
                continue
            eff_sr = float(ms["sr"])
            eff_ar = float(ms["ar"])
            eff_cs = float(ms["cs"])
            eff_bpm = float(ms["bpm"])
            eff_len = float(ms["length_ms"])

            # Check hard user preference filters on effective modded stats
            if ar_min is not None and eff_ar < float(ar_min) - 0.05:
                continue
            if ar_max is not None and eff_ar > float(ar_max) + 0.05:
                continue
            if cs_min is not None and eff_cs < float(cs_min) - 0.05:
                continue
            if cs_max is not None and eff_cs > float(cs_max) + 0.05:
                continue
            if bpm_min is not None and eff_bpm < float(bpm_min) - 1.0:
                continue
            if bpm_max is not None and eff_bpm > float(bpm_max) + 1.0:
                continue
            if eff_len < eff_len_lo - 3000.0 or eff_len > eff_len_hi + 3000.0:
                continue

            enriched = dict(c)
            enriched["_base_stats"] = {
                "sr": round(float(c["star_rating"] or 0.0), 2),
                "bpm": round(float(c["bpm"] or 0.0), 0),
                "ar": round(float(c["ar"] or 0.0), 1),
                "cs": round(float(c["cs"] or 0.0), 1),
                "od": round(float(c["od"] or 0.0), 1),
                "hp": round(float(c["hp"] or 0.0), 1),
                "length_ms": int(round(float(c["length_ms"] or 0.0))),
            }
            enriched["star_rating"] = eff_sr
            enriched["ar"] = eff_ar
            enriched["cs"] = eff_cs
            enriched["od"] = float(ms["od"])
            enriched["hp"] = float(ms["hp"])
            enriched["bpm"] = eff_bpm
            enriched["length_ms"] = eff_len

            if sr_lo <= eff_sr <= sr_hi:
                exact_cands.append(enriched)
            elif (sr_lo - 0.4) <= eff_sr <= (sr_hi + 0.4):
                relaxed_cands.append(enriched)

        candidates = exact_cands if len(exact_cands) >= 3 else (exact_cands + relaxed_cands)

    # Rank by preference similarity + artwork/online bonus + controlled variety jitter
    scored_cands: list[tuple[float, dict[str, Any]]] = []
    for c in candidates:
        pref = _preference_score(c, liked_feats, disliked_feats)
        meta_bonus = (0.45 if c["bg_hash"] else 0.0) + (0.25 if (c["online_id"] or 0) > 0 else 0.0)
        jitter = rng.uniform(0.0, 1.35)
        scored_cands.append((pref + meta_bonus + jitter, c))
    scored_cands.sort(key=lambda x: x[0], reverse=True)

    picked: list[dict[str, Any]] = []
    acc_min = 0.0
    for _, c in scored_cands:
        t_key = (c["title"] or "").lower().strip()
        if t_key in seen_titles:
            continue
        seen_titles.add(t_key)
        used.add(c["md5"])
        dur_m = max(1.0, float(c["length_ms"] or 150000) / 60000.0)
        item: dict[str, Any] = {
            "md5": c["md5"],
            "online_id": c["online_id"],
            "artist": c["artist"],
            "title": c["title"],
            "diff_name": c["diff_name"],
            "star_rating": round(float(c["star_rating"]), 2),
            "bpm": round(float(c["bpm"]), 0),
            "ar": round(float(c["ar"] or 0), 1),
            "cs": round(float(c["cs"] or 0), 1),
            "od": round(float(c["od"] or 0), 1),
            "hp": round(float(c["hp"] or 0), 1),
            "length_ms": int(round(float(c["length_ms"] or 0))),
            "total_objects": int(c["total_objects"] or 0),
            "duration_min": round(dur_m, 1),
            "collection": c["collection_name"],
            "mods": mods_key,
        }
        if c.get("_base_stats"):
            item["base_stats"] = c["_base_stats"]
        picked.append(item)
        acc_min += dur_m + 0.6
        if max_count is not None and len(picked) >= max_count:
            break
        if target_min is not None and acc_min >= target_min and len(picked) >= 2:
            break
    return picked


def _resolve_phase_specs(
    conn: sqlite3.Connection,
    goal: str,
    base_sr: float,
    wcfg: dict[str, Any],
) -> tuple[dict[str, dict[str, Any]], str]:
    cfg = WORKOUT_GOALS[goal]
    excluded_cols = set(wcfg.get("excluded_collections") or [])
    core_cols = list(cfg["core"])
    auto_reason = i18n.t(f"be.coach.goal_{goal}_desc")
    if goal == "auto":
        ov = analytics.get_overview(conn, range_days=30)
        form_all = [f for f in ov.get("form", []) if f["collection"] not in excluded_cols]
        cold = [f["collection"] for f in form_all if f["status"] == "cold"][:2]
        rusty = [f["collection"] for f in ov.get("neglected", []) if f["collection"] not in excluded_cols][:1]
        core_cols = list(dict.fromkeys(cold + rusty))
        if core_cols:
            auto_reason = i18n.t("be.coach.auto_reason", cols=", ".join(c.lstrip("*") for c in core_cols))
        else:
            active_cols = [
                f["collection"]
                for f in sorted(form_all, key=lambda x: int(x.get("recent", {}).get("plays", 0)), reverse=True)
            ][:3]
            core_cols = active_cols or [
                c for c in ("*jumps/wide & geometric", "*streams/bursts", "*skillset/alt") if c not in excluded_cols
            ] or ["*jumps/wide & geometric"]
            auto_reason = i18n.t("be.coach.auto_reason_balanced", cols=", ".join(c.lstrip("*") for c in core_cols))

    is_marathon = goal == "consistency"
    w_lo = max(0.8, base_sr - 1.25)
    w_hi = max(w_lo + 0.45, base_sr - 0.45)
    c_lo = max(0.9, base_sr - 0.55)
    c_hi = max(c_lo + 0.55, base_sr + 0.25)
    p_lo = max(1.1, base_sr + 0.15)
    p_hi = max(p_lo + 0.65, base_sr + 0.95)
    specs = {
        "warmup": {
            "title": i18n.t("be.coach.phase_warmup"),
            "collections": cfg["warmup"],
            "sr_lo": w_lo,
            "sr_hi": w_hi,
            "target_sr": f"{w_lo:.1f}–{w_hi:.1f}",
            "prefer_long": False,
            "dur_frac": 0.25,
        },
        "core": {
            "title": i18n.t("be.coach.phase_core"),
            "collections": core_cols,
            "sr_lo": c_lo,
            "sr_hi": c_hi,
            "target_sr": f"{c_lo:.1f}–{c_hi:.1f}",
            "prefer_long": is_marathon,
            "dur_frac": 0.50,
        },
        "push": {
            "title": i18n.t("be.coach.phase_push"),
            "collections": cfg["push"],
            "sr_lo": p_lo,
            "sr_hi": p_hi,
            "target_sr": f"{p_lo:.1f}–{p_hi:.1f}",
            "prefer_long": is_marathon,
            "dur_frac": 0.25,
        },
    }
    return specs, auto_reason


def generate_workout(
    conn: sqlite3.Connection,
    goal: str = "auto",
    duration_min: int = 45,
    seed: int | None = None,
    mods: str = "NM",
) -> dict[str, Any]:
    """Generate a structured 3-phase workout playlist factoring in user's likes/dislikes, mods & stats."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    mods_key, mods_list = pp_mods.normalize_mods(mods)
    cfg = WORKOUT_GOALS[goal]
    wcfg = get_settings()["workout"]
    rng = random.Random(seed)

    # Calibrate SR range to user's actual recent median SR + user's optional sr_offset
    sr_row = conn.execute(
        """
        SELECT AVG(b.star_rating) AS avg_sr
        FROM (
            SELECT md5 FROM scores WHERE source = 'local' ORDER BY date_utc DESC LIMIT 60
        ) recent
        LEFT JOIN beatmaps b ON b.md5 = recent.md5
        WHERE b.star_rating BETWEEN 0.8 AND 12.0
        """
    ).fetchone()
    raw_sr = float(sr_row["avg_sr"]) if (sr_row and sr_row["avg_sr"]) else 4.5
    sr_offset = float(wcfg.get("sr_offset") or 0.0)
    base_sr = max(1.2, min(11.5, raw_sr + sr_offset))

    specs, auto_reason = _resolve_phase_specs(conn, goal, base_sr, wcfg)
    fb_profile = _load_feedback_profile(conn, goal)

    # Avoid maps played in the last fresh_days so workout feels fresh
    fresh_days = int(wcfg.get("fresh_days", 5))
    recent_md5s: set[str] = set()
    if fresh_days > 0:
        cut_recent = (datetime.now(timezone.utc) - timedelta(days=fresh_days)).isoformat()
        recent_md5s = {
            r["md5"]
            for r in conn.execute("SELECT DISTINCT md5 FROM scores WHERE date_utc >= ?", (cut_recent,)).fetchall()
        }

    used_md5s: set[str] = set()
    seen_titles: set[str] = set()
    dur = max(20, min(120, int(duration_min)))

    phases = []
    all_maps: list[dict[str, Any]] = []
    for pid in ("warmup", "core", "push"):
        sp = specs[pid]
        maps = _query_phase_maps(
            conn,
            collections=sp["collections"],
            sr_lo=sp["sr_lo"],
            sr_hi=sp["sr_hi"],
            used=used_md5s,
            seen_titles=seen_titles,
            recent_md5s=recent_md5s,
            fb_profile=fb_profile,
            wcfg=wcfg,
            rng=rng,
            prefer_long=sp["prefer_long"],
            target_min=dur * sp["dur_frac"],
            mods=mods_key,
        )
        phases.append({"id": pid, "title": sp["title"], "target_sr": sp["target_sr"], "maps": maps})
        all_maps.extend(maps)

    est_min = round(sum(m["duration_min"] + 0.5 for m in all_maps), 0)

    return {
        "goal": goal,
        "goal_label": i18n.t(f"be.coach.goal_{goal}_label"),
        "lang": i18n.get_active_language(),
        "mods": mods_key,
        "mods_list": mods_list,
        "reason": auto_reason,
        "base_sr": round(base_sr, 2),
        "estimated_min": int(est_min),
        "total_maps": len(all_maps),
        "completed_maps": 0,
        "md5s": [m["md5"] for m in all_maps],
        "phases": phases,
    }


def _ensure_active_workouts_table(conn: sqlite3.Connection) -> None:
    conn.execute(
        """
        CREATE TABLE IF NOT EXISTS active_workouts (
            workout_key TEXT PRIMARY KEY,
            created_at TEXT NOT NULL,
            workout_json TEXT NOT NULL
        )
        """
    )


def _ru_misses(n: int) -> str:
    return i18n.plural_misses(n)


def _weighted_percentile(pairs: list[tuple[float, float]], p: float) -> float:
    """Recency-weighted percentile p in [0, 100] over (value, weight) pairs."""
    if not pairs:
        return 0.0
    s = sorted(pairs, key=lambda x: x[0])
    if len(s) == 1:
        return s[0][0]
    total_w = sum(max(1e-6, w) for _, w in s)
    target = (max(0.0, min(100.0, p)) / 100.0) * total_w
    acc_w = 0.0
    prev_val = s[0][0]
    prev_w = 0.0
    for val, w in s:
        w = max(1e-6, w)
        mid = acc_w + w * 0.5
        if mid >= target:
            if acc_w == 0.0:
                return val
            span = max(1e-6, mid - prev_w)
            frac = max(0.0, min(1.0, (target - prev_w) / span))
            return prev_val + (val - prev_val) * frac
        prev_val = val
        prev_w = mid
        acc_w += w
    return s[-1][0]


def _load_challenge_history(conn: sqlite3.Connection) -> list[dict[str, Any]]:
    """Load recent local scores with recency weights, SR, object count, and skillset collections."""
    rows = conn.execute(
        """
        SELECT s.md5, s.date_utc, s.acc, s.nmiss, COALESCE(b.star_rating, 0.0) AS sr,
               COALESCE(b.total_objects, 0) AS total_objects
        FROM scores s
        JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.source = 'local' AND b.star_rating > 0.5
        ORDER BY s.date_utc DESC
        LIMIT 800
        """
    ).fetchall()
    if not rows:
        return []
    md5s = list({r["md5"] for r in rows})
    col_map: dict[str, set[str]] = defaultdict(set)
    ph = ",".join("?" for _ in md5s)
    for cr in conn.execute(
        f"SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({ph})",
        md5s,
    ).fetchall():
        col_map[cr["md5"]].add(cr["collection_name"])

    ref_dt = parse_iso_dt(rows[0]["date_utc"])
    out: list[dict[str, Any]] = []
    for r in rows:
        objs = max(150, int(r["total_objects"] or 500))
        nmiss = max(0, int(r["nmiss"] or 0))
        age_days = max(0.0, (ref_dt - parse_iso_dt(r["date_utc"])).total_seconds() / 86400.0)
        if age_days <= 14.0:
            w = 2.6
        elif age_days <= 45.0:
            w = 1.6
        elif age_days <= 90.0:
            w = 1.0
        else:
            w = 0.6
        out.append({
            "sr": float(r["sr"]),
            "acc": float(r["acc"]),
            "nmiss": nmiss,
            "objects": objs,
            "miss_per_1k": nmiss * 1000.0 / objs,
            "weight": w,
            "collections": col_map.get(r["md5"], set()),
        })
    return out


def _compute_workout_adaptation(
    conn: sqlite3.Connection,
    before_created_at: str,
    challenge_mode: str = "auto",
) -> dict[str, Any]:
    """Compute adaptive difficulty step (-2..+1) from honest completion rate of recent previous workouts.

    Accounts for BOTH completed scores and unpassed live attempts (quits/fails/retries >= 20% progress),
    scans past empty clicked-through workouts, prevents overlapping time windows, and deduplicates maps per day.
    """
    mode = challenge_mode if challenge_mode in ("relaxed", "auto", "strict") else "auto"
    if mode == "relaxed":
        return {
            "adapt_ver": 2,
            "lang": i18n.get_active_language(),
            "mode": "relaxed",
            "step": -1,
            "prev_rate": None,
            "prev_played": 0,
            "prev_completed": 0,
            "label": i18n.t("be.coach.adapt_relaxed"),
        }
    if mode == "strict":
        return {
            "adapt_ver": 2,
            "lang": i18n.get_active_language(),
            "mode": "strict",
            "step": 1,
            "prev_rate": None,
            "prev_played": 0,
            "prev_completed": 0,
            "label": i18n.t("be.coach.adapt_strict"),
        }

    # Scan up to 40 recent past workouts so empty clicked-through presets don't push real workouts out
    prev_rows = conn.execute(
        """
        SELECT workout_key, created_at, workout_json
        FROM active_workouts
        WHERE created_at < ? AND workout_key NOT LIKE 'farm:%'
        ORDER BY created_at DESC
        LIMIT 40
        """,
        (before_created_at,),
    ).fetchall()

    weighted_comp = 0.0
    weighted_played = 0.0
    raw_comp = 0
    raw_played = 0
    used_workouts = 0
    seen_day_md5: set[tuple[str, str]] = set()
    recency_weights = (1.6, 1.25, 1.0, 0.8, 0.65)

    for pr in prev_rows:
        try:
            pw = json.loads(pr["workout_json"])
        except Exception:
            continue
        p_created = str(pr["created_at"] or "")
        w_mods = str(pw.get("mods") or "NM")
        day_key = str(pr["workout_key"] or p_created)[:10]
        maps = [m for ph in (pw.get("phases") or []) for m in (ph.get("maps") or [])]
        md5s = list(dict.fromkeys(m["md5"] for m in maps if m.get("md5")))
        if not md5s:
            continue

        # Bound evaluation window to [p_created, min(before_created_at, p_created + 18h)]
        # so an older workout never steals scores from a newer day's workout
        try:
            end_dt_18 = (parse_iso_dt(p_created) + timedelta(hours=18)).isoformat()
            end_dt = min(end_dt_18, before_created_at) if before_created_at else end_dt_18
        except Exception:
            end_dt = before_created_at

        ph = ",".join("?" for _ in md5s)
        sc_rows = conn.execute(
            f"""
            SELECT md5, acc, nmiss, mods FROM scores
            WHERE source = 'local' AND md5 IN ({ph}) AND date_utc >= ? AND date_utc <= ?
            """,
            (*md5s, p_created, end_dt),
        ).fetchall()
        passes_by_md5: dict[str, list[tuple[float, int]]] = defaultdict(list)
        for sr in sc_rows:
            if not pp_mods.score_matches_mods(sr["mods"], w_mods, allow_harder_for_nm=True):
                continue
            passes_by_md5[sr["md5"]].append((float(sr["acc"] or 0.0), int(sr["nmiss"] or 0)))

        # Also check live_attempts so quits/fails/retries (>= 20% progress) count as attempted-not-completed
        attempted_md5s: set[str] = set(passes_by_md5.keys())
        try:
            la_rows = conn.execute(
                f"""
                SELECT md5, outcome, progress_pct, live_acc, misses, mods FROM live_attempts
                WHERE md5 IN ({ph}) AND started_at >= ? AND started_at <= ?
                  AND (outcome = 'pass' OR progress_pct >= 20.0)
                """,
                (*md5s, p_created, end_dt),
            ).fetchall()
            for la in la_rows:
                if not pp_mods.score_matches_mods(la["mods"], w_mods, allow_harder_for_nm=True):
                    continue
                attempted_md5s.add(la["md5"])
                if la["outcome"] == "pass" and not passes_by_md5.get(la["md5"]):
                    passes_by_md5[la["md5"]].append((float(la["live_acc"] or 0.0), int(la["misses"] or 0)))
        except Exception:
            pass

        w_played = 0
        w_comp = 0
        for m in maps:
            md5 = m.get("md5") or ""
            if not md5 or md5 not in attempted_md5s:
                continue
            if (day_key, md5) in seen_day_md5:
                continue
            seen_day_md5.add((day_key, md5))
            w_played += 1
            ch = m.get("challenge") or {}
            t_acc = float(ch.get("target_acc") or 97.5)
            t_miss = int(ch.get("max_misses") if ch.get("max_misses") is not None else 4)
            if any(a >= t_acc and nm <= t_miss for a, nm in passes_by_md5.get(md5, ())):
                w_comp += 1

        if w_played >= 1:
            recency_w = recency_weights[min(used_workouts, len(recency_weights) - 1)]
            weighted_played += w_played * recency_w
            weighted_comp += w_comp * recency_w
            raw_played += w_played
            raw_comp += w_comp
            used_workouts += 1
            if used_workouts >= 5 or raw_played >= 24:
                break

    if raw_played < 4 or weighted_played <= 0:
        lbl = (
            i18n.t("be.coach.adapt_few", comp=raw_comp, played=raw_played)
            if raw_played > 0
            else i18n.t("be.coach.adapt_default")
        )
        return {
            "adapt_ver": 2,
            "lang": i18n.get_active_language(),
            "mode": "auto",
            "step": 0,
            "prev_rate": round(100.0 * raw_comp / raw_played) if raw_played > 0 else None,
            "prev_played": raw_played,
            "prev_completed": raw_comp,
            "label": lbl,
        }

    rate = weighted_comp / weighted_played
    rate_pct = round(rate * 100.0)
    if rate < 0.30:
        step = -2
        lbl = i18n.t("be.coach.adapt_softer2", pct=rate_pct, comp=raw_comp, played=raw_played)
    elif rate < 0.50:
        step = -1
        lbl = i18n.t("be.coach.adapt_softer1", pct=rate_pct, comp=raw_comp, played=raw_played)
    elif rate > 0.80 and raw_played >= 6:
        step = 1
        lbl = i18n.t("be.coach.adapt_harder1", pct=rate_pct, comp=raw_comp, played=raw_played)
    else:
        step = 0
        lbl = i18n.t("be.coach.adapt_optimal", pct=rate_pct, comp=raw_comp, played=raw_played)

    return {
        "adapt_ver": 2,
        "lang": i18n.get_active_language(),
        "mode": "auto",
        "step": step,
        "prev_rate": rate_pct,
        "prev_played": raw_played,
        "prev_completed": raw_comp,
        "label": lbl,
    }


def _build_map_challenge(
    phase_id: str,
    m: dict[str, Any],
    base_sr: float,
    history: list[dict[str, Any]],
    prev_best: dict[str, Any] | None = None,
    adaptation: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Calibrate per-map target accuracy & miss limit from recency-weighted player history,
    sightread/warmup realistic percentiles, object count, and adaptive feedback from previous workouts."""
    sr = float(m.get("star_rating") or base_sr)
    col = m.get("collection") or ""
    col_clean = col.lstrip("*")
    obj_cnt = max(150, int(m.get("total_objects") or 0) or int(round(float(m.get("duration_min") or 2.0) * 320)))
    adapt = adaptation or {"mode": "auto", "step": 0, "label": i18n.t("be.coach.adapt_default")}
    step = int(adapt.get("step") or 0)

    # Select best matching sample from player's own score history
    sample: list[dict[str, Any]] = []
    basis_scope = ""
    if col:
        s1 = [h for h in history if col in h["collections"] and abs(h["sr"] - sr) <= 0.45]
        if len(s1) >= 12:
            sample = s1
            basis_scope = i18n.t("be.coach.basis_col", n=len(s1), col=col_clean, lo=f"{max(1.0, sr - 0.45):.1f}", hi=f"{sr + 0.45:.1f}")
        else:
            s2 = [h for h in history if col in h["collections"] and abs(h["sr"] - sr) <= 0.85]
            if len(s2) >= 10:
                sample = s2
                basis_scope = i18n.t("be.coach.basis_col", n=len(s2), col=col_clean, lo=f"{max(1.0, sr - 0.85):.1f}", hi=f"{sr + 0.85:.1f}")

    if not sample:
        s3 = [h for h in history if abs(h["sr"] - sr) <= 0.35]
        if len(s3) >= 15:
            sample = s3
            basis_scope = i18n.t("be.coach.basis_sr", n=len(s3), lo=f"{max(1.0, sr - 0.35):.1f}", hi=f"{sr + 0.35:.1f}")
        else:
            s4 = [h for h in history if abs(h["sr"] - sr) <= 0.75]
            if len(s4) >= 8:
                sample = s4
                basis_scope = i18n.t("be.coach.basis_sr", n=len(s4), lo=f"{max(1.0, sr - 0.75):.1f}", hi=f"{sr + 0.75:.1f}")

    # Sightread- & cold-hand-calibrated percentiles (targeting ~55-70% completion on solid effort):
    # - warmup: cold hands -> comfortable entry (acc p35 - 0.2%, miss p58, acc cap 98.8%)
    # - core: solid sightread run (acc p48, miss p50)
    # - push: hold control on harder maps (acc p40, miss p56)
    phase_cfg = {
        "warmup": (35.0, 58.0, -0.20, 98.8, "clean_warmup"),
        "core": (48.0, 50.0, 0.0, 99.1, "core_target"),
        "push": (40.0, 56.0, -0.15, 98.6, "push_hold"),
    }
    p_acc, p_miss, acc_bias, acc_cap, kind = phase_cfg.get(phase_id, (48.0, 50.0, 0.0, 99.1, "core_target"))

    # Apply adaptive step (-2..+1) from past workouts / user strictness setting
    acc_step_delta = step * 0.35
    miss_mult = max(0.75, min(1.45, 1.0 - step * 0.18))

    if sample:
        acc_pairs = [(h["acc"], h["weight"]) for h in sample]
        rate_pairs = [(h["miss_per_1k"], h["weight"]) for h in sample]
        med_acc = round(_weighted_percentile(acc_pairs, 50.0), 2)
        med_rate = round(_weighted_percentile(rate_pairs, 50.0), 1)
        raw_acc = _weighted_percentile(acc_pairs, p_acc) + acc_bias + acc_step_delta
        raw_rate = _weighted_percentile(rate_pairs, p_miss) * miss_mult
        target_acc = round(min(acc_cap, max(90.0, raw_acc)), 1)
        expected_misses = raw_rate * (obj_cnt / 1000.0)
        max_misses = max(0, int(round(expected_misses)))
        if phase_id == "warmup" and max_misses == 0 and med_rate >= 1.5:
            max_misses = 1
        elif phase_id == "warmup" and max_misses < 2 and obj_cnt >= 450 and med_rate >= 3.5:
            max_misses = 2
        elif phase_id == "push" and max_misses < 3 and sr >= base_sr + 0.25:
            max_misses = 3
        basis = i18n.t("be.coach.basis_detail", scope=basis_scope, acc=f"{med_acc:.1f}", rate=f"{med_rate:.1f}", objs=obj_cnt)
    else:
        sr_diff = sr - base_sr
        med_acc = 96.5
        med_rate = 6.0
        target_acc = round(min(98.4, max(92.0, 96.2 - max(0.0, sr_diff) * 1.1 + acc_step_delta)), 1)
        max_misses = max(1, int(round(6.0 * miss_mult * (obj_cnt / 1000.0))))
        basis = i18n.t("be.coach.basis_low", objs=obj_cnt)

    if prev_best:
        pb_acc = float(prev_best.get("acc") or 0.0)
        pb_miss = int(prev_best.get("nmiss") or 0)
        if phase_id == "core" and (pb_miss >= 2 or pb_acc < 98.5):
            new_acc = round(min(99.3, max(target_acc, pb_acc + 0.15)), 1) if pb_acc >= target_acc - 0.1 else target_acc
            new_miss = min(max_misses, max(0, pb_miss - 1)) if (pb_miss > 0 and pb_miss <= max_misses) else max_misses
            if new_acc != target_acc or new_miss != max_misses:
                target_acc, max_misses = new_acc, new_miss
                kind = "pb_beat"
                basis += i18n.t("be.coach.basis_pb", acc=f"{pb_acc:.1f}", misses=_ru_misses(pb_miss))
        elif phase_id == "warmup" and pb_acc >= target_acc and pb_miss <= max_misses:
            target_acc = round(min(99.0, pb_acc + 0.1), 1)
            max_misses = min(max_misses, pb_miss)

    if max_misses == 0:
        miss_txt = i18n.t("be.coach.goal_fc")
    else:
        word = i18n.t("be.coach.goal_miss_word_1") if max_misses == 1 else i18n.t("be.coach.goal_miss_word_n")
        miss_txt = i18n.t("be.coach.goal_max_misses", n=max_misses, word=word)
    label = f"≥{target_acc:.1f}%, {miss_txt}"
    return {
        "algo_ver": 4,
        "lang": i18n.get_active_language(),
        "challenge_mode": adapt.get("mode", "auto"),
        "adapt_step": step,
        "adapt_label": adapt.get("label", ""),
        "target_acc": target_acc,
        "max_misses": max_misses,
        "label": label,
        "kind": kind,
        "basis": basis,
        "sample_size": len(sample),
        "sample_med_acc": med_acc,
        "sample_miss_per_1k": med_rate,
        "total_objects": obj_cnt,
        "prev_best": prev_best,
    }


def _annotate_workout_progress(
    conn: sqlite3.Connection,
    workout: dict[str, Any],
    created_at: str,
    workout_key: str | None = None,
) -> dict[str, Any]:
    """Attach adaptive data-driven per-map challenges and evaluate played attempts."""
    md5s = workout.get("md5s") or []
    mods_key, mods_list = pp_mods.normalize_mods(workout.get("mods") or "NM")
    workout["mods"] = mods_key
    workout["mods_list"] = mods_list
    is_modded = mods_key != "NM"
    attempts_by_md5: dict[str, list[dict[str, Any]]] = defaultdict(list)
    prev_best_by_md5: dict[str, dict[str, Any]] = {}
    bm_meta: dict[str, dict[str, Any]] = {}

    wcfg = get_settings()["workout"]
    challenge_mode = wcfg.get("challenge_mode") or "auto"
    base_sr = float(workout.get("base_sr") or 6.0)
    history: list[dict[str, Any]] | None = None

    active_lang = i18n.get_active_language()
    lang_changed = workout.get("lang") != active_lang
    if lang_changed:
        g = workout.get("goal") or "auto"
        workout["lang"] = active_lang
        workout["goal_label"] = i18n.t(f"be.coach.goal_{g}_label")
        if g == "auto":
            _, workout["reason"] = _resolve_phase_specs(conn, g, base_sr, wcfg)
        else:
            workout["reason"] = i18n.t(f"be.coach.goal_{g}_desc")

    challenges_changed = lang_changed
    adaptation = workout.get("adaptation")
    if (
        not isinstance(adaptation, dict)
        or adaptation.get("mode") != challenge_mode
        or adaptation.get("adapt_ver") != 2
        or adaptation.get("lang") != active_lang
    ):
        adaptation = _compute_workout_adaptation(conn, created_at, challenge_mode=challenge_mode)
        workout["adaptation"] = adaptation
        challenges_changed = True
    elif isinstance(adaptation.get("label"), str) and "\u00b7" in adaptation["label"]:
        adaptation["label"] = adaptation["label"].replace(" \u00b7 ", ", ").replace("\u00b7", ",")
        workout["adaptation"] = adaptation
        challenges_changed = True

    if md5s:
        ph = ",".join("?" for _ in md5s)
        for br in conn.execute(
            f"SELECT md5, ar, cs, od, hp, bpm, star_rating, length_ms, total_objects FROM beatmaps WHERE md5 IN ({ph})",
            md5s,
        ).fetchall():
            bm_meta[br["md5"]] = {
                "ar": round(float(br["ar"] or 0), 1),
                "cs": round(float(br["cs"] or 0), 1),
                "od": round(float(br["od"] or 0), 1),
                "hp": round(float(br["hp"] or 0), 1),
                "length_ms": int(round(float(br["length_ms"] or 0))),
                "total_objects": int(br["total_objects"] or 0),
            }

        # Historical personal best BEFORE this workout started
        for pb in conn.execute(
            f"""
            SELECT md5, acc, grade, nmiss
            FROM scores
            WHERE source = 'local' AND md5 IN ({ph}) AND date_utc < ?
            ORDER BY acc DESC, nmiss ASC
            """,
            (*md5s, created_at),
        ).fetchall():
            if pb["md5"] not in prev_best_by_md5:
                prev_best_by_md5[pb["md5"]] = {
                    "acc": round(float(pb["acc"] or 0), 2),
                    "grade": pb["grade"] or "A",
                    "nmiss": int(pb["nmiss"] or 0),
                }

        # All scores on these maps AFTER workout creation (filtered by requested mods)
        rows = conn.execute(
            f"""
            SELECT s.md5, s.score_id, s.acc, s.grade, s.nmiss, s.mods, s.date_utc, ra.ur
            FROM scores s
            LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
            WHERE s.source = 'local' AND s.md5 IN ({ph}) AND s.date_utc >= ?
            ORDER BY s.date_utc DESC
            """,
            (*md5s, created_at),
        ).fetchall()
        for r in rows:
            if not pp_mods.score_matches_mods(r["mods"], mods_key, allow_harder_for_nm=True):
                continue
            attempts_by_md5[r["md5"]].append({
                "score_id": r["score_id"],
                "acc": round(float(r["acc"] or 0), 2),
                "grade": r["grade"] or "A",
                "nmiss": int(r["nmiss"] or 0),
                "mods": r["mods"] or "NM",
                "ur": round(float(r["ur"]), 1) if r["ur"] is not None else None,
            })

        # Fallback to live_attempts passes if realm sync hasn't landed yet
        la_rows = conn.execute(
            f"""
            SELECT md5, mods, live_acc, live_ur, misses
            FROM live_attempts
            WHERE outcome = 'pass' AND md5 IN ({ph}) AND started_at >= ?
            ORDER BY id DESC
            """,
            (*md5s, created_at),
        ).fetchall()
        for r in la_rows:
            if not pp_mods.score_matches_mods(r["mods"], mods_key, allow_harder_for_nm=True):
                continue
            if not attempts_by_md5.get(r["md5"]):
                attempts_by_md5[r["md5"]].append({
                    "score_id": None,
                    "acc": round(float(r["live_acc"] or 0), 2),
                    "grade": "PASS",
                    "nmiss": int(r["misses"] or 0),
                    "mods": r["mods"] or "NM",
                    "ur": round(float(r["live_ur"]), 1) if r["live_ur"] is not None else None,
                })

    completed = 0
    played_cnt = 0
    fb_votes = _load_feedback_profile(conn, workout.get("goal") or "auto")["votes_by_md5"]
    for ph_obj in workout.get("phases") or []:
        ph_id = ph_obj.get("id") or "core"
        if ph_id in ("warmup", "core", "push"):
            ph_obj["title"] = i18n.t(f"be.coach.phase_{ph_id}")
        if isinstance(ph_obj.get("target_sr"), str) and "\u2605" in ph_obj["target_sr"]:
            ph_obj["target_sr"] = ph_obj["target_sr"].replace("\u2605", "").strip()
            challenges_changed = True
        for m in ph_obj.get("maps") or []:
            meta = bm_meta.get(m["md5"])
            if meta:
                if not is_modded:
                    m.setdefault("ar", meta["ar"])
                    m.setdefault("cs", meta["cs"])
                    m["od"] = meta["od"]
                    m["hp"] = meta["hp"]
                    if meta.get("length_ms"):
                        m["length_ms"] = meta["length_ms"]
                else:
                    m.setdefault("ar", meta["ar"])
                    m.setdefault("cs", meta["cs"])
                    m.setdefault("od", meta["od"])
                    m.setdefault("hp", meta["hp"])
                    if not m.get("length_ms") and meta.get("length_ms"):
                        m["length_ms"] = meta["length_ms"]
                if meta.get("total_objects"):
                    m["total_objects"] = meta["total_objects"]
            m.setdefault("mods", mods_key)
            m["vote"] = fb_votes.get(m["md5"], 0)

            # Compute data-driven v4 adaptive challenge (recomputes if mode or language changed)
            ch = m.get("challenge")
            if not ch or ch.get("algo_ver") != 4 or ch.get("challenge_mode") != challenge_mode or ch.get("lang") != active_lang:
                if history is None:
                    history = _load_challenge_history(conn)
                ch = _build_map_challenge(
                    ph_id, m, base_sr, history, prev_best_by_md5.get(m["md5"]), adaptation=adaptation
                )
                m["challenge"] = ch
                challenges_changed = True
            elif isinstance(ch.get("adapt_label"), str) and "\u00b7" in ch["adapt_label"]:
                ch["adapt_label"] = ch["adapt_label"].replace(" \u00b7 ", ", ").replace("\u00b7", ",")
                challenges_changed = True

            t_acc = float(ch["target_acc"])
            max_m = int(ch["max_misses"])
            atts = attempts_by_md5.get(m["md5"]) or []

            if not atts:
                m["status"] = "pending"
                m["played"] = False
                m["challenge_passed"] = False
                m["play_result"] = None
                m["gap_text"] = None
                continue

            played_cnt += 1
            # Prefer the best attempt that satisfies the challenge; otherwise the closest attempt
            passing = [a for a in atts if a["acc"] >= t_acc and a["nmiss"] <= max_m]
            if passing:
                best = max(passing, key=lambda a: (a["acc"], -a["nmiss"]))
                m["status"] = "completed"
                m["played"] = True
                m["challenge_passed"] = True
                m["play_result"] = best
                m["gap_text"] = None
                completed += 1
            else:
                best = max(atts, key=lambda a: a["acc"] - a["nmiss"] * 0.6)
                gaps = []
                if best["acc"] < t_acc:
                    gaps.append(i18n.t("be.coach.gap_acc", delta=f"{t_acc - best['acc']:.1f}"))
                if best["nmiss"] > max_m:
                    diff_m = best["nmiss"] - max_m
                    gaps.append(i18n.t("be.coach.gap_misses", misses=_ru_misses(diff_m)))
                m["status"] = "attempted"
                m["played"] = True
                m["challenge_passed"] = False
                m["play_result"] = best
                m["gap_text"] = i18n.t("be.coach.gap_need", gaps=i18n.t("be.coach.gap_and").join(gaps)) if gaps else None

    workout["completed_maps"] = completed
    workout["played_maps"] = played_cnt
    workout["total_maps"] = sum(len(ph.get("maps") or []) for ph in (workout.get("phases") or []))
    workout["md5s"] = [m["md5"] for ph in (workout.get("phases") or []) for m in (ph.get("maps") or [])]
    workout["estimated_min"] = int(round(sum((m.get("duration_min") or 2.0) + 0.5 for ph in (workout.get("phases") or []) for m in (ph.get("maps") or [])), 0))
    workout["created_at"] = created_at
    workout["export_collection_name"] = wcfg.get("export_collection_name") or "*coach/today"
    workout["highlight"] = {
        "warn_ar_below": wcfg.get("warn_ar_below"),
        "warn_cs_above": wcfg.get("warn_cs_above"),
        "warn_cs_below": wcfg.get("warn_cs_below"),
    }
    # Persist upgraded challenges & adaptation back into active_workouts so future workouts can evaluate our completion rate
    if challenges_changed and workout_key:
        try:
            with conn:
                conn.execute(
                    "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                    (json.dumps(workout, ensure_ascii=False), workout_key),
                )
        except Exception:
            pass
    return workout


def _workout_storage_key(today_local: str, goal: str, dur: int, mods_key: str) -> str:
    return f"{today_local}:{goal}:{dur}" if mods_key == "NM" else f"{today_local}:{goal}:{dur}:{mods_key}"


def record_workout_feedback(
    conn: sqlite3.Connection,
    md5: str,
    goal: str = "auto",
    duration_min: int = 45,
    vote: int = 1,
    collection: str = "",
    mods: str = "NM",
) -> dict[str, Any]:
    """Record like (+1), dislike (-1), or clear (0) for a workout map.
    Dislike immediately removes the map from today's active workout and influences future picks."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    mods_key, _ = pp_mods.normalize_mods(mods)
    dur = max(20, min(120, int(duration_min)))
    _ensure_feedback_table(conn)
    _ensure_active_workouts_table(conn)

    now_iso = datetime.now(timezone.utc).isoformat()
    existing = conn.execute(
        "SELECT vote FROM workout_feedback WHERE md5 = ? AND goal = ?",
        (md5, goal),
    ).fetchone()
    # Clicking like again toggles it off cleanly
    final_vote = 0 if (vote == 1 and existing and int(existing["vote"]) == 1) else int(vote)

    if final_vote == 0:
        with conn:
            conn.execute("DELETE FROM workout_feedback WHERE md5 = ? AND goal = ?", (md5, goal))
    else:
        bm = conn.execute(
            "SELECT star_rating, bpm, ar, cs, od, length_ms, creator FROM beatmaps WHERE md5 = ?",
            (md5,),
        ).fetchone()
        with conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO workout_feedback (
                    md5, goal, collection, vote, star_rating, bpm, ar, cs, od, length_ms, creator, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    md5,
                    goal,
                    collection or "",
                    1 if final_vote > 0 else -1,
                    float(bm["star_rating"] or 0.0) if bm else 0.0,
                    float(bm["bpm"] or 0.0) if bm else 0.0,
                    float(bm["ar"] or 0.0) if bm else 0.0,
                    float(bm["cs"] or 0.0) if bm else 0.0,
                    float(bm["od"] or 0.0) if bm else 0.0,
                    float(bm["length_ms"] or 0.0) if bm else 0.0,
                    str(bm["creator"] or "") if bm else "",
                    now_iso,
                ),
            )

    today_local = datetime.now().date().isoformat()
    wkey = _workout_storage_key(today_local, goal, dur, mods_key)
    row = conn.execute(
        "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
        (wkey,),
    ).fetchone()

    removed = False
    if row and final_vote < 0:
        saved = json.loads(row["workout_json"])
        for ph_obj in saved.get("phases") or []:
            before_n = len(ph_obj.get("maps") or [])
            ph_obj["maps"] = [m for m in (ph_obj.get("maps") or []) if m.get("md5") != md5]
            if len(ph_obj["maps"]) < before_n:
                removed = True
        saved["md5s"] = [m["md5"] for ph in (saved.get("phases") or []) for m in (ph.get("maps") or [])]
        saved["total_maps"] = len(saved["md5s"])
        with conn:
            conn.execute(
                "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                (json.dumps(saved, ensure_ascii=False), wkey),
            )

    workout = get_or_create_workout(conn, goal=goal, duration_min=dur, refresh=False, mods=mods_key)
    return {"ok": True, "vote": final_vote, "removed": removed, "workout": workout}


def expand_workout_pool(
    conn: sqlite3.Connection,
    goal: str = "auto",
    duration_min: int = 45,
    phase_id: str | None = None,
    count: int = 2,
    mods: str = "NM",
) -> dict[str, Any]:
    """Append additional fresh maps to today's workout without touching existing maps or progress."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    mods_key, _ = pp_mods.normalize_mods(mods)
    dur = max(20, min(120, int(duration_min)))
    cnt = max(1, min(6, int(count)))

    workout = get_or_create_workout(conn, goal=goal, duration_min=dur, refresh=False, mods=mods_key)
    today_local = datetime.now().date().isoformat()
    wkey = _workout_storage_key(today_local, goal, dur, mods_key)
    row = conn.execute(
        "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
        (wkey,),
    ).fetchone()
    if not row:
        return {"ok": True, "added": 0, "workout": workout}

    saved = json.loads(row["workout_json"])
    created_at = row["created_at"]
    wcfg = get_settings()["workout"]
    base_sr = float(saved.get("base_sr") or 6.0)
    specs, _ = _resolve_phase_specs(conn, goal, base_sr, wcfg)
    fb_profile = _load_feedback_profile(conn, goal)

    used_md5s = {m["md5"] for ph in (saved.get("phases") or []) for m in (ph.get("maps") or []) if m.get("md5")}
    seen_titles = {(m.get("title") or "").lower().strip() for ph in (saved.get("phases") or []) for m in (ph.get("maps") or [])}

    fresh_days = int(wcfg.get("fresh_days", 5))
    recent_md5s: set[str] = set()
    if fresh_days > 0:
        cut_recent = (datetime.now(timezone.utc) - timedelta(days=fresh_days)).isoformat()
        recent_md5s = {
            r["md5"]
            for r in conn.execute("SELECT DISTINCT md5 FROM scores WHERE date_utc >= ?", (cut_recent,)).fetchall()
        }

    rng = random.Random()
    target_phases = [phase_id] if phase_id in ("warmup", "core", "push") else ["warmup", "core", "push"]
    per_phase_cnt = cnt if phase_id in ("warmup", "core", "push") else max(1, cnt // 2)

    added_total = 0
    for ph_obj in saved.get("phases") or []:
        pid = ph_obj.get("id")
        if pid not in target_phases or pid not in specs:
            continue
        sp = specs[pid]
        new_maps = _query_phase_maps(
            conn,
            collections=sp["collections"],
            sr_lo=sp["sr_lo"],
            sr_hi=sp["sr_hi"],
            used=used_md5s,
            seen_titles=seen_titles,
            recent_md5s=recent_md5s,
            fb_profile=fb_profile,
            wcfg=wcfg,
            rng=rng,
            prefer_long=sp["prefer_long"],
            max_count=per_phase_cnt,
            mods=mods_key,
        )
        if new_maps:
            ph_obj["maps"] = list(ph_obj.get("maps") or []) + new_maps
            added_total += len(new_maps)

    saved["md5s"] = [m["md5"] for ph in (saved.get("phases") or []) for m in (ph.get("maps") or [])]
    saved["total_maps"] = len(saved["md5s"])
    annotated = _annotate_workout_progress(conn, saved, created_at, workout_key=wkey)
    with conn:
        conn.execute(
            "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
            (json.dumps(annotated, ensure_ascii=False), wkey),
        )
    return {"ok": True, "added": added_total, "workout": annotated}


def get_or_create_workout(
    conn: sqlite3.Connection,
    goal: str = "auto",
    duration_min: int = 45,
    refresh: bool = False,
    seed: int | None = None,
    mods: str = "NM",
) -> dict[str, Any]:
    """Return today's pinned workout for (goal, duration_min, mods), marking played maps instead of reshuffling."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    mods_key, _ = pp_mods.normalize_mods(mods)
    dur = max(20, min(120, int(duration_min)))
    _ensure_active_workouts_table(conn)

    today_local = datetime.now().date().isoformat()
    wkey = _workout_storage_key(today_local, goal, dur, mods_key)

    if not refresh and seed is None:
        row = conn.execute(
            "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
            (wkey,),
        ).fetchone()
        if row:
            try:
                saved = json.loads(row["workout_json"])
                saved_cnt = sum(len(ph.get("maps") or []) for ph in (saved.get("phases") or []))
                if saved_cnt > 0:
                    return _annotate_workout_progress(conn, saved, row["created_at"], workout_key=wkey)
            except Exception:
                pass

    workout = generate_workout(conn, goal=goal, duration_min=dur, seed=seed, mods=mods_key)
    now_utc = datetime.now(timezone.utc).isoformat()
    annotated = _annotate_workout_progress(conn, workout, now_utc, workout_key=None)
    if seed is None and int(annotated.get("total_maps") or 0) > 0:
        with conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json)
                VALUES (?, ?, ?)
                """,
                (wkey, now_utc, json.dumps(annotated, ensure_ascii=False)),
            )
    return annotated


def export_collection_to_realm(
    md5s: list[str],
    collection_name: str | None = None,
    realm_path: Path | None = None,
) -> dict[str, Any]:
    """Safely upsert `*coach/today` into osu!lazer's client.realm (requires osu!lazer to be closed, creates backup)."""
    cname = (collection_name or get_settings()["workout"].get("export_collection_name") or "*coach/today").strip() or "*coach/today"
    rpath = realm_path if realm_path is not None else get_client_realm_path()
    if not md5s:
        return {"ok": False, "error": i18n.t("be.coach.export_empty")}
    if not rpath.exists():
        return {"ok": False, "error": i18n.t("be.coach.export_no_realm", path=rpath)}
    if not REALM_BRIDGE_BIN.exists():
        return {"ok": False, "error": i18n.t("be.coach.export_no_bridge")}

    if is_osu_lazer_running():
        return {
            "ok": False,
            "osu_running": True,
            "error": i18n.t("be.coach.export_osu_running", collection=cname),
        }

    # Always create a backup right before mutating client.realm
    backup_path = rpath.with_name("client.realm.coach_bak")
    shutil.copy2(rpath, backup_path)

    with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False, encoding="utf-8") as tf:
        json.dump(list(dict.fromkeys(md5s)), tf)
        json_path = tf.name

    try:
        proc = subprocess.run(
            [str(REALM_BRIDGE_BIN), "upsert-collection", str(rpath), cname, json_path],
            capture_output=True,
            text=True,
            timeout=25,
            **platform_utils.popen_hidden_kwargs(),
        )
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout or "").strip()
            return {"ok": False, "error": i18n.t("be.coach.export_realm_err", err=err)}
        return {
            "ok": True,
            "collection": cname,
            "maps_count": len(dict.fromkeys(md5s)),
            "backup": str(backup_path),
            "message": proc.stdout.strip(),
        }
    finally:
        try:
            os.unlink(json_path)
        except OSError:
            pass


def save_coach_report(conn: sqlite3.Connection, report_type: str, summary_md: str, metrics: dict[str, Any]) -> int:
    now = datetime.now(timezone.utc).isoformat()
    with conn:
        cur = conn.execute(
            """
            INSERT INTO coach_reports (created_at, report_type, summary_md, metrics_json)
            VALUES (?, ?, ?, ?)
            """,
            (now, report_type, summary_md, json.dumps(metrics, ensure_ascii=False)),
        )
        return int(cur.lastrowid or 0)
