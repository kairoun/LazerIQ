from __future__ import annotations

from contextlib import asynccontextmanager
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from typing import Any

from fastapi import FastAPI, HTTPException, Query, Request, WebSocket, WebSocketDisconnect
from fastapi.responses import FileResponse, HTMLResponse, Response
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel
import urllib.parse

from . import analytics, coach_engine, farm_engine, i18n, platform_utils, replay_scene, settings, skillset_tagger, skin_manager
from .config import FRONTEND_DIR, PROJECT_ROOT
from .db import get_conn, init_db
from .live_monitor import LiveMonitor
from .replay_analyzer import analyze_pending_replays
from .sync import rebuild_sessions, sync_from_realm
from .tosu_manager import TosuManager


def _read_app_version() -> str:
    vf = PROJECT_ROOT / "VERSION"
    if vf.exists():
        try:
            v = vf.read_text(encoding="utf-8").strip()
            if v:
                return v
        except Exception:
            pass
    return "3.1.0"


APP_VERSION = _read_app_version()

tosu_manager = TosuManager()
live_monitor = LiveMonitor(tosu_manager)
tosu_manager._on_progress = live_monitor.notify_install_progress


def _maybe_start_upgrade_autosync() -> None:
    """Silently backfill ranked statuses or local skillset tags in the background on startup after an upgrade."""
    if os.environ.get("PYTEST_CURRENT_TEST"):
        return
    try:
        rpath = settings.get_client_realm_path()
        if not rpath.exists():
            return
        conn = get_conn()
        try:
            bm_cnt = int(conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0] or 0)
            ranked_cnt = int(conn.execute("SELECT COUNT(*) FROM beatmaps WHERE status IN (1, 2)").fetchone()[0] or 0)
            tag_cnt = int(
                conn.execute(
                    "SELECT COUNT(*) FROM collections WHERE is_coach_tag = 1 AND LOWER(name) NOT LIKE '*coach/%'"
                ).fetchone()[0]
                or 0
            )
        finally:
            conn.close()
        needs_sync = (bm_cnt == 0) or (bm_cnt > 0 and ranked_cnt == 0) or (bm_cnt > 0 and tag_cnt == 0)
        if needs_sync:
            with _sync_lock:
                if not _sync_state["running"]:
                    _sync_state["running"] = True
                    _sync_state["stage"] = "starting"
                    _sync_state["error"] = None
                    threading.Thread(target=_run_sync_job, args=(False,), daemon=True).start()
    except Exception:
        pass


@asynccontextmanager
async def _lifespan(_app: FastAPI):
    conn = get_conn()
    try:
        init_db(conn)
    finally:
        conn.close()
    # Keep systemd autostart unit pointing at the newest AppImage automatically
    try:
        tosu_manager.sync_autostart_path()
    except Exception:
        pass
    # Zero-friction: auto-start tosu if enabled in settings and already installed
    if settings.get_settings()["service"].get("tosu_autostart", True):
        try:
            if tosu_manager.find_binary() is not None and not tosu_manager.is_port_open():
                tosu_manager.start_tosu()
        except Exception:
            pass
    _maybe_start_upgrade_autosync()
    await live_monitor.start()
    yield
    await live_monitor.stop()
    tosu_manager.stop_tosu()


app = FastAPI(title="LAZERIQ — osu!lazer Coach API", version=APP_VERSION, lifespan=_lifespan)

_sync_lock = threading.Lock()
_sync_state: dict[str, Any] = {
    "running": False,
    "stage": "idle",
    "last_run": None,
    "last_result": None,
    "error": None,
}


@app.get("/api/health")
def api_health() -> dict[str, Any]:
    raw_app = os.environ.get("APPIMAGE") or ""
    real_app = str(Path(raw_app).resolve()) if raw_app else ""
    raw_win = os.environ.get("LAZERIQ_LAUNCHER_EXE") or ""
    real_win = str(Path(raw_win).resolve()) if raw_win else ""
    return {
        "status": "ok",
        "stage": 3,
        "platform": "windows" if platform_utils.IS_WINDOWS else "linux",
        "app_version": APP_VERSION,
        "appimage": real_app,
        "launcher_exe": real_win,
        "pid": os.getpid(),
        "sync": _sync_state,
        "tosu_connected": live_monitor.tosu_connected,
    }


# ---------- STAGE 2: LIVE MONITOR, TOSU 1-CLICK INSTALLER & AUTOSTART ----------
class AutostartRequest(BaseModel):
    enabled: bool


@app.get("/api/live/status")
def api_live_status() -> dict[str, Any]:
    return live_monitor.get_snapshot()


@app.delete("/api/live/attempts")
def api_clear_live_attempts() -> dict[str, Any]:
    deleted = live_monitor.clear_attempts()
    return {"ok": True, "deleted": deleted}


@app.get("/api/tosu/status")
def api_tosu_status() -> dict[str, Any]:
    return tosu_manager.get_status()


@app.post("/api/tosu/install")
def api_tosu_install() -> dict[str, Any]:
    return tosu_manager.start_install()


@app.post("/api/tosu/start")
def api_tosu_start() -> dict[str, Any]:
    res = tosu_manager.start_tosu()
    return {**res, "status": tosu_manager.get_status()}


@app.post("/api/tosu/stop")
def api_tosu_stop() -> dict[str, Any]:
    res = tosu_manager.stop_tosu()
    return {**res, "status": tosu_manager.get_status()}


@app.post("/api/tosu/grant-memory")
def api_tosu_grant_memory() -> dict[str, Any]:
    res = tosu_manager.grant_memory_permission()
    return {**res, "status": tosu_manager.get_status()}


@app.get("/api/system/autostart")
def api_get_autostart() -> dict[str, Any]:
    return tosu_manager.get_autostart_status()


@app.post("/api/system/autostart")
def api_set_autostart(req: AutostartRequest) -> dict[str, Any]:
    return tosu_manager.set_autostart(req.enabled)


@app.post("/api/system/shutdown")
def api_system_shutdown(request: Request) -> dict[str, Any]:
    """Cleanly stop LAZERIQ & managed tosu (localhost-only, used for seamless self-upgrade & tray exit)."""
    host = request.client.host if request.client else ""
    if host not in ("127.0.0.1", "::1", "localhost", "testclient"):
        raise HTTPException(status_code=403, detail="Forbidden")

    def _exit_soon() -> None:
        time.sleep(0.2)
        try:
            tosu_manager.stop_tosu()
        except Exception:
            pass
        os._exit(0)

    if not os.environ.get("PYTEST_CURRENT_TEST"):
        threading.Thread(target=_exit_soon, daemon=True).start()
    return {"ok": True}


@app.post("/api/system/restart")
def api_system_restart() -> dict[str, Any]:
    """Restart LAZERIQ across systemd (Linux), AppImage (Linux), Windows packaged EXE, or dev launcher."""
    if platform_utils.IS_WINDOWS:
        launcher_exe = os.environ.get("LAZERIQ_LAUNCHER_EXE")
        if launcher_exe and os.path.isfile(launcher_exe):
            cmd = [launcher_exe, "--headless"]
        else:
            py = Path(sys.executable)
            pyw = py.with_name("pythonw.exe")
            cmd = [str(pyw if pyw.is_file() else py), "-m", "backend.launcher", "--headless"]

        def _delayed_win_restart() -> None:
            try:
                time.sleep(0.25)
                tosu_manager.stop_tosu()
                subprocess.Popen(
                    cmd,
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    **platform_utils.popen_detached_kwargs(),
                )
                time.sleep(0.2)
                os._exit(0)
            except Exception:
                pass

        if not os.environ.get("PYTEST_CURRENT_TEST"):
            threading.Thread(target=_delayed_win_restart, daemon=True).start()
        return {"ok": True, "service": "windows", "message": i18n.t("be.api.restarting_win")}

    auto_st = tosu_manager.get_autostart_status()
    systemctl = shutil.which("systemctl")
    appimage_path = os.environ.get("APPIMAGE")

    if systemctl and auto_st.get("installed") and auto_st.get("active"):
        def _delayed_systemd_restart() -> None:
            try:
                subprocess.Popen(
                    ["bash", "-c", f"sleep 0.45 && {shlex.quote(systemctl)} --user restart osu-coach.service"],
                    env=_clean_external_launch_env(),
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
            except Exception:
                pass

        threading.Thread(target=_delayed_systemd_restart, daemon=True).start()
        return {"ok": True, "service": "osu-coach.service", "message": i18n.t("be.api.restarting_svc")}

    if appimage_path and os.path.isfile(appimage_path):
        def _delayed_appimage_restart() -> None:
            try:
                subprocess.Popen(
                    ["bash", "-c", f"sleep 0.8 && exec {shlex.quote(appimage_path)} --headless"],
                    env=_clean_external_launch_env(),
                    stdout=subprocess.DEVNULL,
                    stderr=subprocess.DEVNULL,
                    start_new_session=True,
                )
                time.sleep(0.25)
                tosu_manager.stop_tosu()
                os._exit(0)
            except Exception:
                pass

        threading.Thread(target=_delayed_appimage_restart, daemon=True).start()
        return {"ok": True, "service": "appimage", "message": i18n.t("be.api.restarting_appimage")}

    return {"ok": False, "error": i18n.t("be.api.restart_manual")}


# ---------- STAGE 3: PERSONAL COACH (WEEKLY, DEBRIEF, WORKOUTS, *coach/today) ----------
class ExportCollectionRequest(BaseModel):
    md5s: list[str]
    collection_name: str = "*coach/today"


class WorkoutFeedbackRequest(BaseModel):
    md5: str
    goal: str = "auto"
    duration_min: int = 45
    vote: int  # 1 = like, -1 = dislike, 0 = clear
    collection: str = ""
    mods: str = "NM"


class WorkoutExpandRequest(BaseModel):
    goal: str = "auto"
    duration_min: int = 45
    phase_id: str | None = None
    count: int = 2
    mods: str = "NM"


class FarmFeedbackRequest(BaseModel):
    md5: str
    vote: int  # 1 = like, -1 = dislike, 0 = clear
    collection: str = ""
    mods: str = "NM"
    skillset: str = "auto"


class FarmExpandRequest(BaseModel):
    mods: str = "NM"
    section_id: str | None = None
    count: int = 2
    skillset: str = "auto"


@app.get("/api/coach/status")
def api_coach_status() -> dict[str, Any]:
    return {
        "osu_running": coach_engine.is_osu_lazer_running(),
        "goals": coach_engine.get_workout_goals_list(),
    }


@app.get("/api/coach/goals")
def api_coach_goals() -> dict[str, Any]:
    return {"goals": coach_engine.get_workout_goals_list()}


@app.get("/api/coach/weekly")
def api_coach_weekly(days: int = Query(7, ge=3, le=60)) -> dict[str, Any]:
    conn = get_conn()
    try:
        return coach_engine.build_weekly_report(conn, days=days)
    finally:
        conn.close()


@app.get("/api/coach/debrief")
def api_coach_debrief(session_id: int | None = Query(None)) -> dict[str, Any]:
    conn = get_conn()
    try:
        res = coach_engine.build_session_debrief(conn, session_id=session_id)
        if not res:
            raise HTTPException(status_code=404, detail=i18n.t("be.api.no_sessions"))
        return res
    finally:
        conn.close()


@app.get("/api/coach/workout")
def api_coach_workout(
    goal: str = Query("auto"),
    duration_min: int = Query(45, ge=20, le=120),
    mods: str = Query("NM"),
    refresh: bool = Query(False),
    seed: int | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return coach_engine.get_or_create_workout(
            conn,
            goal=goal,
            duration_min=duration_min,
            refresh=refresh,
            seed=seed,
            mods=mods,
        )
    finally:
        conn.close()


@app.post("/api/coach/export-collection")
def api_coach_export_collection(req: ExportCollectionRequest) -> dict[str, Any]:
    name = (req.collection_name or "").strip() or None
    return coach_engine.export_collection_to_realm(req.md5s, collection_name=name)


@app.post("/api/coach/workout/feedback")
def api_coach_workout_feedback(req: WorkoutFeedbackRequest) -> dict[str, Any]:
    conn = get_conn()
    try:
        return coach_engine.record_workout_feedback(
            conn,
            md5=req.md5,
            goal=req.goal,
            duration_min=req.duration_min,
            vote=req.vote,
            collection=req.collection,
            mods=req.mods,
        )
    finally:
        conn.close()


@app.post("/api/coach/workout/expand")
def api_coach_workout_expand(req: WorkoutExpandRequest) -> dict[str, Any]:
    conn = get_conn()
    try:
        return coach_engine.expand_workout_pool(
            conn,
            goal=req.goal,
            duration_min=req.duration_min,
            phase_id=req.phase_id,
            count=req.count,
            mods=req.mods,
        )
    finally:
        conn.close()


# ---------- PP FARM RECOMMENDATIONS ----------
@app.get("/api/farm/recommendations")
def api_farm_recommendations(
    mods: str = Query("NM"),
    skillset: str = Query("auto"),
    refresh: bool = Query(False),
    seed: int | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return farm_engine.get_or_create_farm(conn, mods=mods, refresh=refresh, seed=seed, skillset=skillset)
    finally:
        conn.close()


@app.post("/api/farm/feedback")
def api_farm_feedback(req: FarmFeedbackRequest) -> dict[str, Any]:
    conn = get_conn()
    try:
        return farm_engine.record_farm_feedback(
            conn,
            md5=req.md5,
            vote=req.vote,
            collection=req.collection,
            mods=req.mods,
            skillset=req.skillset,
        )
    finally:
        conn.close()


@app.post("/api/farm/expand")
def api_farm_expand(req: FarmExpandRequest) -> dict[str, Any]:
    conn = get_conn()
    try:
        return farm_engine.expand_farm_pool(
            conn,
            mods=req.mods,
            section_id=req.section_id,
            count=req.count,
            skillset=req.skillset,
        )
    finally:
        conn.close()


# ---------- ONBOARDING & MASCOT ASSETS ----------
@app.get("/api/onboarding/status")
def api_onboarding_status() -> dict[str, Any]:
    cfg = settings.get_settings()
    ob = cfg.get("onboarding") or {"completed": False, "version": 1}
    env = settings.validate_environment(cfg)
    conn = get_conn()
    try:
        init_db(conn)
        bm_cnt = int(conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0] or 0)
        sc_cnt = int(conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0] or 0)
        tag_cnt = int(conn.execute("SELECT COUNT(*) FROM collections WHERE name LIKE '*%'").fetchone()[0] or 0)
    finally:
        conn.close()
    return {
        "completed": bool(ob.get("completed", False)),
        "version": int(ob.get("version", 1)),
        "profile": cfg.get("profile") or {},
        "paths": cfg.get("paths") or {},
        "env": env,
        "stats": {"beatmaps": bm_cnt, "scores": sc_cnt, "skillset_tags": tag_cnt},
    }


@app.post("/api/onboarding/complete")
def api_onboarding_complete() -> dict[str, Any]:
    updated = settings.save_settings({"onboarding": {"completed": True, "version": 1}})
    return {"ok": True, "onboarding": updated["onboarding"]}


@app.post("/api/onboarding/reset")
def api_onboarding_reset() -> dict[str, Any]:
    updated = settings.save_settings({"onboarding": {"completed": False, "version": 1}})
    return {"ok": True, "onboarding": updated["onboarding"]}


@app.get("/api/mascot/assets")
def api_mascot_assets() -> dict[str, Any]:
    """Detect user-provided Iris mascot sprites in frontend/assets/mascot/ (.webp/.png)."""
    mascot_dir = FRONTEND_DIR / "assets" / "mascot"
    poses = ("welcome", "guide", "excited", "focus")
    assets: dict[str, str | None] = {}
    for pose in poses:
        found: str | None = None
        if mascot_dir.exists():
            for ext in ("webp", "png", "jpg", "jpeg"):
                cand = mascot_dir / f"{pose}.{ext}"
                if cand.exists() and cand.stat().st_size > 100:
                    found = f"/static/assets/mascot/{pose}.{ext}?v={int(cand.stat().st_mtime)}"
                    break
        assets[pose] = found
    return {"name": i18n.t("ob.speaker_name"), "assets": assets}


# ---------- INTERNATIONALIZATION (i18n) ----------
@app.get("/api/i18n")
def api_get_i18n(lang: str | None = Query(None)) -> Response:
    import json as _json

    info = i18n.get_locale_info()
    target = (lang or info["active"]).strip().lower()
    if target not in i18n.SUPPORTED_LANGUAGES:
        target = info["active"]
    payload = {
        "lang": target,
        "configured": info["configured"],
        "detected": info["detected"],
        "strings": i18n.get_bundle(target),
        "info": info,
    }
    return Response(
        content=_json.dumps(payload, ensure_ascii=False),
        media_type="application/json",
        headers={"Cache-Control": "no-store, no-cache, must-revalidate"},
    )


@app.post("/api/i18n/open-locale-file")
def api_open_locale_file(lang: str = Query("ru")) -> dict[str, Any]:
    return i18n.open_locale_file(lang)


# ---------- SETTINGS & PORTABILITY MAINTENANCE ----------
class ProfileCheckRequest(BaseModel):
    query: str


class TagSkillsetsRequest(BaseModel):
    overwrite: bool = False


@app.get("/api/settings")
def api_get_settings() -> dict[str, Any]:
    cfg = settings.get_settings()
    env = settings.validate_environment(cfg)
    conn = get_conn()
    try:
        init_db(conn)
        cols = [
            {"name": r["name"], "map_count": int(r["map_count"] or 0), "is_coach_tag": bool(r["is_coach_tag"])}
            for r in conn.execute(
                "SELECT name, map_count, is_coach_tag FROM collections WHERE name LIKE '*%' ORDER BY map_count DESC"
            ).fetchall()
        ]
        bm_cnt = int(conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()[0])
        sc_cnt = int(conn.execute("SELECT COUNT(*) FROM scores WHERE source = 'local'").fetchone()[0])
        ra_cnt = int(conn.execute("SELECT COUNT(*) FROM replay_analysis").fetchone()[0])
    finally:
        conn.close()

    return {
        "settings": cfg,
        "env": env,
        "i18n": i18n.get_locale_info(),
        "collections": cols,
        "skins": skin_manager.list_all_skins(),
        "autostart": tosu_manager.get_autostart_status(),
        "stats": {"beatmaps": bm_cnt, "scores": sc_cnt, "analyzed_replays": ra_cnt},
    }


@app.put("/api/settings")
def api_put_settings(payload: dict[str, Any]) -> dict[str, Any]:
    before = settings.get_settings()
    updated = settings.save_settings(payload)

    language_changed = (before.get("ui") or {}).get("language") != (updated.get("ui") or {}).get("language")
    if language_changed:
        i18n.invalidate_cache()
        live_monitor.refresh_peak_window()

    rebuilt_sessions = None
    if before["live"]["session_gap_minutes"] != updated["live"]["session_gap_minutes"]:
        conn = get_conn()
        try:
            rebuilt_sessions = rebuild_sessions(conn, gap_minutes=updated["live"]["session_gap_minutes"])
        finally:
            conn.close()

    # Check if workout selection rules changed (invalidate today's cached workout if user changed filters)
    filter_keys = ("ar_min", "ar_max", "cs_min", "cs_max", "bpm_min", "bpm_max", "len_min_sec", "len_max_sec", "sr_offset", "fresh_days", "excluded_collections")
    workout_filters_changed = any(before["workout"].get(k) != updated["workout"].get(k) for k in filter_keys)

    # Update systemd unit port if autostart is enabled and web_port changed
    port_changed = before["service"]["web_port"] != updated["service"]["web_port"]
    if port_changed and tosu_manager.get_autostart_status().get("enabled"):
        tosu_manager.set_autostart(True)

    return {
        "ok": True,
        "settings": updated,
        "env": settings.validate_environment(updated),
        "i18n": i18n.get_locale_info(),
        "language_changed": language_changed,
        "rebuilt_sessions": rebuilt_sessions,
        "workout_filters_changed": workout_filters_changed,
        "restart_recommended": port_changed or (before["service"]["tosu_port"] != updated["service"]["tosu_port"]),
    }


@app.post("/api/settings/reset")
def api_reset_settings() -> dict[str, Any]:
    fresh = settings.reset_settings()
    return {"ok": True, "settings": fresh, "env": settings.validate_environment(fresh)}


@app.post("/api/settings/autodetect")
def api_autodetect_paths() -> dict[str, Any]:
    osu_dir = settings.detect_osu_dir()
    launcher = settings.detect_osu_launcher()
    probe = settings.get_settings()
    probe["paths"]["osu_dir"] = osu_dir
    probe["paths"]["osu_launcher"] = launcher
    return {
        "ok": True,
        "osu_dir": osu_dir,
        "osu_launcher": launcher,
        "env": settings.validate_environment(probe),
    }


@app.post("/api/settings/check-profile")
def api_check_profile(req: ProfileCheckRequest) -> dict[str, Any]:
    return settings.resolve_osu_profile(req.query)


@app.post("/api/maintenance/reanalyze-replays")
def api_reanalyze_replays() -> dict[str, Any]:
    conn = get_conn()
    try:
        with conn:
            conn.execute("DELETE FROM replay_analysis")
        rep_res = analyze_pending_replays(conn)
        sess_cnt = rebuild_sessions(conn)
        return {"ok": True, "replays": rep_res, "sessions_rebuilt": sess_cnt}
    finally:
        conn.close()


@app.post("/api/maintenance/tag-skillsets")
def api_tag_skillsets(req: TagSkillsetsRequest) -> dict[str, Any]:
    conn = get_conn()
    try:
        return skillset_tagger.tag_beatmaps_locally(conn, overwrite_existing=req.overwrite)
    finally:
        conn.close()


@app.websocket("/ws/live")
async def ws_live(websocket: WebSocket) -> None:
    await websocket.accept()
    live_monitor.register_ws(websocket)
    try:
        await websocket.send_text(
            __import__("json").dumps(live_monitor.get_snapshot(), ensure_ascii=False)
        )
        while True:
            # Keep connection open & listen for optional client pings
            await websocket.receive_text()
    except WebSocketDisconnect:
        pass
    except Exception:
        pass
    finally:
        live_monitor.unregister_ws(websocket)


@app.get("/api/overview")
def api_overview(
    range_days: int = Query(90, ge=0, le=3650),
    date_from: str | None = Query(None),
    date_to: str | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return analytics.get_overview(conn, range_days=range_days, date_from=date_from or None, date_to=date_to or None)
    finally:
        conn.close()


@app.get("/api/trends")
def api_trends(
    range_days: int = Query(180, ge=0, le=3650),
    group_by: str = Query("week", pattern="^(day|week|month)$"),
    collection: str | None = Query(None),
    date_from: str | None = Query(None),
    date_to: str | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return analytics.get_trends(
            conn,
            range_days=range_days,
            group_by=group_by,
            collection=collection or None,
            date_from=date_from or None,
            date_to=date_to or None,
        )
    finally:
        conn.close()


@app.get("/api/sessions")
def api_sessions(
    limit: int = Query(80, ge=1, le=500),
    range_days: int = Query(0, ge=0, le=3650),
    date_from: str | None = Query(None),
    date_to: str | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return {
            "sessions": analytics.get_sessions_list(
                conn,
                limit=limit,
                range_days=range_days,
                date_from=date_from or None,
                date_to=date_to or None,
            )
        }
    finally:
        conn.close()


@app.get("/api/sessions/{session_id}")
def api_session_detail(session_id: int) -> dict[str, Any]:
    conn = get_conn()
    try:
        res = analytics.get_session_detail(conn, session_id=session_id)
        if not res:
            raise HTTPException(status_code=404, detail="Session not found")
        return res
    finally:
        conn.close()


@app.get("/api/scores")
def api_scores(
    collection: str | None = Query(None),
    search: str | None = Query(None),
    sort: str = Query("date"),
    limit: int = Query(80, ge=1, le=300),
    only_analyzed: bool = Query(False),
    range_days: int = Query(0, ge=0, le=3650),
    date_from: str | None = Query(None),
    date_to: str | None = Query(None),
) -> dict[str, Any]:
    conn = get_conn()
    try:
        return {
            "scores": analytics.get_scores_list(
                conn,
                collection=collection or None,
                search=search or None,
                sort=sort,
                limit=limit,
                only_analyzed=only_analyzed,
                range_days=range_days,
                date_from=date_from or None,
                date_to=date_to or None,
            )
        }
    finally:
        conn.close()


@app.get("/api/scores/{score_id}/replay")
def api_score_replay(score_id: str) -> dict[str, Any]:
    conn = get_conn()
    try:
        res = analytics.get_score_replay_detail(conn, score_id=score_id)
        if not res:
            raise HTTPException(status_code=404, detail="Score not found")
        return res
    finally:
        conn.close()


@app.get("/api/scores/{score_id}/scene")
def api_score_scene(score_id: str) -> dict[str, Any]:
    """Return full beatmap geometry (with slider curves) + cursor frames + error events for the 60 FPS Canvas player."""
    conn = get_conn()
    try:
        res = replay_scene.build_score_scene(conn, score_id=score_id)
        if not res:
            raise HTTPException(status_code=404, detail="Replay or beatmap file not found for this score")
        return res
    finally:
        conn.close()


_preview_info_cache: dict[str, dict[str, Any]] = {}


def _read_osu_preview_time_ms(osu_path: Path) -> int | None:
    """Fast header-only scan of [General] PreviewTime from a local .osu file."""
    try:
        in_general = False
        with open(osu_path, "r", encoding="utf-8", errors="replace") as f:
            for idx, raw in enumerate(f):
                if idx > 80:
                    break
                s = raw.strip()
                if not s:
                    continue
                if s.startswith("[") and s.endswith("]"):
                    if in_general:
                        break
                    in_general = s == "[General]"
                    continue
                if in_general and s.startswith("PreviewTime:"):
                    val = int(float(s.split(":", 1)[1].strip()))
                    return val if val >= 0 else None
    except Exception:
        return None
    return None


@app.get("/api/audio/{md5}/preview-info")
def api_beatmap_preview_info(md5: str) -> dict[str, Any]:
    """Return osu! beatmap PreviewTime (in ms) and audio availability for card audio previews."""
    cached = _preview_info_cache.get(md5)
    if cached is not None:
        return cached

    conn = get_conn()
    try:
        row = conn.execute(
            "SELECT hash, audio_hash, length_ms FROM beatmaps WHERE md5 = ?",
            (md5,),
        ).fetchone()
    finally:
        conn.close()

    if not row or not row["audio_hash"] or len(row["audio_hash"]) < 2:
        return {"has_audio": False, "preview_ms": 0, "length_ms": 0}

    files_dir = settings.get_osu_files_dir()
    ah = row["audio_hash"]
    audio_path = files_dir / ah[0] / ah[:2] / ah
    if not audio_path.exists():
        return {"has_audio": False, "preview_ms": 0, "length_ms": 0}

    length_ms = int(round(float(row["length_ms"] or 0)))
    preview_ms: int | None = None
    oh = row["hash"] or ""
    if len(oh) >= 2:
        osu_path = files_dir / oh[0] / oh[:2] / oh
        if osu_path.exists():
            preview_ms = _read_osu_preview_time_ms(osu_path)

    if preview_ms is None:
        # Exact osu! fallback when PreviewTime is -1 / omitted: 40% into the song
        preview_ms = int(length_ms * 0.4) if length_ms > 0 else 0

    info = {"has_audio": True, "preview_ms": max(0, preview_ms), "length_ms": length_ms}
    if len(_preview_info_cache) > 4096:
        _preview_info_cache.clear()
    _preview_info_cache[md5] = info
    return info


@app.get("/api/audio/{md5}")
def api_beatmap_audio(md5: str) -> Response:
    """Stream local beatmap audio file (MP3/OGG) with Range support for instant seeking."""
    conn = get_conn()
    try:
        row = conn.execute("SELECT audio_hash FROM beatmaps WHERE md5 = ?", (md5,)).fetchone()
    finally:
        conn.close()

    if not row or not row["audio_hash"] or len(row["audio_hash"]) < 2:
        raise HTTPException(status_code=404, detail="Audio not found")

    h = row["audio_hash"]
    path = settings.get_osu_files_dir() / h[0] / h[:2] / h
    if not path.exists():
        raise HTTPException(status_code=404, detail="Audio file missing")

    head = path.read_bytes()[:12]
    if head.startswith(b"OggS"):
        media = "audio/ogg"
    elif head.startswith(b"RIFF"):
        media = "audio/wav"
    else:
        media = "audio/mpeg"

    return FileResponse(
        str(path),
        media_type=media,
        headers={"Cache-Control": "public, max-age=604800"},
    )


@app.get("/api/skins")
def api_list_skins(refresh: bool = Query(False)) -> dict[str, Any]:
    return {"skins": skin_manager.list_all_skins(force_refresh=refresh)}


@app.post("/api/skins/import")
async def api_import_skin(request: Request, filename: str = Query("custom_skin.osk")) -> dict[str, Any]:
    hdr_name = request.headers.get("x-skin-filename")
    fname = urllib.parse.unquote(hdr_name) if hdr_name else filename
    raw = await request.body()
    return skin_manager.import_osk_bytes(fname, raw)


@app.get("/api/skins/{skin_id}/config")
def api_skin_config(skin_id: str) -> dict[str, Any]:
    return skin_manager.get_skin_config(skin_id)


@app.get("/api/skins/{skin_id}/asset/{asset_key:path}")
def api_skin_asset(skin_id: str, asset_key: str) -> Response:
    p = skin_manager.resolve_skin_asset_path(skin_id, asset_key)
    if not p or not p.exists():
        raise HTTPException(status_code=404, detail="Skin asset not found")

    low = asset_key.lower()
    if low.endswith(".png"):
        media = "image/png"
    elif low.endswith(".jpg") or low.endswith(".jpeg"):
        media = "image/jpeg"
    elif low.endswith(".wav"):
        media = "audio/wav"
    elif low.endswith(".ogg"):
        media = "audio/ogg"
    elif low.endswith(".mp3"):
        media = "audio/mpeg"
    else:
        media = "application/octet-stream"

    return FileResponse(
        str(p),
        media_type=media,
        headers={"Cache-Control": "public, max-age=604800"},
    )


@app.get("/api/sync/status")
def api_sync_status() -> dict[str, Any]:
    return _sync_state


def _run_sync_job(fetch_online: bool = True) -> None:
    try:
        _sync_state["stage"] = "syncing_realm"
        conn = get_conn()
        try:
            sync_res = sync_from_realm(conn, user_id=settings.get_user_id(), fetch_online=fetch_online)
            _sync_state["stage"] = "analyzing_replays"
            rep_res = analyze_pending_replays(conn)
            _sync_state["stage"] = "rebuilding_sessions"
            sess_cnt = rebuild_sessions(conn)
            sync_res["sessions_rebuilt"] = sess_cnt
            _sync_state["last_result"] = {"sync": sync_res, "replays": rep_res}
            _sync_state["error"] = None
        finally:
            conn.close()
    except Exception as exc:
        _sync_state["error"] = str(exc)
    finally:
        _sync_state["running"] = False
        _sync_state["stage"] = "idle"
        _sync_state["last_run"] = datetime.now(timezone.utc).isoformat()


@app.post("/api/sync")
def api_trigger_sync(fetch_online: bool = Query(True)) -> dict[str, Any]:
    with _sync_lock:
        if _sync_state["running"]:
            return {"started": False, "state": _sync_state}
        _sync_state["running"] = True
        _sync_state["stage"] = "starting"
        _sync_state["error"] = None
        t = threading.Thread(target=_run_sync_job, args=(fetch_online,), daemon=True)
        t.start()
    return {"started": True, "state": _sync_state}


@app.get("/api/bg/{md5}")
def api_beatmap_bg(md5: str) -> Response:
    """Serve local beatmap background artwork directly from osu!lazer files/."""
    conn = get_conn()
    try:
        row = conn.execute("SELECT bg_hash FROM beatmaps WHERE md5 = ?", (md5,)).fetchone()
    finally:
        conn.close()

    if not row or not row["bg_hash"] or len(row["bg_hash"]) < 2:
        raise HTTPException(status_code=404, detail="Background not found")

    h = row["bg_hash"]
    path = settings.get_osu_files_dir() / h[0] / h[:2] / h
    if not path.exists():
        raise HTTPException(status_code=404, detail="Background file missing")

    head = path.read_bytes()[:12]
    if head.startswith(b"\x89PNG"):
        media = "image/png"
    elif head.startswith(b"RIFF") and head[8:12] == b"WEBP":
        media = "image/webp"
    else:
        media = "image/jpeg"

    return FileResponse(
        str(path),
        media_type=media,
        headers={"Cache-Control": "public, max-age=604800"},
    )


def _clean_external_launch_env(extra_env: dict[str, str] | None = None) -> dict[str, str]:
    """Strip LAZERIQ AppImage/packaged runtime variables before launching external binaries."""
    return platform_utils.clean_subprocess_env(extra_env)


def _launch_osu_lazer(arg: str) -> None:
    cmd_str = settings.get_osu_launcher()
    if platform_utils.IS_WINDOWS:
        # On Windows, 'auto' or empty natively dispatches osu:// URIs & .osr files to osu!lazer via ShellExecute
        if not cmd_str or cmd_str.strip().lower() == "auto":
            os.startfile(arg)  # type: ignore[attr-defined]
            return
        extra_env, argv, resolved = settings.parse_launcher_command(cmd_str)
        if resolved and resolved != "auto":
            subprocess.Popen(
                [*argv, arg],
                env=_clean_external_launch_env(extra_env),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                **platform_utils.popen_detached_kwargs(),
            )
            return
        # Fallback to native Windows association if custom path is stale
        os.startfile(arg)  # type: ignore[attr-defined]
        return

    extra_env, argv, resolved = settings.parse_launcher_command(cmd_str)
    if not resolved:
        # Auto-fallback: if saved path is stale (e.g. /usr/bin/osu-lazer), re-detect from /proc or .desktop
        detected = settings.detect_osu_launcher()
        det_env, det_argv, det_resolved = settings.parse_launcher_command(detected)
        if det_resolved:
            extra_env, argv, resolved = det_env, det_argv, det_resolved
        else:
            shown = argv[0] if argv else (cmd_str or "osu-lazer")
            raise HTTPException(
                status_code=500,
                detail=i18n.t("be.api.launcher_not_found", cmd=shown),
            )
    subprocess.Popen(
        [*argv, arg],
        env=_clean_external_launch_env(extra_env),
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        **platform_utils.popen_detached_kwargs(),
    )


@app.post("/api/open-in-game/score/{score_id}")
def api_open_score_in_game(score_id: str) -> dict[str, Any]:
    """Open this exact score & beatmap in osu!lazer via its local .osr replay (or osu://b/ fallback)."""
    conn = get_conn()
    try:
        row = conn.execute(
            """
            SELECT s.score_id, s.replay_hash, s.md5, COALESCE(b.online_id, s.bm_online_id, 0) AS online_id
            FROM scores s
            LEFT JOIN beatmaps b ON b.md5 = s.md5
            WHERE s.score_id = ?
            """,
            (score_id,),
        ).fetchone()
    finally:
        conn.close()

    if not row:
        raise HTTPException(status_code=404, detail="Score not found")

    rh = row["replay_hash"]
    if rh and len(rh) >= 2:
        src = settings.get_osu_files_dir() / rh[0] / rh[:2] / rh
        if src.exists():
            uid = os.getuid() if hasattr(os, "getuid") else 0
            tmp_dir = Path(tempfile.gettempdir()) / f"lazeriq_open_{uid}"
            tmp_dir.mkdir(parents=True, exist_ok=True)
            dst = tmp_dir / f"{row['score_id']}.osr"
            if not dst.exists():
                shutil.copy2(src, dst)
            _launch_osu_lazer(str(dst))
            return {"ok": True, "mode": "replay", "target": str(dst)}

    oid = int(row["online_id"] or 0)
    if oid > 0:
        url = f"osu://b/{oid}"
        _launch_osu_lazer(url)
        return {"ok": True, "mode": "beatmap_uri", "target": url}

    raise HTTPException(status_code=404, detail="No replay file or online beatmap ID available")


@app.post("/api/open-in-game/beatmap/{md5}")
def api_open_beatmap_in_game(md5: str) -> dict[str, Any]:
    """Jump straight to this beatmap in osu!lazer via osu://b/{online_id}."""
    conn = get_conn()
    try:
        row = conn.execute("SELECT online_id, set_online_id FROM beatmaps WHERE md5 = ?", (md5,)).fetchone()
    finally:
        conn.close()

    if not row:
        raise HTTPException(status_code=404, detail="Beatmap not found")

    oid = int(row["online_id"] or 0)
    sid = int(row["set_online_id"] or 0)
    if oid > 0:
        url = f"osu://b/{oid}"
    elif sid > 0:
        url = f"osu://s/{sid}"
    else:
        raise HTTPException(status_code=400, detail=i18n.t("be.api.no_online_id"))

    _launch_osu_lazer(url)
    return {"ok": True, "mode": "beatmap_uri", "target": url}


class _FreshStaticFiles(StaticFiles):
    """Prevent browsers from heuristically serving stale JS/CSS across updates."""

    async def get_response(self, path: str, scope: Any) -> Response:
        resp = await super().get_response(path, scope)
        low = path.lower()
        if low.endswith((".js", ".css", ".html")):
            resp.headers["Cache-Control"] = "no-cache, must-revalidate"
        return resp


_STATIC_ASSET_RE = re.compile(r'(["\'])(/static/[^"\']+\.(?:js|css))\1')


def _render_fresh_index_html() -> str:
    html = (FRONTEND_DIR / "index.html").read_text(encoding="utf-8")

    def _stamp(m: re.Match[str]) -> str:
        quote, url_path = m.group(1), m.group(2)
        rel = url_path[len("/static/"):]
        fp = FRONTEND_DIR / rel
        try:
            ver = int(fp.stat().st_mtime)
        except OSError:
            ver = 0
        return f"{quote}{url_path}?v={ver}{quote}"

    return _STATIC_ASSET_RE.sub(_stamp, html)


if FRONTEND_DIR.exists():
    app.mount("/static", _FreshStaticFiles(directory=str(FRONTEND_DIR)), name="static")


@app.get("/")
def serve_index() -> HTMLResponse:
    return HTMLResponse(
        content=_render_fresh_index_html(),
        headers={"Cache-Control": "no-store, no-cache, must-revalidate"},
    )
