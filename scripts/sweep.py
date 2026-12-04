#!/usr/bin/env python3
"""Batch-test Unreal game packages through Unrealizer: convert, extract scripts,
render every mesh and map, check the outputs, and report.

  sweep.py run <source>... --out DIR [--game-root DIR] [--profile P] [--cli BIN]
                [--jobs N] [--no-render] [--resume] [--timeout S]
  sweep.py report DIR          # REPORT.md + summary.json + contact sheets of flagged renders
  sweep.py sheets DIR          # dense review sheets of every render, by kind
  sweep.py fetch-unrealarchive --game "Unreal Tournament 2004" --types gametypes,mutators --out DIR

A source is a game install, a mod folder, one package file, an archive
(.zip/.rar/.7z) or a UMOD (.umod/.ut2mod/.ut4mod), or a UE4/UE5 Paks folder or
.pak/.utoc. Archives are extracted into DIR/extracted/<id>. Mods are rendered
from a symlinked "game + this mod" install (DIR/overlay/<id>) so their
dependencies resolve the way they would in the game. See docs/sweep.md.

Python 3.10+ standard library. Pillow enables the image checks and sheets
(numpy makes them faster); PyYAML is needed only by fetch-unrealarchive.
"""

from __future__ import annotations

import argparse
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
    from PIL import Image, ImageDraw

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
UMOD_EXT = (".umod", ".ut2mod", ".ut4mod")
PAK_EXT = (".pak", ".utoc")
PACKAGE_EXT = {
    ".u", ".utx", ".usx", ".ukx", ".uax", ".umx", ".unr", ".ut2", ".un2", ".ka",
    ".upx", ".upk", ".ut3", ".udk", ".umap", ".uasset",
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


def run_cmd(cmd: list[str], timeout: float, cwd: str | None = None) -> tuple[int | str, str, float]:
    """Run a command; return (rc or 'timeout'/'error', output, seconds). Never raises."""
    t = time.time()
    try:
        r = subprocess.run(
            cmd, capture_output=True, text=True, errors="replace", timeout=timeout, cwd=cwd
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


def check_png(png: Path) -> dict:
    """Coverage (non-transparent share), mostly-white share, magenta share, mean brightness."""
    if not HAS_PIL:
        return {"checks": "skipped (Pillow missing)"}
    im = Image.open(png).convert("RGBA")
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


def texture_is_solid(png: Path) -> bool:
    im = Image.open(png)
    ext = im.convert("RGBA").getextrema()
    return all(lo == hi for lo, hi in ext)


def wav_problem(path: Path) -> str | None:
    """None if the WAV has a non-empty data chunk; 'empty' or 'unreadable: why' otherwise.
    Parses RIFF chunks directly, so ADPCM and other non-PCM WAVs are fine."""
    try:
        with open(path, "rb") as f:
            head = f.read(12)
            if len(head) < 12 or head[:4] != b"RIFF" or head[8:12] != b"WAVE":
                return "unreadable: not RIFF/WAVE"
            has_fmt = False
            while True:
                ch = f.read(8)
                if len(ch) < 8:
                    return "unreadable: no data chunk"
                cid, size = ch[:4], struct.unpack("<I", ch[4:])[0]
                if cid == b"fmt ":
                    has_fmt = True
                if cid == b"data":
                    if not has_fmt:
                        return "unreadable: data before fmt"
                    return "empty" if size == 0 else None
                f.seek(size + (size & 1), 1)
    except OSError as e:
        return f"unreadable: {e}"


def output_checks(conv: Path, packages: list[dict]) -> tuple[dict, dict, list[dict]]:
    tex = {"total": 0, "solid_color": 0, "unreadable": 0, "solid_examples": [], "examples": []}
    snd = {"total": 0, "empty": 0, "unreadable": 0, "examples": []}
    maps = []
    for p in packages:
        base = conv / p.get("out_prefix", "")
        for o in p.get("outputs") or []:
            f = base / o
            if o.endswith("/map.json"):
                maps.append(map_summary(p["path"], f))
            elif "/textures/" in o and o.endswith(".png") and "/map/" not in o and "/meshes/" not in o and "/static-meshes/" not in o:
                tex["total"] += 1
                if not HAS_PIL:
                    continue
                try:
                    if texture_is_solid(f):
                        tex["solid_color"] += 1
                        if len(tex["solid_examples"]) < 10:
                            tex["solid_examples"].append(o)
                except Exception as e:  # noqa: BLE001 - any decode failure counts
                    tex["unreadable"] += 1
                    if len(tex["examples"]) < 10:
                        tex["examples"].append(f"{o}: {e}")
            elif o.lower().endswith(".wav"):
                snd["total"] += 1
                why = wav_problem(f)
                if why:
                    snd["empty" if why == "empty" else "unreadable"] += 1
                    if len(snd["examples"]) < 10:
                        snd["examples"].append(f"{o}: {why}")
    return tex, snd, maps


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
        for d in ("results", "work", "converted", "shots", "extracted"):
            (self.out / d).mkdir(parents=True, exist_ok=True)

    # -- per-source plan ---------------------------------------------------

    def plan(self, source: Path, sid: str) -> dict:
        """Work out kind, roots to batch, profile, game root. May extract archives."""
        a = self.args
        info: dict = {"id": sid, "source": str(source), "notes": []}
        low = source.name.lower()
        roots = [source]
        if source.is_file() and (low.endswith(ARCHIVE_EXT) or low.endswith(UMOD_EXT)):
            dest = self.out / "extracted" / sid
            done = dest / ".sweep-extracted"
            if not (a.resume and done.exists()):
                shutil.rmtree(dest, ignore_errors=True)
                err = (
                    extract_archive(source, dest)
                    if low.endswith(ARCHIVE_EXT)
                    else unpack_umod(self.cli, source, dest)
                )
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
        inst = enclosing_install(source) if not info.get("kind") else None
        if inst and source.suffix.lower() not in PAK_EXT:
            game_root, profile = inst
            info["kind"] = "install" if inst[0] == source else "package-in-install"
        else:
            profile = a.profile or guess_profile(self.cli, roots)
            game_root = None
            info.setdefault("kind", "paks" if profile == "ue4" else ("package" if source.is_file() else "mod"))
        if a.profile:
            profile = a.profile
        if a.game_root and info["kind"] not in ("install", "package-in-install"):
            game_root = Path(a.game_root).resolve()
        elif game_root is None and profile and profile != "ue4":
            game_root = default_game_root(self.cli, profile, self.cache)
        if profile == "ue4" or source.suffix.lower() in PAK_EXT:
            profile, info["kind"] = "ue4", "paks"
        info["profile"] = profile
        info["game_root"] = str(game_root) if game_root else None
        info["roots"] = [str(r) for r in roots]
        if profile and info["kind"] in ("mod", "archive", "package") and not game_root:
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
                rc, out, dt = run_cmd(cmd, a.batch_timeout)
                rec = units.add({"key": key, "rc": rc, "seconds": round(dt, 1), "tail": out[-1500:],
                                 "search_dirs": len(search)})
            info["batch"].append({k2: rec.get(k2) for k2 in ("rc", "seconds", "tail", "search_dirs")})
            if not report.exists():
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
            rc, log_text, dt = run_cmd(cmd, a.timeout)
            msg = last_line(log_text) if rc == 0 else error_line(log_text)
            if rc == 0 and re.search(r"\b0 classes", msg):
                rc = "no-source"
            return units.add({"key": key, "path": p["path"], "classes": (p.get("contents") or {}).get("classes"),
                              "rc": rc, "seconds": round(dt, 2), "msg": msg[:300]})

        with ThreadPoolExecutor(a.jobs) as ex:
            return list(ex.map(one, [p for p in packages if todo(p)]))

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

    def run_renders(self, info: dict, packages: list[dict], units: UnitLog, overlay: dict) -> list[dict]:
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
            png = shots / (re.sub(r"[\x00/]", "_", stem)[:200] + ".png")
            if kind == "map-inside":
                cmd = self.cli + ["render", standin[0], "--asset", standin[1], "--map", src, "-o", str(png),
                                  "--width", "640", "--height", "480"]
            else:
                w, h = (640, 480) if kind == "map" else (360, 360)
                cmd = self.cli + ["render", src, "-o", str(png), "--width", str(w), "--height", str(h),
                                  "--transparent", "--shot", "three-quarter"] + game
                if name:
                    cmd += ["--asset", name]
            png.unlink(missing_ok=True)
            rc, log_text, dt = run_cmd(cmd + self.extra, a.timeout)
            r = {"key": key, "package": p["path"], "kind": kind, "asset": name, "png": str(png),
                 "rc": rc, "seconds": round(dt, 2)}
            if rc != 0 or not png.exists():
                r["error"] = ("timed out after %ss" % a.timeout) if rc == "timeout" else (log_text[-400:] or f"rc={rc}, no image")
            else:
                try:
                    r |= check_png(png)
                except Exception as e:  # noqa: BLE001
                    r["error"] = f"png: {e}"
            return units.add(r)

        with ThreadPoolExecutor(a.jobs) as ex:
            return list(ex.map(one, self.render_items(info, packages)))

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
        units = UnitLog(self.out / "work" / sid / "units.jsonl", a.resume)
        result: dict = {"id": sid, "started": now()}
        overlay_dir = self.out / "overlay" / sid
        try:
            info = self.plan(source, sid)
            result |= info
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
            overlay: dict = {}
            prof = PROFILES.get(info.get("profile") or "", {})
            if a.render and info["kind"] in ("mod", "archive", "package") and prof.get("folders"):
                game_root = Path(info["game_root"]) if info.get("game_root") else None
                overlay = build_overlay(overlay_dir, game_root, [Path(r) for r in info["roots"]], prof["folders"])
                result["overlay"] = {"clashes": overlay["clashes"], "overrides_stock": overlay["overrides"][:50]}
            result["renders"] = self.run_renders(info, packages, units, overlay) if a.render else []
            conv = self.out / "converted" / sid
            result["textures"], result["sounds"], result["maps"] = output_checks(conv, packages)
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


# ---------------------------------------------------------------------------
# report
# ---------------------------------------------------------------------------


def signature(msg: str) -> str:
    """Group identical errors: drop paths, quoted names and numbers."""
    line = error_line(msg) or msg
    line = re.sub(r"^(Error|error):\s*", "", line.strip())
    line = re.sub(r"(/[^\s'\"`:,]+)+", "<path>", line)
    line = re.sub(r"(['\"`])[^'\"`]*\1", "<name>", line)
    line = re.sub(r"0x[0-9a-fA-F]+", "<hex>", line)
    line = re.sub(r"\d+(\.\d+)?", "<n>", line)
    return line[:160]


def evaluate(r: dict) -> dict:
    """Turn one results/<id>.json into a verdict with failures and warnings.
    Each failure is (category, message, raw error used for grouping)."""
    fails: list[tuple[str, str, str]] = []
    warns: list[str] = []
    if r.get("error"):
        fails.append(("sweep-error", f"sweep stopped on this source: {r['error']}", r["error"]))
    for b in r.get("batch") or []:
        if b.get("rc") not in (0, None):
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
    for x in rend:
        what = f"render `{x['package']}` {x.get('asset') or x['kind']}"
        if x.get("error"):
            cat = "render-timeout" if x.get("rc") == "timeout" else "render-error"
            fails.append((cat, f"{what}: {error_line(x['error'])[-160:]}", x["error"]))
        elif x.get("coverage", 1) == 0:
            fails.append(("render-blank", f"{what}: blank image", "blank image"))
    white = [x for x in rend if not x.get("error") and x.get("white", 0) > 0.5 and x["kind"] != "map-inside"]
    magenta = [x for x in rend if not x.get("error") and x.get("magenta", 0) > 0.3]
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
        warns.append(f"{len(white)} of {sum(1 for x in rend if x['kind'] != 'map-inside')} renders look untextured (mostly white)")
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
    flagged = [x for x in rend if x in white or x in magenta or (not x.get("error") and x.get("coverage", 1) == 0)]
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
    summary = {
        "tool_version": version, "generated": now(), "totals": totals, "verdicts": verdicts,
        "sources": summary_sources,
        "failure_groups": [
            {"category": cat, "signature": sig, "count": g["count"], "sources": sorted(g["sources"]), "example": g["example"]}
            for (cat, sig), g in sorted(groups.items(), key=lambda kv: -kv[1]["count"])
        ],
    }
    (out / "summary.json").write_text(json.dumps(summary, indent=1))
    log("\n".join(L[: 8 + len(table)]))
    log(f"wrote {out / 'REPORT.md'} and {out / 'summary.json'}")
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


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)

    r = sub.add_parser("run", help="convert, extract scripts, render and check sources")
    r.add_argument("sources", nargs="+", help="game install, mod folder, package, archive, UMOD, or Paks")
    r.add_argument("--out", required=True, help="output folder (results/, shots/, converted/, ...)")
    r.add_argument("--cli", default=os.environ.get("UNREALIZER_CLI", DEFAULT_CLI), help="unrealizer binary (default: $UNREALIZER_CLI or PATH)")
    r.add_argument("--game-root", help="stock install the mods belong to (default: auto-detect)")
    r.add_argument("--profile", choices=sorted(PROFILES), help="game profile (default: detect from files)")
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
    r.set_defaults(func=cmd_run)

    p = sub.add_parser("report", help="REPORT.md + summary.json + flagged-render sheets")
    p.add_argument("out")
    p.add_argument("--max-details", type=int, default=25, help="failures listed per source (default 25)")
    p.add_argument("--strict", action="store_true", help="exit 1 when any source FAILs")
    p.set_defaults(func=cmd_report)

    s = sub.add_parser("sheets", help="dense review sheets of every render, by kind")
    s.add_argument("out")
    s.add_argument("--kinds", help="comma list: mesh,static,map,map-inside (default: all)")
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
