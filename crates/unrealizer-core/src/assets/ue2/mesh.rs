//! UE2 `USkeletalMesh` deserialization (UEViewer `UnMesh2.h` /
//! `UnMesh2.cpp`): float positions and UVs, `FVertInfluence` skinning, and the
//! embedded reference skeleton. LOD models are parsed structurally but geometry
//! is built from the base mesh (the path UEViewer's `ConvertBaseMesh` uses);
//! soft/rigid section geometry is deferred to a later phase.
//!
//! UE2 stores no X-mirror (that is a UE1-only quirk), and `VTriangle` indices
//! are used in stored order (no wedge swap), so data enters IR as-is.

use std::collections::HashMap;

use crate::assets::common::{export_reader, PkgReader};
use crate::error::{ParseError, Result};
use crate::ir::{
    IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrSkeleton, IrVertex,
};
use crate::package::primitives::FVector;
use crate::package::{ExportEntry, Package};

use super::{
    ensure_count, read_fbox, read_fname_text, read_fsphere, read_lazy_count, read_object_ref,
    skip_fixed, skip_property_list,
};

/// `FMeshWedge` (UE2): a vertex reference with float UVs.
struct RawWedge {
    i_vertex: u16,
    u: f32,
    v: f32,
}

/// `VTriangle`: three wedge indices + material slots + smoothing groups.
struct RawTriangle {
    wedge_index: [u16; 3],
    mat_index: u8,
    _aux_mat_index: u8,
    _smoothing_groups: u32,
}

/// `FVertInfluence`: one (weight, point, bone) influence.
struct RawInfluence {
    weight: f32,
    point_index: u16,
    bone_index: u16,
}

/// `FMeshMaterial`: poly flags + texture index (same as UE1).
struct RawMaterial {
    poly_flags: u32,
    texture_index: i32,
}

struct SkeletalHeader<'a> {
    r: PkgReader<'a>,
    version: i32,
    textures: Vec<i32>,
    placement: crate::ir::mesh::LegacyMeshPlacement,
}

fn read_skeletal_mesh_header<'a>(
    pkg: &'a Package,
    export: &ExportEntry,
    data: &'a [u8],
) -> Result<SkeletalHeader<'a>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_property_list(&mut r, pkg)?;
    let _bounding_box = read_fbox(&mut r)?;
    let _bounding_sphere = read_fsphere(&mut r)?;

    let version = r.read_i32()?;
    let _vertex_count = r.read_i32()?;
    let verts = r.read_array_count()?; // TArray<FMeshVert>
    skip_fixed(&mut r, verts, 4)?;
    let textures = read_object_ref_array(&mut r)?;
    let mesh_scale = r.read_fvector()?;
    let mesh_origin = r.read_fvector()?;
    let rot_origin = r.read_frotator()?;
    let placement = crate::ir::mesh::LegacyMeshPlacement {
        origin: [mesh_origin.x, mesh_origin.y, mesh_origin.z],
        rotation: [rot_origin.pitch, rot_origin.yaw, rot_origin.roll],
        scale: [mesh_scale.x, mesh_scale.y, mesh_scale.z],
    };
    let _face_level = read_u16_array(&mut r)?;
    let lod_faces = r.read_array_count()?;
    skip_fixed(&mut r, lod_faces, 8)?;
    let _collapse_wedge_thus = read_u16_array(&mut r)?;
    let lod_wedges = r.read_array_count()?;
    skip_fixed(&mut r, lod_wedges, 10)?;
    Ok(SkeletalHeader {
        r,
        version,
        textures,
        placement,
    })
}

/// Parse a UE2 `USkeletalMesh` export into IR, returning the mesh and the
/// package index of its referenced `UMeshAnimation` (0 = none).
pub(super) fn parse_skeletal_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(IrSkeletalMesh, i32)> {
    let SkeletalHeader {
        mut r,
        version,
        textures,
        placement,
    } = read_skeletal_mesh_header(pkg, export, data)?;
    let materials = read_materials(&mut r)?;
    let _mesh_scale_max = r.read_f32()?;
    let _lod_hysteresis = r.read_f32()?;
    let _lod_strength = r.read_f32()?;
    let _lod_min_verts = r.read_i32()?;
    let _lod_morph = r.read_f32()?;
    let _lod_z_displace = r.read_f32()?;
    if version >= 3 {
        // Impostor fields.
        let _has_impostor = r.read_i32()?;
        let _sprite_material = read_object_ref(&mut r)?;
        let _imp_location = r.read_fvector()?;
        let _imp_rotation = r.read_frotator()?;
        let _imp_scale = r.read_fvector()?;
        let _imp_color = r.read_fcolor()?;
        let _imp_space_mode = r.read_i32()?;
        let _imp_draw_mode = r.read_i32()?;
        let _imp_light_mode = r.read_i32()?;
    }
    if version >= 4 {
        let _skin_tesselation_factor = r.read_f32()?;
    }

    // USkeletalMesh fields.
    let _points2 = read_fvector_array(&mut r)?; // TArray<FVector> (Version 1 only)
    let skeleton = read_ref_skeleton(&mut r, pkg)?;
    let animation_ref = read_object_ref(&mut r)?;
    let _skeletal_depth = r.read_i32()?;
    let _weight_indices = read_weight_indices(&mut r)?;
    let _bone_influences = read_legacy_bone_influences(&mut r)?;
    let _attach_aliases = read_fname_array(&mut r, pkg)?;
    let _attach_bone_names = read_fname_array(&mut r, pkg)?;
    let attach_coords = r.read_array_count()?;
    skip_fixed(&mut r, attach_coords, 48)?; // FCoords = 4 * FVector

    let mut mesh = if version <= 1 {
        // Legacy (Version <= 1) layout: geometry is rebuilt from Points2 +
        // ULodMesh Wedges/Faces + legacy weight indices. Rare (early UE2 beta);
        // deferred like the collision tail.
        return Err(ParseError::Unsupported(
            "UE2 SkeletalMesh Version <= 1 (legacy layout) is not yet supported".to_string(),
        ));
    } else {
        // UC2 (UE2X) adds one int before the LOD models from version 136.
        if r.pkg().header.uses_int32_indices() && r.version >= 136 {
            let _f338 = r.read_i32()?;
        }
        // Modern layout: LODModels, then the base mesh TLazyArrays.
        read_lod_models(&mut r)?;
        let _f224 = read_object_ref(&mut r)?;
        let points = read_fvector_tlazy(&mut r)?;
        let wedges = read_wedges_tlazy(&mut r)?;
        let triangles = read_triangles_tlazy(&mut r)?;
        let influences = read_influences_tlazy(&mut r)?;
        let _collapse_wedge = read_u16_tlazy(&mut r)?;
        let _f1c8 = read_u16_tlazy(&mut r)?;

        build_mesh(
            export, skeleton, points, wedges, triangles, influences, materials, textures,
        )
    };

    // Deferred collision/physics tail (AuthKey, KarmaProps, BoundingSpheres,
    // BoundingBoxes, f32C, CollisionMesh and game-specific extras). These are
    // the last fields in the export, so skip to the end (UEViewer drops them
    // for unknown games the same way).
    if r.version >= 120 {
        let _auth_key = r.read_u32()?;
    }
    skip_to_export_end(&mut r)?;

    mesh.legacy_placement = Some(placement);
    Ok((mesh, animation_ref))
}

// ---------------------------------------------------------------------------
// Array readers
// ---------------------------------------------------------------------------

fn read_object_ref_array(r: &mut PkgReader<'_>) -> Result<Vec<i32>> {
    let count = ensure_count(r.read_array_count()?, "textures")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_object_ref(r)?);
    }
    Ok(out)
}

fn read_u16_array(r: &mut PkgReader<'_>) -> Result<Vec<u16>> {
    let count = ensure_count(r.read_array_count()?, "u16 array")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_u16()?);
    }
    Ok(out)
}

fn read_fvector_array(r: &mut PkgReader<'_>) -> Result<Vec<FVector>> {
    let count = ensure_count(r.read_array_count()?, "points")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_fvector()?);
    }
    Ok(out)
}

fn read_fname_array(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<String>> {
    let count = ensure_count(r.read_array_count()?, "names")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_fname_text(r, pkg)?);
    }
    Ok(out)
}

fn read_fvector_tlazy(r: &mut PkgReader<'_>) -> Result<Vec<FVector>> {
    let count = ensure_count(read_lazy_count(r)?, "points")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_fvector()?);
    }
    Ok(out)
}

fn read_wedges_tlazy(r: &mut PkgReader<'_>) -> Result<Vec<RawWedge>> {
    let count = ensure_count(read_lazy_count(r)?, "wedges")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawWedge {
            i_vertex: r.read_u16()?,
            u: r.read_f32()?,
            v: r.read_f32()?,
        });
    }
    Ok(out)
}

fn read_triangles_tlazy(r: &mut PkgReader<'_>) -> Result<Vec<RawTriangle>> {
    let count = ensure_count(read_lazy_count(r)?, "triangles")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawTriangle {
            wedge_index: [r.read_u16()?, r.read_u16()?, r.read_u16()?],
            mat_index: r.read_u8()?,
            _aux_mat_index: r.read_u8()?,
            _smoothing_groups: r.read_u32()?,
        });
    }
    Ok(out)
}

fn read_influences_tlazy(r: &mut PkgReader<'_>) -> Result<Vec<RawInfluence>> {
    let count = ensure_count(read_lazy_count(r)?, "influences")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawInfluence {
            weight: r.read_f32()?,
            point_index: r.read_u16()?,
            bone_index: r.read_u16()?,
        });
    }
    Ok(out)
}

fn read_u16_tlazy(r: &mut PkgReader<'_>) -> Result<Vec<u16>> {
    let count = ensure_count(read_lazy_count(r)?, "u16 array")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_u16()?);
    }
    Ok(out)
}

/// Return `(texture_count, vec![(file_offset_of_texture_index, poly_flags, texture_index)])`
/// for a UE2 `USkeletalMesh` export (used to patch `ucc make`'s zeroed
/// `FMeshMaterial.TextureIndex` values back to `0..N-1`).
pub(super) fn skeletal_mesh_material_offsets(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(usize, Vec<(usize, u32, i32)>)> {
    let SkeletalHeader {
        mut r, textures, ..
    } = read_skeletal_mesh_header(pkg, export, data)?;

    let base = export.serial_offset.max(0) as usize;
    let count = ensure_count(r.read_array_count()?, "materials")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let poly_flags = r.read_u32()?;
        let tex_idx_offset = base + r.position() as usize;
        let texture_index = r.read_i32()?;
        out.push((tex_idx_offset, poly_flags, texture_index));
    }
    Ok((textures.len(), out))
}

fn read_materials(r: &mut PkgReader<'_>) -> Result<Vec<RawMaterial>> {
    let count = ensure_count(r.read_array_count()?, "materials")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawMaterial {
            poly_flags: r.read_u32()?,
            texture_index: r.read_i32()?,
        });
    }
    Ok(out)
}

/// `VWeightIndex`: legacy per-influence-count vertex grouping (usually empty).
fn read_weight_indices(r: &mut PkgReader<'_>) -> Result<()> {
    let count = ensure_count(r.read_array_count()?, "weight indices")?;
    for _ in 0..count {
        let vertices = ensure_count(r.read_array_count()?, "weight index vertices")?;
        skip_fixed(r, vertices as i32, 2)?;
        let _start_bone_inf = r.read_i32()?;
    }
    Ok(())
}

/// `VBoneInfluence`: legacy (weight, bone) pairs (usually empty).
fn read_legacy_bone_influences(r: &mut PkgReader<'_>) -> Result<()> {
    let count = ensure_count(r.read_array_count()?, "bone influences")?;
    skip_fixed(r, count as i32, 4)?; // uint16 BoneWeight + uint16 BoneIndex
    Ok(())
}

// ---------------------------------------------------------------------------
// Skeleton and LOD model parsing
// ---------------------------------------------------------------------------

/// `FMeshBone` (UE1-3): name, flags, `VJointPos` (orientation + position +
/// length + size), then NumChildren and ParentIndex. UE2 does not X-mirror.
fn read_ref_skeleton(r: &mut PkgReader<'_>, pkg: &Package) -> Result<IrSkeleton> {
    let count = ensure_count(r.read_array_count()?, "ref skeleton")?;
    let mut skeleton = IrSkeleton::new();
    for i in 0..count {
        let name = read_fname_text(r, pkg)?;
        let _flags = r.read_u32()?;
        let orientation = r.read_fquat()?;
        let position = r.read_fvector()?;
        let _length = r.read_f32()?;
        let _size = r.read_fvector()?;
        let _num_children = r.read_i32()?;
        let parent_index = r.read_i32()?;

        // Root bone is index 0 with a self-referencing ParentIndex.
        let parent = if i == 0 { -1 } else { parent_index };
        let mut bone = IrBone::new(name, parent);
        bone.bind_translation = [position.x, position.y, position.z];
        bone.bind_rotation = [orientation.x, orientation.y, orientation.z, orientation.w];
        skeleton.add_bone(bone);
    }
    Ok(skeleton)
}

/// Consume one `FStaticLODModel`. Geometry is deferred; the byte layout is
/// still parsed exactly so packages with LODs do not misalign the reader.
fn read_lod_models(r: &mut PkgReader<'_>) -> Result<()> {
    let count = ensure_count(r.read_array_count()?, "LOD models")?;
    for _ in 0..count {
        let skinning = r.read_array_count()?;
        skip_fixed(r, skinning, 4)?; // TArray<uint32> SkinningData
        let skin_points = r.read_array_count()?;
        skip_fixed(r, skin_points, 16)?; // FSkinPoint = FVector + FMeshNorm(uint32)
        let _num_soft_wedges = r.read_i32()?;
        let soft = r.read_array_count()?;
        skip_fixed(r, soft, 18)?; // FSkelMeshSection = 9 * uint16
        let rigid = r.read_array_count()?;
        skip_fixed(r, rigid, 18)?;
        skip_raw_index_buffer(r)?; // SoftIndices
        skip_raw_index_buffer(r)?; // RigidIndices
                                   // FSkinVertexStream: Revision, f18, f1C, Verts.
        let _revision = r.read_i32()?;
        let _f18 = r.read_i32()?;
        let _f1c = r.read_i32()?;
        let verts = r.read_array_count()?;
        skip_fixed(r, verts, 32)?; // FAnimMeshVertex = Pos + Norm + UV(float)
                                   // TLazyArrays.
        let inf = read_lazy_count(r)?;
        skip_fixed(r, inf, 8)?; // FVertInfluence
        let wedges = read_lazy_count(r)?;
        skip_fixed(r, wedges, 10)?; // FMeshWedge
        let faces = read_lazy_count(r)?;
        skip_fixed(r, faces, 8)?; // FMeshFace
        let points = read_lazy_count(r)?;
        skip_fixed(r, points, 12)?; // FVector
        let _lod_distance_factor = r.read_f32()?;
        let _lod_hysteresis = r.read_f32()?;
        let _num_shared_verts = r.read_i32()?;
        let _lod_max_influences = r.read_i32()?;
        let _f114 = r.read_i32()?;
        let _f118 = r.read_i32()?;
        if r.pkg().header.uses_int32_indices() {
            skip_uc2_lod_tail(r)?;
        }
    }
    Ok(())
}

/// UC2 (UE2X) extends `FStaticLODModel` with Xbox render data (UEViewer
/// `UnMesh2.h`, `FUC2Unk1`/`FUC2Unk2`). Licensee 1 packs it into shorts and
/// bytes; licensee 0 stores every component as an int.
fn skip_uc2_lod_tail(r: &mut PkgReader<'_>) -> Result<()> {
    let packed = r.pkg().header.licensee_version == 1;
    if r.version >= 136 {
        skip_fixed(r, 1, 36)?; // three FVectors
    }
    if r.version >= 127 {
        let sections = ensure_count(r.read_array_count()?, "uc2 lod sections")?;
        skip_fixed(r, sections as i32, 18)?; // FSkelMeshSection
        let shorts = ensure_count(r.read_array_count()?, "uc2 lod shorts")?;
        skip_fixed(r, shorts as i32, 2)?;
        let _f_bc = r.read_i32()?;
        skip_fixed(r, 1, 12)?; // f14, f18, f1C
        let in_gpu_memory = if packed { r.read_i32()? != 0 } else { false };
        if !in_gpu_memory {
            let verts = ensure_count(r.read_array_count()?, "uc2 lod verts")?;
            // Position, normal, two shorts and eight bytes (licensee 1), or
            // 3 + 3 + 1 + 1 + 8 ints (licensee 0).
            skip_fixed(r, verts as i32, if packed { 22 } else { 64 })?;
        }
        if r.version >= 128 {
            let groups = ensure_count(r.read_array_count()?, "uc2 lod groups")?;
            for _ in 0..groups {
                let _f0 = r.read_u16()?;
                let n = ensure_count(r.read_array_count()?, "uc2 lod group items")?;
                skip_fixed(r, n as i32, 2)?;
            }
        }
    }
    Ok(())
}

fn skip_raw_index_buffer(r: &mut PkgReader<'_>) -> Result<()> {
    let count = r.read_array_count()?;
    skip_fixed(r, count, 2)?; // TArray<uint16>
    let _revision = r.read_i32()?;
    Ok(())
}

// ---------------------------------------------------------------------------
// IR building
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn build_mesh(
    export: &ExportEntry,
    skeleton: IrSkeleton,
    points: Vec<FVector>,
    wedges: Vec<RawWedge>,
    triangles: Vec<RawTriangle>,
    influences: Vec<RawInfluence>,
    materials: Vec<RawMaterial>,
    textures: Vec<i32>,
) -> IrSkeletalMesh {
    // Group influences by point index, highest weight first (IR keeps up to 8).
    let mut per_point: Vec<Vec<IrInfluence>> = vec![Vec::new(); points.len()];
    for inf in &influences {
        if let Some(list) = per_point.get_mut(inf.point_index as usize) {
            list.push(IrInfluence {
                bone: inf.bone_index as u32,
                weight: inf.weight,
            });
        }
    }
    for list in &mut per_point {
        list.sort_by(|a, b| {
            b.weight
                .partial_cmp(&a.weight)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        list.truncate(8);
    }

    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());
    mesh.skeleton = skeleton;

    // One render vertex per wedge.
    for w in &wedges {
        let p = points
            .get(w.i_vertex as usize)
            .map(|p| [p.x, p.y, p.z])
            .unwrap_or([0.0, 0.0, 0.0]);
        let mut vertex = IrVertex::new(p, [w.u, w.v]);
        if let Some(list) = per_point.get(w.i_vertex as usize) {
            vertex.influences = list.clone();
        }
        mesh.add_vertex(vertex);
    }

    // Indices in stored order (no mirror swap for UE2), grouped by material.
    let mut by_material: HashMap<u8, Vec<u32>> = HashMap::new();
    let mut order: Vec<u8> = Vec::new();
    for tri in &triangles {
        let slot = by_material.entry(tri.mat_index).or_insert_with(|| {
            order.push(tri.mat_index);
            Vec::new()
        });
        slot.push(tri.wedge_index[0] as u32);
        slot.push(tri.wedge_index[1] as u32);
        slot.push(tri.wedge_index[2] as u32);
    }
    let mut indices = Vec::new();
    for mat in order {
        let run = by_material.remove(&mat).unwrap_or_default();
        let first = indices.len() as u32;
        let count = run.len() as u32;
        indices.extend(run);
        mesh.sections.push(IrMeshSection {
            material_index: mat as i32,
            first_index: first,
            index_count: count,
        });
    }
    mesh.indices = indices;

    mesh.materials = materials
        .iter()
        .map(|m| IrMeshMaterial {
            poly_flags: m.poly_flags,
            texture_ref: textures.get(m.texture_index as usize).copied().unwrap_or(0),
            skin_index: m.texture_index,
        })
        .collect();

    mesh
}

/// Skip everything after the last parsed field to the end of the export. The
/// reader is bounded to the export's own byte slice, so this is simply a seek
/// to the slice end (consuming the deferred collision/physics tail).
fn skip_to_export_end(r: &mut PkgReader<'_>) -> Result<()> {
    r.seek(r.len() as u64)
}
