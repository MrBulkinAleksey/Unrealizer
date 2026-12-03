//! UE2 (UT2003 / UT2004) character deserialization.
//!
//! Reads the `USkeletalMesh` (float positions/UVs, `FVertInfluence` skinning,
//! soft+rigid `FStaticLODModel` sections) and `UMeshAnimation` (raw keyframes)
//! objects that together form a UE2 character. UE2 stores no X-mirror (that is
//! a UE1-only quirk), so coordinates enter IR as-is. Field order follows
//! UEViewer `UnMesh2.h` / `UnMesh2.cpp` / `UnAnim2.cpp`.

mod anim;
pub mod material;
mod mesh;
mod static_mesh;

// UE1/UE2 share the `UTexture` reader (see `assets::texture`).
pub use crate::assets::texture::{
    read_all_textures, read_texture, read_texture_export, texture_format,
};

pub(super) use crate::assets::common::{
    ensure_count, read_fbox, read_fname_text, read_fsphere, read_lazy_count, read_object_ref,
    skip_fixed, skip_property_list,
};

use crate::assets::common::export_class_name;
use crate::error::{ParseError, Result};
use crate::ir::IrCharacter;
use crate::package::{ExportEntry, Package};

/// Find the first export whose class name matches (exact, case-insensitive).
fn find_export<'a>(pkg: &'a Package, class: &str) -> Result<&'a ExportEntry> {
    pkg.exports
        .iter()
        .find(|e| export_class_name(pkg, e).eq_ignore_ascii_case(class))
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: format!("no {class} export found in package"),
        })
}

/// Read a complete UE2 character closure from a package (skeletal mesh plus its
/// referenced animation, if present). `data` is the raw package byte stream the
/// export offsets index into.
pub fn read_character(pkg: &Package, data: &[u8]) -> Result<IrCharacter> {
    read_character_named(pkg, data, None)
}

/// Read a UE2 character, optionally selecting a skeletal-mesh export by name.
pub fn read_character_named(
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
) -> Result<IrCharacter> {
    let mesh_export = if let Some(name) = mesh_name {
        pkg.exports
            .iter()
            .find(|e| {
                e.object_name.eq_ignore_ascii_case(name)
                    && export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh")
            })
            .ok_or_else(|| ParseError::InvalidData {
                offset: 0,
                message: format!("no SkeletalMesh export named {name}"),
            })?
    } else {
        find_export(pkg, "SkeletalMesh")?
    };
    let (mesh, animation_ref) = mesh::parse_skeletal_mesh(pkg, mesh_export, data)?;

    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh.clone();
    character.sync_mesh_skeleton();

    // Resolve the referenced UMeshAnimation (positive = export index).
    if animation_ref > 0 {
        let anim_index = (animation_ref - 1) as usize;
        if anim_index < pkg.exports.len() {
            let anim_export = &pkg.exports[anim_index];
            let class = export_class_name(pkg, anim_export);
            if class.eq_ignore_ascii_case("MeshAnimation") {
                character.animations =
                    anim::parse_animations(pkg, anim_export, data, &character.skeleton)?;
            }
        }
    }

    Ok(character)
}

/// Name of the `MeshAnimation` export a skeletal mesh links to (its default
/// animation set), if it links to one in the same package.
pub fn mesh_animation_name(pkg: &Package, data: &[u8], mesh_name: &str) -> Result<Option<String>> {
    let export = pkg
        .exports
        .iter()
        .find(|e| {
            e.object_name.eq_ignore_ascii_case(mesh_name)
                && export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh")
        })
        .ok_or_else(|| ParseError::MissingExport {
            name: mesh_name.to_string(),
        })?;
    let (_, animation_ref) = mesh::parse_skeletal_mesh(pkg, export, data)?;
    Ok((animation_ref > 0)
        .then(|| pkg.exports.get((animation_ref - 1) as usize))
        .flatten()
        .map(|e| e.object_name.clone()))
}

/// Read just the skeletal mesh (for standalone mesh export).
pub fn read_skeletal_mesh(pkg: &Package, data: &[u8]) -> Result<crate::ir::IrSkeletalMesh> {
    let export = find_export(pkg, "SkeletalMesh")?;
    let (mesh, _) = mesh::parse_skeletal_mesh(pkg, export, data)?;
    Ok(mesh)
}

/// Read one UE2 `SkeletalMesh` export (used by map `SkeletalMeshActor` placements).
pub fn read_skeletal_mesh_export(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<crate::ir::IrSkeletalMesh> {
    let (mesh, _) = mesh::parse_skeletal_mesh(pkg, export, data)?;
    Ok(mesh)
}

/// Locate the `FMeshMaterial.TextureIndex` offsets inside a UE2 `SkeletalMesh`.
pub fn skeletal_mesh_material_offsets(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(usize, Vec<(usize, u32, i32)>)> {
    mesh::skeletal_mesh_material_offsets(pkg, export, data)
}

/// Read a standalone UE2 `StaticMesh` export (for static-mesh export).
pub fn read_static_mesh(pkg: &Package, data: &[u8]) -> Result<crate::ir::IrSkeletalMesh> {
    let export = find_export(pkg, "StaticMesh")?;
    static_mesh::parse_static_mesh(pkg, export, data)
}

/// Read one UE2 `StaticMesh` export (a map's static mesh actors name theirs).
pub fn read_static_mesh_export(
    pkg: &Package,
    export: &crate::package::ExportEntry,
    data: &[u8],
) -> Result<crate::ir::IrSkeletalMesh> {
    static_mesh::parse_static_mesh(pkg, export, data)
}
