from __future__ import annotations

import sqlite3
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pytest
from fastapi.testclient import TestClient

from backend import coach_engine, farm_engine, pp_mods, settings
from backend.api import app
from backend.db import init_db


@pytest.fixture(autouse=True)
def _isolate_settings(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """Ensure tests never depend on the developer's personal data/settings.json filters."""
    monkeypatch.setattr(settings, "SETTINGS_PATH", tmp_path / "isolated_settings.json")
    monkeypatch.setattr(settings, "_CACHE", None)
    yield
    settings.invalidate_cache()


def _make_synthetic_db(tmp_path: Path) -> sqlite3.Connection:
    db_path = tmp_path / "test_farm.db"
    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row
    init_db(conn)

    now = datetime.now(timezone.utc)
    # Seed Ranked (status=1), Approved (status=2), Loved (status=4), Graveyard (status=-2) maps
    beatmaps = [
        # Ranked NM/HR/DT candidates across 4.2 - 7.4 SR
        ("m_rank_1", "h1", 1001, 101, 1, "ArtistA", "Ranked Flow One", "Extra", "Mapper1", 5.8, 185.0, 9.2, 4.0, 8.5, 5.0, 140000.0, 620, "bg1"),
        ("m_rank_2", "h2", 1002, 102, 1, "ArtistB", "Ranked Jump Two", "Insane", "Mapper2", 6.1, 190.0, 9.3, 4.0, 8.7, 5.0, 130000.0, 580, "bg2"),
        ("m_rank_3", "h3", 1003, 103, 1, "ArtistC", "Ranked Push Three", "Expert", "Mapper3", 6.9, 195.0, 9.5, 4.0, 9.0, 5.5, 145000.0, 710, "bg3"),
        ("m_rank_4", "h4", 1004, 104, 2, "ArtistD", "Approved Choke Four", "Another", "Mapper4", 6.4, 188.0, 9.3, 4.0, 8.8, 5.0, 135000.0, 650, "bg4"),
        ("m_rank_5", "h5", 1005, 105, 1, "ArtistE", "DT Base Five", "Insane", "Mapper5", 4.5, 130.0, 8.4, 4.0, 8.0, 5.0, 175000.0, 510, "bg5"),
        ("m_rank_6", "h6", 1006, 106, 1, "ArtistF", "DT Base Six", "Hyper", "Mapper6", 4.8, 135.0, 8.6, 4.0, 8.2, 5.0, 165000.0, 540, "bg6"),
        ("m_rank_7", "h7", 1007, 107, 1, "ArtistG", "DT Push Seven", "Extra", "Mapper7", 5.1, 140.0, 8.8, 4.0, 8.4, 5.0, 155000.0, 560, "bg7"),
        ("m_rank_8", "h8", 1008, 108, 1, "ArtistH", "HR Base Eight", "Expert", "Mapper8", 5.6, 185.0, 8.8, 3.8, 8.2, 5.0, 140000.0, 600, "bg8"),
        ("m_rank_9", "h9", 1009, 109, 1, "ArtistI", "Ranked Farm Nine", "Extra", "Mapper9", 6.3, 186.0, 9.3, 4.0, 8.8, 5.0, 132000.0, 610, "bg9"),
        ("m_rank_10", "h10", 1010, 110, 1, "ArtistJ", "Ranked Farm Ten", "Extra", "Mapper10", 6.6, 192.0, 9.4, 4.0, 8.9, 5.0, 138000.0, 640, "bg10"),
        # Unranked / Loved maps that MUST NEVER appear in Farm PP!
        ("m_loved_1", "h11", 1011, 111, 4, "ArtistK", "Loved Trap Map", "Extra", "Mapper11", 6.3, 188.0, 9.3, 4.0, 8.8, 5.0, 130000.0, 600, "bg11"),
        ("m_grave_1", "h12", 1012, 112, -2, "ArtistL", "Graveyard Trap Map", "Extra", "Mapper12", 6.3, 188.0, 9.3, 4.0, 8.8, 5.0, 130000.0, 600, "bg12"),
    ]
    conn.executemany(
        """
        INSERT INTO beatmaps
        (md5, hash, online_id, set_online_id, status, artist, title, diff_name, creator,
         star_rating, bpm, ar, cs, od, hp, length_ms, total_objects, bg_hash)
        VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
        """,
        beatmaps,
    )

    cols = [
        "*streams/flow aim",
        "*jumps/wide & geometric",
        "*streams/bursts",
        "*tech/aim control",
        "*streams/spaced streams",
    ]
    for c in cols:
        conn.execute("INSERT INTO collections (name, is_coach_tag, map_count) VALUES (?, 1, 10)", (c,))
    for b in beatmaps:
        for c in cols[:3]:
            conn.execute("INSERT INTO beatmap_collections (md5, collection_name) VALUES (?, ?)", (b[0], c))

    # Recent scores establishing sweet spot ~6.0 SR, 188 BPM, 98.5% acc, plus one choke on m_rank_4
    for i in range(8):
        dt = (now - timedelta(days=1, hours=i)).isoformat()
        conn.execute(
            """
            INSERT INTO scores
            (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade,
             mods, n300, n100, n50, nmiss, online_top_rank)
            VALUES (?, 'local', ?, ?, ?, 600, 900000, ?, 4, 'S', 'NM', 590, 8, 0, 0, ?)
            """,
            (f"sc_top_{i}", "m_rank_1", dt, 98.6, 290.0 + i * 12.0, i + 1),
        )

    # Choke score (2 misses, high acc) on Approved map m_rank_4
    conn.execute(
        """
        INSERT INTO scores
        (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade,
         mods, n300, n100, n50, nmiss, online_top_rank)
        VALUES ('sc_choke_4', 'local', 'm_rank_4', ?, 98.2, 420, 810000, 250.0, 3, 'A', 'NM', 630, 12, 0, 2, NULL)
        """,
        ((now - timedelta(hours=3)).isoformat(),),
    )
    conn.commit()
    return conn


def test_normalize_mods_and_exclusivity():
    assert pp_mods.normalize_mods(None) == ("NM", [])
    assert pp_mods.normalize_mods("NM") == ("NM", [])
    assert pp_mods.normalize_mods("dt,hd") == ("HDDT", ["HD", "DT"])
    assert pp_mods.normalize_mods("NC") == ("DT", ["DT"])
    # HR and EZ mutually exclusive: last one wins
    assert pp_mods.normalize_mods(["HR", "EZ"]) == ("EZ", ["EZ"])
    assert pp_mods.normalize_mods(["EZ", "HR", "HD"]) == ("HDHR", ["HD", "HR"])
    assert pp_mods.score_matches_mods("HDDT", "DT") is True
    assert pp_mods.score_matches_mods("NC", "DT") is True
    assert pp_mods.score_matches_mods("NM", "DT") is False
    assert pp_mods.score_matches_mods("CL", "NM") is True


def test_effective_stats_and_pp_gain():
    dt_stats = pp_mods.effective_map_stats(9.0, 4.0, 8.0, 5.0, 160.0, 150000.0, ["DT"])
    assert dt_stats["bpm"] == 240.0
    assert dt_stats["length_ms"] == 100000.0
    assert dt_stats["ar"] > 10.2
    assert dt_stats["cs"] == 4.0

    hr_stats = pp_mods.effective_map_stats(9.0, 4.0, 8.0, 5.0, 180.0, 120000.0, ["HR"])
    assert hr_stats["ar"] == 10.0
    assert hr_stats["cs"] == 5.2
    assert hr_stats["od"] == 10.0

    ez_stats = pp_mods.effective_map_stats(9.0, 4.0, 8.0, 5.0, 180.0, 120000.0, ["EZ"])
    assert ez_stats["ar"] == 4.5
    assert ez_stats["cs"] == 2.0

    # Profile PP weighting check
    top_100 = [500.0 - i * 0.5 for i in range(100)]
    gain_big = pp_mods.compute_profile_pp_gain(top_100, 550.0)
    gain_below_floor = pp_mods.compute_profile_pp_gain(top_100, 400.0)
    assert gain_big > 20.0
    assert gain_below_floor == 0.0


def test_coach_workout_with_mods_and_separate_keys(tmp_path: Path):
    conn = _make_synthetic_db(tmp_path)
    try:
        w_nm = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30, mods="NM")
        w_dt = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30, mods="DT")
        assert w_nm["mods"] == "NM"
        assert w_dt["mods"] == "DT"
        dt_maps = [m for ph in w_dt["phases"] for m in ph["maps"]]
        assert len(dt_maps) > 0
        for m in dt_maps:
            assert m["mods"] == "DT"
            assert "base_stats" in m
            # Effective DT BPM should be 1.5x base BPM
            assert m["bpm"] > m["base_stats"]["bpm"]

        # Verify NM and DT playlists are stored under distinct keys
        keys = [r[0] for r in conn.execute("SELECT workout_key FROM active_workouts").fetchall()]
        assert any(k.endswith(":DT") for k in keys)
        assert any(not k.endswith(":DT") for k in keys)
    finally:
        conn.close()


def test_farm_engine_only_ranked_and_sections(tmp_path: Path):
    conn = _make_synthetic_db(tmp_path)
    try:
        farm_nm = farm_engine.get_or_create_farm(conn, mods="NM")
        all_maps = [m for s in farm_nm["sections"] for m in s["maps"]]
        assert len(all_maps) > 0
        md5s = {m["md5"] for m in all_maps}
        # Loved and Graveyard trap maps must NEVER be recommended for PP farm
        assert "m_loved_1" not in md5s
        assert "m_grave_1" not in md5s

        # Choke map m_rank_4 should appear in chokes section
        chokes_sec = next(s for s in farm_nm["sections"] if s["id"] == "chokes")
        assert any(m["md5"] == "m_rank_4" for m in chokes_sec["maps"])

        # Dislike removes a map immediately
        target_md5 = all_maps[0]["md5"]
        fb_res = farm_engine.record_farm_feedback(conn, md5=target_md5, vote=-1, mods="NM")
        assert fb_res["ok"] is True
        assert fb_res["removed"] is True
        after_md5s = {m["md5"] for s in fb_res["farm"]["sections"] for m in s["maps"]}
        assert target_md5 not in after_md5s

        # DT farm uses modded stats
        farm_dt = farm_engine.get_or_create_farm(conn, mods="DT")
        assert farm_dt["mods"] == "DT"
        dt_maps = [m for s in farm_dt["sections"] for m in s["maps"]]
        for m in dt_maps:
            assert m["mods"] == "DT"
            assert m["expected_pp"] > 0
    finally:
        conn.close()


def test_onboarding_and_farm_api_endpoints(tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    # Isolate settings file so live user settings are untouched
    tmp_settings = tmp_path / "settings.json"
    monkeypatch.setattr(settings, "SETTINGS_PATH", tmp_settings)
    monkeypatch.setattr(settings, "_CACHE", None)

    client = TestClient(app)

    r_st = client.get("/api/onboarding/status")
    assert r_st.status_code == 200
    assert r_st.json()["completed"] is False

    r_comp = client.post("/api/onboarding/complete")
    assert r_comp.status_code == 200
    assert r_comp.json()["onboarding"]["completed"] is True

    r_st2 = client.get("/api/onboarding/status")
    assert r_st2.json()["completed"] is True

    r_rst = client.post("/api/onboarding/reset")
    assert r_rst.status_code == 200
    assert r_rst.json()["onboarding"]["completed"] is False

    r_mascot = client.get("/api/mascot/assets")
    assert r_mascot.status_code == 200
    assert r_mascot.json()["name"] in {"Iris", "Айрис"}
    assert set(r_mascot.json()["assets"].keys()) == {"welcome", "guide", "excited", "focus"}

    r_farm = client.get("/api/farm/recommendations?mods=NM")
    assert r_farm.status_code == 200
    body = r_farm.json()
    assert body["mods"] == "NM"
    assert len(body["sections"]) == 3


def test_sync_preserves_local_skillsets_and_auto_tags_without_realm_collections(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
):
    from backend import sync as sync_mod

    db_path = tmp_path / "no_col_user.db"
    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row
    init_db(conn)

    # Simulate a user who refuses to create `*` collections in osu!lazer (only Favorites + exported *coach/today)
    fake_snap = {
        "beatmaps": [
            {
                "md5": f"nc_m_{i}",
                "hash": "",
                "bgHash": "",
                "audioHash": "",
                "onlineId": 5000 + i,
                "setOnlineId": 500 + i,
                "status": 1,
                "artist": "Artist",
                "title": f"NoCol Map {i}",
                "diffName": "Extra",
                "creator": "Mapper",
                "starRating": 4.8 + (i % 6) * 0.45,
                "bpm": 180.0 + (i % 4) * 10.0,
                "ar": 9.2,
                "cs": 4.0,
                "od": 8.5,
                "hp": 5.0,
                "sliderMult": 1.4,
                "lengthMs": 135000.0,
                "totalObjects": 550,
                "userTags": [],
            }
            for i in range(18)
        ],
        "collections": [
            {"name": "Favorites", "md5s": ["nc_m_0", "nc_m_1"]},
            {"name": "*coach/today", "md5s": ["nc_m_2"]},
        ],
        "scores": [],
    }
    monkeypatch.setattr(sync_mod, "export_realm_snapshot", lambda **kwargs: fake_snap)

    try:
        # 1st sync: auto-tags all 18 maps locally in SQLite without touching client.realm
        res1 = sync_mod.sync_from_realm(conn, fetch_online=False)
        assert res1["beatmaps"] == 18
        assert res1["auto_tagged"] == 18
        star_cnt_1 = conn.execute(
            "SELECT COUNT(*) FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'"
        ).fetchone()[0]
        assert star_cnt_1 >= 18

        # 2nd sync (user clicks "Обновить" or Live auto-sync runs): local `*` tags MUST survive!
        res2 = sync_mod.sync_from_realm(conn, fetch_online=False)
        assert res2["auto_tagged"] == 0
        star_cnt_2 = conn.execute(
            "SELECT COUNT(*) FROM beatmap_collections WHERE collection_name LIKE '*%' AND LOWER(collection_name) NOT LIKE '*coach/%'"
        ).fetchone()[0]
        assert star_cnt_2 == star_cnt_1

        # Coach produces a populated workout with zero Realm skillset collections
        w = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30)
        assert w["total_maps"] > 0
    finally:
        conn.close()


def test_coach_works_with_zero_collections_and_ignores_empty_cache(tmp_path: Path):
    import json

    conn = _make_synthetic_db(tmp_path)
    try:
        # Wipe all collections completely and plant a stale empty workout in active_workouts
        with conn:
            conn.execute("DELETE FROM collections")
            conn.execute("DELETE FROM beatmap_collections")
            today = datetime.now().date().isoformat()
            empty_wo = {"goal": "auto", "total_maps": 0, "md5s": [], "phases": [{"id": "warmup", "title": "1", "maps": []}]}
            conn.execute(
                "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
                (f"{today}:auto:30", datetime.now(timezone.utc).isoformat(), json.dumps(empty_wo)),
            )

        w = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30)
        assert w["total_maps"] > 0
    finally:
        conn.close()


def test_modded_score_counts_toward_nm_workout_goal(tmp_path: Path):
    conn = _make_synthetic_db(tmp_path)
    try:
        # Mod matching rules for goal completion vs strict choke matching
        assert pp_mods.score_matches_mods("HD", "NM", allow_harder_for_nm=True) is True
        assert pp_mods.score_matches_mods("HR", "NM", allow_harder_for_nm=True) is True
        assert pp_mods.score_matches_mods("HDDT", "NM", allow_harder_for_nm=True) is True
        assert pp_mods.score_matches_mods("EZ", "NM", allow_harder_for_nm=True) is False
        assert pp_mods.score_matches_mods("HT", "NM", allow_harder_for_nm=True) is False
        assert pp_mods.score_matches_mods("AT", "NM", allow_harder_for_nm=True) is False
        assert pp_mods.score_matches_mods("EZ", "EZ", allow_harder_for_nm=True) is True
        assert pp_mods.score_matches_mods("HD", "NM", allow_harder_for_nm=False) is False

        # Create an NM workout, then complete one of its maps with HDHR
        w = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30, mods="NM")
        first_map = next(m for ph in w["phases"] for m in ph["maps"])
        after_dt = (datetime.now(timezone.utc) + timedelta(seconds=10)).isoformat()
        with conn:
            conn.execute(
                """
                INSERT INTO scores
                (score_id, source, md5, date_utc, acc, max_combo, total_score, pp, rank_int, grade, mods, nmiss)
                VALUES ('sc_mod_clear', 'local', ?, ?, 99.6, 500, 950000, 340.0, 5, 'SH', 'HDHR', 0)
                """,
                (first_map["md5"], after_dt),
            )

        w2 = coach_engine.get_or_create_workout(conn, goal="auto", duration_min=30, mods="NM")
        m_after = next(m for ph in w2["phases"] for m in ph["maps"] if m["md5"] == first_map["md5"])
        assert m_after["challenge_passed"] is True
        assert m_after["status"] == "completed"
        assert m_after["play_result"]["mods"] == "HDHR"
    finally:
        conn.close()


def test_honest_workout_adaptation_counts_quits_and_scans_past_empty_workouts(tmp_path: Path):
    import json

    conn = _make_synthetic_db(tmp_path)
    try:
        base_dt = datetime(2026, 12, 13, 12, 0, 0, tzinfo=timezone.utc)
        # Seed 1 real past workout with 4 maps: 2 passed, 1 attempted-not-passed score, 1 mid-map quit
        past_wo = {
            "goal": "auto",
            "mods": "NM",
            "phases": [{
                "id": "core",
                "maps": [
                    {"md5": "m_rank_1", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                    {"md5": "m_rank_2", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                    {"md5": "m_rank_3", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                    {"md5": "m_rank_4", "challenge": {"target_acc": 97.5, "max_misses": 3}},
                ],
            }],
        }
        with conn:
            conn.execute(
                "INSERT INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
                ("2026-12-13:auto:30", base_dt.isoformat(), json.dumps(past_wo)),
            )
            # Plant 10 empty clicked-through workouts AFTER it (old LIMIT 8 missed the real workout!)
            for i in range(10):
                dt_i = (base_dt + timedelta(hours=20, minutes=i)).isoformat()
                conn.execute(
                    "INSERT INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
                    (f"2026-12-14:empty_{i}:30", dt_i, json.dumps({"goal": "auto", "mods": "NM", "phases": [{"id": "core", "maps": [{"md5": "m_rank_9"}]}]})),
                )
            # 2 completed passes + 1 missed-goal score + 1 quit (45% progress) in live_attempts
            conn.execute(
                "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss) VALUES ('ad_1', 'local', 'm_rank_1', ?, 98.8, 500, 900000, 4, 'S', 'NM', 1)",
                ((base_dt + timedelta(minutes=10)).isoformat(),),
            )
            conn.execute(
                "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss) VALUES ('ad_2', 'local', 'm_rank_2', ?, 99.0, 500, 900000, 4, 'S', 'HD', 0)",
                ((base_dt + timedelta(minutes=15)).isoformat(),),
            )
            conn.execute(
                "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss) VALUES ('ad_3', 'local', 'm_rank_3', ?, 95.2, 300, 700000, 3, 'A', 'NM', 8)",
                ((base_dt + timedelta(minutes=20)).isoformat(),),
            )
            conn.execute(
                "INSERT INTO live_attempts (started_at, ended_at, md5, title, mods, outcome, progress_pct, live_acc, misses) VALUES (?, ?, 'm_rank_4', 'Map4', 'NM', 'quit', 45.0, 94.0, 9)",
                ((base_dt + timedelta(minutes=25)).isoformat(), (base_dt + timedelta(minutes=26)).isoformat()),
            )

        adapt = coach_engine._compute_workout_adaptation(conn, (base_dt + timedelta(days=2)).isoformat())
        assert adapt["prev_played"] == 4
        assert adapt["prev_completed"] == 2
        assert adapt["prev_rate"] == 50
        assert "2/4" in adapt["label"]
    finally:
        conn.close()


def test_farm_skillset_selector_and_session_gameplay_duration(tmp_path: Path):
    from backend import sync as sync_mod

    conn = _make_synthetic_db(tmp_path)
    try:
        # Add a distinct *tech/aim control tag ONLY on m_rank_8, m_rank_9, m_rank_10
        with conn:
            for md5 in ("m_rank_8", "m_rank_9", "m_rank_10"):
                conn.execute("INSERT OR IGNORE INTO beatmap_collections (md5, collection_name) VALUES (?, '*tech/aim control')", (md5,))

        farm_tech = farm_engine.get_or_create_farm(conn, mods="NM", skillset="*tech/aim control", refresh=True)
        assert farm_tech["skillset"] == "*tech/aim control"
        assert farm_tech["skillset_label"] == "tech/aim control"
        assert any(s["id"] == "*tech/aim control" for s in farm_tech["available_skillsets"])
        picked_md5s = {m["md5"] for sec in farm_tech["sections"] for m in sec["maps"]}
        assert picked_md5s
        assert picked_md5s.issubset({"m_rank_8", "m_rank_9", "m_rank_10"})

        # Verify rebuild_sessions counts gameplay duration, NOT AFK gaps between maps
        t0 = datetime(2026, 12, 10, 18, 0, 0, tzinfo=timezone.utc)
        with conn:
            conn.execute("DELETE FROM scores")
            conn.execute("DELETE FROM live_attempts")
            # Two 140s maps separated by a 20-minute AFK pause (still < 35m gap -> 1 session)
            conn.execute(
                "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss) VALUES ('gp_1', 'local', 'm_rank_1', ?, 98.5, 500, 900000, 4, 'S', 'NM', 0)",
                (t0.isoformat(),),
            )
            conn.execute(
                "INSERT INTO scores (score_id, source, md5, date_utc, acc, max_combo, total_score, rank_int, grade, mods, nmiss) VALUES ('gp_2', 'local', 'm_rank_1', ?, 98.7, 500, 900000, 4, 'S', 'DT', 0)",
                ((t0 + timedelta(minutes=20)).isoformat(),),
            )
        sync_mod.rebuild_sessions(conn, gap_minutes=35)
        sess = conn.execute("SELECT duration_min, plays_count FROM sessions LIMIT 1").fetchone()
        assert sess["plays_count"] == 2
        # 140s (NM) + 140s/1.5 (DT) = 233.3s = ~3.9 min (NOT 20.0 min wall-clock!)
        assert 3.5 <= float(sess["duration_min"]) <= 4.3
    finally:
        conn.close()
