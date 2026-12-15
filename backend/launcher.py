from __future__ import annotations

import argparse
import json
import os
import signal
import socket
import sys
import threading
import time
import urllib.request
from pathlib import Path

import uvicorn

from . import platform_utils, settings, tray
from .api import APP_VERSION, tosu_manager


def _port_is_open(host: str, port: int) -> bool:
    try:
        with socket.create_connection((host, port), timeout=0.25):
            return True
    except OSError:
        return False


def _probe_existing_instance(url: str) -> dict | None:
    try:
        with urllib.request.urlopen(f"{url}/api/health", timeout=1.0) as resp:
            data = json.loads(resp.read().decode("utf-8", errors="replace"))
            if isinstance(data, dict) and data.get("status") == "ok":
                return data
    except Exception:
        pass
    return None


def _request_graceful_shutdown(url: str, old_pid: int, host: str, port: int) -> bool:
    """Ask an older running LAZERIQ instance to shut down cleanly and wait for the port to free."""
    try:
        req = urllib.request.Request(f"{url}/api/system/shutdown", method="POST", data=b"")
        urllib.request.urlopen(req, timeout=1.5).read()
    except Exception:
        if old_pid > 0:
            platform_utils.terminate_pid(old_pid, force=False)

    for _ in range(25):
        if not _port_is_open(host, port):
            return True
        time.sleep(0.2)

    if old_pid > 0:
        platform_utils.terminate_pid(old_pid, force=True)
        for _ in range(10):
            if not _port_is_open(host, port):
                return True
            time.sleep(0.15)
    return not _port_is_open(host, port)


def _current_identity() -> tuple[str, str]:
    raw_app = os.environ.get("APPIMAGE") or ""
    raw_win = os.environ.get("LAZERIQ_LAUNCHER_EXE") or ""
    ident = str(Path(raw_app).resolve()) if raw_app else (str(Path(raw_win).resolve()) if raw_win else "")
    return ident, APP_VERSION


def _handle_existing_instance(host: str, port: int, url: str, headless: bool) -> bool:
    """Return True if we should exit (same instance already running), or False to proceed with starting."""
    if not _port_is_open(host, port):
        return False

    info = _probe_existing_instance(url)
    if info is None:
        print(f"Port {port} is already in use by another application.", file=sys.stderr)
        sys.exit(1)

    this_ident, this_ver = _current_identity()
    run_ident = str(info.get("appimage") or info.get("launcher_exe") or "")
    run_ver = str(info.get("app_version") or "")
    run_pid = int(info.get("pid") or 0)

    same_ver = bool(run_ver and run_ver == this_ver)
    same_bin = (not this_ident and not run_ident) or (bool(this_ident) and run_ident == this_ident)

    if same_ver and same_bin:
        if not headless:
            platform_utils.open_url_in_browser(url)
        print(f"LAZERIQ ({this_ver}) is already running at {url}")
        return True

    print(f"Updating running LAZERIQ instance ({run_ver or 'legacy'} -> {this_ver})...")
    _request_graceful_shutdown(url, run_pid, host, port)
    return False


def _ensure_stdio_for_windowless() -> None:
    """Under Windows pythonw.exe / WinExe, sys.stdout and sys.stderr are None, which crashes uvicorn's formatter."""
    needs_out = sys.stdout is None or not hasattr(sys.stdout, "isatty")
    needs_err = sys.stderr is None or not hasattr(sys.stderr, "isatty")
    if not needs_out and not needs_err:
        # Also verify handles aren't invalid on WinExe
        try:
            sys.stderr.isatty()
            return
        except Exception:
            needs_out = True
            needs_err = True
    try:
        settings.DATA_DIR.mkdir(parents=True, exist_ok=True)
        log_f = open(settings.DATA_DIR / "lazeriq.log", "a", encoding="utf-8", buffering=1)
    except Exception:
        log_f = open(os.devnull, "w", encoding="utf-8")
    if needs_out:
        sys.stdout = log_f
    if needs_err:
        sys.stderr = log_f


def main(argv: list[str] | None = None) -> int:
    _ensure_stdio_for_windowless()
    parser = argparse.ArgumentParser(description="LAZERIQ — osu!lazer Coach Launcher")
    parser.add_argument("--headless", "--no-browser", action="store_true", dest="headless", help="Do not open browser on startup")
    parser.add_argument("--no-tray", action="store_true", dest="no_tray", help="Disable system tray icon")
    parser.add_argument("--host", default=os.environ.get("OSU_COACH_HOST", "127.0.0.1"))
    parser.add_argument("--port", type=int, default=0)
    args = parser.parse_args(argv)

    host = args.host
    port = args.port if args.port > 0 else settings.get_web_port()
    url = f"http://{host}:{port}"

    if _handle_existing_instance(host, port, url, headless=args.headless):
        return 0

    stop_event = threading.Event()
    config = uvicorn.Config(
        "backend.api:app",
        host=host,
        port=port,
        log_level="info",
        access_log=False,
        use_colors=False,
    )
    server = uvicorn.Server(config)

    # Disable uvicorn's own signal handlers when running in a background thread; handle signals on main thread
    server.install_signal_handlers = lambda: None  # type: ignore[method-assign]

    def _run_server() -> None:
        try:
            server.run()
        finally:
            stop_event.set()

    srv_thread = threading.Thread(target=_run_server, name="lazeriq-uvicorn", daemon=False)
    srv_thread.start()

    def _wait_and_open_browser() -> None:
        for _ in range(50):
            if stop_event.is_set():
                return
            if _probe_existing_instance(url) is not None:
                if not args.headless:
                    platform_utils.open_url_in_browser(url)
                return
            time.sleep(0.2)

    if not args.headless:
        threading.Thread(target=_wait_and_open_browser, daemon=True).start()

    def _request_exit(*_sig_args: object) -> None:
        server.should_exit = True
        stop_event.set()

    for sig_name in ("SIGINT", "SIGTERM"):
        sig = getattr(signal, sig_name, None)
        if sig is not None:
            try:
                signal.signal(sig, _request_exit)
            except Exception:
                pass

    def _on_restart() -> None:
        try:
            req = urllib.request.Request(f"{url}/api/system/restart", method="POST", data=b"")
            with urllib.request.urlopen(req, timeout=2.0) as resp:
                data = json.loads(resp.read().decode("utf-8", errors="replace"))
                if data.get("ok"):
                    return
        except Exception:
            pass
        _request_exit()

    def _on_quit() -> None:
        _request_exit()
        try:
            tosu_manager.stop_tosu()
        except Exception:
            pass

    ran_tray = False
    if not args.no_tray:
        ran_tray = tray.run_tray_blocking(
            url=url,
            version=APP_VERSION,
            on_open=lambda: platform_utils.open_url_in_browser(url),
            on_restart=_on_restart,
            on_quit=_on_quit,
            stop_event=stop_event,
        )

    if not ran_tray:
        # Headless / no-tray mode: wait until server stops or signal arrives
        while srv_thread.is_alive():
            srv_thread.join(timeout=0.5)
    else:
        server.should_exit = True
        srv_thread.join(timeout=4.0)

    try:
        tosu_manager.stop_tosu()
    except Exception:
        pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
