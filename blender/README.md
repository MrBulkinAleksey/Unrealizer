# Unrealizer Blender add-on

Import Unreal game packages straight into Blender: **File > Import > Unreal
Package (Unrealizer)**. The add-on runs the `unrealizer` CLI on the package
you pick, then hands the glTF it writes to Blender's own glTF importer, so you
get what the converter produces: skeletons with skin weights, every animation
as an action, and materials with their textures (packed into the .blend by
default).

| Package | What you get |
|---|---|
| UT2004 / Unreal II `.ukx`, UT3 `.upk` (skeletal meshes) | Character or weapon with armature + animations. Pick one mesh, or **All meshes** (one collection each). |
| UT99 / Unreal `.u` (`LodMesh` / `Mesh`) | Vertex-animated mesh: shape keys driven by one action per sequence. |
| UT99 `_d.3d` + `_a.3d` | Same, from the raw mesh files. |
| UT2004 `.usx` | Static mesh. |
| UT99 `.unr`, UT2004 `.ut2` maps | Level geometry and placed meshes, textures found via the search folders. |

UE4/UE5 packages are not importable yet (the CLI has no glTF path for them).

## Install

1. Build or download the CLI (`cargo build --release -p unrealizer-cli` gives
   `target/release/unrealizer`).
2. Zip the add-on folder: `cd blender && zip -r unrealizer_import.zip unrealizer_import`.
   To ship a self-contained zip, copy the CLI into `unrealizer_import/bin/` first.
3. Blender 4.2+: **Edit > Preferences > Get Extensions > Install from Disk** (older
   versions: **Add-ons > Install**) and pick the zip.
4. In the add-on's preferences, set **Unrealizer CLI** if `unrealizer` is not on
   PATH or in `bin/`, and optionally your game install folders under **Game
   folders** so maps and meshes find the texture packages they reference.

## Import options

- **Mesh**: which skeletal / vertex mesh in the package (filled in from the
  selected file), the package default, or all of them.
- **Skin packages**: `;`-separated texture packages holding a UT2004 character's
  skins (for example `Textures/PlayerSkins.utx`). Without them the mesh imports untextured.
- **Search folders**: extra folders searched for packages a map imports.
- **Scale**: 1 keeps Unreal units; 0.02 is close to meters.
- **Bone Dir** and **Pack Images**: passed to / applied after the glTF import.

Selecting several files imports each into its own collection. Converted glTF
folders go to **Conversion folder** (default: the system temp folder).

## Tests

```
python3 -m unittest discover blender/tests             # CLI layer, no Blender needed
blender -b --factory-startup --python blender/tests/blender_smoke.py -- target/release/unrealizer
python blender/tests/blender_smoke.py target/release/unrealizer   # same, with `pip install bpy`
```

The smoke test imports the `test-assets` samples (UE1/UE2/UE3 characters,
weapons, a static mesh, a raw `.3d` mesh and a map) and checks armatures,
actions and packed textures.
