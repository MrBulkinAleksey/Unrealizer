use std::path::Path;

use anyhow::{anyhow, bail, Context};
use unrealizer_core::assets;
use unrealizer_core::codecs::texture::pvr;
use unrealizer_core::export::texture as texture_export;
use unrealizer_core::ir::{IrTexture, IrTextureMip};
use unrealizer_core::package::{EngineGeneration, Package};

/// Export a texture from a package to PNG/TGA/EXR.
///
/// Without `object`, the first texture export is exported (UE1/UE2/UE4/UE5;
/// UE3 requires an explicit export name or index). UE4/UE5 mips stored in a
/// sibling `.ubulk` are read from it. Standalone Dreamcast `.pvr` images are
/// decoded directly. With `--all`, every texture export is written as
/// `<name>.png` into the `output` directory (UE1/UE2 only). `--mip` selects
/// which mip level to write (0 = base).
pub fn run(
    package_path: &Path,
    object: Option<&str>,
    output: &Path,
    all: bool,
    mip: usize,
) -> anyhow::Result<()> {
    if super::ue45::using_game() {
        let texture = super::ue45::read_texture(&super::ue45::load(package_path)?, object)?;
        return write_mip(&texture, output, mip);
    }
    if sniff_header(package_path, 64).is_some_and(|h| pvr::is_pvr(&h)) {
        if all {
            bail!("--all applies to packages, not standalone .pvr images");
        }
        let data = std::fs::read(package_path)
            .with_context(|| format!("failed to read {}", package_path.display()))?;
        let (width, height, pixels) = pvr::decode_pvr(&data)
            .with_context(|| format!("failed to decode {}", package_path.display()))?;
        let name = package_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("texture");
        let mut texture = IrTexture::new(name.to_string());
        texture.push_mip(IrTextureMip {
            width,
            height,
            pixels,
        })?;
        return write_mip(&texture, output, mip);
    }
    let (package, raw) = Package::open(package_path)
        .with_context(|| format!("failed to open {}", package_path.display()))?;

    if all {
        return match package.header.generation {
            // UE1 and UE2 share the `UTexture` reader.
            EngineGeneration::Ue1 | EngineGeneration::Ue2 => export_all(&package, &raw, output),
            EngineGeneration::Ue3 => export_all_ue3(&package, &raw, output),
            other => {
                bail!("batch texture export for {other} is not implemented yet (UE1-UE3 supported)")
            }
        };
    }

    let texture = match (object, package.header.generation) {
        (name, EngineGeneration::Ue4 | EngineGeneration::Ue5) => {
            super::ue45::read_texture(&super::ue45::load(package_path)?, name)?
        }
        (Some(name), _) => {
            let index = resolve_export(&package, name)?;
            assets::read_texture(&raw, &package, index)
                .with_context(|| format!("failed to decode texture {name:?}"))?
        }
        (None, EngineGeneration::Ue1 | EngineGeneration::Ue2) => {
            match assets::texture::read_texture(&package, &raw) {
                Ok(t) => t,
                Err(e) => {
                    if let Some(msg) = procedural_only_message(&package) {
                        bail!("{msg}");
                    }
                    return Err(e).context("failed to read texture");
                }
            }
        }
        (None, other) => bail!(
            "texture export for {other} needs an export name or index (see `unrealizer list`)"
        ),
    };

    write_mip(&texture, output, mip)
}

fn sniff_header(path: &Path, len: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; len];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

/// Writes one mip level as PNG/TGA/EXR (by `output`'s extension).
fn write_mip(texture: &IrTexture, output: &Path, mip: usize) -> anyhow::Result<()> {
    let level = texture.mips.get(mip).ok_or_else(|| {
        anyhow!(
            "mip level {mip} out of range: texture has {} level(s)",
            texture.mips.len()
        )
    })?;

    match output
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") | None => texture_export::save_png(level, output),
        Some("tga") => texture_export::save_tga(level, output),
        Some("exr") => texture_export::save_exr(level, output),
        Some(other) => bail!("unsupported output extension .{other} (use .png, .tga, or .exr)"),
    }
    .with_context(|| format!("failed to write {}", output.display()))?;

    println!(
        "Exported {}: {}x{} ({} mip level(s))",
        output.display(),
        level.width,
        level.height,
        texture.mips.len()
    );
    Ok(())
}

fn export_all(package: &Package, raw: &[u8], dir: &Path) -> anyhow::Result<()> {
    let textures =
        assets::texture::read_all_textures(package, raw).context("failed to read textures")?;
    if textures.is_empty() {
        if let Some(msg) = procedural_only_message(package) {
            bail!("{msg}");
        }
        bail!("no Texture exports found in package");
    }

    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;

    let mut count = 0;
    for (index, tex) in textures.iter().enumerate() {
        let file_name = sanitize_name(&tex.name, index);
        let path = dir.join(format!("{file_name}.png"));
        write_png(tex, &path)?;
        count += 1;
    }
    println!("Exported {count} texture(s) to {}", dir.display());
    Ok(())
}

fn export_all_ue3(package: &Package, raw: &[u8], dir: &Path) -> anyhow::Result<()> {
    use std::collections::HashSet;
    use unrealizer_core::assets::common::export_class_name;

    let indices: Vec<usize> = package
        .exports
        .iter()
        .enumerate()
        .filter(|(_, e)| export_class_name(package, e).eq_ignore_ascii_case("Texture2D"))
        .map(|(i, _)| i)
        .collect();
    if indices.is_empty() {
        bail!("no Texture2D exports found in package");
    }

    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;

    let mut used_names = HashSet::new();
    let mut ok = 0usize;
    let mut skipped = 0usize;
    let mut last_err = None;
    for (seq, idx) in indices.into_iter().enumerate() {
        let name = &package.exports[idx].object_name;
        match assets::ue3::texture::read_texture(raw, package, idx) {
            Ok(tex) => {
                let mut stem = sanitize_name(&tex.name, seq);
                if !used_names.insert(stem.to_ascii_lowercase()) {
                    stem = format!("{stem}_{seq}");
                    used_names.insert(stem.to_ascii_lowercase());
                }
                let path = dir.join(format!("{stem}.png"));
                write_png(&tex, &path)?;
                ok += 1;
            }
            Err(e) => {
                skipped += 1;
                last_err = Some(format!("{name}: {e}"));
            }
        }
    }
    if ok == 0 {
        if let Some(err) = last_err {
            bail!("no Texture2D could be exported ({skipped} skipped; last error: {err})");
        }
        bail!("no Texture2D could be exported");
    }
    if skipped > 0 {
        println!(
            "Exported {ok} texture(s) to {} ({skipped} skipped — streamed in .tfc, empty, or unsupported format)",
            dir.display()
        );
    } else {
        println!("Exported {ok} texture(s) to {}", dir.display());
    }
    Ok(())
}

fn write_png(texture: &IrTexture, path: &Path) -> anyhow::Result<()> {
    let bytes = unrealizer_core::export::png::encode_texture_png(texture)
        .context("failed to encode PNG")?;
    std::fs::write(path, &bytes).with_context(|| format!("failed to write {}", path.display()))?;

    println!(
        "Exported {}: {}x{} ({} mip level(s))",
        path.display(),
        texture.width,
        texture.height,
        texture.mips.len()
    );
    Ok(())
}

fn resolve_export(package: &Package, object: &str) -> anyhow::Result<usize> {
    if let Ok(index) = object.parse::<usize>() {
        if index < package.exports.len() {
            return Ok(index);
        }
    }
    package
        .exports
        .iter()
        .position(|e| e.object_name == object)
        .ok_or_else(|| {
            anyhow!("no export named {object:?} in this package (try `unrealizer list`)")
        })
}

/// Explain when a UE1/UE2 package holds only runtime-generated effect textures
/// or material wrapper objects and zero bitmap `Texture` exports.
fn procedural_only_message(package: &Package) -> Option<String> {
    let mut proc_classes = Vec::new();
    let mut mat_classes = Vec::new();
    for e in &package.exports {
        let cname = unrealizer_core::assets::common::export_class_name(package, e);
        if cname.eq_ignore_ascii_case("Texture") {
            return None;
        }
        if matches!(
            cname.as_str(),
            "FireTexture"
                | "WetTexture"
                | "WaterTexture"
                | "WaveTexture"
                | "IceTexture"
                | "FractalTexture"
        ) && !proc_classes.contains(&cname)
        {
            proc_classes.push(cname);
        } else if matches!(
            cname.as_str(),
            "FinalBlend"
                | "Shader"
                | "Combiner"
                | "ColorModifier"
                | "TexCoordSource"
                | "TexEnvMap"
                | "TexMatrix"
                | "TexOscillator"
                | "TexPanner"
                | "TexRotator"
                | "TexScaler"
                | "FadeColor"
                | "ConstantColor"
                | "ConstantMaterial"
                | "VertexColor"
        ) && !mat_classes.contains(&cname)
        {
            mat_classes.push(cname);
        }
    }
    if !proc_classes.is_empty() {
        Some(format!(
            "this package holds only runtime effect textures ({}), which have no stored pixel data to export",
            proc_classes.join(", ")
        ))
    } else if !mat_classes.is_empty() {
        Some(format!(
            "this package holds only material wrappers ({}), which reference textures in other packages rather than storing bitmap data",
            mat_classes.join(", ")
        ))
    } else {
        None
    }
}

/// Make an export name filesystem-safe (texture object names are normally
/// already safe, e.g. `t_blue`; fall back to a positional name if empty).
fn sanitize_name(name: &str, index: usize) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        format!("texture_{index}")
    } else {
        cleaned
    }
}
