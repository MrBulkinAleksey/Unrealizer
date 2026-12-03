# UE4 and UE5 games

Unrealizer reads cooked UE4 and UE5 games (UT4, and other UE4/UE5 titles) straight from
their archives or loose `.uasset`/`.umap` files and converts meshes, animations,
materials/textures, sounds, and map layouts across the CLI, 3D Print, Character Mixer,
3D Viewer, and Blender add-on.

## Start

```
unrealizer scan <Game>/Content/Paks          # what is inside, and the exact export commands
unrealizer convert --game <Paks> /Game/Weapons/BioRifle/Bio_Rifle_1p --to gltf --anim /Game/Weapons/BioRifle/Animations/Idle_BIO -o out/BioRifle
unrealizer export-mesh  --game <Paks> /Game/Characters/SK_Hero -o SK_Hero.gltf
unrealizer export-texture --game <Paks> /Game/Characters/T_Hero_D -o T_Hero_D.png
unrealizer export-sound --game <Paks> /Game/Sounds/A_Hit -o A_Hit.ogg
unrealizer convert --game <Paks> /Game/Maps/CTF-Face.umap --to gltf -o out/CTF-Face
unrealizer render  --game <Paks> /Game/Characters/SK_Hero -o hero.png
unrealizer print   --game <Paks> /Game/Characters/SK_Hero -o hero.3mf
unrealizer batch <Paks> -o out/             # every mesh, texture, and sound + batch-report.json
unrealizer unpack <Paks> -o files/ [--filter Characters]   # extract raw files
```

Global options (work with every command):

| Option | When |
|---|---|
| `--game <dir\|.pak\|.utoc>` | Read packages from inside a game's archives. Package arguments are then paths inside: `/Game/X`, `Content/X`, or a unique suffix. Auto-detects UT4 archives when `--ue` is omitted. |
| `--aes-key <hex\|base64>` | Encrypted archives. Also `UNREALIZER_AES_KEY`. Unrealizer never guesses or downloads keys. |
| `--ue X.Y` | Version-less cooked files (`FileVersionUE4 = FileVersionUE5 = 0`): `ut4` for UT4 (sets `file_version_ue4 = 513` + UT4 mesh branches; do not use `4.15`), `4.18`, `4.27`, `5.1`, etc. Also `UNREALIZER_UE_VERSION`. |
| `--usmap <file>` | UE5 (and late UE4) games with unversioned properties: the game's mappings, dumped with UE4SS or Dumper-7. Also `UNREALIZER_USMAP`. |

Loose `.uasset`/`.uexp`/`.ubulk` and `.umap` files work without `--game` (resolving `/Game/...` and `/Engine/...` references from any ancestor `Content/` folder).

The GUI viewer (`unrealizer-viewer`) browses `.pak`/`.utoc` archives and loose `.uasset`/`.umap` files directly, displays textured meshes and full `.umap` levels, and provides a top-bar **UE4/5** menu for `--ue`, `--aes-key`, and `--usmap`. The Blender add-on (`blender/unrealizer_import`) supports `.uasset`/`.umap` and exposes `--game`, `--ue`, `--usmap`, `--aes-key`, and `--anim` in preferences and the import dialog.

## What converts

| Asset | Notes |
|---|---|
| Archives | `.pak` v1-v11 (AES, zlib/gzip/Oodle/zstd/LZ4), IoStore `.utoc/.ucas` with zen packages. `_P` patch paks override base archives using natural patch order. |
| Static meshes | LOD0 to glTF/FBX (`read_static_mesh`), from inline data or `.ubulk`, with resolved material slots, PBR parameters, and diffuse/normal maps. |
| Skeletal meshes | LOD0 with reference skeleton, skin weights, and resolved PBR materials/textures (UE4.13-4.18, 4.19-4.23, and 4.24+ layouts), including UT4 hybrid (`4.16/4.15`). Supported in `convert`, `mix`, `print`, `render`, `viewer`, and Blender. |
| Animations | Cooked `USkeleton` + `UAnimSequence` (`--anim`, repeatable) covering UE4.0-4.27+ track formats (`TransferPerTrackData`, `ACF_*`/`AKF_*`) and inline ACL `compressed_tracks` (`AnimBoneCompressionCodec_ACL`, ACL 2.0-2.1 `qvvf`) unified onto glTF keyframe samplers. |
| Materials & Textures | `Material` and nested `MaterialInstanceConstant` chains resolving base color/normal/emissive/opacity maps, tints, scalars, and blend modes; `Texture2D` (including UE5.4+ `bHasCpuCopy` `FSharedImage` fallback) to PNG/TGA/EXR. |
| Sounds | Cooked `USoundWave` (`FFormatContainer`, `FStreamedAudioChunk` inline + `.ubulk`) to `.ogg`, `.opus`, ADPCM, or 16-bit PCM `.wav`. |
| Maps | `.umap` `StaticMeshComponent`, `InstancedStaticMeshComponent` / `HISM` / `FoliageInstancedStaticMeshComponent`, `SkeletalMeshComponent`, `LandscapeComponent` heightmaps, World Partition `__ExternalActors__` / `_Generated_` cells (plus Zen `PackageId` import resolution), and punctual/sky lights (`KHR_lights_punctual`) with slot deduplication and `MaterialCache`. |

## Not yet

- Database-split ACL `AnimSequence` (`has_database`) and stripped-keyframe ACL clips (`has_stripped_keyframes`).
- Nanite-only meshes without a fallback LOD.
- AES-CTR IoStore encryption.

## Checked on

- 48 repak sample paks v1-v11, with and without compression and encryption. Byte-for-byte.
- Real UT4 `.pak` (`UnrealTournament-WindowsNoEditor.pak`): `Bio_Rifle_1p` + `--anim Idle_BIO --anim Shoot_BIO` (18,824 verts, 29,972 tris, 63 bones, 2 anims, 4 materials, 5 textures; imported with 0 errors and deforming meshes in Blender 5.3.0), `Example_Map` (59/60 placements, 14 punctual lights, 8 mats, 6 textures), and `CTF-Face` (2,229/2,334 placements, 101 unique meshes, 147 lights, 73 mats, 63 textures).
- UE5.1 cooked meshes and textures (Clay: Sphere, SM_SkySphere, S_1_Unit_Plane, T_*), with `.usmap`.
- UE4.18 cooked skeletal mesh (Code Vein `SK_Inner_Female1`): 81 bones, skinned glTF, 0 validator errors; loads cleanly in Mixer and Blender add-on tests.
- UE4 map (Bloodstained `m01SIP_000_BG.umap`): 211 placements, 30 lights, 0 skipped.

Format references: CUE4Parse (Apache-2.0), repak and retoc (MIT/Apache), UAssetAPI (MIT).
