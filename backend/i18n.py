from __future__ import annotations

import json
import locale
import os
import threading
from pathlib import Path
from typing import Any

from .platform_utils import IS_WINDOWS
from .settings import PROJECT_ROOT, get_settings

SUPPORTED_LANGUAGES: tuple[str, ...] = ("en", "ru")
BUNDLED_LOCALES_DIR = PROJECT_ROOT / "locales"

_CACHE_LOCK = threading.Lock()
_BUNDLE_CACHE: dict[str, tuple[tuple[float, ...], dict[str, str]]] = {}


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
    """Return full flat key->text bundle for `lang`, live-reloading when bundled JSON files change during dev.

    Merge order (later overrides earlier):
      1. locales/en.json (authoritative English fallback)
      2. locales/<lang>.json (if lang != 'en')
    """
    code = (lang or get_active_language()).strip().lower()
    if code not in SUPPORTED_LANGUAGES:
        code = "en"

    en_bundled = BUNDLED_LOCALES_DIR / "en.json"
    lang_bundled = BUNDLED_LOCALES_DIR / f"{code}.json"
    sig = (_file_mtime(en_bundled), _file_mtime(lang_bundled))

    with _CACHE_LOCK:
        cached = _BUNDLE_CACHE.get(code)
        if cached and cached[0] == sig:
            return cached[1]

    merged: dict[str, str] = {}
    merged.update(_safe_read_json(en_bundled))
    if code != "en":
        merged.update(_safe_read_json(lang_bundled))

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


def get_locale_info() -> dict[str, Any]:
    configured = get_configured_language()
    detected = detect_system_language()
    active = detected if configured == "auto" else configured
    return {
        "configured": configured,
        "detected": detected,
        "active": active,
        "supported": list(SUPPORTED_LANGUAGES),
    }
