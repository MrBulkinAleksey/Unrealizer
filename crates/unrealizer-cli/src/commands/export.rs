use std::path::Path;

use anyhow::{bail, Context};
use unrealizer_core::assets::{ue1, ue2, ue3};
use unrealizer_core::export::gltf;
use unrealizer_core::package::{EngineGeneration, Package};

/// Export a character (skeletal mesh + skeleton + animation) to glTF 2.0.
pub fn run(package_path: &Path, output: &Path) -> anyhow::Result<()> {
    // `-o <existing folder>` writes `<folder>/<input>.gltf`.
    let in_dir;
    let output = if output.is_dir() {
        let stem = package_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        in_dir = output.join(format!("{}.gltf", stem));
        in_dir.as_path()
    } else {
        output
    };
    let (package, raw) = Package::open(package_path)
        .with_context(|| format!("failed to open {}", package_path.display()))?;

    let character = match package.header.generation {
        EngineGeneration::Ue1 => ue1::read_character(&package, &raw)
            .with_context(|| format!("failed to read character from {}", package_path.display()))
            .map_err(|e| super::explain_missing_asset(e, package_path))?,
        EngineGeneration::Ue2 => ue2::read_character(&package, &raw)
            .with_context(|| format!("failed to read character from {}", package_path.display()))
            .map_err(|e| super::explain_missing_asset(e, package_path))?,
        EngineGeneration::Ue3 => ue3::read_character(&package, &raw)
            .with_context(|| format!("failed to read character from {}", package_path.display()))
            .map_err(|e| super::explain_missing_asset(e, package_path))?,
        other => {
            bail!("character export for {other} is not implemented yet (Phase B targets UE1-UE3)")
        }
    };

    let bin_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("character.bin");
    let bin_uri = Path::new(bin_name)
        .with_extension("bin")
        .to_string_lossy()
        .into_owned();

    let doc =
        gltf::export_character(&character, &bin_uri).context("failed to build glTF document")?;

    std::fs::write(output, &doc.json)
        .with_context(|| format!("failed to write {}", output.display()))?;
    let bin_path = output.with_extension("bin");
    std::fs::write(&bin_path, &doc.bin)
        .with_context(|| format!("failed to write {}", bin_path.display()))?;

    println!(
        "Exported {}: {} vertices, {} indices, {} bones, {} animation(s)",
        output.display(),
        doc.stats.vertex_count,
        doc.stats.index_count,
        doc.stats.bone_count,
        doc.stats.animation_count
    );
    println!("  buffer: {}", bin_path.display());
    Ok(())
}
