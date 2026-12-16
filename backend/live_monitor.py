from __future__ import annotations

import asyncio
import json
import sqlite3
import threading
import time
from collections import deque
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import numpy as np

from . import analytics, i18n
from .db import get_conn, init_db
from .replay_analyzer import analyze_pending_replays
from .settings import (
    get_client_realm_path,
    get_session_gap_minutes,
    get_settings,
    get_tosu_port,
    get_user_id,
)
from .sync import rebuild_sessions, sync_from_realm
from .tosu_manager import TosuManager

# tosu v2 state.number mapping
TOSU_STATE_MAP = {
    0: "menu",
    1: "editing",
    2: "playing",
    3: "exit",
    4: "select_edit",
    5: "song_select",
    7: "results",
    11: "multiplayer",
    12: "multiplayer",
    13: "song_select",
    14: "results",
    15: "replay",
}

NON_MANUAL_MODS = {"AT", "CN", "RX", "AP", "AUTO", "CINEMA", "RELAX", "AUTOPILOT"}


class LiveMonitor:
    """Real-time osu! monitor combining tosu WebSocket v2, attempt tracking, replay filtering, tilt/mindblock detection, and passive realm watching."""

    def __init__(self, tosu_mgr: TosuManager, db_path: Path | str | None = None) -> None:
        self.tosu = tosu_mgr
        self._db_path = db_path
        self._running = False
        self._tasks: list[asyncio.Task[Any]] = []
        self._ws_clients: set[Any] = set()
        self._loop: asyncio.AbstractEventLoop | None = None

        # Connection & gameplay live state
        self.tosu_connected = False
        self.game_state = "offline"  # offline | menu | song_select | playing | replay | results
        self.current_map: dict[str, Any] = {}
        self.current_play: dict[str, Any] = {}
        self.hit_errors: list[float] = []

        # Attempt tracking & replay guard
        self._active_attempt: dict[str, Any] | None = None
        self._watching_replay: bool = False
        self._entered_from_results: bool = False
        self._last_play_time_ms: float = 0.0
        self._last_play_hits: int = 0
        self._session_started_at: datetime | None = None
        self._last_activity_at: datetime | None = None
        self._session_gameplay_sec: float = 0.0
        self._session_attempts: deque[dict[str, Any]] = deque(maxlen=150)

        # Auto-sync tracking (event-driven on pass + realm/lock watcher)
        self._pending_sync_at: float | None = None
        self._sync_retries_left: int = 0
        self._expected_min_scores: int = 0
        self._last_realm_mtime: float = self._get_realm_mtime()
        self._auto_sync_busy = False
        self.last_auto_sync: str | None = None
        self.auto_sync_seq: int = 0
        self.last_synced_score: dict[str, Any] | None = None

        # Historical personal peak window (pure gameplay minutes) — computed dynamically from DB sessions
        self.peak_window: dict[str, Any] = {
            "warmup_end": 15,
            "peak_end": 55,
            "scale_max": 90,
            "source": "fallback",
            "sessions_analyzed": 0,
            "peak_bucket": None,
            "peak_acc": None,
            "peak_misses": None,
            "reason": i18n.t("be.live.waiting_peak"),
        }
        self._bm_cache: dict[str, dict[str, Any]] = {}

    def refresh_peak_window(self) -> dict[str, Any]:
        """Recompute personal warmup / peak / fatigue boundaries from real session history."""
        try:
            conn = self._conn()
            try:
                self.peak_window = analytics.compute_personal_peak_window(conn, range_days=120)
            finally:
                conn.close()
        except Exception:
            pass
        return self.peak_window

    def _enrich_attempt(self, att: dict[str, Any]) -> dict[str, Any]:
        """Attach beatmap stats (AR/CS/OD/HP/BPM/collections) and synced score_id for click-to-inspect."""
        out = dict(att)
        md5 = out.get("md5") or ""
        if md5:
            meta = self._bm_cache.get(md5)
            if meta is None:
                try:
                    conn = self._conn()
                    try:
                        br = conn.execute(
                            "SELECT artist, bpm, ar, cs, od, hp, length_ms, star_rating FROM beatmaps WHERE md5 = ?",
                            (md5,),
                        ).fetchone()
                        cols = [
                            r["collection_name"]
                            for r in conn.execute(
                                "SELECT collection_name FROM beatmap_collections WHERE md5 = ? AND collection_name LIKE '*%'",
                                (md5,),
                            ).fetchall()
                        ]
                        meta = dict(br) if br else {}
                        meta["collections"] = cols
                        self._bm_cache[md5] = meta
                    finally:
                        conn.close()
                except Exception:
                    meta = {}
            if meta:
                if not out.get("artist") and meta.get("artist"):
                    out["artist"] = meta["artist"]
                if not out.get("bpm") and meta.get("bpm"):
                    out["bpm"] = round(float(meta["bpm"]), 0)
                if not out.get("star_rating") and meta.get("star_rating"):
                    out["star_rating"] = round(float(meta["star_rating"]), 2)
                for k in ("ar", "cs", "od", "hp"):
                    if meta.get(k) is not None:
                        out[k] = round(float(meta[k]), 1)
                if meta.get("length_ms"):
                    out["length_ms"] = float(meta["length_ms"])
                out["collections"] = meta.get("collections") or []
            if out.get("outcome") == "pass" and not out.get("score_id"):
                try:
                    conn = self._conn()
                    try:
                        srow = conn.execute(
                            """
                            SELECT score_id FROM scores
                            WHERE source = 'local' AND md5 = ?
                              AND ABS(acc - ?) < 0.25
                            ORDER BY date_utc DESC LIMIT 1
                            """,
                            (md5, float(out.get("live_acc") or 0.0)),
                        ).fetchone()
                        if srow:
                            out["score_id"] = srow["score_id"]
                    finally:
                        conn.close()
                except Exception:
                    pass
        # Compute attempt gameplay duration in seconds (prefer active play_sec over wall-clock span)
        if out.get("play_sec") is not None and float(out["play_sec"]) > 0:
            out["duration_sec"] = max(1, int(round(float(out["play_sec"]))))
        elif out.get("started_at") and out.get("ended_at"):
            try:
                t0 = datetime.fromisoformat(str(out["started_at"]).replace("Z", "+00:00"))
                t1 = datetime.fromisoformat(str(out["ended_at"]).replace("Z", "+00:00"))
                out["duration_sec"] = max(1, int(round((t1 - t0).total_seconds())))
            except Exception:
                pass
        return out

    def _conn(self) -> sqlite3.Connection:
        conn = get_conn(self._db_path)
        init_db(conn)
        return conn

    def _get_realm_mtime(self) -> float:
        mt = 0.0
        rpath = get_client_realm_path()
        for p in (rpath, rpath.with_name(rpath.name + ".lock")):
            try:
                mt = max(mt, p.stat().st_mtime)
            except OSError:
                pass
        return mt

    def _current_local_score_count(self) -> int:
        conn = self._conn()
        try:
            return int(conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0])
        finally:
            conn.close()

    async def start(self) -> None:
        if self._running:
            return
        self._running = True
        self._loop = asyncio.get_running_loop()
        self._load_recent_attempts_from_db()
        self.refresh_peak_window()
        self._tasks = [
            asyncio.create_task(self._tosu_v2_loop(), name="tosu_v2"),
            asyncio.create_task(self._tosu_precise_loop(), name="tosu_precise"),
            asyncio.create_task(self._realm_watcher_loop(), name="realm_watcher"),
            asyncio.create_task(self._broadcast_loop(), name="ws_broadcast"),
        ]

    async def stop(self) -> None:
        self._running = False
        for t in self._tasks:
            t.cancel()
        self._tasks.clear()

    def register_ws(self, ws: Any) -> None:
        self._ws_clients.add(ws)

    def unregister_ws(self, ws: Any) -> None:
        self._ws_clients.discard(ws)

    def notify_install_progress(self, _install_state: dict[str, Any]) -> None:
        if self._loop and self._loop.is_running() and self._ws_clients:
            asyncio.run_coroutine_threadsafe(self.broadcast_now(), self._loop)

    @staticmethod
    def _speed_mult_from_mods(mods_str: str | None) -> float:
        up = str(mods_str or "").upper()
        if "DT" in up or "NC" in up:
            return 1.5
        if "HT" in up or "DC" in up:
            return 0.75
        return 1.0

    @staticmethod
    def _estimate_attempt_play_sec(att: dict[str, Any]) -> float:
        ps = att.get("play_sec")
        if ps is not None and float(ps) > 0.0:
            return max(1.0, min(3600.0, float(ps)))
        if att.get("started_at") and att.get("ended_at"):
            try:
                t0 = datetime.fromisoformat(str(att["started_at"]).replace("Z", "+00:00"))
                t1 = datetime.fromisoformat(str(att["ended_at"]).replace("Z", "+00:00"))
                return max(1.0, min(900.0, (t1 - t0).total_seconds()))
            except Exception:
                pass
        return 0.0

    def _load_recent_attempts_from_db(self) -> None:
        conn = self._conn()
        try:
            cutoff = (datetime.now(timezone.utc) - timedelta(hours=6)).isoformat()
            rows = conn.execute(
                """
                SELECT * FROM live_attempts
                WHERE started_at >= ?
                ORDER BY id DESC LIMIT 80
                """,
                (cutoff,),
            ).fetchall()
            self._session_attempts.clear()
            for r in reversed(rows[:40]):
                self._session_attempts.append(dict(r))
            self._session_gameplay_sec = 0.0
            self._session_started_at = None
            self._last_activity_at = None
            if rows:
                gap_sec = get_session_gap_minutes() * 60.0
                now_utc = datetime.now(timezone.utc)
                latest_dt = datetime.fromisoformat(str(rows[0]["ended_at"] or rows[0]["started_at"]).replace("Z", "+00:00"))
                if (now_utc - latest_dt).total_seconds() < gap_sec:
                    self._last_activity_at = latest_dt
                    prev_dt = latest_dt
                    first_dt = datetime.fromisoformat(str(rows[0]["started_at"]).replace("Z", "+00:00"))
                    play_sum = 0.0
                    for r in rows:
                        r_dict = dict(r)
                        r_end = datetime.fromisoformat(str(r_dict.get("ended_at") or r_dict["started_at"]).replace("Z", "+00:00"))
                        r_start = datetime.fromisoformat(str(r_dict["started_at"]).replace("Z", "+00:00"))
                        if (prev_dt - r_end).total_seconds() > gap_sec:
                            break
                        play_sum += self._estimate_attempt_play_sec(r_dict)
                        first_dt = r_start
                        prev_dt = r_start
                    self._session_started_at = first_dt
                    self._session_gameplay_sec = round(play_sum, 1)
        finally:
            conn.close()

    def clear_attempts(self) -> int:
        conn = self._conn()
        try:
            with conn:
                cur = conn.execute("DELETE FROM live_attempts")
                deleted = cur.rowcount
        finally:
            conn.close()
        self._session_attempts.clear()
        self._session_started_at = None
        self._last_activity_at = None
        self._session_gameplay_sec = 0.0
        return deleted

    def _touch_session(self, now: datetime) -> None:
        if self._last_activity_at is None or (now - self._last_activity_at).total_seconds() > get_session_gap_minutes() * 60:
            self._session_started_at = now
            self._session_gameplay_sec = 0.0
        self._last_activity_at = now

    def _matches_existing_saved_score(self, md5: str, max_combo: int, acc: float, misses: int) -> bool:
        """Check if a finished play from results->play identically matches an already saved score (own replay watch)."""
        if not md5:
            return False
        conn = self._conn()
        try:
            row = conn.execute(
                """
                SELECT 1 FROM scores
                WHERE md5 = ?
                  AND ABS(acc - ?) < 0.05
                  AND max_combo = ?
                  AND nmiss = ?
                LIMIT 1
                """,
                (md5, acc, max_combo, misses),
            ).fetchone()
            return row is not None
        finally:
            conn.close()

    def _persist_attempt(self, att: dict[str, Any]) -> None:
        conn = self._conn()
        try:
            with conn:
                cur = conn.execute(
                    """
                    INSERT INTO live_attempts (
                        started_at, ended_at, md5, title, diff_name, artist, mods, outcome,
                        progress_pct, live_acc, live_ur, misses, max_combo, pp, pp_fc,
                        star_rating, bpm, n300, n100, n50, play_sec
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                    """,
                    (
                        att["started_at"],
                        att["ended_at"],
                        att["md5"],
                        att["title"],
                        att["diff_name"],
                        att.get("artist") or "",
                        att["mods"],
                        att["outcome"],
                        att["progress_pct"],
                        att["live_acc"],
                        att["live_ur"],
                        att["misses"],
                        att["max_combo"],
                        att["pp"],
                        att.get("pp_fc"),
                        att["star_rating"],
                        att.get("bpm") or 0.0,
                        int(att.get("n300") or 0),
                        int(att.get("n100") or 0),
                        int(att.get("n50") or 0),
                        round(float(att.get("play_sec") or 0.0), 1),
                    ),
                )
                att["id"] = cur.lastrowid
        finally:
            conn.close()
        self._session_attempts.append(att)

    def _finalize_attempt(self, outcome: str, now: datetime) -> dict[str, Any] | None:
        att = self._active_attempt
        self._active_attempt = None
        if not att or self._watching_replay:
            return None

        # Require real player engagement (at least 5 hit judgements) so song-select preview transitions never log fake retries
        if not att.get("_engaged"):
            return None

        # If entered directly from results screen and matches an already-saved score, it was watching our own replay!
        if self._entered_from_results and self._matches_existing_saved_score(
            att.get("md5", ""), int(att.get("max_combo") or 0), float(att.get("live_acc") or 0.0), int(att.get("misses") or 0)
        ):
            return None

        att["outcome"] = outcome
        att["ended_at"] = now.isoformat()
        att["progress_pct"] = round(min(100.0, max(0.0, float(att.get("progress_pct") or 0.0))), 1)
        att["live_acc"] = round(float(att.get("live_acc") or 0.0), 2)
        if att.get("live_ur") is not None:
            att["live_ur"] = round(float(att["live_ur"]), 1)
        play_sec = float(att.get("_active_play_sec") or 0.0)
        if play_sec < 1.0:
            max_map = float(att.get("_max_map_sec") or 0.0)
            try:
                t0 = datetime.fromisoformat(str(att["started_at"]).replace("Z", "+00:00"))
                wall = max(1.0, (now - t0).total_seconds())
            except Exception:
                wall = max_map or 1.0
            play_sec = min(wall, max_map) if max_map >= 1.0 else min(wall, 600.0)
        att["play_sec"] = round(max(1.0, play_sec), 1)
        self._touch_session(now)
        self._session_gameplay_sec = round(self._session_gameplay_sec + att["play_sec"], 1)
        self._persist_attempt(att)
        if outcome == "pass":
            # Trigger fast event-driven sync (+1.8s) with up to 3 automatic retries if osu!lazer is still flushing Realm
            self._expected_min_scores = self._current_local_score_count() + 1
            self._sync_retries_left = 3
            self._pending_sync_at = time.monotonic() + 1.8
        return att

    @staticmethod
    def _has_non_manual_mod(mods_obj: dict[str, Any]) -> bool:
        name = str(mods_obj.get("name") or "").upper()
        arr = mods_obj.get("array") or []
        for item in arr:
            acr = (item.get("acronym", "") if isinstance(item, dict) else str(item)).upper()
            if acr in NON_MANUAL_MODS:
                return True
        for tag in ("AT", "CN", "RX", "AP"):
            if tag in name:
                return True
        return False

    def process_tosu_frame(self, data: dict[str, Any], now: datetime | None = None) -> dict[str, Any] | None:
        """State-machine processor for one tosu /websocket/v2 JSON frame with replay & preview-time filtering."""
        now = now or datetime.now(timezone.utc)
        state_obj = data.get("state") or {}
        state_num = int(state_obj.get("number", -1))
        state_name = str(state_obj.get("name") or "").lower()
        new_state = TOSU_STATE_MAP.get(state_num, "menu")
        if any(w in state_name for w in ("replay", "watch", "spec")):
            new_state = "replay"
        elif any(w in state_name for w in ("result", "ranking")):
            new_state = "results"

        bm = data.get("beatmap") or {}
        bm_time = bm.get("time") or {}
        bm_stats = bm.get("stats") or {}
        stars_obj = bm_stats.get("stars") or {}
        bpm_obj = bm_stats.get("bpm") or {}

        time_live = float(bm_time.get("live") or 0.0)
        time_first = float(bm_time.get("firstObject") or 0.0)
        time_last = float(bm_time.get("lastObject") or bm_time.get("mp3Length") or 1.0)
        denom = max(1.0, time_last - time_first)
        progress_pct = max(0.0, min(100.0, ((time_live - time_first) / denom) * 100.0))

        md5 = str(bm.get("checksum") or "")
        title = str(bm.get("title") or "")
        artist = str(bm.get("artist") or "")
        diff_name = str(bm.get("version") or "")
        sr = float(stars_obj.get("live") or stars_obj.get("total") or 0.0)
        bpm = float(bpm_obj.get("common") or bpm_obj.get("realtime") or 0.0)

        self.current_map = {
            "md5": md5,
            "title": title,
            "artist": artist,
            "diff_name": diff_name,
            "star_rating": round(sr, 2),
            "bpm": round(bpm, 1),
            "time_live_ms": round(time_live, 0),
            "time_total_ms": round(time_last, 0),
            "progress_pct": round(progress_pct, 1),
        }

        profile_name = str((data.get("profile") or {}).get("name") or "").strip()
        play = data.get("play") or {}
        play_player = str(play.get("playerName") or "").strip()
        play_failed = bool(play.get("failed") or False)
        play_score = int(play.get("score") or 0)
        hits = play.get("hits") or {}
        combo_obj = play.get("combo") or {}
        pp_obj = play.get("pp") or {}
        hp_obj = play.get("healthBar") or {}
        mods_obj = play.get("mods") or {}

        acc = float(play.get("accuracy") or 0.0)
        combo_cur = int(combo_obj.get("current") or 0)
        combo_max = int(combo_obj.get("max") or 0)
        nmiss = int(hits.get("0") or 0)
        n50 = int(hits.get("50") or 0)
        n100 = int(hits.get("100") or 0)
        n300 = int(hits.get("300") or 0)
        total_hits = n300 + n100 + n50 + nmiss

        ur = float(play.get("unstableRate") or 0.0)
        if ur <= 0.0 and len(self.hit_errors) >= 6:
            ur = round(10.0 * float(np.std(self.hit_errors)), 1)
        pp_cur = float(pp_obj.get("current") or 0.0)
        pp_fc = float(pp_obj.get("fc") or 0.0)
        hp_val = float(hp_obj.get("normal") if hp_obj.get("normal") is not None else 200.0)
        mods_name = str(mods_obj.get("name") or "NM") or "NM"

        self.current_play = {
            "acc": round(acc, 2),
            "combo": combo_cur,
            "max_combo": combo_max,
            "n300": n300,
            "n100": n100,
            "n50": n50,
            "misses": nmiss,
            "ur": round(ur, 1) if ur > 0 else None,
            "pp": round(pp_cur, 1),
            "pp_fc": round(pp_fc, 1),
            "hp": round(hp_val, 1),
            "mods": mods_name,
            "recent_hit_errors": self.hit_errors[-32:],
        }

        # Check explicit replay / non-manual signals
        is_other_player = bool(profile_name and play_player and play_player.lower() != profile_name.lower())
        is_non_manual = self._has_non_manual_mod(mods_obj)

        finalized = None
        prev_state = self.game_state

        if new_state == "replay" or (new_state == "playing" and (is_other_player or is_non_manual)):
            self._watching_replay = True
            self._active_attempt = None
            self.game_state = "replay"
            self._last_play_time_ms = time_live
            self._last_play_hits = total_hits
            return None

        if new_state == "playing":
            # Entering play state from menu / song_select / results
            if prev_state not in ("playing", "replay"):
                self._watching_replay = False
                self._entered_from_results = (prev_state == "results")
                self._last_play_time_ms = time_live
                self._last_play_hits = total_hits
                self._active_attempt = None

                # If entering directly into middle of map with pre-existing hits/combo -> replay!
                if total_hits >= 5 and time_live > time_first + 4000.0:
                    self._watching_replay = True

            if self._watching_replay:
                self.game_state = "replay"
                self._last_play_time_ms = time_live
                self._last_play_hits = total_hits
                return None

            # Detect timeline jumps while in playing state
            dt_jump = time_live - self._last_play_time_ms
            if prev_state == "playing":
                # 1. Backward jump
                if dt_jump < -2000.0:
                    landed_at_start = (time_live <= time_first + 4000.0) and (total_hits <= 3) and (play_score <= 1500)
                    if landed_at_start:
                        # If player was actually engaged -> REAL retry!
                        if self._active_attempt and self._active_attempt.get("_engaged"):
                            finalized = self._finalize_attempt("retry", now)
                        else:
                            # Song-select preview time resetting to 0:00 before gameplay starts -> silently reset
                            self._active_attempt = None
                        self.hit_errors = []
                    else:
                        # Backward jump into middle of map or with existing score/hits -> REPLAY SCRUBBING!
                        self._watching_replay = True
                        self._active_attempt = None
                        self.game_state = "replay"
                        self._last_play_time_ms = time_live
                        self._last_play_hits = total_hits
                        return None

                # 2. Sudden large forward jump while already hitting notes -> REPLAY FORWARD SCRUB!
                elif dt_jump > 6500.0 and self._last_play_hits >= 5:
                    self._watching_replay = True
                    self._active_attempt = None
                    self.game_state = "replay"
                    self._last_play_time_ms = time_live
                    self._last_play_hits = total_hits
                    return None

            # Create / update active attempt
            if self._active_attempt is None:
                self.hit_errors = []
                self._active_attempt = {
                    "started_at": now.isoformat(),
                    "ended_at": None,
                    "md5": md5,
                    "title": title,
                    "diff_name": diff_name,
                    "artist": artist,
                    "mods": mods_name,
                    "outcome": "playing",
                    "progress_pct": 0.0,
                    "live_acc": acc,
                    "live_ur": ur if ur > 0 else None,
                    "misses": nmiss,
                    "n300": n300,
                    "n100": n100,
                    "n50": n50,
                    "max_combo": combo_max,
                    "pp": pp_cur,
                    "pp_fc": pp_fc,
                    "star_rating": round(sr, 2),
                    "bpm": round(bpm, 0),
                    "_last_hp": hp_val,
                    "_failed": play_failed,
                    "_engaged": False,
                    "_active_play_sec": 0.0,
                    "_max_map_sec": 0.0,
                    "_last_frame_now": now,
                    "play_sec": 0.0,
                }

            a = self._active_attempt
            speed_mult = self._speed_mult_from_mods(mods_name)
            # Only mark engaged & track progress once real gameplay has begun (hits >= 5, not stuck on preview audio)
            if total_hits >= 5:
                a["_engaged"] = True
            # Count active gameplay seconds ONLY when map clock is actually advancing (never while paused or in menus)
            if prev_state == "playing" and time_live > self._last_play_time_ms:
                dt_map_sec = (time_live - self._last_play_time_ms) / (1000.0 * speed_mult)
                prev_now = a.get("_last_frame_now") or now
                dt_wall_sec = max(0.0, (now - prev_now).total_seconds())
                step_sec = min(dt_map_sec, dt_wall_sec, 120.0)
                if step_sec > 0.0:
                    a["_active_play_sec"] = float(a.get("_active_play_sec") or 0.0) + step_sec
            if a["_engaged"] and time_live > time_first:
                a["_max_map_sec"] = max(float(a.get("_max_map_sec") or 0.0), (time_live - time_first) / (1000.0 * speed_mult))
            a["_last_frame_now"] = now
            a["play_sec"] = round(float(a.get("_active_play_sec") or 0.0), 1)
            if a["_engaged"]:
                a["progress_pct"] = max(float(a["progress_pct"]), progress_pct)
                if acc > 0:
                    a["live_acc"] = acc
                if ur > 0:
                    a["live_ur"] = ur
                a["misses"] = max(int(a["misses"]), nmiss)
                a["n300"] = max(int(a.get("n300") or 0), n300)
                a["n100"] = max(int(a.get("n100") or 0), n100)
                a["n50"] = max(int(a.get("n50") or 0), n50)
                a["max_combo"] = max(int(a["max_combo"]), combo_max)
                a["pp"] = pp_cur
                if pp_fc > 0:
                    a["pp_fc"] = round(pp_fc, 1)
            a["mods"] = mods_name
            if md5:
                a["md5"] = md5
            if title:
                a["title"] = title
            if artist:
                a["artist"] = artist
            if diff_name:
                a["diff_name"] = diff_name
            if sr > 0:
                a["star_rating"] = round(sr, 2)
            if bpm > 0:
                a["bpm"] = round(bpm, 0)
            a["_last_hp"] = hp_val
            a["_failed"] = a["_failed"] or play_failed

            self.game_state = "playing"
            self._last_play_time_ms = time_live
            self._last_play_hits = total_hits

        else:
            # Left playing / replay state
            if prev_state == "playing" and self._active_attempt is not None and not self._watching_replay:
                prog = float(self._active_attempt.get("progress_pct") or 0.0)
                last_hp = float(self._active_attempt.get("_last_hp", 200.0))
                was_failed = bool(self._active_attempt.get("_failed", False))
                if was_failed or (last_hp <= 1.0 and prog < 98.0):
                    finalized = self._finalize_attempt("fail", now)
                elif new_state == "results" or prog >= 98.0:
                    # In osu!lazer multiplayer, finishing a map transitions straight to multiplayer/menu
                    # instead of singleplayer results (7), with progress_pct reaching ~98-100%.
                    finalized = self._finalize_attempt("pass", now)
                else:
                    finalized = self._finalize_attempt("quit", now)

            self._active_attempt = None
            self._watching_replay = False
            self._entered_from_results = False
            self._last_play_time_ms = 0.0
            self._last_play_hits = 0
            self.game_state = new_state

        return finalized

    def process_precise_frame(self, data: dict[str, Any]) -> None:
        he = data.get("hitErrors") or (data.get("play") or {}).get("hitErrorArray")
        if isinstance(he, list):
            clean = [float(x) for x in he if isinstance(x, (int, float)) and abs(float(x)) <= 200.0]
            self.hit_errors = clean

    def _resolve_fatigue_limit_min(self) -> int:
        lv = get_settings()["live"]
        if lv.get("fatigue_mode") == "manual":
            return int(lv.get("fatigue_minutes") or 90)
        return int(self.peak_window.get("peak_end", 90))

    def evaluate_alerts(self, now: datetime | None = None) -> list[dict[str, Any]]:
        now = now or datetime.now(timezone.utc)
        lv = get_settings()["live"]
        alerts: list[dict[str, Any]] = []
        recent = list(self._session_attempts)

        # 1. Mindblock detector: >= N retries/quits on same map in last 12 minutes
        mb_thr = max(2, int(lv.get("mindblock_retries") or 4))
        if lv.get("alert_mindblock", True):
            cut_12m = (now - timedelta(minutes=12)).isoformat()
            recent_12m = [a for a in recent if (a.get("started_at") or "") >= cut_12m]
            if len(recent_12m) >= mb_thr:
                target_md5 = recent_12m[-1].get("md5") or recent_12m[-1].get("title")
                same_streak = []
                for a in reversed(recent_12m):
                    key = a.get("md5") or a.get("title")
                    if key == target_md5 and a.get("outcome") in ("retry", "quit", "fail"):
                        same_streak.append(a)
                    else:
                        break
                if len(same_streak) >= mb_thr:
                    avg_prog = sum(float(a.get("progress_pct") or 0) for a in same_streak) / len(same_streak)
                    if avg_prog < 60.0:
                        alerts.append({
                            "type": "mindblock",
                            "level": "warn",
                            "title": i18n.t("be.live.mb_title", count=len(same_streak)),
                            "text": i18n.t(
                                "be.live.mb_text",
                                title=same_streak[0].get("title") or i18n.t("be.live.map_fallback"),
                                pct=f"{avg_prog:.0f}",
                            ),
                        })

        # 2. Tilt detector
        if lv.get("alert_tilt", True):
            cut_8m = (now - timedelta(minutes=8)).isoformat()
            quits_8m = [a for a in recent if (a.get("started_at") or "") >= cut_8m and a.get("outcome") in ("quit", "fail")]
            if len(quits_8m) >= 4:
                alerts.append({
                    "type": "tilt",
                    "level": "danger",
                    "title": i18n.t("be.live.tilt_title", count=len(quits_8m)),
                    "text": i18n.t("be.live.tilt_text"),
                })
            else:
                urs = [float(a["live_ur"]) for a in recent if a.get("live_ur") and 30 <= float(a["live_ur"]) <= 260]
                if len(urs) >= 6:
                    base_ur = sum(urs[:-3]) / len(urs[:-3])
                    tail_ur = sum(urs[-3:]) / 3.0
                    if tail_ur - base_ur >= 18.0:
                        alerts.append({
                            "type": "ur_spike",
                            "level": "warn",
                            "title": i18n.t("be.live.ur_title", delta=f"{tail_ur - base_ur:.0f}"),
                            "text": i18n.t("be.live.ur_text", tail=f"{tail_ur:.0f}", base=f"{base_ur:.0f}"),
                        })

        # 3. Session fatigue alert
        fatigue_lim = self._resolve_fatigue_limit_min()
        elapsed_min = self.get_session_elapsed_min(now)
        if lv.get("alert_fatigue", True) and elapsed_min >= fatigue_lim:
            alerts.append({
                "type": "fatigue",
                "level": "info",
                "title": i18n.t("be.live.fatigue_title", mins=int(elapsed_min)),
                "text": i18n.t("be.live.fatigue_text", limit=fatigue_lim),
            })

        return alerts

    def get_session_elapsed_min(self, now: datetime | None = None) -> float:
        """Return active gameplay minutes accumulated in the current session (never counts AFK/menu/pause time)."""
        now = now or datetime.now(timezone.utc)
        gap_sec = get_session_gap_minutes() * 60.0
        live_sec = 0.0
        if self._active_attempt and not self._watching_replay:
            live_sec = float(self._active_attempt.get("_active_play_sec") or 0.0)
            if live_sec <= 0.0 and self._active_attempt.get("_engaged"):
                live_sec = float(self._active_attempt.get("_max_map_sec") or 0.0)

        expired = self._last_activity_at is None or (now - self._last_activity_at).total_seconds() > gap_sec
        if expired:
            return round(max(0.0, live_sec / 60.0), 1)
        return round(max(0.0, (self._session_gameplay_sec + live_sec) / 60.0), 1)

    def _effective_peak_window(self) -> dict[str, Any]:
        pw = dict(self.peak_window)
        lv = get_settings()["live"]
        if lv.get("fatigue_mode") == "manual":
            lim = max(30, int(lv.get("fatigue_minutes") or 90))
            w_end = min(int(pw.get("warmup_end") or 30), max(15, lim // 3))
            pw["warmup_end"] = w_end
            pw["peak_end"] = lim
            pw["scale_max"] = max(120, lim + 30)
            pw["source"] = "manual"
            pw["reason"] = i18n.t("be.live.manual_fatigue", limit=lim)
        return pw

    def get_snapshot(self) -> dict[str, Any]:
        now = datetime.now(timezone.utc)
        elapsed = self.get_session_elapsed_min(now)
        pw = self._effective_peak_window()
        phase = "idle"
        if elapsed > 0 or self.game_state == "playing":
            if elapsed < pw["warmup_end"]:
                phase = "warmup"
            elif elapsed < pw["peak_end"]:
                phase = "peak"
            else:
                phase = "fatigue"

        recent = list(self._session_attempts)
        counts = {"pass": 0, "retry": 0, "quit": 0, "fail": 0}
        for a in recent:
            oc = a.get("outcome")
            if oc in counts:
                counts[oc] += 1

        enriched_recent = [self._enrich_attempt(a) for a in reversed(recent[-25:])]

        return {
            "ts": now.isoformat(),
            "tosu_connected": self.tosu_connected,
            "game_state": self.game_state if self.tosu_connected else "offline",
            "tosu": self.tosu.get_status(),
            "beatmap": self.current_map if self.tosu_connected else None,
            "play": self.current_play if self.tosu_connected else None,
            "session": {
                "elapsed_min": elapsed,
                "phase": phase,
                "peak_window": pw,
                "counts": counts,
                "total_attempts": len(recent),
            },
            "alerts": self.evaluate_alerts(now),
            "recent_attempts": enriched_recent,
            "last_auto_sync": self.last_auto_sync,
            "auto_sync_seq": self.auto_sync_seq,
            "last_synced_score": self.last_synced_score,
        }

    async def broadcast_now(self) -> None:
        if not self._ws_clients:
            return
        payload = json.dumps(self.get_snapshot(), ensure_ascii=False)
        dead = []
        for ws in list(self._ws_clients):
            try:
                await ws.send_text(payload)
            except Exception:
                dead.append(ws)
        for ws in dead:
            self._ws_clients.discard(ws)

    async def _broadcast_loop(self) -> None:
        while self._running:
            try:
                await self.broadcast_now()
            except Exception:
                pass
            await asyncio.sleep(0.25 if self.game_state in ("playing", "replay") else 1.0)

    async def _tosu_v2_loop(self) -> None:
        import websockets

        while self._running:
            try:
                ws_url = f"ws://127.0.0.1:{get_tosu_port()}/websocket/v2"
                async with websockets.connect(ws_url, ping_interval=15, ping_timeout=10, open_timeout=3) as ws:
                    self.tosu_connected = True
                    await self.broadcast_now()
                    async for msg in ws:
                        if not self._running:
                            break
                        try:
                            data = json.loads(msg)
                            fin = self.process_tosu_frame(data)
                            if fin is not None:
                                await self.broadcast_now()
                        except Exception:
                            pass
            except Exception:
                if self.tosu_connected:
                    self.tosu_connected = False
                    self.game_state = "offline"
                    await self.broadcast_now()
                await asyncio.sleep(2.0)

    async def _tosu_precise_loop(self) -> None:
        import websockets

        while self._running:
            if not self.tosu_connected:
                await asyncio.sleep(2.0)
                continue
            try:
                ws_url = f"ws://127.0.0.1:{get_tosu_port()}/websocket/v2/precise"
                async with websockets.connect(ws_url, ping_interval=15, ping_timeout=10, open_timeout=3) as ws:
                    async for msg in ws:
                        if not self._running:
                            break
                        try:
                            self.process_precise_frame(json.loads(msg))
                        except Exception:
                            pass
            except Exception:
                await asyncio.sleep(2.5)

    def _run_background_delta_sync(self) -> None:
        if self._auto_sync_busy:
            return
        self._auto_sync_busy = True
        try:
            conn = self._conn()
            try:
                before_cnt = int(conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0])
                sync_from_realm(conn, user_id=get_user_id(), fetch_online=False)
                rep_res = analyze_pending_replays(conn, workers=4)
                after_cnt = int(conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0])

                if after_cnt > before_cnt or rep_res.get("analyzed", 0) > 0:
                    rebuild_sessions(conn)
                    self.peak_window = analytics.compute_personal_peak_window(conn, range_days=120)
                    latest = conn.execute(
                        """
                        SELECT s.score_id, s.acc, s.nmiss, b.title, ra.ur
                        FROM scores s
                        LEFT JOIN beatmaps b ON b.md5 = s.md5
                        LEFT JOIN replay_analysis ra ON ra.score_id = s.score_id
                        WHERE s.source = 'local'
                        ORDER BY s.date_utc DESC LIMIT 1
                        """
                    ).fetchone()
                    self.last_synced_score = dict(latest) if latest else None
                    self.last_auto_sync = datetime.now(timezone.utc).isoformat()
                    self.auto_sync_seq += 1
                    self._sync_retries_left = 0
                    self._expected_min_scores = 0
                    if self._loop and self._loop.is_running() and self._ws_clients:
                        asyncio.run_coroutine_threadsafe(self.broadcast_now(), self._loop)
                elif self._sync_retries_left > 0 and after_cnt < self._expected_min_scores:
                    # osu!lazer hasn't flushed the new score to disk yet -> retry shortly
                    self._sync_retries_left -= 1
                    self._pending_sync_at = time.monotonic() + 2.8
            finally:
                conn.close()
        except Exception:
            pass
        finally:
            self._auto_sync_busy = False

    async def _realm_watcher_loop(self) -> None:
        while self._running:
            try:
                mt = self._get_realm_mtime()
                if mt > self._last_realm_mtime + 0.5:
                    self._last_realm_mtime = mt
                    # Only schedule if no faster pass-triggered sync is already pending
                    if self._pending_sync_at is None:
                        self._pending_sync_at = time.monotonic() + 2.2

                if self._pending_sync_at is not None and time.monotonic() >= self._pending_sync_at:
                    self._pending_sync_at = None
                    threading.Thread(target=self._run_background_delta_sync, daemon=True).start()
            except Exception:
                pass
            await asyncio.sleep(1.0)
