# Sweep: batch-test many packages

`scripts/sweep.py` runs Unrealizer over whole game installs, mod folders and mod
archives, then reports what broke. It is test tooling: it only calls the
`unrealizer` CLI. It grew out of a run over the top 50 UT2004 mods (2,453
packages, 15,030 renders). It also keeps an asset ledger: one row for every
export of every package, so a run can say what happened to each asset.

```
python3 scripts/sweep.py run <source>... --out sweep-out [--cli unrealizer] [--game-root <install>] [--jobs 8] [--resume]
python3 scripts/sweep.py all --out sweep-out [--sources sources.json] [--only ut99,ut3] [--list]   # every supported game
python3 scripts/sweep.py report sweep-out     # REPORT.md, MATRIX.md, assets.jsonl, summary.json, report-sheets/
python3 scripts/sweep.py sheets sweep-out     # sheets/<kind>-NN.png: every render, for review by eye
python3 scripts/sweep.py fetch-unrealarchive --game "Unreal Tournament 2004" --types gametypes,mutators --limit 10 --out dl
```

Needs Python 3.10+. Pillow turns on the image checks and sheets, and numpy
makes them faster. Without Pillow the renders still run, but nothing checks them.
`fetch-unrealarchive` needs PyYAML and git.

## Sources

| Source | What happens |
|---|---|
| Game install (folder with the game's marker files) | `batch` on the folder; renders read the install directly |
| Package or folder inside an install | `batch` on it with the install's folders as `--search` |
| Mod folder | `batch` with the mod's and the game's folders as `--search`; renders read a symlink overlay (below) |
| `.zip` / `.rar` / `.7z` / `.umod` / `.ut2mod` / `.ut4mod` / `.umd` | extracted to `<out>/extracted/<id>` (Windows `\` paths fixed, nested archives and UMODs unpacked with `unrealizer unpack`), then handled as a mod |
| Dreamcast GD-ROM `.cue` (redump layout, one `.bin` per track), alone or inside an archive | the files of the high-density area are copied out, then handled like a folder |
| UMODs inside a mod folder | unpacked to `<out>/extracted/<id>/<name>.x` and batched as an extra root. The source is never written to |
| `.pak` / `.utoc` / Paks folder (UE4/UE5) | `batch` on the archives; renders use `--game <source>` and the in-archive paths. `--ue`, `--usmap`, `--aes-key` are passed through. Point it at the client's `Content/Paks` folder, not the install root: a dedicated-server pak under the root hides the client's textures and sounds |

The game profile (`ut99`, `unreal`, `ut2004`, `uc2`, `unreal2`, `ut3`, `ue4`)
comes from the install's marker files or from the mod's file types and
`unrealizer scan`. Set it with `--profile`. If you don't pass `--game-root`, the
stock install comes from `unrealizer games`, then the default Steam folder.

### Overlay: mod installed into the game

UE1 and UE2 renders find a package's dependencies by looking in the game
folders around it. So each mod gets `<out>/overlay/<id>/`, a fake install made of
symlinks. Stock folders go in first, and the mod's files then replace any stock
file with the same name (case-insensitive). When two mod files share a name, the
second one is rendered from its original path and shows up as a clash in the
report. Files are sorted into folders by extension:

| Game | Folders |
|---|---|
| UT99 / Unreal | System (`.u .int .ini`), Textures, Maps (`.unr`), Sounds, Music |
| UT2004 / UC2 | as above plus StaticMeshes (`.usx`), Animations (`.ukx`), Maps (`.ut2`), KarmaData |
| Unreal II | UT2004 folders plus Maps (`.un2`) |
| UT3 | no overlay. The CookedPC tree stays as it is, and the stock CookedPC folders become `--search` dirs |

The overlay is deleted when its source finishes (`--keep-overlay` keeps it).

### Console discs and other whole games

`--standalone` says the source is a whole game with no PC install behind it (a
console disc tree, say). No stock install is searched, no overlay is built, and
the CLI runs with `UNREALIZER_NO_GAME_SEARCH=1`. `--game <name>` sets the name
the source gets in the asset matrix (default: the profile).

### `all`: every supported game

`all` asks `unrealizer support` for the list of games, then runs each one that
has files. The PC games come from `unrealizer games` and the Steam folder. The
rest come from a `--sources` JSON file:

```json
{
  "ut99dc": {"path": "/discs/Unreal Tournament (USA).7z", "standalone": true, "profile": "ut99"},
  "ut3-ps3": {"path": "/discs/UT3_PS3", "standalone": true, "profile": "ut3"},
  "ut4": "/games/UnrealTournament",
  "ue5": {"skip": "left out of this run"}
}
```

A value is a path, an object (`path`, plus `standalone`, `profile`, `game_root`,
`ue`, `usmap`, `aes_key`), a list of those, or `{"skip": "why"}`. Games with no
files are written to the report as not tested, with the reason. `--list` shows
what would run and stops. `--only` takes a comma list of game ids.

## What each source runs

1. `unrealizer batch` → `<out>/converted/<id>/batch-report.json`.
2. `unrealizer script extract` on every `.u` and on every package with classes.
   Success with 0 classes is recorded as `no-source`, which does not count as a failure.
3. `unrealizer render` on every skeletal, vertex and static mesh and every map in
   the report (`<out>/shots/<id>/`). Games with a stock stand-in character also
   get an in-map shot at player start 0: UT99 `BotPack.Soldier`, UT2004
   `HumanMaleA.MercMaleD`.
4. `unrealizer --json list` on every package, for the asset ledger.
5. `unrealizer export-sound --all` on every package that holds music (batch
   skips music).
6. A pose render of every mesh that has a bone animation: the animation with
   the most keys, at its middle (`render --anim <name> --time <t>`). `render`
   does not play UE1 vertex animation, so vertex meshes get no pose shot.
7. Console files outside packages, one CLI call each: linear-load map streams
   (`.lin`, Dreamcast `.dat`; `scan` says which ones hold a map) go through
   `convert --to gltf` and a render of the result, Dreamcast `.pvr` textures
   through `export-texture`, and `.adx` sounds through `export-sound`.
8. UE4/UE5 archives: `batch` writes one file per package and lists no contents,
   so every package is listed (`list --game <source>`) and its one file is
   checked: a mesh from its glTF plus a render from the archive (so it comes
   out textured), a texture and a sound from the written file. `batch` does not
   convert maps from archives, so each `.umap` goes through `convert --to gltf`
   and a render of the result.
9. Checks:
   - renders: blank (nothing drawn), mostly white (untextured), magenta
     (missing texture), tiny in the frame, and a pose shot that looks the same
     as the rest pose;
   - converted meshes (from the glTF): no triangles, bounds that are not
     numbers or are huge, animations without keys, unresolved textures;
   - textures: unreadable, one solid colour, fully transparent;
   - sounds: unreadable or empty (RIFF chunks are parsed, so ADPCM files are
     fine), silent PCM, under 10 ms;
   - music: export failed, nothing written, or an empty file. Plain `.ogg`
     files next to the packages are checked for an Ogg header;
   - maps: unresolved textures from `map.json`.

The sweep does not compare a texture's size with the size in the package: the
CLI has no command that prints it.

Each finished unit (batch, one script, one render) goes on a line in
`<out>/work/<id>/units.jsonl`. `--resume` skips finished sources and finished
units. Without `--resume`, the source's old output is cleared first. Every
render and script has its own `--timeout` (default 300 s), and batch gets
`--batch-timeout`. A failing or hanging unit is recorded, and the run moves on.
An error in one source is recorded in its results and does not stop the other
sources. A folder with no packages in it (only loose console files) is not an
error.

Per-source results go to `<out>/results/<id>.json`, in the same format as the
2026-12-03 mod sweep.

## Asset ledger

`<out>/ledger/<id>.jsonl` has one JSON row per asset: `game`, `source`,
`package`, `class`, `object`, `status`, `reason`, and for meshes `triangles`,
`anims`, `render` and `weapon`. `status` is one of:

| Status | Meaning |
|---|---|
| `pass` | converted, and its render or file passed every check |
| `warn` | converted, but something looks off (untextured, solid colour, silent, ...) |
| `fail` | did not convert, did not render, or came out broken |
| `skipped` | not tested, and `reason` says why |

Classes: `skeletal_mesh`, `vertex_mesh`, `static_mesh`, `animation`, `texture`,
`material`, `sound`, `music`, `map`, `script`, `package` and `other`. Every
export gets a row, with one exception: exports of classes Unrealizer does not
convert (fonts, brushes, script properties, ...) share one `other` row per
package and class, with the count in `n`. So the `n` values of a package add up
to its export count.

What the ledger can't check on its own:

- Materials have no output of their own. They are `skipped` and show up
  through the meshes and maps that use them.
- An animation set passes when a mesh in the same package plays it. UE3
  `AnimSet` and UE4/UE5 `AnimSequence` packages hold no mesh, so they are
  `skipped`.
- A mesh that is saved empty in its package is `skipped`, not failed.
- `Default__` objects are the engine's class defaults, not assets. They are
  `skipped`.
- Weapons are meshes. A mesh counts as a weapon when its package or name
  contains `weapon`, `pickup` or `WP_`, so the weapon column is a rough guide.

## Report

`report` writes `MATRIX.md` and `assets.jsonl` from the ledgers:

- `MATRIX.md`: one row per game, one column per asset class, each cell
  pass / warn / fail / skipped. Below it: the games that were not tested and
  why, then failures and warnings grouped by cause. Asset names are masked
  in a cause, so the same error on many assets is one line.
- `assets.jsonl`: every ledger row of every source in one file.

It also writes `REPORT.md` and `summary.json`:

- One row per source: **PASS**, **PASS (warnings)**, **FAIL**, or NOT RUN / NOT FINISHED.
- FAIL means one of these: a package failed or is unreadable (UMOD containers
  don't count), a render errored, timed out or came out blank, a script failed,
  a texture couldn't be read, or a sound is bad.
- FAIL also covers a mesh with no triangles or bad bounds, an animation
  without keys, a failed pose render and bad music.
- Warnings: partial packages, white, magenta or tiny renders, pose shots that
  match the rest pose, solid-colour or transparent textures, silent or very
  short sounds, meshes saved empty, unresolved map textures, overlay name
  clashes, no stock install found.
- **Failures by category** groups identical errors across all sources. Paths,
  quoted names and numbers are masked, and a Rust panic is reduced to its message
  (`panic: buffer slice can not be empty`).
- `report-sheets/<id>-flagged.png`: contact sheets of the blank, white and
  magenta renders.

`report --strict` exits 1 if any source FAILs.

## Tests

`python3 -m unittest discover scripts/tests` runs the sweep end to end against a
stub `unrealizer` script, with no game files and no GPU.
