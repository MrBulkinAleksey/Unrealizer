"""Headless check of the add-on inside Blender (or the `bpy` wheel).

    blender -b --factory-startup --python blender/tests/blender_smoke.py -- [unrealizer-binary]
    python blender/tests/blender_smoke.py [unrealizer-binary]     # with `pip install bpy`

Enables the add-on, runs File > Import > Unreal Package on the test-assets
samples that exist, and prints one JSON line per import (objects, armatures,
actions, materials with images). Exits non-zero when an import fails or a
skeletal sample arrives without an armature and actions.
"""

import json
import os
import sys

import bpy  # first: the bpy wheel puts addon_utils on sys.path
import addon_utils  # noqa: E402

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
sys.path.insert(0, os.path.join(ROOT, "blender"))
args = sys.argv[sys.argv.index("--") + 1:] if "--" in sys.argv else sys.argv[1:]
binary = args[0] if args else os.path.join(ROOT, "target", "release", "unrealizer")

addon_utils.enable("unrealizer_import", default_set=True)
prefs = bpy.context.preferences.addons["unrealizer_import"].preferences
prefs.binary = binary

A = lambda *p: os.path.join(ROOT, "test-assets", *p)  # noqa: E731
CASES = [
    # (label, package, operator options, extra expectation: True = skeleton + animation)
    ("UE2 character", A("HumanFemaleA.ukx"), {"asset": "MercFemaleA"}, True),
    ("UE3 character", A("CH_Krall_Cine.upk"), {}, True),
    ("UE2 weapon, all meshes", A("ue2", "Cannons.ukx"), {"asset": "__ALL__"}, True),
    ("UE1 weapon, textured", A("ue1", "UPak.u"), {"asset": "Car1st"}, "textured"),
    ("UE2 static mesh", A("ue2", "GeneralStatic.usx"), {"scale": 0.02}, False),
    ("UE1 vertex mesh", A("ue1", "Marine_d.3d"), {}, False),
    ("UE1 map", A("ue1", "UT-Logo-Map.unr"), {}, False),
]

failures = 0
for label, package, options, skeletal in CASES:
    if not os.path.isfile(package):
        print(json.dumps({"case": label, "skipped": "sample missing"}))
        continue
    bpy.ops.wm.read_factory_settings(use_empty=True)
    addon_utils.enable("unrealizer_import", default_set=True)
    bpy.context.preferences.addons["unrealizer_import"].preferences.binary = binary
    try:
        result = bpy.ops.import_scene.unrealizer(
            filepath=package, directory=os.path.dirname(package),
            files=[{"name": os.path.basename(package)}], **options)
    except RuntimeError as err:
        result = {"CANCELLED"}
        print(f"  {label}: {err}", file=sys.stderr)
    objects = [o for o in bpy.data.objects if o.users_collection]
    armatures = [o for o in objects if o.type == "ARMATURE"]
    materials = [m for m in bpy.data.materials if m.users and m.node_tree]
    textured = [m.name for m in materials
                if any(n.type == "TEX_IMAGE" and n.image for n in m.node_tree.nodes)]
    row = {
        "case": label,
        "result": sorted(result),
        "collections": [c.name for c in bpy.context.scene.collection.children],
        "meshes": sum(o.type == "MESH" for o in objects),
        "armatures": len(armatures),
        "bones": sum(len(a.data.bones) for a in armatures),
        "actions": len(bpy.data.actions),
        "materials": len(materials),
        "textured_materials": len(textured),
        "packed_images": sum(bool(i.packed_file) for i in bpy.data.images),
        "root_scale": [round(o.scale[0], 4) for o in objects if o.parent is None][:1],
    }
    print(json.dumps(row))
    ok = "FINISHED" in result and row["meshes"] > 0
    if skeletal is True:
        ok = ok and row["armatures"] > 0 and row["actions"] > 0
    if skeletal == "textured":
        ok = ok and row["textured_materials"] > 0 and row["packed_images"] > 0 and row["actions"] > 0
    failures += not ok

print(f"{len(CASES) - failures}/{len(CASES)} cases passed")
sys.exit(1 if failures else 0)
