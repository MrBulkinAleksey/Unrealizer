"""Unrealizer CLI calls used by the Blender add-on.

No `bpy` here, so this module runs (and is tested) with plain Python.
"""

import glob
import json
import os
import shutil
import subprocess
import sys

# Export classes the add-on can turn into a Blender object, by CLI route.
MESH_CLASSES = {"skeletalmesh", "lodmesh", "mesh", "vertmesh"}  # convert --to gltf --asset
STATIC_CLASSES = {"staticmesh"}  # export-mesh
MAP_CLASSES = {"level"}  # convert --to gltf (whole map)

PACKAGE_EXTENSIONS = (
    ".ukx", ".u", ".usx", ".unr", ".ut2", ".un2", ".upk", ".udk", ".ut3", ".3d",
)


class UnrealizerError(RuntimeError):
    pass


def binary_name():
    return "unrealizer.exe" if sys.platform == "win32" else "unrealizer"


def find_binary(configured=""):
    """Configured path, then a copy bundled in the add-on's `bin/`, then PATH."""
    candidates = []
    if configured:
        candidates.append(os.path.expanduser(configured))
    candidates.append(os.path.join(os.path.dirname(__file__), "bin", binary_name()))
    for path in candidates:
        if os.path.isfile(path) and os.access(path, os.X_OK):
            return path
    found = shutil.which("unrealizer")
    if found:
        return found
    raise UnrealizerError(
        "Unrealizer CLI not found. Set its path in the add-on preferences, or put `unrealizer` on PATH."
    )


def _run(binary, args):
    env = dict(os.environ, RUST_BACKTRACE="0", RUST_LIB_BACKTRACE="0")
    proc = subprocess.run(
        [binary, *args], capture_output=True, text=True, env=env,
        creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
    )
    if proc.returncode != 0:
        message = (proc.stderr or proc.stdout).strip()
        # anyhow prints "Error: <msg>\n\nCaused by:\n    <cause>"; keep the readable part.
        message = message.split("Stack backtrace:")[0].strip()
        raise UnrealizerError(message or f"unrealizer exited with code {proc.returncode}")
    return proc.stdout


def list_exports(binary, package):
    """[(index, class, object)] for every export in `package`."""
    data = json.loads(_run(binary, ["--json", "list", package]))
    return [(e["index"], e["class"], e["object"]) for e in data["exports"]]


def importable_assets(exports):
    """(kind, [mesh names]) for a package's exports.

    kind is "map", "mesh" (skeletal / vertex mesh: characters, weapons), "static"
    (UE2 static mesh) or None when nothing in the package can be imported.
    """
    classes = {cls.lower() for _, cls, _ in exports}
    meshes = sorted({obj for _, cls, obj in exports if cls.lower() in MESH_CLASSES})
    if classes & MAP_CLASSES:
        return "map", []
    if meshes:
        return "mesh", meshes
    if classes & STATIC_CLASSES:
        return "static", []
    return None, []


def output_dir_for(cache_root, package, asset=None):
    stem = os.path.splitext(os.path.basename(package))[0]
    return os.path.join(cache_root, f"{stem}-{asset}" if asset else stem)


def convert(binary, package, out_dir, kind=None, asset=None, skins=(), search=()):
    """Run the matching CLI route and return the path of the written .gltf.

    `kind` comes from `importable_assets`; None lets the CLI auto-detect.
    """
    os.makedirs(out_dir, exist_ok=True)
    if package.lower().endswith(".3d"):
        if package.lower().endswith("_a.3d"):  # the CLI wants the data half; it finds _a.3d itself
            package = package[: -len("_a.3d")] + "_d.3d"
        out = os.path.join(out_dir, os.path.basename(package)[: -len(".3d")] + ".gltf")
        _run(binary, ["export-mesh3d", package, "-o", out])
        return out
    if kind == "static":
        out = os.path.join(out_dir, os.path.splitext(os.path.basename(package))[0] + ".gltf")
        _run(binary, ["export-mesh", package, "-o", out])
        return out

    args = ["--json", "convert", package, "--to", "gltf", "-o", out_dir]
    if asset:
        args += ["--asset", asset]
    for skin in skins:
        args += ["--skins", skin]
    for folder in search:
        args += ["--search", folder]
    stdout = _run(binary, args)
    try:
        out = json.loads(stdout).get("output")
    except ValueError:
        out = None
    if out and os.path.isfile(out):
        return out
    written = sorted(glob.glob(os.path.join(out_dir, "*.gltf")), key=os.path.getmtime)
    if not written:
        raise UnrealizerError(f"unrealizer wrote no .gltf into {out_dir}")
    return written[-1]


def split_paths(text):
    """Paths from a ';'-separated preference/option string."""
    return [os.path.expanduser(p.strip()) for p in text.split(";") if p.strip()]
