"""Headless Blender proof for a `convert --to gltf` character folder.

Usage:
    blender -b --factory-startup --python scripts/blender-gltf-proof.py -- <model.gltf> <out-dir> [action-substring]

Imports the glTF, then writes `<out-dir>/blender-proof.json` (mesh, armature,
actions, materials and their base-color images) and `<out-dir>/blender-proof.png`
(Cycles CPU render posed mid-way through the first action whose name contains
the action substring, default "idle_rest", falling back to "idle"). Exits
non-zero when the import has no skinned mesh, no armature or no actions.
"""

import json
import math
import sys
from pathlib import Path

import bpy
from mathutils import Vector

argv = sys.argv[sys.argv.index("--") + 1 :]
gltf_path, out_dir = Path(argv[0]).resolve(), Path(argv[1]).resolve()
wanted = (argv[2] if len(argv) > 2 else "idle_rest").lower()
out_dir.mkdir(parents=True, exist_ok=True)

bpy.ops.wm.read_factory_settings(use_empty=True)
for obj in list(bpy.data.objects):
    bpy.data.objects.remove(obj, do_unlink=True)
bpy.ops.import_scene.gltf(filepath=str(gltf_path))

armatures = [o for o in bpy.data.objects if o.type == "ARMATURE"]
# The glTF importer adds an "Icosphere" bone-display shape; it is not exported content.
bone_shapes = {pb.custom_shape for a in armatures for pb in a.pose.bones if pb.custom_shape}
meshes = [o for o in bpy.data.objects if o.type == "MESH" and o not in bone_shapes]
actions = sorted(a.name for a in bpy.data.actions)


def base_color_image(mat):
    if not mat or not mat.use_nodes:
        return None
    for node in mat.node_tree.nodes:
        if node.type == "TEX_IMAGE" and node.image:
            img = node.image
            return {"name": img.name, "size": list(img.size), "has_data": img.has_data or img.size[0] > 0}
    return None


materials = []
for mesh in meshes:
    for slot in mesh.material_slots:
        materials.append({"name": slot.material.name if slot.material else None,
                          "base_color_image": base_color_image(slot.material)})

idle = next((a for a in bpy.data.actions if wanted in a.name.lower()), None) or next(
    (a for a in bpy.data.actions if "idle" in a.name.lower()), None)
rig = armatures[0] if armatures else None
body = next((m for m in meshes if any(md.type == "ARMATURE" for md in m.modifiers)), None)


def evaluated_coords(frame):
    bpy.context.scene.frame_set(frame)
    dg = bpy.context.evaluated_depsgraph_get()
    ev = body.evaluated_get(dg)
    m = ev.to_mesh()
    coords = [ev.matrix_world @ v.co for v in m.vertices]
    ev.to_mesh_clear()
    return coords


deforms = None
pose_frame = 1
if rig and body and idle:
    if rig.animation_data is None:
        rig.animation_data_create()
    rig.animation_data.action = idle
    if getattr(idle, "slots", None):  # Blender 4.4+ slotted actions
        rig.animation_data.action_slot = idle.slots[0]
    start, end = (int(f) for f in idle.frame_range)
    pose_frame = (start + end) // 2
    a, b = evaluated_coords(start), evaluated_coords(pose_frame)
    deforms = max((p - q).length for p, q in zip(a, b))

report = {
    "gltf": str(gltf_path),
    "blender": bpy.app.version_string,
    "meshes": [{"name": m.name, "vertices": len(m.data.vertices), "polygons": len(m.data.polygons),
                "vertex_groups": len(m.vertex_groups),
                "armature_modifier": any(md.type == "ARMATURE" for md in m.modifiers)} for m in meshes],
    "armatures": [{"name": a.name, "bones": len(a.data.bones)} for a in armatures],
    "action_count": len(actions),
    "idle_action": idle.name if idle else None,
    "idle_max_vertex_displacement": deforms,
    "materials": materials,
}

# Render: frame the evaluated mesh, Cycles CPU so no GPU is needed.
scene = bpy.context.scene
scene.frame_set(pose_frame)
if body:
    dg = bpy.context.evaluated_depsgraph_get()
    ev = body.evaluated_get(dg)
    m = ev.to_mesh()
    pts = [ev.matrix_world @ v.co for v in m.vertices]
    ev.to_mesh_clear()
    lo = Vector((min(p.x for p in pts), min(p.y for p in pts), min(p.z for p in pts)))
    hi = Vector((max(p.x for p in pts), max(p.y for p in pts), max(p.z for p in pts)))
    center, size = (lo + hi) / 2, max((hi - lo).length, 1e-3)
    report["bounds"] = {"min": list(lo), "max": list(hi)}

    cam = bpy.data.objects.new("ProofCam", bpy.data.cameras.new("ProofCam"))
    scene.collection.objects.link(cam)
    cam.location = center + Vector((0.0, -2.2 * size, 0.0))
    cam.rotation_euler = (math.radians(90), 0.0, 0.0)
    scene.camera = cam
    sun = bpy.data.objects.new("ProofSun", bpy.data.lights.new("ProofSun", "SUN"))
    sun.rotation_euler = (math.radians(50), 0.0, math.radians(30))
    scene.collection.objects.link(sun)
    world = bpy.data.worlds.new("ProofWorld")
    world.color = (0.3, 0.3, 0.3)
    scene.world = world

    scene.render.engine = "CYCLES"
    scene.cycles.device = "CPU"
    scene.cycles.samples = 16
    scene.render.resolution_x = scene.render.resolution_y = 512
    scene.render.filepath = str(out_dir / "blender-proof.png")
    bpy.ops.render.render(write_still=True)
    report["render"] = scene.render.filepath

(out_dir / "blender-proof.json").write_text(json.dumps(report, indent=2))
print(json.dumps({k: report[k] for k in ("meshes", "armatures", "action_count", "idle_action",
                                          "idle_max_vertex_displacement")}))
ok = bool(meshes) and bool(armatures) and bool(actions) and any(
    m["armature_modifier"] for m in report["meshes"])
sys.exit(0 if ok else 1)
