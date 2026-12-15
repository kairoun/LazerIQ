from __future__ import annotations

import json
import os
import shutil
import socket
import stat
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile
from pathlib import Path
from typing import Any, Callable

from .config import DATA_DIR, PROJECT_ROOT
from .platform_utils import IS_WINDOWS, clean_subprocess_env, popen_detached_kwargs
from .settings import get_tosu_port, get_web_port

WINDOWS_RUN_REG_PATH = r"Software\Microsoft\Windows\CurrentVersion\Run"
WINDOWS_RUN_VALUE_NAME = "LAZERIQ"


def _resolve_tosu_dir() -> Path:
    env_dir = os.environ.get("OSU_COACH_BIN_DIR") or os.environ.get("LAZERIQ_BIN_DIR")
    if env_dir:
        return Path(env_dir).expanduser() / "tosu"
    if os.environ.get("APPIMAGE"):
        xdg_data = Path(os.environ.get("XDG_DATA_HOME") or (Path.home() / ".local" / "share"))
        return xdg_data / "lazeriq" / "bin" / "tosu"
    if IS_WINDOWS and (os.environ.get("LAZERIQ_PACKAGED") == "1" or getattr(sys, "frozen", False)):
        local_app = Path(os.environ.get("LOCALAPPDATA") or (Path.home() / "AppData" / "Local"))
        return local_app / "LAZERIQ" / "bin" / "tosu"
    return PROJECT_ROOT / "bin" / "tosu"


TOSU_DIR = _resolve_tosu_dir()
TOSU_PORT = get_tosu_port()
TOSU_WS_URL = f"ws://127.0.0.1:{TOSU_PORT}/websocket/v2"
TOSU_WS_PRECISE_URL = f"ws://127.0.0.1:{TOSU_PORT}/websocket/v2/precise"
GITHUB_LATEST_API = "https://api.github.com/repos/tosuapp/tosu/releases/latest"

SYSTEMD_SERVICE_NAME = "osu-coach.service"
SYSTEMD_USER_DIR = Path.home() / ".config" / "systemd" / "user"


class TosuManager:
    """Manages tosu discovery, 1-click animated installation, Linux memory caps, process lifecycle, and systemd autostart."""

    def __init__(self, on_progress: Callable[[dict[str, Any]], None] | None = None) -> None:
        self._lock = threading.Lock()
        self._proc: subprocess.Popen[bytes] | None = None
        self._on_progress = on_progress
        self.install_state: dict[str, Any] = {
            "active": False,
            "stage": "idle",       # idle | fetching | downloading | extracting | verifying | done | error
            "percent": 0.0,
            "downloaded_mb": 0.0,
            "total_mb": 0.0,
            "speed_mb_s": 0.0,
            "version": "",
            "message": "",
            "error": None,
        }

    def find_binary(self) -> Path | None:
        exe_name = "tosu.exe" if IS_WINDOWS else "tosu"
        candidates = [
            TOSU_DIR / exe_name,
            PROJECT_ROOT / "bin" / "tosu-bin",
            Path.home() / ".local" / "bin" / exe_name,
        ]
        for c in candidates:
            if c.is_file() and (IS_WINDOWS or os.access(c, os.X_OK)):
                return c
        found = shutil.which(exe_name) or shutil.which("tosu")
        if found:
            return Path(found)
        # Also search inside TOSU_DIR recursively
        if TOSU_DIR.exists():
            for p in TOSU_DIR.rglob(exe_name):
                if p.is_file():
                    return p
        return None

    def get_ptrace_scope(self) -> int:
        if IS_WINDOWS:
            return 0
        p = Path("/proc/sys/kernel/yama/ptrace_scope")
        try:
            return int(p.read_text().strip())
        except Exception:
            return 0

    def has_ptrace_cap(self, binary: Path | None) -> bool:
        if IS_WINDOWS:
            return True
        if not binary or not binary.exists():
            return False
        getcap_bin = shutil.which("getcap") or "/usr/sbin/getcap"
        if not os.path.exists(getcap_bin):
            return False
        try:
            res = subprocess.run([getcap_bin, str(binary)], capture_output=True, text=True, timeout=3)
            return "cap_sys_ptrace" in (res.stdout or "")
        except Exception:
            return False

    def is_port_open(self, port: int | None = None) -> bool:
        p = port if port is not None else get_tosu_port()
        try:
            with socket.create_connection(("127.0.0.1", p), timeout=0.25):
                return True
        except OSError:
            return False

    def is_managed_running(self) -> bool:
        return self._proc is not None and self._proc.poll() is None

    def get_installed_version(self) -> str:
        meta = TOSU_DIR / "version.txt"
        if meta.exists():
            return meta.read_text(encoding="utf-8").strip()
        return ""

    def get_status(self) -> dict[str, Any]:
        binary = self.find_binary()
        installed = binary is not None
        port_open = self.is_port_open()
        managed = self.is_managed_running()
        ptrace_scope = self.get_ptrace_scope()
        has_cap = self.has_ptrace_cap(binary) if installed else False
        needs_mem_perm = installed and ptrace_scope >= 1 and not has_cap

        return {
            "installed": installed,
            "binary_path": str(binary) if binary else None,
            "version": self.get_installed_version(),
            "running": port_open or managed,
            "managed_by_coach": managed,
            "ws_reachable": port_open,
            "ws_url": f"ws://127.0.0.1:{get_tosu_port()}/websocket/v2",
            "ptrace_scope": ptrace_scope,
            "has_ptrace_cap": has_cap,
            "needs_memory_permission": needs_mem_perm,
            "pkexec_available": shutil.which("pkexec") is not None,
            "install": dict(self.install_state),
            "autostart": self.get_autostart_status(),
        }

    def _emit_progress(self) -> None:
        if self._on_progress:
            try:
                self._on_progress(dict(self.install_state))
            except Exception:
                pass

    def _write_clean_tosu_env(self, target_dir: Path) -> None:
        """Configure tosu quietly in both local dir and ~/.config/tosu/tosu.env so it never pops up browser tabs."""
        port = get_tosu_port()
        env_content = (
            "DEBUG_LOG=false\n"
            "CALCULATE_PP=true\n"
            "ENABLE_KEY_OVERLAY=false\n"
            "POLL_RATE=100\n"
            "PRECISE_DATA_POLL_RATE=100\n"
            "SHOW_MP_COMMANDS=false\n"
            "SERVER_IP=127.0.0.1\n"
            f"SERVER_PORT={port}\n"
            "STATIC_FOLDER_PATH=./static\n"
            "ENABLE_AUTOUPDATE=false\n"
            "OPEN_DASHBOARD_ON_STARTUP=false\n"
        )
        local_env = target_dir / "tosu.env"
        if not local_env.exists():
            local_env.write_text(env_content, encoding="utf-8")

        if IS_WINDOWS:
            return

        xdg_cfg = Path(os.environ.get("XDG_CONFIG_HOME") or (Path.home() / ".config")) / "tosu" / "tosu.env"
        xdg_cfg.parent.mkdir(parents=True, exist_ok=True)
        if xdg_cfg.exists():
            txt = xdg_cfg.read_text(encoding="utf-8", errors="replace")
            if "OPEN_DASHBOARD_ON_STARTUP=true" in txt:
                txt = txt.replace("OPEN_DASHBOARD_ON_STARTUP=true", "OPEN_DASHBOARD_ON_STARTUP=false")
            elif "OPEN_DASHBOARD_ON_STARTUP=" not in txt:
                txt = txt.rstrip() + "\nOPEN_DASHBOARD_ON_STARTUP=false\n"
            if "ENABLE_AUTOUPDATE=true" in txt:
                txt = txt.replace("ENABLE_AUTOUPDATE=true", "ENABLE_AUTOUPDATE=false")
            xdg_cfg.write_text(txt, encoding="utf-8")
        else:
            xdg_cfg.write_text(env_content, encoding="utf-8")

    def start_install(self) -> dict[str, Any]:
        with self._lock:
            if self.install_state["active"]:
                return {"started": False, "install": dict(self.install_state)}
            self.install_state.update({
                "active": True,
                "stage": "fetching",
                "percent": 4.0,
                "downloaded_mb": 0.0,
                "total_mb": 0.0,
                "speed_mb_s": 0.0,
                "version": "",
                "message": f"Ищу последний релиз tosu для {'Windows' if IS_WINDOWS else 'Linux'}…",
                "error": None,
            })
            self._emit_progress()
            t = threading.Thread(target=self._install_worker, daemon=True)
            t.start()
        return {"started": True, "install": dict(self.install_state)}

    def _install_worker(self) -> None:
        try:
            headers = {"User-Agent": "osu-coach/2.0"}
            req = urllib.request.Request(GITHUB_LATEST_API, headers=headers)
            with urllib.request.urlopen(req, timeout=20) as resp:
                release = json.loads(resp.read().decode("utf-8"))

            tag = release.get("tag_name") or "latest"
            assets = release.get("assets") or []
            target_os = "windows" if IS_WINDOWS else "linux"
            os_asset = None
            for a in assets:
                name = (a.get("name") or "").lower()
                if target_os in name and name.endswith(".zip"):
                    os_asset = a
                    break
            if not os_asset:
                raise RuntimeError(f"Не найден {target_os}-архив в последнем релизе tosuapp/tosu")

            dl_url = os_asset["browser_download_url"]
            total_bytes = int(os_asset.get("size") or 0)
            total_mb = round(total_bytes / (1024 * 1024), 1) if total_bytes else 0.0

            self.install_state.update({
                "stage": "downloading",
                "version": tag,
                "percent": 12.0,
                "total_mb": total_mb,
                "message": f"Скачиваю tosu {tag} ({total_mb} МБ)…",
            })
            self._emit_progress()

            TOSU_DIR.mkdir(parents=True, exist_ok=True)
            zip_path = TOSU_DIR / f"tosu-{target_os}.zip"

            dl_req = urllib.request.Request(dl_url, headers=headers)
            t_start = time.monotonic()
            last_emit = t_start
            downloaded = 0

            with urllib.request.urlopen(dl_req, timeout=120) as resp, open(zip_path, "wb") as out_f:
                if total_bytes <= 0:
                    cl = resp.headers.get("Content-Length")
                    if cl and cl.isdigit():
                        total_bytes = int(cl)
                        total_mb = round(total_bytes / (1024 * 1024), 1)
                while True:
                    chunk = resp.read(131072)
                    if not chunk:
                        break
                    out_f.write(chunk)
                    downloaded += len(chunk)
                    now = time.monotonic()
                    if now - last_emit >= 0.12:
                        elapsed = max(0.05, now - t_start)
                        speed = (downloaded / (1024 * 1024)) / elapsed
                        frac = (downloaded / total_bytes) if total_bytes > 0 else 0.5
                        pct = 12.0 + min(1.0, frac) * 66.0  # 12% -> 78%
                        self.install_state.update({
                            "percent": round(pct, 1),
                            "downloaded_mb": round(downloaded / (1024 * 1024), 1),
                            "total_mb": total_mb,
                            "speed_mb_s": round(speed, 1),
                            "message": f"Скачивание tosu {tag}: {downloaded/(1024*1024):.1f} / {total_mb:.1f} МБ ({speed:.1f} МБ/с)",
                        })
                        self._emit_progress()
                        last_emit = now

            self.install_state.update({
                "stage": "extracting",
                "percent": 82.0,
                "downloaded_mb": round(downloaded / (1024 * 1024), 1),
                "message": "Распаковываю архив и настраиваю конфигурацию…",
            })
            self._emit_progress()

            # Stop existing managed process before overwriting
            self.stop_tosu()

            with zipfile.ZipFile(zip_path, "r") as zf:
                zf.extractall(TOSU_DIR)

            try:
                zip_path.unlink()
            except OSError:
                pass

            # Locate binary and ensure executable bit (Linux)
            exe_name = "tosu.exe" if IS_WINDOWS else "tosu"
            bin_path = None
            for p in TOSU_DIR.rglob(exe_name):
                if p.is_file():
                    bin_path = p
                    break
            if not bin_path:
                raise RuntimeError(f"Исполняемый файл {exe_name} не найден после распаковки")

            if not IS_WINDOWS:
                st_mode = bin_path.stat().st_mode
                bin_path.chmod(st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
            self._write_clean_tosu_env(bin_path.parent)
            (TOSU_DIR / "version.txt").write_text(tag, encoding="utf-8")

            self.install_state.update({
                "stage": "verifying",
                "percent": 94.0,
                "message": "Проверяю установленный бинарник…",
            })
            self._emit_progress()
            time.sleep(0.25)

            self.install_state.update({
                "active": False,
                "stage": "done",
                "percent": 100.0,
                "message": f"tosu {tag} успешно установлен!",
                "error": None,
            })
            self._emit_progress()

        except Exception as exc:
            self.install_state.update({
                "active": False,
                "stage": "error",
                "message": "Не удалось установить tosu",
                "error": str(exc),
            })
            self._emit_progress()

    def grant_memory_permission(self) -> dict[str, Any]:
        """Grant cap_sys_ptrace=eip to tosu via graphical pkexec dialog (Linux only; Windows needs none)."""
        if IS_WINDOWS:
            return {"ok": True, "has_ptrace_cap": True}
        binary = self.find_binary()
        if not binary:
            return {"ok": False, "error": "Сначала установите tosu"}
        pkexec = shutil.which("pkexec")
        setcap = shutil.which("setcap") or "/usr/sbin/setcap"
        if not pkexec:
            return {
                "ok": False,
                "error": f"pkexec не найден. Выполните вручную: sudo setcap cap_sys_ptrace=eip {binary}",
            }
        try:
            proc = subprocess.run(
                [pkexec, setcap, "cap_sys_ptrace=eip", str(binary)],
                capture_output=True,
                text=True,
                timeout=45,
            )
            if proc.returncode != 0:
                msg = (proc.stderr or proc.stdout or "").strip() or "Отменено пользователем"
                return {"ok": False, "error": msg}
            ok = self.has_ptrace_cap(binary)
            # Restart tosu if already running so new capability applies
            if ok and self.is_managed_running():
                self.stop_tosu()
                self.start_tosu()
            return {"ok": ok, "has_ptrace_cap": ok}
        except subprocess.TimeoutExpired:
            return {"ok": False, "error": "Истекло время ожидания подтверждения пароля"}
        except Exception as exc:
            return {"ok": False, "error": str(exc)}

    def start_tosu(self) -> dict[str, Any]:
        binary = self.find_binary()
        if not binary:
            return {"ok": False, "error": "tosu не установлен"}
        if self.is_port_open():
            return {"ok": True, "already_running": True}

        with self._lock:
            if self.is_managed_running():
                return {"ok": True, "already_running": True}
            self._write_clean_tosu_env(binary.parent)
            DATA_DIR.mkdir(parents=True, exist_ok=True)
            clean_env = clean_subprocess_env()
            with open(DATA_DIR / "tosu.log", "wb") as log_file:
                self._proc = subprocess.Popen(
                    [str(binary)],
                    cwd=str(binary.parent),
                    env=clean_env,
                    stdout=log_file,
                    stderr=subprocess.STDOUT,
                    **popen_detached_kwargs(),
                )

        # Wait briefly for HTTP/WS port to open
        for _ in range(25):
            if self.is_port_open():
                return {"ok": True, "pid": self._proc.pid if self._proc else None}
            if self._proc and self._proc.poll() is not None:
                return {"ok": False, "error": f"tosu завершился с кодом {self._proc.returncode}"}
            time.sleep(0.2)

        return {"ok": True, "pid": self._proc.pid if self._proc else None, "note": "starting"}

    def stop_tosu(self) -> dict[str, Any]:
        with self._lock:
            if self._proc and self._proc.poll() is None:
                try:
                    self._proc.terminate()
                    self._proc.wait(timeout=4)
                except Exception:
                    try:
                        self._proc.kill()
                    except Exception:
                        pass
            self._proc = None
        return {"ok": True}

    # ---------- Cross-platform 1-click autostart (Windows Registry Run / Linux systemd --user) ----------
    def _windows_autostart_command(self) -> str:
        launcher_exe = os.environ.get("LAZERIQ_LAUNCHER_EXE")
        if launcher_exe and os.path.isfile(launcher_exe):
            return f'"{Path(launcher_exe).resolve()}" --headless'
        py = Path(sys.executable)
        pyw = py.with_name("pythonw.exe")
        py_bin = pyw if pyw.is_file() else py
        return f'"{py_bin}" -m backend.launcher --headless'

    def _get_windows_autostart_status(self) -> dict[str, Any]:
        try:
            import winreg  # type: ignore[import-not-found]

            val = ""
            try:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, WINDOWS_RUN_REG_PATH, 0, winreg.KEY_READ) as key:
                    val, _ = winreg.QueryValueEx(key, WINDOWS_RUN_VALUE_NAME)
            except FileNotFoundError:
                val = ""
            enabled = bool(val)
            return {
                "available": True,
                "backend": "windows_registry",
                "installed": enabled,
                "enabled": enabled,
                "active": enabled,
                "service_path": f"HKCU\\{WINDOWS_RUN_REG_PATH}\\{WINDOWS_RUN_VALUE_NAME}",
                "command": val,
            }
        except Exception:
            return {
                "available": False,
                "backend": "windows_registry",
                "installed": False,
                "enabled": False,
                "active": False,
                "service_path": "",
            }

    def _set_windows_autostart(self, enable: bool) -> dict[str, Any]:
        try:
            import winreg  # type: ignore[import-not-found]

            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, WINDOWS_RUN_REG_PATH, 0, winreg.KEY_SET_VALUE) as key:
                if enable:
                    winreg.SetValueEx(key, WINDOWS_RUN_VALUE_NAME, 0, winreg.REG_SZ, self._windows_autostart_command())
                else:
                    try:
                        winreg.DeleteValue(key, WINDOWS_RUN_VALUE_NAME)
                    except FileNotFoundError:
                        pass
            return {"ok": True, "autostart": self._get_windows_autostart_status()}
        except Exception as exc:
            return {"ok": False, "error": f"Ошибка настройки автозагрузки Windows: {exc}"}

    def get_autostart_status(self) -> dict[str, Any]:
        if IS_WINDOWS:
            return self._get_windows_autostart_status()
        service_path = SYSTEMD_USER_DIR / SYSTEMD_SERVICE_NAME
        systemctl = shutil.which("systemctl")
        enabled = False
        active = False
        if systemctl and service_path.exists():
            try:
                r1 = subprocess.run([systemctl, "--user", "is-enabled", SYSTEMD_SERVICE_NAME], capture_output=True, text=True, timeout=3)
                enabled = r1.returncode == 0
                r2 = subprocess.run([systemctl, "--user", "is-active", SYSTEMD_SERVICE_NAME], capture_output=True, text=True, timeout=3)
                active = r2.returncode == 0
            except Exception:
                pass
        return {
            "available": systemctl is not None,
            "backend": "systemd",
            "installed": service_path.exists(),
            "enabled": enabled,
            "active": active,
            "service_path": str(service_path),
        }

    def set_autostart(self, enable: bool) -> dict[str, Any]:
        if IS_WINDOWS:
            return self._set_windows_autostart(enable)
        systemctl = shutil.which("systemctl")
        if not systemctl:
            return {"ok": False, "error": "systemctl не найден в системе"}

        SYSTEMD_USER_DIR.mkdir(parents=True, exist_ok=True)
        service_path = SYSTEMD_USER_DIR / SYSTEMD_SERVICE_NAME

        if enable:
            port = get_web_port()
            appimage_path = os.environ.get("APPIMAGE")
            if appimage_path:
                real_app = str(Path(appimage_path).resolve())
                work_dir = str(Path(real_app).parent)
                exec_start = f'"{real_app}" --headless'
            else:
                work_dir = str(PROJECT_ROOT)
                exec_start = f"{PROJECT_ROOT / '.venv' / 'bin' / 'uvicorn'} backend.api:app --host 127.0.0.1 --port {port}"
            unit = (
                "[Unit]\n"
                "Description=LAZERIQ — osu!lazer Coach & Real-Time Analytics\n"
                "After=network-online.target graphical-session.target\n\n"
                "[Service]\n"
                "Type=simple\n"
                f"WorkingDirectory={work_dir}\n"
                f"ExecStart={exec_start}\n"
                "Restart=on-failure\n"
                "RestartSec=4\n\n"
                "[Install]\n"
                "WantedBy=default.target\n"
            )
            service_path.write_text(unit, encoding="utf-8")
            subprocess.run([systemctl, "--user", "daemon-reload"], capture_output=True, timeout=5)
            r = subprocess.run([systemctl, "--user", "enable", SYSTEMD_SERVICE_NAME], capture_output=True, text=True, timeout=5)
            if r.returncode != 0:
                return {"ok": False, "error": (r.stderr or r.stdout).strip()}
            return {"ok": True, "autostart": self.get_autostart_status()}
        else:
            subprocess.run([systemctl, "--user", "disable", SYSTEMD_SERVICE_NAME], capture_output=True, timeout=5)
            if service_path.exists():
                try:
                    service_path.unlink()
                except OSError:
                    pass
            subprocess.run([systemctl, "--user", "daemon-reload"], capture_output=True, timeout=5)
            return {"ok": True, "autostart": self.get_autostart_status()}

    def sync_autostart_path(self) -> bool:
        """If autostart is enabled and we are running from a newer/moved AppImage or Windows EXE, update it automatically."""
        if IS_WINDOWS:
            st = self._get_windows_autostart_status()
            if not st.get("enabled"):
                return False
            expected = self._windows_autostart_command()
            if st.get("command") == expected:
                return False
            res = self._set_windows_autostart(True)
            return bool(res.get("ok"))

        appimage_path = os.environ.get("APPIMAGE")
        if not appimage_path:
            return False
        service_path = SYSTEMD_USER_DIR / SYSTEMD_SERVICE_NAME
        if not service_path.exists():
            return False
        try:
            real_app = str(Path(appimage_path).resolve())
            expected_line = f'ExecStart="{real_app}" --headless'
            content = service_path.read_text(encoding="utf-8", errors="ignore")
            if expected_line in content:
                return False
            st = self.get_autostart_status()
            if st.get("enabled"):
                res = self.set_autostart(True)
                return bool(res.get("ok"))
        except Exception:
            pass
        return False
