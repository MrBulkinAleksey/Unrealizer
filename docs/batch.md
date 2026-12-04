# Batch conversion and mod packages

`unrealizer batch` converts every package under a game install, a mod folder,
or a single file, and writes `batch-report.json` saying what happened to each.

```
unrealizer batch "~/Games/UT2004" -o ut2004-out
unrealizer batch MyMod/ -o mymod-out --search "~/Games/UT2004"   # resolve the game's own packages
unrealizer batch MyMod/ -o mymod-out --check                     # just check what can be read
```

Options: `--check` reads every file and reports its contents without
converting; `--search <dir>` (repeatable) adds folders whose packages satisfy
imports. A search folder covers its package subfolders too (up to four levels,
any letter case, skipping folders such as `Help`, `Web`, `Music`), so a game
root like `~/Games/UT2004` finds `Textures`, `StaticMeshes`, `System` and
`maps` by itself; `-j/--jobs <n>` sets how many packages convert at once (default: one
per CPU core); `--timeout <secs>` (default 600) gives up on a package that
hangs. The global `--json` flag prints the report to stdout as well.

## What gets converted

The output mirrors the source layout, one folder per package
(`Textures/Foo.utx/`):

| Package holds | Output | Engines |
|---|---|---|
| A map (`Level`) | `map/` (glTF scene + `map.json`, same as `convert --to gltf`) | UE1, UE2 |
| Skeletal or vertex meshes | `meshes/<Name>/` glTF closure per mesh | UE1, UE2, UE3 |
| Static meshes | `static-meshes/<Name>.gltf` with its textures in `static-meshes/textures/` (same materials as `convert --asset <Name> --to gltf`) | UE2 |
| Textures | `textures/<Name>.png` | UE1-UE5 |
| Sounds | `sounds/<Name>.wav` | UE1, UE2 (embedded WAV) |

Skipped with a note: music, procedural (fire/water/ice) textures, cubemaps
(a UE2 `Cubemap` only points at its six face textures, which export on their
own), and mesh types an engine doesn't support yet. A map package converts as a map only; its
embedded textures go into the map's `textures/`.

From UE4/UE5 archives (`--game <Paks>`), each package writes one file next to
its path: `<Package>.gltf`, `.png` or the sound. A font package with several
`Texture2D` pages writes the first as `<Package>.png` and each other page as
`<Package>_<Page>.png`.

A texture saved with no pixel data in any mip (Unreal II `U2.u` sprite frames)
is reported as "texture saved empty": there is nothing to convert.

## Statuses

`converted` (everything written), `partial` (some items failed),
`failed` (nothing written, with problems), `unreadable` (the file couldn't be
opened), `nothing-to-convert` (code-only packages or unsupported content), and
`readable` (with `--check`).

Each package's `notes` say what was skipped and, for `partial`/`failed`
packages, each item that failed and why (also in `problems`). An unreadable
UMOD installer (`.umod`, `.ut2mod`, `.ut4mod`) gets a note to run
`unrealizer unpack <file> -o <dir>` and batch the extracted folder.
`contents.classes` counts the UnrealScript classes of a code package.

## Finding the game's own packages

Imports resolve from, in order: the `--search` folders, the package's own
folder and the game folders beside it, then the package folders of the
matching game install found on this machine (UT99 for UE1 packages, UT2004
for UE2, UT3 for UE3 version 512; Steam libraries, as `unrealizer games`
lists them). So a mod kept outside the game folder still gets the stock
textures, in `batch`, `convert`, `render` and the viewer alike; a mod inside
the install resolves exactly as before. Set `UNREALIZER_NO_GAME_SEARCH=1` to
turn the install fallback off. `missing_dependencies` takes the same folders
into account.

## Reading community packages

Every file is opened in-process first, and a failure is explained in plain
words (`unrealizer_core::diagnose`) with the parser's error kept as
`technical`. Recognised cases: empty files; truncated downloads (table offsets
past the end of the file); UMOD installers; UT99 `.uz` redirect files; ZIP,
WAV, Ogg, tracker music, XML and text files with a package extension;
unsupported versions or compression; and game-specific (licensee) layouts.
`info`, `list` and `browse` print the same explanation.

UT2004 `.uz2` redirect files (zlib chunks from `ucc compress`) are unpacked
transparently by `Package::open`, so every command reads them like the package
inside.

Each readable package is then converted in a child `batch-package` process, so
a crash or hang on an odd package only costs that package. The report also
lists `missing_dependencies`: imported packages not found in the scanned or
`--search` folders (stock `Core`/`Engine` show up there for a lone mod folder).

## Sample run

`batch test-assets` (25 packages) runs in about a second in release: 12
converted, 3 failed (two maps the map converter doesn't handle yet, and the
Unreal 2 `Glands.utx` textures), 3 unreadable (the Unreal Championship 2
packages at version 151), 7 with nothing to convert.
