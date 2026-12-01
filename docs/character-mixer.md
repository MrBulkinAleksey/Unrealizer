# Character part mixer

Build a new character from body regions of other characters (a head from
one, arms from another) across the Unreal games Unrealizer reads, and install
it into a game or UE5 project.

Status: **prototype** (2026-12-01). The library core works on real UT2004
characters and rebinds UT2004 geometry onto a UE5 skeleton. UT2004 installs
write the sources UT2004's own `ucc make` turns into a player model (one
build step; `ucc make` succeeds on a real install, not yet checked in a match); UT99 / UT3 / UT4 installs are still
blocked; see [Limits](#limits).

## Quick start

`recipe.json` (package paths are relative to the recipe file). To share a
mix, wrap it in a [recipe file](recipes/README.md) and use game paths
(`ut2004:Animations/HumanFemaleA.ukx`) so it builds on anyone's install:

```json
{
  "name": "NightMerc",
  "base": "merc",
  "parts": [
    { "source": "egypt", "regions": ["head"] },
    { "source": "night", "regions": ["left_arm", "right_arm", "left_hand", "right_hand"] }
  ],
  "sources": {
    "merc":  { "package": "HumanFemaleA.ukx", "asset": "MercFemaleB", "skins": ["PlayerSkins.utx"] },
    "egypt": { "package": "HumanFemaleA.ukx", "asset": "EgyptFemaleA", "skins": ["PlayerSkins.utx"] },
    "night": { "package": "HumanFemaleA.ukx", "asset": "NightFemaleA", "skins": ["PlayerSkins.utx"] }
  }
}
```

```
unrealizer mix recipe.json -o out/                      # glTF + textures + mix-report.json
unrealizer mix recipe.json -o out/ --install ~/MyProject # also drop it into a UE5 project
unrealizer mix recipe.json -o out/ --install "<steam>/Unreal Tournament 2004"  # UT2004 sources + build steps
unrealizer games                                         # list detected installs and what each needs
```

Regions: `head`, `torso`, `hips`, `left_arm`, `right_arm`, `left_hand`,
`right_hand`, `left_leg`, `right_leg`, `left_foot`, `right_foot`. The `base`
source supplies the skeleton, the animations and every region no pick
claims. A later pick of the same region wins.

## How it works

Code: `crates/unrealizer-core/src/mixer/` (library) and `games/` (installs).

1. **Rig map** (`mixer/rig.rs`). Every bone name is tokenized
   (`b_LeftForeArm` -> `left fore arm`) and matched against a synonym table
   to one of 21 canonical landmarks (pelvis, spine, chest, neck, head,
   clavicle/upper arm/forearm/hand, thigh/calf/foot/toe per side). Rig
   prefixes (`Bip01`, `b_`, `nf_b_`, `mixamorig:`) fall away. Spine chains of
   any length collapse to Spine (first) and Chest (the one under the neck).
   Unmatched bones (twists, ponytails, weapon sockets, fingers) inherit their
   nearest matched ancestor. A recipe can add `bone_overrides`
   (`{"MyOddBone": "left_hand"}`) for rigs the rules miss.
2. **Parts** (`mixer/part.rs`). Each triangle belongs to the region holding
   most of its three vertices' skin weight.
3. **Bind convention.** The UE1-3 readers keep Unreal's legacy bone
   quaternions (inverted for non-root bones); the UE5 reader stores standard
   ones. `BindConvention::detect` picks whichever convention puts skinned
   vertices next to their bones, so bone positions are right for both.
4. **Retarget** (`mixer/retarget.rs`). Uses landmark positions only, never
   bone axes (they differ per rig):
   - a body frame (pelvis origin, pelvis->head up, right->left side) aligns
     the source's mesh space to the target's and scales by pelvis->head
     height (absorbs Unreal-unit and orientation differences between games);
   - per landmark, a swing rotation turns the source segment
     (upper arm -> forearm, ...) onto the target's and stretches it to the
     target segment length, so an A-pose arm lands on a T-pose arm;
   - each vertex blends its influences' landmark transforms and its weights
     move to the target bone of the same name, else the same landmark.
5. **Assemble** (`mixer::mix`). Base skeleton and animations, parts appended
   with their own material slots and textures. The result is an ordinary
   `CharacterClosure`, so `export::gltf::export_closure` writes it and its
   `report` lists what came from where.
6. **Weld seams** (`mixer/seam.rs`). A part's *cut* vertices are those whose
   position a triangle left behind in the source also uses (the neck ring of
   a head, the shoulder ring of an arm). The part further from the core
   (hands/feet > head/limbs > torso/hips; then later recipe parts) snaps its
   cut vertices onto the nearest cut vertex of the part it hangs from, within
   12% of pelvis-head height, copying position, normal and skin weights so
   the seam stays closed under animation. Spare vertices on the wider ring
   then close onto the welded ring. The report gives welded / left-open
   counts.

## UT2004 install

A raw `.ukx` writer is not the route: a UT2004 `USkeletalMesh` carries
`FStaticLODModel` render data whose `SkinningData` stream is an undocumented
engine format (UEViewer skips it too), and a mesh without valid LOD models
would not render. Instead `games::ut2004::character_files` writes what a
modder would hand to UT2004's own compiler, which generates that data:

| File | Content |
|---|---|
| `<Name>/Models/<Name>.psk` | ActorX mesh (`export::psk`), Y-mirrored like UEViewer's exporter so UnrealEd's import mirror restores it |
| `<Name>/Classes/<Name>.uc` | `#exec MESH MODELIMPORT`, `ORIGIN`/`SCALE` from the base mesh (`MeshOrigin` 0,0,105, `RotOrigin` yaw -16384, scale 0.44 for HumanFemaleA), `DEFAULTANIM` linking the base's `MeshAnimation` (`HumanFemaleA.BipedFemaleA`), `MESHMAP SETTEXTURE` per slot |
| `<Name>/Textures/<Tex>.tga` | Only skins the game does not ship. Any skin found in the install's `Textures/PlayerSkins.utx` is referenced (`PlayerSkins.<Tex>`), not copied, so a mix of stock characters imports no textures and keeps the stock team-colour variants. Imported skins are DXT-compressed (`DXT=1 ALPHA=0` when opaque, else `DXT=5`) |
| `System/<Name>.upl` | Player record: `Mesh=<Name>.<Name>Mesh`, `BodySkin`/`FaceSkin` = slots 0/1, the base character's stock `species=` (`xGame.SPECIES_Merc`; `SPECIES_Human` when unknown), and the `Portrait=` of the stock character whose head the mix wears (read from the install's `System/*.upl`) |

Material slots no triangle uses (the base's replaced head) are dropped, and
the face texture is moved to slot 1, because xPawn overwrites `Skins[0]` and
`Skins[1]` with `BodySkin` and `FaceSkin`; later slots keep the mesh's own
textures.

Then: add `EditPackages=<Name>` to `[Editor.EditorEngine]` in
`System/UT2004.ini`, run `ucc make` in `System/`, pick the character.
`mix --install` prints these steps; `apply_install` never edits the ini.

## Viewer / GUI API

Everything the CLI does is a library call, so the 3D viewer drives it: see the
Character Builder panel in [docs/viewer](viewer/README.md#character-builder).

| Call | Use |
|---|---|
| `mixer::load_source(id, &SourceRef)` | Load a character from a package (UE1, UE2 with skins, UE3). |
| `mixer::summarize(&closure, &overrides)` | Regions with triangle counts, recognized landmarks, `missing_core`. Drives a part picker. |
| `mixer::extract_part(&mesh, &rig, &regions)` | One part as a standalone mesh, for previewing a pick. |
| `mixer::mix(&recipe, &sources)` | The mixed `CharacterClosure`. `MixRecipe` is serde JSON, so the viewer can save/load mixes. |
| `games::detect_installs(&steam_roots, &extra)` | Steam (including secondary libraries) + given folders. |
| `games::plan_character_install(&install, name)` | Files a character install needs, each `Ready` or `Blocked(reason)`. |
| `games::apply_install(&plan, &payloads, overwrite)` | Writes a ready plan; refuses blocked plans, paths outside the character folder, and existing files unless `overwrite`. |

## Proof (2026-12-01)

`tests/mixer_real.rs`, against `test-assets/`:

- All four UT2004 female meshes tested (`MercFemaleA/B`, `NightFemaleA`,
  `EgyptFemaleA`) are mixable (pelvis + head + all limbs recognized).
- Egypt head on MercFemaleB: triangle count is exactly Merc minus its head
  plus Egypt's head; the head sits on Merc's head bone; skeleton and all 89
  animations are Merc's.
- MercFemaleB (UT2004, 31-bone Biped, T-pose, ~62 units pelvis->head) rebound
  onto the UE 5.7 `female_common_Skeleton` (54 bones, A-pose, ~134 units):
  every limb's geometry lands on the matching UE5 segment (within 0.05 x
  height for arms and legs).

A render of the three-way mix and the UE5 rebind was checked by eye: parts
sit on the right bones, the UE5 rebind takes the A-pose, nothing is mirrored.

## Limits

- **UT2004 builds, but is not yet checked in a match.** On 2026-12-01
  `ucc make` built a Merc/Egypt/Night mix on a real UT2004 install with
  0 errors and 0 warnings (MODELIMPORT, DEFAULTANIM link and stock skin
  references all accepted). With stock skins referenced and collapsed seam
  triangles removed, `NightMerc.u` is 343 KB (28 MB when the skins were
  copied as TGAs) and the mesh imports without warnings. The DXT import
  path for non-stock skins has not been run through `ucc` yet. Nobody has yet looked at it in game. The `.upl` has no
  `Text=` (menu biography).
- **UT99 / UT3 / UT4 installs are blocked.** UT99 player models are vertex
  meshes (a `.u` writer), UT3 needs a cooked `.upk` (+ `UTCustomChar.ini`),
  UT4 a cooked `.pak`. `games` reports which file blocks each game. UC2 is
  Xbox-only, so there is no install to write into.
- **UE5 projects** get the glTF folder under
  `Content/Unrealizer/Characters/<Name>/`; the editor imports it
  (Interchange). That is not a cooked `.uasset` and not instant play.
- **Seams are welded only where the source mesh was connected.** UT2004
  characters are often built from separate overlapping pieces (Night's arms,
  many hands); a piece that was never joined to its neighbour has no cut
  ring, so nothing is welded and it overlaps as it did in the source. Rings
  of very different size weld with some stretched triangles. Triangles the
  weld collapses (two corners on one point) are removed and counted in the
  report; UT2004's importer warned on, then dropped, 17 such faces before.
- **Only skinned humanoids.** Vertex-animated UE1 meshes (`.3d`) and
  morph targets are not mixed (morph loss is reported). Non-humanoid rigs
  (Krall, Skaarj tails) need `bone_overrides` and may still not fit.
- **Loaders:** UE2 packages load with skins; UE1/UE3 load geometry and
  skeleton only (no textures); UE4/UE5 skeletal meshes cannot be loaded yet
  (only UE5 skeletons, which can serve as a base via the library).
- **Swapped regions keep their own textures** (each part adds its source's
  material slots), so a mixed character has more slots than either source.
- The glTF exporter assumes the legacy bone-quaternion convention, so
  exporting a mix whose *base* is a UE5 skeleton gives wrong joint
  rotations in glTF (the geometry is right). UE2 bases export correctly.

> **Canon review note (2026-11-30):** Since PR #56 the core reads cooked UE4/UE5 skeletal meshes (`assets::ue45::skeletal_mesh`: LOD0, reference skeleton, skin weights, stored in the legacy UE1-3 bone convention). "UE4/UE5 skeletal meshes cannot be loaded yet" means `mixer::load_source` does not route to that reader yet. The wrong-joint glTF limit applies only to bases from the editor-save `assets::ue5::skeleton` reader. Dates written 2026-12-01 are UTC (evening of 2026-11-30 Pacific).
