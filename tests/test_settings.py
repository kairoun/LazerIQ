from __future__ import annotations

import shutil
from pathlib import Path

from fastapi.testclient import TestClient

from backend import api, coach_engine, db, settings, skillset_tagger
from backend.api import app


def _has_populated_db() -> bool:
    if not db.DB_PATH.exists():
        return False
    try:
        conn = db.get_conn()
        try:
            row = conn.execute("SELECT COUNT(*) FROM beatmaps").fetchone()
            return bool(row and row[0] > 0)
        finally:
            conn.close()
    except Exception:
        return False


def test_settings_sanitize_save_and_reset(tmp_path: Path):
    sp = tmp_path / "settings.json"
    cfg = settings.get_settings(sp)
    assert sp.exists()
    assert cfg["workout"]["ar_min"] is None
    assert cfg["workout"]["export_collection_name"] == "*coach/today"

    updated = settings.save_settings(
        {
            "profile": {"user_id": 123456, "username": "testplayer", "online_sync": False},
            "workout": {
                "ar_min": 9.2,
                "ar_max": 10.0,
                "cs_max": 4.5,
                "sr_offset": -0.4,
                "excluded_collections": ["*skillset/reading"],
                "export_collection_name": "*my/train",
            },
            "live": {"session_gap_minutes": 45, "mindblock_retries": 6, "alert_fatigue": False},
        },
        path=sp,
    )
    assert updated["profile"]["user_id"] == 123456
    assert updated["profile"]["online_sync"] is False
    assert updated["workout"]["ar_min"] == 9.2
    assert updated["workout"]["sr_offset"] == -0.4
    assert updated["workout"]["export_collection_name"] == "*my/train"
    assert updated["live"]["session_gap_minutes"] == 45
    assert updated["live"]["alert_fatigue"] is False

    # Reload from disk
    reloaded = settings.get_settings(sp)
    assert reloaded["workout"]["ar_min"] == 9.2

    # Reset restores defaults
    fresh = settings.reset_settings(sp)
    assert fresh["workout"]["ar_min"] is None
    assert fresh["live"]["session_gap_minutes"] == 35


def test_workout_respects_user_optional_filters(tmp_path: Path, monkeypatch):
    import pytest
    if not _has_populated_db():
        pytest.skip("Local populated DB not present in CI")
    sp = tmp_path / "settings.json"
    monkeypatch.setattr(settings, "SETTINGS_PATH", sp)
    settings.invalidate_cache()
    settings.save_settings(
        {
            "workout": {
                "ar_min": 9.3,
                "ar_max": 9.8,
                "cs_min": 3.8,
                "cs_max": 4.4,
                "bpm_min": 170,
                "bpm_max": 210,
            }
        },
        path=sp,
    )
    conn = db.get_conn()
    try:
        w = coach_engine.generate_workout(conn, goal="streams_push", duration_min=30, seed=11)
        all_maps = [m for ph in w["phases"] for m in ph["maps"]]
        assert len(all_maps) >= 4
        for m in all_maps:
            assert 9.3 <= m["ar"] <= 9.8
            assert 3.8 <= m["cs"] <= 4.4
            assert 170 <= m["bpm"] <= 210
    finally:
        conn.close()
        settings.invalidate_cache()


def test_portable_local_skillset_tagger(tmp_path: Path):
    test_db = tmp_path / "tagger.db"
    conn = db.get_conn(test_db)
    db.init_db(conn)
    with conn:
        conn.execute(
            """
            INSERT INTO beatmaps (md5, hash, online_id, artist, title, diff_name, star_rating, bpm, ar, cs, od, hp, length_ms, total_objects)
            VALUES
              ('m1', '', 1, 'A', 'Marathon Map', 'Extra', 6.2, 180, 9.2, 4.0, 8.5, 6.0, 300000, 1200),
              ('m2', '', 2, 'B', 'Precision Low AR', 'Insane', 5.8, 175, 8.0, 5.5, 8.0, 5.0, 120000, 450)
            """
        )
    res = skillset_tagger.tag_beatmaps_locally(conn, overwrite_existing=False)
    assert res["ok"] is True
    assert res["classified"] == 2
    tags_m1 = {r[0] for r in conn.execute("SELECT collection_name FROM beatmap_collections WHERE md5='m1'").fetchall()}
    tags_m2 = {r[0] for r in conn.execute("SELECT collection_name FROM beatmap_collections WHERE md5='m2'").fetchall()}
    assert "*consistency/marathon" in tags_m1
    assert "*precision/high cs" in tags_m2
    assert "*skillset/reading" in tags_m2
    conn.close()


def test_settings_http_endpoints(tmp_path: Path, monkeypatch):
    sp = tmp_path / "api_settings.json"
    test_db = tmp_path / "api_settings.db"
    conn = db.get_conn(test_db)
    db.init_db(conn)
    conn.close()

    monkeypatch.setattr(settings, "SETTINGS_PATH", sp)
    monkeypatch.setattr(db, "DB_PATH", test_db)
    monkeypatch.setattr(api, "get_conn", lambda: db.get_conn(test_db))
    settings.invalidate_cache()
    try:
        client = TestClient(app)
        r_get = client.get("/api/settings")
        assert r_get.status_code == 200
        body = r_get.json()
        assert "settings" in body and "env" in body and "collections" in body

        r_auto = client.post("/api/settings/autodetect")
        assert r_auto.status_code == 200
        assert r_auto.json()["ok"] is True

        r_put = client.put("/api/settings", json={"workout": {"warn_ar_below": 9.2, "fresh_days": 7}})
        assert r_put.status_code == 200
        assert r_put.json()["settings"]["workout"]["warn_ar_below"] == 9.2
        assert r_put.json()["settings"]["workout"]["fresh_days"] == 7
    finally:
        settings.invalidate_cache()


def test_appimage_writable_data_dir_resolution(tmp_path: Path, monkeypatch):
    monkeypatch.delenv("OSU_COACH_DATA_DIR", raising=False)
    monkeypatch.delenv("LAZERIQ_DATA_DIR", raising=False)
    monkeypatch.setenv("APPIMAGE", "/tmp/LAZERIQ-v1.0.0-x86_64.AppImage")
    monkeypatch.setenv("XDG_DATA_HOME", str(tmp_path / "xdg_data"))
    resolved = settings.resolve_data_dir()
    assert resolved == tmp_path / "xdg_data" / "lazeriq" / "data"


def test_parse_launcher_command_env_vars_and_appimage_env_cleanup(tmp_path: Path, monkeypatch):
    from backend import api as api_mod, platform_utils

    fake_app = tmp_path / "osu.AppImage"
    fake_app.write_text("#!/bin/sh\n", encoding="utf-8")

    # 1. `/usr/bin/env PIPEWIRE_LATENCY=32/44100 /path/osu.AppImage %u`
    env1, argv1, res1 = settings.parse_launcher_command(f'/usr/bin/env PIPEWIRE_LATENCY=32/44100 "{fake_app}" %u')
    assert env1 == {"PIPEWIRE_LATENCY": "32/44100"}
    assert argv1 == [str(fake_app)]
    assert res1 == str(fake_app)

    # 2. Direct `PIPEWIRE_LATENCY=32/44100 /path/osu.AppImage` without `/usr/bin/env`
    env2, argv2, res2 = settings.parse_launcher_command(f'PIPEWIRE_LATENCY=32/44100 "{fake_app}"')
    assert env2 == {"PIPEWIRE_LATENCY": "32/44100"}
    assert argv2 == [str(fake_app)]
    assert res2 == str(fake_app)

    # 3. Direct path with spaces (common on Windows)
    spaced_dir = tmp_path / "My Games"
    spaced_dir.mkdir()
    spaced_exe = spaced_dir / "osu!.exe"
    spaced_exe.write_text("", encoding="utf-8")
    env3, argv3, res3 = settings.parse_launcher_command(str(spaced_exe))
    assert env3 == {}
    assert argv3 == [str(spaced_exe)]
    assert res3 == str(spaced_exe)

    # 4. Clean AppImage env strips LAZERIQ's APPDIR/LD_LIBRARY_PATH while preserving extra_env
    monkeypatch.setattr(platform_utils, "IS_WINDOWS", False)
    monkeypatch.setenv("APPDIR", "/tmp/.mount_LAZERI123")
    monkeypatch.setenv("APPIMAGE", "/home/user/LAZERIQ.AppImage")
    monkeypatch.setenv("LD_LIBRARY_PATH", "/tmp/.mount_LAZERI123/usr/lib:/usr/local/lib")
    cleaned = api_mod._clean_external_launch_env(env1)
    assert "APPDIR" not in cleaned
    assert "APPIMAGE" not in cleaned
    assert cleaned["LD_LIBRARY_PATH"] == "/usr/local/lib"
    assert cleaned["PIPEWIRE_LATENCY"] == "32/44100"


def test_health_reports_version_and_autostart_syncs_new_appimage(tmp_path: Path, monkeypatch):
    from backend import tosu_manager as tm_mod

    old_app = tmp_path / "LAZERIQ-v1.0.3-x86_64.AppImage"
    new_app = tmp_path / "LAZERIQ-v1.0.7-x86_64.AppImage"
    old_app.write_text("#!/bin/sh\n", encoding="utf-8")
    new_app.write_text("#!/bin/sh\n", encoding="utf-8")

    fake_autostart = tmp_path / "xdg_autostart"
    fake_systemd = tmp_path / "systemd_user"
    fake_systemd.mkdir()
    legacy_svc = fake_systemd / tm_mod.SYSTEMD_SERVICE_NAME
    legacy_svc.write_text(f'[Service]\nExecStart="{old_app}" --headless\n', encoding="utf-8")

    # Force Linux XDG autostart branch so this test runs cleanly on both Linux and Windows CI runners
    monkeypatch.setattr(tm_mod, "IS_WINDOWS", False)
    monkeypatch.setattr(tm_mod, "XDG_AUTOSTART_DIR", fake_autostart)
    monkeypatch.setattr(tm_mod, "SYSTEMD_USER_DIR", fake_systemd)
    monkeypatch.setattr(tm_mod, "DATA_DIR", tmp_path / "data")
    monkeypatch.setattr(tm_mod.shutil, "which", lambda name: "/usr/bin/systemctl" if name == "systemctl" else None)
    monkeypatch.setattr(tm_mod.subprocess, "run", lambda *a, **kw: type("R", (), {"returncode": 0, "stdout": "", "stderr": ""})())
    monkeypatch.setenv("APPIMAGE", str(old_app))

    mgr = tm_mod.TosuManager()

    # 1. Legacy systemd unit is automatically migrated to ~/.config/autostart/lazeriq.desktop
    assert mgr.sync_autostart_path() is True
    desktop_file = fake_autostart / tm_mod.XDG_AUTOSTART_NAME
    assert desktop_file.is_file()
    assert not legacy_svc.exists()
    assert f'Exec="{old_app.resolve()}" --headless' in desktop_file.read_text(encoding="utf-8")
    assert mgr.get_autostart_status()["enabled"] is True
    assert mgr.get_autostart_status()["backend"] == "xdg"

    # 2. Running a newer AppImage automatically updates lazeriq.desktop Exec path
    monkeypatch.setenv("APPIMAGE", str(new_app))
    assert mgr.sync_autostart_path() is True
    assert f'Exec="{new_app.resolve()}" --headless' in desktop_file.read_text(encoding="utf-8")
    # Second call is a no-op because desktop entry already points to new_app
    assert mgr.sync_autostart_path() is False

    # 3. Disabling autostart removes the .desktop file cleanly
    res = mgr.set_autostart(False)
    assert res["ok"] is True
    assert not desktop_file.exists()
    assert mgr.get_autostart_status()["enabled"] is False

    client = TestClient(app)
    r = client.get("/api/health")
    assert r.status_code == 200
    body = r.json()
    assert body["appimage"] == str(new_app.resolve())
    assert isinstance(body["pid"], int) and body["pid"] > 0
    assert body["app_version"]
    assert body["platform"] in ("linux", "windows")


def test_windows_data_dir_tray_icon_and_share_copy(tmp_path: Path, monkeypatch):
    from backend import platform_utils, tray

    # Share-read file copy works cleanly
    src = tmp_path / "src.bin"
    dst = tmp_path / "dst.bin"
    payload = b"LAZERIQ_REALM_BYTES_" * 512
    src.write_bytes(payload)
    platform_utils.copy_file_share_read(src, dst)
    assert dst.read_bytes() == payload

    # Tray icon loads cleanly via Pillow (RGBA 64x64) and converts to SNI ARGB32 pixmap
    img = tray.load_tray_image()
    assert img.mode == "RGBA"
    assert img.size[0] <= 64 and img.size[1] <= 64
    pm = tray._image_to_sni_pixmap(img)
    assert pm[0] == img.size[0] and pm[1] == img.size[1]
    assert len(pm[2]) == img.size[0] * img.size[1] * 4

    # Packaged Windows data dir resolves to %LOCALAPPDATA%\LAZERIQ\data
    monkeypatch.delenv("OSU_COACH_DATA_DIR", raising=False)
    monkeypatch.delenv("LAZERIQ_DATA_DIR", raising=False)
    monkeypatch.delenv("APPIMAGE", raising=False)
    monkeypatch.setenv("LAZERIQ_PACKAGED", "1")
    monkeypatch.setenv("LOCALAPPDATA", str(tmp_path / "LocalApp"))
    monkeypatch.setattr(settings.sys, "platform", "win32")
    assert settings.resolve_data_dir() == tmp_path / "LocalApp" / "LAZERIQ" / "data"

    # Shutdown endpoint responds 200 OK (pytest guard prevents actual process exit)
    client = TestClient(app)
    r_sd = client.post("/api/system/shutdown")
    assert r_sd.status_code == 200
    assert r_sd.json()["ok"] is True
