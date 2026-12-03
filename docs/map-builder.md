# Map builder

Build a playable map without learning UnrealEd first: carve rooms, add
solid shapes, drop in meshes and pieces of maps from any game Unrealizer
reads, place player starts, pickups and lights, then export an UnrealEd
`.t3d` for **UT99** or **UT2004** plus a glTF scene for Blender, UE5 or any
other tool.

![Starter map in the Map Builder tab](viewer/map-builder.png)

## In the viewer

Open the **🗺 Map Builder** tab on the right (or Tools > Map Builder). It
starts with a small starter map you can play with.

1. **Map**: name (the prefix picks the game type: `DM-`, `CTF-`, ...),
   title, author, and the target game. **Starter map** and **Empty** reset
   the layout. Open and Save read and write a `.map.json` project.
2. **Add**:
   - **Carve room** is a subtract brush. UT99 and UT2004 worlds start as
     solid rock, so every playable space is carved out first.
   - **Block, Pillar, Ramp, Stairs** are solid (add) brushes.
   - **Player start, Light** and any **Pickup** (health, armor, damage amp,
     every stock weapon and its ammo).
   - **Add selected asset** takes whatever is selected in the Content
     Browser: a static mesh, character or decoration from UT99, UT2004, UC2
     or UT3, or a whole map. For a map, **Add a 2048-unit piece of this
     map** crops a box out of it; move the crop box under **Selected**.
3. **Items** lists everything; click to select (it turns orange in the
   viewport), **Copy** to duplicate, ✖ to delete.
4. **Selected** edits location (snaps to 16 units by default), rotation in
   degrees, scale, and the item's own settings (brush size and CSG, texture
   name, team, light colour, pickup type, crop box).
5. **Build & export** lists anything that would make the map unplayable
   (no carved space, no player start, no lights) and writes
   `<folder>/<Map>/<Map>.t3d`, `<Map>.map.json` and `gltf/`.

The viewport shows carved rooms from outside like a doll's house: walls
facing away from the camera are hidden. Carved brushes are tan, solid ones
blue-grey, player starts green (red/blue for teams), pickups by type.

## From the command line

```
unrealizer build-map --starter DM-MyMap --game ut2004 -o out/   # starter map
unrealizer build-map my.map.json -o out/ [--game ut99]          # your project
```

Both write `<Map>.t3d`, `gltf/<Map>.gltf` and print the steps below.
`--json` gives a machine-readable summary.

## Making it playable

1. Open the game's UnrealEd (`System\UnrealEd.exe`).
2. **File > Import**, pick the `.t3d`, choose **Import Everything**.
3. **Build > Build All** (geometry, lighting, bot paths).
4. **File > Save As** `<Map>.unr` (UT99) or `<Map>.ut2` (UT2004) in the
   game's `Maps` folder.
5. Start the game; the map is listed under its prefix.

## Project file

```json
{
  "name": "DM-MyMap",
  "title": "My Map",
  "game": "ut2004",
  "items": [
    {"type": "brush", "shape": {"shape": "box", "x": 2048, "y": 2048, "z": 768},
     "csg": "subtract", "location": [0, 0, 384]},
    {"type": "brush", "shape": {"shape": "stairs", "steps": 8, "width": 256,
     "step_depth": 32, "step_height": 16}, "location": [0, -512, 64]},
    {"type": "mesh", "package": "StaticMeshes/AW-Junk.usx", "object": "Barrel01",
     "location": [300, 0, 0]},
    {"type": "mesh", "package": "Maps/DM-Deck16][.unr",
     "crop": {"min": [-1024, -1024, -512], "max": [1024, 1024, 512]},
     "location": [0, 6000, 0]},
    {"type": "player_start", "location": [0, 0, 64], "rotation": [0, 90, 0]},
    {"type": "light", "location": [0, 0, 600], "radius": 64, "brightness": 160},
    {"type": "pickup", "pickup": "flak", "location": [200, 0, 40]}
  ]
}
```

Locations are Unreal units (Z up). Rotation is `[pitch, yaw, roll]` in
degrees. Relative package paths are relative to the project file. Pickup
ids: `health_vial`, `health_pack`, `health_keg`, `armor_small`, `armor_big`,
`shield_belt`, `damage_amp`, `assault`, `bio`, `shock`, `link`, `minigun`,
`flak`, `rocket`, `sniper`, `ripper`, `redeemer`, and `<weapon>_ammo`.

## How things are written

| Item | UT99 | UT2004 |
|---|---|---|
| Brush | CSG brush, as UnrealEd's own builders make | same |
| Static mesh from a UT2004 package | semisolid brush (triangles) | `StaticMeshActor` pointing at the original asset |
| Any other mesh (UT99, UC2, UT3, ...) | semisolid brush | semisolid brush |
| Map piece | carve box around it + semisolid brush | same |
| Player start | `PlayerStart` (`TeamNumber` for teams) | same |
| Light | `Light` (brightness, radius, hue, saturation) | same |
| Pickup | `Botpack` class (`MedBox`, `ShockRifle`, ...) | `XPickups` class, weapons on an `xWeaponBase` |

## Limits

- **Proven for UT2004** (2026-12-01): the starter map imported into
  UT2004's UnrealEd, built (geometry, lighting, paths), saved as a `.ut2`,
  loaded on a dedicated server with no errors and played in the game. Its
  Map Check warnings (floating weapon bases, faces without a texture) are
  fixed: weapon bases now stand on the brush floor below them and untextured
  faces get `Engine.DefaultTexture`.
- **Proven for UT99** (2026-12-03, UT99 v436 UnrealEd 2.0 under Wine): the
  starter map imported with no warnings, rebuilt (geometry, lighting,
  paths), saved as a `.unr` and loaded on a dedicated server with no errors.
  UT99's editor has no Map Check, so there is nothing to check there.
- UT99 and UT2004 only. UT3, UT4 and UE5 get the glTF scene (geometry plus
  actor markers as named nodes), not a ready map.
- No CSG in the preview or the glTF: overlapping brushes show both
  surfaces. The game's **Build All** does the real CSG.
- Textures: brushes take a texture name you type (it must exist in the
  game, and its package should be open in UnrealEd's Texture Browser before
  import). Pieces from the same game keep their texture names; pieces from
  another game get the editor default texture, because their textures are
  not in the target game's packages.
- Meshes and map pieces become one semisolid brush each. Big pieces (over
  4,000 polygons) make Build All slow; crop them smaller.
- A map piece is carved out with a box around it, so openings (sky,
  windows) show that box's walls. Sky, zones and movers are not carried
  over.
- Bots need path nodes; Build All builds paths only where `PathNode`s
  exist, which the builder does not place yet.
- UE4/UE5 maps cannot be used as pieces yet.
- The Ripper has no UT2004 equivalent and is left out of UT2004 maps.
