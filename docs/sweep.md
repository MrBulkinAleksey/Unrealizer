# Sweep: batch-test many packages

`scripts/sweep.py` runs Unrealizer over whole game installs, mod folders and mod
archives, then reports what broke. It is test tooling: it only calls the
`unrealizer` CLI. It grew out of a run over the top 50 UT2004 mods (2,453
packages, 15,030 renders).

```
python3 scripts/sweep.py run <source>... --out sweep-out [--cli unrealizer] [--game-root <install>] [--jobs 8] [--resume]
python3 scripts/sweep.py report sweep-out     # REPORT.md, summary.json, report-sheets/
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
| `.zip` / `.rar` / `.7z` / `.umod` / `.ut2mod` / `.ut4mod` | extracted to `<out>/extracted/<id>` (Windows `\` paths fixed, nested archives and UMODs unpacked with `unrealizer unpack`), then handled as a mod |
| UMODs inside a mod folder | unpacked to `<out>/extracted/<id>/<name>.x` and batched as an extra root. The source is never written to |
| `.pak` / `.utoc` / Paks folder (UE4/UE5) | `batch` on the archives; renders use `--game <source>` and the in-archive paths. `--ue`, `--usmap`, `--aes-key` are passed through |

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

## What each source runs

1. `unrealizer batch` → `<out>/converted/<id>/batch-report.json`.
2. `unrealizer script extract` on every `.u` and on every package with classes.
   Success with 0 classes is recorded as `no-source`, which does not count as a failure.
3. `unrealizer render` on every skeletal, vertex and static mesh and every map in
   the report (`<out>/shots/<id>/`). Games with a stock stand-in character also
   get an in-map shot at player start 0: UT99 `BotPack.Soldier`, UT2004
   `HumanMaleA.MercMaleD`.
4. Checks: blank render (nothing drawn), mostly-white render (untextured),
   magenta (missing texture), solid-colour texture PNGs, unreadable or empty WAVs
   (RIFF chunks are parsed, so ADPCM files are fine), and unresolved map textures
   from `map.json`.

Each finished unit (batch, one script, one render) goes on a line in
`<out>/work/<id>/units.jsonl`. `--resume` skips finished sources and finished
units. Without `--resume`, the source's old output is cleared first. Every
render and script has its own `--timeout` (default 300 s), and batch gets
`--batch-timeout`. A failing or hanging unit is recorded, and the run moves on.
An error in one source is recorded in its results and does not stop the other
sources.

Per-source results go to `<out>/results/<id>.json`, in the same format as the
2026-12-03 mod sweep.

## Report

`report` writes `REPORT.md` and `summary.json`:

- One row per source: **PASS**, **PASS (warnings)**, **FAIL**, or NOT RUN / NOT FINISHED.
- FAIL means one of these: a package failed or is unreadable (UMOD containers
  don't count), a render errored, timed out or came out blank, a script failed,
  a texture couldn't be read, or a sound is bad.
- Warnings: partial packages, white or magenta renders, solid-colour textures,
  unresolved map textures, overlay name clashes, no stock install found.
- **Failures by category** groups identical errors across all sources. Paths,
  quoted names and numbers are masked, and a Rust panic is reduced to its message
  (`panic: buffer slice can not be empty`).
- `report-sheets/<id>-flagged.png`: contact sheets of the blank, white and
  magenta renders.

`report --strict` exits 1 if any source FAILs.

## Tests

`python3 -m unittest discover scripts/tests` runs the sweep end to end against a
stub `unrealizer` script, with no game files and no GPU.
