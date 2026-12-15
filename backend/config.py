from __future__ import annotations

import os
from pathlib import Path

from . import settings as _settings
from .platform_utils import IS_WINDOWS

PROJECT_ROOT = _settings.PROJECT_ROOT
DATA_DIR = _settings.DATA_DIR
DB_PATH = _settings.DB_PATH

def _resolve_realm_bridge() -> Path:
    env_bin = os.environ.get("OSU_COACH_REALM_BRIDGE") or os.environ.get("LAZERIQ_REALM_BRIDGE")
    if env_bin:
        return Path(env_bin).expanduser()
    exe_name = "RealmBridge.exe" if IS_WINDOWS else "RealmBridge"
    for cand in (
        PROJECT_ROOT / "realm_bridge" / "bin" / "Release" / "net10.0" / exe_name,
        PROJECT_ROOT / "realm_bridge" / "publish" / exe_name,
        PROJECT_ROOT / "bin" / exe_name,
        PROJECT_ROOT / "bin" / "realm_bridge" / exe_name,
    ):
        if cand.exists():
            return cand
    return PROJECT_ROOT / "realm_bridge" / "bin" / "Release" / "net10.0" / exe_name


REALM_BRIDGE_BIN = _resolve_realm_bridge()
FRONTEND_DIR = PROJECT_ROOT / "frontend"

HOST = os.environ.get("OSU_COACH_HOST", "127.0.0.1")

# Dynamic defaults (kept for backward compatibility with scripts/tests)
OSU_DIR = _settings.get_osu_dir()
OSU_FILES_DIR = _settings.get_osu_files_dir()
CLIENT_REALM_PATH = _settings.get_client_realm_path()
DEFAULT_USER_ID = _settings.get_user_id()
SESSION_GAP_MINUTES = _settings.get_session_gap_minutes()
PORT = _settings.get_web_port()
