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

from . import analytics
from .config import REALM_BRIDGE_BIN
from .settings import get_client_realm_path, get_settings
from .sync import parse_iso_dt

WORKOUT_GOALS: dict[str, dict[str, Any]] = {
    "auto": {
        "label": "Умный подбор",
        "desc": "Коуч сам подбирает карты под твои просевшие скиллсеты и главные ошибки.",
        "warmup": ["*streams/flow aim", "*jumps/wide & geometric", "*streams/bursts"],
        "core": [],  # dynamically resolved from cold/weak skillsets
        "push": ["*streams/spaced streams", "*jumps/cross-screen", "*streams/stamina"],
    },
    "aim_control": {
        "label": "Aim Control (против Aim Ahead)",
        "desc": "Учит доводить курсор до конца и не уводить его раньше клика.",
        "warmup": ["*jumps/linear", "*jumps/wide & geometric"],
        "core": ["*tech/aim control", "*tech/slider tech", "*jumps/sharp"],
        "push": ["*jumps/cross-screen", "*jumps/sharp"],
    },
    "streams_push": {
        "label": "Стримы и Stamina",
        "desc": "Закрепление flow aim, спейсинга и выносливости на длинных стримах.",
        "warmup": ["*streams/bursts", "*streams/flow aim"],
        "core": ["*streams/flow aim", "*streams/stamina"],
        "push": ["*streams/spaced streams", "*streams/stamina"],
    },
    "speed_up": {
        "label": "Разгон Speed (205+ BPM)",
        "desc": "Плавный выход на высокий BPM через быстрые бёрсты, катстримы и спид.",
        "warmup": ["*streams/bursts", "*skillset/alt"],
        "core": ["*streams/cutstreams", "*streams/speed"],
        "push": ["*streams/speed", "*streams/stamina"],
    },
    "consistency": {
        "label": "Марафоны и нервы",
        "desc": "Длинные карты 4–6+ минут на стабильность точности и контроль концовок.",
        "warmup": ["*streams/flow aim", "*jumps/stamina"],
        "core": ["*consistency/marathon", "*jumps/stamina"],
        "push": ["*consistency/marathon", "*streams/spaced streams"],
    },
    "reading_tech": {
        "label": "Tech и Reading",
        "desc": "Подтягиваем главные зоны роста профиля: слайдертек, фингер-контроль и чтение.",
        "warmup": ["*skillset/reading", "*tech/finger control"],
        "core": ["*tech/slider tech", "*tech/finger control", "*tech/aim control"],
        "push": ["*tech/slider tech", "*skillset/reading"],
    },
}

SUBTYPE_RU = {
    "aim_ahead": "рано увёл курсор",
    "aim_behind": "курсор опоздал",
    "undershoot": "недолёт",
    "overshoot": "перелёт",
    "overstream": "ранний клик (overstream)",
    "understream": "поздний клик (understream)",
    "tap_timing": "сбой тайминга",
    "notelock_or_read": "чтение / notelock",
    "aim_and_tap": "срыв aim + tap",
}


def is_osu_lazer_running() -> bool:
    """Safely check /proc for a running osu!lazer process."""
    proc_root = Path("/proc")
    if not proc_root.exists():
        return False
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            cmd = (entry / "cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", errors="ignore").lower()
            if "osu.appimage" in cmd or "/osu!" in cmd or cmd.strip().startswith("osu!"):
                if "osu-coach" not in cmd and "realmbridge" not in cmd:
                    return True
        except Exception:
            continue
    return False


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
               SUM(CASE WHEN s.rank_int >= 4 THEN 1 ELSE 0 END) AS s_cnt
        FROM scores s LEFT JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.source = 'local' AND s.date_utc >= ?
        """,
        (cut_r,),
    ).fetchone()
    b_stats = conn.execute(
        """
        SELECT COUNT(*) AS n, AVG(s.acc) AS acc, AVG(COALESCE(b.star_rating, 0)) AS sr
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

    form_items = ov_recent.get("form") or []
    rising = [f for f in form_items if f["status"] == "hot"][:3]
    declining = [f for f in form_items if f["status"] == "cold"][:3]
    neglected = ov_recent.get("neglected") or []

    # Synthesize 3 crisp, concrete coaching priorities from actual telemetry
    priorities: list[dict[str, Any]] = []
    err = rs_r.get("errors") or {}
    aim_m = int(err.get("aim_misses", 0))
    tap_m = int(err.get("tap_misses", 0))
    aim_ahead = int(err.get("aim_ahead", 0))

    if aim_m > 0 and aim_ahead / max(1, aim_m) >= 0.45:
        pct = round(100 * aim_ahead / max(1, aim_m))
        priorities.append({
            "title": f"Контроль доводки курсора (Aim Ahead: {pct}% aim-миссов)",
            "text": "Ты часто уводишь курсор с кружка чуть раньше клика. Помогут карты из *tech/aim control и *jumps/linear на 6.0–6.6★ с фокусом на визуальном подтверждении попадания.",
            "goal": "aim_control",
        })

    ur_j = rs_r.get("avg_ur_jumps")
    ur_s = rs_r.get("avg_ur_streams")
    if ur_j and ur_s and (ur_s - ur_j) >= 18.0:
        priorities.append({
            "title": f"Выровнять ритм стримов ({ur_s} UR против {ur_j} UR на джампах)",
            "text": f"Разрыв стабильности между джампами и стримами сейчас +{ur_s - ur_j:.0f} UR. Добавь 15–20 мин спокойного *streams/flow aim (175–190 BPM) в начале сессии.",
            "goal": "streams_push",
        })

    if declining:
        top_cold = declining[0]
        col_clean = top_cold["collection"].lstrip("*")
        d_acc = top_cold.get("acc_delta")
        d_ur = top_cold.get("ur_delta")
        detail = []
        if d_acc is not None:
            detail.append(f"Acc {d_acc:+.2f}%")
        if d_ur is not None:
            detail.append(f"UR {d_ur:+.1f}")
        priorities.append({
            "title": f"Вернуть форму в {col_clean}",
            "text": f"За последнюю неделю здесь просадка ({', '.join(detail) or 'ниже базы'}). Проведи одну целевую сессию на комфортных {max(5.5, (top_cold['recent']['sr'] or 6.5) - 0.4):.1f}★.",
            "goal": "streams_push" if "stream" in col_clean else ("reading_tech" if "tech" in col_clean else "aim_control"),
        })

    if len(priorities) < 3:
        priorities.append({
            "title": "Подтянуть Tech & Reading для универсальности",
            "text": "По твоей общей базе это главная зона роста (точность ~94.5% против 98% на джампах). 20 минут *tech/slider tech и *tech/finger control 2 раза в неделю дадут быстрый прирост.",
            "goal": "reading_tech",
        })

    if len(priorities) < 3:
        priorities.append({
            "title": "Разгон скорости выше 205 BPM",
            "text": "Твои flow/spaced стримы до 200 BPM уже на элитном уровне — постепенный пуш *streams/speed (205–225 BPM) откроет новый слой 600+ pp карт.",
            "goal": "speed_up",
        })

    return {
        "days": days,
        "window": ov_recent["window"],
        "metrics": {
            "plays": int(r_stats["n"] or 0),
            "sessions": int(sess_cnt[0] or 0),
            "hours": round(float(sess_cnt[1] or 0) / 60.0, 1),
            "s_ranks": int(r_stats["s_cnt"] or 0),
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

    # 90-day baseline UR & Acc for comparison
    base_row = conn.execute(
        """
        SELECT AVG(s.acc) AS acc, AVG(ra.ur) AS ur
        FROM scores s
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.source = 'local' AND ra.ur BETWEEN 25 AND 300
        """
    ).fetchone()
    base_ur = round(float(base_row["ur"]), 1) if (base_row and base_row["ur"] is not None) else None
    base_acc = round(float(base_row["acc"]), 2) if (base_row and base_row["acc"] is not None) else None

    ur_delta = round(float(sess["avg_ur"]) - base_ur, 1) if (sess.get("avg_ur") is not None and base_ur is not None) else None
    acc_delta = round(float(sess["avg_acc"]) - base_acc, 2) if (sess.get("avg_acc") is not None and base_acc is not None) else None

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
                    "reason_ru": SUBTYPE_RU.get(chosen.get("subtype", ""), chosen.get("subtype", "ошибка")),
                    "offset_ms": chosen.get("offset_ms"),
                    "_rank": choke_score,
                })

    moments.sort(key=lambda m: m["_rank"], reverse=True)
    top_moments = [{k: v for k, v in m.items() if k != "_rank"} for m in moments[:3]]

    # Build crisp 1-line headline verdict + technical takeaway
    if ur_delta is not None and ur_delta <= -4.0:
        verdict = f"Сильная сессия: стабильность на {abs(ur_delta):.1f} UR лучше твоей нормы."
    elif ur_delta is not None and ur_delta >= 7.0:
        verdict = f"Тяжёлая сессия: UR выше нормы на +{ur_delta:.1f} — похоже на усталость или сложный пуш."
    elif acc_delta is not None and acc_delta >= 0.6:
        verdict = f"Хороший контроль точности (+{acc_delta:.2f}% к среднему по профилю)."
    else:
        verdict = f"Ровная рабочая сессия ({sess['plays_count']} карт, фокус: {(sess.get('dominant_collection') or 'смешанный').lstrip('*')})."

    top_sub = subtype_counter.most_common(1)[0] if subtype_counter else None
    top_pat = pattern_counter.most_common(1)[0] if pattern_counter else None
    takeaways: list[str] = []
    if top_sub:
        takeaways.append(f"Главная причина миссов в сессии — {SUBTYPE_RU.get(top_sub[0], top_sub[0])} ({top_sub[1]} раз).")
    if top_pat and top_pat[0] != "other":
        takeaways.append(f"Больше всего ошибок пришлось на паттерн «{top_pat[0]}» ({top_pat[1]}).")
    fat_ur = sess.get("fatigue_ur_delta")
    if fat_ur is not None:
        if fat_ur >= 6.0:
            takeaways.append(f"К концу сессии проявилась усталость: UR вырос на +{fat_ur:.1f}.")
        elif fat_ur <= -4.0:
            takeaways.append(f"Хорошо разыгрался по ходу сессии: UR снизился на {abs(fat_ur):.1f} к финалу.")

    # Recent sessions dropdown list (for switching debriefs)
    recent_sessions = [
        dict(r)
        for r in conn.execute(
            "SELECT session_id, started_at, plays_count, duration_min, avg_acc, avg_ur, dominant_collection FROM sessions ORDER BY started_at DESC LIMIT 20"
        ).fetchall()
    ]

    return {
        "session": sess,
        "verdict": verdict,
        "takeaways": takeaways,
        "deltas": {"ur_delta": ur_delta, "acc_delta": acc_delta, "base_ur": base_ur, "base_acc": base_acc},
        "best_play": best_play,
        "top_moments": top_moments,
        "recent_sessions": recent_sessions,
    }


def generate_workout(
    conn: sqlite3.Connection,
    goal: str = "auto",
    duration_min: int = 45,
    seed: int | None = None,
) -> dict[str, Any]:
    """Generate a structured 3-phase workout playlist from the user's 27,101 local beatmaps."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    cfg = WORKOUT_GOALS[goal]
    wcfg = get_settings()["workout"]
    rng = random.Random(seed)

    # Calibrate SR range to user's actual recent median SR + user's optional sr_offset
    sr_row = conn.execute(
        """
        SELECT AVG(COALESCE(b.star_rating, 6.5)) AS avg_sr
        FROM (
            SELECT md5 FROM scores WHERE source = 'local' ORDER BY date_utc DESC LIMIT 60
        ) recent
        LEFT JOIN beatmaps b ON b.md5 = recent.md5
        WHERE b.star_rating BETWEEN 3.0 AND 9.5
        """
    ).fetchone()
    raw_sr = float(sr_row["avg_sr"]) if (sr_row and sr_row["avg_sr"]) else 6.0
    sr_offset = float(wcfg.get("sr_offset") or 0.0)
    base_sr = max(3.2, min(8.5, raw_sr + sr_offset))

    excluded_cols = set(wcfg.get("excluded_collections") or [])

    # Determine core collections dynamically for "auto" goal
    core_cols = list(cfg["core"])
    auto_reason = cfg["desc"]
    if goal == "auto":
        ov = analytics.get_overview(conn, range_days=30)
        cold = [f["collection"] for f in ov.get("form", []) if f["status"] == "cold" and f["collection"] not in excluded_cols][:2]
        rusty = [f["collection"] for f in ov.get("neglected", []) if f["collection"] not in excluded_cols][:1]
        core_cols = list(dict.fromkeys(cold + rusty))
        if not core_cols:
            core_cols = [c for c in ("*tech/aim control", "*streams/flow aim", "*tech/slider tech") if c not in excluded_cols] or ["*streams/flow aim"]
        auto_reason = "Подобрано под просевшие/заброшенные скиллсеты: " + ", ".join(c.lstrip("*") for c in core_cols)

    # Avoid maps played in the last fresh_days so workout feels fresh
    fresh_days = int(wcfg.get("fresh_days", 5))
    recent_md5s: set[str] = set()
    if fresh_days > 0:
        cut_recent = (datetime.now(timezone.utc) - timedelta(days=fresh_days)).isoformat()
        recent_md5s = {
            r["md5"]
            for r in conn.execute("SELECT DISTINCT md5 FROM scores WHERE date_utc >= ?", (cut_recent,)).fetchall()
        }

    # Optional user-configured stat bounds (None = no filter!)
    ar_min = wcfg.get("ar_min")
    ar_max = wcfg.get("ar_max")
    cs_min = wcfg.get("cs_min")
    cs_max = wcfg.get("cs_max")
    bpm_min = wcfg.get("bpm_min")
    bpm_max = wcfg.get("bpm_max")
    len_min_sec = wcfg.get("len_min_sec")
    len_max_sec = wcfg.get("len_max_sec")

    def pick_maps(
        collections: list[str],
        sr_lo: float,
        sr_hi: float,
        target_min: float,
        used: set[str],
        prefer_long: bool = False,
    ) -> list[dict[str, Any]]:
        active_cols = [c for c in collections if c not in excluded_cols] or collections
        if not active_cols:
            return []
        ph = ",".join("?" for _ in active_cols)
        len_lo = float(len_min_sec * 1000) if len_min_sec is not None else (180000.0 if prefer_long else 75000.0)
        len_hi = float(len_max_sec * 1000) if len_max_sec is not None else (480000.0 if prefer_long else 270000.0)
        if len_hi < len_lo:
            len_hi = len_lo + 60000.0

        clauses = [
            f"bc.collection_name IN ({ph})",
            "b.star_rating BETWEEN ? AND ?",
            "b.length_ms BETWEEN ? AND ?",
            "b.total_objects >= 150",
        ]
        params: list[Any] = [*active_cols, sr_lo, sr_hi, len_lo, len_hi]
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
            SELECT DISTINCT b.md5, b.online_id, b.artist, b.title, b.diff_name, b.star_rating,
                   b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.bg_hash, bc.collection_name
            FROM beatmap_collections bc
            JOIN beatmaps b ON b.md5 = bc.md5
            WHERE {' AND '.join(clauses)}
            LIMIT 450
            """,
            params,
        ).fetchall()

        # Group by md5 (avoid duplicate mapsets by title)
        candidates = [dict(r) for r in rows if r["md5"] not in used and r["md5"] not in recent_md5s]
        if len(candidates) < 4:
            candidates = [dict(r) for r in rows if r["md5"] not in used]

        # Prefer maps with background artwork & online_id
        rng.shuffle(candidates)
        candidates.sort(key=lambda c: (bool(c["bg_hash"]), c["online_id"] > 0), reverse=True)

        picked: list[dict[str, Any]] = []
        seen_titles: set[str] = set()
        acc_min = 0.0
        for c in candidates:
            t_key = (c["title"] or "").lower().strip()
            if t_key in seen_titles:
                continue
            seen_titles.add(t_key)
            used.add(c["md5"])
            dur_m = max(1.5, float(c["length_ms"] or 150000) / 60000.0)
            picked.append({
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
                "duration_min": round(dur_m, 1),
                "collection": c["collection_name"],
            })
            acc_min += dur_m + 0.6  # allow brief menu/retry buffer
            if acc_min >= target_min and len(picked) >= 2:
                break
        return picked

    used_md5s: set[str] = set()
    dur = max(20, min(120, int(duration_min)))
    is_marathon = goal == "consistency"

    warmup = pick_maps(cfg["warmup"], base_sr - 1.25, base_sr - 0.45, dur * 0.25, used_md5s)
    core = pick_maps(core_cols, base_sr - 0.55, base_sr + 0.25, dur * 0.50, used_md5s, prefer_long=is_marathon)
    push = pick_maps(cfg["push"], base_sr + 0.15, base_sr + 0.95, dur * 0.25, used_md5s, prefer_long=is_marathon)

    phases = [
        {"id": "warmup", "title": "1. Разминка", "target_sr": f"{base_sr - 1.2:.1f}–{base_sr - 0.5:.1f}★", "maps": warmup},
        {"id": "core", "title": "2. Целевая работа", "target_sr": f"{base_sr - 0.5:.1f}–{base_sr + 0.2:.1f}★", "maps": core},
        {"id": "push", "title": "3. Пуш потолка", "target_sr": f"{base_sr + 0.2:.1f}–{base_sr + 0.9:.1f}★", "maps": push},
    ]
    all_maps = warmup + core + push
    est_min = round(sum(m["duration_min"] + 0.5 for m in all_maps), 0)

    return {
        "goal": goal,
        "goal_label": cfg["label"],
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


def _annotate_workout_progress(
    conn: sqlite3.Connection,
    workout: dict[str, Any],
    created_at: str,
) -> dict[str, Any]:
    """Mark maps already played since this workout was created without reshuffling the list."""
    md5s = workout.get("md5s") or []
    played_by_md5: dict[str, dict[str, Any]] = {}
    bm_meta: dict[str, dict[str, float]] = {}

    if md5s:
        ph = ",".join("?" for _ in md5s)
        for br in conn.execute(
            f"SELECT md5, ar, cs, od, hp, bpm, star_rating FROM beatmaps WHERE md5 IN ({ph})",
            md5s,
        ).fetchall():
            bm_meta[br["md5"]] = {
                "ar": round(float(br["ar"] or 0), 1),
                "cs": round(float(br["cs"] or 0), 1),
                "od": round(float(br["od"] or 0), 1),
                "hp": round(float(br["hp"] or 0), 1),
            }
        rows = conn.execute(
            f"""
            SELECT s.md5, s.score_id, s.acc, s.grade, s.nmiss, s.date_utc, ra.ur
            FROM scores s
            LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
            WHERE s.source = 'local' AND s.md5 IN ({ph}) AND s.date_utc >= ?
            ORDER BY s.date_utc DESC
            """,
            (*md5s, created_at),
        ).fetchall()
        for r in rows:
            if r["md5"] not in played_by_md5:
                played_by_md5[r["md5"]] = {
                    "score_id": r["score_id"],
                    "acc": round(float(r["acc"] or 0), 2),
                    "grade": r["grade"] or "A",
                    "nmiss": int(r["nmiss"] or 0),
                    "ur": round(float(r["ur"]), 1) if r["ur"] is not None else None,
                }

        # Fallback to live_attempts pass in case realm sync hasn't finished yet
        la_rows = conn.execute(
            f"""
            SELECT md5, live_acc, live_ur, misses
            FROM live_attempts
            WHERE outcome = 'pass' AND md5 IN ({ph}) AND started_at >= ?
            ORDER BY id DESC
            """,
            (*md5s, created_at),
        ).fetchall()
        for r in la_rows:
            if r["md5"] not in played_by_md5:
                played_by_md5[r["md5"]] = {
                    "score_id": None,
                    "acc": round(float(r["live_acc"] or 0), 2),
                    "grade": "✓",
                    "nmiss": int(r["misses"] or 0),
                    "ur": round(float(r["live_ur"]), 1) if r["live_ur"] is not None else None,
                }

    completed = 0
    for ph_obj in workout.get("phases") or []:
        for m in ph_obj.get("maps") or []:
            meta = bm_meta.get(m["md5"])
            if meta:
                m.setdefault("ar", meta["ar"])
                m.setdefault("cs", meta["cs"])
                m["od"] = meta["od"]
                m["hp"] = meta["hp"]
            res = played_by_md5.get(m["md5"])
            m["played"] = res is not None
            m["play_result"] = res
            if res is not None:
                completed += 1

    workout["completed_maps"] = completed
    workout["created_at"] = created_at
    wcfg = get_settings()["workout"]
    workout["export_collection_name"] = wcfg.get("export_collection_name") or "*coach/today"
    workout["highlight"] = {
        "warn_ar_below": wcfg.get("warn_ar_below"),
        "warn_cs_above": wcfg.get("warn_cs_above"),
        "warn_cs_below": wcfg.get("warn_cs_below"),
    }
    return workout


def get_or_create_workout(
    conn: sqlite3.Connection,
    goal: str = "auto",
    duration_min: int = 45,
    refresh: bool = False,
    seed: int | None = None,
) -> dict[str, Any]:
    """Return today's pinned workout for (goal, duration_min), marking played maps instead of reshuffling."""
    if goal not in WORKOUT_GOALS:
        goal = "auto"
    dur = max(20, min(120, int(duration_min)))
    _ensure_active_workouts_table(conn)

    today_local = datetime.now().date().isoformat()
    wkey = f"{today_local}:{goal}:{dur}"

    if not refresh and seed is None:
        row = conn.execute(
            "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
            (wkey,),
        ).fetchone()
        if row:
            try:
                saved = json.loads(row["workout_json"])
                return _annotate_workout_progress(conn, saved, row["created_at"])
            except Exception:
                pass

    workout = generate_workout(conn, goal=goal, duration_min=dur, seed=seed)
    now_utc = datetime.now(timezone.utc).isoformat()
    if seed is None:
        with conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json)
                VALUES (?, ?, ?)
                """,
                (wkey, now_utc, json.dumps(workout, ensure_ascii=False)),
            )
    return _annotate_workout_progress(conn, workout, now_utc)


def export_collection_to_realm(
    md5s: list[str],
    collection_name: str | None = None,
    realm_path: Path | None = None,
) -> dict[str, Any]:
    """Safely upsert `*coach/today` into osu!lazer's client.realm (requires osu!lazer to be closed, creates backup)."""
    cname = (collection_name or get_settings()["workout"].get("export_collection_name") or "*coach/today").strip() or "*coach/today"
    rpath = realm_path if realm_path is not None else get_client_realm_path()
    if not md5s:
        return {"ok": False, "error": "Список карт пуст"}
    if not rpath.exists():
        return {"ok": False, "error": f"Не найден {rpath}"}
    if not REALM_BRIDGE_BIN.exists():
        return {"ok": False, "error": "RealmBridge не собран"}

    if is_osu_lazer_running():
        return {
            "ok": False,
            "osu_running": True,
            "error": f"osu!lazer сейчас открыт. Закрой игру на 3 секунды и нажми кнопку снова, чтобы безопасно сохранить коллекцию {cname}.",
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
        )
        if proc.returncode != 0:
            err = (proc.stderr or proc.stdout or "").strip()
            return {"ok": False, "error": f"Ошибка записи Realm: {err}"}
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
