use std::path::{Path, PathBuf};

use anyhow::Context;
use unrealizer_core::assets::ue1;
use unrealizer_core::export::gltf;
use unrealizer_core::ir::IrCharacter;

/// Derive the sibling `*_a.3d` animation file from a `*_d.3d` data path.
fn animation_path(data_path: &Path) -> Option<PathBuf> {
    let stem = data_path.file_stem()?.to_str()?;
    let anim_stem = stem.strip_suffix("_d")?;
    Some(data_path.with_file_name(format!("{anim_stem}_a.3d")))
}

/// Export a UE1 vertex mesh (`*_d.3d` + `*_a.3d`) to glTF 2.0.
pub fn run(data_path: &Path, output: &Path) -> anyhow::Result<()> {
    // `-o <existing folder>` writes `<folder>/<input>.gltf`.
    let in_dir;
    let output = if output.is_dir() {
        let stem = data_path.file_stem().unwrap_or_default().to_string_lossy();
        in_dir = output.join(format!("{}.gltf", stem.trim_end_matches("_d")));
        in_dir.as_path()
    } else {
        output
    };
    let data = std::fs::read(data_path)
        .with_context(|| format!("failed to read {}", data_path.display()))?;
    let anim_path = animation_path(data_path).ok_or_else(|| {
        anyhow::anyhow!("expected a *_d.3d data file, got {}", data_path.display())
    })?;
    let anim = std::fs::read(&anim_path)
        .with_context(|| format!("failed to read {}", anim_path.display()))?;

    let mesh = ue1::read_vertex_mesh(&data, &anim)
        .with_context(|| format!("failed to read vertex mesh from {}", data_path.display()))?;

    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();

    let bin_uri = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("vertex_mesh.bin");
    let bin_uri = Path::new(bin_uri)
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
        "Exported {}: {} vertices, {} indices, {} morph target(s)",
        output.display(),
        doc.stats.vertex_count,
        doc.stats.index_count,
        character.mesh.morph_targets.len()
    );
    println!("  buffer: {}", bin_path.display());
    Ok(())
}
