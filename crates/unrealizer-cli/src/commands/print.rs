//! `unrealizer print`: any character, weapon, mesh, map or mixed character
//! → printable STL / 3MF / OBJ (posed, scaled, repaired, optionally based,
//! solidified and split). The pipeline lives in `unrealizer-print`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use clap::Args;
use unrealizer_print::{
    pose, BaseOptions, BaseShape, ColorMode, Pose, PrintOptions, PrintReport, Size, SolidMode,
    Source, Split,
};

#[derive(Args)]
pub struct PrintArgs {
    /// A package (.ukx/.usx/.u/.upk/.unr/.ut2…), UE1 *_d.3d, mixer recipe .json, or converted .gltf/.glb
    pub input: PathBuf,
    /// Output file: .3mf (colour, recommended), .stl or .obj
    #[arg(short, long)]
    pub output: Option<PathBuf>,
    /// Mesh inside the package (defaults to the first one)
    #[arg(long)]
    pub asset: Option<String>,
    /// Texture packages for skins (found next to the package when omitted)
    #[arg(long, num_args = 1..)]
    pub skins: Vec<PathBuf>,
    /// Map search folders (for map dioramas)
    #[arg(long)]
    pub search: Vec<PathBuf>,

    /// Animation to pose from (name or number); rest pose when omitted
    #[arg(long)]
    pub anim: Option<String>,
    /// Keyframe within the animation (0 = first)
    #[arg(long)]
    pub frame: Option<usize>,
    /// Time in seconds within the animation (instead of --frame)
    #[arg(long)]
    pub time: Option<f32>,
    /// List the animations you can pose from, then stop
    #[arg(long)]
    pub list_anims: bool,

    /// Model height in mm (default 100 mm)
    #[arg(long, conflicts_with_all = ["longest", "scale"])]
    pub height: Option<f32>,
    /// Longest side in mm (good for weapons and maps)
    #[arg(long, conflicts_with = "scale")]
    pub longest: Option<f32>,
    /// Real-world scale like 1:10, or a plain factor (1 Unreal unit = 1 cm)
    #[arg(long)]
    pub scale: Option<String>,

    /// Add a display base: round or square
    #[arg(long, value_parser = ["round", "square", "none"])]
    pub base: Option<String>,
    /// Base thickness in mm
    #[arg(long, default_value_t = 3.0)]
    pub base_height: f32,
    /// Base diameter / side in mm (fits the feet when omitted)
    #[arg(long)]
    pub base_size: Option<f32>,

    /// Remesh into one watertight solid: auto (only when needed), always, never
    #[arg(long, default_value = "auto", value_parser = ["auto", "always", "never"])]
    pub solid: String,
    /// Detail of the solid remesh in mm (smaller = finer, slower)
    #[arg(long)]
    pub detail: Option<f32>,
    /// Grow every wall by this many mm (implies solid remesh)
    #[arg(long, default_value_t = 0.0)]
    pub thicken: f32,
    /// Thinnest wall your printer handles in mm (FDM ≈ 0.8, resin ≈ 0.4)
    #[arg(long, default_value_t = 0.8)]
    pub min_wall: f32,

    /// Split into parts: none, pieces (separate parts), fit (cut to --bed)
    #[arg(long, default_value = "none", value_parser = ["none", "pieces", "fit"])]
    pub split: String,
    /// Build volume for --split fit, e.g. 256x256x256 (mm)
    #[arg(long, default_value = "220x220x250")]
    pub bed: String,
    /// Cut plane, e.g. z=60 (mm from the bottom); repeatable
    #[arg(long)]
    pub cut: Vec<String>,

    /// Colour: texture (full colour), palette or palette:N (N filament colours), none
    #[arg(long, default_value = "texture")]
    pub color: String,
    /// Also write the report as JSON here
    #[arg(long)]
    pub report: Option<PathBuf>,
}

fn parse_scale(s: &str) -> anyhow::Result<f32> {
    let number = |t: &str| {
        t.trim().parse::<f32>().with_context(|| {
            format!("--scale {s} is not a scale; use a ratio like 1:10 or a factor like 0.1")
        })
    };
    if let Some((a, b)) = s.split_once(':') {
        let (a, b) = (number(a)?, number(b)?);
        if b <= 0.0 {
            bail!("scale denominator must be positive");
        }
        return Ok(a / b);
    }
    number(s)
}

fn parse_bed(s: &str) -> anyhow::Result<[f32; 3]> {
    let v: Vec<f32> = s
        .split(['x', 'X', ','])
        .map(|p| p.trim().parse::<f32>())
        .collect::<Result<_, _>>()
        .with_context(|| format!("bed must look like 220x220x250, got `{s}`"))?;
    match v.as_slice() {
        [x, y, z] => Ok([*x, *y, *z]),
        [s] => Ok([*s; 3]),
        _ => bail!("bed must look like 220x220x250, got `{s}`"),
    }
}

fn parse_cut(s: &str) -> anyhow::Result<(usize, f32)> {
    let (axis, at) = s
        .split_once('=')
        .ok_or_else(|| anyhow::anyhow!("cut must look like z=60, got `{s}`"))?;
    let axis = match axis.trim().to_ascii_lowercase().as_str() {
        "x" => 0,
        "y" => 1,
        "z" => 2,
        other => bail!("cut axis must be x, y or z, got `{other}`"),
    };
    Ok((axis, at.trim().parse()?))
}

fn parse_color(s: &str) -> anyhow::Result<ColorMode> {
    Ok(match s.to_ascii_lowercase().as_str() {
        "texture" | "full" => ColorMode::Texture,
        "none" | "off" => ColorMode::None,
        "palette" => ColorMode::Palette(4),
        p => match p.strip_prefix("palette:") {
            Some(n) => ColorMode::Palette(n.parse().context("palette:N needs a number")?),
            None => bail!("color must be texture, palette, palette:N or none"),
        },
    })
}

fn options(a: &PrintArgs) -> anyhow::Result<PrintOptions> {
    let size = match (a.height, a.longest, &a.scale) {
        (Some(h), _, _) => Size::HeightMm(h),
        (_, Some(l), _) => Size::LongestMm(l),
        // glTF metres × 1000 = mm, and 1 UU = 1 cm = 10 mm.
        (_, _, Some(s)) => Size::Factor(parse_scale(s)?),
        _ => Size::HeightMm(100.0),
    };
    let mut split = match a.split.as_str() {
        "pieces" => Split::Pieces,
        "fit" => Split::FitBed(parse_bed(&a.bed)?),
        _ => Split::None,
    };
    if !a.cut.is_empty() {
        split = Split::Planes(
            a.cut
                .iter()
                .map(|c| parse_cut(c))
                .collect::<anyhow::Result<_>>()?,
        );
    }
    Ok(PrintOptions {
        size,
        solid: match a.solid.as_str() {
            "always" => SolidMode::Always,
            "never" => SolidMode::Never,
            _ => SolidMode::Auto,
        },
        solid_options: unrealizer_print::SolidOptions {
            voxel_mm: a.detail,
            thicken_mm: a.thicken.max(0.0),
            ..Default::default()
        },
        min_wall_mm: a.min_wall,
        base: match a.base.as_deref() {
            Some("round") | Some("square") => Some(BaseOptions {
                shape: if a.base.as_deref() == Some("square") {
                    BaseShape::Square
                } else {
                    BaseShape::Round
                },
                height_mm: a.base_height,
                size_mm: a.base_size,
                ..Default::default()
            }),
            _ => None,
        },
        split,
        color: parse_color(&a.color)?,
    })
}

pub fn run(a: &PrintArgs, json: bool) -> anyhow::Result<()> {
    let work = unrealizer_print::work_dir()?;
    let result = run_in(a, json, &work);
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn run_in(a: &PrintArgs, json: bool, work: &Path) -> anyhow::Result<()> {
    // A mistyped flag should not cost a conversion first.
    let opts = options(a)?;
    // Maps go through the map converter; everything else through the
    // print crate's stager.
    let ext = a
        .input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_package = !matches!(ext.as_str(), "gltf" | "glb" | "json" | "3d");
    let gltf = if super::ue45::using_game() && is_package && !a.input.is_file() {
        if ext == "umap" {
            let dir = work.join("map");
            super::ue45::convert_map(&a.input, &dir).context("failed to convert the map")?;
            find_gltf(&dir)?
        } else {
            let dir = work.join("ue45");
            std::fs::create_dir_all(&dir)?;
            super::ue45::export_textured_gltf(&a.input, a.asset.as_deref(), &[], &dir, false)?;
            find_gltf(&dir)?
        }
    } else if ext == "umap" {
        let dir = work.join("map");
        super::ue45::convert_map(&a.input, &dir).context("failed to convert the map")?;
        find_gltf(&dir)?
    } else if is_package && super::convert_map::is_map(&a.input).unwrap_or(false) {
        let dir = work.join("map");
        super::convert_map::run(&a.input, &dir, None, &a.search, true)
            .context("failed to convert the map")?;
        find_gltf(&dir)?
    } else {
        unrealizer_print::stage::to_gltf(
            &Source {
                path: a.input.clone(),
                asset: a.asset.clone(),
                skins: a.skins.clone(),
            },
            work,
        )
        .map_err(|e| super::explain_missing_asset(e, &a.input))?
    };

    if a.list_anims {
        let anims = pose::list_animations(&gltf)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&anims)?);
        } else if anims.len() == 1 && anims[0].name.is_empty() {
            println!(
                "Vertex animation with {} frames: pick one with --frame N (no --anim).",
                anims[0].frames
            );
        } else if anims.is_empty() {
            println!("No animations: this asset prints in its rest pose.");
        } else {
            println!("{} animation(s) (use --anim NAME --frame N):", anims.len());
            for (i, an) in anims.iter().enumerate() {
                println!(
                    "  {i:>3}  {:<28} {:>4} frames  {:.2} s",
                    an.name, an.frames, an.duration
                );
            }
        }
        return Ok(());
    }

    let output = match &a.output {
        Some(o) => o.clone(),
        None => {
            let stem = a
                .input
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("print");
            PathBuf::from(format!("{stem}-print.3mf"))
        }
    };
    let pose = Pose {
        animation: a.anim.clone(),
        frame: a.frame,
        time: a.time,
    };
    let model = pose::load_posed(&gltf, &pose)?;
    let (job, mut report) = unrealizer_print::prepare(model, &opts)?;
    report.files = unrealizer_print::write::write(&job, &output, opts.color)?;

    if let Some(path) = &a.report {
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&report);
    }
    Ok(())
}

fn find_gltf(dir: &Path) -> anyhow::Result<PathBuf> {
    std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "gltf"))
        .ok_or_else(|| anyhow::anyhow!("map conversion produced no glTF"))
}

fn print_report(r: &PrintReport) {
    println!("unrealizer print: {}", r.name);
    let s = r.result.size_mm;
    println!(
        "  size      {:.1} × {:.1} × {:.1} mm   (scale ×{:.4})",
        s[0], s[1], s[2], r.scale_factor
    );
    println!(
        "  repair    {} open edges → {}, {} hole(s) filled, {} bad face(s) removed, {} flipped",
        r.before.open_edges,
        r.repaired.open_edges,
        r.holes_filled,
        r.faces_removed,
        r.faces_flipped
    );
    if r.solidified {
        println!(
            "  solid     remeshed at {:.2} mm → {} triangles, watertight: {}",
            r.voxel_mm.unwrap_or(0.0),
            r.result.triangles,
            yes(r.result.watertight)
        );
    } else {
        println!(
            "  surface   {} triangles, watertight: {}",
            r.result.triangles,
            yes(r.result.watertight)
        );
    }
    println!(
        "  walls     thinnest {:.2} mm, {:.1}% under {:.1} mm",
        r.thickness.thinnest_mm, r.thickness.thin_area_percent, r.thickness.min_wall_mm
    );
    println!("  volume    {:.1} cm³", r.result.volume_mm3 / 1000.0);
    if r.parts.len() > 1 {
        for p in &r.parts {
            println!(
                "  part      {:<24} {:.0}×{:.0}×{:.0} mm  watertight: {}",
                p.name,
                p.size_mm[0],
                p.size_mm[1],
                p.size_mm[2],
                yes(p.watertight)
            );
        }
    }
    for w in &r.warnings {
        println!("  warning   {w}");
    }
    for t in &r.tips {
        println!("  tip       {t}");
    }
    for f in &r.files {
        println!("  wrote     {}", f.display());
    }
}

fn yes(b: bool) -> &'static str {
    if b {
        "yes"
    } else {
        "no"
    }
}
