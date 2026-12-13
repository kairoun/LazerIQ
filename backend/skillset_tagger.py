from __future__ import annotations

import math
import os
import sqlite3
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

from .settings import get_osu_files_dir


def _classify_single_map(args: tuple[str, str, float, float, float, float, float, int, str]) -> tuple[str, list[str]]:
    """Fast portable heuristic classifier for a single osu!std beatmap."""
    md5, bm_hash, sr, bpm, ar, cs, length_ms, total_objects, files_dir_str = args
    tags: set[str] = set()

    # Basic metadata signals
    dur_min = (length_ms or 0.0) / 60000.0
    if dur_min >= 4.0 and total_objects >= 600:
        tags.add("*consistency/marathon")
    if cs >= 5.0:
        tags.add("*precision/high cs")
    if ar <= 8.5 and sr >= 4.5:
        tags.add("*skillset/reading")

    # Quick .osu geometry scan for accurate stream / jump / tech signals
    stream_notes = 0
    burst_notes = 0
    long_streams = 0
    spaced_stream_notes = 0
    cutstream_hits = 0
    jump_count = 0
    cross_screen_jumps = 0
    sharp_angles = 0
    slider_count = 0
    obj_count = 0

    if bm_hash and len(bm_hash) >= 2:
        osu_path = Path(files_dir_str) / bm_hash[0] / bm_hash[:2] / bm_hash
        if osu_path.exists():
            try:
                objs: list[tuple[float, float, float, bool]] = []
                in_ho = False
                with open(osu_path, "r", encoding="utf-8", errors="replace") as f:
                    for raw in f:
                        s = raw.strip()
                        if not s:
                            continue
                        if s.startswith("["):
                            in_ho = s == "[HitObjects]"
                            continue
                        if not in_ho:
                            continue
                        p = s.split(",")
                        if len(p) < 4:
                            continue
                        ot = int(p[3])
                        if (ot & 8) != 0:
                            continue
                        objs.append((float(p[2]), float(p[0]), float(p[1]), (ot & 2) != 0))

                obj_count = len(objs)
                radius = max(12.0, 54.4 - 4.48 * cs)
                run_len = 0
                prev_vec: tuple[float, float] | None = None

                for i in range(1, obj_count):
                    t0, x0, y0, _ = objs[i - 1]
                    t1, x1, y1, is_sl = objs[i]
                    if is_sl:
                        slider_count += 1
                    dt = t1 - t0
                    dx, dy = x1 - x0, y1 - y0
                    dist = math.hypot(dx, dy)

                    if 20.0 <= dt <= 145.0:
                        run_len += 1
                        if dist >= 1.9 * radius:
                            spaced_stream_notes += 1
                        if dist >= 3.2 * radius:
                            cutstream_hits += 1
                    else:
                        if run_len >= 8:
                            stream_notes += run_len + 1
                            if run_len >= 16:
                                long_streams += 1
                        elif run_len >= 3:
                            burst_notes += run_len + 1
                        run_len = 0

                        if 110.0 <= dt <= 420.0 and dist >= 2.2 * radius:
                            jump_count += 1
                            if dist >= 280.0:
                                cross_screen_jumps += 1
                            if prev_vec is not None and dist > 20.0:
                                pvx, pvy = prev_vec
                                plen = math.hypot(pvx, pvy)
                                if plen > 20.0:
                                    cos_a = max(-1.0, min(1.0, (dx * pvx + dy * pvy) / (dist * plen)))
                                    if cos_a < -0.55:  # sharp > 123 deg reversal
                                        sharp_angles += 1
                            prev_vec = (dx, dy)
                        else:
                            prev_vec = None

                if run_len >= 8:
                    stream_notes += run_len + 1
                    if run_len >= 16:
                        long_streams += 1
                elif run_len >= 3:
                    burst_notes += run_len + 1
            except Exception:
                pass

    n = max(1, obj_count or total_objects or 1)
    stream_ratio = stream_notes / n
    burst_ratio = burst_notes / n
    jump_ratio = jump_count / n
    slider_ratio = slider_count / n

    # Streams family
    if stream_ratio >= 0.14 or stream_notes >= 90:
        tags.add("*streams/flow aim")
        if spaced_stream_notes >= max(24, int(stream_notes * 0.22)):
            tags.add("*streams/spaced streams")
        if long_streams >= 3 or stream_notes >= 240:
            tags.add("*streams/stamina")
        if bpm >= 200.0:
            tags.add("*streams/speed")
        if cutstream_hits >= 14:
            tags.add("*streams/cutstreams")
    elif burst_ratio >= 0.15 or burst_notes >= 45:
        tags.add("*streams/bursts")

    # Jumps family
    if jump_ratio >= 0.18 or jump_count >= 60:
        if cross_screen_jumps >= 18:
            tags.add("*jumps/cross-screen")
        if sharp_angles >= max(16, int(jump_count * 0.25)):
            tags.add("*jumps/sharp")
        elif jump_ratio >= 0.24:
            tags.add("*jumps/wide & geometric")
        else:
            tags.add("*jumps/linear")
        if dur_min >= 2.8 and jump_count >= 160:
            tags.add("*jumps/stamina")

    # Tech & Alt family
    if slider_ratio >= 0.42:
        tags.add("*tech/slider tech")
    if 0.08 <= burst_ratio <= 0.28 and slider_ratio >= 0.30:
        tags.add("*tech/finger control")
    if bpm >= 210.0 and jump_ratio >= 0.12 and stream_ratio < 0.14:
        tags.add("*skillset/alt")
    if slider_ratio >= 0.32 and sharp_angles >= 12:
        tags.add("*tech/aim control")

    # Ensure every std map gets at least 1 sensible tag
    if not tags:
        if stream_notes >= jump_count and stream_notes > 0:
            tags.add("*streams/bursts")
        elif slider_ratio >= 0.35:
            tags.add("*tech/aim control")
        else:
            tags.add("*jumps/linear")

    return md5, sorted(tags)


def tag_beatmaps_locally(conn: sqlite3.Connection, overwrite_existing: bool = False) -> dict[str, Any]:
    """Classify local beatmaps into `*`-prefixed skillset collections inside SQLite only (never mutates client.realm)."""
    files_dir_str = str(get_osu_files_dir())
    if overwrite_existing:
        rows = conn.execute(
            "SELECT md5, hash, star_rating, bpm, ar, cs, length_ms, total_objects FROM beatmaps"
        ).fetchall()
    else:
        rows = conn.execute(
            """
            SELECT b.md5, b.hash, b.star_rating, b.bpm, b.ar, b.cs, b.length_ms, b.total_objects
            FROM beatmaps b
            WHERE NOT EXISTS (
                SELECT 1 FROM beatmap_collections bc
                WHERE bc.md5 = b.md5
                  AND bc.collection_name LIKE '*%'
                  AND LOWER(bc.collection_name) NOT LIKE '*coach/%'
            )
            """
        ).fetchall()

    tasks = [
        (
            r["md5"],
            r["hash"] or "",
            float(r["star_rating"] or 0.0),
            float(r["bpm"] or 0.0),
            float(r["ar"] or 0.0),
            float(r["cs"] or 4.0),
            float(r["length_ms"] or 0.0),
            int(r["total_objects"] or 0),
            files_dir_str,
        )
        for r in rows
    ]

    if not tasks:
        return {"ok": True, "classified": 0, "collections_updated": 0, "message": "Все карты уже размечены скиллсетами."}

    workers = max(1, min(os.cpu_count() or 4, 6))
    if len(tasks) < 64 or workers == 1:
        results = [_classify_single_map(t) for t in tasks]
    else:
        with ThreadPoolExecutor(max_workers=workers) as pool:
            results = list(pool.map(_classify_single_map, tasks))

    pairs: list[tuple[str, str]] = []
    col_counts: Counter[str] = Counter()
    for md5, tags in results:
        for t in tags:
            pairs.append((md5, t))
            col_counts[t] += 1

    with conn:
        if overwrite_existing:
            conn.execute("DELETE FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'")
            conn.execute("DELETE FROM collections WHERE is_coach_tag = 1 AND LOWER(name) NOT LIKE '*coach/%'")
        conn.executemany(
            "INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, ?)",
            pairs,
        )
        # Recompute counts for all `*` skillset collections (excluding exported `*coach/*` playlists)
        all_star_counts = conn.execute(
            """
            SELECT collection_name, COUNT(*) AS cnt
            FROM beatmap_collections
            WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'
            GROUP BY collection_name
            """
        ).fetchall()
        for r in all_star_counts:
            conn.execute(
                "INSERT OR REPLACE INTO collections (name, is_coach_tag, map_count) VALUES (?, 1, ?)",
                (r["collection_name"], int(r["cnt"])),
            )

    return {
        "ok": True,
        "classified": len(results),
        "tags_added": len(pairs),
        "collections_updated": len(col_counts),
        "message": f"Размечено {len(results):,} карт по {len(col_counts)} скиллсет-коллекциям (только в базе osu! Coach).",
    }
