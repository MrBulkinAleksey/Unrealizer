//! UE1 vertex-animated meshes stored inside packages: `LodMesh` (UT99 weapons,
//! pickups, decorations and player models) and the older `Mesh` class (Unreal
//! 1). Both store every animation frame as a full set of packed vertex
//! positions; the reader emits a rigid mesh on one root bone, one morph target
//! per frame after the first, and the named `AnimSeqs` as morph sequences.
//!
//! Layout: UEViewer `UnMesh1.cpp` (`SerializeLodMesh1`) and SurrealEngine
//! `UMesh::Load` / `ULodMesh::Load`. Positions are baked into the pose the game
//! draws: `RotOrigin * ((v - MeshOrigin) * MeshScale)`. Wedge vertex indices
//! skip the `SpecialVerts` (weapon-triangle) block at the start of each frame.
//! Triangles are re-wound (corners 0 and 1 swapped) so they face outward
//! after the glTF exporter's Y/Z axis swap; verified on all 50 `UPak.u`
//! meshes by signed volume.

use std::collections::HashMap;

use crate::assets::common::{export_class_name, export_reader};
use crate::error::{ParseError, Result};
use crate::ir::math::{rotate_by_axes, rotator_axes};
use crate::ir::{
    IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrMorphSequence, IrMorphTarget,
    IrSkeletalMesh, IrSkeleton, IrVertex,
};
use crate::package::{ExportEntry, Package};

use super::mesh::{read_mesh_base, MeshBase};

/// The UE1 class names this reader accepts.
pub const VERTEX_MESH_CLASSES: [&str; 2] = ["LodMesh", "Mesh"];

/// Find a vertex-mesh export by name (or the first one when `name` is `None`).
pub fn find_vertex_mesh<'a>(pkg: &'a Package, name: Option<&str>) -> Result<&'a ExportEntry> {
    pkg.exports
        .iter()
        .find(|e| {
            let class = export_class_name(pkg, e);
            VERTEX_MESH_CLASSES
                .iter()
                .any(|c| class.eq_ignore_ascii_case(c))
                && name.is_none_or(|n| e.object_name.eq_ignore_ascii_case(n))
        })
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: match name {
                Some(n) => format!("no LodMesh/Mesh export named {n}"),
                None => "no LodMesh/Mesh export found in package".to_string(),
            },
        })
}

/// Read a UE1 `LodMesh` or `Mesh` export into IR.
pub fn read_vertex_mesh_export(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<IrSkeletalMesh> {
    let class = export_class_name(pkg, export);
    let lod = !class.eq_ignore_ascii_case("Mesh");
    let mut r = export_reader(pkg, export, data)?;
    let base = read_mesh_base(&mut r, pkg, lod)?;
    build_mesh(&export.object_name, &base, lod)
}

/// One render vertex: base-vertex index within a frame + byte UV.
struct Corner {
    base: usize,
    u: u8,
    v: u8,
}

fn build_mesh(name: &str, base: &MeshBase, lod: bool) -> Result<IrSkeletalMesh> {
    let frame_verts = base.frame_verts.max(0) as usize;
    let anim_frames = base.anim_frames.max(0) as usize;
    if frame_verts == 0 || anim_frames == 0 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("{name}: mesh has no vertices or frames"),
        });
    }
    if base.verts.len() < frame_verts * anim_frames {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "{name}: {} packed verts, expected {} frames x {} verts",
                base.verts.len(),
                anim_frames,
                frame_verts
            ),
        });
    }

    // Corners (wedges) and faces as (corner indices, material slot).
    let mut corners: Vec<Corner> = Vec::new();
    let mut faces: Vec<([u32; 3], usize)> = Vec::new();
    let mut materials: Vec<IrMeshMaterial> = Vec::new();
    if lod {
        let special = base.special_verts.max(0) as usize;
        for w in &base.wedges {
            corners.push(Corner {
                base: w.i_vertex as usize + special,
                u: w.u,
                v: w.v,
            });
        }
        for f in &base.faces {
            let [a, b, c] = f.i_wedge.map(u32::from);
            faces.push(([b, a, c], f.material_index as usize));
        }
        materials = base
            .materials
            .iter()
            .map(|m| IrMeshMaterial {
                poly_flags: m.poly_flags,
                texture_ref: texture_ref(base, m.texture_index),
                skin_index: m.texture_index,
            })
            .collect();
    } else {
        // Plain `Mesh`: one wedge per triangle corner, one slot per texture
        // index with the OR of its triangles' flags (UEViewer upgrade path).
        let mut slot_of_texture: HashMap<i32, usize> = HashMap::new();
        for t in &base.tris {
            let slot = *slot_of_texture.entry(t.texture_index).or_insert_with(|| {
                materials.push(IrMeshMaterial {
                    poly_flags: 0,
                    texture_ref: texture_ref(base, t.texture_index),
                    skin_index: t.texture_index,
                });
                materials.len() - 1
            });
            materials[slot].poly_flags |= t.poly_flags;
            let first = corners.len() as u32;
            for k in 0..3 {
                corners.push(Corner {
                    base: t.i_vertex[k] as usize,
                    u: t.uv[k][0],
                    v: t.uv[k][1],
                });
            }
            faces.push(([first + 1, first, first + 2], slot));
        }
    }
    if let Some(c) = corners.iter().find(|c| c.base >= frame_verts) {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "{name}: wedge vertex {} out of range ({frame_verts} per frame)",
                c.base
            ),
        });
    }

    let axes = rotator_axes(base.rot_origin[0], base.rot_origin[1], base.rot_origin[2]);
    let frame_positions = |frame: usize| -> Vec<[f32; 3]> {
        base.verts[frame * frame_verts..(frame + 1) * frame_verts]
            .iter()
            .map(|&w| {
                let raw = decode_packed(w);
                let local = [
                    (raw[0] - base.mesh_origin[0]) * base.mesh_scale[0],
                    (raw[1] - base.mesh_origin[1]) * base.mesh_scale[1],
                    (raw[2] - base.mesh_origin[2]) * base.mesh_scale[2],
                ];
                rotate_by_axes(&axes, local)
            })
            .collect()
    };

    let base_positions = frame_positions(0);
    let normals = smooth_normals(&base_positions, &corners, &faces);

    let mut mesh = IrSkeletalMesh::new(name);
    let mut skeleton = IrSkeleton::new();
    skeleton.add_bone(IrBone::new("root", -1));
    mesh.skeleton = skeleton;
    for c in &corners {
        let mut vertex = IrVertex::new(
            base_positions[c.base],
            [c.u as f32 / 255.0, c.v as f32 / 255.0],
        );
        vertex.normal = normals[c.base];
        vertex.influences.push(IrInfluence {
            bone: 0,
            weight: 1.0,
        });
        mesh.add_vertex(vertex);
    }

    // Indices grouped into one contiguous section per material slot.
    let mut by_slot: Vec<Vec<u32>> = vec![Vec::new(); materials.len()];
    for (tri, slot) in &faces {
        if let Some(run) = by_slot.get_mut(*slot) {
            run.extend_from_slice(tri);
        }
    }
    for (slot, run) in by_slot.into_iter().enumerate() {
        if run.is_empty() {
            continue;
        }
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: run.len() as u32,
        });
        mesh.indices.extend(run);
    }
    mesh.materials = materials;

    for frame in 1..anim_frames {
        let positions = frame_positions(frame);
        let mut target = IrMorphTarget::new(format!("frame_{frame}"));
        target.position_deltas = corners
            .iter()
            .map(|c| {
                let (p, b) = (positions[c.base], base_positions[c.base]);
                [p[0] - b[0], p[1] - b[1], p[2] - b[2]]
            })
            .collect();
        mesh.morph_targets.push(target);
    }

    for seq in &base.anim_seqs {
        let start = seq.start_frame.max(0) as u32;
        let count = seq.num_frames.max(0) as u32;
        if count == 0 || (start + count) as usize > anim_frames {
            continue;
        }
        mesh.morph_sequences.push(IrMorphSequence {
            name: seq.name.clone(),
            start_frame: start,
            num_frames: count,
            rate: seq.rate,
        });
    }

    Ok(mesh)
}

/// The package reference of a mesh texture slot (0 = none).
fn texture_ref(base: &MeshBase, index: i32) -> i32 {
    usize::try_from(index)
        .ok()
        .and_then(|i| base.textures.get(i).copied())
        .unwrap_or(0)
}

/// Decode a packed `FMeshVert` (X:11, Y:11, Z:10, signed, unscaled).
fn decode_packed(word: u32) -> [f32; 3] {
    let w = word as i32;
    [
        ((w << 21) >> 21) as f32,
        ((w << 10) >> 21) as f32,
        (w >> 22) as f32,
    ]
}

/// Area-weighted smooth normals per base vertex, in Unreal space. `faces`
/// are already re-wound for export; in Unreal's left-handed axes the outward
/// normal of such a triangle is `(p2 - p0) x (p1 - p0)`.
fn smooth_normals(
    positions: &[[f32; 3]],
    corners: &[Corner],
    faces: &[([u32; 3], usize)],
) -> Vec<[f32; 3]> {
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    for (tri, _) in faces {
        let idx = tri.map(|c| corners[c as usize].base);
        let [p0, p1, p2] = idx.map(|i| positions[i]);
        let a = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let b = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let n = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        for i in idx {
            for k in 0..3 {
                normals[i][k] += n[k];
            }
        }
    }
    for n in &mut normals {
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        *n = if len > 1e-12 {
            [n[0] / len, n[1] / len, n[2] / len]
        } else {
            [0.0, 0.0, 1.0]
        };
    }
    normals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_vertex_sign_extends_each_field() {
        // X = -1 (11 bits), Y = 3, Z = -2 (10 bits).
        let word = (0x7FFu32) | (3 << 11) | ((0x3FEu32) << 22);
        assert_eq!(decode_packed(word), [-1.0, 3.0, -2.0]);
    }
}
