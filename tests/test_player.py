from __future__ import annotations

import io
import zipfile
from pathlib import Path

from fastapi.testclient import TestClient

from backend import db, replay_scene, settings, skin_manager
from backend.api import app


def test_slider_curves_linear_bezier_perfect_catmull():
    lin = replay_scene.compute_slider_curve("L", [(0.0, 0.0), (100.0, 0.0)], 60.0)
    assert lin[0] == [0.0, 0.0]
    assert lin[-1] == [60.0, 0.0]

    bez = replay_scene.compute_slider_curve("B", [(0.0, 0.0), (50.0, 100.0), (100.0, 0.0)], 120.0)
    assert len(bez) >= 6
    assert bez[0] == [0.0, 0.0]

    perf = replay_scene.compute_slider_curve("P", [(0.0, 0.0), (50.0, 50.0), (100.0, 0.0)], 140.0)
    assert len(perf) >= 8
    assert perf[0] == [0.0, 0.0]

    cat = replay_scene.compute_slider_curve("C", [(0.0, 0.0), (40.0, 40.0), (80.0, 0.0)], 80.0)
    assert len(cat) >= 5


def test_skin_ini_and_osk_import(tmp_path: Path, monkeypatch):
    monkeypatch.setattr(skin_manager, "CUSTOM_SKINS_DIR", tmp_path / "skins")

    # Build a synthetic .osk zip archive with skin.ini + 1x1 PNG + dummy WAV
    buf = io.BytesIO()
    png_1x1 = (
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01"
        b"\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\nIDATx\x9cc\x00\x01"
        b"\x00\x00\x05\x00\x01\r\n-\xb4\x00\x00\x00\x00IEND\xaeB`\x82"
    )
    ini_txt = "[General]\nName: Test Neon\nAuthor: tester\nCursorExpand: 0\n[Colours]\nCombo1: 10, 200, 255\nSliderBorder: 255, 100, 150\n"
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr("skin.ini", ini_txt)
        zf.writestr("hitcircle@2x.png", png_1x1)
        zf.writestr("cursor.png", png_1x1)
        zf.writestr("normal-hitnormal.wav", b"RIFF0000WAVE")

    res = skin_manager.import_osk_bytes("My Test Skin.osk", buf.getvalue())
    assert res["ok"] is True
    assert res["name"] == "Test Neon"
    assert res["files_extracted"] == 4

    cfg = skin_manager.get_skin_config(res["skin_id"])
    assert cfg["ini"]["cursor_expand"] is False
    assert cfg["ini"]["combo_colors"] == [[10, 200, 255]]
    assert cfg["assets"]["hitcircle"]["is2x"] is True
    assert cfg["assets"]["cursor"]["is2x"] is False
    assert "normal-hitnormal" in cfg["hitsounds"]

    asset_p = skin_manager.resolve_skin_asset_path(res["skin_id"], "hitcircle@2x.png")
    assert asset_p is not None and asset_p.exists()


def test_player_scene_audio_and_skins_http_endpoints(tmp_path: Path, monkeypatch):
    import pytest
    if not db.DB_PATH.exists():
        pytest.skip("Local populated DB not present in CI")
    sp = tmp_path / "pl_settings.json"
    monkeypatch.setattr(settings, "SETTINGS_PATH", sp)
    settings.invalidate_cache()
    try:
        conn = db.get_conn()
        try:
            row = conn.execute(
                """
                SELECT s.score_id, s.md5
                FROM scores s
                JOIN beatmaps b ON b.md5 = s.md5
                WHERE s.source = 'local' AND s.replay_hash != '' AND b.audio_hash != ''
                ORDER BY s.date_utc DESC LIMIT 1
                """
            ).fetchone()
        except Exception:
            row = None
        finally:
            conn.close()
        if row is None:
            pytest.skip("No local replay/audio scores in DB")

        client = TestClient(app)

        r_scene = client.get(f"/api/scores/{row['score_id']}/scene")
        assert r_scene.status_code == 200
        sc = r_scene.json()
        assert len(sc["objects"]) >= 10
        assert len(sc["frames"]["t"]) >= 50
        assert sc["score"]["has_audio"] is True

        r_aud = client.get(f"/api/audio/{row['md5']}")
        assert r_aud.status_code == 200
        assert len(r_aud.content) > 1000

        r_sk = client.get("/api/skins")
        assert r_sk.status_code == 200
        skins = r_sk.json()["skins"]
        assert len(skins) >= 1
        assert skins[0]["id"] == "builtin"

        # Save player settings via PUT /api/settings
        r_put = client.put(
            "/api/settings",
            json={"player": {"bg_dim": 70, "cursor_size": 1.25, "default_speed": 0.25, "coach_overlay": True}},
        )
        assert r_put.status_code == 200
        pl = r_put.json()["settings"]["player"]
        assert pl["bg_dim"] == 70
        assert pl["cursor_size"] == 1.25
        assert pl["default_speed"] == 0.25
    finally:
        settings.invalidate_cache()
