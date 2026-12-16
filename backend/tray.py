import asyncio
import logging
import os
from pathlib import Path
from typing import Any, Callable

from . import i18n
from .config import FRONTEND_DIR, PROJECT_ROOT
from .platform_utils import IS_WINDOWS

logger = logging.getLogger(__name__)


def load_tray_image(size: int = 64) -> Any:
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
                img.thumbnail((size, size), Image.Resampling.LANCZOS)
                return img
            except Exception:
                continue

    # Crisp programmatic fallback emblem (LAZERIQ pink/violet crosshair)
    img = Image.new("RGBA", (size, size), (24, 20, 32, 255))
    draw = ImageDraw.Draw(img)
    draw.ellipse((6, 6, size - 6, size - 6), outline=(255, 102, 171, 255), width=max(2, size // 12))
    draw.ellipse((size // 3, size // 3, size - size // 3, size - size // 3), outline=(140, 110, 255, 255), width=max(2, size // 16))
    return img


def _image_to_sni_pixmap(img: Any) -> list[Any]:
    """Convert a Pillow RGBA image into Freedesktop/KDE SNI IconPixmap format: [width, height, ARGB32_BE bytes]."""
    rgba = img.convert("RGBA")
    w, h = rgba.size
    raw = rgba.tobytes()
    # Convert RGBA -> ARGB (network byte order / big-endian per pixel)
    out = bytearray(len(raw))
    out[0::4] = raw[3::4]  # A
    out[1::4] = raw[0::4]  # R
    out[2::4] = raw[1::4]  # G
    out[3::4] = raw[2::4]  # B
    return [w, h, bytes(out)]


def can_run_tray() -> bool:
    """Quick pre-check whether a desktop session is available for a system tray icon."""
    if os.environ.get("LAZERIQ_NO_TRAY") == "1" or os.environ.get("PYTEST_CURRENT_TEST"):
        return False
    if IS_WINDOWS:
        return True
    if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY") or os.environ.get("DBUS_SESSION_BUS_ADDRESS"):
        return True
    if hasattr(os, "getuid"):
        try:
            if Path(f"/run/user/{os.getuid()}/bus").exists():
                return True
        except Exception:
            pass
    return False


def _run_linux_sni_tray(
    url: str,
    version: str,
    on_open: Callable[[], None],
    on_restart: Callable[[], None],
    on_quit: Callable[[], None],
    stop_event: Any = None,
) -> bool:
    """Native pure-Python Linux StatusNotifierItem (SNI) + DBusMenu tray via D-Bus.

    Works on XFCE Status Tray, KDE Plasma 5/6, GNOME (AppIndicator), Waybar/Hyprland/Sway,
    on both X11 and Wayland, inside AppImage with zero GTK/GObject system dependencies.
    """
    try:
        from dbus_next import BusType, PropertyAccess, Variant
        from dbus_next.aio import MessageBus
        from dbus_next.service import ServiceInterface, dbus_property, method, signal as dbus_signal
    except Exception as exc:
        logger.info("Linux SNI tray unavailable (dbus-next missing): %s", exc)
        return False

    pixmaps = [
        _image_to_sni_pixmap(load_tray_image(32)),
        _image_to_sni_pixmap(load_tray_image(64)),
    ]

    async def _run() -> bool:
        def _stopped() -> bool:
            return bool(stop_event is not None and stop_event.is_set())

        # Wait briefly if the desktop session D-Bus is still coming up at login
        bus = None
        for _ in range(15):
            if _stopped():
                return False
            try:
                bus = await MessageBus(bus_type=BusType.SESSION).connect()
                break
            except Exception:
                await asyncio.sleep(1.0)
        if bus is None:
            logger.info("Linux session D-Bus unavailable for SNI tray")
            return False

        done = asyncio.Event()

        def _trigger_quit() -> None:
            done.set()
            try:
                on_quit()
            except Exception:
                pass

        def _trigger_restart() -> None:
            done.set()
            try:
                on_restart()
            except Exception:
                pass

        def _trigger_open() -> None:
            try:
                on_open()
            except Exception:
                pass

        class _LazerDBusMenu(ServiceInterface):
            def __init__(self) -> None:
                super().__init__("com.canonical.dbusmenu")
                self._items: dict[int, dict[str, Variant]] = {
                    1: {
                        "label": Variant("s", f"LAZERIQ ({version})"),
                        "enabled": Variant("b", False),
                        "visible": Variant("b", True),
                    },
                    2: {
                        "type": Variant("s", "separator"),
                        "visible": Variant("b", True),
                    },
                    3: {
                        "label": Variant("s", i18n.t("tray.open")),
                        "enabled": Variant("b", True),
                        "visible": Variant("b", True),
                    },
                    4: {
                        "label": Variant("s", i18n.t("tray.restart")),
                        "enabled": Variant("b", True),
                        "visible": Variant("b", True),
                    },
                    5: {
                        "type": Variant("s", "separator"),
                        "visible": Variant("b", True),
                    },
                    6: {
                        "label": Variant("s", i18n.t("tray.quit")),
                        "enabled": Variant("b", True),
                        "visible": Variant("b", True),
                    },
                }

            @dbus_property(access=PropertyAccess.READ)
            def Version(self) -> "u":  # type: ignore[name-defined]
                return 3

            @dbus_property(access=PropertyAccess.READ)
            def TextDirection(self) -> "s":  # type: ignore[name-defined]
                return "ltr"

            @dbus_property(access=PropertyAccess.READ)
            def Status(self) -> "s":  # type: ignore[name-defined]
                return "normal"

            @dbus_property(access=PropertyAccess.READ)
            def IconThemePath(self) -> "as":  # type: ignore[name-defined]
                return []

            @method()
            def GetLayout(self, parentId: "i", recursionDepth: "i", propertyNames: "as") -> "u(ia{sv}av)":  # type: ignore[name-defined]
                if parentId == 0:
                    children = [
                        Variant("(ia{sv}av)", [mid, props, []])
                        for mid, props in self._items.items()
                    ]
                    return [1, [0, {"children-display": Variant("s", "submenu")}, children]]
                props = self._items.get(parentId, {})
                return [1, [parentId, props, []]]

            @method()
            def GetGroupProperties(self, ids: "ai", propertyNames: "as") -> "a(ia{sv})":  # type: ignore[name-defined]
                target_ids = ids if ids else list(self._items.keys())
                return [[mid, self._items[mid]] for mid in target_ids if mid in self._items]

            @method()
            def GetProperty(self, id: "i", name: "s") -> "v":  # type: ignore[name-defined]
                return self._items.get(id, {}).get(name, Variant("s", ""))

            @method()
            def Event(self, id: "i", eventId: "s", data: "v", timestamp: "u"):  # type: ignore[name-defined]
                if eventId == "clicked":
                    if id == 3:
                        _trigger_open()
                    elif id == 4:
                        _trigger_restart()
                    elif id == 6:
                        _trigger_quit()

            @method()
            def EventGroup(self, events: "a(isvu)") -> "ai":  # type: ignore[name-defined]
                for ev in events:
                    mid, ev_id = int(ev[0]), str(ev[1])
                    if ev_id == "clicked":
                        if mid == 3:
                            _trigger_open()
                        elif mid == 4:
                            _trigger_restart()
                        elif mid == 6:
                            _trigger_quit()
                return []

            @method()
            def AboutToShow(self, id: "i") -> "b":  # type: ignore[name-defined]
                return False

            @method()
            def AboutToShowGroup(self, ids: "ai") -> "aiai":  # type: ignore[name-defined]
                return [[], []]

            @dbus_signal()
            def ItemsPropertiesUpdated(self) -> "a(ia{sv})a(ias)":  # type: ignore[name-defined]
                return [[], []]

            @dbus_signal()
            def LayoutUpdated(self) -> "ui":  # type: ignore[name-defined]
                return [1, 0]

            @dbus_signal()
            def ItemActivationRequested(self) -> "iu":  # type: ignore[name-defined]
                return [0, 0]

        class _LazerSNI(ServiceInterface):
            def __init__(self) -> None:
                super().__init__("org.kde.StatusNotifierItem")

            @dbus_property(access=PropertyAccess.READ)
            def Category(self) -> "s":  # type: ignore[name-defined]
                return "ApplicationStatus"

            @dbus_property(access=PropertyAccess.READ)
            def Id(self) -> "s":  # type: ignore[name-defined]
                return "lazeriq"

            @dbus_property(access=PropertyAccess.READ)
            def Title(self) -> "s":  # type: ignore[name-defined]
                return "LAZERIQ"

            @dbus_property(access=PropertyAccess.READ)
            def Status(self) -> "s":  # type: ignore[name-defined]
                return "Active"

            @dbus_property(access=PropertyAccess.READ)
            def WindowId(self) -> "u":  # type: ignore[name-defined]
                return 0

            @dbus_property(access=PropertyAccess.READ)
            def IconName(self) -> "s":  # type: ignore[name-defined]
                return ""

            @dbus_property(access=PropertyAccess.READ)
            def IconPixmap(self) -> "a(iiay)":  # type: ignore[name-defined]
                return pixmaps

            @dbus_property(access=PropertyAccess.READ)
            def OverlayIconName(self) -> "s":  # type: ignore[name-defined]
                return ""

            @dbus_property(access=PropertyAccess.READ)
            def OverlayIconPixmap(self) -> "a(iiay)":  # type: ignore[name-defined]
                return []

            @dbus_property(access=PropertyAccess.READ)
            def AttentionIconName(self) -> "s":  # type: ignore[name-defined]
                return ""

            @dbus_property(access=PropertyAccess.READ)
            def AttentionIconPixmap(self) -> "a(iiay)":  # type: ignore[name-defined]
                return []

            @dbus_property(access=PropertyAccess.READ)
            def AttentionMovieName(self) -> "s":  # type: ignore[name-defined]
                return ""

            @dbus_property(access=PropertyAccess.READ)
            def ToolTip(self) -> "(sa(iiay)ss)":  # type: ignore[name-defined]
                return ["", [], "LAZERIQ", f"osu!lazer Coach ({version}) — {url}"]

            @dbus_property(access=PropertyAccess.READ)
            def ItemIsMenu(self) -> "b":  # type: ignore[name-defined]
                return False

            @dbus_property(access=PropertyAccess.READ)
            def Menu(self) -> "o":  # type: ignore[name-defined]
                return "/MenuBar"

            @method()
            def ContextMenu(self, x: "i", y: "i"):  # type: ignore[name-defined]
                return None

            @method()
            def Activate(self, x: "i", y: "i"):  # type: ignore[name-defined]
                _trigger_open()

            @method()
            def SecondaryActivate(self, x: "i", y: "i"):  # type: ignore[name-defined]
                _trigger_open()

            @method()
            def Scroll(self, delta: "i", orientation: "s"):  # type: ignore[name-defined]
                return None

            @dbus_signal()
            def NewTitle(self):
                return None

            @dbus_signal()
            def NewIcon(self):
                return None

            @dbus_signal()
            def NewAttentionIcon(self):
                return None

            @dbus_signal()
            def NewOverlayIcon(self):
                return None

            @dbus_signal()
            def NewToolTip(self):
                return None

            @dbus_signal()
            def NewStatus(self) -> "s":  # type: ignore[name-defined]
                return "Active"

        bus_name = f"org.freedesktop.StatusNotifierItem-{os.getpid()}-1"
        try:
            await bus.request_name(bus_name)
        except Exception:
            bus_name = bus.unique_name

        bus.export("/StatusNotifierItem", _LazerSNI())
        bus.export("/MenuBar", _LazerDBusMenu())

        async def _register_with_watcher() -> bool:
            try:
                watcher_intro = await bus.introspect("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher")
                watcher_obj = bus.get_proxy_object("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", watcher_intro)
                watcher_iface = watcher_obj.get_interface("org.kde.StatusNotifierWatcher")
                await watcher_iface.call_register_status_notifier_item(bus_name)
                return True
            except Exception:
                return False

        # Wait up to 45s for the desktop panel's StatusNotifierWatcher at login before falling back
        registered = False
        for _ in range(45):
            if _stopped():
                break
            if await _register_with_watcher():
                registered = True
                break
            for _tick in range(4):
                if _stopped():
                    break
                await asyncio.sleep(0.25)

        if not registered:
            logger.info("StatusNotifierWatcher did not appear on session bus")
            try:
                bus.disconnect()
            except Exception:
                pass
            return False

        # Re-register automatically if the desktop panel (xfce4-panel / Plasma / Waybar) restarts later
        loop = asyncio.get_running_loop()
        try:
            dbus_intro = await bus.introspect("org.freedesktop.DBus", "/org/freedesktop/DBus")
            dbus_obj = bus.get_proxy_object("org.freedesktop.DBus", "/org/freedesktop/DBus", dbus_intro)
            dbus_iface = dbus_obj.get_interface("org.freedesktop.DBus")

            def _on_name_owner_changed(name: str, _old_owner: str, new_owner: str) -> None:
                if name == "org.kde.StatusNotifierWatcher" and new_owner and not done.is_set():
                    loop.create_task(_register_with_watcher())

            dbus_iface.on_name_owner_changed(_on_name_owner_changed)
        except Exception:
            pass

        async def _watch_stop_event() -> None:
            while not done.is_set():
                if _stopped():
                    done.set()
                    return
                await asyncio.sleep(0.25)

        watcher_task = asyncio.create_task(_watch_stop_event())
        try:
            await done.wait()
        finally:
            watcher_task.cancel()
            try:
                await asyncio.gather(watcher_task, return_exceptions=True)
            except Exception:
                pass
            try:
                bus.disconnect()
                await asyncio.sleep(0)
            except Exception:
                pass
        return True

    try:
        return asyncio.run(_run())
    except Exception as exc:
        logger.info("Linux SNI tray stopped/unavailable (%s)", exc)
        return False


def run_tray_blocking(
    url: str,
    version: str,
    on_open: Callable[[], None],
    on_restart: Callable[[], None],
    on_quit: Callable[[], None],
    stop_event: Any = None,
) -> bool:
    """Run cross-platform system tray icon on the main thread.

    - Linux: uses native pure-Python D-Bus StatusNotifierItem (works on XFCE, KDE Plasma, GNOME, Wayland, AppImage).
      Falls back to pystray only if StatusNotifierWatcher is absent.
    - Windows: uses native Win32 Shell_NotifyIcon via pystray.

    Returns True if the tray ran and exited cleanly, or False if tray is unavailable
    on this system (caller should keep running server headlessly without crashing).
    """
    if not can_run_tray():
        return False

    if not IS_WINDOWS:
        if _run_linux_sni_tray(url, version, on_open, on_restart, on_quit, stop_event=stop_event):
            return True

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
            pystray.MenuItem(i18n.t("tray.open"), _act_open, default=True),
            pystray.MenuItem(i18n.t("tray.restart"), _act_restart),
            pystray.Menu.SEPARATOR,
            pystray.MenuItem(i18n.t("tray.quit"), _act_quit),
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
