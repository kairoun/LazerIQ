from __future__ import annotations

import json
import locale
import os
import shutil
import subprocess
import sys
import threading
from pathlib import Path
from typing import Any

from .platform_utils import IS_WINDOWS, clean_subprocess_env, popen_detached_kwargs
from .settings import DATA_DIR, PROJECT_ROOT, get_settings

SUPPORTED_LANGUAGES: tuple[str, ...] = ("en", "ru")
BUNDLED_LOCALES_DIR = PROJECT_ROOT / "locales"
USER_LOCALES_DIR = DATA_DIR / "locales"

_CACHE_LOCK = threading.Lock()
_BUNDLE_CACHE: dict[str, tuple[tuple[float, ...], dict[str, str]]] = {}


def is_packaged_runtime() -> bool:
    return bool(
        os.environ.get("APPIMAGE")
        or os.environ.get("LAZERIQ_PACKAGED") == "1"
        or getattr(sys, "frozen", False)
    )


def detect_system_language() -> str:
    """Detect OS UI language on Linux and Windows. Returns 'ru' for Russian locales, otherwise 'en'."""
    if IS_WINDOWS:
        try:
            import ctypes

            lang_id = int(ctypes.windll.kernel32.GetUserDefaultUILanguage())
            # Windows primary language ID 0x19 == LANG_RUSSIAN (0x0419 ru-RU)
            if (lang_id & 0x3FF) == 0x19:
                return "ru"
        except Exception:
            pass
        try:
            loc = locale.getlocale()[0] or ""
            if loc.lower().startswith(("ru", "russian")):
                return "ru"
        except Exception:
            pass
        return "en"

    # Linux / POSIX standard precedence: LC_ALL > LC_MESSAGES > LANG > LANGUAGE
    for var in ("LC_ALL", "LC_MESSAGES", "LANG", "LANGUAGE"):
        val = (os.environ.get(var) or "").strip()
        if not val:
            continue
        first = val.split(":", 1)[0].strip().lower()
        if first in ("c", "posix"):
            return "en"
        if first.startswith("ru"):
            return "ru"
        return "en"

    try:
        loc = locale.getlocale()[0] or ""
        if loc.lower().startswith(("ru", "russian")):
            return "ru"
    except Exception:
        pass
    return "en"


def get_configured_language() -> str:
    """Return user's saved language preference: 'auto' | 'en' | 'ru'."""
    try:
        ui = get_settings().get("ui") or {}
        val = str(ui.get("language") or "auto").strip().lower()
        if val in ("auto", *SUPPORTED_LANGUAGES):
            return val
    except Exception:
        pass
    return "auto"


def get_active_language() -> str:
    """Resolve effective active language ('en' or 'ru')."""
    cfg = get_configured_language()
    if cfg in SUPPORTED_LANGUAGES:
        return cfg
    return detect_system_language()


def _safe_read_json(path: Path) -> dict[str, str]:
    if not path.is_file():
        return {}
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
        if isinstance(raw, dict):
            return {str(k): str(v) for k, v in raw.items() if isinstance(v, (str, int, float))}
    except Exception:
        pass
    return {}


def _file_mtime(path: Path) -> float:
    try:
        return path.stat().st_mtime if path.is_file() else 0.0
    except OSError:
        return 0.0


def get_bundle(lang: str | None = None) -> dict[str, str]:
    """Return full flat key->text bundle for `lang`, live-reloading whenever locale JSON files change.

    Merge order (later overrides earlier):
      1. Bundled locales/en.json (authoritative English fallback)
      2. Bundled locales/<lang>.json (if lang != 'en')
      3. User override <DATA_DIR>/locales/<lang>.json (if exists)
    """
    code = (lang or get_active_language()).strip().lower()
    if code not in SUPPORTED_LANGUAGES:
        code = "en"

    en_bundled = BUNDLED_LOCALES_DIR / "en.json"
    lang_bundled = BUNDLED_LOCALES_DIR / f"{code}.json"
    lang_user = USER_LOCALES_DIR / f"{code}.json"
    sig = (_file_mtime(en_bundled), _file_mtime(lang_bundled), _file_mtime(lang_user))

    with _CACHE_LOCK:
        cached = _BUNDLE_CACHE.get(code)
        if cached and cached[0] == sig:
            return cached[1]

    merged: dict[str, str] = {}
    merged.update(_safe_read_json(en_bundled))
    if code != "en":
        merged.update(_safe_read_json(lang_bundled))
    if lang_user.is_file():
        merged.update(_safe_read_json(lang_user))

    with _CACHE_LOCK:
        _BUNDLE_CACHE[code] = (sig, merged)
    return merged


def invalidate_cache() -> None:
    with _CACHE_LOCK:
        _BUNDLE_CACHE.clear()


class _SafeDict(dict[str, Any]):
    def __missing__(self, key: str) -> str:
        return "{" + key + "}"


def t(key: str, lang: str | None = None, **kwargs: Any) -> str:
    """Translate `key` into the active (or given) language with safe `{placeholder}` formatting."""
    bundle = get_bundle(lang)
    tmpl = bundle.get(key)
    if tmpl is None:
        tmpl = get_bundle("en").get(key, key)
    if not kwargs:
        return tmpl
    try:
        return tmpl.format_map(_SafeDict(**kwargs))
    except Exception:
        return tmpl


def plural_misses(n: int, lang: str | None = None) -> str:
    """Format miss count with native pluralization for English and Russian."""
    code = (lang or get_active_language()).strip().lower()
    n_abs = abs(int(n))
    if code == "ru":
        mod10, mod100 = n_abs % 10, n_abs % 100
        if mod10 == 1 and mod100 != 11:
            return t("plural.miss_one", lang="ru", n=n_abs)
        if 2 <= mod10 <= 4 and not (12 <= mod100 <= 14):
            return t("plural.miss_few", lang="ru", n=n_abs)
        return t("plural.miss_many", lang="ru", n=n_abs)
    if n_abs == 1:
        return t("plural.miss_one", lang="en", n=n_abs)
    return t("plural.miss_other", lang="en", n=n_abs)


def get_editable_locale_path(lang: str = "ru") -> Path:
    """Return the path the user should edit to customize translations.

    - In source / manual builds: `<PROJECT_ROOT>/locales/<lang>.json` (directly writable)
    - In packaged builds (AppImage / Windows): `<DATA_DIR>/locales/<lang>.json` (writable user override)
    """
    code = lang if lang in SUPPORTED_LANGUAGES else "ru"
    if not is_packaged_runtime():
        return BUNDLED_LOCALES_DIR / f"{code}.json"
    return USER_LOCALES_DIR / f"{code}.json"


def ensure_user_locale_file(lang: str = "ru") -> Path:
    """Ensure the editable locale JSON file exists (copying bundled template into DATA_DIR when packaged)."""
    code = lang if lang in SUPPORTED_LANGUAGES else "ru"
    target = get_editable_locale_path(code)
    if target.is_file():
        return target
    src = BUNDLED_LOCALES_DIR / f"{code}.json"
    target.parent.mkdir(parents=True, exist_ok=True)
    if src.is_file():
        shutil.copy2(src, target)
    else:
        target.write_text("{}\n", encoding="utf-8")
    invalidate_cache()
    return target


def get_locale_info() -> dict[str, Any]:
    configured = get_configured_language()
    detected = detect_system_language()
    active = detected if configured == "auto" else configured
    editable_ru = get_editable_locale_path("ru")
    user_ru = USER_LOCALES_DIR / "ru.json"
    return {
        "configured": configured,
        "detected": detected,
        "active": active,
        "supported": list(SUPPORTED_LANGUAGES),
        "packaged": is_packaged_runtime(),
        "editable_ru_path": str(editable_ru),
        "user_override_ru_path": str(user_ru),
        "user_override_exists": user_ru.is_file(),
    }


def open_locale_file(lang: str = "ru") -> dict[str, Any]:
    """Ensure editable locale file exists and open it in the user's OS default editor."""
    path = ensure_user_locale_file(lang)
    opened = False
    try:
        if IS_WINDOWS:
            os.startfile(str(path))  # type: ignore[attr-defined]
            opened = True
        elif sys.platform == "darwin":
            subprocess.Popen(["open", str(path)], **popen_detached_kwargs())
            opened = True
        elif shutil.which("xdg-open"):
            subprocess.Popen(
                ["xdg-open", str(path)],
                env=clean_subprocess_env(),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                **popen_detached_kwargs(),
            )
            opened = True
    except Exception:
        opened = False
    return {"ok": True, "path": str(path), "opened": opened}
