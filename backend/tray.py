from __future__ import annotations

import logging
import os
from pathlib import Path
from typing import Any, Callable

from .config import FRONTEND_DIR, PROJECT_ROOT
from .platform_utils import IS_WINDOWS

logger = logging.getLogger(__name__)


def load_tray_image() -> Any:
    """Load LAZERIQ tray icon (PNG/ICO) via Pillow, with a crisp programmatic fallback."""
    from PIL import Image, ImageDraw

    candidates = (
        FRONTEND_DIR / "logo.png",
        PROJECT_ROOT / "packaging" / "lazeriq.png",
        PROJECT_ROOT / "packaging" / "lazeriq.ico",
    )
    for p in candidates:
        if p.is_file():
            try:
                img = Image.open(p).convert("RGBA")
                img.thumbnail((64, 64), Image.Resampling.LANCZOS)
                return img
            except Exception:
                continue

    # Crisp programmatic fallback emblem (LAZERIQ pink/violet crosshair)
    size = 64
    img = Image.new("RGBA", (size, size), (24, 20, 32, 255))
    draw = ImageDraw.Draw(img)
    draw.ellipse((6, 6, size - 6, size - 6), outline=(255, 102, 171, 255), width=5)
    draw.ellipse((20, 20, size - 20, size - 20), outline=(140, 110, 255, 255), width=4)
    draw.ellipse((28, 28, size - 28, size - 28), fill=(102, 224, 255, 255))
    return img


def can_run_tray() -> bool:
    """Quick pre-check whether a desktop session is available for a system tray icon."""
    if os.environ.get("LAZERIQ_NO_TRAY") == "1" or os.environ.get("PYTEST_CURRENT_TEST"):
        return False
    if IS_WINDOWS:
        return True
    return bool(os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"))


def run_tray_blocking(
    url: str,
    version: str,
    on_open: Callable[[], None],
    on_restart: Callable[[], None],
    on_quit: Callable[[], None],
    stop_event: Any = None,
) -> bool:
    """Run cross-platform system tray icon on the main thread.

    Returns True if the tray ran and exited cleanly, or False if tray is unavailable
    on this system (caller should keep running server headlessly without crashing).
    """
    if not can_run_tray():
        return False

    try:
        import pystray
    except Exception as exc:
        logger.info("System tray disabled (pystray unavailable): %s", exc)
        return False

    try:
        image = load_tray_image()

        def _act_open(icon: Any, _item: Any) -> None:
            try:
                on_open()
            except Exception:
                pass

        def _act_restart(icon: Any, _item: Any) -> None:
            try:
                icon.visible = False
                icon.stop()
            except Exception:
                pass
            try:
                on_restart()
            except Exception:
                pass

        def _act_quit(icon: Any, _item: Any) -> None:
            try:
                icon.visible = False
                icon.stop()
            except Exception:
                pass
            try:
                on_quit()
            except Exception:
                pass

        menu = pystray.Menu(
            pystray.MenuItem(f"LAZERIQ ({version})", None, enabled=False),
            pystray.Menu.SEPARATOR,
            pystray.MenuItem("Открыть в браузере", _act_open, default=True),
            pystray.MenuItem("Перезапустить", _act_restart),
            pystray.Menu.SEPARATOR,
            pystray.MenuItem("Выход", _act_quit),
        )

        icon = pystray.Icon("LAZERIQ", image, f"LAZERIQ — {url}", menu)

        def _setup(ic: Any) -> None:
            ic.visible = True
            if stop_event is not None:
                import threading

                def _watch_stop() -> None:
                    stop_event.wait()
                    try:
                        ic.visible = False
                        ic.stop()
                    except Exception:
                        pass

                threading.Thread(target=_watch_stop, daemon=True).start()

        icon.run(setup=_setup)
        return True
    except Exception as exc:
        logger.info("System tray unavailable on this desktop session (%s); continuing in background.", exc)
        return False
