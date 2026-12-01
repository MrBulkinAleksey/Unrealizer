# File types

Unreal games store almost everything in **packages**: one file holding many
objects (textures, meshes, sounds, scripts). The extension is a hint about
what is inside, not a different format. `unrealizer scan <file>` tells you
which game made it and how to convert it; `unrealizer list <file>` shows the
objects. `unrealizer batch <folder>` converts everything it can in a folder.

## UE1 and UE2 (UT99, Unreal, UT2004, UC2)

| Extension | Holds | Read with |
|---|---|---|
| `.unr` (UE1), `.ut2` (UT2004) | A map: BSP geometry, placed actors, terrain (UE2) | `convert <map> --to gltf --search <game folder>` |
| `.utx` | Textures | `export-texture`, `batch` |
| `.usx` | Static meshes (UE2) | `export-mesh` (glTF or FBX) |
| `.ukx` | Skeletal meshes and animations (UE2) | `convert --to gltf --asset <Name> --skins <utx>` |
| `.u` | Compiled script classes, often with meshes, textures and sounds inside. UT99 player and weapon models live here. | `list`, then `convert --asset <Name>` |
| `.uax` | Sounds | `export-sound` |
| `.umx` | Music (tracker modules inside a package, UE1/UE2) | `list` |
| `.ogg` | Music (UT2004, plain Ogg Vorbis) | any audio player |
| `.ka` | Karma physics data (UE2) | `info` |
| `.umod` (UE1/UE2), `.ut4mod` | Mod installers bundling packages | `unpack`, then the commands above |
| `.int`, `.upl`, `.ini` | Text: localization, player lists, config | a text editor |
| `_d.3d` + `_a.3d` | UE1 vertex-mesh source files (mod tools) | `export-mesh3d` |

UC2 (Xbox) packages use the same extensions once extracted from the disc.

## UE3 (UT3)

| Extension | Holds | Read with |
|---|---|---|
| `.upk` | Any content: characters (`CH_*`), weapons (`WP_*`), textures, sounds | `list`, `convert --asset <Name>` |
| `.ut3` | A map | `info`, `list` |
| `.tfc` | Streamed texture mips, shared by many packages | not read yet: textures that keep their top mips here come out smaller or are reported unsupported |
| `.u` | Script classes | `list` |

## UE4 and UE5 (UT4 pre-alpha, UE5 projects)

| Extension | Holds | Read with |
|---|---|---|
| `.uasset` | One asset (editor save or cooked) | `info`, `list`, `convert` |
| `.umap` | A level | `info` |
| `.uexp`, `.ubulk` | The rest of a cooked `.uasset`, split out | read together with the `.uasset`; `.ubulk` is not read yet |
| `.pak`, `.utoc`/`.ucas` | Archives of cooked assets (UT4, shipped games) | not read yet |
| `.uproject` | Marks a UE5 project folder | `games <folder>` |

## What Unrealizer writes

| Output | Used for |
|---|---|
| `.gltf` + `.bin` + `textures/` | Characters, weapons, maps, meshes. Opens in Blender and UE5 (Interchange). |
| `.fbx` | Static meshes, for tools that prefer FBX. |
| `.png`, `.tga`, `.exr` | Textures. |
| `.wav` | Sounds. |
| `.psk` + `.uc` import script | UT2004 characters, built into a package by the game's own `ucc make` (in progress). |
| `.uasset` (cooked) | Experimental UE4/UE5 output; UE does not load it as editable source. Import the glTF or PNG instead. |
| `map.json`, `mix-report.json` | What was converted, what was approximated and what was skipped. |

> **Canon review note (2026-11-30):** The UE4/UE5 table predates PR #56. `.pak` (v1-v11; AES; zlib/gzip/Oodle/zstd/LZ4) and IoStore `.utoc`/`.ucas` archives are read with `--game`. `.ubulk` payloads are read for textures and static meshes. `.umap` static-mesh placements convert to a glTF scene with `convert --to gltf`. Cooked `.uasset` static meshes, skeletal meshes and `Texture2D` export with `export-mesh`/`export-texture`. Unversioned cooked files need `--ue X.Y` (and `--usmap` for unversioned properties). See `docs/ue4-ue5.md`.
