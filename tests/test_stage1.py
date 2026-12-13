from __future__ import annotations

import json
import sqlite3
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from backend import analytics, api, db, replay_analyzer, sync


def test_synthetic_replay_ur_and_miss_classification():
    """Verify exact UR calculation, offset, aim_miss (undershoot), and tap_miss (overstream)."""
    # 20 objects spaced 300ms and 100px apart (zig-zag jumps inside playfield)
    objs = []
    for i in range(20):
        objs.append({
            "t": 1000.0 + i * 300.0,
            "x": 120.0 + (i % 4) * 100.0,
            "y": 150.0 if (i % 2 == 0) else 260.0,
            "is_slider": False,
            "pattern": "jump",
        })
    bm_data = {"cs": 4.0, "od": 8.0, "ar": 9.0, "radius": 36.48, "stack_leniency": 0.7, "objects": objs}

    frames = []
    # - objects 0..17: alternating +15ms and -15ms clicks directly on target -> std=15ms -> UR=150.0, mean=0.0
    # - object 18: aim miss (cursor undershoots halfway from obj 17 -> obj 18 at exact object time with click)
    # - object 19: tap miss (cursor on target, click is 160ms too early -> overstream!)
    frames.append((0.0, 120.0, 150.0, 0))
    for i in range(18):
        ot = objs[i]["t"]
        ox, oy = objs[i]["x"], objs[i]["y"]
        off = 15.0 if i % 2 == 0 else -15.0
        frames.append((ot + off - 10.0, ox, oy, 0))
        frames.append((ot + off, ox, oy, 5))  # K1+M1 press
        frames.append((ot + off + 20.0, ox, oy, 0))

    # Object 18: aim miss (undershoot halfway along vector from obj 17 -> obj 18)
    o17, o18 = objs[17], objs[18]
    ux = o17["x"] + 0.45 * (o18["x"] - o17["x"])
    uy = o17["y"] + 0.45 * (o18["y"] - o17["y"])
    frames.append((o18["t"] - 40.0, ux, uy, 0))
    frames.append((o18["t"] - 5.0, ux, uy, 0))
    frames.append((o18["t"], ux, uy, 5))
    frames.append((o18["t"] + 40.0, ux, uy, 0))

    # Object 19: tap miss (cursor on target, click 160ms too early -> overstream)
    o19 = objs[19]
    frames.append((o19["t"] - 160.0, o19["x"], o19["y"], 5))
    frames.append((o19["t"] - 140.0, o19["x"], o19["y"], 0))
    frames.append((o19["t"], o19["x"], o19["y"], 0))
    frames.append((o19["t"] + 100.0, o19["x"], o19["y"], 0))

    res = replay_analyzer.analyze_replay_data(bm_data, frames, clock_rate=1.0, slider_breaks_reported=1)
    assert res["ok"] is True
    assert res["matched_hits"] == 18
    assert abs(res["ur"] - 150.0) < 0.5
    assert abs(res["mean_offset_ms"]) < 0.5
    assert res["aim_misses"] == 1
    assert res["undershoot_misses"] == 1
    assert res["tap_misses"] == 1
    assert res["overstream_misses"] == 1
    assert res["slider_breaks"] == 1
    assert len(res["error_events"]) == 2


def test_exact_osu_ur_without_percentile_trimming():
    """UR must use exact osu! population std (10 * std, ddof=0) across all hits without trimming edge 100s."""
    import numpy as np

    # 100 notes: 98 hits at ±5ms, plus 2 real edge 100s at +35ms and -35ms
    offsets = ([5.0, -5.0] * 49) + [35.0, -35.0]
    objs = [
        {"t": 1000.0 + i * 250.0, "x": 200.0, "y": 200.0, "is_slider": False, "pattern": "jump"}
        for i in range(len(offsets))
    ]
    bm_data = {"cs": 4.0, "od": 9.0, "ar": 9.0, "radius": 36.48, "stack_leniency": 0.7, "objects": objs}
    frames = [(0.0, 200.0, 200.0, 0)]
    for o, off in zip(objs, offsets):
        frames.append((o["t"] + off - 10.0, 200.0, 200.0, 0))
        frames.append((o["t"] + off, 200.0, 200.0, 5))
        frames.append((o["t"] + off + 15.0, 200.0, 200.0, 0))

    res = replay_analyzer.analyze_replay_data(bm_data, frames, clock_rate=1.0)
    expected_ur = round(10.0 * float(np.std(np.array(offsets, dtype=np.float64))), 2)
    assert res["ok"] is True
    assert res["ur"] == expected_ur
    assert res["ur_jumps"] == expected_ur


def test_pixel_edge_miss_and_no_stream_click_stealing():
    """Verify exact osu! radius catches 1.005*R edge misses and never cascades by stealing the next stream click."""
    R = 36.48
    objs = [
        {"t": 1000.0 + i * 75.0, "x": 60.0 + (i % 10) * 42.0, "y": 200.0, "is_slider": False, "pattern": "stream"}
        for i in range(15)
    ]
    bm_data = {"cs": 4.0, "od": 8.5, "ar": 9.2, "radius": R, "stack_leniency": 0.7, "objects": objs}

    frames = [(0.0, 60.0, 200.0, 0)]
    for i, o in enumerate(objs):
        ot, ox, oy = o["t"], o["x"], o["y"]
        # Make note #7 a razor-thin 1.005 * R miss perpendicular to the stream
        cy = oy + (R * 1.005 if i == 7 else 0.0)
        key = 5 if i % 2 == 0 else 10
        frames.append((ot - 10.0, ox, cy, 0))
        frames.append((ot, ox, cy, key))
        frames.append((ot + 15.0, ox, cy, 0))

    res = replay_analyzer.analyze_replay_data(bm_data, frames, clock_rate=1.0)
    assert res["ok"] is True
    assert res["matched_hits"] == 14
    assert res["aim_misses"] == 1
    assert res["tap_misses"] == 0
    assert len(res["error_events"]) == 1
    assert res["error_events"][0]["time_ms"] == int(objs[7]["t"])


def test_mod_flags_and_dt_scaling():
    is_hr, is_ez, rate = replay_analyzer.extract_mod_flags("HRDT", "")
    assert is_hr is True
    assert is_ez is False
    assert rate == 1.5

    # Custom lazer speed_change
    raw = json.dumps([{"acronym": "DT", "settings": {"speed_change": 1.25}}])
    _, _, rate2 = replay_analyzer.extract_mod_flags("DT", raw)
    assert abs(rate2 - 1.25) < 1e-6


def test_slider_end_negative_stacking_matches_osu_lazer(tmp_path: Path):
    """A circle placed on a preceding slider's tail must get negative stack height (shifted down-right)."""
    from backend import replay_scene

    osu_file = tmp_path / "slider_stack.osu"
    osu_file.write_text(
        "\n".join([
            "osu file format v14",
            "[General]",
            "StackLeniency: 0.7",
            "[Difficulty]",
            "CircleSize:3.8",
            "OverallDifficulty:9.2",
            "ApproachRate:9.7",
            "SliderMultiplier:2.0",
            "[TimingPoints]",
            "0,300,4,1,0,100,1,0",
            "[HitObjects]",
            # Slider from (100, 100) linearly to (200, 100), pixel_length=100, 1 slide -> end_pos=(200, 100)
            "100,100,1000,2,0,L|200:100,1,100",
            # Circle sitting directly on the slider's tail (200, 100) 200ms later -> must shift DOWN-RIGHT!
            "200,100,1200,1,0",
        ]),
        encoding="utf-8",
    )

    bm = replay_analyzer.parse_osu_hitobjects(osu_file)
    sc = replay_scene.parse_osu_scene(osu_file)

    scale = (1.0 - 0.7 * (3.8 - 5.0) / 5.0) / 2.0
    expected_shift = 6.4 * scale  # +3.7376 px (StackHeight = -1)

    c_analyzer = bm["objects"][1]
    c_scene = sc["objects"][1]
    assert abs(c_analyzer["x"] - (200.0 + expected_shift)) < 0.05
    assert abs(c_analyzer["y"] - (100.0 + expected_shift)) < 0.05
    assert abs(c_scene["x"] - (200.0 + expected_shift)) < 0.15
    assert abs(c_scene["y"] - (100.0 + expected_shift)) < 0.15


def test_session_segmentation_and_analytics_endpoints(tmp_path: Path, monkeypatch):
    test_db = tmp_path / "test_coach.db"
    conn = db.get_conn(test_db)
    db.init_db(conn)

    # Insert sample beatmap, collection, 8 scores across 2 sessions (gap > 35m), and replay_analysis
    with conn:
        conn.execute(
            """
            INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od)
            VALUES ('md5_a', 'hash_a', 12345, 'Asterisk', 'Luna Lace', 'moonl1ght', 5.84, 175.0, 9.4, 4.2, 8.5)
            """
        )
        conn.execute("INSERT INTO collections (name, is_coach_tag, map_count) VALUES ('*streams/flow aim', 1, 1)")
        conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES ('md5_a', '*streams/flow aim')")

        # Session 1 (6 scores over 50 minutes)
        times_s1 = [
            "2026-12-01T18:00:00+00:00",
            "2026-12-01T18:10:00+00:00",
            "2026-12-01T18:20:00+00:00",
            "2026-12-01T18:30:00+00:00",
            "2026-12-01T18:40:00+00:00",
            "2026-12-01T18:50:00+00:00",
        ]
        # Session 2 (2 scores 3 hours later, including 7-digit .NET fractional seconds!)
        times_s2 = [
            "2026-12-01T22:00:00.1234567+00:00",
            "2026-12-01T22:10:00.8009438+00:00",
        ]
        for idx, t in enumerate(times_s1 + times_s2):
            sid = f"sc_{idx}"
            acc = 98.5 - idx * 0.2
            ur = 85.0 + idx * 3.0
            conn.execute(
                """
                INSERT INTO scores (score_id, date_utc, md5, mods, acc, pp, rank_int, grade, max_combo, n300, n100, n50, nmiss, source)
                VALUES (?, ?, 'md5_a', 'NM', ?, 450.0, 4, 'S', 900, 900, 10, 0, 1, 'local')
                """,
                (sid, t, acc),
            )
            conn.execute(
                """
                INSERT INTO replay_analysis (
                    score_id, analyzed_at, frames_count, matched_hits, ur, ur_streams, mean_offset_ms,
                    aim_misses, tap_misses, early_ur, late_ur, nerve_ur_ratio, histogram_json, error_events_json
                ) VALUES (?, ?, 10000, 900, ?, ?, -3.2, 1, 0, 82.0, 90.0, 1.098, '[]', '[]')
                """,
                (sid, t, ur, ur - 4.0),
            )

    n_sessions = sync.rebuild_sessions(conn)
    assert n_sessions == 2
    conn.close()

    # Point FastAPI app at test_db
    monkeypatch.setattr(db, "DB_PATH", test_db)
    monkeypatch.setattr(api, "get_conn", lambda: db.get_conn(test_db))

    client = TestClient(api.app)
    assert client.get("/api/health").status_code == 200

    ov = client.get("/api/overview?range_days=90").json()
    assert ov["totals"]["sessions"] == 2
    assert ov["totals"]["analyzed_replays"] == 8
    assert ov["replay_summary"]["avg_ur"] is not None

    tr = client.get("/api/trends?range_days=90&group_by=week").json()
    assert len(tr["timeline"]) >= 1
    assert len(tr["focus_drift"]) >= 1

    sess_list = client.get("/api/sessions").json()["sessions"]
    assert len(sess_list) == 2

    s_det = client.get(f"/api/sessions/{sess_list[1]['session_id']}").json()
    assert len(s_det["plays"]) == 6
    assert s_det["session"]["fatigue_ur_delta"] > 0

    sc_list = client.get("/api/scores?search=Luna").json()["scores"]
    assert len(sc_list) == 8

    rep = client.get("/api/scores/sc_0/replay").json()
    assert rep["score"]["title"] == "Luna Lace"
    assert rep["analysis"]["ur"] == 85.0

    # Test 7-day range and custom calendar date range + daily trend grouping
    ov7 = client.get("/api/overview?range_days=7").json()
    assert ov7["range_scores"] == 8

    ov_cal = client.get("/api/overview?range_days=0&date_from=2026-12-01&date_to=2026-12-01").json()
    assert ov_cal["range_scores"] == 8
    assert ov_cal["window"]["start"] == "2026-12-01"
    assert ov_cal["window"]["end"] == "2026-12-01"

    ov_empty = client.get("/api/overview?range_days=0&date_from=2026-12-05&date_to=2026-12-10").json()
    assert ov_empty["range_scores"] == 0

    tr_day = client.get("/api/trends?range_days=0&date_from=2026-12-01&date_to=2026-12-01&group_by=day").json()
    assert len(tr_day["timeline"]) == 1
    assert tr_day["timeline"][0]["period"] == "2026-12-01"

    sc_cal = client.get("/api/scores?range_days=0&date_from=2026-12-05&date_to=2026-12-10").json()["scores"]
    assert len(sc_cal) == 0
