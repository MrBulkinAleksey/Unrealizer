# Quick start

Unrealizer opens the game files of classic Unreal Engine games (Unreal Gold, UT99 PC/PS2/Dreamcast, Unreal Championship 1 & 2, Unreal II, UT2004, and UT3 PC/PS3/Xbox 360, plus UT4 and UE5 cooked content) and turns characters, weapons, maps, textures, and sounds into glTF, FBX, PNG, WAV, or UT2004 static meshes. UE4 and UE5 archives need `--game <Paks folder>`; see [docs/ue4-ue5.md](ue4-ue5.md).

You need your own copy of the game. Unrealizer ships no game content; see
[LEGAL.md](../LEGAL.md).

## 1. Get Unrealizer

**Download** a prebuilt build from the
[Releases](https://github.com/urpackage-org/Unrealizer/releases) page. On Windows,
run the `...-windows-x86_64-setup.exe` installer (no admin prompt; it adds
`unrealizer` to your PATH and the viewer to the Start menu). On Linux, unpack
the `...-linux-x86_64.tar.gz` and run `./install.sh` (installs to
`~/.local/bin`).

**Or build it** with [Rust](https://rustup.rs) installed:

```
git clone https://github.com/urpackage-org/Unrealizer
cd Unrealizer
cargo build --release
```

The programs land in `target/release/`: `unrealizer` (command line) and
`unrealizer-viewer` (3D viewer). The examples below write `unrealizer`;
use `target/release/unrealizer` (or `unrealizer.exe` on Windows) if it is
not on your `PATH`.

## 2. Find your game files

```
unrealizer games
```

lists the Unreal games Unrealizer found in your Steam libraries. For a disc,
GOG or other install, add its folder: `unrealizer games "D:/Games/UT2004"`.

Game content lives in these folders inside the install:

| Game | Characters | Weapons | Maps | Textures | Sounds / music |
|---|---|---|---|---|---|
| UT99 | `System/*.u` (models live in code packages) | `System/Botpack.u` | `Maps/*.unr` | `Textures/*.utx` | `Sounds/*.uax`, `Music/*.umx` |
| UT2004 | `Animations/*.ukx` + `Textures/PlayerSkins.utx` | `Animations/Weapons.ukx` | `Maps/*.ut2` | `Textures/*.utx` | `Sounds/*.uax`, `Music/*.ogg` |
| UT3 | `UTGame/CookedPC/**/CH_*.upk` | `UTGame/CookedPC/**/WP_*.upk` | `UTGame/CookedPC/Maps/*.ut3` | inside `.upk` | inside `.upk` |
| UE5 project | `Content/**/*.uasset` | | | | |

`unrealizer support` shows what converts for each game, and
`unrealizer support ut2004` (or any game id) lists that game's quirks; the
same information is on [docs/games.md](games.md).

## 3. Look before you convert

```
unrealizer scan  "<path>/Animations/HumanFemaleA.ukx"   # which game, what is inside, how to convert it
unrealizer list  "<path>/Animations/HumanFemaleA.ukx"   # every object inside
unrealizer-viewer "<path>/Animations/HumanFemaleA.ukx"  # browse it in 3D
```

`list` gives you the asset names (`MercFemaleA`, `NightFemaleA`...) the
commands below take.

## 4. Convert

A character, with skins and animations, to one glTF folder:

```
unrealizer convert "<UT2004>/Animations/HumanFemaleA.ukx" --asset MercFemaleA \
  --to gltf --skins "<UT2004>/Textures/PlayerSkins.utx" -o out/MercFemaleA
```

A UT99 map, with its textures and placed meshes, to a glTF scene:

```
unrealizer convert "<UT99>/Maps/DM-Deck16][.unr" --to gltf --search "<UT99>" -o out/Deck16
```

A static mesh, a texture, a sound:

```
unrealizer export-mesh    "<UT2004>/StaticMeshes/GeneralStatic.usx" -o out/mesh.gltf
unrealizer export-texture "<UT2004>/Textures/ServerIcons.utx" -o out/icon.png
unrealizer export-sound   "<UT2004>/Sounds/PlayerFootSteps.uax" -o out/step.wav
unrealizer batch          "<UT2004>" -o out/ut2004   # a whole install or mod folder, with batch-report.json
```

Open the `.gltf` in Blender (File > Import > glTF 2.0) or drag it into a UE5
Content Browser.

## 5. Mix a character and share the recipe

Pick a head from one character and arms from another:

```
unrealizer mix docs/recipes/examples/night-merc.recipe.json -o out/NightMerc
```

The recipe names game files as `ut2004:Animations/...`, so it finds your
install by itself (add `--game-dir <folder>` if it does not). Write your own,
check it with `unrealizer recipe check`, and share the `.recipe.json`:
it holds no game content. Details: [docs/recipes](recipes/README.md) and
[docs/character-mixer.md](character-mixer.md).

## When something fails

- **"unsupported" or "failed to parse"**: see
  [Troubleshooting](wiki/troubleshooting.md). Add `--json` before the
  command (`unrealizer --json info ...`) for machine-readable output to
  attach to a bug report.
- **Textures missing on a character**: pass the skin package with
  `--skins` (UT2004 player skins live in `Textures/PlayerSkins.utx`).
- **Map has holes or grey surfaces**: add `--search <game folder>` so the
  map's texture and mesh packages are found.

More: the [wiki](wiki/README.md).
