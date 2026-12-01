# 3D printing

Unrealizer can turn any character, weapon, static mesh, map or mixed
character into a file your slicer accepts: **3MF** (colour, every part in one
file), **STL** (any slicer) or **OBJ** (+ MTL + PNG textures).

The pipeline lives in `crates/unrealizer-print` and is shared by the CLI and
the viewer.

## The quick way (viewer)

1. Open the asset in the viewer (`cargo run --release -p unrealizer-viewer`).
2. Click **🖨 3D Print** in the viewport toolbar (or *File → 3D Print…*).
3. Follow the five steps:
   1. **Pose**: rest pose, or pick an animation and drag the frame slider.
   2. **Size**: tabletop miniature (32 mm), action figure (100 mm), statue
      (200 mm) or any height; pick filament or resin (sets the thinnest wall
      checked: 0.8 mm or 0.4 mm).
   3. **Make it printable**: base (none / round / square) and repair mode.
   4. **Split into parts**: one piece, separate pieces, *fit my printer*
      (pick a printer preset) or cut at a height.
   5. **Colour and file**: full colour, a few filament colours (for an AMS /
      MMU), or none; choose 3MF / STL / OBJ and where to save.
4. **Preview** shows the printable result in the viewport. Walls thinner
   than your printer can make are painted **red**. **Back to asset** returns
   to the original. **Export** writes the file.

## The CLI

```
unrealizer print <input> [-o out.3mf] [options]
```

`<input>` is a package (`.ukx`, `.usx`, `.u`, `.upk`, maps `.unr`/`.ut2`…), a
UE1 `*_d.3d` vertex mesh, a mixer recipe `.json`, or a converted `.gltf`/`.glb`.
Without `-o` the output is `<name>-print.3mf` in the current folder.

| Option | Meaning |
|---|---|
| `--asset NAME` | Mesh inside the package (first one by default) |
| `--skins A.utx …` | Skin packages (found next to the package when omitted) |
| `--list-anims` | List poses you can print, then stop |
| `--anim NAME --frame N` / `--time S` | Bake that animation frame (UE1 vertex meshes: `--frame N` alone) |
| `--height MM` | Model height (default 100 mm) |
| `--longest MM` | Longest side instead (weapons, maps) |
| `--scale 1:10` | Real-world scale, 1 Unreal unit = 1 cm |
| `--base round\|square` | Add a display base (`--base-height`, `--base-size`) |
| `--solid auto\|always\|never` | Rebuild as one watertight solid (default: only when needed) |
| `--detail MM` | Solid rebuild detail (smaller = finer and slower) |
| `--thicken MM` | Grow every wall (implies a solid rebuild) |
| `--min-wall MM` | Thinnest wall your printer makes (default 0.8) |
| `--split pieces\|fit` | One part per piece, or cut to fit `--bed 256x256x256` |
| `--cut z=60` | Cut at 60 mm from the bottom (repeatable, x/y/z) |
| `--color texture\|palette:N\|none` | Full colour, N filament colours, or none |
| `--report r.json` | Also save the report as JSON (`--json` prints it) |

Examples:

```
# A 120 mm MercFemaleB in the rifle-aimed pose on a round base
unrealizer print HumanFemaleA.ukx --asset MercFemaleB --skins PlayerSkins.utx \
    --anim Rifle_Aimed --frame 0 --height 120 --base round -o merc.3mf

# A 28 mm resin miniature split for a 4-colour AMS
unrealizer print HumanFemaleA.ukx --height 32 --min-wall 0.4 --base round \
    --color palette:4 -o mini.3mf

# A weapon 200 mm long, cut so it fits an Ender 3, one STL per part
unrealizer print WP_LinkGun.upk --longest 200 --split fit --bed 220x220x250 -o link.stl

# Print a mixed character straight from its recipe
unrealizer print my-character.json --base square -o mixed.3mf
```

## What happens to the mesh

1. **Pose**: skinning, morph targets and node animation are evaluated at the
   chosen frame, so the print matches what the game shows.
2. **Scale and place**: converted to millimetres, Z up, centred, standing on
   the build plate.
3. **Surface repair**: seams the game split for UVs and normals are welded,
   zero-area and doubled faces (including back-to-back pairs) are removed,
   every piece is oriented outward, and every hole is closed (flat holes get
   a clean cap, twisted ones a fan).
4. **Base** (optional): a bevelled round or square plinth sized to the feet;
   the model sinks 0.6 mm into it so the two fuse.
5. **Solid rebuild** (when needed or asked): the model is voxelised, the
   inside filled, overlapping pieces (armour plates, hair, straps) merged,
   walls optionally thickened, and the surface rebuilt. The voxel set is made
   well-composed so the result is always watertight and manifold; it is then
   smoothed and recoloured from the original textures. It grows the model by
   up to one voxel (0.25 mm at default detail).
6. **Wall-thickness check**: a ray from every face into the material
   measures the wall; anything under the minimum is reported and shown red in
   the viewer preview.
7. **Split** (optional): by separate pieces, by plane cuts, or automatically
   so each part fits the build volume. Cut faces are capped, so every part
   stays solid. Parts are laid out side by side on the plate.

## Formats and colour

- **3MF** (recommended): millimetres, one object per part. Full colour uses
  the 3MF Materials extension (textures with UVs, or per-face colours after a
  solid rebuild). Filament colours write a `basematerials` palette.
  Full-colour printers and Windows 3D Builder read textures; FDM slicers
  differ in which 3MF colour data they import, so for an AMS / MMU also try
  OBJ with `--color palette:N`.
- **STL**: binary, geometry only. Several parts → one file per part.
- **OBJ**: Z up, millimetres, with an MTL. Full colour writes the textures as
  PNG next to it; filament colours write one material per colour (Bambu
  Studio's OBJ colour import works from these).

## Limits

- UE3 static meshes and UE4/UE5 packages have no mesh reader yet; convert to
  glTF another way and print the glTF.
- Maps print as their world geometry surface; a playable-space diorama
  (walls with thickness, roof removed) is not built yet.
- Cuts have no alignment pegs; glue the parts.
