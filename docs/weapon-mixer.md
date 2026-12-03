# Weapon part mixer

Build a new weapon from parts of other weapons (the body of one, the barrel
of another, a third one's stock) and pair it with any projectile, across the
Unreal games Unrealizer reads. It is the weapon counterpart of the
[character mixer](character-mixer.md).

Status: v0.3. Proven on UE1 weapons and projectiles
from the Unreal Mission Pack (`UPak.u`), UT2004 turrets (`Cannons.ukx`) and a
UT2004 static mesh, mixed across engines. UE4/UE5 weapons work as donors, and
UT2004 and UE5 installs are supported. See [Limits](#limits).

## Quick start

`rocket-car.json` (package paths are relative to the recipe file):

```json
{
  "kind": "weapon",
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
    "car": { "package": "UPak.u", "class": "CARifle" },
    "rl":  { "package": "UPak.u", "class": "RocketLauncher" },
    "gl":  { "package": "UPak.u", "asset": "GL1st" }
  },
  "projectiles": {
    "rocket":  { "package": "UPak.u", "class": "UPakRocket" },
    "grenade": { "package": "UPak.u", "class": "GLGrenade" }
  }
}
```

```
unrealizer mix rocket-car.json -o out/          # same command as characters
unrealizer weapon-info UPak.u --class RocketLauncher      # how one weapon splits
unrealizer weapon-info Cannons.ukx --asset FloorCannon --json
```

`mix` tells a weapon recipe from a character recipe by `"kind": "weapon"`
(or, in a bare recipe, by `fire_modes`, `projectiles`, or picks that carry
`parts`). The shared recipe envelope (`{"unrealizer_recipe": 1, "kind":
"weapon", "recipe": {...}}`) works too.

### Recipe reference

- `base`: the source that supplies the skeleton or vertex animation, the
  fire-mode defaults and every part no pick claims.
- `parts`: picks, later ones win. `parts` lists any of `body`, `barrel`,
  `stock`, `scope`, `grip`, `magazine`, `hands`. `scale` multiplies the
  automatic size match.
- `remove`: parts to drop from the result.
- `fire_modes`: `mode` (`primary`, `alt`, or a number), an optional
  `projectile` id, and `overrides` in canonical keys (below).
- `sources.<id>`: `package`, and `class` (a weapon script class; its
  defaults name the mesh and fire modes) and/or `asset` (a mesh). Optional:
  `view` (`first_person` default, `third_person`, `pickup`), `skins`
  (texture packages), `forward` / `up` (`"+x"`, `"-z"`, ... when detection
  guesses wrong), `split` (`stock_end`, `barrel_start`, `scope_above`,
  `low_below`, fractions of the weapon's length/height) and `bone_parts`
  (`{"Bone_Sight": "scope"}`).
- `projectiles.<id>`: `package`, and `class` and/or `asset` (an asset
  replaces the class's mesh), plus `skins`.

Projectile and fire-mode keys: `speed`, `max_speed`, `damage`,
`damage_radius`, `momentum`, `lifespan`, `draw_scale`, `collision_radius`,
plus `fire_rate` and `ammo_per_fire` where the weapon class has them.

### Output

`out/` holds `<Name>.gltf` + `.bin` + textures, `projectiles/<id>/<Mesh>.gltf`
for each projectile with a mesh, `<Name>.recipe.json` (rebuilds the mix) and
`weapon.json`:

- `parts`: which source each part came from.
- `sockets`: `Muzzle` and one `<Part>Mount` per part, with bone, position
  and forward/up axes. The same sockets are in the glTF as nodes.
- `fire_modes`: projectile id and class, instant hit, merged properties,
  the projectile's effects (sounds, decals, trail and explosion classes, as
  `Package.Name`) and its mesh file.
- `report`: what was approximated or dropped.

## How it works

Code: `crates/unrealizer-core/src/mixer/weapon/`.

1. **Load** (`load.rs`, `classdefs.rs`). A class source reads the class's
   default properties, following `super` through other packages next to it.
   UE1 takes `PlayerViewMesh` / `ThirdPersonMesh` / `PickupViewMesh` and
   `ProjectileClass` / `AltProjectileClass`. UE2 takes `Mesh`,
   `AttachmentClass` or `PickupClass`, and each `FireModeClass[i]`'s
   projectile, fire rate and ammo. UE3 reads `Default__<Class>`
   (`WeaponProjectiles`, `FireInterval`, `InstantHitDamage`). Meshes can be
   UE1 vertex meshes, UE2/UE3/UE4/UE5 skeletal meshes, or UE2/UE4/UE5 static
   meshes (cooked, from loose files or `.pak`/`.utoc`).
2. **Frame** (`parts.rs`). Forward is the axis toward a muzzle socket or
   bone (`muzzle`, `flash`, `tip`, `fire`), else +X when X is the longest
   axis (Unreal's convention), else the end that tapers. Up is +Z unless
   that is forward.
3. **Parts.** A triangle on a bone whose name says what it is (`barrel`,
   `scope`, `stock`, `mag`, `grip`, `hand`/`arm`) takes that part. The rest
   split by position along the frame: the rear quarter is the stock, the
   front 30% the barrel, low geometry is a grip (rear half) or magazine
   (front half).
4. **Place.** Each part has an anchor: a barrel's rear, a stock's front, a
   scope's bottom, a grip's top. The donor part is rotated into the base's
   frame, scaled by the length ratio of the two weapons and moved so its
   anchor lands on the base's matching anchor (or the matching face of the
   base body when the base lacks that part). When the body itself is
   swapped, the other parts mount where the donor body had them.
5. **Follow.** On a skinned base, a placed part is bound rigidly to the bone
   that carried the part it replaces. On a vertex-animated base (UE1), each
   animation frame fits a rigid motion (Horn's method) to those carrier
   vertices and moves the new part with it, so a swapped barrel recoils and
   lowers with the original.
6. **Fire modes.** Weapon class properties, then the projectile's, then
   the recipe's overrides.

## Install

```
unrealizer mix rocket-car.json -o out/ --install "<steam>/Unreal Tournament 2004" --compile
unrealizer mix rocket-car.json -o out/ --install ~/MyProject    # UE5 project
```

`games::plan_weapon_install` lists the files per game, each ready or blocked.

- UT2004 (`games::ut2004::weapon_files`) gets `<Name>/Classes/<Name>.uc`
  (mesh import, `FireModeClass`, `PickupClass`, `AttachmentClass`),
  `<Name>Fire.uc`, `<Name>AltFire.uc` for a second fire mode,
  `<Name>Pickup.uc`, `Models/<Name>.psk` and, for an animated base,
  `Models/<Name>.psa`. The attachment class and pickup mesh are stock
  UT2004 ones. `--compile` registers the package and runs `ucc make`; stock
  package names are refused. `RocketCAR.u` and `TwinCAR.u` built with 0 errors
  under Wine. Nobody has played them in a match.
- UE5 projects get the glTF folder under `Content/Unrealizer/Weapons/<Name>/`
  and `weapon.json` (sockets, parts, fire modes).
- UT99, UT3 and UT4 installs are blocked. UC2 is Xbox-only.

## Viewer

The **🔫 Weapon Builder** tab (also under Tools) is this mixer as a panel:
add weapons (selected mesh, or a typed class name), pick the base and a
source per part, add projectiles, choose each fire mode's projectile and
overrides, then **Build weapon** (the projectile shows at the muzzle) and
**Export**. It also has 6 weapon presets, part nudges, recipe load/save/copy,
a 1st / 3rd person / Pickup view choice, and Install and Compile buttons for
UT2004. See [docs/viewer](viewer/README.md#weapon-builder).

## Proof

`crates/unrealizer-core/tests/weapon_mixer_real.rs`:

- UE1 classes give the right meshes and fire modes; UE1 weapons split along +X.
- `RocketCAR`: CARifle base, RocketLauncher barrel, GL body, rocket and
  grenade fire modes; the muzzle socket sits at the rocket barrel's tip;
  the folder holds the weapon, both projectile meshes and `weapon.json`.
- UT2004 `FloorCannon`'s muzzle comes from `Bone_Flash`.
- Cross-engine: a UE1 base with a UE2 barrel and a UE2 static-mesh
  projectile, and a UE2 base whose UE1 barrel binds to `bone_cannon`.

The mixed glTF files pass the Khronos validator with no errors.

## Limits

- The UE3 class path (`Default__` and archetypes) is written but untested on
  real UT3 packages; naming the mesh with `asset` works.
- Projectile effects are listed, not converted.
- A placed part follows its carrier rigidly; its own animation (a spinning
  barrel) is dropped.
- Seams between parts are not welded or blended.
- Installs cover UT2004 and UE5 projects only. UT2004 fire classes use stock
  projectile and ammo classes.
