from __future__ import annotations

import copy
import html
import json
import os
import re
import shlex
import shutil
import sqlite3
import sys
import threading
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

PROJECT_ROOT = Path(__file__).resolve().parent.parent


def resolve_data_dir() -> Path:
    """Use writable per-user data dir when packaged (AppImage / Windows), or ./data in source mode."""
    env_data = os.environ.get("OSU_COACH_DATA_DIR") or os.environ.get("LAZERIQ_DATA_DIR")
    if env_data:
        return Path(env_data).expanduser()
    if os.environ.get("APPIMAGE"):
        xdg_data = Path(os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share"))
        return xdg_data / "lazeriq" / "data"
    if sys.platform == "win32" and (os.environ.get("LAZERIQ_PACKAGED") == "1" or getattr(sys, "frozen", False)):
        local_app = Path(os.environ.get("LOCALAPPDATA") or (Path.home() / "AppData" / "Local"))
        return local_app / "LAZERIQ" / "data"
    return PROJECT_ROOT / "data"


DATA_DIR = resolve_data_dir()
SETTINGS_PATH = Path(os.environ.get("OSU_COACH_SETTINGS", str(DATA_DIR / "settings.json")))
DB_PATH = Path(os.environ.get("OSU_COACH_DB", str(DATA_DIR / "osu_coach.db")))

_LOCK = threading.Lock()
_CACHE: dict[str, Any] | None = None


def detect_osu_dir() -> str:
    """Auto-detect osu!lazer data directory across standard Windows / Linux / Flatpak / macOS locations."""
    candidates: list[Path] = []
    env_dir = os.environ.get("OSU_LAZER_DIR")
    if env_dir:
        candidates.append(Path(env_dir).expanduser())
    home = Path.home()
    if sys.platform == "win32":
        appdata = os.environ.get("APPDATA")
        local_appdata = os.environ.get("LOCALAPPDATA")
        if appdata:
            candidates.append(Path(appdata) / "osu")
        candidates.append(home / "AppData" / "Roaming" / "osu")
        if local_appdata:
            candidates.append(Path(local_appdata) / "osu")
    else:
        candidates.extend([
            home / ".local" / "share" / "osu",
            home / ".var" / "app" / "sh.ppy.osu" / "data" / "osu",
            home / "Library" / "Application Support" / "osu",
        ])
        appdata = os.environ.get("APPDATA")
        if appdata:
            candidates.append(Path(appdata) / "osu")

    for p in candidates:
        if (p / "client.realm").exists():
            return str(p)
    for p in candidates:
        if p.exists():
            return str(p)
    if sys.platform == "win32":
        appdata = os.environ.get("APPDATA")
        return str((Path(appdata) / "osu") if appdata else (home / "AppData" / "Roaming" / "osu"))
    return str(home / ".local" / "share" / "osu")


_ENV_VAR_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_]*=(.*)$")
_DESKTOP_PLACEHOLDERS = {"%u", "%U", "%f", "%F", "%i", "%c", "%k"}


def parse_launcher_command(cmd_str: str) -> tuple[dict[str, str], list[str], str | None]:
    """Parse a launcher command that may contain leading `/usr/bin/env`, `KEY=VALUE` env vars,
    `~` home paths, Windows backslash paths, or `.desktop` Exec placeholders (%u/%f).

    Returns (extra_env, argv, resolved_exe_path_or_none).
    """
    raw = (cmd_str or "").strip()
    if not raw:
        return {}, [], None
    if raw.lower() == "auto" and sys.platform == "win32":
        return {}, ["auto"], "auto"
    # Direct existing file path (important on Windows when path contains spaces without quotes!)
    expanded_whole = os.path.expanduser(raw.strip('"').strip("'"))
    if os.path.isfile(expanded_whole):
        return {}, [expanded_whole], expanded_whole
    try:
        tokens = shlex.split(raw, posix=(sys.platform != "win32"))
        if sys.platform == "win32":
            tokens = [t.strip('"').strip("'") for t in tokens]
    except ValueError:
        tokens = raw.split()

    tokens = [t for t in tokens if t not in _DESKTOP_PLACEHOLDERS]
    if not tokens:
        return {}, [], None

    extra_env: dict[str, str] = {}
    idx = 0
    # Strip leading `env` or `/usr/bin/env`
    if idx < len(tokens) and os.path.basename(tokens[idx]) == "env":
        idx += 1
        while idx < len(tokens) and tokens[idx].startswith("-"):
            idx += 1

    # Collect leading KEY=VALUE environment assignments (e.g. PIPEWIRE_LATENCY=32/44100)
    while idx < len(tokens):
        m = _ENV_VAR_RE.match(tokens[idx])
        if not m:
            break
        k, v = tokens[idx].split("=", 1)
        extra_env[k] = v
        idx += 1

    rest = tokens[idx:]
    if not rest:
        return extra_env, [], None

    exe_raw = os.path.expanduser(rest[0])
    args = [os.path.expanduser(a) if a.startswith("~/") else a for a in rest[1:]]
    resolved: str | None = None
    if os.path.isfile(exe_raw):
        resolved = exe_raw
    else:
        resolved = shutil.which(exe_raw)

    return extra_env, [resolved or exe_raw, *args], resolved


_NON_LAZER_TOKENS = (
    "osu-coach",
    "lazeriq",
    "realmbridge",
    "wine",
    "winello",
    "stable",
    "osu!.exe",
    "start.exe",
    "osu-handler",
    "proton",
    "lutris",
    "bottles",
)


def _detect_launcher_from_proc() -> str | None:
    """If native osu!lazer is currently running, recover its exact executable / AppImage path from /proc."""
    proc_root = Path("/proc")
    if not proc_root.exists():
        return None
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            raw_cmd = (entry / "cmdline").read_bytes()
            if not raw_cmd:
                continue
            parts = [p.decode("utf-8", errors="ignore") for p in raw_cmd.split(b"\x00") if p]
            if not parts:
                continue
            joined = " ".join(parts).lower()
            if any(bad in joined for bad in _NON_LAZER_TOKENS):
                continue
            if "osu.appimage" in joined or "osu-lazer" in joined or "/osu!" in joined or os.path.basename(parts[0]).lower() in ("osu!", "osu-lazer"):
                # Prefer APPIMAGE env var for mounted AppImages so we don't capture temporary /tmp/.mount_... paths
                try:
                    env_bytes = (entry / "environ").read_bytes()
                    for item in env_bytes.split(b"\x00"):
                        if item.startswith(b"APPIMAGE="):
                            ap = item.split(b"=", 1)[1].decode("utf-8", errors="ignore").strip()
                            if ap and os.path.isfile(ap):
                                return ap
                except Exception:
                    pass
                cand = parts[0]
                if os.path.isfile(cand) and "/tmp/.mount_" not in cand:
                    return cand
        except Exception:
            continue
    return None


def _detect_launcher_from_desktop_files() -> str | None:
    """Scan user and system .desktop entries strictly for osu!lazer (ignoring osu!stable/wine/handlers)."""
    home = Path.home()
    dirs = (
        (home / ".local" / "share" / "applications", True),
        (Path("/usr/local/share/applications"), False),
        (Path("/usr/share/applications"), False),
    )
    candidates: list[tuple[int, str]] = []
    for d, is_user in dirs:
        if not d.exists():
            continue
        try:
            for fp in sorted(d.glob("*.desktop")):
                fname = fp.name.lower()
                if "osu" not in fname:
                    continue
                if any(bad in fname for bad in _NON_LAZER_TOKENS) or "handler" in fname:
                    continue
                text = fp.read_text(encoding="utf-8", errors="ignore")
                name_val = ""
                exec_val = ""
                for line in text.splitlines():
                    if line.startswith("Name=") and not name_val:
                        name_val = line.split("=", 1)[1].strip()
                    elif line.startswith("Exec=") and not exec_val:
                        exec_val = line.split("=", 1)[1].strip()
                if not exec_val:
                    continue
                combined = f"{fname} {name_val} {exec_val}".lower()
                if any(bad in combined for bad in _NON_LAZER_TOKENS):
                    continue
                try:
                    clean_tokens = [t for t in shlex.split(exec_val) if t not in _DESKTOP_PLACEHOLDERS]
                except ValueError:
                    clean_tokens = [t for t in exec_val.split() if t not in _DESKTOP_PLACEHOLDERS]
                clean_cmd = shlex.join(clean_tokens)
                _, _, resolved = parse_launcher_command(clean_cmd)
                if not resolved:
                    continue
                # Score: strongly prefer explicit osu!lazer / osu.AppImage / sh.ppy.osu entries; user overrides system
                score = 0
                if "lazer" in combined or "osu.appimage" in combined or "sh.ppy.osu" in combined:
                    score += 100
                elif ".appimage" in combined:
                    score += 60
                else:
                    # Unknown generic "osu" desktop entry without lazer/AppImage signal -> skip to avoid stable
                    continue
                if is_user:
                    score += 20
                candidates.append((score, clean_cmd))
        except Exception:
            continue

    if not candidates:
        return None
    candidates.sort(key=lambda x: x[0], reverse=True)
    return candidates[0][1]


def _detect_windows_osu_launcher() -> str:
    """Auto-detect osu!lazer executable on Windows 10/11 (falling back to native URI/file 'auto' handler)."""
    home = Path.home()
    local_app = Path(os.environ.get("LOCALAPPDATA") or (home / "AppData" / "Local"))
    prog_files = Path(os.environ.get("PROGRAMFILES") or r"C:\Program Files")
    candidates = [
        local_app / "osulazer" / "current" / "osu!.exe",
        local_app / "osulazer" / "osu!.exe",
        prog_files / "osu!lazer" / "osu!.exe",
        prog_files / "osu!" / "osu!.exe",
    ]
    for p in candidates:
        if p.is_file():
            return str(p)
    found = shutil.which("osu!.exe")
    if found and "lazer" in found.lower():
        return found
    return "auto"


def detect_osu_launcher() -> str:
    """Auto-detect command or executable used to open native osu!lazer (never osu!stable/wine)."""
    if sys.platform == "win32":
        return _detect_windows_osu_launcher()

    # 1. Running native osu!lazer process (exact AppImage / binary path)
    from_proc = _detect_launcher_from_proc()
    if from_proc:
        return from_proc

    # 2. Explicit osu!lazer / osu.AppImage .desktop entry (preserves custom env vars like PIPEWIRE_LATENCY=...)
    from_desktop = _detect_launcher_from_desktop_files()
    if from_desktop:
        return from_desktop

    # 3. Direct PATH binary (`osu-lazer`)
    found = shutil.which("osu-lazer")
    if found:
        return found

    # 4. Common AppImage locations
    home = Path.home()
    for p in (
        Path("/usr/bin/osu-lazer"),
        home / ".local" / "bin" / "osu.AppImage",
        home / "Applications" / "osu.AppImage",
        home / "Downloads" / "osu.AppImage",
        home / "Games" / "osu.AppImage",
        home / "osu" / "osu.AppImage",
        home / "osu.AppImage",
    ):
        if p.exists():
            return str(p)

    # 5. Flatpak check
    if shutil.which("flatpak"):
        for fp_root in (Path("/var/lib/flatpak/app/sh.ppy.osu"), home / ".local/share/flatpak/app/sh.ppy.osu"):
            if fp_root.exists():
                return "flatpak run sh.ppy.osu"
    return "osu-lazer"


def _detect_profile_from_existing_db() -> tuple[int, str]:
    """If upgrading an existing installation, recover user_id & username from SQLite."""
    env_uid = os.environ.get("OSU_USER_ID")
    if env_uid and env_uid.isdigit():
        return int(env_uid), ""
    if DB_PATH.exists():
        try:
            conn = sqlite3.connect(str(DB_PATH))
            conn.row_factory = sqlite3.Row
            row = conn.execute(
                "SELECT user_id, username FROM profile_snapshots ORDER BY fetched_at DESC LIMIT 1"
            ).fetchone()
            conn.close()
            if row and row["user_id"]:
                return int(row["user_id"]), str(row["username"] or "")
        except Exception:
            pass
    return 0, ""


def default_settings() -> dict[str, Any]:
    uid, uname = _detect_profile_from_existing_db()
    return {
        "profile": {
            "user_id": uid,
            "username": uname,
            "online_sync": True,
        },
        "paths": {
            "osu_dir": detect_osu_dir(),
            "osu_launcher": detect_osu_launcher(),
        },
        "workout": {
            "ar_min": None,
            "ar_max": None,
            "cs_min": None,
            "cs_max": None,
            "bpm_min": None,
            "bpm_max": None,
            "len_min_sec": None,
            "len_max_sec": None,
            "sr_offset": 0.0,
            "fresh_days": 5,
            "excluded_collections": [],
            "export_collection_name": "*coach/today",
            "warn_ar_below": 9.0,
            "warn_cs_above": 5.0,
            "warn_cs_below": 3.0,
            "challenge_mode": "auto",  # "relaxed" | "auto" | "strict"
        },
        "live": {
            "session_gap_minutes": 35,
            "mindblock_retries": 4,
            "fatigue_mode": "auto",  # "auto" | "manual"
            "fatigue_minutes": 90,
            "alert_mindblock": True,
            "alert_tilt": True,
            "alert_fatigue": True,
        },
        "service": {
            "web_port": int(os.environ.get("OSU_COACH_PORT", "8765")),
            "tosu_port": int(os.environ.get("TOSU_PORT", "24050")),
            "tosu_autostart": True,
        },
        "player": {
            "skin_id": "builtin",
            "bg_dim": 82,
            "cursor_size": 1.0,
            "cursor_trail": True,
            "cursor_expand": True,
            "follow_points": True,
            "snaking_sliders": True,
            "hit_lighting": True,
            "coach_overlay": True,
            "default_speed": 0.5,
            "music_volume": 45,
            "hitsound_volume": 65,
            "audio_offset_ms": 0,
        },
        "onboarding": {
            "completed": False,
            "version": 1,
        },
        "ui": {
            "language": "auto",  # "auto" | "en" | "ru"
        },
    }


def _opt_float(val: Any, lo: float, hi: float) -> float | None:
    if val is None or val == "":
        return None
    try:
        v = float(val)
        return round(max(lo, min(hi, v)), 2)
    except (TypeError, ValueError):
        return None


def _opt_int(val: Any, lo: int, hi: int) -> int | None:
    if val is None or val == "":
        return None
    try:
        v = int(round(float(val)))
        return max(lo, min(hi, v))
    except (TypeError, ValueError):
        return None


def _clamp_int(val: Any, default: int, lo: int, hi: int) -> int:
    try:
        return max(lo, min(hi, int(round(float(val)))))
    except (TypeError, ValueError):
        return default


def _clamp_float(val: Any, default: float, lo: float, hi: float) -> float:
    try:
        return round(max(lo, min(hi, float(val))), 2)
    except (TypeError, ValueError):
        return default


def sanitize_settings(raw: dict[str, Any], base: dict[str, Any] | None = None) -> dict[str, Any]:
    """Deep-merge & validate settings against defaults."""
    out = copy.deepcopy(base if base is not None else default_settings())
    if not isinstance(raw, dict):
        return out

    p = raw.get("profile")
    if isinstance(p, dict):
        if "user_id" in p:
            out["profile"]["user_id"] = _clamp_int(p["user_id"], out["profile"]["user_id"], 0, 999_999_999)
        if "username" in p:
            out["profile"]["username"] = str(p["username"] or "").strip()[:64]
        if "online_sync" in p:
            out["profile"]["online_sync"] = bool(p["online_sync"])

    pa = raw.get("paths")
    if isinstance(pa, dict):
        if "osu_dir" in pa and str(pa["osu_dir"] or "").strip():
            out["paths"]["osu_dir"] = str(Path(str(pa["osu_dir"]).strip()).expanduser())
        if "osu_launcher" in pa:
            out["paths"]["osu_launcher"] = str(pa["osu_launcher"] or "").strip() or detect_osu_launcher()

    w = raw.get("workout")
    if isinstance(w, dict):
        if "ar_min" in w:
            out["workout"]["ar_min"] = _opt_float(w["ar_min"], 0.0, 11.0)
        if "ar_max" in w:
            out["workout"]["ar_max"] = _opt_float(w["ar_max"], 0.0, 11.0)
        if "cs_min" in w:
            out["workout"]["cs_min"] = _opt_float(w["cs_min"], 0.0, 10.0)
        if "cs_max" in w:
            out["workout"]["cs_max"] = _opt_float(w["cs_max"], 0.0, 10.0)
        if "bpm_min" in w:
            out["workout"]["bpm_min"] = _opt_int(w["bpm_min"], 40, 400)
        if "bpm_max" in w:
            out["workout"]["bpm_max"] = _opt_int(w["bpm_max"], 40, 400)
        if "len_min_sec" in w:
            out["workout"]["len_min_sec"] = _opt_int(w["len_min_sec"], 15, 1800)
        if "len_max_sec" in w:
            out["workout"]["len_max_sec"] = _opt_int(w["len_max_sec"], 30, 3600)
        if "sr_offset" in w:
            out["workout"]["sr_offset"] = _clamp_float(w["sr_offset"], 0.0, -2.0, 2.0)
        if "fresh_days" in w:
            out["workout"]["fresh_days"] = _clamp_int(w["fresh_days"], 5, 0, 90)
        if "excluded_collections" in w and isinstance(w["excluded_collections"], list):
            out["workout"]["excluded_collections"] = [str(x) for x in w["excluded_collections"] if x]
        if "export_collection_name" in w:
            name = str(w["export_collection_name"] or "").strip()
            out["workout"]["export_collection_name"] = name[:64] if name else "*coach/today"
        if "warn_ar_below" in w:
            out["workout"]["warn_ar_below"] = _opt_float(w["warn_ar_below"], 0.0, 11.0)
        if "warn_cs_above" in w:
            out["workout"]["warn_cs_above"] = _opt_float(w["warn_cs_above"], 0.0, 10.0)
        if "warn_cs_below" in w:
            out["workout"]["warn_cs_below"] = _opt_float(w["warn_cs_below"], 0.0, 10.0)
        if "challenge_mode" in w and w["challenge_mode"] in ("relaxed", "auto", "strict"):
            out["workout"]["challenge_mode"] = w["challenge_mode"]

    lv = raw.get("live")
    if isinstance(lv, dict):
        if "session_gap_minutes" in lv:
            out["live"]["session_gap_minutes"] = _clamp_int(lv["session_gap_minutes"], 35, 10, 180)
        if "mindblock_retries" in lv:
            out["live"]["mindblock_retries"] = _clamp_int(lv["mindblock_retries"], 4, 2, 20)
        if "fatigue_mode" in lv and lv["fatigue_mode"] in ("auto", "manual"):
            out["live"]["fatigue_mode"] = lv["fatigue_mode"]
        if "fatigue_minutes" in lv:
            out["live"]["fatigue_minutes"] = _clamp_int(lv["fatigue_minutes"], 90, 20, 300)
        for flag in ("alert_mindblock", "alert_tilt", "alert_fatigue"):
            if flag in lv:
                out["live"][flag] = bool(lv[flag])

    sv = raw.get("service")
    if isinstance(sv, dict):
        if "web_port" in sv:
            out["service"]["web_port"] = _clamp_int(sv["web_port"], 8765, 1024, 65535)
        if "tosu_port" in sv:
            out["service"]["tosu_port"] = _clamp_int(sv["tosu_port"], 24050, 1024, 65535)
        if "tosu_autostart" in sv:
            out["service"]["tosu_autostart"] = bool(sv["tosu_autostart"])

    pl = raw.get("player")
    if isinstance(pl, dict):
        if "skin_id" in pl:
            out["player"]["skin_id"] = str(pl["skin_id"] or "builtin").strip()[:120] or "builtin"
        if "bg_dim" in pl:
            out["player"]["bg_dim"] = _clamp_int(pl["bg_dim"], 82, 0, 100)
        if "cursor_size" in pl:
            out["player"]["cursor_size"] = _clamp_float(pl["cursor_size"], 1.0, 0.4, 2.2)
        if "default_speed" in pl:
            sp = _clamp_float(pl["default_speed"], 0.5, 0.25, 1.5)
            out["player"]["default_speed"] = sp
        if "music_volume" in pl:
            out["player"]["music_volume"] = _clamp_int(pl["music_volume"], 45, 0, 100)
        if "hitsound_volume" in pl:
            out["player"]["hitsound_volume"] = _clamp_int(pl["hitsound_volume"], 65, 0, 100)
        if "audio_offset_ms" in pl:
            out["player"]["audio_offset_ms"] = _clamp_int(pl["audio_offset_ms"], 0, -250, 250)
        for flag in ("cursor_trail", "cursor_expand", "follow_points", "snaking_sliders", "hit_lighting", "coach_overlay"):
            if flag in pl:
                out["player"][flag] = bool(pl[flag])

    ob = raw.get("onboarding")
    if isinstance(ob, dict):
        if "completed" in ob:
            out["onboarding"]["completed"] = bool(ob["completed"])
        if "version" in ob:
            out["onboarding"]["version"] = _clamp_int(ob["version"], 1, 1, 100)

    ui = raw.get("ui")
    if isinstance(ui, dict):
        if "language" in ui:
            lang_val = str(ui["language"] or "auto").strip().lower()
            if lang_val in ("auto", "en", "ru"):
                out["ui"]["language"] = lang_val

    return out


def _write_settings_file(data: dict[str, Any], path: Path | None = None) -> None:
    p = path if path is not None else SETTINGS_PATH
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(data, ensure_ascii=False, indent=2), encoding="utf-8")
    os.replace(tmp, p)


def get_settings(path: Path | None = None) -> dict[str, Any]:
    global _CACHE
    p = path if path is not None else SETTINGS_PATH
    with _LOCK:
        if p == SETTINGS_PATH and _CACHE is not None:
            return copy.deepcopy(_CACHE)
        if p.exists():
            try:
                loaded = json.loads(p.read_text(encoding="utf-8"))
                cfg = sanitize_settings(loaded)
            except Exception:
                cfg = default_settings()
        else:
            cfg = default_settings()
            try:
                _write_settings_file(cfg, p)
            except Exception:
                pass
        if p == SETTINGS_PATH:
            _CACHE = copy.deepcopy(cfg)
        return copy.deepcopy(cfg)


def save_settings(patch: dict[str, Any], path: Path | None = None) -> dict[str, Any]:
    global _CACHE
    p = path if path is not None else SETTINGS_PATH
    current = get_settings(p)
    merged = sanitize_settings(patch, base=current)
    with _LOCK:
        _write_settings_file(merged, p)
        if p == SETTINGS_PATH:
            _CACHE = copy.deepcopy(merged)
    return copy.deepcopy(merged)


def reset_settings(path: Path | None = None) -> dict[str, Any]:
    global _CACHE
    p = path if path is not None else SETTINGS_PATH
    fresh = default_settings()
    with _LOCK:
        _write_settings_file(fresh, p)
        if p == SETTINGS_PATH:
            _CACHE = copy.deepcopy(fresh)
    return copy.deepcopy(fresh)


def invalidate_cache() -> None:
    global _CACHE
    with _LOCK:
        _CACHE = None


# ---------- DYNAMIC ACCESSORS ----------
def get_osu_dir() -> Path:
    return Path(get_settings()["paths"]["osu_dir"]).expanduser()


def get_osu_files_dir() -> Path:
    return get_osu_dir() / "files"


def get_client_realm_path() -> Path:
    return get_osu_dir() / "client.realm"


def get_osu_launcher() -> str:
    return str(get_settings()["paths"]["osu_launcher"] or detect_osu_launcher())


def get_user_id() -> int:
    return int(get_settings()["profile"]["user_id"] or 0)


def get_username() -> str:
    return str(get_settings()["profile"]["username"] or "")


def get_online_sync_enabled() -> bool:
    return bool(get_settings()["profile"]["online_sync"])


def get_session_gap_minutes() -> int:
    return int(get_settings()["live"]["session_gap_minutes"])


def get_tosu_port() -> int:
    return int(get_settings()["service"]["tosu_port"])


def get_web_port() -> int:
    return int(get_settings()["service"]["web_port"])


def validate_environment(settings: dict[str, Any] | None = None) -> dict[str, Any]:
    """Return live status of osu!lazer directory, client.realm, and launcher binary."""
    cfg = settings or get_settings()
    osu_dir = Path(cfg["paths"]["osu_dir"]).expanduser()
    realm_path = osu_dir / "client.realm"
    files_dir = osu_dir / "files"

    launcher_cmd = str(cfg["paths"]["osu_launcher"] or "").strip()
    _, _, resolved_bin = parse_launcher_command(launcher_cmd)
    launcher_ok = bool(resolved_bin) or (sys.platform == "win32" and (not launcher_cmd or launcher_cmd.lower() == "auto"))

    return {
        "platform": "windows" if sys.platform == "win32" else "linux",
        "osu_dir_exists": osu_dir.exists(),
        "realm_exists": realm_path.exists(),
        "realm_size_mb": round(realm_path.stat().st_size / (1024 * 1024), 1) if realm_path.exists() else 0.0,
        "files_dir_exists": files_dir.exists(),
        "launcher_ok": launcher_ok,
        "launcher_cmd": launcher_cmd,
    }


def resolve_osu_profile(raw_input: str, timeout: int = 10) -> dict[str, Any]:
    """Resolve an osu! user ID, username, or profile URL via osu.ppy.sh without requiring API OAuth."""
    from . import i18n

    s = (raw_input or "").strip()
    if not s:
        return {"ok": False, "error": i18n.t("be.settings.empty_query")}

    # Extract identifier from URL like https://osu.ppy.sh/users/8874346/osu
    m = re.search(r"osu\.ppy\.sh/users/([^/?#]+)", s, re.IGNORECASE)
    token = m.group(1) if m else s
    token = urllib.parse.quote(token, safe="")

    url = f"https://osu.ppy.sh/users/{token}/osu"
    req = urllib.request.Request(
        url,
        headers={
            "User-Agent": "Mozilla/5.0 (X11; Linux x86_64) osu-coach/3.0",
            "Accept-Language": "en-US,en;q=0.9",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8", errors="replace")
    except Exception as exc:
        return {"ok": False, "error": i18n.t("be.settings.fetch_err", err=exc)}

    u: dict[str, Any] | None = None
    dm = re.search(r'data-initial-data="([^"]+)"', body)
    if dm:
        try:
            raw = json.loads(html.unescape(dm.group(1)))
            cand = raw.get("user", raw) if isinstance(raw, dict) else None
            if isinstance(cand, dict) and cand.get("id"):
                u = cand
        except Exception:
            u = None

    if not u:
        um = re.search(r'<script id="json-user" type="application/json">\s*(.*?)\s*</script>', body, re.S)
        if um:
            try:
                cand = json.loads(html.unescape(um.group(1)))
                if isinstance(cand, dict) and cand.get("id"):
                    u = cand
            except Exception:
                u = None

    if not u:
        return {"ok": False, "error": i18n.t("be.settings.not_found")}

    stats = u.get("statistics") or {}
    return {
        "ok": True,
        "user_id": int(u.get("id", 0)),
        "username": str(u.get("username", "")),
        "country_code": str(u.get("country_code", "")),
        "pp": round(float(stats.get("pp") or 0.0), 1),
        "global_rank": int(stats.get("global_rank") or 0),
        "country_rank": int(stats.get("country_rank") or 0),
    }
