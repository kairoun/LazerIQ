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


def test_mods_metadata_and_scene_transforms(tmp_path: Path):
    import json

    raw_hd_dt = json.dumps([
        {"acronym": "HD", "settings": {}},
        {"acronym": "DT", "settings": {"speed_change": 1.25}},
        {"acronym": "DA", "settings": {"approach_rate": 9.8, "circle_size": 4.5, "overall_difficulty": 9.2}},
        {"acronym": "MR", "settings": {"reflection": 0}},
    ])
    md = replay_scene._parse_mods_metadata("HDDTDAMR", raw_hd_dt)
    assert md["has_hd"] is True
    assert md["has_fl"] is False
    dt_entry = [m for m in md["mods_list"] if m["acronym"] == "DT"][0]
    assert abs(dt_entry["speed_change"] - 1.25) < 1e-4
    assert md["da_ar"] == 9.8
    assert md["da_cs"] == 4.5
    assert md["da_od"] == 9.2
    assert md["mirror_x"] is True
    assert md["mirror_y"] is False

    osu_file = tmp_path / "mini.osu"
    osu_file.write_text(
        "osu file format v14\n\n"
        "[General]\nStackLeniency: 0.7\n\n"
        "[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n"
        "[TimingPoints]\n0,500,4,2,1,100,1,0\n\n"
        "[HitObjects]\n100,100,1000,1,0,0:0:0:0:\n400,250,1500,1,0,0:0:0:0:\n",
        encoding="utf-8",
    )
    scene_nm = replay_scene.parse_osu_scene(osu_file)
    scene_mr_da = replay_scene.parse_osu_scene(
        osu_file,
        da_ar=md["da_ar"],
        da_cs=md["da_cs"],
        da_od=md["da_od"],
        mirror_x=md["mirror_x"],
        mirror_y=md["mirror_y"],
    )
    assert scene_nm["ar"] == 9.0
    assert scene_mr_da["ar"] == 9.8
    assert scene_mr_da["cs"] == 4.5
    assert scene_nm["objects"][0]["x"] == 100.0
    assert scene_mr_da["objects"][0]["x"] == 412.0  # 512 - 100 horizontal mirror!
    assert scene_mr_da["objects"][0]["y"] == 100.0


def test_read_osu_preview_time_ms(tmp_path: Path):
    from backend import api as api_mod

    f1 = tmp_path / "with_preview.osu"
    f1.write_text("osu file format v14\n[General]\nAudioFilename: a.mp3\nPreviewTime: 48250\n[Metadata]\nTitle: X\n", encoding="utf-8")
    assert api_mod._read_osu_preview_time_ms(f1) == 48250

    f2 = tmp_path / "neg_preview.osu"
    f2.write_text("osu file format v14\n[General]\nPreviewTime: -1\n", encoding="utf-8")
    assert api_mod._read_osu_preview_time_ms(f2) is None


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

        r_prev = client.get(f"/api/audio/{row['md5']}/preview-info")
        assert r_prev.status_code == 200
        pv = r_prev.json()
        assert pv["has_audio"] is True
        assert pv["preview_ms"] >= 0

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
