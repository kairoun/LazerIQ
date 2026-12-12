from __future__ import annotations

import os
from pathlib import Path

from . import settings as _settings

PROJECT_ROOT = _settings.PROJECT_ROOT
DATA_DIR = _settings.DATA_DIR
DB_PATH = _settings.DB_PATH

REALM_BRIDGE_BIN = PROJECT_ROOT / "realm_bridge" / "bin" / "Release" / "net10.0" / "RealmBridge"
FRONTEND_DIR = PROJECT_ROOT / "frontend"

HOST = os.environ.get("OSU_COACH_HOST", "127.0.0.1")

# Dynamic defaults (kept for backward compatibility with scripts/tests)
OSU_DIR = _settings.get_osu_dir()
OSU_FILES_DIR = _settings.get_osu_files_dir()
CLIENT_REALM_PATH = _settings.get_client_realm_path()
DEFAULT_USER_ID = _settings.get_user_id()
SESSION_GAP_MINUTES = _settings.get_session_gap_minutes()
PORT = _settings.get_web_port()
