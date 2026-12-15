from __future__ import annotations

import html
import json
import re
import shutil
import sqlite3
import subprocess
import tempfile
import urllib.request
from collections import Counter, defaultdict
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

from . import skillset_tagger
from .config import DATA_DIR, REALM_BRIDGE_BIN
from .db import get_conn, init_db
from .platform_utils import copy_file_share_read, popen_hidden_kwargs
from .settings import (
    get_client_realm_path,
    get_online_sync_enabled,
    get_session_gap_minutes,
    get_user_id,
)

RANK_MAP = {
    -1: "F",
    0: "D",
    1: "C",
    2: "B",
    3: "A",
    4: "S",
    5: "SH",
    6: "SS",
    7: "SSH",
}


def parse_lazer_mods(mods_raw: str) -> str:
    if not mods_raw or mods_raw.strip() in ("", "[]"):
        return "NM"
    try:
        arr = json.loads(mods_raw)
        if isinstance(arr, list):
            acronyms = []
            for item in arr:
                acr = item.get("acronym", "") if isinstance(item, dict) else str(item)
                if acr and acr not in ("CL",):
                    acronyms.append(acr)
            return "".join(acronyms) if acronyms else "NM"
    except Exception:
        pass
    # Fallback plain acronym string
    cleaned = re.sub(r"[^A-Za-z0-9]", "", mods_raw)
    return cleaned or "NM"


def parse_lazer_stats(stats_raw: str) -> tuple[int, int, int, int, int]:
    """Return (n300, n100, n50, nmiss, slider_breaks)."""
    if not stats_raw:
        return (0, 0, 0, 0, 0)
    try:
        d = json.loads(stats_raw)
        n300 = int(d.get("great", 0) or 0) + int(d.get("perfect", 0) or 0)
        n100 = int(d.get("ok", 0) or 0) + int(d.get("good", 0) or 0)
        n50 = int(d.get("meh", 0) or 0)
        nmiss = int(d.get("miss", 0) or 0)
        sb = int(d.get("large_tick_miss", 0) or 0) + int(d.get("combo_break", 0) or 0)
        return (n300, n100, n50, nmiss, sb)
    except Exception:
        return (0, 0, 0, 0, 0)


def parse_iso_dt(dt_str: str) -> datetime:
    s = dt_str.replace("Z", "+00:00")
    try:
        return datetime.fromisoformat(s)
    except ValueError:
        # Handle >6 fractional digits from .NET DateTimeOffset
        s = re.sub(r"(\.\d{6})\d+", r"\1", s)
        return datetime.fromisoformat(s)


def export_realm_snapshot(
    realm_path: Path | None = None,
    user_id: int | None = None,
) -> dict[str, Any]:
    """Safely copy client.realm to a temp folder and export JSON via RealmBridge."""
    rpath = realm_path if realm_path is not None else get_client_realm_path()
    uid = user_id if user_id is not None else get_user_id()
    if not rpath.exists():
        raise FileNotFoundError(f"client.realm not found at {rpath}")
    if not REALM_BRIDGE_BIN.exists():
        raise FileNotFoundError(f"RealmBridge binary not found at {REALM_BRIDGE_BIN}")

    with tempfile.TemporaryDirectory(prefix="osu_coach_realm_") as tmpdir:
        tmp_path = Path(tmpdir)
        realm_copy = tmp_path / "client.realm"
        copy_file_share_read(rpath, realm_copy)
        out_dir = tmp_path / "out"
        out_dir.mkdir(exist_ok=True)

        proc = subprocess.run(
            [str(REALM_BRIDGE_BIN), "export-snapshot", str(realm_copy), str(out_dir), str(uid)],
            capture_output=True,
            text=True,
            check=True,
            **popen_hidden_kwargs(),
        )
        beatmaps = json.loads((out_dir / "beatmaps.json").read_text(encoding="utf-8"))
        collections = json.loads((out_dir / "collections.json").read_text(encoding="utf-8"))
        scores = json.loads((out_dir / "scores.json").read_text(encoding="utf-8"))

        return {
            "beatmaps": beatmaps,
            "collections": collections,
            "scores": scores,
            "stdout": proc.stdout.strip(),
        }


def fetch_online_profile_and_top100(user_id: int | None = None, timeout: int = 12) -> dict[str, Any] | None:
    """Best-effort fetch of public profile summary and top-100 plays from osu.ppy.sh."""
    uid = user_id if user_id is not None else get_user_id()
    if not uid:
        return None
    user_id = uid
    headers = {"User-Agent": "Mozilla/5.0 (X11; Linux x86_64) osu-coach/1.0"}
    result: dict[str, Any] = {"profile": None, "top100": []}

    try:
        req = urllib.request.Request(f"https://osu.ppy.sh/users/{user_id}", headers=headers)
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            page = resp.read().decode("utf-8", errors="replace")
        m = re.search(r'data-initial-data="([^"]+)"', page)
        if m:
            raw = json.loads(html.unescape(m.group(1)))
            result["profile"] = raw.get("user", raw)
    except Exception:
        pass

    try:
        req2 = urllib.request.Request(
            f"https://osu.ppy.sh/users/{user_id}/scores/best?mode=osu&limit=100",
            headers=headers,
        )
        with urllib.request.urlopen(req2, timeout=timeout) as resp:
            data = json.loads(resp.read().decode("utf-8", errors="replace"))
            if isinstance(data, list):
                result["top100"] = data
    except Exception:
        pass

    if not result["profile"] and not result["top100"]:
        return None
    return result


def sync_from_realm(
    conn: sqlite3.Connection,
    realm_path: Path | None = None,
    user_id: int | None = None,
    fetch_online: bool | None = None,
) -> dict[str, Any]:
    """Import beatmaps, collections, scores, online top-100 PP, and rebuild sessions."""
    init_db(conn)
    rpath = realm_path if realm_path is not None else get_client_realm_path()
    uid = user_id if user_id is not None else get_user_id()
    do_online = get_online_sync_enabled() if fetch_online is None else (fetch_online and get_online_sync_enabled())
    fetch_online = do_online and uid > 0
    user_id = uid
    snap = export_realm_snapshot(realm_path=rpath, user_id=uid)

    beatmaps = snap["beatmaps"]
    collections = snap["collections"]
    scores = snap["scores"]

    hash_to_md5: dict[str, str] = {}
    oid_to_md5: dict[int, str] = {}

    # 1. Upsert beatmaps
    bm_rows = []
    seen_md5 = set()
    for b in beatmaps:
        md5 = b.get("md5") or ""
        h = b.get("hash") or ""
        oid = int(b.get("onlineId") or 0)
        if h and md5:
            hash_to_md5[h] = md5
        if oid > 0 and md5:
            oid_to_md5[oid] = md5
        if not md5 or md5 in seen_md5:
            continue
        seen_md5.add(md5)
        bm_rows.append((
            md5, h, b.get("bgHash") or "", b.get("audioHash") or "", oid, int(b.get("setOnlineId") or -1),
            b.get("artist") or "", b.get("title") or "", b.get("diffName") or "", b.get("creator") or "",
            float(b.get("starRating") or 0.0), float(b.get("bpm") or 0.0),
            float(b.get("ar") or 0.0), float(b.get("cs") or 0.0),
            float(b.get("od") or 0.0), float(b.get("hp") or 0.0),
            float(b.get("sliderMult") or 1.4), float(b.get("lengthMs") or 0.0),
            int(b.get("totalObjects") or 0), json.dumps(b.get("userTags") or []),
            int(b.get("status") if b.get("status") is not None else 0),
        ))

    with conn:
        conn.executemany(
            """
            INSERT OR REPLACE INTO beatmaps (
                md5, hash, bg_hash, audio_hash, online_id, set_online_id, artist, title, diff_name, creator,
                star_rating, bpm, ar, cs, od, hp, slider_mult, length_ms, total_objects, user_tags_json, status
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            """,
            bm_rows,
        )

        # 2. Refresh collections snapshot without wiping local auto-tagged `*` skillsets
        # Ignore exported playlists like `*coach/today` or `*coach/farm` when checking if Realm has real `*` skillset collections.
        realm_skillset_cols = [
            c for c in collections
            if (c.get("name") or "").startswith("*") and not (c.get("name") or "").lower().startswith("*coach/")
        ]
        has_realm_skillset_tags = len(realm_skillset_cols) >= 3

        if has_realm_skillset_tags:
            conn.execute("DELETE FROM collections")
            conn.execute("DELETE FROM beatmap_collections")
        else:
            # Preserve local SQLite-only skillset tags (`*streams/...`, `*jumps/...`, etc.) across syncs
            conn.execute("DELETE FROM collections WHERE is_coach_tag = 0 OR LOWER(name) LIKE '*coach/%'")
            conn.execute("DELETE FROM beatmap_collections WHERE collection_name NOT LIKE '*%' OR LOWER(collection_name) LIKE '*coach/%'")
            conn.execute("DELETE FROM beatmap_collections WHERE md5 NOT IN (SELECT md5 FROM beatmaps)")

        col_rows = []
        bc_rows = []
        for col in collections:
            cname = col.get("name") or ""
            if not cname:
                continue
            md5s = list(dict.fromkeys(m for m in (col.get("md5s") or []) if m))
            is_coach = 1 if (cname.startswith("*") and not cname.lower().startswith("*coach/")) else 0
            col_rows.append((cname, is_coach, len(md5s)))
            for m in md5s:
                bc_rows.append((m, cname))

        conn.executemany("INSERT OR REPLACE INTO collections (name, is_coach_tag, map_count) VALUES (?, ?, ?)", col_rows)
        conn.executemany("INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, ?)", bc_rows)

        # 3. Upsert local scores
        sc_rows = []
        for s in scores:
            md5 = s.get("bmMd5") or hash_to_md5.get(s.get("bmHash") or "") or oid_to_md5.get(int(s.get("bmOnlineId") or 0)) or ""
            if not md5:
                continue
            mods_raw = s.get("mods") or ""
            mods = parse_lazer_mods(mods_raw)
            n300, n100, n50, nmiss, sb = parse_lazer_stats(s.get("stats") or "")
            rk = int(s.get("rank") if s.get("rank") is not None else 3)
            grade = RANK_MAP.get(rk, "A")
            sc_rows.append((
                s["scoreId"],
                s["date"],
                md5,
                s.get("bmHash") or "",
                int(s.get("bmOnlineId") or 0),
                mods,
                mods_raw,
                float(s.get("acc") or 0.0) * 100.0,
                s.get("pp"),
                rk,
                grade,
                int(s.get("maxCombo") or 0),
                int(s.get("totalScore") or 0),
                n300, n100, n50, nmiss, sb,
                int(s.get("pausesCount") or 0),
                s.get("replayHash"),
                "local",
            ))

        conn.executemany(
            """
            INSERT INTO scores (
                score_id, date_utc, md5, bm_hash, bm_online_id, mods, mods_raw,
                acc, pp, rank_int, grade, max_combo, total_score,
                n300, n100, n50, nmiss, slider_breaks, pauses_count, replay_hash, source
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(score_id) DO UPDATE SET
                acc=excluded.acc,
                pp=COALESCE(excluded.pp, scores.pp),
                mods=excluded.mods,
                replay_hash=COALESCE(excluded.replay_hash, scores.replay_hash)
            """,
            sc_rows,
        )

    online_matched = 0
    profile_saved = False
    if fetch_online:
        online = fetch_online_profile_and_top100(user_id=user_id)
        if online:
            if online.get("profile"):
                u = online["profile"]
                st = u.get("statistics") or {}
                with conn:
                    conn.execute(
                        """
                        INSERT INTO profile_snapshots (
                            fetched_at, username, user_id, country_code, pp, global_rank,
                            country_rank, peak_rank, hit_accuracy, play_count, play_hours, max_combo, raw_json
                        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                        """,
                        (
                            datetime.now(timezone.utc).isoformat(),
                            u.get("username") or "",
                            int(u.get("id") or user_id),
                            u.get("country_code") or "",
                            float(st.get("pp") or 0.0),
                            int(st.get("global_rank") or 0),
                            int(st.get("country_rank") or 0),
                            int((u.get("rank_highest") or {}).get("rank") or 0),
                            float(st.get("hit_accuracy") or 0.0),
                            int(st.get("play_count") or 0),
                            round(float(st.get("play_time") or 0.0) / 3600.0, 1),
                            int(st.get("maximum_combo") or 0),
                            json.dumps({"grade_counts": st.get("grade_counts"), "level": st.get("level"), "join_date": u.get("join_date")}),
                        ),
                    )
                profile_saved = True

            # Match online top-100 PP onto local scores (or insert online-only entry if not present locally)
            top100 = online.get("top100") or []
            if top100:
                with conn:
                    conn.execute("UPDATE scores SET online_top_rank = NULL")
                    for idx, sc in enumerate(top100):
                        bm = sc.get("beatmap") or {}
                        md5 = bm.get("checksum") or oid_to_md5.get(int(bm.get("id") or 0)) or ""
                        pp = float(sc.get("pp") or 0.0)
                        acc = float(sc.get("accuracy") or 0.0) * 100.0
                        combo = int(sc.get("max_combo") or 0)
                        mods_arr = sc.get("mods") or []
                        mods_list = [m.get("acronym", "") if isinstance(m, dict) else str(m) for m in mods_arr]
                        mod_str = "".join(m for m in mods_list if m and m != "CL") or "NM"
                        if not md5:
                            continue
                        # Find best matching local score on same md5 & close acc/combo
                        row = conn.execute(
                            """
                            SELECT score_id FROM scores
                            WHERE md5 = ?
                            ORDER BY ABS(acc - ?) + ABS(max_combo - ?) * 0.01 ASC
                            LIMIT 1
                            """,
                            (md5, acc, combo),
                        ).fetchone()
                        if row:
                            conn.execute(
                                "UPDATE scores SET pp = ?, online_top_rank = ? WHERE score_id = ?",
                                (round(pp, 2), idx + 1, row["score_id"]),
                            )
                            online_matched += 1
                        else:
                            # Insert online top play so top-100 is always complete
                            stats = sc.get("statistics") or {}
                            n300 = int(stats.get("great", stats.get("count_300", 0)) or 0)
                            n100 = int(stats.get("ok", stats.get("count_100", 0)) or 0)
                            n50 = int(stats.get("meh", stats.get("count_50", 0)) or 0)
                            nmiss = int(stats.get("miss", stats.get("count_miss", 0)) or 0)
                            grade = sc.get("rank", "A")
                            rk_rev = {"SS": 6, "SSH": 7, "X": 6, "XH": 7, "S": 4, "SH": 5, "A": 3, "B": 2, "C": 1, "D": 0}
                            conn.execute(
                                """
                                INSERT OR REPLACE INTO scores (
                                    score_id, date_utc, md5, bm_online_id, mods, acc, pp, online_top_rank,
                                    rank_int, grade, max_combo, n300, n100, n50, nmiss, source
                                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'online')
                                """,
                                (
                                    f"online_{sc.get('id', idx)}",
                                    sc.get("ended_at") or sc.get("created_at") or datetime.now(timezone.utc).isoformat(),
                                    md5, int(bm.get("id") or 0), mod_str, round(acc, 4), round(pp, 2), idx + 1,
                                    rk_rev.get(grade, 3), grade, combo, n300, n100, n50, nmiss,
                                ),
                            )
                            online_matched += 1

    # If user does not keep `*` skillset collections inside client.realm, auto-tag any newly added maps locally in SQLite
    auto_tagged = 0
    if not has_realm_skillset_tags and bm_rows:
        try:
            tag_res = skillset_tagger.tag_beatmaps_locally(conn, overwrite_existing=False)
            auto_tagged = int(tag_res.get("classified") or 0)
        except Exception:
            pass

    sessions_count = rebuild_sessions(conn)
    return {
        "beatmaps": len(bm_rows),
        "collections": len(col_rows),
        "scores_imported": len(sc_rows),
        "online_top100_matched": online_matched,
        "profile_saved": profile_saved,
        "sessions_rebuilt": sessions_count,
        "auto_tagged": auto_tagged,
    }


def effective_score_play_sec(length_ms: float | None, mods: str | None) -> float:
    """Return active gameplay seconds for one completed beatmap play, accounting for DT/HT speed mods."""
    base_sec = (float(length_ms) / 1000.0) if (length_ms and float(length_ms) > 5000.0) else 120.0
    up = str(mods or "").upper()
    if "DT" in up or "NC" in up:
        base_sec /= 1.5
    elif "HT" in up or "DC" in up:
        base_sec /= 0.75
    return max(10.0, min(3600.0, base_sec))


def rebuild_sessions(conn: sqlite3.Connection, gap_minutes: int | None = None) -> int:
    """Segment chronological local scores into gaming sessions and compute gameplay duration & fatigue metrics."""
    if gap_minutes is None:
        gap_minutes = get_session_gap_minutes()
    rows = conn.execute(
        """
        SELECT s.score_id, s.date_utc, s.md5, s.mods, s.acc, s.rank_int,
               COALESCE(b.star_rating, 0.0) AS sr,
               COALESCE(b.length_ms, 0.0) AS length_ms,
               ra.ur AS ur
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.source = 'local'
        ORDER BY s.date_utc ASC
        """
    ).fetchall()

    # Load md5 -> coach (*) collections
    col_map: dict[str, list[str]] = defaultdict(list)
    for r in conn.execute("SELECT md5, collection_name FROM beatmap_collections WHERE collection_name LIKE '*%'"):
        col_map[r["md5"]].append(r["collection_name"])

    # Load non-pass live_attempts (retries/quits/fails) so active failed attempts also count toward gameplay time
    # Tuple: (start_dt, end_ts, md5, play_sec)
    nonpass_attempts: list[tuple[datetime, float, str, float]] = []
    try:
        la_cols = {r["name"] for r in conn.execute("PRAGMA table_info(live_attempts)").fetchall()}
        ps_expr = "la.play_sec" if "play_sec" in la_cols else "0.0 AS play_sec"
        for la in conn.execute(
            f"""
            SELECT la.started_at, la.ended_at, la.md5, la.mods, la.progress_pct, {ps_expr},
                   COALESCE(b.length_ms, 0.0) AS length_ms
            FROM live_attempts la
            LEFT JOIN beatmaps b ON b.md5 = la.md5
            WHERE la.outcome IN ('retry', 'quit', 'fail')
            ORDER BY la.started_at ASC
            """
        ).fetchall():
            try:
                t0 = parse_iso_dt(la["started_at"])
            except Exception:
                continue
            eff_full = effective_score_play_sec(la["length_ms"], la["mods"])
            prog = max(0.0, min(100.0, float(la["progress_pct"] or 0.0)))
            end_ts = t0.timestamp()
            if la["ended_at"]:
                try:
                    end_ts = parse_iso_dt(la["ended_at"]).timestamp()
                except Exception:
                    end_ts = t0.timestamp()
            ps = float(la["play_sec"] or 0.0)
            if ps <= 0.0:
                wall_ps = max(0.0, end_ts - t0.timestamp())
                prog_ps = eff_full * (prog / 100.0) if prog > 0.0 else 0.0
                if wall_ps > 0.0 and prog_ps > 0.0:
                    ps = min(wall_ps, prog_ps * 1.15 + 5.0)
                else:
                    ps = max(wall_ps, prog_ps)
            ps = max(0.0, min(ps, eff_full * 1.05, 900.0))
            if ps >= 3.0:
                nonpass_attempts.append((t0, end_ts, str(la["md5"] or ""), ps))
    except Exception:
        pass

    if not rows:
        return 0

    groups: list[list[tuple[sqlite3.Row, datetime]]] = []
    cur: list[tuple[sqlite3.Row, datetime]] = []
    gap_sec = gap_minutes * 60.0

    for row in rows:
        dt = parse_iso_dt(row["date_utc"])
        if cur and (dt - cur[-1][1]).total_seconds() > gap_sec:
            groups.append(cur)
            cur = []
        cur.append((row, dt))
    if cur:
        groups.append(cur)

    la_idx = 0
    la_len = len(nonpass_attempts)

    with conn:
        conn.execute("DELETE FROM sessions")
        conn.execute("UPDATE scores SET session_id = NULL")

        for sess_idx, grp in enumerate(groups, start=1):
            start_dt = grp[0][1]
            end_dt = grp[-1][1]
            # Sum actual active gameplay time of completed maps + unpassed retries/quits/fails in this session
            gameplay_sec = sum(effective_score_play_sec(r["length_ms"], r["mods"]) for r, _ in grp)
            score_times_by_md5: dict[str, list[float]] = defaultdict(list)
            for r, dt in grp:
                score_times_by_md5[str(r["md5"] or "")].append(dt.timestamp())

            win_lo = start_dt.timestamp() - 180.0
            win_hi = end_dt.timestamp() + 180.0
            while la_idx < la_len and nonpass_attempts[la_idx][0].timestamp() < win_lo:
                la_idx += 1
            j = la_idx
            while j < la_len and nonpass_attempts[j][0].timestamp() <= win_hi:
                la_t0, la_end_ts, la_md5, la_ps = nonpass_attempts[j]
                # Avoid double-counting if this attempt actually completed and was saved in `scores`
                already_saved = any(
                    abs(st - la_end_ts) <= 75.0 or abs(st - la_t0.timestamp()) <= 75.0
                    for st in score_times_by_md5.get(la_md5, ())
                )
                if not already_saved:
                    gameplay_sec += la_ps
                j += 1
            dur_min = max(0.5, gameplay_sec / 60.0)
            n = len(grp)
            avg_sr = sum(float(r["sr"]) for r, _ in grp) / n
            avg_acc = sum(float(r["acc"]) for r, _ in grp) / n
            s_ranks = sum(1 for r, _ in grp if int(r["rank_int"]) >= 4)
            urs = [float(r["ur"]) for r, _ in grp if r["ur"] is not None and 20.0 <= float(r["ur"]) <= 350.0]
            avg_ur = (sum(urs) / len(urs)) if urs else None

            col_counter: Counter[str] = Counter()
            for r, _ in grp:
                for c in col_map.get(r["md5"], []):
                    if not c.startswith("*low-star"):
                        col_counter[c] += 1
            dom_col = col_counter.most_common(1)[0][0] if col_counter else ""

            # Fatigue delta: last 30% vs first 40% of session (requires >= 6 plays)
            fat_acc = None
            fat_ur = None
            if n >= 6:
                k1 = max(2, int(n * 0.4))
                k2 = max(2, int(n * 0.3))
                early_acc = sum(float(r["acc"]) for r, _ in grp[:k1]) / k1
                late_acc = sum(float(r["acc"]) for r, _ in grp[-k2:]) / k2
                fat_acc = round(late_acc - early_acc, 3)

                e_urs = [float(r["ur"]) for r, _ in grp[:k1] if r["ur"] is not None and 20 <= float(r["ur"]) <= 350]
                l_urs = [float(r["ur"]) for r, _ in grp[-k2:] if r["ur"] is not None and 20 <= float(r["ur"]) <= 350]
                if len(e_urs) >= 2 and len(l_urs) >= 2:
                    fat_ur = round((sum(l_urs) / len(l_urs)) - (sum(e_urs) / len(e_urs)), 2)

            conn.execute(
                """
                INSERT INTO sessions (
                    session_id, started_at, ended_at, duration_min, plays_count,
                    avg_sr, avg_acc, avg_ur, s_ranks, dominant_collection,
                    fatigue_ur_delta, fatigue_acc_delta
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    sess_idx,
                    start_dt.isoformat(),
                    end_dt.isoformat(),
                    round(dur_min, 1),
                    n,
                    round(avg_sr, 2),
                    round(avg_acc, 2),
                    round(avg_ur, 1) if avg_ur is not None else None,
                    s_ranks,
                    dom_col,
                    fat_ur,
                    fat_acc,
                ),
            )
            conn.executemany(
                "UPDATE scores SET session_id = ? WHERE score_id = ?",
                [(sess_idx, r["score_id"]) for r, _ in grp],
            )

    return len(groups)
