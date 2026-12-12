from __future__ import annotations

import math
from typing import Any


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


def apply_osu_stacking(
    objs: list[dict[str, Any]],
    cs: float,
    ar: float,
    stack_leniency: float,
    is_hr: bool = False,
) -> None:
    """Apply exact osu!lazer OsuBeatmapProcessor stacking in-place (including slider-end negative stacking).

    Each dict in `objs` must contain:
      - t, end_t, x, y, end_x, end_y
      - is_slider (bool) and is_spinner (bool)  (or kind in {'circle', 'slider', 'spinner'})
      - optional curve: list[[x, y]] (shifted along with slider start if stacked)
    """
    n = len(objs)
    if stack_leniency <= 0.0 or n < 2:
        return

    preempt = 1200.0 + 600.0 * (5.0 - ar) / 5.0 if ar < 5.0 else 1200.0 - 750.0 * (ar - 5.0) / 5.0
    stack_thr = preempt * stack_leniency
    scale = (1.0 - 0.7 * (cs - 5.0) / 5.0) / 2.0
    stack_off_x = scale * -6.4
    stack_off_y = scale * (6.4 if is_hr else -6.4)
    stack_dist = 3.0

    def _is_spinner(o: dict[str, Any]) -> bool:
        return bool(o.get("is_spinner") or o.get("kind") == "spinner")

    def _is_slider(o: dict[str, Any]) -> bool:
        return bool(o.get("is_slider") or o.get("kind") == "slider")

    heights = [0] * n
    for i in range(n - 1, 0, -1):
        if heights[i] != 0 or _is_spinner(objs[i]):
            continue
        cur = i
        oi = objs[i]
        if not _is_slider(oi):
            # HitCircle: stacks with earlier circles/sliders at same start position,
            # or gets pushed DOWN-RIGHT (negative stack height) when sitting on a preceding slider's tail.
            for j in range(i - 1, -1, -1):
                oj = objs[j]
                if _is_spinner(oj):
                    continue
                if oi["t"] - oj["end_t"] > stack_thr:
                    break
                if _is_slider(oj) and math.hypot(oj["end_x"] - oi["x"], oj["end_y"] - oi["y"]) < stack_dist:
                    offset = heights[cur] - heights[j] + 1
                    for k in range(j + 1, i + 1):
                        ok = objs[k]
                        if math.hypot(oj["end_x"] - ok["x"], oj["end_y"] - ok["y"]) < stack_dist:
                            heights[k] -= offset
                    break
                if math.hypot(oj["x"] - oi["x"], oj["y"] - oi["y"]) < stack_dist:
                    heights[j] = heights[cur] + 1
                    oi = oj
                    cur = j
        else:
            # Slider: stacks earlier objects whose end position matches this slider's start position.
            for j in range(i - 1, -1, -1):
                oj = objs[j]
                if _is_spinner(oj):
                    continue
                if oi["t"] - oj["t"] > stack_thr:
                    break
                if math.hypot(oj["end_x"] - oi["x"], oj["end_y"] - oi["y"]) < stack_dist:
                    heights[j] = heights[cur] + 1
                    oi = oj
                    cur = j

    for i, h in enumerate(heights):
        if h != 0:
            dx = h * stack_off_x
            dy = h * stack_off_y
            objs[i]["x"] += dx
            objs[i]["y"] += dy
            objs[i]["end_x"] += dx
            objs[i]["end_y"] += dy
            curve = objs[i].get("curve")
            if curve:
                objs[i]["curve"] = [[round(pt[0] + dx, 1), round(pt[1] + dy, 1)] for pt in curve]
