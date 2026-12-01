# Photo Mode and `unrealizer render`

Showcase renders of anything the viewer opens: a pose, a framed shot, a
styled backdrop, lighting, post effects and a title or logo, saved as a PNG
up to 16384 px wide. The viewer's **📷 Photo** tab and the `render` command
share one engine and one JSON recipe, so a shot set up by hand can be
re-rendered by script (or for every character in a folder).

![Photo Mode in the viewer](photo-mode.png)

## In the viewer

Open the **📷 Photo** tab on the right (also under **Tools**). The viewport
turns into a live preview at the output's aspect ratio. The viewport camera
is the photo camera: drag to orbit, wheel to zoom, RMB+WASD to fly.

- **Quick looks** (Showcase, Neon, Sunset, Noir, Comic, Vapor, Retro) set the
  background, lighting and effects in one click. Size, camera, pose, map and
  text stay as they are.
- **Output**: 1080p, 1440p, 4K, square, 4:5, story or banner presets, any
  custom size, and 1-4× supersampling for clean edges.
- **Camera**: Front, Three-quarter, Side, Back, Hero (low angle), Overhead
  and Portrait shots fit the subject to the frame; the lens slider goes from
  14 mm wide to 200 mm telephoto.
- **Pose**: use the animation bar under the viewport. Pick an animation,
  pause, scrub to the frame you want.
- **Background**: spotlight, gradient, solid colour, a picture, an HDRI
  panorama (.hdr / .exr / .jpg; it can light the subject too, taking its sun
  as the key light), or transparent. Drop a picture onto the window while
  Photo Mode is open to use it.
- **Map backdrop**: load a converted level (UT99 `.unr` today) and the
  character stands on the floor at a player start, facing its way. **Next**
  steps through the starts; Turn and Nudge fine-tune.
- **Lighting**: Editor, Studio, Dramatic, Sunset, Neon, Moonlight or Flat,
  plus a key-light angle.
- **Effects**: look (Natural, Cinematic, Noir, Vintage, Synthwave, Toon
  cel shading, Retro pixels), bloom, silhouette outline, vignette, floor
  shadow, exposure, contrast, saturation, film grain.
- **Text & logos**: titles anywhere on a 3×3 grid with a drop shadow, and
  PNG logos with opacity.

**📸 Render** writes the PNG (never overwriting: `showcase-2.png` and so on)
and a recipe `.json` beside it with the exact camera and pose.

## From the command line

```
unrealizer render <package|.gltf|.3d> -o out.png [options]
```

| Option | |
|---|---|
| `--asset <Name>` | object inside the package |
| `--recipe r.json` | start from a saved recipe; flags below override it |
| `--style <name>` | showcase, neon, sunset, noir, comic, vapor, retro |
| `--width`, `--height`, `--supersample` | output size, 1-4× AA |
| `--shot <name>`, `--orbit <deg>`, `--focal <mm>` | front, three-quarter, side, back, hero, overhead, portrait |
| `--anim <Name>`, `--time <s>` or `--frame <n>` | pose |
| `--background "#rrggbb"` or `"#top,#bottom"` | solid or gradient |
| `--bg-image <file>`, `--hdri <file>`, `--transparent` | other backgrounds |
| `--map <file.unr>`, `--spawn <n>` | stand in a level |
| `--light <preset>`, `--look <name>` | lighting and grade |
| `--bloom`, `--outline`, `--outline-color`, `--vignette` | effects |
| `--title`, `--subtitle`, `--logo <png>` | overlays |
| `--save-recipe r.json` | write the final settings to tweak |

Examples:

```
unrealizer render HumanFemaleA.ukx --asset MercFemaleB --anim Idle_Rest --frame 10 \
    --style neon --title "Mercenary" --subtitle "UT2004" -o merc.png
unrealizer render Predator.gltf --shot hero --hdri sky.hdr --width 3840 --height 2160 -o hero-4k.png
unrealizer render Predator.gltf --map UT-Logo-Map.unr --spawn 1 --style showcase -o in-map.png
for f in out/*/*.gltf; do unrealizer render "$f" --recipe card.json -o "cards/$(basename "$f" .gltf).png"; done
```

The command needs a GPU driver (Vulkan, Metal, DX12 or GL). On a headless
Linux box Mesa's lavapipe (`mesa-vulkan-drivers`) works.

![The seven quick looks on UT99's Predator](photo-styles.png)

## Recipe format

Every field is optional; missing ones take the defaults. Colours are
`"#rrggbb"`.

```json
{
  "width": 1920, "height": 1080, "supersample": 2,
  "camera": { "shot": "three-quarter", "orbit": 0, "tilt": 0, "focal_mm": 50, "zoom": 1 },
  "pose": { "animation": "Idle_Rest", "frame": 10 },
  "background": { "type": "radial", "center": "#3a4a60", "edge": "#0b0d12" },
  "map": { "path": "Maps/DM-Deck16][.unr", "spawn": 2, "turn": 0, "offset": [0, 0, 0] },
  "light": "studio", "light_angle": 0,
  "post": { "look": "cinematic", "bloom": 0.25, "outline": 0, "outline_color": "#ffffff",
            "vignette": 0.35, "ground_shadow": 0.5, "exposure": 0, "contrast": 1,
            "saturation": 1, "grain": 0 },
  "overlays": [
    { "type": "text", "text": "Mercenary", "anchor": "bottom-left", "size": 0.07, "color": "#ffffff" },
    { "type": "logo", "path": "logo.png", "anchor": "top-right", "size": 0.12, "opacity": 1 }
  ]
}
```

Background types: `solid` (color), `gradient` (top, bottom), `radial`
(center, edge), `image` (path, blur), `hdri` (path, rotation, exposure,
light_from_hdri), `transparent`. A saved recipe also carries
`camera.exact`, the precise viewer camera, which wins over `shot`.

## How it works

`photo::PhotoRenderer` draws the scene with the viewport's renderer into
tiles of at most 2048 px (any size fits in GPU limits), transparent behind
the subject, then composites on the CPU (`photo/post.rs`): background,
contact shadow, outline from a distance field of the silhouette, bloom,
grade, vignette, grain, retro pixels, then text (bundled Ubuntu Light, or a
`font` path per text overlay) and logos. Lighting presets are uniforms in
the viewport shader (`render::Lighting`); the editor look is the default.

Known limits: only skeletal poses (vertex-animated UE1 meshes render in
their reference frame); a map's own lighting and skybox are not used; meshes
face whatever way their package stores them, so use `--orbit` if a "front"
shot shows a side.
