from __future__ import annotations

import json
import math
import sqlite3
from pathlib import Path
from typing import Any

from .osu_geometry import apply_osu_stacking, compute_slider_curve
from .replay_analyzer import extract_mod_flags, parse_osr_frames
from .settings import get_osu_files_dir


def _parse_mods_metadata(mods_str: str, mods_raw: str) -> dict[str, Any]:
    """Extract mod acronyms + custom osu!lazer settings (DA ar/cs/od, MR reflection, HD, FL, DT speed)."""
    acronyms: list[str] = []
    mods_list: list[dict[str, Any]] = []
    da_ar: float | None = None
    da_cs: float | None = None
    da_od: float | None = None
    mirror_x = False
    mirror_y = False

    if mods_raw:
        try:
            arr = json.loads(mods_raw)
            if isinstance(arr, list):
                for item in arr:
                    if not isinstance(item, dict):
                        continue
                    acr = str(item.get("acronym") or "").upper().strip()
                    if not acr or acr == "NM":
                        continue
                    st = item.get("settings") or {}
                    entry: dict[str, Any] = {"acronym": acr}
                    if "speed_change" in st:
                        try:
                            entry["speed_change"] = round(float(st["speed_change"]), 2)
                        except (TypeError, ValueError):
                            pass
                    if acr == "DA":
                        if "approach_rate" in st:
                            try:
                                da_ar = float(st["approach_rate"])
                            except (TypeError, ValueError):
                                pass
                        if "circle_size" in st:
                            try:
                                da_cs = float(st["circle_size"])
                            except (TypeError, ValueError):
                                pass
                        if "overall_difficulty" in st:
                            try:
                                da_od = float(st["overall_difficulty"])
                            except (TypeError, ValueError):
                                pass
                    if acr == "MR":
                        refl = int(st.get("reflection") or 0)
                        # osu!lazer Mirror: 0 = Horizontal (flip X), 1 = Vertical (flip Y), 2 = Both
                        if refl in (0, 2):
                            mirror_x = True
                        if refl in (1, 2):
                            mirror_y = True
                    acronyms.append(acr)
                    mods_list.append(entry)
        except Exception:
            pass

    if not acronyms:
        m = (mods_str or "").upper().strip()
        if m and m != "NM":
            for i in range(0, len(m), 2):
                tok = m[i : i + 2]
                if tok:
                    acronyms.append(tok)
                    mods_list.append({"acronym": tok})
            if "MR" in acronyms:
                mirror_x = True

    acr_set = set(acronyms)
    return {
        "mods_list": mods_list,
        "has_hd": "HD" in acr_set,
        "has_fl": "FL" in acr_set,
        "mirror_x": mirror_x,
        "mirror_y": mirror_y,
        "da_ar": da_ar,
        "da_cs": da_cs,
        "da_od": da_od,
    }


def parse_osu_scene(
    osu_path: Path,
    is_hr: bool = False,
    is_ez: bool = False,
    da_ar: float | None = None,
    da_cs: float | None = None,
    da_od: float | None = None,
    mirror_x: bool = False,
    mirror_y: bool = False,
) -> dict[str, Any]:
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
                flip_y = is_hr ^ mirror_y
                if flip_y:
                    y = 384.0 - y
                if mirror_x:
                    x = 512.0 - x

                is_slider = (ot & 2) != 0
                is_spinner = (ot & 8) != 0
                new_combo = (ot & 4) != 0
                color_skip = (ot >> 4) & 7

                obj: dict[str, Any] = {
                    "t": t,
                    "end_t": t,
                    "x": x,
                    "y": y,
                    "end_x": x,
                    "end_y": y,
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
                                if flip_y:
                                    cy_v = 384.0 - cy_v
                                if mirror_x:
                                    cx_v = 512.0 - cx_v
                                ctrl.append((cx_v, cy_v))
                        slides = max(1, int(p[6]))
                        pix_len = max(1.0, float(p[7]))
                        obj["slides"] = slides
                        obj["pixel_len"] = pix_len
                        curve = compute_slider_curve(ctype, ctrl, pix_len)
                        obj["curve"] = curve
                        if slides % 2 == 1 and curve:
                            obj["end_x"] = float(curve[-1][0])
                            obj["end_y"] = float(curve[-1][1])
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

    # Apply osu!lazer Difficulty Adjust (DA) explicit overrides
    if da_cs is not None:
        cs = max(0.0, min(11.0, da_cs))
    if da_od is not None:
        od = max(0.0, min(11.0, da_od))
    if da_ar is not None:
        ar = max(0.0, min(11.0, da_ar))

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

    # Apply exact osu!lazer stacking (including negative stack heights on slider tails & shifting slider curves)
    apply_osu_stacking(raw_objects, cs=cs, ar=ar, stack_leniency=stack_leniency, is_hr=is_hr)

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
    mod_meta = _parse_mods_metadata(row["mods"] or "NM", row["mods_raw"] or "")
    bm_scene = parse_osu_scene(
        osu_path,
        is_hr=is_hr,
        is_ez=is_ez,
        da_ar=mod_meta["da_ar"],
        da_cs=mod_meta["da_cs"],
        da_od=mod_meta["da_od"],
        mirror_x=mod_meta["mirror_x"],
        mirror_y=mod_meta["mirror_y"],
    )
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
            "mods_raw": row["mods_raw"] or "",
            "mods_list": mod_meta["mods_list"],
            "has_hd": mod_meta["has_hd"],
            "has_fl": mod_meta["has_fl"],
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
