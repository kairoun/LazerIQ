from __future__ import annotations

import json
import shutil
import subprocess
from pathlib import Path
from unittest.mock import patch

from fastapi.testclient import TestClient
import pytest

from backend import coach_engine
from backend.api import app
from backend.config import CLIENT_REALM_PATH, DB_PATH, REALM_BRIDGE_BIN
from backend.db import get_conn

def _has_populated_db() -> bool:
    if not DB_PATH.exists():
        return False
    try:
        conn = get_conn()
        try:
            row = conn.execute("SELECT COUNT(*) FROM scores").fetchone()
            return bool(row and row[0] > 0)
        finally:
            conn.close()
    except Exception:
        return False


pytestmark = pytest.mark.skipif(not _has_populated_db(), reason="Requires local populated osu_coach.db")


def test_weekly_report_and_debrief():
    conn = get_conn()
    try:
        wk = coach_engine.build_weekly_report(conn, days=7)
        assert "metrics" in wk
        assert 1 <= len(wk["priorities"]) <= 3
        for p in wk["priorities"]:
            assert p["title"] and p["text"]
            assert p["goal"] in coach_engine.WORKOUT_GOALS

        deb = coach_engine.build_session_debrief(conn)
        assert deb is not None
        assert deb["verdict"]
        assert deb["best_play"] is not None
        assert isinstance(deb["top_moments"], list)
        assert len(deb["recent_sessions"]) >= 1
    finally:
        conn.close()


def test_workout_generator_all_goals():
    conn = get_conn()
    try:
        for goal in coach_engine.WORKOUT_GOALS:
            w = coach_engine.generate_workout(conn, goal=goal, duration_min=45, seed=42)
            assert w["goal"] == goal
            assert len(w["phases"]) == 3
            assert w["total_maps"] >= 6
            # Every map in the workout must be unique
            assert len(w["md5s"]) == len(set(w["md5s"]))
            for ph in w["phases"]:
                assert len(ph["maps"]) >= 2, f"Empty phase {ph['id']} for goal {goal}"
                for m in ph["maps"]:
                    assert "ar" in m and "cs" in m and "od" in m and "hp" in m
    finally:
        conn.close()


def test_stage3_http_endpoints():
    client = TestClient(app)

    r_health = client.get("/api/health")
    assert r_health.status_code == 200
    assert r_health.json()["stage"] == 3

    r_goals = client.get("/api/coach/goals")
    assert r_goals.status_code == 200
    assert len(r_goals.json()["goals"]) == len(coach_engine.WORKOUT_GOALS)

    r_wk = client.get("/api/coach/weekly?days=7")
    assert r_wk.status_code == 200
    assert len(r_wk.json()["priorities"]) >= 1

    r_deb = client.get("/api/coach/debrief")
    assert r_deb.status_code == 200
    assert "verdict" in r_deb.json()

    r_wo = client.get("/api/coach/workout?goal=auto&duration_min=45&seed=123")
    assert r_wo.status_code == 200
    wo = r_wo.json()
    assert wo["total_maps"] >= 6

    # Safety check: export must refuse when osu!lazer is running
    with patch.object(coach_engine, "is_osu_lazer_running", return_value=True):
        r_exp = client.post("/api/coach/export-collection", json={"md5s": wo["md5s"], "collection_name": "*coach/today"})
        assert r_exp.status_code == 200
        body = r_exp.json()
        assert body["ok"] is False
        assert body["osu_running"] is True


def test_realm_upsert_collection_on_temp_copy(tmp_path: Path):
    """Verify RealmBridge upsert-collection creates & updates *coach/today preserving SchemaVersion 52."""
    if not CLIENT_REALM_PATH.exists() or not REALM_BRIDGE_BIN.exists():
        return

    tmp_realm = tmp_path / "client.realm"
    shutil.copy2(CLIENT_REALM_PATH, tmp_realm)

    conn = get_conn()
    try:
        w = coach_engine.generate_workout(conn, goal="streams_push", duration_min=30, seed=7)
        md5s_1 = w["md5s"][:6]
        md5s_2 = w["md5s"][2:7]
    finally:
        conn.close()

    with patch.object(coach_engine, "is_osu_lazer_running", return_value=False):
        res1 = coach_engine.export_collection_to_realm(md5s_1, collection_name="*coach/today", realm_path=tmp_realm)
        assert res1["ok"] is True, res1
        assert "SchemaVersion=" in res1["message"]
        sv1 = res1["message"].split("SchemaVersion=", 1)[1].split(")", 1)[0]
        assert sv1.isdigit() and int(sv1) >= 51
        assert res1["maps_count"] == len(md5s_1)
        assert (tmp_path / "client.realm.coach_bak").exists()

        # Upsert again with different maps -> should cleanly update the same collection preserving exact SchemaVersion
        res2 = coach_engine.export_collection_to_realm(md5s_2, collection_name="*coach/today", realm_path=tmp_realm)
        assert res2["ok"] is True, res2
        assert f"SchemaVersion={sv1}" in res2["message"]

    # Confirm via export-snapshot on the temp copy that *coach/today has exact md5s_2
    snap_dir = tmp_path / "snap"
    proc = subprocess.run(
        [str(REALM_BRIDGE_BIN), "export-snapshot", str(tmp_realm), str(snap_dir)],
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert proc.returncode == 0, proc.stderr
    cols = json.loads((snap_dir / "collections.json").read_text(encoding="utf-8"))
    found = [c for c in cols if c["name"] == "*coach/today"]
    assert len(found) == 1
    assert set(found[0]["md5s"]) == set(md5s_2)


def test_workout_persistence_and_played_tracking(tmp_path: Path):
    """Playing a map from today's workout must mark it played instead of reshuffling the list."""
    from datetime import datetime, timedelta, timezone
    from backend.db import init_db

    # Use an isolated copy of the DB so we never pollute the live DB
    live_conn = get_conn()
    try:
        w_src = coach_engine.generate_workout(live_conn, goal="auto", duration_min=45, seed=99)
    finally:
        live_conn.close()

    from backend.config import DB_PATH

    test_db = tmp_path / "wo_test.db"
    shutil.copy2(DB_PATH, test_db)
    conn = get_conn(test_db)
    try:
        init_db(conn)
        with conn:
            conn.execute("DELETE FROM active_workouts")
        w1 = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=False)
        md5_first = w1["md5s"][0]
        assert w1["completed_maps"] == 0

        # First simulate a messy pass that FAILS the map's challenge -> attempted, NOT completed!
        ts_fail = (datetime.now(timezone.utc) + timedelta(seconds=3)).isoformat()
        with conn:
            conn.execute(
                """
                INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source)
                VALUES (?, ?, ?, ?, ?, ?, 'local')
                """,
                ("test-wo-score-0", ts_fail, md5_first, 91.5, "B", 11),
            )

        w_try = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=False)
        assert w_try["md5s"] == w1["md5s"]
        assert w_try["completed_maps"] == 0
        assert w_try["played_maps"] == 1
        tried_map = [m for ph in w_try["phases"] for m in ph["maps"] if m["md5"] == md5_first][0]
        assert tried_map["status"] == "attempted"
        assert tried_map["challenge_passed"] is False
        assert tried_map["gap_text"]

        # Now simulate a clean pass meeting the challenge -> completed!
        future_ts = (datetime.now(timezone.utc) + timedelta(seconds=6)).isoformat()
        with conn:
            conn.execute(
                """
                INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source)
                VALUES (?, ?, ?, ?, ?, ?, 'local')
                """,
                ("test-wo-score-1", future_ts, md5_first, 99.4, "S", 0),
            )

        # Reloading the workout MUST keep the exact same md5 list and mark the first map completed!
        w2 = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=False)
        assert w2["md5s"] == w1["md5s"]
        assert w2["completed_maps"] == 1
        played_map = [m for ph in w2["phases"] for m in ph["maps"] if m["md5"] == md5_first][0]
        assert played_map["played"] is True
        assert played_map["challenge_passed"] is True
        assert played_map["status"] == "completed"
        assert played_map["play_result"]["acc"] == 99.4

        # Explicit refresh=True generates a new workout
        w3 = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=True)
        assert w3["total_maps"] >= 6
        assert w3["md5s"] != w1["md5s"]

        # Adaptive feedback test: simulate a previous workout where 0/4 played maps met their target -> step <= -1
        past_ts = (datetime.now(timezone.utc) - timedelta(hours=3)).isoformat()
        past_wo = coach_engine.generate_workout(conn, goal="streams_push", duration_min=45, seed=55)
        past_wo = coach_engine._annotate_workout_progress(conn, past_wo, past_ts)
        with conn:
            conn.execute(
                "INSERT OR REPLACE INTO active_workouts (workout_key, created_at, workout_json) VALUES (?, ?, ?)",
                ("past-fail-wo", past_ts, json.dumps(past_wo, ensure_ascii=False)),
            )
            for idx_m, m_md5 in enumerate(past_wo["md5s"][:4]):
                conn.execute(
                    "INSERT INTO scores (score_id, date_utc, md5, acc, grade, nmiss, source) VALUES (?, ?, ?, ?, ?, ?, 'local')",
                    (f"past-fail-sc-{idx_m}", (datetime.now(timezone.utc) - timedelta(hours=2)).isoformat(), m_md5, 89.0, "C", 25),
                )
        adapt = coach_engine._compute_workout_adaptation(conn, datetime.now(timezone.utc).isoformat(), challenge_mode="auto")
        assert adapt["step"] <= -1
        assert adapt["prev_played"] >= 4
        assert adapt["prev_completed"] == 0
    finally:
        conn.close()


def test_workout_feedback_and_pool_expansion(tmp_path: Path):
    """Like/dislike feedback must update preferences & remove disliked maps; expand must append without losing existing maps."""
    import pytest
    from backend.config import DB_PATH
    from backend.db import init_db

    if not DB_PATH.exists():
        pytest.skip("Local populated DB not present in CI")

    test_db = tmp_path / "wo_fb_expand.db"
    shutil.copy2(DB_PATH, test_db)
    conn = get_conn(test_db)
    try:
        init_db(conn)
        with conn:
            conn.execute("DELETE FROM active_workouts")
            conn.execute("DELETE FROM workout_feedback")

        w0 = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=False)
        initial_md5s = list(w0["md5s"])
        assert len(initial_md5s) >= 6

        # 1. Like first map -> stays in workout with vote == 1; clicking like again toggles off to 0
        m0 = w0["phases"][0]["maps"][0]
        res_like = coach_engine.record_workout_feedback(
            conn, md5=m0["md5"], goal="streams_push", duration_min=45, vote=1, collection=m0["collection"]
        )
        assert res_like["ok"] is True
        assert res_like["vote"] == 1
        assert m0["md5"] in res_like["workout"]["md5s"]
        liked_map = [m for ph in res_like["workout"]["phases"] for m in ph["maps"] if m["md5"] == m0["md5"]][0]
        assert liked_map["vote"] == 1

        res_unlike = coach_engine.record_workout_feedback(
            conn, md5=m0["md5"], goal="streams_push", duration_min=45, vote=1, collection=m0["collection"]
        )
        assert res_unlike["vote"] == 0

        # 2. Dislike second map -> immediately removed from active workout & excluded from refresh!
        m1 = w0["phases"][1]["maps"][0]
        res_dis = coach_engine.record_workout_feedback(
            conn, md5=m1["md5"], goal="streams_push", duration_min=45, vote=-1, collection=m1["collection"]
        )
        assert res_dis["ok"] is True
        assert res_dis["vote"] == -1
        assert m1["md5"] not in res_dis["workout"]["md5s"]

        # 3. Expand pool for core phase -> preserves ALL existing maps and appends fresh ones (never the disliked one!)
        before_expand = list(res_dis["workout"]["md5s"])
        before_core = [m["md5"] for m in res_dis["workout"]["phases"][1]["maps"]]
        res_exp = coach_engine.expand_workout_pool(
            conn, goal="streams_push", duration_min=45, phase_id="core", count=2
        )
        assert res_exp["ok"] is True
        assert res_exp["added"] >= 1
        after_expand = list(res_exp["workout"]["md5s"])
        after_core = [m["md5"] for m in res_exp["workout"]["phases"][1]["maps"]]
        for existing_md5 in before_expand:
            assert existing_md5 in after_expand
        assert after_core[: len(before_core)] == before_core
        assert len(after_core) == len(before_core) + res_exp["added"]
        assert m1["md5"] not in after_expand

        # 4. Regenerating workout with refresh=True must never re-suggest the disliked map
        w_new = coach_engine.get_or_create_workout(conn, goal="streams_push", duration_min=45, refresh=True)
        assert m1["md5"] not in w_new["md5s"]
    finally:
        conn.close()
