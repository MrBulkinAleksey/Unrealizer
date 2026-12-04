<p align="center">
  <img src="docs/assets/unrealizer-banner.svg" alt="Unrealizer by urPackage — Classic Unreal Engine Converter, 3D Viewer, and Character &amp; Weapon Mixer" width="100%">
</p>

<p align="center">
  <a href="https://github.com/urpackage-org/Unrealizer/releases"><img src="https://img.shields.io/badge/release-v0.3.3-FFB61C?style=for-the-badge&amp;labelColor=090808" alt="Release v0.3.3"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-FFB61C?style=for-the-badge&amp;labelColor=090808" alt="GPL-3.0 License"></a>
  <a href="docs/games.md"><img src="https://img.shields.io/badge/engines-UE1%20%C2%B7%20UE2%20%C2%B7%20UE3%20%C2%B7%20UE4%20%C2%B7%20UE5%20%2B%20Consoles-22120C?style=for-the-badge&amp;labelColor=090808&amp;color=FFB61C" alt="Engines UE1 UE2 UE3 UE4 UE5 + Consoles"></a>
  <a href="https://github.com/urpackage-org/Unrealizer/releases"><img src="https://img.shields.io/badge/platforms-Windows%20%C2%B7%20Linux-22120C?style=for-the-badge&amp;labelColor=090808&amp;color=969CA6" alt="Windows and Linux"></a>
</p>

<p align="center">
  <a href="https://www.nexusmods.com/profile/urPackage"><img src="https://img.shields.io/badge/Nexus%20Mods-urPackage-FFB61C?style=flat-square&amp;labelColor=19100B" alt="Nexus Mods"></a>
  <a href="https://www.moddb.com/members/urpackage"><img src="https://img.shields.io/badge/ModDB-urPackage-FFB61C?style=flat-square&amp;labelColor=19100B" alt="ModDB"></a>
  <a href="https://gamebanana.com/members/808304"><img src="https://img.shields.io/badge/GameBanana-urPackage-FFB61C?style=flat-square&amp;labelColor=19100B" alt="GameBanana"></a>
  <a href="https://www.youtube.com/@urPackage"><img src="https://img.shields.io/badge/YouTube-%40urPackage-FFB61C?style=flat-square&amp;labelColor=19100B" alt="YouTube"></a>
  <a href="https://steamcommunity.com/id/urpackage"><img src="https://img.shields.io/badge/Steam-urPackage-FFB61C?style=flat-square&amp;labelColor=19100B" alt="Steam"></a>
  <a href="https://urpackage.github.io/"><img src="https://img.shields.io/badge/Mod%20Hub-urpackage.github.io-FFDE80?style=flat-square&amp;labelColor=19100B" alt="Mod Hub"></a>
</p>

## Built for the Unreal community

I made Unrealizer for the Unreal community so players, modders, and modelers can inspect, convert, and kitbash classic Unreal assets in one open-source tool. Point it at game folders you already own ([LEGAL.md](LEGAL.md)), and it exports characters, weapons, maps, textures, and sounds to glTF, FBX, PNG, WAV, 3D-printable STL/3MF, or UT2004 `.usx` packages.

My favorite part is the **Character and Weapon Mixer**. You can take a head from one character, arms from another, or combine weapon barrels, stocks, and projectiles across Unreal games right inside the 3D viewer. Mixes save to tiny `.recipe.json` files that hold only package paths and part picks (`unrealizer recipe check`), so anyone can share cool builds without posting copyrighted game files. I cannot wait to see what the community creates and shares with each other.

New here? Start with the [quick start](docs/quick-start.md), check the [wiki](docs/wiki/README.md), or jump into the [3D viewer guide](docs/viewer/README.md).

**Watch & Download:** [YouTube Walkthrough (3:28)](https://youtu.be/vZRP-dSqHpI) · [GitHub Releases](https://github.com/urpackage-org/Unrealizer/releases/tag/v0.3.3) · [Nexus Mods](https://www.nexusmods.com/unrealtournament2004/mods/2516) · [ModDB](https://www.moddb.com/games/unreal-tournament-2004/downloads/unrealizer-v010) · [GameBanana](https://gamebanana.com/tools/25223) · [urPackage Mod Hub](https://urpackage.github.io/)

---

## Interface & 3D viewer

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/viewer/content-tree.png"><img src="docs/viewer/content-tree.png" alt="Unrealizer 3D Viewer and Content Browser showing MercFemaleA with skeleton overlay" width="100%"></a>
      <br><strong>3D Asset Browser &amp; Skeleton Inspector</strong><br>
      <sub>Scan installs and inspect meshes, animations, bones, and materials side by side.</sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/viewer/character-builder.png"><img src="docs/viewer/character-builder.png" alt="Unrealizer Character Builder swapping head and arm parts between UT2004 characters" width="100%"></a>
      <br><strong>Character Part Mixer</strong><br>
      <sub>Mix heads, torsos, arms, hands, legs, and feet across packages, then export glTF or recipes (<a href="docs/character-mixer.md">guide</a>).</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/viewer/weapon-builder.png"><img src="docs/viewer/weapon-builder.png" alt="Unrealizer Weapon Builder combining UE1 weapon parts and custom projectiles" width="100%"></a>
      <br><strong>Weapon &amp; Projectile Mixer</strong><br>
      <sub>Swap bodies, barrels, stocks, and grips, attach custom projectiles, and tune fire modes (<a href="docs/weapon-mixer.md">guide</a>).</sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/viewer/map-builder.png"><img src="docs/viewer/map-builder.png" alt="Unrealizer Map Builder carving BSP rooms and placing lights and pickups" width="100%"></a>
      <br><strong>Map Builder</strong><br>
      <sub>Carve rooms, drop in meshes from any classic game, place lights and starts, and export `.t3d` + glTF (<a href="docs/map-builder.md">guide</a>).</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/viewer/photo-mode.png"><img src="docs/viewer/photo-mode.png" alt="Unrealizer Photo Mode rendering a showcase shot with neon rim lighting" width="100%"></a>
      <br><strong>Showcase Photo Mode</strong><br>
      <sub>Stage turntable shots, neon rim lighting, and crisp showcase PNGs from the viewer or CLI (<a href="docs/viewer/photo-mode.md">guide</a>).</sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/viewer/unrealscript.png"><img src="docs/viewer/unrealscript.png" alt="Unrealizer UnrealScript workspace showing class tree and syntax-highlighted editor" width="100%"></a>
      <br><strong>UnrealScript Workspace</strong><br>
      <sub>Browse extracted classes, trace inheritance, and compile mutators through `ucc make` (<a href="docs/unrealscript.md">guide</a>).</sub>
    </td>
  </tr>
</table>

---

## Cross-engine showcase mixes

These 10 mixes combine parts across UT99, UT2004, and UT3 using shareable `.recipe.json` files. Open the [example recipe gallery](docs/recipes/examples/index.html) or post your own mixes on [GitHub Discussions](https://github.com/urpackage-org/Unrealizer/discussions).

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/showcases/characters/corrupt-merc.png"><img src="docs/showcases/characters/corrupt-merc.png" alt="Corrupt Merc mixing UT2004 MercMaleA and UT3 Welding Robot" width="100%"></a>
      <br><strong>Corrupt Merc (UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/corrupt-merc.recipe.json">corrupt-merc.recipe.json</a></sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/showcases/characters/krall-jugg.png"><img src="docs/showcases/characters/krall-jugg.png" alt="Krall Juggernaut mixing UT2004 JuggMaleA and UT3 Krall Male" width="100%"></a>
      <br><strong>Krall Juggernaut (UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/krall-jugg.recipe.json">krall-jugg.recipe.json</a></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/showcases/characters/ironguard-merc.png"><img src="docs/showcases/characters/ironguard-merc.png" alt="IronGuard Merc mixing UT2004 MercMaleC and UT3 IronGuard Male" width="100%"></a>
      <br><strong>IronGuard Merc (UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/ironguard-merc.recipe.json">ironguard-merc.recipe.json</a></sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/showcases/characters/skaarj-corrupt.png"><img src="docs/showcases/characters/skaarj-corrupt.png" alt="Skaarj Corrupt Hybrid mixing UT2004 AlienMaleA, BotA, and UT3 Corrupt Male" width="100%"></a>
      <br><strong>Skaarj Corrupt Hybrid (UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/skaarj-corrupt.recipe.json">skaarj-corrupt.recipe.json</a></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/showcases/characters/iron-valkyrie.png"><img src="docs/showcases/characters/iron-valkyrie.png" alt="IronGuard Valkyrie mixing UT2004 EgyptFemaleA, NightFemaleA, and UT3 IronGuard Female" width="100%"></a>
      <br><strong>IronGuard Valkyrie (UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/iron-valkyrie.recipe.json">iron-valkyrie.recipe.json</a></sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/showcases/weapons/tri-era-shock.png"><img src="docs/showcases/weapons/tri-era-shock.png" alt="Tri-Era Shock Hybrid combining UT3 Shock Rifle, UT2004 Link Gun barrel, and UT99 Eightball stock" width="100%"></a>
      <br><strong>Tri-Era Shock Hybrid (UT99 + UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/tri-era-shock.recipe.json">tri-era-shock.recipe.json</a></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/showcases/weapons/flak-leviathan.png"><img src="docs/showcases/weapons/flak-leviathan.png" alt="Flak Leviathan combining UT3 Flak Cannon, UT2004 Flak barrel, and UT99 Eightball stock" width="100%"></a>
      <br><strong>Flak Leviathan (UT99 + UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/flak-leviathan.recipe.json">flak-leviathan.recipe.json</a></sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/showcases/weapons/plasma-link-hybrid.png"><img src="docs/showcases/weapons/plasma-link-hybrid.png" alt="Plasma Link Hybrid combining UT3 Link Gun, UT2004 New Link Gun barrel, and UT99 Pulse Gun stock" width="100%"></a>
      <br><strong>Plasma Link Hybrid (UT99 + UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/plasma-link-hybrid.recipe.json">plasma-link-hybrid.recipe.json</a></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="docs/showcases/weapons/stinger-assault.png"><img src="docs/showcases/weapons/stinger-assault.png" alt="Stinger Assault Cannon combining UT3 Stinger, UT2004 Assault Rifle barrel, and UT99 Eightball stock" width="100%"></a>
      <br><strong>Stinger Assault Cannon (UT99 + UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/stinger-assault.recipe.json">stinger-assault.recipe.json</a></sub>
    </td>
    <td width="50%" valign="top">
      <a href="docs/showcases/weapons/eightball-minigun.png"><img src="docs/showcases/weapons/eightball-minigun.png" alt="Eightball Minigun combining UT3 Rocket Launcher, UT2004 Minigun barrel, and UT99 Eightball stock" width="100%"></a>
      <br><strong>Eightball Minigun (UT99 + UT2004 + UT3)</strong><br>
      <sub><a href="docs/recipes/examples/eightball-minigun.recipe.json">eightball-minigun.recipe.json</a></sub>
    </td>
  </tr>
</table>

---

## Supported games & consoles

Run `unrealizer support` (or read [docs/games.md](docs/games.md)) for the full per-game breakdown.

| Era | Titles & Console Editions | Highlights |
|---|---|---|
| **UE1** | Unreal Gold, UT99 PC, UT99 PS2 (`.umd`, `.lin`, AICA audio), UT99 Dreamcast (`.u`, `.unr`, `.utx`, `.pvr`, `.adx`, `.dat`) | Vertex & LOD meshes, BSP maps, textures, sounds/music, `.umod`/`.umd` unpacking |
| **UE2** | Unreal Championship 1, UT2003, UT2004, Unreal II (`.un2`, Golem `.gem`), Unreal Championship 2 (Xbox) | Rigged characters & animations, static meshes (glTF / FBX), maps (terrain, movers, lights), mixer, `.usx` export |
| **UE3** | Unreal Tournament 3 PC, UT3 PS3 (big-endian `.xxx`, zlib, RSX textures, `.msf` audio), UT3 Xbox 360 (big-endian `.xxx`, LZX, tiled textures, `.xma` audio) | Skeletal meshes, animations, static meshes + collision hulls, BSP/terrain maps, audio, `--to ut2004` |
| **UE4 / UE5** | Status: **UE4 supported**, UE5 cooked content readable | `.pak` v1–v11 & IoStore (`.utoc`/`.ucas`) browsing, AES & `.usmap` support, UT4 auto-detection, static & skeletal meshes, animations (including inline ACL), PBR materials & batch textures, `.umap` scenes + lights (including World Partition cells), Blender & 3D-print ready ([docs/ue4-ue5.md](docs/ue4-ue5.md)) |

## Extra tools included

- **Customizable 3D viewer & quick asset inspector:** Switch between 5 UI themes (`Slate`, `Light`, `Warm Paper`, `High Contrast`, `Unreal Dark`), 7 viewport backdrops + custom color picker, studio lighting presets, brightness slider, and Clay shading mode, plus double-click image, audio, UnrealScript, and text viewers right inside the browser.

- **Mixer in the viewer:** 12 built-in presets, per-part nudges, recipe load/save/copy, and UE4/UE5 weapons as donors.
- **UT2004 installs:** mixed characters and weapons install with meshes and `.psa` animations. The viewer or `mix --install ... --compile` builds them with `ucc make`.

- **Blender add-on:** Imports packages directly into Blender with skeletons, animations, and textures ([blender/](blender/README.md)).
- **3D printing:** `unrealizer print` builds watertight STL, 3MF, and OBJ meshes ready for slicers ([docs/3d-printing.md](docs/3d-printing.md)).
- **Batch export:** `unrealizer batch` converts an entire install or mod folder and generates `batch-report.json` ([docs/batch.md](docs/batch.md)).
- **Large test sweeps:** `scripts/sweep.py` runs batch conversion, renders, and script extraction over whole installs or mod collections and writes a pass/fail report with contact sheets ([docs/sweep.md](docs/sweep.md)).
- **Shareable recipes gallery:** `unrealizer recipe check` and `unrealizer recipe gallery` validate mixes and build a static gallery page ([docs/recipes/](docs/recipes/README.md), [built-in examples](docs/recipes/examples/index.html)).
- **Bug reporter, logs & update checker:** `Help -> Report a Bug...` copies a pre-filled GitHub issue report with local paths redacted and an optional asset header snapshot, alongside rolling 5-session logs and a background release update check.

---

## Install

Prebuilt downloads are on the [Releases](https://github.com/urpackage-org/Unrealizer/releases) page:

- **Windows:** Run `unrealizer-<version>-windows-x86_64-setup.exe`. It installs per user without an admin prompt, adds `unrealizer` to PATH, and creates a Start menu shortcut for the viewer. A standalone `.zip` is available alongside it.
- **Linux:** Unpack `unrealizer-<version>-linux-x86_64.tar.gz` and run `./install.sh` (installs to `~/.local/bin`; `./install.sh --uninstall` removes it).

Every download includes `LICENSE`, `LEGAL.md`, and `BRING-YOUR-OWN-GAME-FILES.txt`. Building and cutting releases: [docs/releasing.md](docs/releasing.md).

## First steps

```
unrealizer scan <any game file or folder>   # detect the game, list contents, and print the convert command
unrealizer convert <file> --asset <Name>    # convert character, weapon, static mesh, or map to glTF
unrealizer support                          # list supported games; `support ut2004` shows per-game notes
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

### Import a UE3 map with collision in Unreal Engine

`unrealizer convert <map.ut3> --to gltf -o <directory>` writes `map.json` and
`import_ue_map.py` beside the glTF. In UE 5.9, enable Python Editor Script Plugin,
Interchange, and Geometry Script, open the destination level, and run the
exported Python script. It imports the glTF as a scene, restores authored
convex and box shapes, and applies triangle collision to BSP and terrain.
It disables blocking collision on source placements marked non-blocking and
on the UT3 light-beam and fog-sheet meshes. Save the imported assets and level
from the editor. Meshes that have neither a supported simple shape nor matching
source collision triangles are listed as `unavailable` in `map.json`.

The importer creates player starts and restores authored blocking brush faces
as hidden collision geometry. The `map_actors` entries also carry source
transforms, class names and links for pickups, teleporters and lift endpoints
so a game project can map them to its own gameplay classes. Translucent and
additive meshes use their fallback geometry when Nanite is enabled.

In the Unreal Tournament project the importer places supported pickups using
the target game's native weapon factories and Blueprint classes. Local
teleporter URLs are matched to destination tags before navigation is built.
Exit-only teleporters become destination markers. The import summary counts
resolved and unresolved placements. Pass `gameplay_classes` to
`import_map` to map UE3 actor or weapon class names to different UE class
paths in the destination project.

After collision and gameplay actors are in place, the importer builds navigation in the
open level. It uses existing navigation volumes or sizes a new one from the
map's gameplay anchors. The report counts projected anchors. For stacked
levels, `navigation_layers_per_tile` adjusts the dynamic Recast tile pool.
Pass `build_navigation=False` to skip the build.

If the destination game uses a different player scale, call
`import_map(gltf_path, destination, world_scale=factor)` in a fresh level.
The default factor is `1.0`. Use the ratio of the target to source eye height
above the floor to match the first-person view. The factor applies to map
geometry, collision and authored placements before navigation is built.

When a UE3 light has a source `Base` reference, the exporter records the
link on its glTF node. The editor importer attaches the light to the
imported base actor, sets it to Movable and applies the source attenuation
radius at the destination scale.
Explicit UE3 shadow flags are restored on imported lights. When a point or
spot light stores an authored falloff exponent, its UE import uses that
exponent and unitless source brightness. These settings are kept alongside
the portable glTF light properties.

UE3 projector properties and resolved decal textures are listed in `map.json`.
The UE importer creates editable deferred decal materials from the source
color, alpha and mask cutoff. For maps with decals, the baked lighting preview
composites DBuffer color before applying the lightmaps. Complex animated
material graphs and per-decal receiver lists are approximated by a static
texture projection.

For supported UE3 emission graphs the editor importer restores HDR color,
animated texture coordinates, Fresnel, and the coverage of emissive decals.
On lit meshes, source emission is added to the imported surface and baked
lighting. Recognized Matinee scalar tracks keep their keys and play/reverse
delays in a repeatable preview cycle. The generated material exposes the
source scalar and a separate animation weight.

For a material that is too bright under the destination renderer, add an
`emissive_scales` object to the exported `map.json`. Its keys are the
emissive material names in the glTF, and its values are nonnegative linear
multipliers. For example, `"emissive_scales": {"MyLiquidMaterial": 0.35}`
scales the emission while keeping the source animation, opacity, and inputs.
Materials without an entry use a scale of 1.

Enable **Sequencer Scripting** to import supported PC UT3 Matinee motion,
scale, scalar and vector material tracks, and emitter activation keys as
editable Level Sequences. The importer resolves the placed actor, material
slot, and moving base. Matinee event keys appear as named Sequencer marks.

To play supported Kismet connections during a standalone match, copy
`ue/UnrealizerKismet` into the destination project's `Plugins/` directory and
build the editor with the plugin enabled before importing. The importer
wires supported graphs reached from Level Startup, Level Loaded and Level
Reset. Supported actions include Matinee, Delay, Gate, Switch with local
indices, Random Switch, Set Float, and flare activation and visibility.
Delay and Set Float can read direct float and random-float variables.
The runtime uses the authored event times, pin delays and playback rates.
Other connections can still be inspected by opening their imported clips.
Without the runtime plugin, use `preview_delayed_matinee=True` to preview
recognized delayed Play/Reverse pairs on a shared loop.

The UE 5.9 plugin also builds an editor module for importing supported Cascade
effects in any destination project. World-space ribbons keep distinct offsets
on each strand of a particle-driven trail, including `TrailSourceOffsetN`
instance overrides. `ParticleModuleColorByParameter` restores the spawn color
and alpha from the source default or the placed emitter's named color parameter.

PC UT3 `AmbientSoundSimple` and `AmbientSoundNonLoop` emitters export their
shared WAV files under `audio/`. The importer places editable ambient actors
with the source volume, pitch, falloff and spatialization. Source radii are
scaled along with the map. If a radius is randomized, the importer uses the
midpoint of its range. Continuous loops use native Ambient Sound actors.
With the UnrealizerKismet plugin enabled, intermittent emitters keep their
pause ranges, weighted clips, and per-clip volume and pitch. The ambient
import summary reports unresolved sources.

With the UnrealizerKismet plugin and the destination project's imported lift
class enabled, two-stop lifts restore their authored start, travel and arrival
sounds for each direction. The audio follows the lift and its travel loop stops
when the platform comes to rest. The exporter supports single-wave cues with
attenuation, volume and pitch modulation, and indefinite looping.

UT3 reverb brushes become native Audio Volumes with the source shape, priority,
wet level and transition time. The importer resolves named presets to their
corresponding Unreal Engine reverb assets and restores an authored default
reverb on the world. The summary counts volumes with missing brushes or
presets. Kismet-controlled ambient switches remain separate work.

Supported UT3 acid surfaces export their source normal maps and waterfall
mask under `liquids/`. The Unreal importer applies two scrolling normal
layers, animated color and refraction to the original surface placements.
It also imports axis-aligned `UTSlimeVolume` brushes when it can read the
class defaults from `UTGame.u`. Goo mist uses the supported `P_UN_Liquid_GooFalls`
profile with the UnrealizerKismet plugin enabled.
These liquid graphs are UE5 approximations of the original materials.

For supported two-stop vertical lifts in PC UT3 maps, `map.json` records the
displacement and duration from the Kismet movement track, plus the source
links to moving props and exits. In Unreal Tournament projects that expose
`UTImportedLift` and `UTLiftExit` to Editor Python, the importer configures the
moving platforms and their exits automatically. The project's lift class
handles activation during play. Unsupported tracks remain static placements.

For supported UT3 PC maps the same export also includes `lightmaps/` and
`apply_ue_lightmaps.py`. Keep them beside `map.json`. The importer previews
baked diffuse light on the placed static meshes, sharing the original mesh
assets. It uses directional texture and vertex lightmaps wherever present.
Use `MeshDirectionalAmount` on a mesh material instance or pass
`directional_mesh_lighting=False` to the importer to compare the simple
lightmaps. For a headless import with `-nullrhi`, reopen with rendering enabled
to compile and preview the materials.
When available, keep the exported `*-bsp-light.gltf` and `*-bsp-light.bin`
alongside the main glTF. It keeps BSP material UVs in channel 0, atlas UVs
in channel 1, and diffuse RGB scales in channels 2 and 3. The importer uses
this mesh for rendering and keeps the original BSP mesh for collision.
When three directional atlases are available, the preview evaluates their
diffuse contribution against the resolved tangent-space normal map. It uses
the geometric normal for materials without a resolved normal map. In these
exports, the directional RGB scales also occupy channels 3 through 7.
Set the BSP material's `BspDirectionalAmount` scalar to zero to compare with
the simple lightmap. This is a baked diffuse preview of the material.
Pass `baked_lighting=False` to `import_map` to disable the preview.

To run optional tests that read real game packages, set `UNREALIZER_TEST_ASSETS` to your local sample directory before `cargo test --workspace`.

---

## urPackage links

More Unreal Engine character packs, trailers, and WIPs from **urPackage**:

- **ModDB:** [moddb.com/members/urpackage](https://www.moddb.com/members/urpackage)
- **Nexus Mods:** [nexusmods.com/profile/urPackage](https://www.nexusmods.com/profile/urPackage)
- **GameBanana:** [gamebanana.com/members/808304](https://gamebanana.com/members/808304)
- **YouTube:** [@urPackage](https://www.youtube.com/@urPackage)
- **Steam:** [steamcommunity.com/id/urpackage](https://steamcommunity.com/id/urpackage)
- **GitHub & Mod Hub:** [github.com/urpackage](https://github.com/urpackage) · [urpackage.github.io](https://urpackage.github.io/)

## License

Unrealizer is free software under the [GNU General Public License v3.0 or later](LICENSE).
It ships no game assets: supply files from games you own.
