from __future__ import annotations

import json
from pathlib import Path
from unittest import mock

from fastapi.testclient import TestClient

from backend import i18n, settings as settings_mod
from backend.api import app


def test_locale_files_have_identical_keys_and_valid_json():
    en_path = i18n.BUNDLED_LOCALES_DIR / "en.json"
    ru_path = i18n.BUNDLED_LOCALES_DIR / "ru.json"
    assert en_path.exists(), "Bundled locales/en.json must exist"
    assert ru_path.exists(), "Bundled locales/ru.json must exist"

    en = json.loads(en_path.read_text(encoding="utf-8"))
    ru = json.loads(ru_path.read_text(encoding="utf-8"))
    assert isinstance(en, dict) and len(en) > 200
    assert isinstance(ru, dict) and len(ru) > 200

    missing_in_ru = set(en.keys()) - set(ru.keys())
    extra_in_ru = set(ru.keys()) - set(en.keys())
    assert not missing_in_ru, f"Keys missing in ru.json: {sorted(missing_in_ru)}"
    assert not extra_in_ru, f"Extra keys in ru.json: {sorted(extra_in_ru)}"


def test_detect_system_language_linux_and_windows(monkeypatch):
    monkeypatch.setattr(i18n, "IS_WINDOWS", False)
    for var in ("LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"):
        monkeypatch.delenv(var, raising=False)

    monkeypatch.setenv("LANG", "ru_RU.UTF-8")
    assert i18n.detect_system_language() == "ru"

    monkeypatch.setenv("LANG", "en_US.UTF-8")
    assert i18n.detect_system_language() == "en"

    monkeypatch.setenv("LANG", "C")
    monkeypatch.setenv("LC_ALL", "C.UTF-8")
    monkeypatch.setattr(i18n.locale, "getlocale", lambda: (None, None))
    assert i18n.detect_system_language() == "en"

    # Windows UI language detection (primary lang ID 0x19 == Russian, 0x09 == English)
    monkeypatch.setattr(i18n, "IS_WINDOWS", True)
    fake_k32 = mock.Mock()
    fake_k32.GetUserDefaultUILanguage.return_value = 0x0419  # ru-RU
    fake_ctypes = mock.Mock()
    fake_ctypes.windll.kernel32 = fake_k32
    with mock.patch.dict("sys.modules", {"ctypes": fake_ctypes}):
        assert i18n.detect_system_language() == "ru"
        fake_k32.GetUserDefaultUILanguage.return_value = 0x0409  # en-US
        assert i18n.detect_system_language() == "en"


def test_i18n_api_switching_and_user_ru_override(tmp_path: Path, monkeypatch):
    cfg_file = tmp_path / "settings.json"
    monkeypatch.setattr(settings_mod, "SETTINGS_PATH", cfg_file)
    monkeypatch.setattr(settings_mod, "_CACHE", None)
    monkeypatch.setattr(i18n, "USER_LOCALES_DIR", tmp_path / "locales")
    monkeypatch.setattr(i18n, "_BUNDLE_CACHE", {})

    # Simulate packaged mode where editable ru.json lives under DATA_DIR/locales/ru.json
    monkeypatch.setenv("APPIMAGE", "/tmp/LAZERIQ.AppImage")

    client = TestClient(app)

    # Switch to English explicitly
    cur = client.get("/api/settings").json()["settings"]
    cur["ui"] = {"language": "en"}
    put_en = client.put("/api/settings", json=cur).json()
    assert put_en["ok"] is True

    r_en = client.get("/api/i18n").json()
    assert r_en["lang"] == "en"
    assert r_en["configured"] == "en"
    assert r_en["strings"]["nav.overview"] == "Overview"

    # Switch to Russian explicitly
    cur["ui"] = {"language": "ru"}
    put_ru = client.put("/api/settings", json=cur).json()
    assert put_ru["ok"] is True
    assert put_ru["language_changed"] is True

    r_ru = client.get("/api/i18n").json()
    assert r_ru["lang"] == "ru"
    assert r_ru["strings"]["nav.overview"] == "Обзор"

    # Verify user override file creation and live reload
    with mock.patch("subprocess.Popen") as popen_mock:
        open_res = client.post("/api/i18n/open-locale-file?lang=ru").json()
        assert open_res["ok"] is True
        override_path = Path(open_res["path"])
        assert override_path == tmp_path / "locales" / "ru.json"
        assert override_path.exists()
        assert popen_mock.called

    custom = json.loads(override_path.read_text(encoding="utf-8"))
    custom["nav.overview"] = "Мой Обзор"
    override_path.write_text(json.dumps(custom, ensure_ascii=False, indent=2), encoding="utf-8")

    # Force mtime bump in case filesystem granularity is coarse
    i18n._BUNDLE_CACHE.clear()
    r_ru_custom = client.get("/api/i18n").json()
    assert r_ru_custom["strings"]["nav.overview"] == "Мой Обзор"
    assert r_ru_custom["strings"]["nav.coach"] == "Коуч"
