from __future__ import annotations

import os
import shutil
import signal
import subprocess
import sys
import webbrowser
from pathlib import Path
from typing import Any

IS_WINDOWS: bool = sys.platform == "win32"

_NON_LAZER_LINUX_TOKENS = (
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

# Windows process creation flags (resolved safely on non-Windows too)
_CREATE_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0x08000000)
_DETACHED_PROCESS = getattr(subprocess, "DETACHED_PROCESS", 0x00000008)
_CREATE_NEW_PROCESS_GROUP = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)


def popen_hidden_kwargs() -> dict[str, Any]:
    """Subprocess kwargs to suppress console window flashes on Windows."""
    if IS_WINDOWS:
        return {"creationflags": _CREATE_NO_WINDOW}
    return {}


def popen_detached_kwargs() -> dict[str, Any]:
    """Subprocess kwargs for detached background child processes (cross-platform)."""
    if IS_WINDOWS:
        return {"creationflags": _CREATE_NEW_PROCESS_GROUP | _DETACHED_PROCESS | _CREATE_NO_WINDOW}
    return {"start_new_session": True}


def clean_subprocess_env(extra_env: dict[str, str] | None = None) -> dict[str, str]:
    """Strip bundled AppImage/Python runtime variables before launching external binaries."""
    env = dict(os.environ)
    appdir = env.get("APPDIR", "")
    for key in ("APPIMAGE", "APPDIR", "ARGV0", "OWD", "PYTHONHOME", "PYTHONPATH", "PYTHONDONTWRITEBYTECODE"):
        env.pop(key, None)
    if not IS_WINDOWS and appdir and "LD_LIBRARY_PATH" in env:
        kept = [p for p in env["LD_LIBRARY_PATH"].split(":") if p and not p.startswith(appdir)]
        if kept:
            env["LD_LIBRARY_PATH"] = ":".join(kept)
        else:
            env.pop("LD_LIBRARY_PATH", None)
    if extra_env:
        env.update(extra_env)
    return env


def copy_file_share_read(src: Path | str, dst: Path | str) -> None:
    """Copy a file even if another process (e.g. osu!lazer on Windows) holds it open with shared read/write access."""
    src_p = Path(src)
    dst_p = Path(dst)
    if not IS_WINDOWS:
        shutil.copy2(src_p, dst_p)
        return

    # On Windows, open source with FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE via Win32 CreateFileW
    # so copying client.realm succeeds cleanly while osu!lazer is running.
    try:
        import ctypes
        from ctypes import wintypes

        GENERIC_READ = 0x80000000
        FILE_SHARE_ALL = 0x00000001 | 0x00000002 | 0x00000004
        OPEN_EXISTING = 3
        FILE_ATTRIBUTE_NORMAL = 0x00000080
        INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value

        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateFileW.restype = wintypes.HANDLE
        kernel32.CreateFileW.argtypes = [
            wintypes.LPCWSTR,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.LPVOID,
            wintypes.DWORD,
            wintypes.DWORD,
            wintypes.HANDLE,
        ]
        kernel32.ReadFile.restype = wintypes.BOOL
        kernel32.ReadFile.argtypes = [
            wintypes.HANDLE,
            wintypes.LPVOID,
            wintypes.DWORD,
            ctypes.POINTER(wintypes.DWORD),
            wintypes.LPVOID,
        ]
        kernel32.CloseHandle.restype = wintypes.BOOL
        kernel32.CloseHandle.argtypes = [wintypes.HANDLE]

        handle = kernel32.CreateFileW(
            str(src_p),
            GENERIC_READ,
            FILE_SHARE_ALL,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        if handle == INVALID_HANDLE_VALUE or not handle:
            raise OSError(ctypes.get_last_error(), f"CreateFileW failed for {src_p}")

        try:
            buf_size = 1024 * 1024
            buf = ctypes.create_string_buffer(buf_size)
            bytes_read = wintypes.DWORD(0)
            with open(dst_p, "wb") as out_f:
                while True:
                    ok = kernel32.ReadFile(handle, buf, buf_size, ctypes.byref(bytes_read), None)
                    if not ok:
                        raise OSError(ctypes.get_last_error(), f"ReadFile failed for {src_p}")
                    if bytes_read.value == 0:
                        break
                    out_f.write(buf.raw[: bytes_read.value])
            return
        finally:
            kernel32.CloseHandle(handle)
    except Exception:
        shutil.copy2(src_p, dst_p)


def is_osu_lazer_running() -> bool:
    """Safely detect whether osu!lazer is currently running (Linux /proc or Windows tasklist)."""
    if IS_WINDOWS:
        try:
            # Query full executable path via PowerShell CIM so osu!lazer (osulazer) is distinguished from osu!stable
            ps = shutil.which("powershell") or shutil.which("pwsh")
            if ps:
                proc = subprocess.run(
                    [
                        ps,
                        "-NoProfile",
                        "-NonInteractive",
                        "-Command",
                        "(Get-Process -Name 'osu!' -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Path) -join \"`n\"",
                    ],
                    capture_output=True,
                    text=True,
                    timeout=3,
                    **popen_hidden_kwargs(),
                )
                paths = [ln.strip().lower() for ln in (proc.stdout or "").splitlines() if ln.strip()]
                if paths:
                    # If any osu!.exe lives in osulazer / lazer dir -> definitely osu!lazer;
                    # if path wasn't readable (elevated), fall through to tasklist
                    if any("lazer" in p for p in paths):
                        return True
                    return False
        except Exception:
            pass

        try:
            proc = subprocess.run(
                ["tasklist", "/FI", "IMAGENAME eq osu!.exe", "/FO", "CSV", "/NH"],
                capture_output=True,
                text=True,
                timeout=3,
                **popen_hidden_kwargs(),
            )
            out = (proc.stdout or "").lower()
            return "osu!.exe" in out
        except Exception:
            return False

    proc_root = Path("/proc")
    if not proc_root.exists():
        return False
    for entry in proc_root.iterdir():
        if not entry.name.isdigit():
            continue
        try:
            cmd = (entry / "cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", errors="ignore").lower()
            if any(bad in cmd for bad in _NON_LAZER_LINUX_TOKENS):
                continue
            if "osu.appimage" in cmd or "osu-lazer" in cmd or "/osu!" in cmd or cmd.strip().startswith("osu!"):
                return True
        except Exception:
            continue
    return False


def open_url_in_browser(url: str) -> None:
    """Open URL in the user's default browser cleanly (stripping AppImage env on Linux)."""
    if IS_WINDOWS:
        try:
            os.startfile(url)  # type: ignore[attr-defined]
            return
        except Exception:
            webbrowser.open(url)
            return

    xdg = shutil.which("xdg-open")
    if xdg:
        try:
            subprocess.Popen(
                [xdg, url],
                env=clean_subprocess_env(),
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            return
        except Exception:
            pass
    webbrowser.open(url)


def terminate_pid(pid: int, force: bool = False) -> bool:
    """Terminate a local process cleanly across Linux and Windows."""
    if pid <= 0 or pid == os.getpid():
        return False
    if IS_WINDOWS:
        try:
            args = ["taskkill", "/PID", str(pid), "/T"]
            if force:
                args.append("/F")
            r = subprocess.run(args, capture_output=True, timeout=4, **popen_hidden_kwargs())
            return r.returncode == 0
        except Exception:
            return False
    try:
        sig = signal.SIGKILL if force else signal.SIGTERM
        os.kill(pid, sig)
        return True
    except ProcessLookupError:
        return True
    except Exception:
        return False
