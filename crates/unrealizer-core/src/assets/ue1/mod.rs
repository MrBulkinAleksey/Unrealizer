//! UE1 (Unreal / UT99 / Deus Ex) character deserialization.
//!
//! Reads the `USkeletalMesh` (packed-int16 vertices, one weight per vertex) and
//! `UMeshAnimation` (raw keyframes) objects that together form a UE1 character,
//! applying the UE1 X-mirror at the reader boundary so IR is handedness-clean.
//! Field order follows UEViewer `UnMesh1.cpp` / `UnAnim2.cpp`.

mod anim;
mod lod_mesh;
mod mesh;
mod vertex_mesh;

// UE1/UE2 share the `UTexture` reader (the format-code mapping and the
// compressed-mip tail are handled inside `assets::texture` per generation).
pub use crate::assets::texture::{
    read_all_textures, read_texture, read_texture_export, texture_format,
};
pub use lod_mesh::{find_vertex_mesh, read_vertex_mesh_export, VERTEX_MESH_CLASSES};
pub use vertex_mesh::read_vertex_mesh;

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

fn is_anim_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("MeshAnimation") || class.eq_ignore_ascii_case("Animation")
}

/// Returns `true` if `pkg` contains a matching UE1 `SkeletalMesh` export
/// (for `--asset` if specified, or any `SkeletalMesh` when the package has no
/// vertex `LodMesh`/`Mesh` exports).
pub fn has_skeletal_mesh(pkg: &Package, mesh_name: Option<&str>) -> bool {
    match mesh_name {
        Some(name) => pkg.exports.iter().any(|e| {
            e.object_name.eq_ignore_ascii_case(name)
                && export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh")
        }),
        None => {
            let has_skel = pkg
                .exports
                .iter()
                .any(|e| export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh"));
            let has_vert = pkg
                .exports
                .iter()
                .any(|e| VERTEX_MESH_CLASSES.contains(&export_class_name(pkg, e).as_str()));
            has_skel && !has_vert
        }
    }
}

/// Read a complete UE1 character closure from a package (skeletal mesh plus its
/// referenced animation, if present). `data` is the raw package byte stream the
/// export offsets index into.
pub fn read_character(pkg: &Package, data: &[u8]) -> Result<IrCharacter> {
    read_character_named(pkg, data, None)
}

/// Read a named UE1 `SkeletalMesh` (or the first one when `mesh_name` is `None`)
/// together with its referenced `MeshAnimation`/`Animation` sequences.
pub fn read_character_named(
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
) -> Result<IrCharacter> {
    let mesh_export = match mesh_name {
        Some(name) => pkg
            .exports
            .iter()
            .find(|e| {
                e.object_name.eq_ignore_ascii_case(name)
                    && export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh")
            })
            .ok_or_else(|| ParseError::MissingExport { name: name.into() })?,
        None => find_export(pkg, "SkeletalMesh")?,
    };
    let (mesh, animation_ref) = mesh::parse_skeletal_mesh(pkg, mesh_export, data)?;

    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh.clone();
    character.sync_mesh_skeleton();

    // Resolve the referenced UMeshAnimation / UAnimation (positive = 1-based export index).
    if animation_ref > 0 {
        let anim_index = (animation_ref - 1) as usize;
        if let Some(anim_export) = pkg.exports.get(anim_index) {
            let class = export_class_name(pkg, anim_export);
            if is_anim_class(&class) {
                character.animations =
                    anim::parse_animations(pkg, anim_export, data, &character.skeleton)?;
            }
        }
    }
    if character.animations.is_empty() {
        let mut best: Option<(usize, Vec<_>)> = None;
        for anim_export in pkg
            .exports
            .iter()
            .filter(|e| is_anim_class(&export_class_name(pkg, e)))
        {
            if let Ok(seqs) = anim::parse_animations(pkg, anim_export, data, &character.skeleton) {
                // `parse_animations` keeps only tracks whose bone name exists in `character.skeleton`.
                let max_tracks = seqs.iter().map(|s| s.tracks.len()).max().unwrap_or(0);
                if max_tracks > 0 && best.as_ref().is_none_or(|(n, _)| max_tracks > *n) {
                    best = Some((max_tracks, seqs));
                }
            }
        }
        if let Some((_, seqs)) = best {
            character.animations = seqs;
        }
    }

    Ok(character)
}

/// Read just the skeletal mesh (for standalone mesh export).
pub fn read_skeletal_mesh(pkg: &Package, data: &[u8]) -> Result<crate::ir::IrSkeletalMesh> {
    let export = find_export(pkg, "SkeletalMesh")?;
    let (mesh, _) = mesh::parse_skeletal_mesh(pkg, export, data)?;
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_animation_class_aliases() {
        assert!(is_anim_class("MeshAnimation"));
        assert!(is_anim_class("Animation"));
        assert!(!is_anim_class("SkeletalMesh"));
    }
}
