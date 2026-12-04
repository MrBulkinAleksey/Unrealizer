#!/usr/bin/env python3
"""Batch-test Unreal game packages through Unrealizer: convert, extract scripts,
render every mesh and map, check the outputs, and report.

  sweep.py run <source>... --out DIR [--game-root DIR] [--profile P] [--cli BIN]
                [--jobs N] [--no-render] [--resume] [--timeout S]
  sweep.py all --out DIR [--sources FILE] [--only IDS] [--list]   # every supported game found
  sweep.py report DIR          # REPORT.md, MATRIX.md, assets.jsonl, summary.json, flagged sheets
  sweep.py sheets DIR          # dense review sheets of every render, by kind
  sweep.py fetch-unrealarchive --game "Unreal Tournament 2004" --types gametypes,mutators --out DIR

A source is a game install, a mod folder, one package file, an archive
(.zip/.rar/.7z) or a UMOD (.umod/.ut2mod/.ut4mod/.umd), a Dreamcast GD-ROM
.cue, or a UE4/UE5 Paks folder or .pak/.utoc. Archives are extracted into
DIR/extracted/<id>. Mods are rendered from a symlinked "game + this mod"
install (DIR/overlay/<id>) so their dependencies resolve the way they would in
the game. Every export of every package ends up as one row in the asset
ledger (DIR/ledger/<id>.jsonl): pass, warn, fail or skipped, with the reason.
See docs/sweep.md.

Python 3.10+ standard library. Pillow enables the image checks and sheets
(numpy makes them faster); PyYAML is needed only by fetch-unrealarchive.
"""

from __future__ import annotations

import argparse
import collections
import contextlib
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import threading
import time
import urllib.request
import zipfile

try:
    from PIL import Image, ImageChops, ImageDraw

    HAS_PIL = True
except ImportError:  # pragma: no cover - depends on the machine
    HAS_PIL = False
try:
    import numpy as np

    HAS_NUMPY = True
except ImportError:  # pragma: no cover
    HAS_NUMPY = False

STEAM_COMMON = Path.home() / ".local/share/Steam/steamapps/common"
DEFAULT_CLI = "unrealizer"

ARCHIVE_EXT = (".zip", ".rar", ".7z")
UMOD_EXT = (".umod", ".ut2mod", ".ut4mod", ".umd")
PAK_EXT = (".pak", ".utoc")
PACKAGE_EXT = {
    ".u", ".utx", ".usx", ".ukx", ".uax", ".umx", ".unr", ".ut2", ".un2", ".ka",
    ".upx", ".upk", ".ut3", ".udk", ".xxx", ".umap", ".uasset",
}  # fmt: skip

# Extension -> install folder, per engine generation. UE3 keeps its CookedPC tree as-is.
UE1_FOLDERS = {
    ".u": "System", ".int": "System", ".ini": "System", ".utx": "Textures",
    ".unr": "Maps", ".uax": "Sounds", ".umx": "Music",
}  # fmt: skip
UE2_FOLDERS = UE1_FOLDERS | {
    ".usx": "StaticMeshes", ".ukx": "Animations", ".ut2": "Maps", ".upl": "System",
    ".ucl": "System", ".upx": "System", ".ka": "KarmaData",
}  # fmt: skip

# Game profiles. `markers`: files (case-insensitive) that identify an install root.
# `standin`: (path in install, mesh) for the in-map shot; only games that have one.
PROFILES: dict[str, dict] = {
    "ut99": dict(
        name="Unreal Tournament (UT99)", engine="ue1", folders=UE1_FOLDERS,
        markers=["System/BotPack.u"], steam="Unreal Tournament",
        scan_names=["Unreal Tournament (UT99"], standin=("System/BotPack.u", "Soldier"),
    ),
    "unreal": dict(
        name="Unreal / Unreal Gold", engine="ue1", folders=UE1_FOLDERS,
        markers=["System/UnrealI.u"], steam="Unreal Gold",
        scan_names=["Unreal (1998)"], standin=None,
    ),
    "ut2004": dict(
        name="Unreal Tournament 2004", engine="ue2", folders=UE2_FOLDERS,
        markers=["System/UT2004.ini", "System/UT2004.exe", "Animations/HumanMaleA.ukx"],
        steam="Unreal Tournament 2004", scan_names=["Unreal Tournament 2004"],
        standin=("Animations/HumanMaleA.ukx", "MercMaleD"),
    ),
    "uc2": dict(
        name="Unreal Championship 2", engine="ue2", folders=UE2_FOLDERS, markers=[],
        steam=None, scan_names=["Championship 2"], standin=None,
    ),
    "unreal2": dict(
        name="Unreal II: The Awakening", engine="ue2", folders=UE2_FOLDERS | {".un2": "Maps"},
        markers=["System/Unreal2.exe", "System/Unreal2.ini"], steam="Unreal II The Awakening",
        scan_names=["Unreal II"], standin=None,
    ),
    "ut3": dict(
        name="Unreal Tournament 3", engine="ue3", folders=None, markers=["UTGame/CookedPC"],
        steam="Unreal Tournament 3", scan_names=["Unreal Tournament 3"], standin=None,
    ),
    "ue4": dict(
        name="UE4/UE5 game (paks)", engine="ue4", folders=None, markers=[],
        steam=None, scan_names=[], standin=None,
    ),
}  # fmt: skip

RENDER_KINDS = (("mesh", "skeletal_meshes"), ("mesh", "vertex_meshes"), ("static", "static_meshes"))

# Asset ledger: export class -> asset class. Everything else is "other".
ASSET_CLASSES = {
    "SkeletalMesh": "skeletal_mesh", "LodMesh": "vertex_mesh", "Mesh": "vertex_mesh",
    "StaticMesh": "static_mesh", "Level": "map", "World": "map", "Class": "script",
    "MeshAnimation": "animation", "Animation": "animation", "AnimSet": "animation",
    "AnimSequence": "animation",
    "Texture": "texture", "Texture2D": "texture", "TextureCube": "texture", "Cubemap": "texture",
    "FractalTexture": "texture", "FireTexture": "texture", "WaterTexture": "texture",
    "WaveTexture": "texture", "WetTexture": "texture", "IceTexture": "texture",
    "Sound": "sound", "SoundNodeWave": "sound", "SoundWave": "sound", "Music": "music",
    "Shader": "material", "Combiner": "material", "FinalBlend": "material", "TexPanner": "material",
    "TexScaler": "material", "TexRotator": "material", "TexOscillator": "material",
    "TexEnvMap": "material", "ConstantColor": "material", "ColorModifier": "material",
    "OpacityModifier": "material", "VertexColor": "material", "FadeColor": "material",
    "Material": "material", "MaterialInstanceConstant": "material",
    "MaterialInstanceTimeVarying": "material", "MaterialInstance": "material",
}  # fmt: skip
PROCEDURAL = {"FractalTexture", "FireTexture", "WaterTexture", "WaveTexture", "WetTexture", "IceTexture"}
MESH_CLASSES = {"skeletal_mesh": "skeletal_meshes", "vertex_mesh": "vertex_meshes", "static_mesh": "static_meshes"}
LEDGER_CLASSES = ("skeletal_mesh", "vertex_mesh", "static_mesh", "animation", "texture", "material",
                  "sound", "music", "map", "script", "package", "other")  # fmt: skip
STATUSES = ("pass", "warn", "fail", "skipped")
# Console files that are not packages but that the CLI converts one at a time.
LOOSE_EXT = {".lin": "map", ".dat": "map", ".pvr": "texture", ".adx": "sound"}
WEAPON_RE = re.compile(r"weapon|pickup|(^|[_/])wp_", re.I)
# Games `sweep.py all` reports on when `unrealizer support` can't be asked.
GAME_IDS = ("unreal", "ut99", "ut99dc", "ut99ps2", "ut2003", "unreal2", "ut2004", "uc1", "uc2",
            "ut3", "ut3-ps3", "ut3-xbox360", "udk", "ut4", "ue5")  # fmt: skip
NOISE_LINES = ("WARNING: radv is not a conformant",)


# ---------------------------------------------------------------------------
# small helpers
# ---------------------------------------------------------------------------


def log(msg: str) -> None:
    print(msg, flush=True)


def now() -> str:
    return time.strftime("%Y-%m-%d %H:%M:%S")


def ext_of(p: str | Path) -> str:
    return os.path.splitext(str(p))[1].lower()


def safe_id(name: str) -> str:
    s = re.sub(r"[^A-Za-z0-9._-]+", "-", name).strip("-.")
    return s or "source"


def ci_find(root: Path, rel: str) -> Path | None:
    """Find `rel` under `root` matching each path part case-insensitively."""
    cur = root
    for part in Path(rel).parts:
        if not cur.is_dir():
            return None
        exact = cur / part
        if exact.exists():
            cur = exact
            continue
        hit = next((c for c in cur.iterdir() if c.name.lower() == part.lower()), None)
        if hit is None:
            return None
        cur = hit
    return cur


def clean_log(text: str) -> str:
    return "\n".join(l for l in text.splitlines() if not l.startswith(NOISE_LINES)).strip()


def run_cmd(cmd: list[str], timeout: float, cwd: str | None = None, env: dict | None = None) -> tuple[int | str, str, float]:
    """Run a command; return (rc or 'timeout'/'error', output, seconds). Never raises."""
    t = time.time()
    try:
        r = subprocess.run(
            cmd, capture_output=True, text=True, errors="replace", timeout=timeout, cwd=cwd, env=env
        )
        return r.returncode, clean_log(r.stdout + "\n" + r.stderr), time.time() - t
    except subprocess.TimeoutExpired as e:
        out = (e.stdout or b"") if isinstance(e.stdout, bytes) else (e.stdout or "")
        if isinstance(out, bytes):
            out = out.decode(errors="replace")
        return "timeout", clean_log(out)[-400:], time.time() - t
    except OSError as e:
        return "error", str(e), time.time() - t


def last_line(text: str) -> str:
    lines = [l for l in text.strip().splitlines() if l.strip()]
    return lines[-1] if lines else ""


def error_line(text: str) -> str:
    """The line that says what went wrong: a Rust panic's message, else the last error line."""
    lines = [l.strip() for l in text.splitlines() if l.strip()]
    for i, l in enumerate(lines):
        if "panicked at" in l:
            nxt = lines[i + 1] if i + 1 < len(lines) else ""
            return "panic: " + (nxt if nxt and not nxt.startswith("note:") else l)
    lines = [l for l in lines if not l.startswith(("note:", "Wrote ", "Standing in"))]
    errs = [l for l in lines if l.lower().startswith(("error", "panic", "warning: failed"))]
    return (errs or lines or [""])[-1]


def sha1_file(p: Path) -> str:
    h = hashlib.sha1()
    with open(p, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


# ---------------------------------------------------------------------------
# sources: extraction, kind, profile and game root
# ---------------------------------------------------------------------------


def fix_backslashes(root: Path) -> None:
    """Windows archives sometimes store 'Maps\\X.ut2' as one file name: make real folders."""
    for d, _, files in os.walk(root):
        for f in files:
            if "\\" not in f:
                continue
            parts = [p for p in f.split("\\") if p not in ("", ".", "..")]
            if not parts:
                continue
            dst = Path(d).joinpath(*parts)
            dst.parent.mkdir(parents=True, exist_ok=True)
            os.replace(Path(d) / f, dst)


def extract_archive(arc: Path, dest: Path) -> str | None:
    """Extract one archive into dest; return an error note or None."""
    dest.mkdir(parents=True, exist_ok=True)
    low = arc.name.lower()
    if low.endswith(".zip"):
        try:
            with zipfile.ZipFile(arc) as z:
                z.extractall(dest)  # zipfile drops absolute and '..' parts
            return None
        except (zipfile.BadZipFile, OSError, NotImplementedError) as e:
            if not shutil.which("7z"):
                return f"zip: {e}"
    if low.endswith(".rar") and shutil.which("unrar"):
        cmd = ["unrar", "x", "-o+", "-idq", str(arc), str(dest) + "/"]
    elif shutil.which("7z"):
        cmd = ["7z", "x", "-y", "-bso0", "-bsp0", f"-o{dest}", str(arc)]
    elif shutil.which("bsdtar"):
        cmd = ["bsdtar", "-xf", str(arc), "-C", str(dest)]
    else:
        return f"no extractor for {arc.name} (install 7z or unrar)"
    rc, out, _ = run_cmd(cmd, 3600)
    return None if rc == 0 else f"{arc.name}: rc={rc} {out[-200:]}"


def extract_gdrom(cue: Path, dest: Path) -> str | None:
    """Dreamcast GD-ROM dump (redump .cue with one .bin per track): copy the files of
    the high-density area's ISO 9660 volume into dest. Returns an error note or None."""
    area = cue.read_text(errors="replace").split("HIGH-DENSITY AREA", 1)
    if len(area) < 2:
        return f"{cue.name}: not a GD-ROM cue"
    tracks, lba = [], 45000  # the high-density area starts at sector 45000
    for name, mode in re.findall(r'FILE "([^"]+)" BINARY\s+TRACK \d+ (\S+)', area[1]):
        f = cue.parent / name
        if not f.is_file():
            return f"{cue.name}: track file missing: {name}"
        n = f.stat().st_size // 2352
        tracks.append((lba, n, f, mode.startswith("MODE1")))
        lba += n
    handles: dict[Path, object] = {}

    def read(sector: int, size: int) -> bytes:
        out = bytearray()
        while len(out) < size:
            t = next((t for t in tracks if t[0] <= sector < t[0] + t[1] and t[3]), None)
            if t is None:
                raise ValueError(f"sector {sector} is outside the data tracks")
            fh = handles.get(t[2]) or handles.setdefault(t[2], open(t[2], "rb"))
            fh.seek((sector - t[0]) * 2352 + 16)  # raw sector: 16 header bytes, 2048 data
            out += fh.read(2048)
            sector += 1
        return bytes(out[:size])

    def walk(extent: int, size: int, folder: Path) -> None:
        data, i = read(extent, size), 0
        while i < len(data):
            n = data[i]
            if n == 0:  # records never cross a sector: skip to the next one
                i = (i // 2048 + 1) * 2048
                continue
            rec, i = data[i:i + n], i + n
            name = rec[33:33 + rec[32]].decode("ascii", "replace").split(";")[0]
            if name in ("\x00", "\x01", "", "..") or "/" in name or "\\" in name:
                continue
            ext, length = struct.unpack_from("<I", rec, 2)[0], struct.unpack_from("<I", rec, 10)[0]
            if rec[25] & 2:
                walk(ext, length, folder / name)
            else:
                folder.mkdir(parents=True, exist_ok=True)
                (folder / name).write_bytes(read(ext, length))

    try:
        pvd = read(45016, 2048)
        if pvd[1:6] != b"CD001":
            return f"{cue.name}: no ISO 9660 volume in the high-density area"
        walk(struct.unpack_from("<I", pvd, 158)[0], struct.unpack_from("<I", pvd, 166)[0], dest)
    except (OSError, ValueError, struct.error, IndexError) as e:
        return f"{cue.name}: {e}"
    finally:
        for fh in handles.values():
            fh.close()
    return None


def unpack_umod(cli: list[str], umod: Path, dest: Path) -> str | None:
    rc, out, _ = run_cmd(cli + ["unpack", str(umod), "-o", str(dest)], 1800)
    return None if rc == 0 else f"umod {umod.name}: {last_line(out)[:200] or rc}"


def expand_nested(cli: list[str], root: Path, notes: list[str], depth: int = 3) -> None:
    """Extract archives and UMODs found inside an extracted tree (next to them, as <file>.x/)."""
    fix_backslashes(root)
    for _ in range(depth):
        changed = False
        for p in sorted(root.rglob("*")):
            low = p.name.lower()
            if not p.is_file() or Path(str(p) + ".x").exists():
                continue
            if low.endswith(ARCHIVE_EXT):
                err = extract_archive(p, Path(str(p) + ".x"))
            elif low.endswith(UMOD_EXT):
                err = unpack_umod(cli, p, Path(str(p) + ".x"))
            elif low.endswith(".cue") and "HIGH-DENSITY AREA" in p.read_text(errors="replace"):
                err = extract_gdrom(p, Path(str(p) + ".x"))
            else:
                continue
            changed = True
            if err:
                notes.append(f"nested {err}")
        fix_backslashes(root)
        if not changed:
            break


def has_markers(root: Path, profile: str) -> bool:
    return root.is_dir() and any(ci_find(root, m) for m in PROFILES[profile]["markers"])


def install_profile(root: Path) -> str | None:
    """Which game install `root` is, from marker files."""
    if not root.is_dir():
        return None
    if ci_find(root, "Content/Paks") or any(root.glob("*/Content/Paks")):
        return "ue4"
    for key in ("ut99", "ut2004", "unreal2", "ut3", "unreal"):
        if has_markers(root, key):
            return key
    return None


def enclosing_install(path: Path) -> tuple[Path, str] | None:
    for parent in [path, *path.parents][:6]:
        prof = install_profile(parent)
        if prof:
            return parent, prof
    return None


def iter_files(root: Path, limit: int = 50000):
    if root.is_file():
        yield root
        return
    n = 0
    for d, _, files in os.walk(root):
        for f in files:
            yield Path(d) / f
            n += 1
            if n >= limit:
                return


def scan_games(cli: list[str], path: Path) -> str:
    rc, out, _ = run_cmd(cli + ["scan", str(path)], 300)
    for line in out.splitlines():
        if "by game:" in line or line.strip().startswith("Game:"):
            return line
    return ""


def guess_profile(cli: list[str], roots: list[Path]) -> str | None:
    """Profile from file types first, then from `unrealizer scan`'s game line."""
    exts: dict[str, int] = {}
    cooked = False
    for r in roots:
        for f in iter_files(r):
            exts[ext_of(f)] = exts.get(ext_of(f), 0) + 1
            cooked = cooked or "cookedpc" in str(f).lower()
    if any(e in exts for e in PAK_EXT) or ".uasset" in exts or ".umap" in exts:
        return "ue4"
    if cooked or any(e in exts for e in (".upk", ".ut3", ".udk")):
        return "ut3"
    if ".un2" in exts:
        return "unreal2"
    if ".ut2" in exts or ".ukx" in exts or ".usx" in exts:
        line = "".join(scan_games(cli, r) for r in roots)
        return "uc2" if "Championship 2" in line else "ut2004"
    line = "".join(scan_games(cli, r) for r in roots)
    if not line:
        return None
    # "Packages by game: A (n), B (m)": first listed wins, but a UT99 hit beats Unreal (UE1 overlap).
    if "Unreal Tournament (UT99" in line:
        return "ut99"
    for key, prof in PROFILES.items():
        if any(n in line for n in prof["scan_names"]):
            return key
    return None


def installed_games(cli: list[str]) -> dict[str, Path]:
    """`unrealizer games` lines look like 'Unreal Tournament 2004 at /path: ...'."""
    rc, out, _ = run_cmd(cli + ["games"], 120)
    found: dict[str, Path] = {}
    for line in out.splitlines():
        m = re.match(r"^(\S.*?) at (/.*?):", line)
        if not m:
            continue
        name, path = m.group(1), Path(m.group(2))
        for key, prof in PROFILES.items():
            if key not in found and (
                any(n in name for n in prof["scan_names"]) or name == prof["name"]
            ):
                found[key] = path
    return found


def default_game_root(cli: list[str], profile: str, cache: dict) -> Path | None:
    if "games" not in cache:
        cache["games"] = installed_games(cli)
    if profile in cache["games"] and has_markers(cache["games"][profile], profile):
        return cache["games"][profile]
    steam = PROFILES[profile].get("steam")
    if steam and (STEAM_COMMON / steam).is_dir():
        return STEAM_COMMON / steam
    return None


# ---------------------------------------------------------------------------
# overlay: "mod installed into the game", made of symlinks
# ---------------------------------------------------------------------------


def stock_folders(game_root: Path, folders: dict[str, str]) -> dict[str, Path]:
    out = {}
    for name in sorted(set(folders.values())):
        d = ci_find(game_root, name)
        if d and d.is_dir():
            out[name] = d
    return out


def build_overlay(dest: Path, game_root: Path | None, mod_roots: list[Path], folders: dict) -> dict:
    """Stock folders first, mod files win; a second mod file with the same name keeps its
    original path. Returns {"where": {abs mod file: overlay path}, "clashes": [...], "overrides": [...]}."""
    shutil.rmtree(dest, ignore_errors=True)
    dest.mkdir(parents=True)
    mod_files: dict[str, list[Path]] = {}
    for root in mod_roots:
        for f in iter_files(root, 200000):
            folder = folders.get(ext_of(f))
            if folder:
                mod_files.setdefault(folder, []).append(f)
    stock = stock_folders(game_root, folders) if game_root else {}
    for name in sorted(set(folders.values())):
        if name not in mod_files and name in stock:
            os.symlink(stock[name], dest / name)  # untouched stock folder: link it whole
            continue
        (dest / name).mkdir(exist_ok=True)
        if name in stock:
            for f in stock[name].iterdir():
                os.symlink(f, dest / name / f.name)
    where, clashes, overrides = {}, [], []
    for name, files in mod_files.items():
        lower_names = {p.name.lower(): p.name for p in (dest / name).iterdir()}
        from_mod: set[str] = set()
        for f in sorted(files):
            existing = lower_names.get(f.name.lower())
            if f.name.lower() in from_mod:
                clashes.append(str(f))  # two mod files, one name: keep original path
                continue
            if existing is not None:
                overrides.append(f"{name}/{existing}")
                (dest / name / existing).unlink()
            from_mod.add(f.name.lower())
            link = dest / name / f.name
            os.symlink(f, link)
            lower_names[f.name.lower()] = f.name
            where[str(f)] = str(link)
    return {"where": where, "clashes": clashes, "overrides": overrides}


# ---------------------------------------------------------------------------
# automatic checks
# ---------------------------------------------------------------------------


def written(path: Path, tries: int = 3) -> bool:
    """True when another process has just written `path`. NFS can still say "no such file"
    for a moment after we removed the old one: retry."""
    for k in range(tries):
        if path.exists():
            return True
        if k < tries - 1:
            time.sleep(0.5)
    return False


def open_image(path: Path, tries: int = 3):
    """Open and decode an image. A file just written over NFS can read short: retry."""
    for k in range(tries):
        try:
            im = Image.open(path)
            im.load()
            return im
        except Exception:  # noqa: BLE001
            if k == tries - 1:
                raise
            time.sleep(0.5)


def check_png(png: Path) -> dict:
    """Coverage (non-transparent share), mostly-white share, magenta share, mean brightness."""
    if not HAS_PIL:
        return {"checks": "skipped (Pillow missing)"}
    im = open_image(png).convert("RGBA")
    if HAS_NUMPY:
        a = np.asarray(im).astype(np.float32)
        alpha = a[..., 3] > 8
        cov = float(alpha.mean())
        if cov == 0:
            return {"coverage": 0.0}
        rgb = a[..., :3][alpha] / 255.0
        mx, mn = rgb.max(1), rgb.min(1)
        white = float(((mx > 0.85) & ((mx - mn) < 0.06)).mean())
        magenta = float(((rgb[:, 0] > 0.8) & (rgb[:, 2] > 0.8) & (rgb[:, 1] < 0.25)).mean())
        mean = float(rgb.mean())
    else:
        im.thumbnail((128, 128))
        px = [p for p in im.getdata() if p[3] > 8]
        cov = len(px) / max(1, im.width * im.height)
        if not px:
            return {"coverage": 0.0}
        white = sum(1 for r, g, b, _ in px if max(r, g, b) > 216 and max(r, g, b) - min(r, g, b) < 16)
        magenta = sum(1 for r, g, b, _ in px if r > 204 and b > 204 and g < 64)
        white, magenta = white / len(px), magenta / len(px)
        mean = sum(r + g + b for r, g, b, _ in px) / (3 * 255 * len(px))
    return {
        "coverage": round(cov, 4),
        "white": round(white, 3),
        "magenta": round(magenta, 3),
        "mean": round(mean, 3),
    }


def image_diff(a: Path, b: Path) -> float | None:
    """Mean absolute difference of two renders, 0..1 (None when they can't be compared)."""
    try:
        x, y = open_image(a).convert("RGBA"), open_image(b).convert("RGBA")
        if x.size != y.size:
            return None
        hist = ImageChops.difference(x, y).histogram()
        total = sum(v * (i % 256) for i, v in enumerate(hist))
        return total / (255.0 * 4 * x.width * x.height)
    except Exception:  # noqa: BLE001
        return None


def texture_note(png: Path) -> str | None:
    """'transparent' (alpha 0 everywhere), 'solid' (one colour) or None."""
    ext = open_image(png).convert("RGBA").getextrema()
    if ext[3][1] == 0:
        return "transparent"
    return "solid" if all(lo == hi for lo, hi in ext) else None


def wav_info(path: Path) -> tuple[str | None, bytes, int, int]:
    """(problem, fmt chunk, data offset, data size). Parses RIFF chunks directly, so
    ADPCM and other non-PCM WAVs are fine."""
    try:
        with open(path, "rb") as f:
            head = f.read(12)
            if len(head) < 12 or head[:4] != b"RIFF" or head[8:12] != b"WAVE":
                return "unreadable: not RIFF/WAVE", b"", 0, 0
            fmt = None
            while True:
                ch = f.read(8)
                if len(ch) < 8:
                    return "unreadable: no data chunk", b"", 0, 0
                cid, size = ch[:4], struct.unpack("<I", ch[4:])[0]
                if cid == b"fmt ":
                    fmt = f.read(size + (size & 1))[:size]
                    continue
                if cid == b"data":
                    if fmt is None:
                        return "unreadable: data before fmt", b"", 0, 0
                    return ("empty" if size == 0 else None), fmt, f.tell(), size
                f.seek(size + (size & 1), 1)
    except OSError as e:
        return f"unreadable: {e}", b"", 0, 0


def wav_problem(path: Path) -> str | None:
    """None if the WAV has a non-empty data chunk; 'empty' or 'unreadable: why' otherwise."""
    return wav_info(path)[0]


def wav_note(path: Path) -> str | None:
    """For a readable WAV: 'silent' (PCM, every sample the same), 'short' (under 10 ms) or None."""
    why, fmt, offset, size = wav_info(path)
    if why or len(fmt) < 16:
        return None
    tag, _, _, byte_rate, align, _ = struct.unpack("<HHIIHH", fmt[:16])
    if tag == 1 and align:
        with open(path, "rb") as f:
            f.seek(offset)
            data = f.read(min(size, 8 << 20))
        data = data[: len(data) - len(data) % align]
        if data and data == data[:align] * (len(data) // align):
            return "silent"
    return "short" if byte_rate and size / byte_rate < 0.01 else None


def sound_problem(path: Path) -> str | None:
    """Problem with an exported sound or music file of any type, or None."""
    try:
        if path.stat().st_size == 0:
            return "empty"
        if path.suffix.lower() == ".wav":
            return wav_problem(path)
        if path.suffix.lower() == ".ogg":
            with open(path, "rb") as f:
                return None if f.read(4) == b"OggS" else "unreadable: not an Ogg file"
    except OSError as e:
        return f"unreadable: {e}"
    return None


def safe_name(name: str) -> str:
    """The file name `unrealizer batch` writes for an export name."""
    return "".join(c if c.isalnum() or c in "_-." else "_" for c in name)


def gltf_check(path: Path) -> dict:
    """Triangles, bounds, animations and unresolved textures of a converted glTF, from
    its JSON (and the closure.json next to it) alone."""
    try:
        g = json.loads(path.read_text())
    except (OSError, ValueError) as e:
        return {"problem": f"unreadable glTF: {e}"[:200]}
    acc = g.get("accessors") or []
    tris, lo, hi = 0, [float("inf")] * 3, [float("-inf")] * 3
    try:
        for m in g.get("meshes") or []:
            for prim in m.get("primitives") or []:
                pos = acc[prim["attributes"]["POSITION"]]
                if prim.get("mode", 4) == 4:
                    tris += (acc[prim["indices"]]["count"] if "indices" in prim else pos["count"]) // 3
                for k in range(3):
                    a, b = pos["min"][k], pos["max"][k]
                    lo[k] = min(lo[k], float("nan") if a is None else a)
                    hi[k] = max(hi[k], float("nan") if b is None else b)
        anims = []
        for a in g.get("animations") or []:
            keys, dur = 0, 0.0
            for smp in a.get("samplers") or []:
                inp = acc[smp["input"]]
                keys = max(keys, inp.get("count", 0))
                dur = max(dur, (inp.get("max") or [0])[0] or 0)
            bones = any((ch.get("target") or {}).get("path") != "weights" for ch in a.get("channels") or [])
            anims.append((a.get("name") or "", keys, dur, len(a.get("channels") or []), bones))
    except (KeyError, IndexError, TypeError) as e:
        return {"problem": f"broken glTF: {type(e).__name__} {e}"[:200]}
    out: dict = {"triangles": tris, "anims": len(anims)}
    vals = lo + hi
    if tris == 0:
        out["problem"] = "no triangles"
    elif any(v != v or abs(v) == float("inf") for v in vals):
        out["problem"] = "bounds are not numbers"
    elif max(abs(v) for v in vals) > 1e5:
        out["problem"] = f"bounds are huge ({max(abs(v) for v in vals):.3g} m)"
    bad = [x[0] for x in anims if x[1] == 0 or x[3] == 0]
    if bad:
        out["bad_anims"], out["bad_anim_names"] = len(bad), bad[:10]
    # The pose shot: the middle of the bone animation with the most keys. `render` does not
    # play vertex (morph-weight) animation, so UE1 vertex meshes get no pose shot.
    moving = [x for x in anims if x[1] > 1 and x[2] > 0 and x[4]]
    if moving:
        name, _, dur, _, _ = max(moving, key=lambda x: x[1])
        out["pose"] = [name, round(dur / 2, 3)]
    closure = path.with_name("closure.json")
    if closure.exists():
        with contextlib.suppress(OSError, ValueError, AttributeError, TypeError):
            entries = json.loads(closure.read_text())["manifest"]["entries"]
            tex = [e for e in entries if e.get("source_class") == "Texture"]
            ok = {e.get("source_name") for e in tex if e.get("status") == "resolved"}
            missing = {e.get("source_name") for e in tex if e.get("status") != "resolved"} - ok
            if missing:
                out["unresolved_textures"] = len(missing)
    return out


def mesh_checks(conv: Path, packages: list[dict]) -> dict[tuple, dict]:
    """gltf_check for every mesh glTF batch wrote: {(package, 'mesh'|'static', safe name): check}."""
    out = {}
    for p in packages:
        base = conv / p.get("out_prefix", "")
        for o in p.get("outputs") or []:
            parts = o.split("/")
            if not o.endswith(".gltf") or len(parts) < 3:
                continue
            stem = parts[-1][:-5]
            if parts[-3] == "meshes" and parts[-2] == stem:
                out[(p["path"], "mesh", stem.lower())] = gltf_check(base / o)
            elif parts[-2] == "static-meshes":
                out[(p["path"], "static", stem.lower())] = gltf_check(base / o)
    return out


def output_checks(conv: Path, packages: list[dict]) -> tuple[dict, dict, list[dict], dict]:
    """Check batch's texture and sound files and map.json. The last value maps
    (package, 'textures'|'sounds', lower-case file stem) to (status, reason) for the ledger."""
    tex = {"total": 0, "solid_color": 0, "transparent": 0, "unreadable": 0, "solid_examples": [], "examples": []}
    snd = {"total": 0, "empty": 0, "unreadable": 0, "silent": 0, "short": 0, "examples": []}
    maps = []
    items: dict[tuple, tuple[str, str]] = {}
    for p in packages:
        base = conv / p.get("out_prefix", "")
        for o in p.get("outputs") or []:
            f = base / o
            parts = o.split("/")
            folder = parts[-2] if len(parts) > 1 else ""
            key = (p["path"], folder, Path(o).stem.lower())
            nested = "/map/" in o or "/meshes/" in o or "/static-meshes/" in o
            if o.endswith("/map.json"):
                maps.append(map_summary(p["path"], f))
            elif folder == "textures" and o.endswith(".png") and not nested:
                tex["total"] += 1
                items[key] = ("pass", "")
                if not HAS_PIL:
                    continue
                try:
                    note = texture_note(f)
                except Exception as e:  # noqa: BLE001 - any decode failure counts
                    tex["unreadable"] += 1
                    items[key] = ("fail", f"PNG unreadable: {e}"[:200])
                    if len(tex["examples"]) < 10:
                        tex["examples"].append(f"{o}: {e}")
                    continue
                if note == "solid":
                    tex["solid_color"] += 1
                    items[key] = ("warn", "one solid colour")
                    if len(tex["solid_examples"]) < 10:
                        tex["solid_examples"].append(o)
                elif note == "transparent":
                    tex["transparent"] += 1
                    items[key] = ("warn", "fully transparent")
            elif folder == "textures" and o.endswith(".png") and "/map/" in o:
                items[(p["path"], "map-textures", key[2])] = ("pass", "exported with the map")
            elif folder == "sounds" and not nested:
                snd["total"] += 1
                why = sound_problem(f)
                note = None if why or not o.lower().endswith(".wav") else wav_note(f)
                if why:
                    snd["empty" if why == "empty" else "unreadable"] += 1
                    items[key] = ("fail", f"sound {why}")
                    if len(snd["examples"]) < 10:
                        snd["examples"].append(f"{o}: {why}")
                elif note:
                    snd[note] += 1
                    items[key] = ("warn", "silent (every sample the same)" if note == "silent" else "under 10 ms long")
                else:
                    items[key] = ("pass", "")
    return tex, snd, maps, items


def map_summary(pkg: str, f: Path) -> dict:
    try:
        m = json.loads(f.read_text())
    except (OSError, ValueError) as e:
        return {"package": pkg, "error": str(e)[:200], "resolved": 0, "unresolved": 0}
    res = m.get("textures_resolved")
    unres = m.get("textures_unresolved") or []
    return {
        "package": pkg,
        "resolved": res if isinstance(res, int) else len(res or []),
        "unresolved": len(unres),
        "unresolved_pkgs": sorted({str(t).split(".")[0] for t in unres})[:20],
        "warnings": [
            d.get("message")
            for d in (m.get("report") or {}).get("decisions", [])
            if d.get("severity") != "info"
        ][:5],
    }


# ---------------------------------------------------------------------------
# run
# ---------------------------------------------------------------------------


class UnitLog:
    """Append-only record of finished units (one JSON per line), for --resume."""

    def __init__(self, path: Path, resume: bool):
        self.path = path
        self.lock = threading.Lock()
        self.done: dict[str, dict] = {}
        if resume and path.exists():
            for line in path.read_text().splitlines():
                try:
                    rec = json.loads(line)
                    self.done[rec["key"]] = rec
                except (ValueError, KeyError):
                    continue
        elif path.exists():
            path.unlink()
        path.parent.mkdir(parents=True, exist_ok=True)

    def add(self, rec: dict) -> dict:
        with self.lock:
            self.done[rec["key"]] = rec
            with open(self.path, "a") as f:
                f.write(json.dumps(rec) + "\n")
        return rec


class Sweep:
    def __init__(self, args):
        self.args = args
        self.out = Path(args.out).resolve()
        self.cli = [args.cli]
        self.extra = []  # engine flags passed to every CLI call
        for flag in ("ue", "usmap", "aes_key"):
            v = getattr(args, flag, None)
            if v:
                self.extra += [f"--{flag.replace('_', '-')}", v]
        self.cache: dict = {}
        self.env: dict | None = None  # set per source (standalone sources switch off the game search)
        for d in ("results", "work", "converted", "shots", "extracted", "ledger"):
            (self.out / d).mkdir(parents=True, exist_ok=True)

    def run(self, cmd: list[str], timeout: float) -> tuple[int | str, str, float]:
        return run_cmd(cmd, timeout, env=self.env)

    # -- per-source plan ---------------------------------------------------

    def plan(self, source: Path, sid: str) -> dict:
        """Work out kind, roots to batch, profile, game root. May extract archives."""
        a = self.args
        info: dict = {"id": sid, "source": str(source), "notes": []}
        low = source.name.lower()
        roots = [source]
        if source.is_file() and (low.endswith(ARCHIVE_EXT) or low.endswith(UMOD_EXT) or low.endswith(".cue")):
            dest = self.out / "extracted" / sid
            done = dest / ".sweep-extracted"
            if not (a.resume and done.exists()):
                shutil.rmtree(dest, ignore_errors=True)
                if low.endswith(ARCHIVE_EXT):
                    err = extract_archive(source, dest)
                elif low.endswith(".cue"):
                    err = extract_gdrom(source, dest)
                else:
                    err = unpack_umod(self.cli, source, dest)
                if err:
                    info["notes"].append(f"extract: {err}")
                expand_nested(self.cli, dest, info["notes"])
                done.write_text("\n".join(info["notes"]))
            else:
                info["notes"] += [n for n in done.read_text().splitlines() if n]
            roots, info["kind"] = [dest], "archive"
        elif source.is_dir():
            umods = [f for f in iter_files(source) if f.name.lower().endswith(UMOD_EXT)]
            for u in umods:  # never write into the source: unpack next to the results
                dest = self.out / "extracted" / sid / (safe_id(u.name) + ".x")
                if not (a.resume and dest.exists()):
                    shutil.rmtree(dest, ignore_errors=True)
                    err = unpack_umod(self.cli, u, dest)
                    if err:
                        info["notes"].append(err)
                    else:
                        info["notes"].append(f"unpacked {u.name}")
                if dest.exists():
                    roots.append(dest)
        # profile and game root
        standalone = bool(getattr(a, "standalone", False))
        inst = enclosing_install(source) if not info.get("kind") and not standalone else None
        if inst and source.suffix.lower() not in PAK_EXT:
            game_root, profile = inst
            info["kind"] = "install" if inst[0] == source else "package-in-install"
        else:
            profile = a.profile or guess_profile(self.cli, roots)
            game_root = None
            info.setdefault("kind", "paks" if profile == "ue4" else ("package" if source.is_file() else "mod"))
        if a.profile:
            profile = a.profile
        if standalone:  # a whole game of its own (a console disc): no stock install behind it
            info["standalone"] = True
        elif a.game_root and info["kind"] not in ("install", "package-in-install"):
            game_root = Path(a.game_root).resolve()
        elif game_root is None and profile and profile != "ue4":
            game_root = default_game_root(self.cli, profile, self.cache)
        if profile == "ue4" or source.suffix.lower() in PAK_EXT:
            profile, info["kind"] = "ue4", "paks"
        info["profile"] = profile
        info["game"] = getattr(a, "game", None) or profile or "?"
        info["game_root"] = str(game_root) if game_root else None
        info["roots"] = [str(r) for r in roots]
        if profile and info["kind"] in ("mod", "archive", "package") and not game_root and not standalone:
            info["notes"].append("no game install found: dependencies on stock packages will not resolve (use --game-root)")
        return info

    def search_dirs(self, info: dict, roots: list[Path]) -> list[str]:
        dirs: list[str] = []
        for r in roots:
            if r.is_dir():
                dirs += sorted(
                    {str(f.parent) for f in iter_files(r) if ext_of(f) in PACKAGE_EXT}
                )
        root = Path(info["game_root"]) if info.get("game_root") else None
        prof = PROFILES.get(info.get("profile") or "", {})
        if root and info["kind"] != "install":
            if prof.get("folders"):
                dirs += [str(p) for p in stock_folders(root, prof["folders"]).values()]
            elif prof.get("engine") == "ue3":
                cooked = ci_find(root, "UTGame/CookedPC") or root
                dirs += sorted({str(f.parent) for f in iter_files(cooked, 200000) if ext_of(f) in PACKAGE_EXT})
        seen, out = set(), []
        for d in dirs:
            if d not in seen:
                seen.add(d)
                out.append(d)
        return out

    # -- steps -----------------------------------------------------------

    def run_batch(self, info: dict, units: UnitLog) -> list[dict]:
        a = self.args
        conv = self.out / "converted" / info["id"]
        roots = [Path(r) for r in info["roots"]]
        search = [] if info["kind"] == "paks" else self.search_dirs(info, roots)
        packages: list[dict] = []
        info["batch"] = []
        for k, root in enumerate(roots):
            prefix = "" if k == 0 else f"_extra/{root.name}"
            out_dir = conv / prefix if prefix else conv
            key = f"batch|{k}"
            report = out_dir / "batch-report.json"
            rec = units.done.get(key)
            if not (rec and report.exists()):
                cmd = self.cli + ["batch", str(root), "-o", str(out_dir), "-j", str(a.jobs),
                                  "--timeout", str(a.timeout)] + self.extra
                for d in search:
                    cmd += ["--search", d]
                rc, out, dt = self.run(cmd, a.batch_timeout)
                rec = units.add({"key": key, "rc": rc, "seconds": round(dt, 1), "tail": out[-1500:],
                                 "search_dirs": len(search)})
            info["batch"].append({k2: rec.get(k2) for k2 in ("rc", "seconds", "tail", "search_dirs")})
            if not report.exists():
                if "no Unreal packages found" in (rec.get("tail") or ""):
                    info["batch"][-1]["empty"] = True  # a root with only loose files is not an error
                else:
                    info["notes"].append(f"batch wrote no report for {root} (rc={rec.get('rc')})")
                continue
            rep = json.loads(report.read_text())
            info.setdefault("tool_version", rep.get("tool_version"))
            for p in rep.get("packages", []):
                p["root"] = k
                p["out_prefix"] = prefix
                rel = p.get("path") or ""
                p["abs"] = str(root if root.is_file() else root / rel)
                if prefix:
                    p["path"] = f"{prefix}/{rel}"
                packages.append(p)
        return packages

    def run_scripts(self, info: dict, packages: list[dict], units: UnitLog) -> list[dict]:
        a = self.args
        out = self.out / "converted" / info["id"] / "_scripts"

        def todo(p):
            c = p.get("contents") or {}
            return (p["path"].lower().endswith(".u") or (c.get("classes") or 0) > 0) and p.get("status") != "unreadable"

        def one(p):
            key = f"script|{p['path']}"
            if key in units.done:
                return units.done[key]
            cmd = self.cli + ["script", "extract", self.pkg_arg(info, p), "-o", str(out)] + self.extra
            rc, log_text, dt = self.run(cmd, a.timeout)
            msg = last_line(log_text) if rc == 0 else error_line(log_text)
            if rc == 0 and re.search(r"\b0 classes", msg):
                rc = "no-source"
            return units.add({"key": key, "path": p["path"], "classes": (p.get("contents") or {}).get("classes"),
                              "rc": rc, "seconds": round(dt, 2), "msg": msg[:300]})

        with ThreadPoolExecutor(a.jobs) as ex:
            return list(ex.map(one, [p for p in packages if todo(p)]))

    def run_lists(self, info: dict, packages: list[dict], units: UnitLog) -> dict[str, dict]:
        """`unrealizer list` on every package: all its exports, grouped for the ledger.
        Not for paks: `run_paks` lists those."""
        a = self.args
        if info["kind"] == "paks":
            return {}

        def one(p):
            key = f"list|{p['path']}"
            if key in units.done:
                return units.done[key]
            rc, out, _ = self.run(self.cli + ["--json", "list", p["abs"]] + self.extra, a.timeout)
            rec = {"key": key, "path": p["path"], "rc": rc}
            exports = parse_exports(out) if rc == 0 else None
            if exports is None:
                rec |= {"rc": rc if rc != 0 else "bad-json", "msg": error_line(out)[:200]}
            else:
                assets: dict[str, list[str]] = {}
                other: dict[str, int] = {}
                for cls, name in exports:
                    if cls in ASSET_CLASSES:
                        assets.setdefault(cls, []).append(name)
                    else:
                        other[cls] = other.get(cls, 0) + 1
                rec |= {"assets": assets, "other": other}
            return units.add(rec)

        with ThreadPoolExecutor(a.jobs) as ex:
            return {r["path"]: r for r in ex.map(one, [p for p in packages if p.get("status") != "unreadable"])}

    def run_music(self, info: dict, packages: list[dict], units: UnitLog) -> dict[str, dict]:
        """`unrealizer export-sound --all` on every package that holds music (batch skips music)."""
        a = self.args
        out = self.out / "converted" / info["id"] / "_music"

        def one(p):
            key = f"music|{p['path']}"
            dest = out / p["path"]
            if key in units.done and (units.done[key].get("rc") != 0 or dest.is_dir()):
                return units.done[key]
            rc, log_text, dt = self.run(self.cli + ["export-sound", self.pkg_arg(info, p), "--all", "-o", str(dest)] + self.extra, a.timeout)
            files = sorted(f for f in dest.rglob("*") if f.is_file()) if dest.is_dir() else []
            return units.add({"key": key, "path": p["path"], "rc": rc, "seconds": round(dt, 2),
                              "files": {f.stem.lower(): sound_problem(f) for f in files},
                              "msg": (last_line(log_text) if rc == 0 else error_line(log_text))[:300]})

        todo = [p for p in packages if (p.get("contents") or {}).get("music") and p.get("status") != "unreadable"]
        with ThreadPoolExecutor(a.jobs) as ex:
            return {r["path"]: r for r in ex.map(one, todo)}

    def run_loose(self, info: dict, packages: list[dict], units: UnitLog) -> list[dict]:
        """Console files outside packages: linear-load map streams (.lin, Dreamcast .dat) go
        through `convert --to gltf` and a render of the result, Dreamcast .pvr textures through
        `export-texture`, .adx sounds through `export-sound`. Returns ledger-ready records."""
        a = self.args
        if info["kind"] == "paks":
            return []
        out = self.out / "converted" / info["id"] / "_loose"
        shots = self.out / "shots" / info["id"]
        handled = {p["abs"] for p in packages}
        todo = []
        for k, root in enumerate(Path(r) for r in info["roots"]):
            for f in iter_files(root, 200000) if root.is_dir() else []:
                if ext_of(f) in LOOSE_EXT and str(f) not in handled:
                    rel = f.relative_to(root).as_posix()
                    todo.append((f, rel if k == 0 else f"_extra/{root.name}/{rel}"))

        def one(item):
            f, rel = item
            key = f"loose|{rel}"
            if key in units.done:
                return units.done[key]
            cls = LOOSE_EXT[ext_of(f)]
            rec = {"key": key, "path": rel, "class": cls, "status": "pass", "reason": ""}
            dest = out / rel

            def why(rc, text) -> str:
                return "timed out" if rc == "timeout" else (error_line(text)[-200:] or "no file written")

            if cls == "map":
                _, text, _ = self.run(self.cli + ["scan", str(f)], a.timeout)
                if "linear-load" not in text:
                    return None  # some other .dat or .lin: not an Unreal stream
                if "map stream" not in text:
                    return units.add(rec | {"status": "skipped", "reason": "linear-load stream with no map in it"})
                rc, text, _ = self.run(self.cli + ["convert", str(f), "--to", "gltf", "-o", str(dest)] + self.extra, a.timeout)
                gltf = next(iter(sorted(dest.glob("*.gltf"))), None) if dest.is_dir() else None
                if rc != 0 or not gltf:
                    rec |= {"status": "fail", "reason": "convert: " + why(rc, text)}
                elif a.render:
                    shots.mkdir(parents=True, exist_ok=True)
                    png = shots / (re.sub(r"[\x00/]", "_", rel.replace("/", "__"))[:200] + ".png")
                    png.unlink(missing_ok=True)
                    rc, text, _ = self.run(self.cli + ["render", str(gltf), "-o", str(png), "--width", "640", "--height", "480",
                                                       "--transparent", "--shot", "three-quarter"], a.timeout)
                    if rc != 0 or not written(png):
                        rec |= {"status": "fail", "reason": "render: " + why(rc, text)}
                    else:
                        rec["render"] = str(png)
                        with contextlib.suppress(Exception):
                            if check_png(png).get("coverage", 1) == 0:
                                rec |= {"status": "fail", "reason": "blank render"}
                if rec["status"] == "pass":
                    unresolved = map_summary(rel, dest / "map.json").get("unresolved")
                    if unresolved:
                        rec |= {"status": "warn", "reason": f"{unresolved} unresolved texture(s)"}
                return units.add(rec)
            target = dest.with_suffix(".png" if cls == "texture" else ".wav")
            target.parent.mkdir(parents=True, exist_ok=True)
            rc, text, _ = self.run(self.cli + ["export-texture" if cls == "texture" else "export-sound", str(f), "-o", str(target)], a.timeout)
            if rc != 0 or not written(target):
                rec |= {"status": "fail", "reason": "export: " + why(rc, text)}
            elif cls == "texture" and HAS_PIL:
                try:
                    note = texture_note(target)
                except Exception as e:  # noqa: BLE001
                    rec |= {"status": "fail", "reason": f"PNG unreadable: {e}"[:200]}
                else:
                    if note:
                        rec |= {"status": "warn", "reason": "one solid colour" if note == "solid" else "fully transparent"}
            elif cls == "sound":
                bad = sound_problem(target)
                if bad:
                    rec |= {"status": "fail", "reason": f"sound {bad}"}
                else:
                    note = wav_note(target)
                    if note:
                        rec |= {"status": "warn", "reason": "silent (every sample the same)" if note == "silent" else "under 10 ms long"}
            return units.add(rec)

        with ThreadPoolExecutor(a.jobs) as ex:
            return [r for r in ex.map(one, todo) if r]

    def run_paks(self, info: dict, packages: list[dict], units: UnitLog) -> list[dict]:
        """UE4/UE5 archives. batch writes one file per package and lists no contents, so the
        ledger rows come from `list` and that one file: a mesh is checked (its glTF) and
        rendered from the archive, a texture and a sound file are checked. batch does not
        convert maps from archives, so each .umap goes through `convert --to gltf` and a
        render of the result. Returns one record per package with its ledger rows."""
        a = self.args
        if info["kind"] != "paks":
            return []
        conv = self.out / "converted" / info["id"]
        shots = self.out / "shots" / info["id"]
        shots.mkdir(parents=True, exist_ok=True)
        game = ["--game", info["source"]] + self.extra

        def why(rc, text) -> str:
            return "timed out" if rc == "timeout" else (error_line(text)[-200:] or "no file written")

        def shoot(src: str, rel: str, size: tuple[int, int], extra: list[str]) -> dict:
            png = shots / (re.sub(r"[\x00/]", "_", rel.replace("/", "__"))[:200] + ".png")
            png.unlink(missing_ok=True)
            rc, text, _ = self.run(self.cli + ["render", src, "-o", str(png), "--width", str(size[0]), "--height", str(size[1]),
                                               "--transparent", "--shot", "three-quarter"] + extra, a.timeout)
            r = {"png": str(png), "rc": rc}
            if rc != 0 or not written(png):
                r["error"] = ("timed out after %ss" % a.timeout) if rc == "timeout" else (text[-400:] or f"rc={rc}, no image")
            else:
                try:
                    r |= check_png(png)
                except Exception as e:  # noqa: BLE001
                    r["error"] = f"png: {e}"
            return r

        def convert_map(path: str) -> tuple[str, str, dict]:
            dest = conv / "_maps" / path[: -len(".umap")]
            rc, text, _ = self.run(self.cli + ["convert", path, "--to", "gltf", "-o", str(dest)] + game, a.timeout)
            gltf = next(iter(sorted(dest.glob("*.gltf"))), None) if dest.is_dir() else None
            if rc != 0 or not gltf:
                return "fail", "map not converted: " + why(rc, text), {}
            g = gltf_check(gltf)
            if g.get("problem") == "no triangles":
                return "warn", "converted, but the map has no geometry (0 triangles)", {}
            if g.get("problem"):
                return "fail", g["problem"], {}
            extra = {"triangles": g["triangles"]}
            if a.render:
                r = shoot(str(gltf), path, (640, 480), [])
                if r.get("error"):
                    return "fail", "render timed out" if r["rc"] == "timeout" else "render: " + error_line(r["error"])[-200:], extra
                if r.get("coverage", 1) == 0:
                    return "fail", "blank render", extra
                extra["render"] = r["png"]
            unresolved = map_summary(path, dest / "map.json").get("unresolved")
            if unresolved:
                return "warn", f"{unresolved} unresolved texture(s)", extra
            return "pass", "" if a.render else "converted, not rendered", extra

        def check_output(path: str, out: str) -> tuple[str, str, str, dict]:
            """(kind, status, reason, extra) for the one file batch wrote for a package."""
            f, ext = conv / out, Path(out).suffix.lower()
            if ext == ".gltf":
                g = gltf_check(f)
                r = shoot(path, path, (360, 360), game) if a.render else None
                extra = {k: g[k] for k in ("triangles", "anims") if k in g}
                if r and not r.get("error"):
                    extra["render"] = r["png"]
                return ("mesh", *judge_mesh("mesh", True, r, None, g, None), extra)
            if ext in (".ogg", ".wav"):
                bad = sound_problem(f)
                note = None if bad or ext != ".wav" else wav_note(f)
                if bad:
                    return "sound", "fail", f"sound {bad}", {}
                if note:
                    return "sound", "warn", "silent (every sample the same)" if note == "silent" else "under 10 ms long", {}
                return "sound", "pass", "", {}
            if ext == ".png" and HAS_PIL:
                try:
                    note = texture_note(f)
                except Exception as e:  # noqa: BLE001
                    return "texture", "fail", f"PNG unreadable: {e}"[:200], {}
                if note:
                    return "texture", "warn", "one solid colour" if note == "solid" else "fully transparent", {}
            return ("texture" if ext in (".png", ".tga", ".exr") else "other"), "pass", "", {}

        def one(p):
            path, st = p["path"], str(p.get("status"))
            key = f"pak|{path}"
            if key in units.done:
                return units.done[key]
            notes = "; ".join(p.get("notes") or []) if isinstance(p.get("notes"), list) else str(p.get("notes") or "")
            rows: list[dict] = []

            def row(cls: str, obj: str, status: str, reason: str = "", **extra) -> None:
                rows.append({"class": cls, "object": obj, "status": status, "reason": reason} | extra)

            rc, text, _ = self.run(self.cli + ["--json", "list", path] + game, a.timeout)
            exports = (parse_exports(text) if rc == 0 else None) or []
            is_map = path.lower().endswith(".umap")
            outs = [] if is_map else list(p.get("outputs") or [])
            # batch writes one file per package, or one per page for a font
            # package with several textures (in export order).
            checks = [(o, check_output(path, o)) for o in outs]
            other: dict[str, int] = {}
            if is_map:
                status, reason, extra = convert_map(path)
                row("map", Path(path).stem, status, reason, **extra)
            for cls, name in exports:
                ac = ASSET_CLASSES.get(cls)
                kind = "mesh" if ac in MESH_CLASSES else ac
                if is_map or ac is None or ac == "map":
                    other[cls] = other.get(cls, 0) + 1
                elif name.startswith("Default__"):
                    row(ac, name, "skipped", "class default object, not an asset")
                elif any(w[0] == kind for _, w in checks):
                    i = next(i for i, (_, w) in enumerate(checks) if w[0] == kind)
                    wrote = checks.pop(i)[1]  # each file answers for one export
                    row(ac, name, wrote[1], wrote[2], **wrote[3])
                elif ac == "animation":
                    row(ac, name, "skipped", "no mesh in this package plays it; animations are checked through the meshes that do")
                elif ac == "material":
                    row(ac, name, "skipped", "checked through the meshes and maps that use it")
                elif ac == "script":
                    row(ac, name, "skipped", "no source text in the package")
                elif cls in ("Cubemap", "TextureCube"):
                    row(ac, name, "skipped", "cubemap: it only points at its face textures")
                elif st == "failed":
                    row(ac, name, "fail", f"convert: {error_line(notes)[-200:]}")
                else:
                    row(ac, name, "fail", f"no file written (package {st})")
            for out, wrote in checks:  # a file with no export of its kind in the list (or no list at all)
                row({"mesh": "static_mesh"}.get(wrote[0], wrote[0]), Path(out).stem, wrote[1], wrote[2], **wrote[3])
            for cls, n in sorted(other.items()):
                row("other", cls, "skipped", "part of the map" if is_map else "not an asset Unrealizer converts", n=n)
            if not rows:  # nothing listed at all: still account for the package
                row("package", Path(path).name, "fail" if st == "failed" else "skipped", f"{st}: {notes}"[:260])
            return units.add({"key": key, "path": path, "rows": rows})

        with ThreadPoolExecutor(a.jobs) as ex:
            return list(ex.map(one, [p for p in packages if p.get("status") != "unreadable"]))

    def pkg_arg(self, info: dict, p: dict) -> str:
        if info["kind"] == "paks":
            return p["path"]
        return p["abs"]

    def render_items(self, info: dict, packages: list[dict]) -> list[tuple]:
        items = []
        standin = self.standin(info)
        for p in packages:
            c = p.get("contents") or {}
            for kind, key in RENDER_KINDS:
                for name in c.get(key) or []:
                    items.append((p, kind, name))
            if c.get("maps"):
                items.append((p, "map", None))
                if standin:
                    items.append((p, "map-inside", None))
        return items

    def standin(self, info: dict) -> tuple[str, str] | None:
        prof = PROFILES.get(info.get("profile") or "", {})
        if not prof.get("standin") or not info.get("game_root") or self.args.no_inside:
            return None
        f = ci_find(Path(info["game_root"]), prof["standin"][0])
        return (str(f), prof["standin"][1]) if f else None

    def run_renders(self, info: dict, packages: list[dict], units: UnitLog, overlay: dict, gltf: dict) -> list[dict]:
        a = self.args
        shots = self.out / "shots" / info["id"]
        shots.mkdir(parents=True, exist_ok=True)
        standin = self.standin(info)
        game = ["--game", info["source"]] if info["kind"] == "paks" else []

        def one(item):
            p, kind, name = item
            key = f"render|{p['path']}|{kind}|{name or ''}"
            if key in units.done and (units.done[key].get("rc") != 0 or Path(units.done[key]["png"]).exists()):
                return units.done[key]
            src = self.pkg_arg(info, p)
            src = overlay.get("where", {}).get(src, src)
            stem = p["path"].replace("/", "__") + (f"__{name}" if name else "") + ("__inside" if kind == "map-inside" else "")
            png = shots / (re.sub(r"[\x00/]", "_", stem)[:200] + ("__pose" if kind == "mesh-anim" else "") + ".png")
            pose = (gltf.get((p["path"], "mesh", safe_name(name).lower())) or {}).get("pose") if kind == "mesh-anim" else None
            if kind == "map-inside":
                cmd = self.cli + ["render", standin[0], "--asset", standin[1], "--map", src, "-o", str(png),
                                  "--width", "640", "--height", "480"]
            else:
                w, h = (640, 480) if kind == "map" else (360, 360)
                cmd = self.cli + ["render", src, "-o", str(png), "--width", str(w), "--height", str(h),
                                  "--transparent", "--shot", "three-quarter"] + game
                if name:
                    cmd += ["--asset", name]
                if pose:
                    cmd += ["--anim", pose[0], "--time", str(pose[1])]
            png.unlink(missing_ok=True)
            rc, log_text, dt = self.run(cmd + self.extra, a.timeout)
            r = {"key": key, "package": p["path"], "kind": kind, "asset": name, "png": str(png),
                 "rc": rc, "seconds": round(dt, 2)}
            if pose:
                r["anim"] = pose[0]
            if rc != 0 or not written(png):
                r["error"] = ("timed out after %ss" % a.timeout) if rc == "timeout" else (log_text[-400:] or f"rc={rc}, no image")
            else:
                try:
                    r |= check_png(png)
                    if pose and HAS_PIL:  # same folder, same name without __pose: the rest-pose shot
                        r["pose_diff"] = image_diff(png, png.with_name(png.name[: -len("__pose.png")] + ".png"))
                except Exception as e:  # noqa: BLE001
                    r["error"] = f"png: {e}"
            return units.add(r)

        items = self.render_items(info, packages)
        with ThreadPoolExecutor(a.jobs) as ex:
            done = list(ex.map(one, items))
            # second pass: every mesh with a moving animation, posed in the middle of it
            posed = [(p, "mesh-anim", name) for p, kind, name in items
                     if kind == "mesh" and (gltf.get((p["path"], "mesh", safe_name(name).lower())) or {}).get("pose")]
            return done + list(ex.map(one, posed))

    # -- driver ------------------------------------------------------------

    def run_source(self, source: Path, sid: str) -> dict:
        a = self.args
        res_path = self.out / "results" / f"{sid}.json"
        if a.resume and res_path.exists():
            prev = json.loads(res_path.read_text())
            if prev.get("finished"):
                log(f"{sid}: finished already (resume)")
                return prev
        if not a.resume:
            for d in ("converted", "shots", "work", "extracted"):
                shutil.rmtree(self.out / d / sid, ignore_errors=True)
            res_path.unlink(missing_ok=True)
            (self.out / "ledger" / f"{sid}.jsonl").unlink(missing_ok=True)
        units = UnitLog(self.out / "work" / sid / "units.jsonl", a.resume)
        result: dict = {"id": sid, "started": now()}
        overlay_dir = self.out / "overlay" / sid
        try:
            info = self.plan(source, sid)
            result |= info
            self.env = os.environ | {"UNREALIZER_NO_GAME_SEARCH": "1"} if info.get("standalone") else None
            log(f"{sid}: {info['kind']}, profile {info['profile']}, game root {info['game_root']}")
            packages = self.run_batch(info, units)
            result["batch"] = info.get("batch")
            result["tool_version"] = info.get("tool_version")
            result["summary"] = summarize_packages(packages)
            result["packages"] = [
                {k: p.get(k) for k in ("path", "status", "engine", "notes", "missing_dependencies")}
                | {"contents": {k: (len(v) if isinstance(v, list) else v) for k, v in (p.get("contents") or {}).items()},
                   "n_outputs": len(p.get("outputs") or [])}
                for p in packages
            ]
            result["scripts"] = self.run_scripts(info, packages, units) if not a.no_scripts else []
            lists = self.run_lists(info, packages, units)
            music = self.run_music(info, packages, units)
            conv = self.out / "converted" / sid
            gltf = mesh_checks(conv, packages)
            overlay: dict = {}
            prof = PROFILES.get(info.get("profile") or "", {})
            if a.render and info["kind"] in ("mod", "archive", "package") and prof.get("folders") and not info.get("standalone"):
                game_root = Path(info["game_root"]) if info.get("game_root") else None
                overlay = build_overlay(overlay_dir, game_root, [Path(r) for r in info["roots"]], prof["folders"])
                result["overlay"] = {"clashes": overlay["clashes"], "overrides_stock": overlay["overrides"][:50]}
            result["renders"] = self.run_renders(info, packages, units, overlay, gltf) if a.render else []
            result["textures"], result["sounds"], result["maps"], items = output_checks(conv, packages)
            result["gltf_problems"] = [{"package": k[0], "asset": k[2]} | v for k, v in gltf.items()
                                       if v.get("problem") or v.get("bad_anims")]
            result["music"] = [{k: v for k, v in m.items() if k != "key"} for m in music.values()]
            if info["kind"] == "paks":
                rows = [{"game": info.get("game"), "source": sid, "package": x["path"]} | row
                        | ({"weapon": True} if row["class"] in MESH_CLASSES and WEAPON_RE.search(x["path"]) else {})
                        for x in self.run_paks(info, packages, units) for row in x["rows"]]
                result["pak_assets"] = [{k: r.get(k) for k in ("package", "class", "object", "status", "reason", "render") if r.get(k)}
                                        for r in rows if r["status"] in ("fail", "warn") or r.get("render")]
            else:
                rows = build_ledger(info, packages, lists, result["renders"], gltf, result["scripts"], music,
                                    items, result["maps"], scripts_ran=not a.no_scripts)
            result["loose"] = [{k: v for k, v in x.items() if k != "key"} for x in self.run_loose(info, packages, units)]
            rows += [{"game": info.get("game"), "source": sid, "package": x["path"], "class": x["class"],
                      "object": Path(x["path"]).stem, "status": x["status"], "reason": x["reason"]}
                     | ({"render": x["render"]} if x.get("render") else {}) for x in result["loose"]]
            rows += loose_music(info, [Path(r) for r in info["roots"]])
            with open(self.out / "ledger" / f"{sid}.jsonl", "w") as f:
                f.writelines(json.dumps(row) + "\n" for row in rows)
            result["ledger"] = ledger_counts(rows)
            result["finished"] = now()
        except Exception as e:  # noqa: BLE001 - one source never stops the run
            result["error"] = f"{type(e).__name__}: {e}"
        finally:
            if not a.keep_overlay:
                shutil.rmtree(overlay_dir, ignore_errors=True)
                with contextlib.suppress(OSError):
                    overlay_dir.parent.rmdir()  # only when empty
        res_path.write_text(json.dumps(result, indent=1))
        rend = result.get("renders") or []
        bad = sum(1 for r in rend if r.get("error") or r.get("coverage", 1) == 0)
        scr = result.get("scripts") or []
        log(f"{sid}: {result.get('summary')} renders={len(rend)} bad_renders={bad} "
            f"scripts={len(scr)} script_fail={sum(1 for x in scr if x['rc'] not in (0, 'no-source'))}"
            + (f" ERROR {result['error']}" if result.get("error") else ""))
        return result


def parse_exports(out: str) -> list[tuple[str, str]] | None:
    """(class, object) of every export, from `unrealizer --json list` output."""
    i = out.find("{")
    if i < 0:
        return None
    try:
        data, _ = json.JSONDecoder().raw_decode(out[i:])
        return [(str(e.get("class")), str(e.get("object"))) for e in data["exports"]]
    except (ValueError, KeyError, TypeError, AttributeError):
        return None


def item_problems(p: dict) -> dict[tuple[str, str], str]:
    """Batch's per-item failures: {('texture'|'sound'|'mesh'|'static mesh', lower name): why}."""
    out = {}
    for pr in p.get("problems") or []:
        m = re.search(r"convert(?:ing)? (static mesh|mesh|texture|sound) (.+?)\.(?: This is|$)", pr.get("summary") or "")
        if m:
            out[(m.group(1), m.group(2).lower())] = (pr.get("technical") or pr.get("summary") or "")[:300]
    return out


def judge_mesh(kind: str, in_contents: bool, r: dict | None, ra: dict | None, g: dict | None, prob: str | None) -> tuple[str, str]:
    """Verdict for one mesh from its render, pose render, glTF check and batch problem."""
    err = (r or {}).get("error") or prob
    if err:
        if "saved empty" in err:
            return "skipped", "saved empty in the package, nothing to convert"
        if (r or {}).get("rc") == "timeout":
            return "fail", "render timed out"
        return "fail", ("render: " if (r or {}).get("error") else "convert: ") + error_line(err)[-200:]
    g = g or {}
    if g.get("problem"):
        return "fail", g["problem"]
    if r and r.get("coverage", 1) == 0:
        return "fail", "blank render"
    if ra and ra.get("error"):
        return "fail", f"animation pose render ({ra.get('anim')}): {error_line(ra['error'])[-160:]}"
    if ra and ra.get("coverage", 1) == 0:
        return "fail", f"blank animation pose render ({ra.get('anim')})"
    if g.get("bad_anims"):
        return "fail", f"{g['bad_anims']} animation(s) without keys, e.g. {g['bad_anim_names'][0]}"
    if not r and not g:
        return "skipped", "listed by batch but not converted or rendered" if in_contents else "not converted by batch"
    warns = []
    if r and r.get("white", 0) > 0.5:
        warns.append("untextured (mostly white)")
    if r and r.get("magenta", 0) > 0.3:
        warns.append("missing texture (magenta)")
    if r and 0 < r.get("coverage", 1) < 0.002:
        warns.append("tiny in frame")
    if ra and ra.get("pose_diff") is not None and ra["pose_diff"] < 0.0005:
        warns.append(f"animation pose ({ra.get('anim')}) looks the same as the rest pose")
    if g.get("unresolved_textures"):
        warns.append(f"{g['unresolved_textures']} unresolved texture(s)")
    if warns:
        return "warn", "; ".join(warns)
    return "pass", "" if r else "converted, not rendered"


def build_ledger(info: dict, packages: list[dict], lists: dict, renders: list[dict], gltf: dict,
                 scripts: list[dict], music: dict, items: dict, maps: list[dict], scripts_ran: bool = True) -> list[dict]:
    """One row per asset export of every package (other classes: one row per class with a
    count `n`). status is pass, warn, fail or skipped; reason says why."""
    rend = {(r["package"], r["kind"], (r.get("asset") or "").lower()): r for r in renders}
    script_by = {x["path"]: x for x in scripts}
    map_by = {m["package"]: m for m in maps}
    rows: list[dict] = []

    for p in packages:
        path, st = p["path"], str(p.get("status"))
        notes = "; ".join(p.get("notes") or []) if isinstance(p.get("notes"), list) else str(p.get("notes") or "")
        before = len(rows)

        def row(cls: str, obj: str, status: str, reason: str = "", **extra) -> None:
            rows.append({"game": info.get("game"), "source": info["id"], "package": path, "class": cls,
                         "object": obj, "status": status, "reason": reason} | extra)

        if st == "unreadable":
            umod = path.lower().endswith(UMOD_EXT)
            row("package", Path(path).name, "skipped" if umod else "fail",
                "container, unpacked by the sweep" if umod else f"unreadable: {notes[:200]}")
            continue
        c = p.get("contents") or {}
        rec = lists.get(path) or {}
        if rec.get("assets") is not None:
            assets, other = rec["assets"], rec["other"]
        else:  # no export list (`list` failed): fall back to batch's own contents
            assets = {cls: c.get(key) or [] for cls, key in (
                ("SkeletalMesh", "skeletal_meshes"), ("LodMesh", "vertex_meshes"), ("StaticMesh", "static_meshes"),
                ("Texture", "textures"), ("Sound", "sounds"), ("Music", "music"), ("Level", "maps"))}
            other = {"(other objects)": c.get("other") or 0}
            if c.get("procedural_textures"):
                row("texture", "(procedural textures)", "skipped", "procedural texture, generated by the game while it runs", n=c["procedural_textures"])
            if c.get("classes"):
                assets["Class"] = ["(classes)"]
        problems = item_problems(p)
        is_map = any(ASSET_CLASSES[cls] == "map" for cls, names in assets.items() if names)
        animated = sum(1 for k, v in gltf.items() if k[0] == path and v.get("anims"))
        sc = script_by.get(path)
        for cls, names in assets.items():
            ac = ASSET_CLASSES[cls]
            for name in names:
                low, extra = name.lower(), {}
                if name.startswith("Default__"):
                    row(ac, name, "skipped", "class default object, not an asset")
                    continue
                if ac in MESH_CLASSES:
                    kind = "static" if ac == "static_mesh" else "mesh"
                    r, ra = rend.get((path, kind, low)), rend.get((path, "mesh-anim", low))
                    g = gltf.get((path, kind, safe_name(name).lower()))
                    in_contents = name in (c.get(MESH_CLASSES[ac]) or [])
                    status, reason = judge_mesh(kind, in_contents, r, ra, g, problems.get(("static mesh" if kind == "static" else "mesh", low)))
                    extra = {k: g[k] for k in ("triangles", "anims") if g and k in g}
                    if r and not r.get("error"):
                        extra["render"] = r["png"]
                    if WEAPON_RE.search(path) or WEAPON_RE.search(name):
                        extra["weapon"] = True
                elif ac == "texture":
                    hit = items.get((path, "textures", safe_name(name).lower()))
                    if cls in PROCEDURAL:
                        status, reason = "skipped", "procedural texture, generated by the game while it runs"
                    elif hit:
                        status, reason = hit
                    elif ("texture", low) in problems and "saved empty" in problems[("texture", low)]:
                        status, reason = "skipped", "saved empty in the package, nothing to convert"
                    elif ("texture", low) in problems:
                        status, reason = "fail", "convert: " + error_line(problems[("texture", low)])[-200:]
                    elif (path, "map-textures", safe_name(name).lower()) in items:
                        status, reason = "pass", "exported with the map"
                    elif is_map:
                        status, reason = "skipped", "inside a map package: exported only when the map uses it"
                    elif cls in ("Cubemap", "TextureCube"):
                        status, reason = "skipped", "cubemap: it only points at its face textures"
                    else:
                        status, reason = "fail", f"no PNG written (package {st})"
                elif ac == "sound":
                    hit = items.get((path, "sounds", safe_name(name).lower()))
                    if hit:
                        status, reason = hit
                    elif ("sound", low) in problems:
                        status, reason = "fail", "convert: " + error_line(problems[("sound", low)])[-200:]
                    elif is_map:
                        status, reason = "skipped", "inside a map package: batch converts the map only"
                    else:
                        status, reason = "fail", f"no sound file written (package {st})"
                elif ac == "music":
                    m = music.get(path)
                    if not m:
                        status, reason = "skipped", "music export not run"
                    elif m["rc"] != 0:
                        status, reason = "fail", f"export: {m.get('msg')}"
                    elif low not in m["files"] and safe_name(name).lower() not in m["files"]:
                        status, reason = "fail", "no music file written"
                    else:
                        why = m["files"].get(low) or m["files"].get(safe_name(name).lower())
                        status, reason = ("fail", f"music {why}") if why else ("pass", "")
                elif ac == "animation":
                    if animated:
                        status, reason = "pass", f"played by {animated} converted mesh(es) in this package"
                    else:
                        status, reason = "skipped", "no mesh in this package plays it; animations are checked through the meshes that do"
                elif ac == "material":
                    status, reason = "skipped", "checked through the meshes and maps that use it"
                elif ac == "map":
                    r, ri, m = rend.get((path, "map", "")), rend.get((path, "map-inside", "")), map_by.get(path)
                    bad = next((x for x in (r, ri) if x and x.get("error")), None)
                    if st == "failed" or (m and m.get("error")):
                        status, reason = "fail", f"map not converted: {(m or {}).get('error') or notes}"[:260]
                    elif bad:
                        status, reason = "fail", ("render timed out" if bad.get("rc") == "timeout" else "render: " + error_line(bad["error"])[-200:])
                    elif any(x and x.get("coverage", 1) == 0 for x in (r, ri)):
                        status, reason = "fail", "blank render"
                    elif not m and not r:
                        status, reason = "skipped", f"not converted by batch (package {st}): {notes}"[:260]
                    elif m and m.get("unresolved"):
                        status, reason = "warn", f"{m['unresolved']} unresolved texture(s)"
                    elif st == "partial":
                        status, reason = "warn", f"partly converted: {notes}"[:260]
                    else:
                        status, reason = "pass", "" if r else "converted, not rendered"
                    if status == "fail" and path.lower().endswith(".u"):
                        # Unreal II System/ParticleRes/*.u: the editor's MyLevel, empty or half-built
                        status, reason = "skipped", f"level left in a code package (.u), not a playable map: {reason}"[:260]
                    if r and not r.get("error"):
                        extra["render"] = r["png"]
                else:  # script
                    if not sc:
                        status, reason = "skipped", "script extraction " + ("found nothing to run on" if scripts_ran else "not run")
                    elif sc["rc"] == 0:
                        status, reason = "pass", ""
                    elif sc["rc"] == "no-source":
                        status, reason = "skipped", "no source text in the package"
                    else:
                        status, reason = "fail", f"script extraction: {sc.get('msg')}"[:260]
                    if name == "(classes)":
                        extra["n"] = c["classes"]
                row(ac, name, status, reason, **extra)
        for cls, n in sorted(other.items()):
            if n:
                row("other", cls, "skipped", "part of the map" if is_map else "not an asset Unrealizer converts", n=n)
        if len(rows) == before:  # nothing listed at all: still account for the package
            row("package", Path(path).name, "fail" if st == "failed" else "skipped", f"{st}: {notes}"[:260])
    return rows


def loose_music(info: dict, roots: list[Path]) -> list[dict]:
    """Music kept as plain .ogg files next to the packages (UT2003/UT2004 Music/)."""
    rows = []
    for root in roots:
        for f in iter_files(root, 200000):
            if f.suffix.lower() == ".ogg":
                why = sound_problem(f)
                rows.append({"game": info.get("game"), "source": info["id"],
                             "package": str(f.relative_to(root)) if root.is_dir() else f.name,
                             "class": "music", "object": f.stem, "status": "fail" if why else "pass",
                             "reason": f"music file {why}" if why else "plain Ogg file, no conversion needed"})
    return rows


def ledger_counts(rows: list[dict]) -> dict[str, dict[str, int]]:
    out: dict[str, dict[str, int]] = {}
    for r in rows:
        n = r.get("n", 1)
        for cls in (r["class"], "weapon") if r.get("weapon") else (r["class"],):
            d = out.setdefault(cls, {})
            d[r["status"]] = d.get(r["status"], 0) + n
    return out


def summarize_packages(packages: list[dict]) -> dict:
    s = {"packages": len(packages)}
    for st in ("converted", "partial", "failed", "unreadable", "nothing_to_convert", "readable"):
        s[st] = sum(1 for p in packages if str(p.get("status")).replace("-", "_") == st)
    return s


def assign_ids(sources: list[Path], existing: dict[str, str]) -> list[tuple[Path, str]]:
    """Stable ids: reuse the id a source got in an earlier run of the same out dir."""
    used = set(existing.values())
    out = []
    for s in sources:
        key = str(s)
        if key in existing:
            out.append((s, existing[key]))
            continue
        base = safe_id(s.stem if s.suffix.lower() in ARCHIVE_EXT + UMOD_EXT else s.name)
        sid, n = base, 2
        while sid in used:
            sid, n = f"{base}-{n}", n + 1
        used.add(sid)
        out.append((s, sid))
    return out


def cmd_run(args) -> int:
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    meta_path = out / "sweep.json"
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {"sources": []}
    existing = {s["source"]: s["id"] for s in meta["sources"]}
    sources = [Path(s).expanduser().resolve() for s in args.sources]
    missing = [s for s in sources if not s.exists()]
    if missing:
        sys.exit(f"sweep: source not found: {missing[0]}")
    pairs = assign_ids(sources, existing)
    for s, sid in pairs:
        if str(s) not in existing:
            meta["sources"].append({"source": str(s), "id": sid})
    meta["cli"] = args.cli
    meta_path.write_text(json.dumps(meta, indent=1))
    sw = Sweep(args)
    for s, sid in pairs:
        sw.run_source(s, sid)
    log(f"done: {len(pairs)} source(s); next: {Path(sys.argv[0]).name} report {out}")
    return 0


def supported_games(cli: str) -> list[dict]:
    """The games Unrealizer says it supports: [{'id', 'name'}], in catalog order."""
    rc, out, _ = run_cmd([cli, "--json", "support"], 120)
    with contextlib.suppress(ValueError, KeyError, TypeError):
        data, _ = json.JSONDecoder().raw_decode(out[out.index("["):])
        return [{"id": g["id"], "name": g.get("name") or g["id"]} for g in data]
    return [{"id": g, "name": g} for g in GAME_IDS]


SOURCE_KEYS = ("profile", "standalone", "game_root", "ue", "usmap", "aes_key")


def plan_all(args) -> tuple[list[dict], list[dict], list[dict]]:
    """Work out what `all` runs: (games, entries to run, games not tested and why).
    The sources file maps a game id to a path, to {"path": ..., "standalone": true, ...},
    to a list of those, or to {"skip": "why"}. PC games found by `unrealizer games` or in
    Steam need no entry."""
    games = supported_games(args.cli)
    cfg = json.loads(Path(args.sources).expanduser().read_text()) if args.sources else {}
    games += [{"id": k, "name": k} for k in cfg if k not in {g["id"] for g in games}]
    only = {x.strip() for x in args.only.split(",")} if args.only else None
    cache: dict = {}
    entries, untested = [], []
    for g in games:
        gid = g["id"]
        if only and gid not in only:
            continue
        specs = cfg.get(gid)
        if isinstance(specs, dict) and specs.get("skip"):
            untested.append(g | {"why": str(specs["skip"])})
            continue
        if specs is None:
            root = default_game_root([args.cli], gid, cache) if gid in PROFILES else None
            specs = [{"path": str(root)}] if root else []
        specs = [{"path": x} if isinstance(x, str) else x for x in (specs if isinstance(specs, list) else [specs])]
        if not specs:
            untested.append(g | {"why": "no files found"})
        for k, spec in enumerate(specs):
            path = Path(spec["path"]).expanduser()
            if not path.exists():
                untested.append(g | {"why": f"path not found: {path}"})
                continue
            entries.append({"game": gid, "id": gid if k == 0 else f"{gid}-{k + 1}", "source": str(path.resolve())}
                           | {key: spec[key] for key in SOURCE_KEYS if key in spec})
    return games, entries, untested


def cmd_all(args) -> int:
    games, entries, untested = plan_all(args)
    for e in entries:
        log(f"{e['id']:14} {e['source']}" + ("  (standalone)" if e.get("standalone") else ""))
    for u in untested:
        log(f"{u['id']:14} NOT TESTED: {u['why']}")
    if args.list:
        return 0
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    meta_path = out / "sweep.json"
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {"sources": []}
    ran = {e["id"] for e in entries}  # a source that moved keeps its id and gets its new path
    meta["sources"] = [s for s in meta["sources"] if s["id"] not in ran] + [
        {"source": e["source"], "id": e["id"], "game": e["game"]} for e in entries]
    if args.only:  # a partial run keeps what earlier runs said about the other games
        looked_at = {x.strip() for x in args.only.split(",")}
        untested = [u for u in meta.get("untested") or [] if u["id"] not in looked_at] + untested
    meta |= {"cli": args.cli, "games": games, "untested": untested}
    meta_path.write_text(json.dumps(meta, indent=1))
    for e in entries:
        ns = argparse.Namespace(**(vars(args) | {k: e.get(k) for k in SOURCE_KEYS if k in e} | {"game": e["game"]}))
        Sweep(ns).run_source(Path(e["source"]), e["id"])
    log(f"done: {len(entries)} source(s), {len(untested)} game(s) not tested; next: {Path(sys.argv[0]).name} report {out}")
    return 0


# ---------------------------------------------------------------------------
# report
# ---------------------------------------------------------------------------


def signature(msg: str, limit: int | None = 160) -> str:
    """Group identical errors: drop paths, quoted names and numbers."""
    line = error_line(msg) or msg
    line = re.sub(r"^(Error|error):\s*", "", line.strip())
    line = re.sub(r"(/[^\s'\"`:,]+)+", "<path>", line)
    line = re.sub(r"(['\"`])[^'\"`]*\1", "<name>", line)
    line = re.sub(r"0x[0-9a-fA-F]+", "<hex>", line)
    line = re.sub(r"\d+(\.\d+)?", "<n>", line)
    return line[:limit]


def evaluate(r: dict) -> dict:
    """Turn one results/<id>.json into a verdict with failures and warnings.
    Each failure is (category, message, raw error used for grouping)."""
    fails: list[tuple[str, str, str]] = []
    warns: list[str] = []
    if r.get("error"):
        fails.append(("sweep-error", f"sweep stopped on this source: {r['error']}", r["error"]))
    for b in r.get("batch") or []:
        if b.get("rc") not in (0, None) and not b.get("empty"):
            fails.append(("batch-exit", f"`unrealizer batch` exited {b['rc']}: {error_line(b.get('tail') or '')[:160]}", b.get("tail") or str(b.get("rc"))))
    for n in r.get("notes") or []:
        if n.startswith(("extract", "nested", "umod", "batch wrote no report")):
            (fails.append(("extract", n, n)) if n.startswith(("extract", "batch")) else warns.append(n))
        elif n.startswith("no game install"):
            warns.append(n)
    for p in r.get("packages") or []:
        path = p["path"]
        notes = "; ".join(p.get("notes") or []) if isinstance(p.get("notes"), list) else str(p.get("notes") or "")
        if p["status"] == "failed":
            fails.append(("package-failed", f"package `{path}` failed: {notes[:160]}", notes or "failed"))
        elif p["status"] == "unreadable" and path.lower().endswith(UMOD_EXT):
            pass  # UMOD containers are unpacked by the sweep itself
        elif p["status"] == "unreadable":
            fails.append(("package-unreadable", f"package `{path}` unreadable: {notes[:160]}", notes or "unreadable"))
        elif p["status"] == "partial":
            warns.append(f"`{path}` partly converted: {notes[:160]}")
    rend = r.get("renders") or []
    saved_empty = 0
    for x in rend:
        pose = x["kind"] == "mesh-anim"
        what = f"{'animation pose' if pose else 'render'} `{x['package']}` {x.get('asset') or x['kind']}"
        if x.get("error") and "saved empty" in x["error"]:
            saved_empty += 1  # the package itself holds an empty mesh: a note, not a failure
        elif x.get("error"):
            cat = "render-timeout" if x.get("rc") == "timeout" else ("anim-render-error" if pose else "render-error")
            fails.append((cat, f"{what}: {error_line(x['error'])[-160:]}", x["error"]))
        elif x.get("coverage", 1) == 0:
            fails.append(("render-blank", f"{what}: blank image", "blank image"))
    stills = [x for x in rend if not x.get("error") and x["kind"] not in ("map-inside", "mesh-anim")]
    white = [x for x in stills if x.get("white", 0) > 0.5]
    magenta = [x for x in rend if not x.get("error") and x.get("magenta", 0) > 0.3 and x["kind"] != "mesh-anim"]
    tiny = [x for x in stills if x["kind"] != "map" and 0 < x.get("coverage", 1) < 0.002]
    frozen = [x for x in rend if x["kind"] == "mesh-anim" and x.get("pose_diff") is not None and x["pose_diff"] < 0.0005]
    for g in r.get("gltf_problems") or []:
        why = g.get("problem") or f"{g['bad_anims']} animation(s) without keys"
        fails.append(("mesh-bad", f"mesh `{g['package']}` {g['asset']}: {why}", why))
    for x in r.get("loose") or []:
        if x["status"] == "fail":
            fails.append((f"loose-{x['class']}", f"{x['class']} file `{x['path']}`: {x['reason']}", x["reason"]))
    for x in r.get("pak_assets") or []:
        if x["status"] == "fail":
            fails.append((f"pak-{x['class']}", f"{x['class']} `{x['package']}`: {x['reason']}", x["reason"]))
    pak_warn = sum(1 for x in r.get("pak_assets") or [] if x["status"] == "warn")
    if pak_warn:
        warns.append(f"{pak_warn} archive asset(s) with warnings (see the ledger)")
    loose_warn = sum(1 for x in r.get("loose") or [] if x["status"] == "warn")
    if loose_warn:
        warns.append(f"{loose_warn} loose console file(s) with warnings (see the ledger)")
    for m in r.get("music") or []:
        bad = sorted(k for k, v in (m.get("files") or {}).items() if v)
        if m.get("rc") != 0 or bad or not m.get("files"):
            why = m.get("msg") if m.get("rc") != 0 else (f"bad files: {bad[:3]}" if bad else "no file written")
            fails.append(("music-bad", f"music `{m['path']}`: {why}", str(why)))
    for x in r.get("scripts") or []:
        if x["rc"] not in (0, "no-source"):
            cat = "script-timeout" if x["rc"] == "timeout" else "script-error"
            fails.append((cat, f"script `{x['path']}`: {x['msg'][:160]}", x["msg"] or str(x["rc"])))
    t, so = r.get("textures") or {}, r.get("sounds") or {}
    if t.get("unreadable"):
        fails.append(("texture-unreadable", f"{t['unreadable']} exported textures unreadable: {t['examples'][:2]}", "texture unreadable"))
    if so.get("unreadable") or so.get("empty"):
        fails.append(("sound-bad", f"{so['unreadable']} unreadable / {so['empty']} empty sounds: {so['examples'][:3]}", "bad wav"))
    if white:
        warns.append(f"{len(white)} of {len(stills)} renders look untextured (mostly white)")
    if tiny:
        warns.append(f"{len(tiny)} mesh render(s) are tiny in the frame (far-off vertices or bad framing), e.g. `{tiny[0]['package']}` {tiny[0].get('asset')}")
    if frozen:
        warns.append(f"{len(frozen)} animation pose render(s) look the same as the rest pose, e.g. `{frozen[0]['package']}` {frozen[0].get('asset')} ({frozen[0].get('anim')})")
    if saved_empty:
        warns.append(f"{saved_empty} mesh(es) are saved empty in their package (nothing to convert)")
    if so.get("silent") or so.get("short"):
        warns.append(f"{so.get('silent', 0)} silent and {so.get('short', 0)} very short (under 10 ms) sounds")
    if t.get("transparent"):
        warns.append(f"{t['transparent']} of {t['total']} textures are fully transparent")
    if magenta:
        warns.append(f"{len(magenta)} renders show the magenta missing-texture colour")
    if t.get("solid_color"):
        warns.append(f"{t['solid_color']} of {t['total']} textures are one solid colour (often fine: 1x1 or flat masks), e.g. {t['solid_examples'][:2]}")
    unres = [m for m in r.get("maps") or [] if m.get("unresolved")]
    if unres:
        warns.append(f"{len(unres)} map(s) with unresolved textures, e.g. `{unres[0]['package']}` from {', '.join(unres[0].get('unresolved_pkgs', [])[:6])}")
    if r.get("overlay", {}).get("clashes"):
        warns.append(f"{len(r['overlay']['clashes'])} mod file name clash(es); rendered from the original path")
    if not r.get("finished"):
        verdict = "NOT FINISHED" if not fails else "FAIL"
    else:
        verdict = "FAIL" if fails else ("PASS (warnings)" if warns else "PASS")
    flagged = [x for x in rend if x in white or x in magenta or x in tiny or x in frozen
               or (not x.get("error") and x.get("coverage", 1) == 0)]
    return {"verdict": verdict, "fails": fails, "warns": warns, "flagged": flagged}


def contact_sheet(out: Path, title: str, items: list[tuple[str, str]], cols: int = 8, size: int = 220, per: int = 48) -> list[Path]:
    """Labelled thumbnails on grey. items: (label, png). Splits into pages of `per`."""
    if not HAS_PIL or not items:
        return []
    pages = []
    for k in range(0, len(items), per):
        chunk = items[k:k + per]
        rows = (len(chunk) + cols - 1) // cols
        img = Image.new("RGB", (cols * size, rows * (size + 14) + 20), (70, 70, 78))
        d = ImageDraw.Draw(img)
        d.text((4, 4), title, fill=(255, 255, 255))
        for i, (label, png) in enumerate(chunk):
            x, y = (i % cols) * size, 20 + (i // cols) * (size + 14)
            try:
                im = Image.open(png).convert("RGBA")
                im.thumbnail((size, size))
                img.paste(im, (x, y), im)
            except Exception:  # noqa: BLE001
                d.text((x + 4, y + size // 2), "NO IMAGE", fill=(255, 80, 80))
            d.text((x + 2, y + size), f"{k + i}:{label}"[: size // 6], fill=(230, 230, 140))
        page = out if k == 0 else out.with_name(f"{out.stem}-{k // per + 1}{out.suffix}")
        img.save(page)
        pages.append(page)
    return pages


def load_results(out: Path) -> list[tuple[dict, dict | None]]:
    meta_path = out / "sweep.json"
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {"sources": []}
    known = {s["id"] for s in meta["sources"]}
    for f in sorted((out / "results").glob("*.json")):  # results without sweep.json entries
        if f.stem not in known:
            meta["sources"].append({"id": f.stem, "source": "?"})
    rows = []
    for s in meta["sources"]:
        f = out / "results" / f"{s['id']}.json"
        rows.append((s, json.loads(f.read_text()) if f.exists() else None))
    return rows


MATRIX_COLUMNS = (("skeletal_mesh", "Characters / skeletal"), ("vertex_mesh", "Vertex meshes"),
                  ("weapon", "Weapons (by name)"), ("static_mesh", "Static meshes"), ("animation", "Animations"),
                  ("texture", "Textures"), ("material", "Materials"), ("sound", "Sounds"), ("music", "Music"),
                  ("map", "Maps"), ("script", "Scripts"), ("package", "Packages"), ("other", "Other"))  # fmt: skip


CAUSE_TAIL = 140


def cause(row: dict) -> str:
    """A ledger row's reason with the asset's own names masked, so that the same error on
    a thousand assets groups into one cause."""
    reason = row["reason"]
    names = {row["object"], Path(row["object"]).stem, Path(row["package"]).stem}
    for name in sorted((n for n in names if len(n) >= 3), key=len, reverse=True):
        reason = re.sub(re.escape(name), "<name>", reason, flags=re.I)
    reason = re.sub(r"\b(Sound|StaticMesh|SkeletalMesh|texture|Texture|mesh) [A-Za-z0-9_\-]+", r"\1 <name>", reason)
    sig = signature(reason, None)
    # The ledger keeps the end of a long error, so the cut start moves with the name's length.
    return sig if len(sig) <= CAUSE_TAIL else "..." + sig[-CAUSE_TAIL:]


def write_matrix(out: Path, rows: list[tuple[dict, dict | None]], meta: dict) -> dict:
    """assets.jsonl (every ledger row) and MATRIX.md (game x asset class). Returns the counts."""
    games: dict[str, dict[str, dict[str, int]]] = {}
    reasons: collections.Counter = collections.Counter()
    examples: dict[tuple, str] = {}
    total = 0
    with open(out / "assets.jsonl", "w") as merged:
        for s, r in rows:
            f = out / "ledger" / f"{s['id']}.jsonl"
            if not f.exists():
                continue
            for line in f.read_text().splitlines():
                merged.write(line + "\n")
                row = json.loads(line)
                n = row.get("n", 1)
                total += n
                g = games.setdefault(row.get("game") or "?", {})
                for cls in (row["class"], "weapon") if row.get("weapon") else (row["class"],):
                    d = g.setdefault(cls, {})
                    d[row["status"]] = d.get(row["status"], 0) + n
                if row["status"] in ("fail", "warn"):
                    key = (row["status"], row.get("game") or "?", row["class"], cause(row))
                    reasons[key] += n
                    examples.setdefault(key, f"{row['package']}: {row['object']}")
    names = {g["id"]: g.get("name") or g["id"] for g in meta.get("games") or []}
    L = ["# Asset matrix", "",
         f"{total} assets in {len(games)} game(s). Each cell is pass / warn / fail / skipped. "
         "Every row behind these numbers is in `assets.jsonl`. Weapons are meshes whose package or "
         "name looks like a weapon, so they are also counted in their mesh column.", "",
         "| Game | " + " | ".join(label for _, label in MATRIX_COLUMNS) + " |",
         "|---|" + "---|" * len(MATRIX_COLUMNS)]
    for game, g in games.items():
        cells = []
        for cls, _ in MATRIX_COLUMNS:
            d = g.get(cls)
            cells.append("/".join(str(d.get(st, 0)) for st in STATUSES) if d else "-")
        L.append(f"| {names.get(game, game)} | " + " | ".join(cells) + " |")
    untested = meta.get("untested") or []
    if untested:
        L += ["", "## Not tested", "", "| Game | Why |", "|---|---|"]
        L += [f"| {u.get('name') or u['id']} | {u.get('why')} |" for u in untested]
    for status, title in (("fail", "Failures"), ("warn", "Warnings")):
        top = [(k, n) for k, n in reasons.most_common() if k[0] == status]
        if top:
            L += ["", f"## {title} by cause", "", "| Count | Game | Class | Cause | Example |", "|---|---|---|---|---|"]
            L += [f"| {n} | {k[1]} | {k[2]} | {k[3].replace('|', '/')} | `{examples[k].replace('|', '/')}` |" for k, n in top[:60]]
            if len(top) > 60:
                L.append(f"| … | | | {len(top) - 60} more causes in `assets.jsonl` | |")
    (out / "MATRIX.md").write_text("\n".join(L) + "\n")
    return games


def cmd_report(args) -> int:
    out = Path(args.out).resolve()
    rows = load_results(out)
    sheets_dir = out / "report-sheets"
    sheets_dir.mkdir(exist_ok=True)
    table, details, groups = [], [], {}
    totals = dict(sources=len(rows), packages=0, renders=0, scripts=0, textures=0, sounds=0)
    verdicts: dict[str, int] = {}
    summary_sources = []
    version = "?"
    for i, (s, r) in enumerate(rows, 1):
        if r is None:
            table.append(f"| {i} | {s['id']} | | | NOT RUN | | | | | | |")
            verdicts["NOT RUN"] = verdicts.get("NOT RUN", 0) + 1
            summary_sources.append({"id": s["id"], "source": s["source"], "verdict": "NOT RUN"})
            continue
        version = r.get("tool_version") or version
        ev = evaluate(r)
        verdicts[ev["verdict"]] = verdicts.get(ev["verdict"], 0) + 1
        sm = r.get("summary") or {}
        rend = r.get("renders") or []
        kinds: dict[str, int] = {}
        for x in rend:
            kinds[x["kind"]] = kinds.get(x["kind"], 0) + 1
        scr = r.get("scripts") or []
        sfail = sum(1 for x in scr if x["rc"] not in (0, "no-source"))
        t, so = r.get("textures") or {}, r.get("sounds") or {}
        totals["packages"] += sm.get("packages", 0)
        totals["renders"] += len(rend)
        totals["scripts"] += len(scr)
        totals["textures"] += t.get("total", 0)
        totals["sounds"] += so.get("total", 0)
        pk = "/".join(str(sm.get(k, 0)) for k in ("converted", "partial", "failed", "unreadable", "nothing_to_convert"))
        table.append(
            f"| {i} | {r['id']} | {r.get('profile') or '?'} | {r.get('kind', '?')} | {ev['verdict']} | {pk} "
            f"| {kinds.get('mesh', 0)} | {kinds.get('static', 0)} | {kinds.get('map', 0)} | {len(scr)} ({sfail}) "
            f"| {t.get('total', 0)} | {so.get('total', 0)} |"
        )
        sheets = contact_sheet(
            sheets_dir / f"{r['id']}-flagged.png", f"{r['id']}: blank / untextured / missing-texture renders",
            [(f"{Path(x['package']).name}:{x.get('asset') or x['kind']}", x["png"]) for x in ev["flagged"]],
        )
        for cat, msg, raw in ev["fails"]:
            g = groups.setdefault((cat, signature(raw)), {"count": 0, "sources": set(), "example": msg})
            g["count"] += 1
            g["sources"].add(r["id"])
        details.append((r, ev, sheets))
        summary_sources.append({
            "id": r["id"], "source": r.get("source"), "profile": r.get("profile"), "kind": r.get("kind"),
            "verdict": ev["verdict"], "failures": len(ev["fails"]), "warnings": len(ev["warns"]),
            "packages": sm, "renders": len(rend), "scripts": len(scr), "script_failures": sfail,
            "textures": t.get("total", 0), "sounds": so.get("total", 0),
            "sheets": [str(p.relative_to(out)) for p in sheets],
        })
    L = ["# Unrealizer sweep report", "",
         f"Tool: Unrealizer {version}. Sources: {totals['sources']} ("
         + ", ".join(f"{v} {k}" for k, v in sorted(verdicts.items())) + "). "
         f"Packages: {totals['packages']}, renders: {totals['renders']}, script packages: {totals['scripts']}, "
         f"textures: {totals['textures']}, sounds: {totals['sounds']}.", "",
         "| # | Source | Game | Kind | Verdict | Packages (ok/partial/failed/unreadable/none) | Meshes | Static | Maps | Scripts (fail) | Textures | Sounds |",
         "|---|---|---|---|---|---|---|---|---|---|---|---|", *table, ""]
    if groups:
        L += ["## Failures by category", "", "| Category | Count | Sources | Error (grouped) | Example |", "|---|---|---|---|---|"]
        for (cat, sig), g in sorted(groups.items(), key=lambda kv: -kv[1]["count"]):
            srcs = ", ".join(sorted(g["sources"])[:5]) + (" …" if len(g["sources"]) > 5 else "")
            L.append(f"| {cat} | {g['count']} | {srcs} | `{sig.replace('|', '/')}` | {g['example'][:140].replace('|', '/')} |")
        L.append("")
    L += ["## Details", ""]
    for r, ev, sheets in details:
        if not ev["fails"] and not ev["warns"]:
            continue
        L.append(f"### {r['id']} — {ev['verdict']}")
        L.append(f"Source: `{r.get('source')}`")
        for _, msg, _ in ev["fails"][: args.max_details]:
            L.append(f"- FAIL: {msg}")
        if len(ev["fails"]) > args.max_details:
            L.append(f"- … {len(ev['fails']) - args.max_details} more failures in results/{r['id']}.json")
        for w in ev["warns"]:
            L.append(f"- warn: {w}")
        for sh in sheets:
            L.append(f"- screenshots: `{sh.relative_to(out)}`")
        L.append("")
    (out / "REPORT.md").write_text("\n".join(L) + "\n")
    meta_path = out / "sweep.json"
    meta = json.loads(meta_path.read_text()) if meta_path.exists() else {}
    matrix = write_matrix(out, rows, meta)
    summary = {
        "tool_version": version, "generated": now(), "totals": totals, "verdicts": verdicts,
        "sources": summary_sources, "matrix": matrix, "untested": meta.get("untested") or [],
        "failure_groups": [
            {"category": cat, "signature": sig, "count": g["count"], "sources": sorted(g["sources"]), "example": g["example"]}
            for (cat, sig), g in sorted(groups.items(), key=lambda kv: -kv[1]["count"])
        ],
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=1))
    log("\n".join(L[: 8 + len(table)]))
    log(f"wrote {out / 'REPORT.md'}, {out / 'MATRIX.md'}, {out / 'assets.jsonl'} and {out / 'summary.json'}")
    return 1 if args.strict and verdicts.get("FAIL") else 0


def cmd_sheets(args) -> int:
    if not HAS_PIL:
        sys.exit("sweep sheets needs Pillow (pip install pillow)")
    out = Path(args.out).resolve()
    by_kind: dict[str, list[tuple[str, str]]] = {}
    for s, r in load_results(out):
        for x in (r or {}).get("renders") or []:
            label = f"{r['id']}:{x.get('asset') or Path(x['package']).stem}"
            by_kind.setdefault(x["kind"], []).append((label, x["png"]))
        for x in (r or {}).get("loose") or []:
            if x.get("render"):
                by_kind.setdefault("map", []).append((f"{r['id']}:{Path(x['path']).stem}", x["render"]))
        for x in (r or {}).get("pak_assets") or []:
            if x.get("render"):
                kind = {"map": "map", "static_mesh": "static"}.get(x["class"], "mesh")
                by_kind.setdefault(kind, []).append((f"{r['id']}:{x['object']}", x["render"]))
    dest = out / "sheets"
    dest.mkdir(exist_ok=True)
    kinds = args.kinds.split(",") if args.kinds else sorted(by_kind)
    for kind in kinds:
        items = by_kind.get(kind, [])
        pages = contact_sheet(dest / f"{kind}-01.png", f"{kind} renders", items,
                              cols=args.cols, size=args.size, per=args.per)
        for p in pages[1:]:  # contact_sheet names extra pages <stem>-N; make them -NN
            n = int(p.stem.rsplit("-", 1)[1])
            p.rename(dest / f"{kind}-{n:02d}.png")
        log(f"{kind}: {len(items)} renders on {len(pages)} sheet(s) in {dest}")
    return 0


# ---------------------------------------------------------------------------
# fetch-unrealarchive
# ---------------------------------------------------------------------------

UAD_REPO = "https://github.com/unreal-archive/unreal-archive-data"
UAD_TYPES = {t.lower(): t for t in ("Maps", "MapPacks", "Mutators", "Models", "Skins", "Voices", "Announcers")}


def pick_urls(downloads: list) -> list[str]:
    ok = [d["url"] for d in downloads or [] if isinstance(d, dict) and d.get("state", "OK") == "OK"
          and d.get("direct", True) and "url" in d]
    return ok


def load_uad_items(data: Path, game: str, types: list[str]) -> list[dict]:
    try:
        import yaml
    except ImportError:
        sys.exit("fetch-unrealarchive needs PyYAML (pip install pyyaml)")
    items = []
    for t in types:
        if t == "gametypes":
            for y in sorted((data / "gametypes" / game).glob("*/gametype.yml")):
                d = yaml.safe_load(y.read_text())
                best = None
                for rel in d.get("releases") or []:
                    for f in rel.get("files") or []:
                        if f.get("platform", "ANY") in ("ANY", "WINDOWS") and (not best or f.get("fileSize", 0) > best.get("fileSize", 0)):
                            best = f
                if best:
                    items.append({"type": "gametype", "name": d["name"], "file": best.get("originalFilename") or Path(best["localFile"]).name,
                                  "size": best.get("fileSize", 0), "sha1": best.get("hash"), "urls": pick_urls(best.get("downloads"))})
        else:
            folder = UAD_TYPES.get(t.lower(), t)
            for y in sorted((data / "content" / game / folder).rglob("*.yml")):
                text = y.read_text()
                if text.startswith("--- !<"):  # strip the Java type tag
                    text = "---\n" + text.split("\n", 1)[1]
                d = yaml.safe_load(text)
                if not d or d.get("deleted"):
                    continue
                items.append({"type": str(d.get("contentType", folder)).lower(), "name": d.get("name"), "file": d.get("originalFilename"),
                              "size": d.get("fileSize", 0), "sha1": d.get("hash"), "urls": pick_urls(d.get("downloads"))})
    return items


def sparse_clone(dest: Path, game: str, types: list[str]) -> None:
    paths = [f"gametypes/{game}" if t == "gametypes" else f"content/{game}/{UAD_TYPES.get(t.lower(), t)}" for t in types]
    if not (dest / ".git").exists():
        subprocess.run(["git", "clone", "--filter=blob:none", "--no-checkout", "--depth", "1", UAD_REPO, str(dest)], check=True)
    subprocess.run(["git", "-C", str(dest), "sparse-checkout", "set", *paths], check=True)
    subprocess.run(["git", "-C", str(dest), "checkout"], check=True)


def download(item: dict, dest_dir: Path) -> str:
    dest_dir.mkdir(parents=True, exist_ok=True)
    out = dest_dir / item["file"]
    if out.exists() and (not item["sha1"] or sha1_file(out) == item["sha1"]):
        return "cached"
    for url in item["urls"]:
        part = out.with_name(out.name + ".part")
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "unrealizer-sweep"})
            with urllib.request.urlopen(req, timeout=120) as r, open(part, "wb") as f:
                shutil.copyfileobj(r, f, 1 << 20)
        except OSError as e:
            part.unlink(missing_ok=True)
            log(f"  {url}: {e}")
            continue
        if item["sha1"] and sha1_file(part) != item["sha1"]:
            part.unlink()
            log(f"  {url}: SHA-1 mismatch")
            continue
        os.replace(part, out)
        return "ok " + url.split("/")[2]
    return "FAILED"


def cmd_fetch(args) -> int:
    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    types = [t.strip() for t in args.types.split(",") if t.strip()]
    data = Path(args.data).resolve() if args.data else out / "unreal-archive-data"
    if not args.data:
        sparse_clone(data, args.game, types)
    items = load_uad_items(data, args.game, types)
    if args.match:
        items = [i for i in items if args.match.lower() in (i["name"] or "").lower()]
    items = [i for i in items if i["file"] and i["urls"]][: args.limit or None]
    used = set()
    for i in items:
        base, n = safe_id(i["name"] or i["file"]), 2
        i["id"] = base
        while i["id"] in used:
            i["id"], n = f"{base}-{n}", n + 1
        used.add(i["id"])
    (out / "manifest.json").write_text(json.dumps(items, indent=1))
    total = sum(i["size"] or 0 for i in items)
    log(f"{len(items)} item(s), {total / 1e6:.0f} MB -> {out / 'manifest.json'}")
    for i in items:
        status = "listed" if args.dry_run else download(i, out / "downloads" / i["id"])
        log(f"{i['type'][:9]:9} {i['name'][:50]:50} {(i['size'] or 0) / 1e6:7.1f} MB  {status}")
    if not args.dry_run:
        log(f"next: {Path(sys.argv[0]).name} run {out}/downloads/*/* --out <dir>")
    return 0


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------


def add_run_options(r: argparse.ArgumentParser) -> None:
    r.add_argument("--out", required=True, help="output folder (results/, shots/, converted/, ledger/, ...)")
    r.add_argument("--cli", default=os.environ.get("UNREALIZER_CLI", DEFAULT_CLI), help="unrealizer binary (default: $UNREALIZER_CLI or PATH)")
    r.add_argument("--jobs", "-j", type=int, default=8, help="parallel renders/scripts; also batch -j (default 8)")
    r.add_argument("--timeout", type=int, default=300, help="seconds per render/script/package (default 300)")
    r.add_argument("--batch-timeout", type=int, default=7200, help="seconds for one whole batch run (default 7200)")
    r.add_argument("--render", dest="render", action="store_true", default=True, help="render meshes and maps (default)")
    r.add_argument("--no-render", dest="render", action="store_false", help="skip renders")
    r.add_argument("--no-inside", action="store_true", help="skip the in-map stand-in shots")
    r.add_argument("--no-scripts", action="store_true", help="skip script extraction")
    r.add_argument("--resume", action="store_true", help="keep finished work; skip finished sources and units")
    r.add_argument("--keep-overlay", action="store_true", help="keep out/overlay/<id> after the source finishes")
    r.add_argument("--ue", help="passed through: engine release for version-less cooked files")
    r.add_argument("--usmap", help="passed through: .usmap mappings")
    r.add_argument("--aes-key", help="passed through: AES key for encrypted paks")


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    r = sub.add_parser("run", help="convert, extract scripts, render and check sources")
    r.add_argument("sources", nargs="+", help="game install, mod folder, package, archive, UMOD, GD-ROM .cue, or Paks")
    r.add_argument("--game-root", help="stock install the mods belong to (default: auto-detect)")
    r.add_argument("--profile", choices=sorted(PROFILES), help="game profile (default: detect from files)")
    r.add_argument("--standalone", action="store_true", help="each source is a whole game of its own (a console disc): no stock install is searched")
    r.add_argument("--game", help="game name for the asset matrix (default: the profile)")
    r.set_defaults(func=cmd_run)

    al = sub.add_parser("all", help="run every supported game that has files on this machine")
    al.add_argument("--sources", help="JSON file: game id -> path, {path, standalone, profile, ...}, a list of those, or {skip: why}")
    al.add_argument("--only", help="comma list of game ids to run")
    al.add_argument("--list", action="store_true", help="show what would run and what has no files, then stop")
    al.set_defaults(func=cmd_all, game_root=None, profile=None, standalone=False, game=None)

    add_run_options(r)
    add_run_options(al)

    p = sub.add_parser("report", help="REPORT.md + summary.json + flagged-render sheets")
    p.add_argument("out")
    p.add_argument("--max-details", type=int, default=25, help="failures listed per source (default 25)")
    p.add_argument("--strict", action="store_true", help="exit 1 when any source FAILs")
    p.set_defaults(func=cmd_report)

    s = sub.add_parser("sheets", help="dense review sheets of every render, by kind")
    s.add_argument("out")
    s.add_argument("--kinds", help="comma list: mesh,mesh-anim,static,map,map-inside (default: all)")
    s.add_argument("--size", type=int, default=150)
    s.add_argument("--cols", type=int, default=12)
    s.add_argument("--per", type=int, default=96)
    s.set_defaults(func=cmd_sheets)

    f = sub.add_parser("fetch-unrealarchive", help="download items listed by unreal-archive-data (SHA-1 checked)")
    f.add_argument("--game", required=True, help='e.g. "Unreal Tournament 2004"')
    f.add_argument("--types", default="gametypes", help="gametypes,maps,mappacks,mutators,models,skins,voices")
    f.add_argument("--out", required=True)
    f.add_argument("--data", help="existing unreal-archive-data checkout (skips the sparse clone)")
    f.add_argument("--match", help="only items whose name contains this text")
    f.add_argument("--limit", type=int, default=0)
    f.add_argument("--dry-run", action="store_true", help="write manifest.json, download nothing")
    f.set_defaults(func=cmd_fetch)
    return ap


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
