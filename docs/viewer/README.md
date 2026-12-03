# Unrealizer viewer

`crates/unrealizer-viewer` is a 3D asset viewer with an Unreal Engine 5
editor look: Content Browser on the left, viewport in the middle, Details on
the right, Output Log at the bottom. It uses egui/eframe on wgpu (Vulkan,
Metal, DX12 or GL).

```
cargo run --release -p unrealizer-viewer                       # browse ./test-assets
cargo run --release -p unrealizer-viewer -- <folder>           # browse a game folder
cargo run --release -p unrealizer-viewer -- <package|.gltf>    # open a file
```

![UT2004 character with skeleton](character-skeleton.png)

## What it opens

| Input | Path through the code | Notes |
|---|---|---|
| UE1 package (`.u`, `.unr`) | `ue1::read_character` | Skeletal / LOD meshes |
| UE1 vertex mesh (`*_d.3d`) | `ue1::read_vertex_mesh` | Needs the `*_a.3d` sibling |
| UE2 / UC2 character (`.ukx`) | `load_ue2_closure` | Pick any SkeletalMesh export by name; skins resolve from the package and from imported `.utx` files in the same folder or `../Textures` |
| UE2 static mesh (`.usx`) | `ue2::read_static_mesh` | First StaticMesh in the package |
| UE3 package (`.upk`) | `ue3::read_character` | Skeletal meshes |
| Converted glTF (`.gltf`/`.glb`) | `gltf` crate | Textured; mapped back to Unreal space |
| UT99 map (`.unr`) | `convert::map::load_map` | World geometry, terrain and placed static meshes merged into one scene. Missing packages are looked up next to the map and in the game's usual folders |

## Content Browser tree

The left panel is a collapsible tree, like the sources panel of the UE5
Content Browser: folders → packages → the meshes inside each package.

![Content Browser tree](content-tree.png)

- The top root is the folder from the path bar (⬆ goes up a level).
- **Game installs** lists Unreal games found in the usual Steam libraries
  (Linux, Flatpak, macOS, Windows) and retail folders such as `C:\UT2004`.
- Folders and packages are read the first time you expand them, so a full
  install stays fast. Clicking a package opens its first mesh. Expanding it
  (▶) lists its SkeletalMesh / StaticMesh / LodMesh exports by name.
- Right-click a folder or install for **Browse from here**. The search box
  filters file names in expanded folders.
- Drop a file or folder on the window to open it.

Not yet: UE4/UE5 meshes and maps (the core has no reader for them yet), and
UE2/UE3 maps. A package that the core cannot read shows the reader's error in
the Output Log.

## Viewport

LMB orbit, RMB/MMB pan, wheel zoom, F or double-click to frame. Hold RMB
and use WASD (Q/E down/up) to fly, as in UnrealEd. View modes:
Lit, Unlit, Wireframe, Lit Wireframe, World Normals. Toggles: grid (Unreal
axis colours, fades with distance), skeleton overlay.

The scene is Unreal space (Z-up, cm, left-handed). The camera mirrors Y so
assets look the way they do in UnrealEd.

![Textured glTF](textured-gltf.png) ![Weapon in Lit Wireframe](weapon-wireframe.png)

## Animation

Characters with animations (UE1/UE2/UE3 skeletal meshes) get a transport bar
under the viewport: sequence picker, play/pause, stop, loop, speed and a
scrub slider. Clicking a name under **Animations** in Details plays it too.
Skinning runs on the CPU (`anim::Skin`), so the skeleton overlay follows the
pose.

![DeathB playing with the skeleton overlay](animation.png)

## Character Builder

The **🔨 Character Builder** tab on the right (also under Tools) is the part
mixer from [docs/character-mixer.md](../character-mixer.md) as a panel.

1. Select a character in the Content Browser and press **Add** to make it a
   source. Repeat for every character you want to take parts from. The radio
   button marks the base, which supplies the skeleton and animations.
2. Under **Body parts**, choose a source for each region (head, torso, hips,
   arms, hands, legs, feet).
3. **Build character** shows the mix in the viewport, ready to animate.
4. **Export glTF** writes `<name>.gltf`, `.bin`, textures and a
   `<name>.recipe.json` that `unrealizer-cli mix` can rebuild.
5. **Install into game** lists detected installs (or add a game / UE5 project
   folder by hand), shows what each file would do, and installs when the game
   is supported. Today that is UE5 projects only, as in the CLI.

![MercFemaleB with EgyptFemaleA head and arms, crouching](character-builder.png)

## Map Builder

The **🗺 Map Builder** tab (also under Tools) lays out a map: carve rooms,
add blocks, pillars, ramps and stairs, drop in meshes or cropped pieces of
maps from any game the viewer reads, and place player starts, pickups and
lights. It exports an UnrealEd `.t3d` for UT99 or UT2004 plus a glTF scene.
Details and limits: [docs/map-builder.md](../map-builder.md).

![Map Builder with the stairs selected](map-builder.png)

## Photo Mode

The **📷 Photo** tab makes showcase renders: shot presets, poses, styled or
HDRI backgrounds, a map to stand in, lighting presets, bloom/outline/looks,
titles and logos, high-res PNG. `unrealizer render` does the same from a
script. See [photo-mode.md](photo-mode.md).

## Weapon Builder

The **🔫 Weapon Builder** tab (also under Tools) is the weapon mixer from
[docs/weapon-mixer.md](../weapon-mixer.md) as a panel.

1. Select a weapon mesh and press **Add selected mesh**, or type a weapon
   class (`RocketLauncher`) and press **Add class** to take its mesh and fire
   modes from the script defaults. The radio button marks the base.
2. Under **Parts**, choose a source for each part (body, barrel, stock,
   scope, grip, magazine, hands), or `(none)` to drop it.
3. Under **Projectiles**, add a mesh or a projectile class. Each fire mode
   can use the weapon's own projectile or any added one, and override speed,
   damage, damage radius, lifespan and fire interval.
4. **Build weapon** shows the mix with the primary projectile at the muzzle.
5. **Export** writes the weapon glTF, each projectile's glTF, `weapon.json`
   (parts, sockets, fire modes) and `<name>.recipe.json`.

![CARifle with a RocketLauncher barrel and GL stock, firing UPakRocket](weapon-builder.png)

## Embedding (character mixer and other tools)

The crate is a library first. The pieces work on their own:

- `scene::{Scene, ViewMesh}`: plain mesh data in Unreal space. `Scene::add`
  takes a mesh plus a transform, so a tool can place several parts.
- `viewport::Viewport`: the 3D widget. Call `toolbar(ui, &scene)` and
  `ui(ui, frame, &scene)` from any eframe app. Set `keep_camera = true` when
  the tool moves parts and should not re-frame on every edit.
- `loaders::load(path, object)`: file → `ViewMesh` through the core readers.
- `browser::ContentTree`: the folder/package tree on its own.
- `theme::apply(ctx)`: the editor theme, plus `panel_header` and `badge`.

```rust
let mut scene = unrealizer_viewer::Scene::default();
let head = unrealizer_viewer::loaders::load(head_pkg, Some(&head_entry))?;
scene.add(head, glam::Mat4::IDENTITY);
viewport.ui(ui, frame, &scene);
```

## UnrealScript workspace

**📜 UnrealScript** in the menu bar switches to the script editor and helper:
class browser, highlighting, go-to-definition, mod templates and compiling with
the game's `ucc`. See [../unrealscript.md](../unrealscript.md).

## Help, logs & updates

Under **Help** in the viewer menu bar:

- **Report a Bug...** opens a dialog with your app version, OS/GPU summary, recent redacted log lines, and an optional binary header snapshot of the open package (`<local path>` and usernames are scrubbed automatically). It copies the markdown report or opens a pre-filled GitHub issue.
- **Check for Updates...** runs a background check against GitHub releases (`urpackage/Unrealizer`) when enabled in Help or Settings, and lets you snooze or open the release page.
- **Session logs** rotate automatically across the last 5 runs in the OS state directory (`viewer-*.log`), plus a `last-crash.txt` file if a panic occurs.

## Tests

`cargo test -p unrealizer-viewer` covers scene bounds and normals, legacy
bind poses, camera framing and handedness, grid spacing, mip chains, and
real-sample loads (UE1 vertex mesh, UE2 static mesh, glTF round trip),
and the tree's folder filtering, reveal and game-install detection.
