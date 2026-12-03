# Shareable recipes

A recipe is a small JSON file that says how to build a mixed character or
weapon from game files. It holds **no game content**, only names and paths,
so you can post one anywhere and anyone who owns the same games can rebuild
the mix on their own machine.

```
unrealizer recipe check my-mix.recipe.json          # is it ready to share?
unrealizer mix my-mix.recipe.json -o out/           # build it (characters)
unrealizer recipe gallery recipes/ -o recipes/index.html   # gallery page of a folder
```

Examples: browse the generated [example gallery](examples/index.html), starting with
[night-merc.recipe.json](examples/night-merc.recipe.json) (UT2004 character),
[rocket-car.recipe.json](examples/rocket-car.recipe.json) (UT99 weapon with projectiles),
and the 10 cross-engine showcases under `docs/recipes/examples/` (`ut99` + `ut2004` + `ut3`).
Editors that read JSON Schema can validate against [recipe-v1.schema.json](recipe-v1.schema.json).

## File format (version 1)

Name the file `<something>.recipe.json`. That suffix is how `recipe gallery`
finds it.

```json
{
  "unrealizer_recipe": 1,
  "kind": "character",
  "meta": {
    "title": "Night Merc",
    "author": "your name or handle",
    "description": "One or two sentences.",
    "games": ["ut2004"],
    "tags": ["female", "mix"],
    "license": "CC0-1.0",
    "preview": "night-merc.png"
  },
  "recipe": { "...": "the mix itself, see below" }
}
```

| Field | Required | Meaning |
|---|---|---|
| `unrealizer_recipe` | yes | Format version. This build reads 1; a newer number is refused with "update Unrealizer". |
| `kind` | yes | `character` or `weapon`. |
| `meta.title` | yes | Shown in the gallery. |
| `meta.author`, `description`, `tags` | no | Shown in the gallery. |
| `meta.games` | yes if a path uses a game | Game ids the recipe reads: `ut99`, `ut2004`, `uc2`, `ut3`, `ut4`, `ue5`. |
| `meta.license` | no | License of the recipe text itself (an SPDX id such as `CC0-1.0` or `CC-BY-4.0`). It never covers the game assets. |
| `meta.preview` | no | Image next to the recipe, shown on the gallery card. A screenshot of your own render is fine. |
| `recipe` | yes | The mix. Its shape depends on `kind`. |

### Game paths

A shared recipe cannot point at `C:\Games\UT2004\...` or `/opt/games/UT2004/...`
because nobody else has that folder. Write package paths as
`<game>:<path inside the game folder>` instead:

```
ut2004:Animations/HumanFemaleA.ukx
ut2004:Textures/PlayerSkins.utx
ut99:System/UPak.u
```

When the recipe is built, `<game>:` is replaced by that game's install
folder. Unrealizer finds Steam installs (including extra Steam libraries) on
its own; for a disc, GOG or other install, pass the folder:

```
unrealizer mix night-merc.recipe.json -o out/ --game-dir "D:/Games/UT2004"
```

Paths without a game prefix are relative to the recipe file, which is handy
for your own experiments but not for sharing. `recipe check` flags absolute
paths and game paths whose game is missing from `meta.games`.

Use the folder and file names exactly as the game ships them. On Linux and
macOS, names are case-sensitive.

### Character recipes (`kind: "character"`)

`recipe` is the character mixer's recipe, unchanged. Full reference:
[docs/character-mixer.md](../character-mixer.md).

```json
{
  "name": "NightMerc",
  "base": "merc",
  "parts": [
    { "source": "egypt", "regions": ["head"] },
    { "source": "night", "regions": ["left_arm", "right_arm", "left_hand", "right_hand"] }
  ],
  "sources": {
    "merc":  { "package": "ut2004:Animations/HumanFemaleA.ukx", "asset": "MercFemaleB",  "skins": ["ut2004:Textures/PlayerSkins.utx"] },
    "egypt": { "package": "ut2004:Animations/HumanFemaleA.ukx", "asset": "EgyptFemaleA", "skins": ["ut2004:Textures/PlayerSkins.utx"] },
    "night": { "package": "ut2004:Animations/HumanFemaleA.ukx", "asset": "NightFemaleA", "skins": ["ut2004:Textures/PlayerSkins.utx"] }
  }
}
```

- `base` supplies the skeleton, the animations and every region no pick claims.
- `parts` are applied in order; a later pick of the same region wins.
- Regions: `head`, `torso`, `hips`, `left_arm`, `right_arm`, `left_hand`,
  `right_hand`, `left_leg`, `right_leg`, `left_foot`, `right_foot`.
- `sources.<id>`: `package` (required), `asset` (mesh name; strongly
  recommended, since packages hold many meshes), `skins` (texture packages),
  `bone_overrides` (`{"OddBoneName": "left_hand"}` for unusual rigs).

A bare mixer recipe (just the object above, no envelope) still works with
`mix` and `recipe check`; it is treated as an untitled character.

### Weapon recipes (`kind: "weapon"`)

`recipe` is the weapon mixer's recipe, unchanged. Full reference:
[docs/weapon-mixer.md](../weapon-mixer.md).

```json
{
  "name": "RocketCAR",
  "base": "car",
  "parts": [
    { "source": "rl", "parts": ["barrel"] },
    { "source": "gl", "parts": ["stock"], "scale": 1.0 }
  ],
  "remove": ["scope"],
  "fire_modes": [
    { "mode": "primary", "projectile": "rocket", "overrides": { "damage": 120 } },
    { "mode": "alt", "projectile": "grenade" }
  ],
  "sources": {
    "car": { "package": "ut99:System/UPak.u", "class": "CARifle" },
    "rl":  { "package": "ut99:System/UPak.u", "class": "RocketLauncher" },
    "gl":  { "package": "ut99:System/UPak.u", "asset": "GL1st" }
  },
  "projectiles": {
    "rocket":  { "package": "ut99:System/UPak.u", "class": "UPakRocket" },
    "grenade": { "package": "ut99:System/UPak.u", "class": "GLGrenade" }
  }
}
```

- `base` supplies the skeleton or vertex animation, the fire-mode defaults
  and every part no pick claims. `parts` picks are applied in order; parts
  are `body`, `barrel`, `stock`, `scope`, `grip`, `magazine`, `hands`.
  `scale` multiplies the automatic size match. `remove` drops parts.
- `sources.<id>`: `package`, plus a weapon script `class` and/or a mesh
  `asset`. Optional: `view` (`first_person`, `third_person`, `pickup`),
  `skins`, `forward` / `up` axis overrides (`"+x"`, `"-z"`), `split`
  (`stock_end`, `barrel_start`, `scope_above`, `low_below`) and
  `bone_parts` (`{"Bone_Sight": "scope"}`).
- `fire_modes[].projectile` names an entry in `projectiles`; each projectile
  has a `package` and a `class` and/or `asset`. `overrides` keys: `speed`,
  `max_speed`, `damage`, `damage_radius`, `momentum`, `lifespan`,
  `draw_scale`, `collision_radius`, `fire_rate`, `ammo_per_fire`.

## Sharing a recipe

1. `unrealizer recipe check my-mix.recipe.json` until it prints `ok`.
2. Optionally add a preview screenshot and set `meta.preview`.
3. Post the `.recipe.json` (and preview image). **Do not post the converted
   glTF, textures or packages**: those are the game's assets. See
   [LEGAL.md](../../LEGAL.md).

## Gallery page

`unrealizer recipe gallery <folder> -o <folder>/index.html` finds every
`*.recipe.json` under the folder and writes one static HTML page: a card per
recipe with its title, author, games, tags, the picks, the command to build
it and a download link. Write the page into the recipes folder so its links
and previews resolve. The page has no scripts, so it works opened from disk
or on any static host (GitHub Pages, a forum attachment, a mod site).

## Versioning rules

- Adding an optional field does not change the version.
- Renaming or removing a field, or changing what one means, bumps
  `unrealizer_recipe`. Unrealizer keeps reading every older version.
- Unknown fields are ignored, so a recipe made by a newer Unrealizer with
  extra metadata still opens in an older one as long as the version matches.

Code: `crates/unrealizer-core/src/recipe_file.rs` (format, checks, path
resolution) and `crates/unrealizer-cli/src/commands/recipe.rs` (CLI, gallery).
