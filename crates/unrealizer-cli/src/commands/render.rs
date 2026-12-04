//! `unrealizer render`: scripted showcase renders (the viewer's Photo Mode
//! without the window). A JSON recipe sets everything; flags override it.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context};
use clap::Args;
use unrealizer_viewer::loaders;
use unrealizer_viewer::photo::{
    self, Anchor, Background, LightPreset, Look, MapBackdrop, Overlay, PhotoRenderer,
    PhotoSettings, Rgb, Shot,
};
use unrealizer_viewer::Scene;

#[derive(Args, Debug)]
pub struct RenderArgs {
    /// Package, .3d pair, or converted .gltf to render
    pub input: PathBuf,
    /// Output PNG
    #[arg(short, long)]
    pub output: PathBuf,
    /// Object inside the package (default: the first viewable mesh)
    #[arg(long)]
    pub asset: Option<String>,
    /// Render recipe JSON (the viewer's "Save recipe"); flags below override it
    #[arg(long)]
    pub recipe: Option<PathBuf>,
    /// One-click look: showcase, neon, sunset, noir, comic, vapor, retro
    #[arg(long)]
    pub style: Option<String>,
    #[arg(long)]
    pub width: Option<u32>,
    #[arg(long)]
    pub height: Option<u32>,
    /// Render at N× and downsample (1-4)
    #[arg(long)]
    pub supersample: Option<u32>,
    /// front, three-quarter, side, back, hero, overhead, portrait
    #[arg(long)]
    pub shot: Option<String>,
    /// Extra turn around the subject, degrees
    #[arg(long)]
    pub orbit: Option<f32>,
    /// Lens focal length, mm (24 wide … 85 portrait)
    #[arg(long)]
    pub focal: Option<f32>,
    /// Animation to pose from (default: bind pose)
    #[arg(long)]
    pub anim: Option<String>,
    /// Seconds into the animation
    #[arg(long)]
    pub time: Option<f32>,
    /// Frame number into the animation (instead of --time)
    #[arg(long)]
    pub frame: Option<u32>,
    /// Background: "#rrggbb", or "#top,#bottom" for a gradient
    #[arg(long)]
    pub background: Option<String>,
    /// Background picture (scaled to cover)
    #[arg(long)]
    pub bg_image: Option<PathBuf>,
    /// Equirectangular panorama (.hdr/.exr/.png/.jpg); also lights the subject
    #[arg(long)]
    pub hdri: Option<PathBuf>,
    /// Transparent background (PNG alpha)
    #[arg(long)]
    pub transparent: bool,
    /// Stand the subject in a map (.unr …) at a player start
    #[arg(long)]
    pub map: Option<PathBuf>,
    /// Which player start in --map
    #[arg(long)]
    pub spawn: Option<usize>,
    /// editor, studio, dramatic, sunset, neon, moonlight, flat
    #[arg(long)]
    pub light: Option<String>,
    /// none, cinematic, noir, vintage, synthwave, toon, retro
    #[arg(long)]
    pub look: Option<String>,
    #[arg(long)]
    pub bloom: Option<f32>,
    /// Outline width in pixels at 1080p
    #[arg(long)]
    pub outline: Option<f32>,
    #[arg(long)]
    pub outline_color: Option<Rgb>,
    #[arg(long)]
    pub vignette: Option<f32>,
    /// Big title text (bottom left)
    #[arg(long)]
    pub title: Option<String>,
    /// Smaller line under the title
    #[arg(long)]
    pub subtitle: Option<String>,
    /// Logo image (top right)
    #[arg(long)]
    pub logo: Option<PathBuf>,
    /// Write the final recipe here, to tweak and re-run
    #[arg(long)]
    pub save_recipe: Option<PathBuf>,
}

fn parse_enum<T: serde::de::DeserializeOwned>(what: &str, value: &str) -> anyhow::Result<T> {
    serde_json::from_value(serde_json::Value::String(value.to_ascii_lowercase()))
        .map_err(|_| anyhow!("unknown {what} {value:?}"))
}

/// Recipe from file + style + flags.
fn settings(args: &RenderArgs) -> anyhow::Result<PhotoSettings> {
    let mut s = match &args.recipe {
        Some(path) => PhotoSettings::load(path)?,
        None => PhotoSettings::default(),
    };
    if let Some(style) = &args.style {
        s.apply_style(style)?;
    }
    if let Some(v) = args.width {
        s.width = v;
    }
    if let Some(v) = args.height {
        s.height = v;
    }
    if let Some(v) = args.supersample {
        s.supersample = v;
    }
    if let Some(v) = &args.shot {
        s.camera.shot = parse_enum::<Shot>("shot", v)?;
        s.camera.exact = None;
    }
    if let Some(v) = args.orbit {
        s.camera.orbit = v;
        s.camera.exact = None;
    }
    if let Some(v) = args.focal {
        s.camera.focal_mm = v;
        s.camera.exact = None;
    }
    if let Some(v) = &args.anim {
        s.pose.animation = Some(v.clone());
    }
    if let Some(v) = args.time {
        s.pose.time = v;
        s.pose.frame = None;
    }
    if let Some(v) = args.frame {
        s.pose.frame = Some(v);
    }
    if let Some(v) = &args.background {
        s.background = match v.split_once(',') {
            Some((top, bottom)) => Background::Gradient {
                top: top.parse()?,
                bottom: bottom.parse()?,
            },
            None => Background::Solid { color: v.parse()? },
        };
    }
    if let Some(path) = &args.bg_image {
        s.background = Background::Image {
            path: path.clone(),
            blur: 0.0,
        };
    }
    if let Some(path) = &args.hdri {
        s.background = Background::Hdri {
            path: path.clone(),
            rotation: 0.0,
            exposure: 0.0,
            light_from_hdri: true,
        };
    }
    if args.transparent {
        s.background = Background::Transparent;
    }
    if let Some(path) = &args.map {
        s.map = Some(MapBackdrop {
            path: path.clone(),
            ..Default::default()
        });
    }
    if let (Some(i), Some(map)) = (args.spawn, s.map.as_mut()) {
        map.spawn = i;
    }
    if let Some(v) = &args.light {
        s.light = parse_enum::<LightPreset>("light preset", v)?;
    }
    if let Some(v) = &args.look {
        s.post.look = parse_enum::<Look>("look", v)?;
    }
    if let Some(v) = args.bloom {
        s.post.bloom = v;
    }
    if let Some(v) = args.outline {
        s.post.outline = v;
    }
    if let Some(v) = args.outline_color {
        s.post.outline_color = v;
    }
    if let Some(v) = args.vignette {
        s.post.vignette = v;
    }
    // Title over subtitle in the bottom-left corner. Overlays anchor
    // independently, so a trailing blank line lifts each above the next.
    if let Some(text) = &args.title {
        let lift = if args.subtitle.is_some() { "\n " } else { "" };
        s.overlays.push(Overlay::Text {
            text: format!("{text}{lift}"),
            anchor: Anchor::BottomLeft,
            size: 0.085,
            color: Rgb::hex(0xffffff),
            shadow: true,
            font: None,
        });
    }
    if let Some(text) = &args.subtitle {
        s.overlays.push(Overlay::Text {
            text: text.clone(),
            anchor: Anchor::BottomLeft,
            size: 0.035,
            color: Rgb::hex(0xc8d2e0),
            shadow: true,
            font: None,
        });
    }
    if let Some(path) = &args.logo {
        s.overlays.push(Overlay::Logo {
            path: path.clone(),
            anchor: Anchor::TopRight,
            size: 0.12,
            opacity: 1.0,
        });
    }
    Ok(s)
}

fn load_ue45_game_mesh(
    input: &Path,
    asset: Option<&str>,
) -> anyhow::Result<unrealizer_viewer::ViewMesh> {
    let lp = super::ue45::load(input)?;
    let entry = asset.map(|name| loaders::PackageEntry {
        name: name.to_string(),
        class: String::new(),
    });
    loaders::load_ue45_loaded(
        &lp,
        entry.as_ref(),
        format!("UE4/5 · {}", input.display()),
        |rel| {
            super::ue45::load_relative(rel, None)
                .map_err(|e| unrealizer_core::ParseError::Unsupported(format!("{e:#}")))
        },
    )
}

fn load_subject(input: &Path, asset: Option<&str>) -> anyhow::Result<unrealizer_viewer::ViewMesh> {
    if input
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gem"))
    {
        let entry = asset.map(|name| loaders::PackageEntry {
            name: name.to_string(),
            class: "GemBlueprint".into(),
        });
        return loaders::load(input, entry.as_ref());
    }
    if super::ue45::using_game() {
        return load_ue45_game_mesh(input, asset);
    }
    let entry = match asset {
        Some(name) => {
            let listing = loaders::list_package(input)?;
            let found = listing
                .viewable
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(name))
                .cloned()
                .ok_or_else(|| {
                    let names: Vec<&str> =
                        listing.viewable.iter().map(|e| e.name.as_str()).collect();
                    anyhow!(
                        "no viewable {name:?} in {}; try: {}",
                        input.display(),
                        names.join(", ")
                    )
                })?;
            Some(found)
        }
        None => None,
    };
    loaders::load(input, entry.as_ref())
}

pub fn run(args: &RenderArgs) -> anyhow::Result<()> {
    let settings = settings(args)?;
    let mut scene = Scene::default();
    let subject = load_subject(&args.input, args.asset.as_deref())
        .map_err(|e| super::explain_missing_asset(e, &args.input))?;
    eprintln!(
        "Loaded {} ({} triangles, {} animations)",
        subject.name,
        subject.triangle_count(),
        subject.skin.as_ref().map_or(0, |s| s.animations.len())
    );
    if subject.triangle_count() == 0 {
        bail!(
            "{} has no geometry (0 triangles), so there is nothing to render",
            subject.name
        );
    }
    scene.set_single(subject);
    if let Some(anim) = photo::apply_pose(&mut scene, &settings.pose)? {
        eprintln!("Posed from {anim}");
    }
    if let Some(map) = &settings.map {
        let mesh = if super::ue45::using_game() {
            load_ue45_game_mesh(&map.path, None)
        } else {
            loaders::load(&map.path, None)
        }
        .with_context(|| format!("loading map {}", map.path.display()))?;
        let starts = photo::place_on_map(&mut scene, Arc::new(mesh), map);
        eprintln!(
            "Standing in {} at player start {} of {starts}",
            map.path.display(),
            if starts == 0 { 0 } else { map.spawn % starts }
        );
    }

    let (device, queue) = photo::headless_device()?;
    let mut renderer = PhotoRenderer::new(&device, &queue);
    let aspect = settings.width as f32 / settings.height.max(1) as f32;
    let camera = photo::shot_camera(&scene, &settings.camera, aspect);
    let image = renderer.render(
        &device,
        &queue,
        &scene,
        &settings,
        &camera,
        [settings.width, settings.height],
        settings.supersample,
    )?;
    if let Some(dir) = args.output.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    image
        .save(&args.output)
        .with_context(|| format!("writing {}", args.output.display()))?;
    eprintln!(
        "Wrote {} ({}×{})",
        args.output.display(),
        image.width(),
        image.height()
    );
    if let Some(path) = &args.save_recipe {
        settings.save(path)?;
        eprintln!("Recipe saved to {}", path.display());
    }
    Ok(())
}
