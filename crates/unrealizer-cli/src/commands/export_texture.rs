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
/// `<name>.png` into the `output` directory (UE1-UE5). `--mip` selects
/// which mip level to write (0 = base).
pub fn run(
    package_path: &Path,
    object: Option<&str>,
    output: &Path,
    all: bool,
    mip: usize,
) -> anyhow::Result<()> {
    if super::ue45::using_game() {
        let lp = super::ue45::load(package_path)?;
        if all {
            return export_all_ue45(&lp, output, mip);
        }
        let texture = super::ue45::read_texture(&lp, object)?;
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
            EngineGeneration::Ue1 | EngineGeneration::Ue2 => {
                export_all(&package, &raw, output, mip)
            }
            EngineGeneration::Ue3 => export_all_ue3(&package, &raw, output, mip),
            EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
                export_all_ue45(&super::ue45::load(package_path)?, output, mip)
            }
        };
    }

    let texture = match (object, package.header.generation) {
        (name, EngineGeneration::Ue4 | EngineGeneration::Ue5) => {
            super::ue45::read_texture(&super::ue45::load(package_path)?, name)?
        }
        (Some(name), _) => {
            let index = resolve_export(&package, name)?;
            let class = unrealizer_core::assets::common::export_class_name(
                &package,
                &package.exports[index],
            );
            if package.header.generation == EngineGeneration::Ue2
                && !class.eq_ignore_ascii_case("Texture")
                && assets::ue2::material::is_ue2_material_class(&class)
            {
                let dirs = unrealizer_core::convert::map::default_search_dirs(package_path, &[]);
                let mut search = unrealizer_core::convert::map::PackageSearch::new(dirs);
                let res = unrealizer_core::convert::map::resolve_ue2_material_export(
                    &package,
                    &raw,
                    index,
                    &mut search,
                )
                .ok_or_else(|| {
                    anyhow!("failed to resolve UE2 material {name:?} ({class}) to a texture")
                })?;
                println!("Resolved shader: {}", res.summary);
                res.diffuse.or(res.emissive).ok_or_else(|| {
                    anyhow!("UE2 material {name:?} ({class}) produced no drawable texture")
                })?
            } else if package.header.generation == EngineGeneration::Ue3
                && matches!(
                    class.as_str(),
                    "Material" | "MaterialInstanceConstant" | "MaterialInstance"
                )
            {
                let dirs = unrealizer_core::convert::map::default_search_dirs(package_path, &[]);
                let mut search = unrealizer_core::convert::map::PackageSearch::new(dirs);
                let res = unrealizer_core::convert::map::resolve_ue3_material_export(
                    &package,
                    &raw,
                    index,
                    &mut search,
                )
                .ok_or_else(|| {
                    anyhow!("failed to resolve UE3 material {name:?} ({class}) to a texture")
                })?;
                println!("Resolved material: {}", res.summary);
                res.diffuse.ok_or_else(|| {
                    anyhow!("UE3 material {name:?} ({class}) has no resolved diffuse texture")
                })?
            } else {
                assets::read_texture(&raw, &package, index)
                    .with_context(|| format!("failed to decode texture {name:?}"))?
            }
        }
        (None, EngineGeneration::Ue1 | EngineGeneration::Ue2) => {
            match assets::texture::read_texture(&package, &raw) {
                Ok(t) => t,
                Err(e) => {
                    if let Some(msg) = procedural_only_message(&package) {
                        bail!("{msg}");
                    }
                    return Err(e)
                        .context("failed to read texture")
                        .map_err(|e| super::explain_missing_asset(e, package_path));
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
    // `-o <existing folder>` writes `<folder>/<texture>.png`.
    let in_dir;
    let output = if output.is_dir() {
        in_dir = output.join(format!("{}.png", texture.name));
        in_dir.as_path()
    } else {
        output
    };
    if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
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

fn export_all(package: &Package, raw: &[u8], dir: &Path, mip: usize) -> anyhow::Result<()> {
    let textures =
        assets::texture::read_all_textures(package, raw).context("failed to read textures")?;
    if textures.is_empty() {
        if let Some(msg) = procedural_only_message(package) {
            bail!("{msg}");
        }
        bail!("no Texture exports found in package");
    }

    std::fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;

    let mut used_names = std::collections::HashSet::new();
    let mut count = 0;
    for (index, tex) in textures.iter().enumerate() {
        if tex.mips.is_empty() {
            continue;
        }
        let stem = unique_stem(&tex.name, index, &mut used_names);
        let path = dir.join(format!("{stem}.png"));
        let target_mip = mip.min(tex.mips.len().saturating_sub(1));
        write_mip(tex, &path, target_mip)?;
        count += 1;
    }
    println!("Exported {count} texture(s) to {}", dir.display());
    Ok(())
}

fn export_all_ue3(package: &Package, raw: &[u8], dir: &Path, mip: usize) -> anyhow::Result<()> {
    export_all_texture2d(
        package,
        dir,
        mip,
        " (streamed in .tfc, empty, or unsupported format)",
        |idx| assets::ue3::texture::read_texture(raw, package, idx).map_err(anyhow::Error::from),
    )
}

fn export_all_ue45(
    lp: &unrealizer_core::archive::LoadedPackage,
    dir: &Path,
    mip: usize,
) -> anyhow::Result<()> {
    export_all_texture2d(&lp.package, dir, mip, "", |idx| {
        assets::ue45::texture::read_texture(
            &lp.package,
            &lp.package.exports[idx],
            &lp.data,
            lp.bulk.as_deref(),
        )
        .map_err(anyhow::Error::from)
    })
}

fn export_all_texture2d<F>(
    package: &Package,
    dir: &Path,
    mip: usize,
    skip_note: &str,
    mut read_fn: F,
) -> anyhow::Result<()>
where
    F: FnMut(usize) -> anyhow::Result<IrTexture>,
{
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

    let mut used_names = HashSet::new();
    let mut ok = 0usize;
    let mut skipped = 0usize;
    let mut clamped = 0usize;
    let mut dir_created = false;
    let mut last_err = None;
    for (seq, idx) in indices.into_iter().enumerate() {
        let name = &package.exports[idx].object_name;
        match read_fn(idx) {
            Ok(tex) => {
                if tex.mips.is_empty() {
                    skipped += 1;
                    last_err = Some(format!("{name}: no mip levels"));
                    continue;
                }
                if !dir_created {
                    std::fs::create_dir_all(dir)
                        .with_context(|| format!("failed to create {}", dir.display()))?;
                    dir_created = true;
                }
                let stem = unique_stem(&tex.name, seq, &mut used_names);
                let path = dir.join(format!("{stem}.png"));
                let target_mip = mip.min(tex.mips.len() - 1);
                if target_mip != mip {
                    clamped += 1;
                }
                write_mip(&tex, &path, target_mip)?;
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
    if clamped > 0 {
        println!("Note: clamped --mip {mip} to lowest available mip on {clamped} texture(s)");
    }
    if skipped > 0 {
        println!(
            "Exported {ok} texture(s) to {} ({skipped} skipped{skip_note})",
            dir.display()
        );
    } else {
        println!("Exported {ok} texture(s) to {}", dir.display());
    }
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

fn unique_stem(name: &str, index: usize, used: &mut std::collections::HashSet<String>) -> String {
    let base = sanitize_name(name, index);
    let mut stem = base.clone();
    let mut suffix = 1usize;
    while !used.insert(stem.to_ascii_lowercase()) {
        stem = format!("{base}_{suffix}");
        suffix += 1;
    }
    stem
}

#[cfg(test)]
mod tests {
    use super::unique_stem;
    use std::collections::HashSet;

    #[test]
    fn unique_stem_avoids_overwriting_prebuilt_suffixed_names() {
        let mut used = HashSet::new();
        assert_eq!(unique_stem("Tex_1", 0, &mut used), "Tex_1");
        assert_eq!(unique_stem("Tex", 1, &mut used), "Tex");
        assert_eq!(unique_stem("tex", 2, &mut used), "tex_2");
        assert_eq!(unique_stem("Tex", 3, &mut used), "Tex_3");
        assert_eq!(used.len(), 4);
    }
}
