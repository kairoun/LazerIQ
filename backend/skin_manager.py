from __future__ import annotations

import json
import re
import shutil
import subprocess
import tempfile
import zipfile
from pathlib import Path
from typing import Any

from .config import DATA_DIR, REALM_BRIDGE_BIN
from .platform_utils import copy_file_share_read, popen_hidden_kwargs
from .settings import get_client_realm_path, get_osu_files_dir

CUSTOM_SKINS_DIR = DATA_DIR / "skins"
SKINS_CACHE_PATH = DATA_DIR / "skins_cache.json"

DEFAULT_COMBO_COLORS = [
    [232, 102, 160],  # osu pink
    [94, 169, 230],   # sky blue
    [130, 196, 76],   # fresh green
    [222, 178, 76],   # warm gold
]

VISUAL_KEYS = [
    "hitcircle",
    "hitcircleoverlay",
    "sliderstartcircle",
    "sliderstartcircleoverlay",
    "approachcircle",
    "cursor",
    "cursortrail",
    "cursormiddle",
    "sliderb0",
    "sliderfollowcircle",
    "reversearrow",
    "followpoint",
    "lighting",
]

HITSOUND_KEYS = [
    "normal-hitnormal",
    "normal-hitwhistle",
    "normal-hitfinish",
    "normal-hitclap",
    "soft-hitnormal",
    "soft-hitwhistle",
    "soft-hitfinish",
    "soft-hitclap",
    "drum-hitnormal",
    "combobreak",
]


def _slugify(name: str) -> str:
    s = re.sub(r"[^a-zA-Z0-9_-]+", "_", (name or "skin").strip()).strip("_").lower()
    return (s[:48] or "skin")


def parse_skin_ini(text: str) -> dict[str, Any]:
    """Parse key visual fields from an osu! skin.ini."""
    out: dict[str, Any] = {
        "name": "",
        "author": "",
        "cursor_expand": True,
        "cursor_centre": True,
        "hitcircle_overlay_above_number": True,
        "hitcircle_prefix": "default",
        "hitcircle_overlap": -2,
        "combo_colors": [],
        "slider_border": [255, 255, 255],
        "slider_track_override": None,
        "allow_slider_ball_tint": False,
    }
    section = ""
    combos: dict[int, list[int]] = {}
    for raw in (text or "").splitlines():
        line = raw.split("//", 1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1].strip().lower()
            continue
        if ":" not in line:
            continue
        k, v = [p.strip() for p in line.split(":", 1)]
        kl = k.lower()
        if section == "general":
            if kl == "name":
                out["name"] = v
            elif kl == "author":
                out["author"] = v
            elif kl == "cursorexpand":
                out["cursor_expand"] = v in ("1", "true", "True")
            elif kl == "cursorcentre":
                out["cursor_centre"] = v in ("1", "true", "True")
            elif kl == "allowsliderballtint":
                out["allow_slider_ball_tint"] = v in ("1", "true", "True")
            elif kl in ("hitcircleoverlayabovenumber", "hitcircleoverlayabovenumer"):
                out["hitcircle_overlay_above_number"] = v in ("1", "true", "True")
        elif section == "fonts":
            if kl == "hitcircleprefix":
                out["hitcircle_prefix"] = v.replace("\\", "/").strip() or "default"
            elif kl == "hitcircleoverlap":
                try:
                    out["hitcircle_overlap"] = int(float(v))
                except ValueError:
                    pass
        elif section == "colours":
            rgb = [int(x.strip()) for x in v.split(",")[:3] if x.strip().isdigit()]
            if len(rgb) == 3:
                rgb = [max(0, min(255, c)) for c in rgb]
                if kl.startswith("combo") and kl[5:].isdigit():
                    combos[int(kl[5:])] = rgb
                elif kl == "sliderborder":
                    out["slider_border"] = rgb
                elif kl == "slidertrackoverride":
                    out["slider_track_override"] = rgb

    if combos:
        out["combo_colors"] = [combos[k] for k in sorted(combos.keys())]
    else:
        out["combo_colors"] = list(DEFAULT_COMBO_COLORS)
    return out


def refresh_lazer_skins_cache() -> list[dict[str, Any]]:
    """Export installed osu!lazer skins via RealmBridge list-skins (temp copy, read-only)."""
    realm_path = get_client_realm_path()
    if not realm_path.exists() or not REALM_BRIDGE_BIN.exists():
        return []

    with tempfile.TemporaryDirectory(prefix="osu_coach_skins_") as tmpdir:
        tmp = Path(tmpdir)
        rcopy = tmp / "client.realm"
        out_json = tmp / "skins.json"
        copy_file_share_read(realm_path, rcopy)
        proc = subprocess.run(
            [str(REALM_BRIDGE_BIN), "list-skins", str(rcopy), str(out_json)],
            capture_output=True,
            text=True,
            timeout=25,
            **popen_hidden_kwargs(),
        )
        if proc.returncode != 0 or not out_json.exists():
            return []
        skins = json.loads(out_json.read_text(encoding="utf-8"))
        DATA_DIR.mkdir(parents=True, exist_ok=True)
        SKINS_CACHE_PATH.write_text(
            json.dumps({"realm_path": str(realm_path), "mtime": realm_path.stat().st_mtime, "skins": skins}, ensure_ascii=False),
            encoding="utf-8",
        )
        return skins


def _load_lazer_skins(force_refresh: bool = False) -> list[dict[str, Any]]:
    realm_path = get_client_realm_path()
    if not force_refresh and SKINS_CACHE_PATH.exists():
        try:
            cached = json.loads(SKINS_CACHE_PATH.read_text(encoding="utf-8"))
            if cached.get("realm_path") == str(realm_path) and isinstance(cached.get("skins"), list):
                return cached["skins"]
        except Exception:
            pass
    return refresh_lazer_skins_cache()


def _load_custom_skins() -> list[dict[str, Any]]:
    if not CUSTOM_SKINS_DIR.exists():
        return []
    out: list[dict[str, Any]] = []
    for d in sorted(CUSTOM_SKINS_DIR.iterdir()):
        if not d.is_dir():
            continue
        ini_path = None
        files_map: dict[str, str] = {}
        for f in d.rglob("*"):
            if f.is_file():
                rel = f.relative_to(d).as_posix()
                files_map[rel.lower()] = rel
                if f.name.lower() == "skin.ini" and ini_path is None:
                    ini_path = f
        meta = parse_skin_ini(ini_path.read_text(encoding="utf-8", errors="replace")) if ini_path else {}
        out.append({
            "id": f"custom:{d.name}",
            "slug": d.name,
            "name": meta.get("name") or d.name,
            "creator": meta.get("author") or "Импорт .osk",
            "source": "custom",
            "files_count": len(files_map),
            "files": files_map,
        })
    return out


def list_all_skins(force_refresh: bool = False) -> list[dict[str, Any]]:
    """Return all available skins: Built-in vector skin, imported .osk skins, and osu!lazer skins."""
    items: list[dict[str, Any]] = [
        {
            "id": "builtin",
            "name": "Встроенный скин (чистый вектор)",
            "creator": "LAZERIQ",
            "source": "builtin",
            "files_count": 0,
        }
    ]
    for cs in _load_custom_skins():
        items.append({
            "id": cs["id"],
            "name": cs["name"],
            "creator": cs["creator"],
            "source": "custom",
            "files_count": cs["files_count"],
        })
    for ls in _load_lazer_skins(force_refresh=force_refresh):
        items.append({
            "id": f"lazer:{ls['id']}",
            "name": ls.get("name") or ls["id"],
            "creator": ls.get("creator") or "",
            "source": "lazer",
            "files_count": int(ls.get("filesCount") or len(ls.get("files") or {})),
        })
    return items


def _find_skin_files_lookup(skin_id: str) -> tuple[str, dict[str, str], Path | None]:
    """Return (source, lower_filename -> hash_or_relpath, base_dir_if_custom)."""
    if skin_id == "builtin" or not skin_id:
        return "builtin", {}, None
    if skin_id.startswith("custom:"):
        slug = skin_id.split(":", 1)[1]
        base = CUSTOM_SKINS_DIR / slug
        if not base.exists() or not base.is_dir():
            return "builtin", {}, None
        fmap: dict[str, str] = {}
        for f in base.rglob("*"):
            if f.is_file():
                rel = f.relative_to(base).as_posix()
                fmap[rel.lower()] = rel
                fmap.setdefault(f.name.lower(), rel)
        return "custom", fmap, base
    if skin_id.startswith("lazer:"):
        lid = skin_id.split(":", 1)[1]
        for ls in _load_lazer_skins():
            if ls.get("id") == lid:
                fmap = {}
                for k, h in (ls.get("files") or {}).items():
                    kl = k.replace("\\", "/").lower()
                    fmap[kl] = h
                    base_name = kl.rsplit("/", 1)[-1]
                    fmap.setdefault(base_name, h)
                return "lazer", fmap, None
    return "builtin", {}, None


def resolve_skin_asset_path(skin_id: str, rel_key: str) -> Path | None:
    """Resolve an exact skin asset key (e.g. 'hitcircle@2x.png') to a local file path."""
    source, fmap, base_dir = _find_skin_files_lookup(skin_id)
    if source == "builtin":
        return None
    key = rel_key.replace("\\", "/").lstrip("/").lower()
    val = fmap.get(key)
    if not val:
        return None
    if source == "custom" and base_dir is not None:
        p = (base_dir / val).resolve()
        if str(p).startswith(str(base_dir.resolve())) and p.exists():
            return p
        return None
    if source == "lazer" and len(val) >= 2:
        p = get_osu_files_dir() / val[0] / val[:2] / val
        return p if p.exists() else None
    return None


def get_skin_config(skin_id: str) -> dict[str, Any]:
    """Return parsed skin.ini + resolved asset keys & @2x scale flags for the canvas player."""
    if not skin_id or skin_id == "builtin":
        return {
            "id": "builtin",
            "source": "builtin",
            "ini": parse_skin_ini(""),
            "assets": {},
            "digits": {},
            "hitsounds": {},
        }

    source, fmap, _ = _find_skin_files_lookup(skin_id)
    if source == "builtin":
        return get_skin_config("builtin")

    ini_path = resolve_skin_asset_path(skin_id, "skin.ini")
    ini = parse_skin_ini(ini_path.read_text(encoding="utf-8", errors="replace")) if ini_path else parse_skin_ini("")

    def pick_img(base_name: str) -> dict[str, Any] | None:
        bn = base_name.replace("\\", "/").lower()
        for suffix, is2x in (("@2x.png", True), (".png", False), ("@2x.jpg", True), (".jpg", False)):
            cand = bn + suffix
            if cand in fmap:
                return {"file": cand, "is2x": is2x}
        return None

    assets: dict[str, dict[str, Any]] = {}
    for k in VISUAL_KEYS:
        found = pick_img(k)
        if not found and k == "sliderb0":
            found = pick_img("sliderb")
        if found:
            assets[k] = found

    # Combo digits 0..9 using skin.ini HitCirclePrefix
    prefix = (ini.get("hitcircle_prefix") or "default").replace("\\", "/").lower()
    digits: dict[str, dict[str, Any]] = {}
    for d in range(10):
        found = pick_img(f"{prefix}-{d}") or pick_img(f"default-{d}")
        if found:
            digits[str(d)] = found

    # Hitsounds (.wav / .ogg / .mp3)
    hitsounds: dict[str, str] = {}
    for hk in HITSOUND_KEYS:
        for ext in (".wav", ".ogg", ".mp3"):
            cand = hk + ext
            if cand in fmap:
                hitsounds[hk] = cand
                break

    return {
        "id": skin_id,
        "source": source,
        "ini": ini,
        "assets": assets,
        "digits": digits,
        "hitsounds": hitsounds,
    }


def import_osk_bytes(filename: str, raw_bytes: bytes) -> dict[str, Any]:
    """Safely extract an uploaded .osk zip archive into data/skins/<slug>/."""
    if not raw_bytes or len(raw_bytes) > 250 * 1024 * 1024:
        return {"ok": False, "error": "Файл пуст или превышает 250 МБ"}

    stem = Path(filename or "custom_skin.osk").stem
    slug = _slugify(stem)
    CUSTOM_SKINS_DIR.mkdir(parents=True, exist_ok=True)
    target = CUSTOM_SKINS_DIR / slug
    if target.exists():
        shutil.rmtree(target)
    target.mkdir(parents=True, exist_ok=True)

    extracted = 0
    try:
        with tempfile.NamedTemporaryFile(suffix=".osk") as tf:
            tf.write(raw_bytes)
            tf.flush()
            with zipfile.ZipFile(tf.name, "r") as zf:
                for info in zf.infolist():
                    if info.is_dir():
                        continue
                    rel = Path(info.filename.replace("\\", "/"))
                    if rel.is_absolute() or ".." in rel.parts:
                        continue
                    dest = (target / rel).resolve()
                    if not str(dest).startswith(str(target.resolve())):
                        continue
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    with zf.open(info) as src, open(dest, "wb") as dst:
                        shutil.copyfileobj(src, dst)
                    extracted += 1
    except zipfile.BadZipFile:
        shutil.rmtree(target, ignore_errors=True)
        return {"ok": False, "error": "Файл не является корректным .osk/.zip архивом"}
    except Exception as exc:
        shutil.rmtree(target, ignore_errors=True)
        return {"ok": False, "error": f"Ошибка распаковки скина: {exc}"}

    if extracted == 0:
        shutil.rmtree(target, ignore_errors=True)
        return {"ok": False, "error": "В архиве не найдено файлов скина"}

    skin_id = f"custom:{slug}"
    cfg = get_skin_config(skin_id)
    return {
        "ok": True,
        "skin_id": skin_id,
        "name": cfg["ini"].get("name") or stem,
        "files_extracted": extracted,
    }
