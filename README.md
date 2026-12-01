# Unrealizer

Open-source asset converter for classic Unreal Engine games. Reads UE1, UE2, and UE3 packages (plus console releases) and writes standard interchange files (glTF, FBX, PNG, WAV, STL/3MF) or UT2004 `.usx` static meshes.

New here? Read the [quick start](docs/quick-start.md), then the [wiki](docs/wiki/README.md). Unrealizer ships no game files: point it at games you already own ([LEGAL.md](LEGAL.md)).

## Supported games

- **UE1:** Unreal Gold and Unreal Tournament (UT99) PC, plus UT99 PS2 (`.umd`, `.lin`, AICA audio) and Dreamcast (`.u`, `.unr`, `.utx`, `.pvr`, `.adx`, `.dat`).
- **UE2:** Unreal Championship 1, Unreal Tournament 2003/2004, Unreal II: The Awakening (`.un2`, Golem `.gem`), and Unreal Championship 2 (Xbox).
- **UE3:** Unreal Tournament 3 on PC, PS3 (big-endian `.xxx`, zlib, RSX textures, `.msf` audio), and Xbox 360 (big-endian `.xxx`, LZX, tiled textures, `.xma` audio).
- **UE4 and UE5 (paused):** Early `.pak`, `.utoc`, and `.uasset` readers exist in the repository ([docs/ue4-ue5.md](docs/ue4-ue5.md)), though active development is paused while classic UE1–UE3 support is finished.

Run `unrealizer support` (or check [docs/games.md](docs/games.md)) for the full support matrix and per-game notes.

## What else is in the box

- **3D viewer:** `unrealizer-viewer` previews packages, maps, and glTF exports ([docs/viewer](docs/viewer/README.md)).
- **Blender add-on:** Imports packages into Blender with skeletons, animations, and textures ([blender/](blender/README.md)).
- **Character and weapon mixer:** `unrealizer mix` builds modular characters or weapons from `.recipe.json` files ([docs/character-mixer.md](docs/character-mixer.md), [docs/weapon-mixer.md](docs/weapon-mixer.md)).
- **3D printing:** `unrealizer print` exports watertight STL, 3MF, and OBJ meshes ([docs/3d-printing.md](docs/3d-printing.md)).
- **Batch export:** `unrealizer batch` converts an entire install or mod folder and writes `batch-report.json` ([docs/batch.md](docs/batch.md)).

## Install

Prebuilt downloads are on the [Releases](https://github.com/urpackage/Unrealizer/releases) page:

- **Windows:** run `unrealizer-<version>-windows-x86_64-setup.exe`. It installs for your user without an admin prompt, adds `unrealizer` to PATH, and adds a Start menu entry for the viewer. A plain `.zip` is there too.
- **Linux:** unpack `unrealizer-<version>-linux-x86_64.tar.gz` and run `./install.sh` (installs to `~/.local/bin`; `./install.sh --uninstall` removes it).

Every release bundle includes `LICENSE`, `LEGAL.md`, and `BRING-YOUR-OWN-GAME-FILES.txt`. Building and cutting a release: [docs/releasing.md](docs/releasing.md).

## First steps

```
unrealizer scan <any game file or folder>   # which game, what is inside, the command to convert it
unrealizer convert <file> --asset <Name>    # character, weapon or map -> glTF folder (skins found automatically)
unrealizer support                          # what converts for each game; `support ut2004` for quirks
```

## Commands

```
cargo test --workspace
cargo run -p unrealizer-cli -- info <package>
cargo run -p unrealizer-cli -- list <package>
cargo run -p unrealizer-cli -- export-texture <package> [object] -o out.png
cargo run -p unrealizer-cli -- export-sound <package> [--all] [--wav] -o out-dir/
cargo run -p unrealizer-cli -- convert <ukx> --to gltf --asset <Mesh> --skins <utx> -o out-dir/
cargo run -p unrealizer-cli -- convert <upk> --to ut2004 --asset <StaticMesh> -o out-dir/
cargo run -p unrealizer-cli -- export <pkg> -o out.gltf
cargo run -p unrealizer-cli -- export-mesh <pkg> -o out.gltf   # or .fbx
cargo run -p unrealizer-cli -- unpack <file.umod|file.umd|dir> -o files/
cargo run --release -p unrealizer-cli -- batch <install-or-mod-dir> -o out-dir/ [--check]
cargo run --release -p unrealizer-viewer -- [folder|package|.gltf]
cargo run --release -p unrealizer-cli -- render <asset> --style neon --title "Name" -o shot.png
python3 -m unittest discover blender/tests
cargo run -p unrealizer-cli -- mix <recipe.json> -o out-dir/
cargo run -p unrealizer-cli -- weapon-info <pkg> [--class <C>|--asset <Mesh>]
cargo run -p unrealizer-cli -- print <pkg|.gltf|recipe.json> [--anim A --frame N] [--height 120] [--base round] -o out.3mf
cargo run -p unrealizer-cli -- build-map <map.json> -o out-dir/ [--game ut99|ut2004]
cargo run -p unrealizer-cli -- games [<install-or-project-dir>...]
cargo run -p unrealizer-cli -- recipe check <x.recipe.json>...
cargo run -p unrealizer-cli -- recipe gallery <dir> -o <dir>/index.html
```

To run optional tests that read real game packages, set `UNREALIZER_TEST_ASSETS` to your sample folder before `cargo test --workspace`.

## License

Unrealizer is free software under the [GNU General Public License v3.0 or later](LICENSE).
It ships no game assets: supply files from games you own.
