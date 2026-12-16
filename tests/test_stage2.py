from __future__ import annotations

from datetime import datetime, timedelta, timezone
from pathlib import Path

from fastapi.testclient import TestClient

from backend import api, db
from backend.live_monitor import LiveMonitor
from backend.tosu_manager import TosuManager


def _frame(
    state_num: int,
    time_live: float,
    acc: float = 98.5,
    ur: float = 92.0,
    misses: int = 0,
    hp: float = 180.0,
    md5: str = "abc123",
    title: str = "Luna Lace",
    hits300: int = 200,
    score: int = 50000,
    player_name: str = "kairoun",
    profile_name: str = "kairoun",
    mods_name: str = "",
    failed: bool = False,
):
    return {
        "state": {"number": state_num, "name": "play" if state_num == 2 else "menu"},
        "profile": {"name": profile_name},
        "beatmap": {
            "checksum": md5,
            "title": title,
            "artist": "Asterisk",
            "version": "moonl1ght",
            "time": {"live": time_live, "firstObject": 0, "lastObject": 100000},
            "stats": {"stars": {"live": 5.84, "total": 5.84}, "bpm": {"common": 175}},
        },
        "play": {
            "failed": failed,
            "playerName": player_name,
            "score": score,
            "accuracy": acc,
            "combo": {"current": 150, "max": 220},
            "hits": {"300": hits300, "100": 4 if hits300 else 0, "50": 0, "0": misses},
            "unstableRate": ur,
            "pp": {"current": 180.0, "fc": 320.0},
            "healthBar": {"normal": hp},
            "mods": {"name": mods_name, "array": [{"acronym": mods_name}] if mods_name else []},
        },
    }


def test_live_monitor_attempt_state_machine_and_alerts(tmp_path: Path):
    test_db = tmp_path / "live_test.db"
    conn = db.get_conn(test_db)
    db.init_db(conn)
    conn.close()

    mgr = TosuManager()
    mon = LiveMonitor(mgr, db_path=test_db)
    t0 = datetime(2026, 12, 12, 18, 0, 0, tzinfo=timezone.utc)

    # Start playing: preview time bleed-through (76% with 0 hits) resetting to 0% must NOT log a retry!
    mon.process_tosu_frame(_frame(5, 76000, hits300=0, score=0), now=t0)
    mon.process_tosu_frame(_frame(2, 76000, hits300=0, score=0), now=t0 + timedelta(seconds=1))
    no_retry = mon.process_tosu_frame(_frame(2, 500, hits300=0, score=0), now=t0 + timedelta(seconds=2))
    assert no_retry is None

    # Real gameplay progresses to 35% with hits
    mon.process_tosu_frame(_frame(2, 35000, acc=97.2, ur=96.0, misses=2, hits300=120), now=t0 + timedelta(seconds=35))

    # Real retry: resets to start (time<=4s, hits=0, score=0)
    fin_retry = mon.process_tosu_frame(_frame(2, 500, hits300=0, score=0), now=t0 + timedelta(seconds=38))
    assert fin_retry is not None
    assert fin_retry["outcome"] == "retry"
    assert fin_retry["progress_pct"] == 35.0

    # Trigger 3 more real retries -> mindblock alert
    for k in range(3):
        base = t0 + timedelta(minutes=1 + k)
        mon.process_tosu_frame(_frame(2, 28000, acc=96.5, ur=105.0, misses=3, hits300=90), now=base)
        fin = mon.process_tosu_frame(_frame(2, 400, hits300=0, score=0), now=base + timedelta(seconds=3))
        assert fin is not None and fin["outcome"] == "retry"

    alerts = mon.evaluate_alerts(now=t0 + timedelta(minutes=5))
    assert any(a["type"] == "mindblock" for a in alerts)

    # Complete a pass (playing -> results)
    mon.process_tosu_frame(_frame(2, 99000, acc=99.1, ur=84.0, misses=0, hits300=400), now=t0 + timedelta(minutes=6))
    fin_pass = mon.process_tosu_frame(_frame(7, 100000, acc=99.1, ur=84.0, misses=0, hits300=400), now=t0 + timedelta(minutes=6, seconds=2))
    assert fin_pass is not None
    assert fin_pass["outcome"] == "pass"

    # Quit mid-map
    mon.process_tosu_frame(_frame(2, 1000, hits300=0, score=0), now=t0 + timedelta(minutes=7))
    mon.process_tosu_frame(_frame(2, 22000, hp=150.0, hits300=80), now=t0 + timedelta(minutes=7, seconds=20))
    fin_quit = mon.process_tosu_frame(_frame(5, 0, hits300=0, score=0), now=t0 + timedelta(minutes=7, seconds=22))
    assert fin_quit is not None
    assert fin_quit["outcome"] == "quit"

    # Fail mid-map (HP drops to 0 / failed=True)
    mon.process_tosu_frame(_frame(2, 1000, hits300=0, score=0), now=t0 + timedelta(minutes=8))
    mon.process_tosu_frame(_frame(2, 42000, hp=0.0, misses=8, hits300=120, failed=True), now=t0 + timedelta(minutes=8, seconds=40))
    fin_fail = mon.process_tosu_frame(_frame(5, 0, hits300=0, score=0), now=t0 + timedelta(minutes=8, seconds=42))
    assert fin_fail is not None
    assert fin_fail["outcome"] == "fail"

    # Multiplayer pass: osu!lazer transitions playing -> multiplayer (11/12) at 98-100% without state 7
    mon.process_tosu_frame(_frame(2, 1000, hits300=0, score=0), now=t0 + timedelta(minutes=8, seconds=50))
    mon.process_tosu_frame(_frame(2, 99500, acc=98.6, ur=95.0, misses=4, hits300=380), now=t0 + timedelta(minutes=9, seconds=30))
    fin_mp_pass = mon.process_tosu_frame(_frame(11, 0, hits300=0, score=0), now=t0 + timedelta(minutes=9, seconds=32))
    assert fin_mp_pass is not None
    assert fin_mp_pass["outcome"] == "pass"

    # Verify DB persistence (4 retries + 1 pass + 1 quit + 1 fail + 1 multiplayer pass = 8)
    conn = db.get_conn(test_db)
    cnt = conn.execute("SELECT COUNT(*) FROM live_attempts").fetchone()[0]
    conn.close()
    assert cnt == 8

    # Sitting idle in menus for 15 minutes must NOT inflate gameplay session duration
    dur_after_play = mon.get_session_elapsed_min(now=t0 + timedelta(minutes=10))
    dur_after_idle = mon.get_session_elapsed_min(now=t0 + timedelta(minutes=25))
    assert dur_after_play > 0.0
    assert dur_after_idle == dur_after_play
    assert dur_after_play < 6.0  # pure gameplay seconds, not 24 minutes of wall-clock open time


def test_replay_watching_and_scrubbing_ignored(tmp_path: Path):
    test_db = tmp_path / "replay_filter.db"
    conn = db.get_conn(test_db)
    db.init_db(conn)
    conn.close()

    mgr = TosuManager()
    mon = LiveMonitor(mgr, db_path=test_db)
    t0 = datetime(2026, 12, 12, 20, 0, 0, tzinfo=timezone.utc)

    # Case 1: Scrubbing timeline inside a replay (80% -> 20% -> 84% -> 83% -> quit) must log ZERO attempts!
    mon.process_tosu_frame(_frame(5, 0, hits300=0, score=0), now=t0)
    mon.process_tosu_frame(_frame(2, 80000, hits300=400, score=300000), now=t0 + timedelta(seconds=2))
    assert mon.game_state == "replay"
    assert mon.process_tosu_frame(_frame(2, 20000, hits300=120, score=90000), now=t0 + timedelta(seconds=5)) is None
    assert mon.process_tosu_frame(_frame(2, 84000, hits300=420, score=320000), now=t0 + timedelta(seconds=8)) is None
    assert mon.process_tosu_frame(_frame(2, 82000, hits300=410, score=310000), now=t0 + timedelta(seconds=10)) is None
    assert mon.process_tosu_frame(_frame(5, 0, hits300=0, score=0), now=t0 + timedelta(seconds=12)) is None

    # Case 2: Watching another player's replay from 0% -> 100%
    mon.process_tosu_frame(_frame(2, 1000, hits300=10, player_name="mrekk", profile_name="kairoun"), now=t0 + timedelta(minutes=1))
    assert mon.game_state == "replay"
    assert mon.process_tosu_frame(_frame(7, 100000, hits300=500, player_name="mrekk", profile_name="kairoun"), now=t0 + timedelta(minutes=3)) is None

    # Case 3: Auto / Relax mod play
    mon.process_tosu_frame(_frame(2, 5000, hits300=30, mods_name="AT"), now=t0 + timedelta(minutes=4))
    assert mon.game_state == "replay"
    assert mon.process_tosu_frame(_frame(5, 0, hits300=0, score=0), now=t0 + timedelta(minutes=5)) is None

    conn = db.get_conn(test_db)
    cnt = conn.execute("SELECT COUNT(*) FROM live_attempts").fetchone()[0]
    conn.close()
    assert cnt == 0


def test_stage2_api_and_websocket():
    client = TestClient(api.app)
    r = client.get("/api/live/status")
    assert r.status_code == 200
    snap = r.json()
    assert "tosu" in snap
    assert "session" in snap
    assert "alerts" in snap

    r2 = client.get("/api/tosu/status")
    assert r2.status_code == 200
    assert "installed" in r2.json()
    assert "autostart" in r2.json()

    with client.websocket_connect("/ws/live") as ws:
        msg = ws.receive_json()
        assert "tosu" in msg
        assert "game_state" in msg
