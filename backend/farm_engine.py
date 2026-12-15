from __future__ import annotations

import json
import random
import sqlite3
from collections import Counter, defaultdict
from datetime import datetime, timedelta, timezone
from typing import Any

from . import coach_engine, i18n, pp_mods
from .settings import get_settings
from .sync import parse_iso_dt


FARM_SKILLSET_FAMILIES: list[dict[str, str]] = [
    {"id": "auto", "label": "Auto (Form)"},
    {"id": "family:jumps", "label": "Jumps"},
    {"id": "family:streams", "label": "Streams"},
    {"id": "family:alt", "label": "Alt"},
    {"id": "family:tech", "label": "Tech"},
    {"id": "family:marathon", "label": "Marathons"},
]

_FAMILY_KEY_MAP = {
    "auto": "be.farm.fam_auto",
    "family:jumps": "be.farm.fam_jumps",
    "family:streams": "be.farm.fam_streams",
    "family:alt": "be.farm.fam_alt",
    "family:tech": "be.farm.fam_tech",
    "family:marathon": "be.farm.fam_marathon",
}


def get_farm_skillset_families() -> list[dict[str, str]]:
    return [{"id": fid, "label": i18n.t(tkey)} for fid, tkey in _FAMILY_KEY_MAP.items()]


def normalize_farm_skillset(skillset: str | None) -> str:
    raw = str(skillset or "").strip()
    if not raw or raw.lower() == "auto":
        return "auto"
    if raw in _FAMILY_KEY_MAP:
        return raw
    if not raw.startswith("*"):
        raw = "*" + raw
    return raw


def _resolve_skillset_collections(
    conn: sqlite3.Connection,
    skillset_key: str,
) -> tuple[list[str] | None, str]:
    """Resolve user-chosen skillset filter into (matching_collection_names | None, display_label)."""
    if skillset_key == "auto":
        return None, i18n.t("be.farm.fam_auto")
    if skillset_key == "family:jumps":
        cols = [
            r[0]
            for r in conn.execute(
                "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*jumps/%'"
            ).fetchall()
        ]
        return (cols or ["*jumps/linear", "*jumps/wide & geometric", "*jumps/sharp"]), i18n.t("be.farm.fam_jumps")
    if skillset_key == "family:streams":
        cols = [
            r[0]
            for r in conn.execute(
                "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*streams/%'"
            ).fetchall()
        ]
        return (cols or ["*streams/flow aim", "*streams/bursts", "*streams/stamina", "*streams/speed"]), i18n.t("be.farm.fam_streams")
    if skillset_key == "family:tech":
        cols = [
            r[0]
            for r in conn.execute(
                "SELECT DISTINCT collection_name FROM beatmap_collections WHERE collection_name LIKE '*tech/%' OR collection_name = '*skillset/reading'"
            ).fetchall()
        ]
        return (cols or ["*tech/aim control", "*tech/slider tech", "*tech/finger control"]), i18n.t("be.farm.fam_tech")
    if skillset_key == "family:alt":
        return ["*skillset/alt"], i18n.t("be.farm.fam_alt")
    if skillset_key == "family:marathon":
        return ["*consistency/marathon"], i18n.t("be.farm.fam_marathon")
    return [skillset_key], skillset_key.lstrip("*")


def _list_available_farm_skillsets(conn: sqlite3.Connection) -> list[dict[str, Any]]:
    rows = conn.execute(
        """
        SELECT bc.collection_name AS name, COUNT(DISTINCT b.md5) AS cnt
        FROM beatmap_collections bc
        JOIN beatmaps b ON b.md5 = bc.md5
        WHERE b.status IN (1, 2)
          AND bc.collection_name LIKE '*%'
          AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
          AND bc.collection_name NOT LIKE '*low-star%'
          AND bc.collection_name NOT LIKE '*other/%'
        GROUP BY bc.collection_name
        HAVING COUNT(DISTINCT b.md5) >= 3
        ORDER BY cnt DESC, name ASC
        """
    ).fetchall()
    return [
        {"id": r["name"], "label": str(r["name"]).lstrip("*"), "ranked_count": int(r["cnt"] or 0)}
        for r in rows
    ]


def _weighted_median(pairs: list[tuple[float, float]], default: float) -> float:
    if not pairs:
        return default
    return float(coach_engine._weighted_percentile(pairs, 50.0))


def _analyze_farm_form(conn: sqlite3.Connection) -> dict[str, Any]:
    """Build player's current hot form profile: 60% active session (if >=3 plays in 2.5h) + 40% last 7 days."""
    now_utc = datetime.now(timezone.utc)
    sess_cut = (now_utc - timedelta(hours=2, minutes=30)).isoformat()

    # Recent local scores to anchor 7-day window (in case user hasn't played in a few days)
    latest_row = conn.execute(
        "SELECT MAX(date_utc) AS last_dt FROM scores WHERE source = 'local'"
    ).fetchone()
    ref_dt = parse_iso_dt(latest_row["last_dt"]) if (latest_row and latest_row["last_dt"]) else now_utc
    week_cut = (ref_dt - timedelta(days=7)).isoformat()

    week_rows = conn.execute(
        """
        SELECT s.md5, s.date_utc, s.acc, s.nmiss, s.rank_int, s.mods, s.pp,
               b.star_rating, b.bpm, b.ar, b.cs, b.od, b.length_ms
        FROM scores s
        JOIN beatmaps b ON b.md5 = s.md5
        WHERE s.source = 'local' AND s.date_utc >= ? AND b.star_rating > 0.5
        ORDER BY s.date_utc DESC
        LIMIT 250
        """,
        (week_cut,),
    ).fetchall()

    window_label = i18n.t("be.farm.win_7d")
    if len(week_rows) < 6:
        month_cut = (ref_dt - timedelta(days=30)).isoformat()
        week_rows = conn.execute(
            """
            SELECT s.md5, s.date_utc, s.acc, s.nmiss, s.rank_int, s.mods, s.pp,
                   b.star_rating, b.bpm, b.ar, b.cs, b.od, b.length_ms
            FROM scores s
            JOIN beatmaps b ON b.md5 = s.md5
            WHERE s.source = 'local' AND s.date_utc >= ? AND b.star_rating > 0.5
            ORDER BY s.date_utc DESC
            LIMIT 250
            """,
            (month_cut,),
        ).fetchall()
        window_label = i18n.t("be.farm.win_30d")

    # Active session plays from recent scores + live_attempts
    sess_score_rows = [r for r in week_rows if str(r["date_utc"] or "") >= sess_cut]
    live_rows = conn.execute(
        """
        SELECT la.md5, la.started_at AS date_utc, la.live_acc AS acc, la.misses AS nmiss,
               la.mods, la.outcome, la.progress_pct,
               b.star_rating, b.bpm, b.ar, b.cs, b.od, b.length_ms
        FROM live_attempts la
        JOIN beatmaps b ON b.md5 = la.md5
        WHERE la.started_at >= ? AND la.progress_pct >= 35.0 AND b.star_rating > 0.5
        ORDER BY la.started_at DESC
        LIMIT 80
        """,
        (sess_cut,),
    ).fetchall()

    # Deduplicate session plays by (md5, timestamp-minute)
    sess_items: list[dict[str, Any]] = []
    seen_sess: set[tuple[str, str]] = set()
    for r in sess_score_rows:
        key = (r["md5"], str(r["date_utc"])[:16])
        seen_sess.add(key)
        sess_items.append(dict(r))
    for r in live_rows:
        key = (r["md5"], str(r["date_utc"])[:16])
        if key in seen_sess:
            continue
        seen_sess.add(key)
        d = dict(r)
        d["rank_int"] = 4 if (float(d.get("acc") or 0) >= 95.0 and int(d.get("nmiss") or 0) == 0) else 2
        sess_items.append(d)

    session_active = len(sess_items) >= 3
    w_sess = 0.60 if session_active else 0.0
    w_week = 0.40 if session_active else 1.0

    # Combine weighted observations
    obs: list[dict[str, Any]] = []
    if session_active:
        per_w = w_sess / max(1, len(sess_items))
        for item in sess_items:
            obs.append({**item, "_w": per_w, "_from_sess": True})
    if week_rows:
        per_w = w_week / max(1, len(week_rows))
        for r in week_rows:
            obs.append({**dict(r), "_w": per_w, "_from_sess": False})

    # Load skillset collections for observed maps
    all_md5s = list({o["md5"] for o in obs if o.get("md5")})
    col_by_md5: dict[str, list[str]] = defaultdict(list)
    if all_md5s:
        for i in range(0, len(all_md5s), 400):
            chunk = all_md5s[i : i + 400]
            ph = ",".join("?" for _ in chunk)
            for cr in conn.execute(
                f"SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%' AND md5 IN ({ph})",
                chunk,
            ).fetchall():
                col_by_md5[cr["md5"]].append(cr["collection_name"])

    # Score each skillset collection by cleanliness & form
    col_stats: dict[str, dict[str, float]] = defaultdict(lambda: {"w": 0.0, "acc": 0.0, "miss": 0.0, "sr": 0.0, "cnt": 0.0, "s_cnt": 0.0})
    clean_bpm: list[tuple[float, float]] = []
    clean_ar: list[tuple[float, float]] = []
    clean_cs: list[tuple[float, float]] = []
    clean_len: list[tuple[float, float]] = []
    clean_sr: list[tuple[float, float]] = []
    acc_pairs: list[tuple[float, float]] = []

    for o in obs:
        acc = float(o.get("acc") or 0.0)
        nmiss = int(o.get("nmiss") or 0)
        w = float(o["_w"])
        eff = pp_mods.effective_map_stats(
            o.get("ar", 9.0),
            o.get("cs", 4.0),
            o.get("od", 8.5),
            5.0,
            o.get("bpm", 180.0),
            o.get("length_ms", 120000.0),
            o.get("mods") or "NM",
        )
        sr_val = float(o.get("star_rating") or 5.5)
        _, mlist = pp_mods.normalize_mods(o.get("mods") or "NM")
        if "DT" in mlist:
            sr_val *= 1.42
        elif "HR" in mlist:
            sr_val *= 1.07

        # Cleanliness weight: cleaner plays carry stronger signal for farm sweet spot
        clean_mult = 2.0 if (acc >= 97.5 and nmiss <= 2) else (1.3 if (acc >= 96.0 and nmiss <= 5) else 0.55)
        cw = w * clean_mult

        acc_pairs.append((acc, w))
        if eff["bpm"] > 60:
            clean_bpm.append((eff["bpm"], cw))
        if eff["ar"] > 2:
            clean_ar.append((eff["ar"], cw))
        if eff["cs"] > 1:
            clean_cs.append((eff["cs"], cw))
        if eff["length_ms"] > 20000:
            clean_len.append((eff["length_ms"], cw))
        if sr_val > 0.5:
            clean_sr.append((sr_val, cw))

        is_s = 1.0 if (int(o.get("rank_int") or 0) >= 4 or (acc >= 96.0 and nmiss == 0)) else 0.0
        for col in col_by_md5.get(o["md5"], []):
            st = col_stats[col]
            st["w"] += w
            st["acc"] += acc * w
            st["miss"] += nmiss * w
            st["sr"] += sr_val * w
            st["cnt"] += 1.0
            st["s_cnt"] += is_s * w

    ranked_cols: list[dict[str, Any]] = []
    for col, st in col_stats.items():
        if st["cnt"] < 2 or st["w"] <= 0:
            continue
        avg_acc = st["acc"] / st["w"]
        avg_miss = st["miss"] / st["w"]
        s_rate = (st["s_cnt"] / st["w"]) * 100.0
        # Hot farm score prefers high acc, low misses, high S-rank rate, and meaningful volume
        score = avg_acc - avg_miss * 1.15 + s_rate * 0.04 + min(3.0, st["cnt"] * 0.15)
        ranked_cols.append({
            "collection": col,
            "label": col.lstrip("*"),
            "avg_acc": round(avg_acc, 1),
            "avg_miss": round(avg_miss, 1),
            "s_rate": round(s_rate, 0),
            "plays": int(st["cnt"]),
            "score": round(score, 2),
        })
    ranked_cols.sort(key=lambda x: x["score"], reverse=True)
    hot_cols = ranked_cols[:3]

    sweet_sr = round(_weighted_median(clean_sr, 4.5), 2)
    sweet_bpm = round(_weighted_median(clean_bpm, 175.0), 0)
    sweet_ar = round(_weighted_median(clean_ar, 8.8), 1)
    sweet_cs = round(_weighted_median(clean_cs, 4.0), 1)
    sweet_len_ms = round(_weighted_median(clean_len, 135000.0), 0)

    # Expected FC accuracy: 72nd percentile of recent acc, clamped safely
    if acc_pairs:
        exp_acc = round(max(92.0, min(99.5, coach_engine._weighted_percentile(acc_pairs, 72.0))), 1)
    else:
        exp_acc = 97.5

    # Session phase hint
    session_phase = "idle"
    phase_label = i18n.t("be.farm.phase_idle", window=window_label)
    if session_active:
        sess_accs = [float(x.get("acc") or 0) for x in sess_items]
        sess_misses = [int(x.get("nmiss") or 0) for x in sess_items]
        avg_sa = sum(sess_accs) / max(1, len(sess_accs))
        avg_sm = sum(sess_misses) / max(1, len(sess_misses))
        if len(sess_items) <= 4:
            session_phase = "warmup"
            phase_label = i18n.t("be.farm.phase_warmup", plays=len(sess_items), acc=f"{avg_sa:.1f}")
        elif len(sess_items) >= 14 and avg_sm >= 6.0:
            session_phase = "fatigue"
            phase_label = i18n.t("be.farm.phase_fatigue", plays=len(sess_items), misses=f"{avg_sm:.1f}")
        else:
            session_phase = "peak"
            phase_label = i18n.t("be.farm.phase_peak", plays=len(sess_items), acc=f"{avg_sa:.1f}")

    return {
        "session_active": session_active,
        "session_plays": len(sess_items),
        "week_plays": len(week_rows),
        "window_label": window_label,
        "session_phase": session_phase,
        "phase_label": phase_label,
        "hot_collections": hot_cols,
        "sweet_sr": sweet_sr,
        "sweet_bpm": sweet_bpm,
        "sweet_ar": sweet_ar,
        "sweet_cs": sweet_cs,
        "sweet_len_ms": sweet_len_ms,
        "expected_acc": exp_acc,
    }


def _load_pp_shelf(conn: sqlite3.Connection) -> dict[str, Any]:
    """Load player's Top-100 PP shelf and existing best scores per map."""
    top_rows = conn.execute(
        """
        SELECT md5, pp, acc, nmiss, mods, online_top_rank
        FROM scores
        WHERE online_top_rank IS NOT NULL AND pp > 0
        ORDER BY pp DESC
        LIMIT 100
        """
    ).fetchall()

    if not top_rows:
        top_rows = conn.execute(
            """
            SELECT md5, MAX(pp) AS pp, acc, nmiss, mods, NULL AS online_top_rank
            FROM scores
            WHERE source = 'local' AND pp > 0
            GROUP BY md5
            ORDER BY pp DESC
            LIMIT 100
            """
        ).fetchall()

    top_pps = [float(r["pp"]) for r in top_rows if r["pp"] and float(r["pp"]) > 0]
    top_pps.sort(reverse=True)

    has_top = len(top_pps) >= 5
    pp_max = round(top_pps[0], 1) if top_pps else 0.0
    pp_top15 = round(top_pps[min(14, len(top_pps) - 1)], 1) if top_pps else 0.0
    pp_median = round(top_pps[len(top_pps) // 2], 1) if top_pps else 0.0
    if len(top_pps) >= 100:
        pp_floor = round(top_pps[99], 1)
    elif top_pps:
        pp_floor = round(top_pps[-1] * 0.85, 1)
    else:
        pp_floor = 0.0

    # Existing best PP and cleanest run per map (local + online)
    best_by_md5: dict[str, dict[str, Any]] = {}
    for r in conn.execute(
        """
        SELECT md5, score_id, pp, acc, nmiss, mods, source
        FROM scores
        WHERE md5 IS NOT NULL AND md5 != ''
        ORDER BY COALESCE(pp, 0) DESC, acc DESC
        """
    ).fetchall():
        md5 = r["md5"]
        pp_val = float(r["pp"] or 0.0)
        acc_val = float(r["acc"] or 0.0)
        nmiss = int(r["nmiss"] or 0)
        cur = best_by_md5.get(md5)
        if cur is None:
            best_by_md5[md5] = {
                "score_id": r["score_id"],
                "pp": round(pp_val, 1),
                "acc": round(acc_val, 2),
                "nmiss": nmiss,
                "mods": r["mods"] or "NM",
                "is_clean_fc": (nmiss == 0 and acc_val >= 98.8),
            }
        else:
            if pp_val > cur["pp"]:
                cur["pp"] = round(pp_val, 1)
            if nmiss == 0 and acc_val >= 98.8:
                cur["is_clean_fc"] = True

    return {
        "top_pps": top_pps,
        "top_count": len(top_pps),
        "has_top": has_top,
        "pp_max": pp_max,
        "pp_top15": pp_top15,
        "pp_median": pp_median,
        "pp_floor": pp_floor,
        "best_by_md5": best_by_md5,
    }


def _comfort_and_reason(
    cand: dict[str, Any],
    ms: dict[str, float],
    form: dict[str, Any],
    hot_col_set: set[str],
    mods_key: str,
    fb_score: float,
    choke_info: dict[str, Any] | None = None,
    selected_skillset_label: str | None = None,
) -> tuple[float, str]:
    """Compute comfort score (0..100) and a concise Russian reason (no emojis, no middots)."""
    score = 52.0
    reasons: list[str] = []

    col = cand.get("collection_name") or ""
    col_clean = col.lstrip("*")
    if selected_skillset_label:
        score += 14.0
        if col and col in hot_col_set:
            score += 6.0
        reasons.append(i18n.t("be.farm.reason_skill", name=col_clean or selected_skillset_label))
    elif col and col in hot_col_set:
        score += 18.0
        reasons.append(i18n.t("be.farm.reason_hot", name=col_clean))

    eff_bpm = float(ms["bpm"])
    bpm_diff = abs(eff_bpm - float(form["sweet_bpm"]))
    if bpm_diff <= 12:
        score += 12.0
        if not reasons:
            reasons.append(i18n.t("be.farm.reason_bpm", bpm=int(round(eff_bpm))))
    elif bpm_diff <= 25:
        score += 5.0
    elif bpm_diff > 45:
        score -= 10.0

    eff_ar = float(ms["ar"])
    ar_diff = abs(eff_ar - float(form["sweet_ar"]))
    if ar_diff <= 0.35:
        score += 8.0
    elif ar_diff > 0.9:
        score -= 9.0

    eff_cs = float(ms["cs"])
    cs_diff = abs(eff_cs - float(form["sweet_cs"]))
    if cs_diff <= 0.35:
        score += 6.0
    elif cs_diff > 0.9:
        score -= 8.0

    eff_len = float(ms["length_ms"])
    # Shorter/medium maps (75s–180s) are more consistent for PP farming; punish overly long marathons during fatigue
    if 70000 <= eff_len <= 185000:
        score += 7.0
        if form.get("session_phase") == "fatigue" and eff_len <= 125000:
            score += 6.0
            reasons.append(i18n.t("be.farm.reason_short_fat"))
    elif eff_len > 260000:
        score -= 8.0 if form.get("session_phase") != "fatigue" else 16.0

    score += max(-15.0, min(15.0, fb_score * 7.0))

    if choke_info is not None:
        ch_acc = float(choke_info["acc"])
        ch_miss = int(choke_info["nmiss"])
        miss_txt = i18n.plural_misses(ch_miss)
        reason = i18n.t("be.farm.reason_choke", acc=f"{ch_acc:.1f}", misses=miss_txt)
        score = min(99.0, max(35.0, score + 10.0))
    else:
        if not reasons:
            if ar_diff <= 0.4 and cs_diff <= 0.4:
                reasons.append(i18n.t("be.farm.reason_arcs", ar=f"{eff_ar:.1f}", cs=f"{eff_cs:.1f}"))
            else:
                reasons.append(i18n.t("be.farm.reason_fit"))
        if mods_key != "NM":
            reason = i18n.t("be.farm.reason_modded", mods=mods_key, reason=reasons[0])
        else:
            reason = reasons[0][0].upper() + reasons[0][1:]

    return round(max(10.0, min(99.0, score)), 1), reason


def _estimate_map_acc(base_exp_acc: float, eff_od: float, mods_list: list[str]) -> float:
    """Adjust expected FC accuracy slightly for OD and mod difficulty."""
    acc = float(base_exp_acc)
    # Typical OD around 8.8
    acc -= (eff_od - 8.8) * 0.22
    if "FL" in mods_list:
        acc -= 0.7
    elif "EZ" in mods_list:
        acc += 0.35
    return round(max(94.5, min(99.6, acc)), 1)


def _format_farm_card(
    cand: dict[str, Any],
    ms: dict[str, float],
    mods_key: str,
    est_acc: float,
    expected_pp: float,
    pp_gain: float,
    comfort: float,
    reason: str,
    existing: dict[str, Any] | None = None,
    choke_info: dict[str, Any] | None = None,
) -> dict[str, Any]:
    eff_len = int(round(float(ms["length_ms"] or 0)))
    dur_m = max(0.8, eff_len / 60000.0)
    card: dict[str, Any] = {
        "md5": cand["md5"],
        "online_id": cand.get("online_id"),
        "artist": cand.get("artist") or "",
        "title": cand.get("title") or "",
        "diff_name": cand.get("diff_name") or "",
        "star_rating": round(float(ms["sr"]), 2),
        "bpm": round(float(ms["bpm"]), 0),
        "ar": round(float(ms["ar"]), 1),
        "cs": round(float(ms["cs"]), 1),
        "od": round(float(ms["od"]), 1),
        "hp": round(float(ms["hp"]), 1),
        "length_ms": eff_len,
        "total_objects": int(cand.get("total_objects") or 0),
        "duration_min": round(dur_m, 1),
        "collection": cand.get("collection_name") or "",
        "mods": mods_key,
        "expected_acc": est_acc,
        "expected_pp": round(expected_pp, 1),
        "pp_gain": round(pp_gain, 1),
        "pp_curve": {
            "95": round(float(ms["pp_95"]), 1),
            "98": round(float(ms["pp_98"]), 1),
            "99": round(float(ms["pp_99"]), 1),
            "100": round(float(ms["pp_100"]), 1),
        },
        "comfort_score": comfort,
        "reason": reason,
        "prev_best": existing,
        "choke": choke_info,
    }
    if mods_key != "NM":
        card["base_stats"] = {
            "sr": round(float(cand.get("star_rating") or 0), 2),
            "bpm": round(float(cand.get("bpm") or 0), 0),
            "ar": round(float(cand.get("ar") or 0), 1),
            "cs": round(float(cand.get("cs") or 0), 1),
            "od": round(float(cand.get("od") or 0), 1),
            "hp": round(float(cand.get("hp") or 0), 1),
            "length_ms": int(round(float(cand.get("length_ms") or 0))),
        }
    return card


def _collect_farm_candidates(
    conn: sqlite3.Connection,
    form: dict[str, Any],
    shelf: dict[str, Any],
    mods_key: str,
    mods_list: list[str],
    fb_profile: dict[str, Any],
    wcfg: dict[str, Any],
    used_md5s: set[str],
    seen_titles: set[str],
    rng: random.Random,
    target_cols: list[str] | None = None,
    selected_skillset_label: str | None = None,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], list[dict[str, Any]]]:
    """Query Ranked/Approved beatmaps, evaluate with rosu-pp-py, and partition into comfortable/chokes/ceiling."""
    disliked = fb_profile.get("disliked_md5s") or set()
    liked_feats = fb_profile.get("liked_feats") or []
    disliked_feats = fb_profile.get("disliked_feats") or []
    excluded_cols = set(wcfg.get("excluded_collections") or [])

    hot_cols = [h["collection"] for h in form["hot_collections"] if h["collection"] not in excluded_cols]
    hot_col_set = set(hot_cols)
    sweet_sr = float(form["sweet_sr"])
    sr_offset = float(wcfg.get("sr_offset") or 0.0)
    center_sr = max(1.2, min(11.5, sweet_sr + sr_offset))

    has_top = bool(shelf["has_top"])
    pp_floor = float(shelf["pp_floor"])
    pp_median = float(shelf["pp_median"])
    pp_top15 = float(shelf["pp_top15"])
    pp_max = float(shelf["pp_max"])

    # Calibrate effective SR window to BOTH player's recent sweet_sr AND their actual Top-100 PP shelf!
    # Approximate osu! standard SR for a given PP (adjusted slightly for HD/HR/FL PP bonuses)
    pp_mod_factor = 1.0
    if "HD" in mods_list:
        pp_mod_factor *= 1.06
    if "HR" in mods_list:
        pp_mod_factor *= 1.07
    if "FL" in mods_list:
        pp_mod_factor *= 1.12
    if "EZ" in mods_list:
        pp_mod_factor *= 0.78

    def _sr_for_pp(target_pp: float) -> float:
        if target_pp <= 15.0:
            return 2.5
        return ((target_pp / (1.58 * pp_mod_factor)) ** (1.0 / 2.95))

    if has_top and pp_floor > 25.0:
        sr_floor_est = _sr_for_pp(pp_floor * 0.90)
        sr_med_est = _sr_for_pp(max(pp_median, pp_floor * 1.05))
        sr_top_est = _sr_for_pp(max(pp_max * 1.08, pp_top15 * 1.12))
        target_sr_lo = max(1.0, min(center_sr - 0.2, sr_floor_est - 0.35) + sr_offset)
        target_sr_hi = min(12.0, max(center_sr + 1.0, sr_top_est + 0.45) + sr_offset)
        ideal_farm_sr = max(center_sr, sr_med_est) + sr_offset
    else:
        target_sr_lo = max(1.0, center_sr - 0.85)
        target_sr_hi = min(12.0, center_sr + 1.05)
        ideal_farm_sr = center_sr + 0.15

    wcfg_bounds = {
        "ar_min": wcfg.get("ar_min"),
        "ar_max": wcfg.get("ar_max"),
        "cs_min": wcfg.get("cs_min"),
        "cs_max": wcfg.get("cs_max"),
        "bpm_min": wcfg.get("bpm_min"),
        "bpm_max": wcfg.get("bpm_max"),
        "len_min_s": wcfg.get("len_min_sec") or 45,
        "len_max_s": wcfg.get("len_max_sec") or 300,
    }
    bnds = pp_mods.reverse_sql_bounds(target_sr_lo, target_sr_hi, mods_list, wcfg_bounds)

    # 1) Query Ranked/Approved pool (status IN (1, 2))
    clauses = [
        "b.status IN (1, 2)",
        "b.star_rating BETWEEN ? AND ?",
        "b.total_objects >= 120",
    ]
    params: list[Any] = [float(bnds["base_sr_lo"] or 1.0), float(bnds["base_sr_hi"] or 11.0)]
    if bnds["base_len_lo"] is not None:
        clauses.append("b.length_ms >= ?")
        params.append(float(bnds["base_len_lo"]))
    if bnds["base_len_hi"] is not None:
        clauses.append("b.length_ms <= ?")
        params.append(float(bnds["base_len_hi"]))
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

    # Fetch candidates: strictly from `target_cols` when user chose a skillset,
    # otherwise hot-collection candidates first + broader Ranked/Approved pool
    pool_by_md5: dict[str, dict[str, Any]] = {}
    if target_cols:
        ph_tc = ",".join("?" for _ in target_cols)
        tc_rows = conn.execute(
            f"""
            SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                   b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                   b.bg_hash, bc.collection_name
            FROM beatmap_collections bc
            JOIN beatmaps b ON b.md5 = bc.md5
            WHERE bc.collection_name IN ({ph_tc}) AND {' AND '.join(clauses)}
            LIMIT 420
            """,
            [*target_cols, *params],
        ).fetchall()
        for r in tc_rows:
            if r["md5"] not in pool_by_md5:
                pool_by_md5[r["md5"]] = dict(r)
    else:
        if hot_cols:
            ph_hc = ",".join("?" for _ in hot_cols)
            hc_rows = conn.execute(
                f"""
                SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                       b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                       b.bg_hash, bc.collection_name
                FROM beatmap_collections bc
                JOIN beatmaps b ON b.md5 = bc.md5
                WHERE bc.collection_name IN ({ph_hc}) AND {' AND '.join(clauses)}
                LIMIT 260
                """,
                [*hot_cols, *params],
            ).fetchall()
            for r in hc_rows:
                if r["md5"] not in pool_by_md5:
                    pool_by_md5[r["md5"]] = dict(r)

        broad_rows = conn.execute(
            f"""
            SELECT b.md5, b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                   b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects,
                   b.bg_hash,
                   (SELECT bc.collection_name FROM beatmap_collections bc
                    WHERE bc.md5 = b.md5 AND bc.collection_name LIKE '*%' LIMIT 1) AS collection_name
            FROM beatmaps b
            WHERE {' AND '.join(clauses)}
            LIMIT 300
            """,
            params,
        ).fetchall()
        for r in broad_rows:
            if r["md5"] not in pool_by_md5:
                d = dict(r)
                if d.get("collection_name") in excluded_cols:
                    continue
                pool_by_md5[r["md5"]] = d

    # 2) Also pull user's Ranked/Approved local choke candidates (1..5 misses, high acc)
    if target_cols:
        ph_tc = ",".join("?" for _ in target_cols)
        choke_rows = conn.execute(
            f"""
            SELECT s.md5, s.acc AS ch_acc, s.nmiss AS ch_miss, s.pp AS ch_pp, s.mods AS ch_mods, s.score_id AS ch_score_id,
                   b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                   b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                   bc.collection_name
            FROM scores s
            JOIN beatmaps b ON b.md5 = s.md5
            JOIN beatmap_collections bc ON bc.md5 = b.md5 AND bc.collection_name IN ({ph_tc})
            WHERE s.source = 'local' AND b.status IN (1, 2)
              AND s.nmiss BETWEEN 1 AND 5 AND s.acc >= 95.5
            ORDER BY COALESCE(s.pp, 0) DESC, s.acc DESC, s.nmiss ASC
            LIMIT 120
            """,
            target_cols,
        ).fetchall()
    else:
        choke_rows = conn.execute(
            """
            SELECT s.md5, s.acc AS ch_acc, s.nmiss AS ch_miss, s.pp AS ch_pp, s.mods AS ch_mods, s.score_id AS ch_score_id,
                   b.hash, b.online_id, b.artist, b.title, b.diff_name, b.creator,
                   b.star_rating, b.bpm, b.ar, b.cs, b.od, b.hp, b.length_ms, b.total_objects, b.bg_hash,
                   (SELECT bc.collection_name FROM beatmap_collections bc
                    WHERE bc.md5 = b.md5 AND bc.collection_name LIKE '*%' LIMIT 1) AS collection_name
            FROM scores s
            JOIN beatmaps b ON b.md5 = s.md5
            WHERE s.source = 'local' AND b.status IN (1, 2)
              AND s.nmiss BETWEEN 1 AND 5 AND s.acc >= 95.5
            ORDER BY COALESCE(s.pp, 0) DESC, s.acc DESC, s.nmiss ASC
            LIMIT 120
            """
        ).fetchall()

    choke_meta_by_md5: dict[str, dict[str, Any]] = {}
    for cr in choke_rows:
        md5 = cr["md5"]
        if md5 in disliked or md5 in used_md5s:
            continue
        # Only count as a choke under this mod if the choke itself used compatible mods (or NM->NM)
        if not pp_mods.score_matches_mods(cr["ch_mods"], mods_key):
            continue
        if md5 not in choke_meta_by_md5:
            choke_meta_by_md5[md5] = {
                "score_id": cr["ch_score_id"],
                "acc": round(float(cr["ch_acc"] or 0), 2),
                "nmiss": int(cr["ch_miss"] or 0),
                "pp": round(float(cr["ch_pp"] or 0), 1),
                "mods": cr["ch_mods"] or "NM",
            }
            if md5 not in pool_by_md5:
                pool_by_md5[md5] = {
                    k: cr[k]
                    for k in (
                        "md5", "hash", "online_id", "artist", "title", "diff_name", "creator",
                        "star_rating", "bpm", "ar", "cs", "od", "hp", "length_ms", "total_objects",
                        "bg_hash", "collection_name",
                    )
                }

    # Pre-rank pool to select up to 140 best candidates for exact rosu-pp evaluation
    # Estimate rough base SR corresponding to ideal_farm_sr so shortlist covers the exact PP zone
    est_sr_mult = 1.0
    if "DT" in mods_list:
        est_sr_mult *= 1.44
    if "HR" in mods_list:
        est_sr_mult *= 1.07
    if "EZ" in mods_list:
        est_sr_mult *= 0.88
    if "FL" in mods_list:
        est_sr_mult *= 1.14
    if "HD" in mods_list:
        est_sr_mult *= 1.03
    ideal_base_sr = ideal_farm_sr / est_sr_mult

    pre_mid: list[tuple[float, dict[str, Any]]] = []
    pre_high: list[tuple[float, dict[str, Any]]] = []
    choke_cands: list[dict[str, Any]] = []
    for md5, c in pool_by_md5.items():
        if md5 in used_md5s or md5 in disliked:
            continue
        if md5 in choke_meta_by_md5:
            choke_cands.append(c)
            continue
        pref = coach_engine._preference_score(c, liked_feats, disliked_feats)
        hot_b = 2.0 if (c.get("collection_name") in hot_col_set) else 0.0
        bg_b = 0.35 if c.get("bg_hash") else 0.0
        base_sr_c = float(c.get("star_rating") or 0.0)
        sr_prox = max(-3.0, 2.6 - abs(base_sr_c - ideal_base_sr) * 2.1)
        pre_mid.append((pref + hot_b + bg_b + sr_prox + rng.uniform(0.0, 1.8), c))
        if base_sr_c >= ideal_base_sr + 0.25:
            sr_hi_prox = max(-3.0, 2.6 - abs(base_sr_c - (ideal_base_sr + 0.65)) * 1.9)
            pre_high.append((pref + hot_b + bg_b + sr_hi_prox + rng.uniform(0.0, 1.8), c))
    pre_mid.sort(key=lambda x: x[0], reverse=True)
    pre_high.sort(key=lambda x: x[0], reverse=True)
    shortlist: list[dict[str, Any]] = []
    seen_sl: set[str] = set()
    for c in choke_cands[:25] + [x[1] for x in pre_mid[:85]] + [x[1] for x in pre_high[:45]]:
        if c["md5"] not in seen_sl:
            seen_sl.add(c["md5"])
            shortlist.append(c)

    mod_stats = pp_mods.compute_or_get_mod_stats_batch(conn, shortlist, mods_key, max_compute=155)

    top_pps = shelf["top_pps"]
    best_by_md5 = shelf["best_by_md5"]

    ar_min, ar_max = wcfg.get("ar_min"), wcfg.get("ar_max")
    cs_min, cs_max = wcfg.get("cs_min"), wcfg.get("cs_max")
    bpm_min, bpm_max = wcfg.get("bpm_min"), wcfg.get("bpm_max")

    comfortable_pool: list[tuple[float, dict[str, Any]]] = []
    chokes_pool: list[tuple[float, dict[str, Any]]] = []
    ceiling_pool: list[tuple[float, dict[str, Any]]] = []

    for c in shortlist:
        md5 = c["md5"]
        ms = mod_stats.get(md5)
        if not ms:
            continue
        eff_sr = float(ms["sr"])
        eff_ar = float(ms["ar"])
        eff_cs = float(ms["cs"])
        eff_bpm = float(ms["bpm"])
        eff_od = float(ms["od"])

        is_choke = md5 in choke_meta_by_md5
        if not is_choke:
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

        existing = best_by_md5.get(md5)
        choke_info = choke_meta_by_md5.get(md5)
        # Skip maps already cleanly FC'd with the same/higher PP unless it's a choke
        if existing and existing.get("is_clean_fc") and not is_choke and pp_mods.score_matches_mods(existing.get("mods"), mods_key):
            continue

        est_acc = _estimate_map_acc(form["expected_acc"], eff_od, mods_list)
        if choke_info:
            est_acc = round(max(est_acc, min(99.6, float(choke_info["acc"]) + 0.3)), 1)
        expected_pp = pp_mods.interpolate_pp(ms, est_acc)
        existing_pp = float(existing["pp"]) if existing else None
        pp_gain = pp_mods.compute_profile_pp_gain(top_pps, expected_pp, existing_map_pp=existing_pp)

        fb_score = coach_engine._preference_score(c, liked_feats, disliked_feats)
        comfort, reason = _comfort_and_reason(
            c, ms, form, hot_col_set, mods_key, fb_score,
            choke_info=choke_info,
            selected_skillset_label=selected_skillset_label,
        )

        card = _format_farm_card(
            c, ms, mods_key, est_acc, expected_pp, pp_gain, comfort, reason,
            existing=existing, choke_info=choke_info,
        )

        # Route into appropriate pool(s)
        if is_choke:
            # Worth re-trying if FC yields meaningful PP gain or beats current score by >= 12 pp
            ch_pp = float(choke_info["pp"] or 0.0)
            if (not has_top) or pp_gain >= 0.3 or (expected_pp >= pp_floor * 0.90 and expected_pp - ch_pp >= 12.0):
                rank_val = pp_gain * 4.0 + (expected_pp - ch_pp) * 0.15 + comfort * 0.25 + rng.uniform(0.0, 2.0)
                chokes_pool.append((rank_val, card))
            continue

        if has_top:
            # Ceiling: top-15 worthy (up to ~1.28x personal best so it stays realistic, not impossible 9* maps)
            if expected_pp >= pp_top15 * 0.94 and expected_pp <= max(pp_max * 1.28, pp_top15 * 1.35) and pp_gain >= 1.5:
                rank_val = pp_gain * 2.8 + comfort * 0.65 + rng.uniform(0.0, 4.0)
                ceiling_pool.append((rank_val, card))
            # Comfortable farm: yields net PP (or close to floor), below insane ceiling, high comfort
            if (pp_gain >= 0.4 or expected_pp >= pp_floor * 0.94) and expected_pp <= max(pp_top15 * 1.08, pp_median * 1.15):
                rank_val = comfort * 1.25 + pp_gain * 2.2 + rng.uniform(0.0, 5.0)
                comfortable_pool.append((rank_val, card))
        else:
            # Profile without Top-100 yet: rank by comfort & sweet SR
            if eff_sr >= center_sr + 0.2:
                ceiling_pool.append((expected_pp * 0.1 + comfort + rng.uniform(0.0, 4.0), card))
            else:
                comfortable_pool.append((comfort * 1.2 + expected_pp * 0.08 + rng.uniform(0.0, 5.0), card))

    comfortable_pool.sort(key=lambda x: x[0], reverse=True)
    chokes_pool.sort(key=lambda x: x[0], reverse=True)
    ceiling_pool.sort(key=lambda x: x[0], reverse=True)

    return (
        [c for _, c in comfortable_pool],
        [c for _, c in chokes_pool],
        [c for _, c in ceiling_pool],
    )


def _pick_unique(
    pool: list[dict[str, Any]],
    limit: int,
    used_md5s: set[str],
    seen_titles: set[str],
) -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for card in pool:
        md5 = card["md5"]
        tkey = (card.get("title") or "").lower().strip()
        if md5 in used_md5s or (tkey and tkey in seen_titles):
            continue
        used_md5s.add(md5)
        if tkey:
            seen_titles.add(tkey)
        out.append(card)
        if len(out) >= limit:
            break
    return out


def _annotate_farm_votes_and_progress(
    conn: sqlite3.Connection,
    data: dict[str, Any],
    created_at: str,
) -> dict[str, Any]:
    """Attach like/dislike votes and today's play status to farm cards."""
    mods_key, mods_list = pp_mods.normalize_mods(data.get("mods") or "NM")
    data["mods"] = mods_key
    data["mods_list"] = mods_list
    fb_votes = coach_engine._load_feedback_profile(conn, "farm")["votes_by_md5"]

    all_maps = [m for sec in (data.get("sections") or []) for m in (sec.get("maps") or [])]
    md5s = [m["md5"] for m in all_maps if m.get("md5")]

    played_best: dict[str, dict[str, Any]] = {}
    if md5s:
        ph = ",".join("?" for _ in md5s)
        rows = conn.execute(
            f"""
            SELECT md5, score_id, acc, nmiss, pp, mods
            FROM scores
            WHERE source = 'local' AND md5 IN ({ph}) AND date_utc >= ?
            ORDER BY COALESCE(pp, 0) DESC, acc DESC
            """,
            (*md5s, created_at),
        ).fetchall()
        for r in rows:
            if not pp_mods.score_matches_mods(r["mods"], mods_key, allow_harder_for_nm=True):
                continue
            if r["md5"] not in played_best:
                played_best[r["md5"]] = {
                    "score_id": r["score_id"],
                    "acc": round(float(r["acc"] or 0), 2),
                    "nmiss": int(r["nmiss"] or 0),
                    "pp": round(float(r["pp"] or 0), 1),
                    "mods": r["mods"] or "NM",
                }

    sec_i18n = {
        "comfortable": ("be.farm.sec_comf_title", "be.farm.sec_comf_sub"),
        "chokes": ("be.farm.sec_chokes_title", "be.farm.sec_chokes_sub"),
        "ceiling": ("be.farm.sec_ceil_title", "be.farm.sec_ceil_sub"),
    }
    for sec in data.get("sections") or []:
        sid = sec.get("id")
        if sid in sec_i18n:
            sec["title"] = i18n.t(sec_i18n[sid][0])
            sec["subtitle"] = i18n.t(sec_i18n[sid][1])
        for m in sec.get("maps") or []:
            m["vote"] = fb_votes.get(m["md5"], 0)
            pr = played_best.get(m["md5"])
            m["play_result"] = pr
            m["played"] = pr is not None

    data["lang"] = i18n.get_active_language()
    data["md5s"] = md5s
    data["total_maps"] = len(md5s)
    data["export_collection_name"] = "*coach/farm"
    wcfg = get_settings()["workout"]
    data["highlight"] = {
        "warn_ar_below": wcfg.get("warn_ar_below"),
        "warn_cs_above": wcfg.get("warn_cs_above"),
        "warn_cs_below": wcfg.get("warn_cs_below"),
    }
    return data


def generate_farm_recommendations(
    conn: sqlite3.Connection,
    mods: str = "NM",
    seed: int | None = None,
    skillset: str = "auto",
) -> dict[str, Any]:
    """Build full 3-section PP farm recommendations tailored to current session + 7d form, skillset, and selected mods."""
    mods_key, mods_list = pp_mods.normalize_mods(mods)
    skillset_key = normalize_farm_skillset(skillset)
    target_cols, skillset_label = _resolve_skillset_collections(conn, skillset_key)
    wcfg = get_settings()["workout"]
    rng = random.Random(seed)

    form = _analyze_farm_form(conn)
    shelf = _load_pp_shelf(conn)
    fb_profile = coach_engine._load_feedback_profile(conn, "farm")

    used_md5s: set[str] = set()
    seen_titles: set[str] = set()
    comf_pool, choke_pool, ceil_pool = _collect_farm_candidates(
        conn, form, shelf, mods_key, mods_list, fb_profile, wcfg, used_md5s, seen_titles, rng,
        target_cols=target_cols,
        selected_skillset_label=skillset_label if target_cols else None,
    )

    comf_maps = _pick_unique(comf_pool, 6, used_md5s, seen_titles)
    choke_maps = _pick_unique(choke_pool, 4, used_md5s, seen_titles)
    ceil_maps = _pick_unique(ceil_pool, 4, used_md5s, seen_titles)

    # Check if DB has Ranked/Approved status populated
    ranked_cnt = int(
        conn.execute("SELECT COUNT(*) FROM beatmaps WHERE status IN (1, 2)").fetchone()[0] or 0
    )

    sections = [
        {
            "id": "comfortable",
            "title": i18n.t("be.farm.sec_comf_title"),
            "subtitle": i18n.t("be.farm.sec_comf_sub"),
            "maps": comf_maps,
        },
        {
            "id": "chokes",
            "title": i18n.t("be.farm.sec_chokes_title"),
            "subtitle": i18n.t("be.farm.sec_chokes_sub"),
            "maps": choke_maps,
        },
        {
            "id": "ceiling",
            "title": i18n.t("be.farm.sec_ceil_title"),
            "subtitle": i18n.t("be.farm.sec_ceil_sub"),
            "maps": ceil_maps,
        },
    ]

    all_md5s = [m["md5"] for s in sections for m in s["maps"]]
    return {
        "lang": i18n.get_active_language(),
        "mods": mods_key,
        "mods_list": mods_list,
        "skillset": skillset_key,
        "skillset_label": skillset_label,
        "skillset_families": get_farm_skillset_families(),
        "available_skillsets": _list_available_farm_skillsets(conn),
        "ranked_maps_count": ranked_cnt,
        "form": form,
        "shelf": {
            "has_top": shelf["has_top"],
            "top_count": shelf["top_count"],
            "pp_max": shelf["pp_max"],
            "pp_top15": shelf["pp_top15"],
            "pp_median": shelf["pp_median"],
            "pp_floor": shelf["pp_floor"],
        },
        "total_maps": len(all_md5s),
        "md5s": all_md5s,
        "sections": sections,
    }


def _farm_storage_key(today_local: str, mods_key: str, skillset_key: str = "auto") -> str:
    if skillset_key == "auto":
        return f"farm:{today_local}:{mods_key}"
    return f"farm:{today_local}:{mods_key}:{skillset_key}"


def get_or_create_farm(
    conn: sqlite3.Connection,
    mods: str = "NM",
    refresh: bool = False,
    seed: int | None = None,
    skillset: str = "auto",
) -> dict[str, Any]:
    """Return today's pinned PP farm recommendations for `(mods, skillset)`."""
    mods_key, _ = pp_mods.normalize_mods(mods)
    skillset_key = normalize_farm_skillset(skillset)
    _, skillset_label = _resolve_skillset_collections(conn, skillset_key)
    coach_engine._ensure_active_workouts_table(conn)
    today_local = datetime.now().date().isoformat()
    fkey = _farm_storage_key(today_local, mods_key, skillset_key)

    if not refresh and seed is None:
        row = conn.execute(
            "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
            (fkey,),
        ).fetchone()
        if row:
            try:
                saved = json.loads(row["workout_json"])
                saved_cnt = sum(len(s.get("maps") or []) for s in (saved.get("sections") or []))
                if saved_cnt > 0 and saved.get("lang") == i18n.get_active_language():
                    # Refresh form summary & available skillsets live while keeping map list pinned
                    saved["form"] = _analyze_farm_form(conn)
                    saved["skillset"] = skillset_key
                    saved["skillset_label"] = skillset_label
                    saved["skillset_families"] = get_farm_skillset_families()
                    saved["available_skillsets"] = _list_available_farm_skillsets(conn)
                    return _annotate_farm_votes_and_progress(conn, saved, row["created_at"])
            except Exception:
                pass

    data = generate_farm_recommendations(conn, mods=mods_key, seed=seed, skillset=skillset_key)
    now_utc = datetime.now(timezone.utc).isoformat()
    annotated = _annotate_farm_votes_and_progress(conn, data, now_utc)
    if seed is None and int(annotated.get("total_maps") or 0) > 0:
        with conn:
            conn.execute(
                """
                INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json)
                VALUES (?, ?, ?)
                """,
                (fkey, now_utc, json.dumps(annotated, ensure_ascii=False)),
            )
    return annotated


def expand_farm_pool(
    conn: sqlite3.Connection,
    mods: str = "NM",
    section_id: str | None = None,
    count: int = 2,
    skillset: str = "auto",
) -> dict[str, Any]:
    """Append additional Ranked/Approved farm cards to a section without reshuffling existing ones."""
    mods_key, mods_list = pp_mods.normalize_mods(mods)
    skillset_key = normalize_farm_skillset(skillset)
    target_cols, skillset_label = _resolve_skillset_collections(conn, skillset_key)
    cnt = max(1, min(6, int(count)))

    current = get_or_create_farm(conn, mods=mods_key, refresh=False, skillset=skillset_key)
    today_local = datetime.now().date().isoformat()
    fkey = _farm_storage_key(today_local, mods_key, skillset_key)
    row = conn.execute(
        "SELECT created_at, workout_json FROM active_workouts WHERE workout_key = ?",
        (fkey,),
    ).fetchone()
    if not row:
        return {"ok": True, "added": 0, "farm": current}

    saved = json.loads(row["workout_json"])
    created_at = row["created_at"]
    wcfg = get_settings()["workout"]
    form = _analyze_farm_form(conn)
    shelf = _load_pp_shelf(conn)
    fb_profile = coach_engine._load_feedback_profile(conn, "farm")

    used_md5s = {m["md5"] for s in (saved.get("sections") or []) for m in (s.get("maps") or []) if m.get("md5")}
    seen_titles = {(m.get("title") or "").lower().strip() for s in (saved.get("sections") or []) for m in (s.get("maps") or [])}

    rng = random.Random()
    comf_pool, choke_pool, ceil_pool = _collect_farm_candidates(
        conn, form, shelf, mods_key, mods_list, fb_profile, wcfg, set(used_md5s), set(seen_titles), rng,
        target_cols=target_cols,
        selected_skillset_label=skillset_label if target_cols else None,
    )
    pools = {
        "comfortable": comf_pool,
        "chokes": choke_pool,
        "ceiling": ceil_pool,
    }
    target_secs = [section_id] if section_id in pools else ["comfortable", "chokes", "ceiling"]

    added_total = 0
    for sec in saved.get("sections") or []:
        sid = sec.get("id")
        if sid not in target_secs:
            continue
        new_cards = _pick_unique(pools[sid], cnt, used_md5s, seen_titles)
        if new_cards:
            sec["maps"] = list(sec.get("maps") or []) + new_cards
            added_total += len(new_cards)

    saved["form"] = form
    saved["skillset"] = skillset_key
    saved["skillset_label"] = skillset_label
    saved["skillset_families"] = get_farm_skillset_families()
    saved["available_skillsets"] = _list_available_farm_skillsets(conn)
    annotated = _annotate_farm_votes_and_progress(conn, saved, created_at)
    with conn:
        conn.execute(
            "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
            (json.dumps(annotated, ensure_ascii=False), fkey),
        )
    return {"ok": True, "added": added_total, "farm": annotated}


def record_farm_feedback(
    conn: sqlite3.Connection,
    md5: str,
    vote: int = 1,
    collection: str = "",
    mods: str = "NM",
    skillset: str = "auto",
) -> dict[str, Any]:
    """Record like (+1), dislike (-1), or clear (0) for a farm card; dislike removes it immediately."""
    mods_key, _ = pp_mods.normalize_mods(mods)
    skillset_key = normalize_farm_skillset(skillset)
    coach_engine._ensure_feedback_table(conn)
    coach_engine._ensure_active_workouts_table(conn)

    now_iso = datetime.now(timezone.utc).isoformat()
    existing = conn.execute(
        "SELECT vote FROM workout_feedback WHERE md5 = ? AND goal = 'farm'",
        (md5,),
    ).fetchone()
    final_vote = 0 if (vote == 1 and existing and int(existing["vote"]) == 1) else int(vote)

    if final_vote == 0:
        with conn:
            conn.execute("DELETE FROM workout_feedback WHERE md5 = ? AND goal = 'farm'", (md5,))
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
                ) VALUES (?, 'farm', ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    md5,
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
    fkey = _farm_storage_key(today_local, mods_key, skillset_key)
    row = conn.execute(
        "SELECT workout_json FROM active_workouts WHERE workout_key = ?",
        (fkey,),
    ).fetchone()
    removed = False
    if row and final_vote < 0:
        saved = json.loads(row["workout_json"])
        for sec in saved.get("sections") or []:
            before_n = len(sec.get("maps") or [])
            sec["maps"] = [m for m in (sec.get("maps") or []) if m.get("md5") != md5]
            if len(sec["maps"]) < before_n:
                removed = True
        with conn:
            conn.execute(
                "UPDATE active_workouts SET workout_json = ? WHERE workout_key = ?",
                (json.dumps(saved, ensure_ascii=False), fkey),
            )

    farm = get_or_create_farm(conn, mods=mods_key, refresh=False, skillset=skillset_key)
    return {"ok": True, "vote": final_vote, "removed": removed, "farm": farm}
