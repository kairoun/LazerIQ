from __future__ import annotations

import json
import lzma
import math
import os
import sqlite3
import struct
from datetime import datetime, timezone
from multiprocessing import Pool, cpu_count
from pathlib import Path
from typing import Any

import numpy as np

from .osu_geometry import apply_osu_stacking, compute_slider_curve
from .settings import get_osu_files_dir


def format_timestamp(ms: float) -> str:
    ms_i = max(0, int(round(ms)))
    m = ms_i // 60000
    s = (ms_i % 60000) // 1000
    r = ms_i % 1000
    return f"{m:02d}:{s:02d}:{r:03d}"


def _read_uleb128(buf: bytes, pos: int) -> tuple[int, int]:
    res = 0
    shift = 0
    n = len(buf)
    while pos < n:
        b = buf[pos]
        pos += 1
        res |= (b & 0x7F) << shift
        if not (b & 0x80):
            break
        shift += 7
    return res, pos


def _read_osu_string(buf: bytes, pos: int) -> tuple[str, int]:
    if pos >= len(buf):
        return "", pos
    flag = buf[pos]
    pos += 1
    if flag == 0:
        return "", pos
    length, pos = _read_uleb128(buf, pos)
    end = min(len(buf), pos + length)
    return buf[pos:end].decode("utf-8", errors="replace"), end


def parse_osr_frames(raw: bytes) -> tuple[dict[str, Any], list[tuple[float, float, float, int]]]:
    """Parse an osu! .osr binary replay into header metadata + absolute-time (t, x, y, keys) frames."""
    pos = 0
    mode = raw[pos]
    pos += 1
    version = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    bm_md5, pos = _read_osu_string(raw, pos)
    player, pos = _read_osu_string(raw, pos)
    rep_md5, pos = _read_osu_string(raw, pos)
    n300, n100, n50, geki, katu, nmiss = struct.unpack_from("<HHHHHH", raw, pos)
    pos += 12
    score = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    combo = struct.unpack_from("<H", raw, pos)[0]
    pos += 2
    perfect = raw[pos]
    pos += 1
    mods_int = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    _lifebar, pos = _read_osu_string(raw, pos)
    _timestamp = struct.unpack_from("<q", raw, pos)[0]
    pos += 8
    comp_len = struct.unpack_from("<I", raw, pos)[0]
    pos += 4
    comp_data = raw[pos : pos + comp_len]

    decomp = lzma.decompress(comp_data).decode("ascii", errors="replace")
    frames: list[tuple[float, float, float, int]] = []
    cur_t = 0.0
    for token in decomp.split(","):
        if not token:
            continue
        parts = token.split("|")
        if len(parts) != 4:
            continue
        try:
            dt = float(parts[0])
            x = float(parts[1])
            y = float(parts[2])
            keys = int(parts[3])
        except ValueError:
            continue
        # End sentinel in .osr is dt == -12345
        if int(dt) == -12345:
            continue
        cur_t += dt
        frames.append((cur_t, x, y, keys))

    header = {
        "mode": mode,
        "version": version,
        "bm_md5": bm_md5,
        "player": player,
        "n300": n300,
        "n100": n100,
        "n50": n50,
        "nmiss": nmiss,
        "combo": combo,
        "mods_int": mods_int,
    }
    return header, frames


def extract_mod_flags(mods_str: str, mods_raw: str = "") -> tuple[bool, bool, float]:
    """Return (is_hr, is_ez, clock_rate)."""
    m = (mods_str or "").upper()
    is_hr = "HR" in m
    is_ez = "EZ" in m
    rate = 1.0
    if "DT" in m or "NC" in m:
        rate = 1.5
    elif "HT" in m or "DC" in m:
        rate = 0.75

    # Check osu!lazer custom speed_change in mods_raw JSON
    if mods_raw:
        try:
            arr = json.loads(mods_raw)
            if isinstance(arr, list):
                for item in arr:
                    if isinstance(item, dict):
                        acr = (item.get("acronym") or "").upper()
                        if acr == "HR":
                            is_hr = True
                        elif acr == "EZ":
                            is_ez = True
                        settings = item.get("settings") or {}
                        if "speed_change" in settings:
                            sc = float(settings["speed_change"])
                            if 0.4 <= sc <= 2.5:
                                rate = sc
        except Exception:
            pass
    return is_hr, is_ez, rate


def parse_osu_hitobjects(osu_path: Path, is_hr: bool = False, is_ez: bool = False) -> dict[str, Any]:
    """Parse circles/sliders from .osu, apply HR/EZ transforms, exact osu! stacking, and tag pattern contexts."""
    cs = 4.0
    od = 8.0
    ar = 9.0
    slider_mult = 1.4
    stack_leniency = 0.7
    timing_uninherited: list[tuple[float, float]] = []
    timing_sv: list[tuple[float, float]] = []
    objs: list[dict[str, Any]] = []
    section = ""

    with open(osu_path, "r", encoding="utf-8", errors="replace") as f:
        for raw in f:
            s = raw.strip()
            if not s or s.startswith("//"):
                continue
            if s.startswith("[") and s.endswith("]"):
                section = s
                continue
            if section == "[General]" and s.startswith("StackLeniency:"):
                try:
                    stack_leniency = float(s.split(":", 1)[1].strip())
                except ValueError:
                    pass
            elif section == "[Difficulty]":
                if s.startswith("CircleSize:"):
                    cs = float(s.split(":", 1)[1].strip())
                elif s.startswith("OverallDifficulty:"):
                    od = float(s.split(":", 1)[1].strip())
                elif s.startswith("ApproachRate:"):
                    ar = float(s.split(":", 1)[1].strip())
                elif s.startswith("SliderMultiplier:"):
                    slider_mult = float(s.split(":", 1)[1].strip())
            elif section == "[TimingPoints]":
                p = s.split(",")
                if len(p) >= 2:
                    try:
                        tt = float(p[0])
                        bl = float(p[1])
                        uninh = int(p[6]) == 1 if len(p) >= 7 else (bl > 0)
                        if uninh and bl > 0:
                            timing_uninherited.append((tt, bl))
                            timing_sv.append((tt, 1.0))
                        elif bl < 0:
                            sv = max(0.1, min(10.0, -100.0 / bl))
                            timing_sv.append((tt, sv))
                    except ValueError:
                        pass
            elif section == "[HitObjects]":
                p = s.split(",")
                if len(p) < 5:
                    continue
                try:
                    x = float(p[0])
                    y = float(p[1])
                    t = float(p[2])
                    ot = int(p[3])
                except ValueError:
                    continue
                is_spinner = (ot & 8) != 0
                is_slider = (ot & 2) != 0
                if is_hr:
                    y = 384.0 - y
                obj: dict[str, Any] = {
                    "t": t,
                    "end_t": t,
                    "x": x,
                    "y": y,
                    "end_x": x,
                    "end_y": y,
                    "is_slider": is_slider,
                    "is_spinner": is_spinner,
                    "pattern": "other",
                }
                if is_spinner and len(p) >= 6:
                    try:
                        obj["end_t"] = max(t, float(p[5]))
                    except ValueError:
                        pass
                elif is_slider and len(p) >= 8:
                    try:
                        curve_parts = p[5].split("|")
                        ctype = curve_parts[0].strip().upper() if curve_parts else "B"
                        ctrl: list[tuple[float, float]] = [(x, y)]
                        for cp in curve_parts[1:]:
                            if ":" in cp:
                                cx_s, cy_s = cp.split(":", 1)
                                cx_v, cy_v = float(cx_s), float(cy_s)
                                if is_hr:
                                    cy_v = 384.0 - cy_v
                                ctrl.append((cx_v, cy_v))
                        slides = max(1, int(p[6]))
                        pix_len = max(1.0, float(p[7]))
                        obj["_slides"] = slides
                        obj["_pix_len"] = pix_len
                        if slides % 2 == 1:
                            curve = compute_slider_curve(ctype, ctrl, pix_len)
                            if curve:
                                obj["end_x"] = float(curve[-1][0])
                                obj["end_y"] = float(curve[-1][1])
                    except Exception:
                        pass
                objs.append(obj)

    if is_hr:
        cs = min(10.0, cs * 1.3)
        od = min(10.0, od * 1.4)
        ar = min(10.0, ar * 1.4)
    elif is_ez:
        cs = max(0.0, cs * 0.5)
        od = max(0.0, od * 0.5)
        ar = max(0.0, ar * 0.5)

    timing_uninherited.sort(key=lambda item: item[0])
    timing_sv.sort(key=lambda item: item[0])
    objs.sort(key=lambda o: o["t"])

    def _beat_len_at(tm: float) -> float:
        bl = timing_uninherited[0][1] if timing_uninherited else 333.33
        for tt, v in timing_uninherited:
            if tt <= tm + 1.0:
                bl = v
            else:
                break
        return bl

    def _sv_at(tm: float) -> float:
        sv = 1.0
        for tt, v in timing_sv:
            if tt <= tm + 1.0:
                sv = v
            else:
                break
        return sv

    for o in objs:
        if o["is_slider"] and "_pix_len" in o:
            dur_one = (o["_pix_len"] / max(1.0, 100.0 * slider_mult * _sv_at(o["t"]))) * _beat_len_at(o["t"])
            o["end_t"] = o["t"] + dur_one * o["_slides"]
        o.pop("_slides", None)
        o.pop("_pix_len", None)

    radius = max(10.0, 54.4 - 4.48 * cs)

    # Apply exact osu!lazer stacking (including negative stack heights on slider tails)
    apply_osu_stacking(objs, cs=cs, ar=ar, stack_leniency=stack_leniency, is_hr=is_hr)

    # Filter spinners out for hit/miss matching & pattern tagging
    objs = [o for o in objs if not o["is_spinner"]]
    n = len(objs)

    # Tag pattern context (stream >=8 fast notes, burst 3..7 fast notes, jump >=2.2R)
    if n >= 2:
        run_start = None
        runs = []
        for i in range(1, n):
            dt = objs[i]["t"] - objs[i - 1]["t"]
            if 20.0 <= dt <= 145.0:
                if run_start is None:
                    run_start = i - 1
            else:
                if run_start is not None:
                    runs.append((run_start, i - 1))
                    run_start = None
        if run_start is not None:
            runs.append((run_start, n - 1))

        for rs, re in runs:
            rlen = re - rs + 1
            pat = "stream" if rlen >= 8 else ("burst" if rlen >= 3 else "other")
            if pat != "other":
                for k in range(rs, re + 1):
                    objs[k]["pattern"] = pat

        for i in range(1, n):
            if objs[i]["pattern"] != "other":
                continue
            dt = objs[i]["t"] - objs[i - 1]["t"]
            dist = math.hypot(objs[i]["x"] - objs[i - 1]["x"], objs[i]["y"] - objs[i - 1]["y"])
            if 110.0 <= dt <= 420.0 and dist >= 2.2 * radius:
                objs[i]["pattern"] = "jump"

    return {
        "cs": cs,
        "od": od,
        "ar": ar,
        "radius": radius,
        "stack_leniency": stack_leniency,
        "objects": objs,
    }


def analyze_replay_data(
    beatmap_data: dict[str, Any],
    frames: list[tuple[float, float, float, int]],
    clock_rate: float = 1.0,
    slider_breaks_reported: int = 0,
) -> dict[str, Any]:
    """Core replay-to-beatmap matching & error classification engine (pure, testable)."""
    objs = beatmap_data["objects"]
    n_obj = len(objs)
    if n_obj == 0 or len(frames) < 5:
        return {"ok": False, "reason": "insufficient_data"}

    od = float(beatmap_data["od"])
    radius = float(beatmap_data["radius"])
    hit_radius = radius  # Exact osu! hit circle radius (54.4 - 4.48 * CS)

    # Standard osu! hit windows in song-time ms
    w300 = 80.0 - 6.0 * od
    w100 = 140.0 - 8.0 * od
    w50 = 200.0 - 10.0 * od

    # Build numpy arrays for fast cursor interpolation
    f_arr = np.array(frames, dtype=np.float64)
    # Sort by time just in case (filter non-monotonic anomalies)
    t_arr = f_arr[:, 0]
    x_arr = f_arr[:, 1]
    y_arr = f_arr[:, 2]
    k_arr = f_arr[:, 3].astype(np.int64)

    # Extract rising-edge click events on K1/M1 (bits 1|4=5) and K2/M2 (bits 2|8=10)
    ch1 = (k_arr & 5) != 0
    ch2 = (k_arr & 10) != 0
    rise1 = ch1 & np.concatenate(([False], ~ch1[:-1]))
    rise2 = ch2 & np.concatenate(([False], ~ch2[:-1]))
    click_mask = rise1 | rise2
    click_indices = np.nonzero(click_mask)[0]

    clicks_t = t_arr[click_indices]
    clicks_x = x_arr[click_indices]
    clicks_y = y_arr[click_indices]
    click_used = np.zeros(len(clicks_t), dtype=bool)

    # For cursor interpolation at arbitrary times, ensure monotonic t_arr
    order = np.argsort(t_arr, kind="mergesort")
    t_mono = t_arr[order]
    x_mono = x_arr[order]
    y_mono = y_arr[order]

    def cursor_at(tq: float) -> tuple[float, float]:
        return float(np.interp(tq, t_mono, x_mono)), float(np.interp(tq, t_mono, y_mono))

    hit_errors_rt: list[float] = []  # real-time ms
    hit_errors_idx: list[int] = []
    pat_errors: dict[str, list[float]] = {"jump": [], "stream": [], "burst": [], "other": []}

    aim_misses = 0
    tap_misses = 0
    aim_ahead = 0
    aim_behind = 0
    undershoot = 0
    overshoot = 0
    overstream = 0
    understream = 0

    miss_indices: list[int] = []
    error_events: list[dict[str, Any]] = []

    n_clicks = len(clicks_t)
    c_ptr = 0

    # PASS 1: Match true hits first (exact osu! radius) so missed notes never steal clicks from upcoming notes!
    for i, obj in enumerate(objs):
        ot = obj["t"]
        ox = obj["x"]
        oy = obj["y"]
        pat = obj["pattern"]

        lo_t = ot - w50
        hi_t = ot + w50
        while c_ptr < n_clicks and clicks_t[c_ptr] < lo_t:
            c_ptr += 1

        matched_c = -1
        j = c_ptr
        while j < n_clicks and clicks_t[j] <= hi_t:
            if not click_used[j]:
                d = math.hypot(clicks_x[j] - ox, clicks_y[j] - oy)
                if d <= hit_radius:
                    matched_c = j
                    break
            j += 1

        if matched_c != -1:
            click_used[matched_c] = True
            err_song = float(clicks_t[matched_c] - ot)
            err_rt = err_song / clock_rate
            hit_errors_rt.append(err_rt)
            hit_errors_idx.append(i)
            pat_errors[pat].append(err_rt)
        else:
            miss_indices.append(i)

    # PASS 2: Diagnose each missed object using ONLY remaining unused clicks
    m_ptr = 0
    for i in miss_indices:
        obj = objs[i]
        ot = obj["t"]
        ox = obj["x"]
        oy = obj["y"]
        pat = obj["pattern"]

        lo_t = ot - w50
        hi_t = ot + w50
        while m_ptr < n_clicks and clicks_t[m_ptr] < lo_t:
            m_ptr += 1

        best_near_miss_c = -1
        best_near_miss_dist = 1e9
        j = m_ptr
        while j < n_clicks and clicks_t[j] <= hi_t:
            if not click_used[j]:
                d = math.hypot(clicks_x[j] - ox, clicks_y[j] - oy)
                if d < best_near_miss_dist:
                    best_near_miss_dist = d
                    best_near_miss_c = j
            j += 1

        cx0, cy0 = cursor_at(ot)
        dist_at_t = math.hypot(cx0 - ox, cy0 - oy)

        # Case A: Aim miss (valid-timing unused click existed near object time, but cursor missed circle)
        if best_near_miss_c != -1 and best_near_miss_dist <= radius * 4.5:
            aim_misses += 1
            click_used[best_near_miss_c] = True
            ct = float(clicks_t[best_near_miss_c])
            cx_c, cy_c = float(clicks_x[best_near_miss_c]), float(clicks_y[best_near_miss_c])

            cx_pre, cy_pre = cursor_at(ct - 35.0)
            cx_post, cy_post = cursor_at(ct + 35.0)
            d_pre = math.hypot(cx_pre - ox, cy_pre - oy)
            d_post = math.hypot(cx_post - ox, cy_post - oy)

            if d_pre <= hit_radius and d_pre < best_near_miss_dist - 6.0:
                subtype = "aim_ahead"
                aim_ahead += 1
            elif d_post <= hit_radius and d_post < best_near_miss_dist - 6.0:
                subtype = "aim_behind"
                aim_behind += 1
            else:
                if i > 0:
                    px, py = objs[i - 1]["x"], objs[i - 1]["y"]
                    vx, vy = ox - px, oy - py
                    vlen = math.hypot(vx, vy)
                    if vlen > 10.0:
                        proj = ((cx_c - px) * vx + (cy_c - py) * vy) / vlen
                        if proj < vlen:
                            subtype = "undershoot"
                            undershoot += 1
                        else:
                            subtype = "overshoot"
                            overshoot += 1
                    else:
                        subtype = "undershoot"
                        undershoot += 1
                else:
                    subtype = "undershoot"
                    undershoot += 1

            error_events.append({
                "time_ms": int(round(ot)),
                "timestamp": format_timestamp(ot),
                "pattern": pat,
                "category": "aim_miss",
                "subtype": subtype,
                "offset_ms": round((ct - ot) / clock_rate, 1),
                "dist_px": round(best_near_miss_dist, 1),
            })
        else:
            # Case B: Tap / Reading miss (cursor was on/near circle or no valid-window unused click)
            tap_misses += 1
            near_err = None
            k = max(0, m_ptr - 4)
            best_dt = 1e9
            while k < n_clicks and clicks_t[k] <= ot + 260.0:
                if not click_used[k] and clicks_t[k] >= ot - 260.0:
                    dt_k = float(clicks_t[k] - ot)
                    if abs(dt_k) < abs(best_dt):
                        best_dt = dt_k
                k += 1

            if abs(best_dt) <= 260.0 and dist_at_t <= radius * 1.4:
                near_err = best_dt / clock_rate
                if best_dt < -w50:
                    subtype = "overstream"
                    overstream += 1
                elif best_dt > w50:
                    subtype = "understream"
                    understream += 1
                else:
                    subtype = "tap_timing"
            else:
                subtype = "notelock_or_read" if dist_at_t <= radius * 1.5 else "aim_and_tap"

            error_events.append({
                "time_ms": int(round(ot)),
                "timestamp": format_timestamp(ot),
                "pattern": pat,
                "category": "tap_miss",
                "subtype": subtype,
                "offset_ms": round(near_err, 1) if near_err is not None else None,
                "dist_px": round(dist_at_t, 1),
            })

    # Compute UR & offset metrics
    if len(hit_errors_rt) < 10:
        return {"ok": False, "reason": "too_few_hits"}

    err_np = np.array(hit_errors_rt, dtype=np.float64)
    # Trim extreme 1% outlier artifacts when computing UR
    lo_q, hi_q = np.percentile(err_np, [0.5, 99.5])
    trimmed = err_np[(err_np >= lo_q) & (err_np <= hi_q)]
    if len(trimmed) < 10:
        trimmed = err_np

    std_ms = float(np.std(trimmed))
    ur = round(10.0 * std_ms, 2)
    mean_off = round(float(np.mean(trimmed)), 2)
    med_off = round(float(np.median(trimmed)), 2)

    def pat_ur(key: str) -> float | None:
        arr = pat_errors[key]
        if len(arr) < 12:
            return None
        a = np.array(arr, dtype=np.float64)
        q1, q2 = np.percentile(a, [1, 99])
        t = a[(a >= q1) & (a <= q2)]
        return round(10.0 * float(np.std(t if len(t) >= 8 else a)), 2)

    # Nerve index: first 70% vs last 20% of beatmap objects
    cut_early = int(n_obj * 0.70)
    cut_late = int(n_obj * 0.80)
    early_errs = [e for e, idx in zip(hit_errors_rt, hit_errors_idx) if idx < cut_early]
    late_errs = [e for e, idx in zip(hit_errors_rt, hit_errors_idx) if idx >= cut_late]
    early_ur = round(10.0 * float(np.std(early_errs)), 2) if len(early_errs) >= 15 else None
    late_ur = round(10.0 * float(np.std(late_errs)), 2) if len(late_errs) >= 12 else None
    nerve_ratio = round(late_ur / early_ur, 3) if (early_ur and late_ur and early_ur > 5.0) else None

    early_misses = sum(1 for idx in miss_indices if idx < cut_early)
    late_misses = sum(1 for idx in miss_indices if idx >= cut_late)
    early_miss_rate = round(100.0 * early_misses / max(1, cut_early), 3)
    late_miss_rate = round(100.0 * late_misses / max(1, n_obj - cut_late), 3)

    # Hit-error histogram: 24 bins across [-60, +60] ms (5 ms each)
    bins = np.linspace(-60.0, 60.0, 25)
    hist_counts, _ = np.histogram(np.clip(err_np, -60.0, 60.0), bins=bins)
    histogram = [
        {"from": int(bins[k]), "to": int(bins[k + 1]), "count": int(hist_counts[k])}
        for k in range(len(hist_counts))
    ]

    return {
        "ok": True,
        "frames_count": len(frames),
        "matched_hits": len(hit_errors_rt),
        "ur": ur,
        "ur_jumps": pat_ur("jump"),
        "ur_streams": pat_ur("stream"),
        "ur_bursts": pat_ur("burst"),
        "mean_offset_ms": mean_off,
        "median_offset_ms": med_off,
        "std_offset_ms": round(std_ms, 2),
        "aim_misses": aim_misses,
        "tap_misses": tap_misses,
        "aim_ahead_misses": aim_ahead,
        "aim_behind_misses": aim_behind,
        "undershoot_misses": undershoot,
        "overshoot_misses": overshoot,
        "overstream_misses": overstream,
        "understream_misses": understream,
        "slider_breaks": int(slider_breaks_reported),
        "early_ur": early_ur,
        "late_ur": late_ur,
        "nerve_ur_ratio": nerve_ratio,
        "early_miss_rate": early_miss_rate,
        "late_miss_rate": late_miss_rate,
        "histogram": histogram,
        "error_events": error_events[:80],
    }


def _worker_analyze(task: tuple[str, str, str, str, str, int, str]) -> tuple[str, dict[str, Any] | None]:
    score_id, bm_hash, replay_hash, mods, mods_raw, sb_reported, files_dir_str = task
    if not bm_hash or not replay_hash or len(bm_hash) < 2 or len(replay_hash) < 2:
        return score_id, None

    files_dir = Path(files_dir_str)
    osu_path = files_dir / bm_hash[0] / bm_hash[:2] / bm_hash
    osr_path = files_dir / replay_hash[0] / replay_hash[:2] / replay_hash
    if not osu_path.exists() or not osr_path.exists():
        return score_id, None

    try:
        is_hr, is_ez, clock_rate = extract_mod_flags(mods, mods_raw)
        _, frames = parse_osr_frames(osr_path.read_bytes())
        bm_data = parse_osu_hitobjects(osu_path, is_hr=is_hr, is_ez=is_ez)
        res = analyze_replay_data(bm_data, frames, clock_rate=clock_rate, slider_breaks_reported=sb_reported)
        return score_id, res if res.get("ok") else None
    except Exception:
        return score_id, None


def analyze_pending_replays(
    conn: sqlite3.Connection,
    limit: int | None = None,
    workers: int | None = None,
) -> dict[str, int]:
    """Analyze all unanalyzed scores that have a replay_hash and store results in SQLite."""
    sql = """
        SELECT s.score_id, COALESCE(NULLIF(b.hash, ''), s.bm_hash) AS bm_hash,
               s.replay_hash, s.mods, s.mods_raw, s.slider_breaks
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE ra.score_id IS NULL
          AND s.replay_hash IS NOT NULL
          AND s.replay_hash != ''
        ORDER BY s.date_utc DESC
    """
    if limit is not None:
        sql += f" LIMIT {int(limit)}"

    rows = conn.execute(sql).fetchall()
    files_dir_str = str(get_osu_files_dir())
    tasks = [
        (r["score_id"], r["bm_hash"] or "", r["replay_hash"], r["mods"] or "NM", r["mods_raw"] or "", int(r["slider_breaks"] or 0), files_dir_str)
        for r in rows
    ]
    if not tasks:
        return {"pending": 0, "analyzed": 0, "failed": 0}

    n_workers = workers or max(1, min(cpu_count(), 12))
    if n_workers == 1 or len(tasks) < 16:
        results = [_worker_analyze(t) for t in tasks]
    else:
        with Pool(n_workers) as pool:
            results = pool.map(_worker_analyze, tasks, chunksize=32)

    now_iso = datetime.now(timezone.utc).isoformat()
    insert_rows = []
    failed = 0
    for score_id, res in results:
        if not res:
            failed += 1
            continue
        insert_rows.append((
            score_id, now_iso,
            res["frames_count"], res["matched_hits"],
            res["ur"], res["ur_jumps"], res["ur_streams"], res["ur_bursts"],
            res["mean_offset_ms"], res["median_offset_ms"], res["std_offset_ms"],
            res["aim_misses"], res["tap_misses"],
            res["aim_ahead_misses"], res["aim_behind_misses"],
            res["undershoot_misses"], res["overshoot_misses"],
            res["overstream_misses"], res["understream_misses"],
            res["slider_breaks"],
            res["early_ur"], res["late_ur"], res["nerve_ur_ratio"],
            res["early_miss_rate"], res["late_miss_rate"],
            json.dumps(res["histogram"]),
            json.dumps(res["error_events"]),
        ))

    if insert_rows:
        with conn:
            conn.executemany(
                """
                INSERT OR REPLACE INTO replay_analysis (
                    score_id, analyzed_at, frames_count, matched_hits,
                    ur, ur_jumps, ur_streams, ur_bursts,
                    mean_offset_ms, median_offset_ms, std_offset_ms,
                    aim_misses, tap_misses, aim_ahead_misses, aim_behind_misses,
                    undershoot_misses, overshoot_misses, overstream_misses, understream_misses,
                    slider_breaks, early_ur, late_ur, nerve_ur_ratio,
                    early_miss_rate, late_miss_rate, histogram_json, error_events_json
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                insert_rows,
            )

    return {"pending": len(tasks), "analyzed": len(insert_rows), "failed": failed}
