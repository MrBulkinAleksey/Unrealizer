# UE4 and UE5 games

Unrealizer reads cooked UE4 and UE5 games (UT4, and other UE4/UE5 titles) straight from
their archives and converts meshes, textures and map layouts to glTF and PNG.

## Start

```
unrealizer scan <Game>/Content/Paks          # what is inside, and the exact export commands
unrealizer export-mesh  --game <Paks> /Game/Characters/SK_Hero -o SK_Hero.gltf
unrealizer export-texture --game <Paks> /Game/Characters/T_Hero_D -o T_Hero_D.png
unrealizer batch <Paks> -o out/             # every mesh and texture + batch-report.json
unrealizer convert --game <Paks> /Game/Maps/MyMap.umap --to gltf -o out/MyMap
unrealizer unpack <Paks> -o files/ [--filter Characters]   # extract raw files
```

Global options (work with every command):

| Option | When |
|---|---|
| `--game <dir\|.pak\|.utoc>` | Read packages from inside a game's archives. Package arguments are then paths inside: `/Game/X`, `Content/X`, or a unique suffix. |
| `--aes-key <hex\|base64>` | Encrypted archives. Also `UNREALIZER_AES_KEY`. Unrealizer never guesses or downloads keys. |
| `--ue X.Y` | Cooked files with no engine version (most shipped games): `4.15` for UT4. Also `UNREALIZER_UE_VERSION`. |
| `--usmap <file>` | UE5 (and late UE4) games with unversioned properties: the game's mappings, dumped with UE4SS or Dumper-7. Also `UNREALIZER_USMAP`. |

Loose `.uasset`/`.uexp`/`.ubulk` files work without `--game`. The viewer opens them too
(set `UNREALIZER_UE_VERSION` for unversioned files).

## What converts

| Asset | Notes |
|---|---|
| Archives | `.pak` v1-v11 (AES, zlib/gzip/Oodle/zstd/LZ4), IoStore `.utoc/.ucas` with zen packages. `_P` patch paks override the base game. |
| Static meshes | LOD0 to glTF/FBX, from inline data or `.ubulk`. |
| Skeletal meshes | LOD0 with reference skeleton and skin weights (UE4.13-4.18, 4.19-4.23 and 4.24+ layouts). |
| Textures | Texture2D to PNG/TGA/EXR. Mips in a `.ubulk` that is missing are skipped. The export uses the largest size present. |
| Maps | A `.umap`'s StaticMeshComponents (attach chains composed) as one glTF scene, plus `map.json` with every placement. Meshes come from `--game`, or from the `Content` folder the map sits in. |

## Not yet

- Animations (AnimSequence, including ACL in UE5).
- Instanced/foliage meshes, landscape and BSP in maps, and World Partition.
- Materials (meshes carry slot indices, no textures assigned).
- Sounds.
- UE5.4+ textures with a CPU copy, and Nanite-only meshes without a fallback LOD.
- AES-CTR IoStore encryption.

## Checked on

- 48 repak sample paks v1-v11, with and without compression and encryption. Byte-for-byte.
- UE5.1 cooked meshes and textures (Clay: Sphere, SM_SkySphere, S_1_Unit_Plane, T_*), with `.usmap`.
- UE4.18 cooked skeletal mesh (Code Vein `SK_Inner_Female1`): 81 bones, skinned glTF, 0 validator errors.
- UE4 map (Bloodstained `m01SIP_000_BG.umap`): 211 static mesh placements.

Not yet checked on UT4's own paks.

Format references: CUE4Parse (Apache-2.0), repak and retoc (MIT/Apache), UAssetAPI (MIT).

> **Canon review note (2026-11-30):** "Sounds" under Not yet means no verified real-game support; `export-sound` can already pull WAV/Ogg out of loose UE4/5 `SoundWave` exports by signature scan, unverified on real samples. The cooked skeletal mesh reader stores bones in the legacy UE1-3 convention (child rotations conjugated), so glTF joints from this path are correct, unlike the editor-save UE5 `Skeleton` reader used by the mixer.
