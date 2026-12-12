from __future__ import annotations

import json
import math
import sqlite3
from pathlib import Path
from typing import Any

from .replay_analyzer import extract_mod_flags, parse_osr_frames
from .settings import get_osu_files_dir


def _de_casteljau(pts: list[tuple[float, float]], t: float) -> tuple[float, float]:
    cur = list(pts)
    while len(cur) > 1:
        cur = [
            (cur[i][0] + (cur[i + 1][0] - cur[i][0]) * t, cur[i][1] + (cur[i + 1][1] - cur[i][1]) * t)
            for i in range(len(cur) - 1)
        ]
    return cur[0]


def _sample_bezier(ctrl: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """Split on red anchors (consecutive duplicate points) and sample smooth polyline."""
    if len(ctrl) <= 2:
        return list(ctrl)
    segments: list[list[tuple[float, float]]] = []
    cur: list[tuple[float, float]] = [ctrl[0]]
    for pt in ctrl[1:]:
        if abs(pt[0] - cur[-1][0]) < 1e-4 and abs(pt[1] - cur[-1][1]) < 1e-4:
            if len(cur) >= 2:
                segments.append(cur)
            cur = [pt]
        else:
            cur.append(pt)
    if len(cur) >= 2:
        segments.append(cur)
    if not segments:
        return [ctrl[0], ctrl[-1]]

    out: list[tuple[float, float]] = []
    for seg in segments:
        if len(seg) == 2:
            if not out:
                out.append(seg[0])
            out.append(seg[1])
            continue
        approx_len = sum(math.hypot(seg[i + 1][0] - seg[i][0], seg[i + 1][1] - seg[i][1]) for i in range(len(seg) - 1))
        steps = max(8, min(48, int(approx_len / 10.0)))
        for k in range(steps + 1):
            if k == 0 and out:
                continue
            out.append(_de_casteljau(seg, k / steps))
    return out


def _sample_perfect(ctrl: list[tuple[float, float]]) -> list[tuple[float, float]]:
    """3-point circumcircle arc (falls back to Bezier if collinear)."""
    if len(ctrl) != 3:
        return _sample_bezier(ctrl)
    (x1, y1), (x2, y2), (x3, y3) = ctrl
    d = 2.0 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2))
    if abs(d) < 1e-3:
        return _sample_bezier(ctrl)

    sq1 = x1 * x1 + y1 * y1
    sq2 = x2 * x2 + y2 * y2
    sq3 = x3 * x3 + y3 * y3
    cx = (sq1 * (y2 - y3) + sq2 * (y3 - y1) + sq3 * (y1 - y2)) / d
    cy = (sq1 * (x3 - x2) + sq2 * (x1 - x3) + sq3 * (x2 - x1)) / d
    r = math.hypot(x1 - cx, y1 - cy)
    if r < 1.0 or r > 20000.0:
        return _sample_bezier(ctrl)

    a1 = math.atan2(y1 - cy, x1 - cx)
    a2 = math.atan2(y2 - cy, x2 - cx)
    a3 = math.atan2(y3 - cy, x3 - cx)

    def norm_pos(ang: float) -> float:
        while ang < 0.0:
            ang += 2.0 * math.pi
        while ang >= 2.0 * math.pi:
            ang -= 2.0 * math.pi
        return ang

    # Determine direction (CW vs CCW) passing through a2
    ccw_12 = norm_pos(a2 - a1)
    ccw_13 = norm_pos(a3 - a1)
    if ccw_12 < ccw_13:
        sweep = ccw_13
    else:
        sweep = -(2.0 * math.pi - ccw_13)

    arc_len = abs(sweep) * r
    steps = max(10, min(56, int(arc_len / 9.0)))
    return [
        (cx + r * math.cos(a1 + sweep * (k / steps)), cy + r * math.sin(a1 + sweep * (k / steps)))
        for k in range(steps + 1)
    ]


def _sample_catmull(ctrl: list[tuple[float, float]]) -> list[tuple[float, float]]:
    if len(ctrl) <= 2:
        return list(ctrl)
    out: list[tuple[float, float]] = []
    n = len(ctrl)
    for i in range(n - 1):
        p0 = ctrl[max(0, i - 1)]
        p1 = ctrl[i]
        p2 = ctrl[i + 1]
        p3 = ctrl[min(n - 1, i + 2)]
        steps = 10
        for k in range(steps + 1):
            if k == 0 and out:
                continue
            t = k / steps
            t2 = t * t
            t3 = t2 * t
            x = 0.5 * (
                (2 * p1[0])
                + (-p0[0] + p2[0]) * t
                + (2 * p0[0] - 5 * p1[0] + 4 * p2[0] - p3[0]) * t2
                + (-p0[0] + 3 * p1[0] - 3 * p2[0] + p3[0]) * t3
            )
            y = 0.5 * (
                (2 * p1[1])
                + (-p0[1] + p2[1]) * t
                + (2 * p0[1] - 5 * p1[1] + 4 * p2[1] - p3[1]) * t2
                + (-p0[1] + 3 * p1[1] - 3 * p2[1] + p3[1]) * t3
            )
            out.append((x, y))
    return out


def _truncate_polyline(pts: list[tuple[float, float]], target_len: float) -> list[list[float]]:
    """Truncate polyline to exact osu! pixel_length and round coordinates for compact JSON."""
    if not pts:
        return []
    if len(pts) == 1 or target_len <= 0:
        return [[round(pts[0][0], 1), round(pts[0][1], 1)]]

    out: list[list[float]] = [[round(pts[0][0], 1), round(pts[0][1], 1)]]
    acc = 0.0
    for i in range(1, len(pts)):
        x0, y0 = pts[i - 1]
        x1, y1 = pts[i]
        seg = math.hypot(x1 - x0, y1 - y0)
        if seg < 1e-5:
            continue
        if acc + seg >= target_len:
            rem = target_len - acc
            frac = max(0.0, min(1.0, rem / seg))
            ex = x0 + (x1 - x0) * frac
            ey = y0 + (y1 - y0) * frac
            out.append([round(ex, 1), round(ey, 1)])
            return out
        acc += seg
        out.append([round(x1, 1), round(y1, 1)])
    return out


def compute_slider_curve(curve_type: str, ctrl: list[tuple[float, float]], pixel_length: float) -> list[list[float]]:
    if curve_type == "L":
        raw = ctrl
    elif curve_type == "P":
        raw = _sample_perfect(ctrl)
    elif curve_type == "C":
        raw = _sample_catmull(ctrl)
    else:
        raw = _sample_bezier(ctrl)
    return _truncate_polyline(raw, pixel_length)


def parse_osu_scene(osu_path: Path, is_hr: bool = False, is_ez: bool = False) -> dict[str, Any]:
    """Parse full beatmap geometry (circles, sliders with exact curves, timing, combo numbers, colors)."""
    cs = 4.0
    od = 8.0
    ar = 9.0
    slider_mult = 1.4
    stack_leniency = 0.7
    combo_colors: list[list[int]] = []
    timing_uninherited: list[tuple[float, float]] = []  # (time_ms, beat_len_ms)
    timing_sv: list[tuple[float, float]] = []           # (time_ms, sv_multiplier)
    raw_objects: list[dict[str, Any]] = []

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
            elif section == "[Colours]":
                if s.lower().startswith("combo") and ":" in s:
                    vals = [int(x.strip()) for x in s.split(":", 1)[1].split(",")[:3] if x.strip().isdigit()]
                    if len(vals) == 3:
                        combo_colors.append(vals)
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
                    hs = int(p[4])
                except ValueError:
                    continue
                if is_hr:
                    y = 384.0 - y

                is_slider = (ot & 2) != 0
                is_spinner = (ot & 8) != 0
                new_combo = (ot & 4) != 0
                color_skip = (ot >> 4) & 7

                obj: dict[str, Any] = {
                    "t": t,
                    "end_t": t,
                    "x": x,
                    "y": y,
                    "kind": "spinner" if is_spinner else ("slider" if is_slider else "circle"),
                    "new_combo": new_combo,
                    "color_skip": color_skip,
                    "hs": hs,
                    "slides": 1,
                    "curve": None,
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
                        obj["slides"] = slides
                        obj["pixel_len"] = pix_len
                        obj["curve"] = compute_slider_curve(ctype, ctrl, pix_len)
                    except Exception:
                        obj["kind"] = "circle"
                raw_objects.append(obj)

    if is_hr:
        cs = min(10.0, cs * 1.3)
        od = min(10.0, od * 1.4)
        ar = min(10.0, ar * 1.4)
    elif is_ez:
        cs = max(0.0, cs * 0.5)
        od = max(0.0, od * 0.5)
        ar = max(0.0, ar * 0.5)

    radius = max(10.0, 54.4 - 4.48 * cs)
    preempt = 1200.0 + 600.0 * (5.0 - ar) / 5.0 if ar < 5.0 else 1200.0 - 750.0 * (ar - 5.0) / 5.0
    fade_in = 800.0 + 400.0 * (5.0 - ar) / 5.0 if ar < 5.0 else 800.0 - 500.0 * (ar - 5.0) / 5.0

    timing_uninherited.sort(key=lambda x: x[0])
    timing_sv.sort(key=lambda x: x[0])
    raw_objects.sort(key=lambda o: o["t"])

    def beat_len_at(tm: float) -> float:
        bl = timing_uninherited[0][1] if timing_uninherited else 333.33
        for tt, v in timing_uninherited:
            if tt <= tm + 1.0:
                bl = v
            else:
                break
        return bl

    def sv_at(tm: float) -> float:
        sv = 1.0
        for tt, v in timing_sv:
            if tt <= tm + 1.0:
                sv = v
            else:
                break
        return sv

    # Compute exact slider end times
    for o in raw_objects:
        if o["kind"] == "slider":
            bl = beat_len_at(o["t"])
            sv = sv_at(o["t"])
            pix_len = o.get("pixel_len", 100.0)
            dur_one = (pix_len / max(1.0, 100.0 * slider_mult * sv)) * bl
            o["end_t"] = o["t"] + dur_one * o["slides"]

    # Apply circle stacking (same exact formula as replay_analyzer)
    n = len(raw_objects)
    if stack_leniency > 0.0 and n >= 2:
        stack_thr = preempt * stack_leniency
        scale = (1.0 - 0.7 * (cs - 5.0) / 5.0) / 2.0
        off_x = scale * -6.4
        off_y = scale * (6.4 if is_hr else -6.4)
        heights = [0] * n
        for i in range(n - 1, 0, -1):
            if heights[i] != 0 or raw_objects[i]["kind"] == "spinner":
                continue
            cur = i
            oi = raw_objects[i]
            for j in range(i - 1, -1, -1):
                oj = raw_objects[j]
                if oj["kind"] == "spinner":
                    continue
                if oi["t"] - oj["t"] > stack_thr:
                    break
                if oj["kind"] == "circle" and math.hypot(oi["x"] - oj["x"], oi["y"] - oj["y"]) < 3.0:
                    heights[j] = heights[cur] + 1
                    oi = oj
                    cur = j
        for i, h in enumerate(heights):
            if h > 0:
                raw_objects[i]["x"] += h * off_x
                raw_objects[i]["y"] += h * off_y

    # Assign combo numbers & color indices + compact output
    combo_num = 0
    combo_col = 0
    compact_objs: list[dict[str, Any]] = []
    for idx, o in enumerate(raw_objects):
        if idx == 0 or o["new_combo"] or o["kind"] == "spinner":
            combo_num = 1
            if idx > 0 and o["kind"] != "spinner":
                combo_col += 1 + o["color_skip"]
        else:
            combo_num += 1

        entry: dict[str, Any] = {
            "t": round(o["t"], 1),
            "e": round(o["end_t"], 1),
            "x": round(o["x"], 1),
            "y": round(o["y"], 1),
            "k": 1 if o["kind"] == "slider" else (2 if o["kind"] == "spinner" else 0),
            "c": combo_num,
            "col": combo_col,
            "hs": o["hs"],
        }
        if o["kind"] == "slider":
            entry["sl"] = o["slides"]
            entry["pts"] = o["curve"]
        compact_objs.append(entry)

    w300 = 80.0 - 6.0 * od
    w100 = 140.0 - 8.0 * od
    w50 = 200.0 - 10.0 * od
    duration_ms = max((o["e"] for o in compact_objs), default=0.0) + 1500.0

    return {
        "cs": round(cs, 2),
        "ar": round(ar, 2),
        "od": round(od, 2),
        "radius": round(radius, 2),
        "preempt": round(preempt, 1),
        "fade_in": round(fade_in, 1),
        "w300": round(w300, 1),
        "w100": round(w100, 1),
        "w50": round(w50, 1),
        "duration_ms": round(duration_ms, 1),
        "combo_colors": combo_colors,
        "objects": compact_objs,
    }


def build_score_scene(conn: sqlite3.Connection, score_id: str) -> dict[str, Any] | None:
    """Build complete compact replay scene (beatmap objects + sliders + cursor frames + error events)."""
    row = conn.execute(
        """
        SELECT s.score_id, s.md5, s.mods, s.mods_raw, s.acc, s.grade, s.nmiss, s.replay_hash,
               COALESCE(NULLIF(b.hash, ''), s.bm_hash) AS bm_hash,
               b.bg_hash, b.audio_hash, b.title, b.artist, b.diff_name, b.star_rating,
               ra.ur, ra.error_events_json
        FROM scores s
        LEFT JOIN beatmaps b ON b.md5 = s.md5
        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
        WHERE s.score_id = ?
        """,
        (score_id,),
    ).fetchone()
    if not row:
        return None

    files_dir = get_osu_files_dir()
    bh = row["bm_hash"] or ""
    rh = row["replay_hash"] or ""
    if len(bh) < 2 or len(rh) < 2:
        return None
    osu_path = files_dir / bh[0] / bh[:2] / bh
    osr_path = files_dir / rh[0] / rh[:2] / rh
    if not osu_path.exists() or not osr_path.exists():
        return None

    is_hr, is_ez, clock_rate = extract_mod_flags(row["mods"] or "NM", row["mods_raw"] or "")
    bm_scene = parse_osu_scene(osu_path, is_hr=is_hr, is_ez=is_ez)
    _, frames = parse_osr_frames(osr_path.read_bytes())

    # Pack frames into ultra-compact parallel flat arrays for instant JSON transfer & binary search
    ft: list[float] = []
    fx: list[float] = []
    fy: list[float] = []
    fk: list[int] = []
    for t, x, y, k in frames:
        ft.append(round(t, 1))
        fx.append(round(x, 1))
        fy.append(round(y, 1))
        fk.append(int(k))

    # Compute per-object judgements (300/100/50/0) & real hit-error offsets for live combo, acc%, combobreak & hit-error bar
    objs = bm_scene["objects"]
    radius = float(bm_scene["radius"])
    w300 = float(bm_scene["w300"])
    w100 = float(bm_scene["w100"])
    w50 = float(bm_scene["w50"])

    clicks: list[tuple[float, float, float]] = []
    prev_k1 = False
    prev_k2 = False
    for t, x, y, k in frames:
        k1 = (k & 5) != 0
        k2 = (k & 10) != 0
        if (k1 and not prev_k1) or (k2 and not prev_k2):
            clicks.append((t, x, y))
        prev_k1, prev_k2 = k1, k2

    c_used = [False] * len(clicks)
    c_ptr = 0
    n_c = len(clicks)
    judgements: list[dict[str, Any]] = []

    for o in objs:
        if o["k"] == 2:  # spinner -> treat as 300 at end
            judgements.append({"t": o["e"], "j": 300, "err": None, "cb": 1})
            continue
        ot, ox, oy = float(o["t"]), float(o["x"]), float(o["y"])
        while c_ptr < n_c and clicks[c_ptr][0] < ot - w50:
            c_ptr += 1
        matched = -1
        j_idx = c_ptr
        while j_idx < n_c and clicks[j_idx][0] <= ot + w50:
            if not c_used[j_idx]:
                if math.hypot(clicks[j_idx][1] - ox, clicks[j_idx][2] - oy) <= radius:
                    matched = j_idx
                    break
            j_idx += 1

        if matched != -1:
            c_used[matched] = True
            err_song = clicks[matched][0] - ot
            abs_err = abs(err_song)
            val = 300 if abs_err <= w300 else (100 if abs_err <= w100 else 50)
            # Sliders award 1 combo on head + 1 per slide repeat/end
            slides = int(o.get("sl") or 1) if o["k"] == 1 else 0
            judgements.append({
                "t": round(clicks[matched][0], 1),
                "j": val,
                "err": round(err_song / clock_rate, 1),
                "cb": 1 + slides,
                "end_t": o["e"] if o["k"] == 1 else None,
            })
        else:
            judgements.append({
                "t": round(ot, 1),
                "j": 0,
                "err": None,
                "cb": 0,
            })

    try:
        errors = json.loads(row["error_events_json"] or "[]")
    except Exception:
        errors = []

    has_audio = bool(row["audio_hash"] and len(row["audio_hash"]) >= 2 and (files_dir / row["audio_hash"][0] / row["audio_hash"][:2] / row["audio_hash"]).exists())
    has_bg = bool(row["bg_hash"] and len(row["bg_hash"]) >= 2)

    return {
        "score": {
            "score_id": row["score_id"],
            "md5": row["md5"],
            "title": row["title"] or "",
            "artist": row["artist"] or "",
            "diff_name": row["diff_name"] or "",
            "mods": row["mods"] or "NM",
            "star_rating": round(float(row["star_rating"] or 0.0), 2),
            "acc": round(float(row["acc"] or 0.0), 2),
            "grade": row["grade"] or "A",
            "nmiss": int(row["nmiss"] or 0),
            "ur": row["ur"],
            "clock_rate": clock_rate,
            "is_hr": is_hr,
            "has_audio": has_audio,
            "has_bg": has_bg,
        },
        "meta": {k: v for k, v in bm_scene.items() if k != "objects"},
        "objects": bm_scene["objects"],
        "frames": {"t": ft, "x": fx, "y": fy, "k": fk},
        "judgements": judgements,
        "errors": errors,
    }
