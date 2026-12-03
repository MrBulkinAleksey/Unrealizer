use std::path::Path;

use anyhow::{bail, Context};
use unrealizer_core::assets::ue2;
use unrealizer_core::export::{fbx, gltf};
use unrealizer_core::ir::closure::{CharacterClosure, CharacterSource};
use unrealizer_core::ir::material::IrMaterial;
use unrealizer_core::ir::{IrCharacter, IrSkeletalMesh};
use unrealizer_core::package::{EngineGeneration, Package};

/// Export a standalone mesh (UE2 static mesh; cooked UE4/UE5 static or skeletal mesh) to FBX 7.4 or glTF 2.0.
/// Format follows the output extension (`.gltf` / `.fbx`, default FBX).
pub fn run(package_path: &Path, output: &Path) -> anyhow::Result<()> {
    // `-o <existing folder>` writes `<folder>/<package>.fbx`.
    let in_dir;
    let output = if output.is_dir() {
        let stem = package_path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        in_dir = output.join(format!("{stem}.fbx"));
        in_dir.as_path()
    } else {
        output
    };
    if let Some(dir) = output.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let ext = output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("fbx")
        .to_ascii_lowercase();

    let (mesh, ue45_pkg) = if super::ue45::using_game() {
        let loaded = super::ue45::load(package_path)?;
        let (mesh, _) = super::ue45::read_mesh_named(&loaded, None)?;
        (mesh, Some(loaded))
    } else {
        let (package, raw) = Package::open(package_path)
            .with_context(|| format!("failed to open {}", package_path.display()))?;
        match package.header.generation {
            EngineGeneration::Ue2 => (
                ue2::read_static_mesh(&package, &raw)
                    .with_context(|| {
                        format!("failed to read static mesh from {}", package_path.display())
                    })
                    .map_err(|e| super::explain_missing_asset(e, package_path))?,
                None,
            ),
            EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
                let loaded = super::ue45::load(package_path)?;
                let (mesh, _) = super::ue45::read_mesh_named(&loaded, None)?;
                (mesh, Some(loaded))
            }
            other => bail!(
                "mesh export for {other} via this command is not implemented yet (UE2 and UE4/UE5 meshes; use `export` for UE1-3 characters)"
            ),
        }
    };

    match ext.as_str() {
        "gltf" => {
            if let Some(loaded) = ue45_pkg {
                let content_root = super::ue45::content_root_for(package_path);
                let resolved =
                    super::ue45::resolve_materials_for(&loaded, &mesh, content_root.as_deref());
                let any_materials = !resolved.materials.is_empty();
                if any_materials {
                    let bin_path = write_textured_gltf(&mesh, &loaded.path, resolved, output)?;
                    println!(
                        "Exported {}: {} vertices, {} indices, {} section(s)",
                        output.display(),
                        mesh.vertices.len(),
                        mesh.indices.len(),
                        mesh.sections.len()
                    );
                    println!("  buffer: {}", bin_path.display());
                    return Ok(());
                }
            }
            let bin_path = write_gltf(&mesh, output)?;
            println!(
                "Exported {}: {} vertices, {} indices, {} section(s)",
                output.display(),
                mesh.vertices.len(),
                mesh.indices.len(),
                mesh.sections.len()
            );
            println!("  buffer: {}", bin_path.display());
        }
        _ => {
            let fbx = fbx::export_mesh(&mesh).context("failed to build FBX document")?;
            std::fs::write(output, &fbx)
                .with_context(|| format!("failed to write {}", output.display()))?;
            println!(
                "Exported {}: {} vertices, {} indices, {} section(s)",
                output.display(),
                mesh.vertices.len(),
                mesh.indices.len(),
                mesh.sections.len()
            );
        }
    }
    Ok(())
}

fn write_textured_gltf(
    mesh: &IrSkeletalMesh,
    pkg_path: &str,
    resolved: unrealizer_core::assets::ue45::material::ResolvedMeshMaterials,
    output: &Path,
) -> anyhow::Result<std::path::PathBuf> {
    let bin_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mesh.bin");
    let bin_uri = Path::new(bin_name)
        .with_extension("bin")
        .to_string_lossy()
        .into_owned();
    let out_dir = output.parent().unwrap_or_else(|| Path::new("."));
    let slot_materials: Vec<Option<IrMaterial>> =
        resolved.materials.into_iter().map(Some).collect();
    super::ue45::write_slot_textures(
        &out_dir.join("textures"),
        slot_materials.len(),
        &resolved.diffuse_textures,
        &resolved.normal_textures,
    )?;
    let doc = if mesh.skeleton.bones.is_empty() {
        gltf::export_level(
            &mesh.name,
            std::slice::from_ref(mesh),
            &[],
            &[],
            &slot_materials,
            &resolved.diffuse_textures,
            &resolved.normal_textures,
            &bin_uri,
            "textures",
        )
    } else {
        let mut character = IrCharacter::new(mesh.name.clone());
        character.skeleton = mesh.skeleton.clone();
        character.mesh = mesh.clone();
        let src = CharacterSource::Ue45Package {
            path: pkg_path.to_string(),
            package_name: mesh.name.clone(),
            object_name: Some(mesh.name.clone()),
        };
        let mut closure = CharacterClosure::new(src, character);
        closure.materials = slot_materials;
        closure.textures = resolved.diffuse_textures;
        closure.normal_textures = resolved.normal_textures;
        gltf::export_closure(&closure, &bin_uri, "textures")
    }
    .context("failed to build glTF document")?;
    std::fs::write(output, &doc.json)
        .with_context(|| format!("failed to write {}", output.display()))?;
    let bin_path = output.with_extension("bin");
    std::fs::write(&bin_path, &doc.bin)
        .with_context(|| format!("failed to write {}", bin_path.display()))?;
    Ok(bin_path)
}

/// Writes `mesh` as `<output>.gltf` + `.bin`, with its skeleton and skin
/// when it has bones. Returns the `.bin` path.
pub fn write_gltf(mesh: &IrSkeletalMesh, output: &Path) -> anyhow::Result<std::path::PathBuf> {
    let bin_name = output
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mesh.bin");
    let bin_uri = Path::new(bin_name)
        .with_extension("bin")
        .to_string_lossy()
        .into_owned();
    let doc = if mesh.skeleton.bones.is_empty() {
        gltf::export_mesh(mesh, &bin_uri)
    } else {
        let mut character = IrCharacter::new(mesh.name.clone());
        character.skeleton = mesh.skeleton.clone();
        character.mesh = mesh.clone();
        gltf::export_character(&character, &bin_uri)
    }
    .context("failed to build glTF document")?;
    std::fs::write(output, &doc.json)
        .with_context(|| format!("failed to write {}", output.display()))?;
    let bin_path = output.with_extension("bin");
    std::fs::write(&bin_path, &doc.bin)
        .with_context(|| format!("failed to write {}", bin_path.display()))?;
    Ok(bin_path)
}
