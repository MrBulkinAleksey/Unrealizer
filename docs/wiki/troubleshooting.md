# Troubleshooting

Run the failing command again with `--json` before the subcommand
(`unrealizer --json info <file>`) and keep the output: it is what a bug
report needs.

## "unsupported package version" or "failed to parse"

1. `unrealizer scan <file>`. It explains in plain words why a file can't
   be read. If `info <file>` fails too, the file is not a package
   Unrealizer understands (or it is damaged). Check the first four bytes:
   Unreal packages start with `C1 83 2A 9E`.
2. Compare the version it prints with [Games](../games.md). A version outside
   the ranges listed there usually means a different game on the same
   engine (a licensee build). Those often change the layout and are not
   supported unless the games page lists them.
3. Mod packages compiled with the stock editor read like stock ones. If a
   mod package fails but stock packages of the same game work, please report
   it with the `info` output.

## "unversioned" (UE4 / UE5)

Cooked packages from shipped games often carry no layout version. Unrealizer
refuses them rather than guessing, because a wrong guess silently produces
garbage. Editor saves (`.uasset` from your own UE5 project) always work
here.

## A character has no textures, or the wrong ones

- **UT2004**: skins are in a separate package. Pass
  `--skins "<UT2004>/Textures/PlayerSkins.utx"`. The demo's
  `DemoPlayerSkins.utx` uses different names and will not resolve them.
- **UT99**: the model carries no textures; the player class names the skin.
  Unrealizer follows that and loads the skin from the `Textures` folder, so
  convert with the install's folders intact.
- **UT3**: diffuse textures come out; normal maps are not in the glTF yet.
- **Several meshes in one package**: name the one you want with `--asset`.
  Without it you get the first, which is often not the one you expect
  (`HumanFemaleA.ukx` starts with `MercFemaleB`, not `MercFemaleA`).

## A map is missing textures or meshes

Pass the game folder with `--search <game folder>` (repeatable). Maps import
textures, static meshes and classes from other packages, and those are only
found if Unrealizer knows where to look. Surfaces still grey afterwards use
procedural textures (fire, water, waves) that the game generates at runtime;
`map.json` lists them as unresolved.

## The model looks wrong in Blender or UE5

- **Mirrored or inside out**: report it with the file and asset name.
  Negative `DrawScale3D` on map meshes is intentional (mappers use it to
  mirror) and is kept as a negative node scale.
- **Blender shows fewer vertices than the report**: Blender merges split
  vertices on import. Bones and animations are unaffected.
- **Joints twisted on a mix whose base is a UE5 skeleton**: known limit of
  the glTF exporter; use a UE1-3 character as the base.

## A recipe will not build

- "no ut2004 install was found": pass the folder with `--game-dir`.
- "recipe format N is newer": update Unrealizer.
- Run `unrealizer recipe check <file>`; it lists every problem at once.

## Still stuck

Open an issue with: the command, the `--json` output, the game and where
the file came from (stock, patch, mod). Do not attach game files.
