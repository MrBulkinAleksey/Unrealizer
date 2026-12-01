//! UE1 `USkeletalMesh` deserialization (`SerializeSkelMesh1`, UEViewer
//! `UnMesh1.cpp`): packed int16 vertices, byte UVs, one weight per vertex, and
//! the embedded reference skeleton. Applies the UE1 X-mirror at the boundary.

use std::collections::HashMap;

use crate::assets::common::{export_reader, PkgReader};
use crate::error::{ParseError, Result};
use crate::ir::{
    IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrSkeleton, IrVertex,
};
use crate::package::{ExportEntry, Package};

use super::{
    ensure_count, read_fbox, read_fname_text, read_fsphere, read_lazy_count, read_object_ref,
    skip_fixed, skip_property_list,
};

/// `FMeshWedge1`: a vertex reference with byte UVs.
pub(super) struct RawWedge {
    pub i_vertex: u16,
    pub u: u8,
    pub v: u8,
}

/// `FMeshFace`: three wedge indices + material slot.
pub(super) struct RawFace {
    pub i_wedge: [u16; 3],
    pub material_index: u16,
}

/// `FMeshMaterial`: poly flags + texture index.
pub(super) struct RawMaterial {
    pub poly_flags: u32,
    pub texture_index: i32,
}

/// `VBoneInfIndex`: per-bone weight grouping.
struct RawBoneInfIndex {
    weight_index: u16,
    number: u16,
    _detail_a: u16,
    _detail_b: u16,
}

/// `VBoneInfluence1`: one vertex/weight pair.
struct RawBoneInfluence {
    point_index: u16,
    bone_weight: u16,
}

/// Parse a UE1 `USkeletalMesh` export into IR, returning the mesh and the
/// package index of its referenced `UMeshAnimation` (0 = none).
pub(super) fn parse_skeletal_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(IrSkeletalMesh, i32)> {
    let mut r = export_reader(pkg, export, data)?;
    let base = read_mesh_base(&mut r, pkg, true)?;
    let textures = base.textures;
    let faces = base.faces;
    let wedges = base.wedges;
    let materials = base.materials;
    let special_verts = base.special_verts;

    // USkeletalMesh extras.
    let wedge2_count = r.read_array_count()?;
    skip_fixed(&mut r, wedge2_count, 10)?; // FMeshWedge = u16 + 2 * f32 (discarded)
    let points_count = ensure_count(r.read_array_count()?, "points")?;
    let mut points = Vec::with_capacity(points_count);
    for _ in 0..points_count {
        points.push(r.read_fvector()?);
    }
    let bones = read_ref_skeleton(&mut r, pkg)?;
    let bone_weight_idx = read_bone_inf_index_array(&mut r)?;
    let bone_weights = read_bone_influence_array(&mut r)?;
    let points2 = r.read_array_count()?;
    skip_fixed(&mut r, points2, 12)?;
    let _skeletal_depth = r.read_i32()?;
    let animation_ref = read_object_ref(&mut r)?;
    let _weapon_bone_index = r.read_i32()?;
    skip_fixed(&mut r, 1, 48)?; // WeaponAdjust FCoords = 4 * FVector

    // X-mirror points at the reader boundary.
    for p in &mut points {
        p.x = -p.x;
    }

    let skeleton = build_skeleton(bones)?;
    let influences = build_influences(&bone_weight_idx, &bone_weights, points.len())?;

    // One render vertex per wedge (UEViewer ConvertWedges).
    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());
    mesh.skeleton = skeleton;
    for w in &wedges {
        let point_index = w.i_vertex as usize + special_verts as usize;
        let p = points.get(point_index).copied().unwrap_or_default();
        let mut vertex = IrVertex::new([p.x, p.y, p.z], [w.u as f32 / 255.0, w.v as f32 / 255.0]);
        if let Some(infs) = influences.get(point_index) {
            for &(bone, weight) in infs {
                vertex.influences.push(IrInfluence {
                    bone: bone as u32,
                    weight,
                });
            }
        }
        mesh.add_vertex(vertex);
    }

    // Indices + sections grouped by material slot (mirror flips wedge[0]/[1]).
    let mut by_material: HashMap<u16, Vec<u32>> = HashMap::new();
    let mut order: Vec<u16> = Vec::new();
    for face in &faces {
        let slot = by_material.entry(face.material_index).or_insert_with(|| {
            order.push(face.material_index);
            Vec::new()
        });
        slot.push(face.i_wedge[1] as u32);
        slot.push(face.i_wedge[0] as u32);
        slot.push(face.i_wedge[2] as u32);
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

    Ok((mesh, animation_ref))
}

/// `FMeshTri` (old `UMesh` triangles): vertex indices, byte UVs, flags,
/// texture slot.
pub(super) struct RawTri {
    pub i_vertex: [u16; 3],
    pub uv: [[u8; 2]; 3],
    pub poly_flags: u32,
    pub texture_index: i32,
}

/// `FMeshAnimSeq`: a named run of mesh frames.
pub(super) struct RawAnimSeq {
    pub name: String,
    pub start_frame: i32,
    pub num_frames: i32,
    pub rate: f32,
}

/// The `UMesh` (+ optional `ULodMesh`) fields shared by UE1 `Mesh`,
/// `LodMesh` and `SkeletalMesh` exports (UEViewer `SerializeLodMesh1`,
/// SurrealEngine `UMesh::Load` / `ULodMesh::Load`).
pub(super) struct MeshBase {
    /// Packed `FMeshVert` words (X:11, Y:11, Z:10 signed), `anim_frames *
    /// frame_verts` of them.
    pub verts: Vec<u32>,
    pub tris: Vec<RawTri>,
    pub anim_seqs: Vec<RawAnimSeq>,
    pub textures: Vec<i32>,
    pub frame_verts: i32,
    pub anim_frames: i32,
    pub mesh_scale: [f32; 3],
    pub mesh_origin: [f32; 3],
    pub rot_origin: [i32; 3],
    /// `ULodMesh` only (empty for plain `Mesh`).
    pub faces: Vec<RawFace>,
    pub wedges: Vec<RawWedge>,
    pub materials: Vec<RawMaterial>,
    pub special_verts: i32,
}

/// Read `UObject` + `UPrimitive` + `UMesh`, and the `ULodMesh` tail when
/// `lod` is set, leaving the reader at the first subclass field. Applies
/// `RemapAnimVerts` so `verts` is always `anim_frames * frame_verts` long.
pub(super) fn read_mesh_base(r: &mut PkgReader<'_>, pkg: &Package, lod: bool) -> Result<MeshBase> {
    // UObject::Serialize: script-property tag list.
    skip_property_list(r, pkg)?;
    // UPrimitive::Serialize: bounding box + sphere.
    let _bounding_box = read_fbox(r)?;
    let _bounding_sphere = read_fsphere(r)?;

    let vert_count = ensure_count(read_lazy_count(r)?, "verts")?;
    let mut verts = Vec::with_capacity(vert_count);
    for _ in 0..vert_count {
        verts.push(r.read_u32()?);
    }
    let tri_count = ensure_count(read_lazy_count(r)?, "tris")?;
    let mut tris = Vec::with_capacity(tri_count);
    for _ in 0..tri_count {
        let i_vertex = [r.read_u16()?, r.read_u16()?, r.read_u16()?];
        let mut uv = [[0u8; 2]; 3];
        for corner in &mut uv {
            *corner = [r.read_u8()?, r.read_u8()?];
        }
        tris.push(RawTri {
            i_vertex,
            uv,
            poly_flags: r.read_u32()?,
            texture_index: r.read_i32()?,
        });
    }
    let anim_seqs = read_anim_seqs(r, pkg)?;
    let connects = read_lazy_count(r)?;
    skip_fixed(r, connects, 8)?; // FMeshVertConnect = 2 * i32

    // UPrimitive fields serialized again.
    let _bounding_box2 = read_fbox(r)?;
    let _bounding_sphere2 = read_fsphere(r)?;

    let vert_links = read_lazy_count(r)?;
    skip_fixed(r, vert_links, 4)?;
    let textures = read_object_ref_array(r)?;

    let boxes = r.read_array_count()?;
    skip_fixed(r, boxes, 25)?; // FBox = 2 * FVector + byte
    let spheres = r.read_array_count()?;
    let sphere_size = if r.version > 61 { 16 } else { 12 };
    skip_fixed(r, spheres, sphere_size)?; // FSphere = FVector (+ float)

    let frame_verts = r.read_i32()?;
    let anim_frames = r.read_i32()?;
    let _and_flags = r.read_u32()?;
    let _or_flags = r.read_u32()?;
    let s = r.read_fvector()?;
    let o = r.read_fvector()?;
    let rot = r.read_frotator()?;
    let _cur_poly = r.read_i32()?;
    let _cur_vertex = r.read_i32()?;

    // Texture LOD (version 65 scalar, 66+ array).
    if r.version == 65 {
        let _lod = r.read_f32()?;
    } else if r.version >= 66 {
        let lod_count = r.read_array_count()?;
        skip_fixed(r, lod_count, 4)?;
    }

    let mut base = MeshBase {
        verts,
        tris,
        anim_seqs,
        textures,
        frame_verts,
        anim_frames,
        mesh_scale: [s.x, s.y, s.z],
        mesh_origin: [o.x, o.y, o.z],
        rot_origin: [rot.pitch, rot.yaw, rot.roll],
        faces: Vec::new(),
        wedges: Vec::new(),
        materials: Vec::new(),
        special_verts: 0,
    };
    if !lod {
        return Ok(base);
    }

    // ULodMesh fields.
    let _collapse_point_thus = read_u16_array(r)?;
    let _face_level = read_u16_array(r)?;
    base.faces = read_faces(r)?;
    let _collapse_wedge_thus = read_u16_array(r)?;
    base.wedges = read_wedges(r)?;
    base.materials = read_materials(r)?;
    let _special_faces = read_faces(r)?;
    let _model_verts = r.read_i32()?;
    base.special_verts = r.read_i32()?;
    let _mesh_scale_max = r.read_f32()?;
    let _lod_hysteresis = r.read_f32()?;
    let _lod_strength = r.read_f32()?;
    let _lod_min_verts = r.read_i32()?;
    let _lod_morph = r.read_f32()?;
    let _lod_z_displace = r.read_f32()?;
    let remap_anim_verts = read_u16_array(r)?;
    let old_frame_verts = r.read_i32()?;

    // RemapAnimVerts: frames were stored with `old_frame_verts` per frame and
    // need reordering into `frame_verts` per frame (UEViewer RemapVerts).
    if !remap_anim_verts.is_empty() && !base.verts.is_empty() {
        let frame_verts = base.frame_verts.max(0) as usize;
        let old = old_frame_verts.max(0) as usize;
        let mut remapped = Vec::with_capacity(frame_verts * base.anim_frames.max(0) as usize);
        for frame in 0..base.anim_frames.max(0) as usize {
            for k in 0..frame_verts {
                let src = frame * old + *remap_anim_verts.get(k).unwrap_or(&0) as usize;
                remapped.push(*base.verts.get(src).ok_or_else(|| ParseError::InvalidData {
                    offset: r.pos(),
                    message: format!("RemapAnimVerts index {src} out of range"),
                })?);
            }
        }
        base.verts = remapped;
    }

    if lod
        && base.verts.is_empty()
        && base.faces.is_empty()
        && base.frame_verts > 0
        && base.anim_frames > 0
        && r.remaining() > 0
    {
        read_dreamcast_lod_tail(r, &mut base)?;
    }

    Ok(base)
}

/// Sign-extend the low `bits` of `val` into `i32`.
fn sbits(val: u32, bits: u32) -> i32 {
    let mask = (1u32 << bits) - 1;
    let sign = 1u32 << (bits - 1);
    let masked = val & mask;
    if masked & sign != 0 {
        masked as i32 - (1i32 << bits)
    } else {
        masked as i32
    }
}

/// Secret Level's UT99 Dreamcast `ULodMesh` tail: triangle strips, delta/bit-15
/// compressed frame vertices, per-frame offsets, and strip corner UVs.
fn read_dreamcast_lod_tail(r: &mut PkgReader<'_>, base: &mut MeshBase) -> Result<()> {
    let frame_verts = base.frame_verts as usize;
    let anim_frames = base.anim_frames as usize;
    let total_verts = frame_verts
        .checked_mul(anim_frames)
        .filter(|&n| n <= 1_000_000)
        .ok_or_else(|| ParseError::InvalidData {
            offset: r.pos(),
            message: format!("implausible Dreamcast LodMesh size ({frame_verts}x{anim_frames})"),
        })?;

    let strip_count = ensure_count(r.read_array_count()?, "dc strips")?;
    let mut strips = Vec::with_capacity(strip_count.min(65_536));
    for _ in 0..strip_count {
        let mat_idx = r.read_u16()?;
        let _flags = r.read_u16()?;
        let first_index = r.read_u16()?;
        let count = r.read_u16()?;
        strips.push((mat_idx, first_index, count));
    }

    let index_count = ensure_count(r.read_array_count()?, "dc strip indices")?;
    let mut strip_indices = Vec::with_capacity(index_count.min(65_536));
    for _ in 0..index_count {
        strip_indices.push(r.read_u16()?);
    }

    let cvert_count = ensure_count(r.read_array_count()?, "dc compressed verts")?;
    let mut compressed_verts = Vec::with_capacity(cvert_count.min(65_536));
    for _ in 0..cvert_count {
        compressed_verts.push(r.read_u16()?);
    }

    let offset_count = ensure_count(r.read_array_count()?, "dc frame offsets")?;
    if offset_count != anim_frames {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!(
                "Dreamcast LodMesh has {offset_count} frame offsets, expected {anim_frames}"
            ),
        });
    }
    let mut frame_offsets = Vec::with_capacity(offset_count.min(65_536));
    for _ in 0..offset_count {
        frame_offsets.push(r.read_u32()? as usize);
    }

    let uv_count = ensure_count(r.read_array_count()?, "dc strip uvs")?;
    if uv_count != strip_indices.len() {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!(
                "Dreamcast LodMesh has {uv_count} strip UVs, expected {}",
                strip_indices.len()
            ),
        });
    }
    let mut strip_uvs = Vec::with_capacity(uv_count.min(65_536));
    for _ in 0..uv_count {
        strip_uvs.push([r.read_u8()?, r.read_u8()?]);
    }

    let mut verts = Vec::with_capacity(total_verts.min(262_144));
    for f in 0..anim_frames {
        let start = frame_offsets[f];
        let end = frame_offsets
            .get(f + 1)
            .copied()
            .unwrap_or(compressed_verts.len());
        let seg = compressed_verts
            .get(start..end)
            .ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: format!(
                    "Dreamcast frame {f} slice {start}..{end} out of range ({})",
                    compressed_verts.len()
                ),
            })?;
        let mut i = 0usize;
        let mut prev = (0i32, 0i32, 0i32);
        for _ in 0..frame_verts {
            let w0 = *seg.get(i).ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: format!("Dreamcast frame {f} ended early at {i}"),
            })?;
            let cur = if w0 & 0x8000 != 0 {
                let dx = sbits(((w0 >> 10) & 0x1F) as u32, 5);
                let dy = sbits(((w0 >> 5) & 0x1F) as u32, 5);
                let dz = sbits((w0 & 0x1F) as u32, 5);
                i += 1;
                (prev.0 + dx, prev.1 + dy, prev.2 + dz)
            } else {
                let w1 = *seg.get(i + 1).ok_or_else(|| ParseError::InvalidData {
                    offset: r.pos(),
                    message: format!("Dreamcast frame {f} truncated 31-bit vertex at {i}"),
                })?;
                let val = ((w0 as u32) << 16) | (w1 as u32);
                let x = sbits((val >> 21) & 0x3FF, 10) * 2;
                let y = sbits((val >> 10) & 0x7FF, 11);
                let z = sbits(val & 0x3FF, 10);
                i += 2;
                (x, y, z)
            };
            prev = cur;
            let packed = ((cur.0 as u32) & 0x7FF)
                | (((cur.1 as u32) & 0x7FF) << 11)
                | (((cur.2 as u32) & 0x3FF) << 22);
            verts.push(packed);
        }
    }

    let mut wedge_map: HashMap<(u16, u8, u8), u16> = HashMap::new();
    let mut wedges = Vec::new();
    let mut corner_wedges = Vec::with_capacity(strip_indices.len());
    for (&vi, &[u, v]) in strip_indices.iter().zip(strip_uvs.iter()) {
        if vi as usize >= frame_verts {
            return Err(ParseError::InvalidData {
                offset: r.pos(),
                message: format!("Dreamcast strip vertex index {vi} out of range ({frame_verts})"),
            });
        }
        let wedge_id = match wedge_map.get(&(vi, u, v)) {
            Some(&id) => id,
            None => {
                let id = u16::try_from(wedges.len()).map_err(|_| ParseError::InvalidData {
                    offset: r.pos(),
                    message: "Dreamcast LodMesh exceeds 65535 unique wedges".into(),
                })?;
                wedge_map.insert((vi, u, v), id);
                wedges.push(RawWedge { i_vertex: vi, u, v });
                id
            }
        };
        corner_wedges.push(wedge_id);
    }

    let mut faces = Vec::new();
    for (mat_idx, first_index, count) in strips {
        let first = first_index as usize;
        let len = count as usize;
        let end = first
            .checked_add(len)
            .ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: "Dreamcast strip span overflows usize".into(),
            })?;
        if end > corner_wedges.len() {
            return Err(ParseError::InvalidData {
                offset: r.pos(),
                message: format!(
                    "Dreamcast strip span {first}..{end} out of range ({})",
                    corner_wedges.len()
                ),
            });
        }
        for k in 0..len.saturating_sub(2) {
            let a = corner_wedges[first + k];
            let b = corner_wedges[first + k + 1];
            let c = corner_wedges[first + k + 2];
            if a == b || b == c || a == c {
                continue;
            }
            let i_wedge = if k % 2 == 0 { [a, b, c] } else { [a, c, b] };
            faces.push(RawFace {
                i_wedge,
                material_index: mat_idx,
            });
        }
    }

    base.verts = verts;
    base.wedges = wedges;
    base.faces = faces;
    // Dreamcast strip indices already address 0..FrameVerts directly (including
    // any leading SpecialVerts weapon-triangle slots).
    base.special_verts = 0;
    Ok(())
}

fn read_anim_seqs(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<RawAnimSeq>> {
    let count = ensure_count(r.read_array_count()?, "anim seqs")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_fname_text(r, pkg)?;
        let _group = read_fname_text(r, pkg)?; // UE1 stores a single group FName
        let start_frame = r.read_i32()?;
        let num_frames = r.read_i32()?;
        let notify_count = ensure_count(r.read_array_count()?, "notifies")?;
        for _ in 0..notify_count {
            let _time = r.read_f32()?;
            let _function = read_fname_text(r, pkg)?;
        }
        let rate = r.read_f32()?;
        out.push(RawAnimSeq {
            name,
            start_frame,
            num_frames,
            rate,
        });
    }
    Ok(out)
}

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

fn read_faces(r: &mut PkgReader<'_>) -> Result<Vec<RawFace>> {
    let count = ensure_count(r.read_array_count()?, "faces")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawFace {
            i_wedge: [r.read_u16()?, r.read_u16()?, r.read_u16()?],
            material_index: r.read_u16()?,
        });
    }
    Ok(out)
}

fn read_wedges(r: &mut PkgReader<'_>) -> Result<Vec<RawWedge>> {
    let count = ensure_count(r.read_array_count()?, "wedges")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawWedge {
            i_vertex: r.read_u16()?,
            u: r.read_u8()?,
            v: r.read_u8()?,
        });
    }
    Ok(out)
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

fn read_ref_skeleton(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<IrBone>> {
    let count = ensure_count(r.read_array_count()?, "ref skeleton")?;
    let mut bones = Vec::with_capacity(count);
    for i in 0..count {
        let name = read_fname_text(r, pkg)?;
        let _flags = r.read_u32()?;
        // VJointPos: orientation + position + length + size.
        let mut orientation = r.read_fquat()?;
        let mut position = r.read_fvector()?;
        let _length = r.read_f32()?;
        let _size = r.read_fvector()?;
        let _num_children = r.read_i32()?;
        let parent_index = r.read_i32()?;

        // X-mirror (UEViewer: Position.X, Orientation.X and W are negated).
        position.x = -position.x;
        orientation.x = -orientation.x;
        orientation.w = -orientation.w;

        // UE1 root bone is index 0 with ParentIndex == 0 (self-reference).
        let parent = if i == 0 { -1 } else { parent_index };
        let mut bone = IrBone::new(name, parent);
        bone.bind_translation = [position.x, position.y, position.z];
        bone.bind_rotation = [orientation.x, orientation.y, orientation.z, orientation.w];
        bones.push(bone);
    }
    Ok(bones)
}

fn read_bone_inf_index_array(r: &mut PkgReader<'_>) -> Result<Vec<RawBoneInfIndex>> {
    let count = ensure_count(r.read_array_count()?, "bone inf index")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawBoneInfIndex {
            weight_index: r.read_u16()?,
            number: r.read_u16()?,
            _detail_a: r.read_u16()?,
            _detail_b: r.read_u16()?,
        });
    }
    Ok(out)
}

fn read_bone_influence_array(r: &mut PkgReader<'_>) -> Result<Vec<RawBoneInfluence>> {
    let count = ensure_count(r.read_array_count()?, "bone influences")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(RawBoneInfluence {
            point_index: r.read_u16()?,
            bone_weight: r.read_u16()?,
        });
    }
    Ok(out)
}

fn build_skeleton(bones: Vec<IrBone>) -> Result<IrSkeleton> {
    let mut skeleton = IrSkeleton::new();
    for bone in bones {
        skeleton.add_bone(bone);
    }
    Ok(skeleton)
}

/// Expand the per-bone `VBoneInfIndex` groupings into all `(bone, weight)`
/// influences per point.
fn build_influences(
    idx: &[RawBoneInfIndex],
    weights: &[RawBoneInfluence],
    point_count: usize,
) -> Result<Vec<Vec<(usize, f32)>>> {
    let mut out = vec![Vec::new(); point_count];
    for (bone, bi) in idx.iter().enumerate() {
        if bi.number == 0 {
            continue;
        }
        for j in 0..bi.number as usize {
            let wi = bi.weight_index as usize + j;
            let w = weights.get(wi).ok_or_else(|| ParseError::InvalidData {
                offset: 0,
                message: format!("bone influence index {wi} out of range"),
            })?;
            let point = w.point_index as usize;
            if point < point_count {
                out[point].push((bone, w.bone_weight as f32 / 65535.0));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{EngineGeneration, Package, PackageHeader};

    fn dummy_ue1_v69() -> Package {
        Package {
            header: PackageHeader {
                tag: 0,
                generation: EngineGeneration::Ue1,
                version: 69,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: 0,
                name_offset: 0,
                export_count: 0,
                export_offset: 0,
                import_count: 0,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                soft_object_path_count: 0,
                unversioned: false,
            },
            names: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            reverse_bytes: false,
            source_dir: None,
        }
    }

    fn pack_compact_idx(v: i32) -> Vec<u8> {
        let mut out = Vec::new();
        let neg = v < 0;
        let mut val = v.unsigned_abs();
        let mut b0 = (val & 0x3F) as u8;
        if neg {
            b0 |= 0x80;
        }
        val >>= 6;
        if val > 0 {
            b0 |= 0x40;
        }
        out.push(b0);
        while val > 0 {
            let mut b = (val & 0x7F) as u8;
            val >>= 7;
            if val > 0 {
                b |= 0x80;
            }
            out.push(b);
        }
        out
    }

    #[test]
    fn reads_dreamcast_lod_tail_with_full_and_delta_verts() {
        let pkg = dummy_ue1_v69();

        let mut buf = Vec::new();
        // 1 strip of 4 indices (2 triangles) at material 0
        buf.extend(pack_compact_idx(1));
        for v in [0u16, 0, 0, 4] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        // strip_indices: [0, 1, 2, 3]
        buf.extend(pack_compact_idx(4));
        for v in [0u16, 1, 2, 3] {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        // compressed_verts for 1 frame of 4 verts:
        // v0 full (x=4 => raw 2, y=5, z=-3): ((2 & 0x3FF)<<21) | ((5 & 0x7FF)<<10) | (-3 & 0x3FF)
        let full0: u32 = ((2u32 & 0x3FF) << 21) | ((5u32 & 0x7FF) << 10) | ((-3i32 as u32) & 0x3FF);
        // v1..v3 short deltas from prev: (+1,+2,+3), (-2,+1,0), (0,-1,+2)
        let mk_short = |dx: i32, dy: i32, dz: i32| -> u16 {
            0x8000
                | (((dx as u16) & 0x1F) << 10)
                | (((dy as u16) & 0x1F) << 5)
                | ((dz as u16) & 0x1F)
        };
        let cverts = [
            (full0 >> 16) as u16,
            (full0 & 0xFFFF) as u16,
            mk_short(1, 2, 3),
            mk_short(-2, 1, 0),
            mk_short(0, -1, 2),
        ];
        buf.extend(pack_compact_idx(cverts.len() as i32));
        for w in cverts {
            buf.extend_from_slice(&w.to_le_bytes());
        }
        // 1 frame offset = 0
        buf.extend(pack_compact_idx(1));
        buf.extend_from_slice(&0u32.to_le_bytes());
        // 4 strip UVs
        buf.extend(pack_compact_idx(4));
        buf.extend_from_slice(&[0, 0, 255, 0, 0, 255, 255, 255]);

        let mut base = MeshBase {
            verts: Vec::new(),
            tris: Vec::new(),
            anim_seqs: Vec::new(),
            textures: Vec::new(),
            frame_verts: 4,
            anim_frames: 1,
            mesh_scale: [1.0; 3],
            mesh_origin: [0.0; 3],
            rot_origin: [0; 3],
            faces: Vec::new(),
            wedges: Vec::new(),
            materials: Vec::new(),
            special_verts: 3,
        };
        let mut r = PkgReader::new(&buf, &pkg);
        read_dreamcast_lod_tail(&mut r, &mut base).unwrap();

        assert_eq!(base.special_verts, 0);

        assert_eq!(base.verts.len(), 4);
        assert_eq!(base.wedges.len(), 4);
        assert_eq!(base.faces.len(), 2);
        assert_eq!(base.faces[0].i_wedge, [0, 1, 2]);
        assert_eq!(base.faces[1].i_wedge, [1, 3, 2]);
        let unpack =
            |w: u32| -> (i32, i32, i32) { (sbits(w, 11), sbits(w >> 11, 11), sbits(w >> 22, 10)) };
        assert_eq!(unpack(base.verts[0]), (4, 5, -3));
        assert_eq!(unpack(base.verts[1]), (5, 7, 0));
        assert_eq!(unpack(base.verts[2]), (3, 8, 0));
        assert_eq!(unpack(base.verts[3]), (3, 7, 2));

        // Mismatched frame_offsets count errors cleanly instead of panicking.
        let bad = [0u8, 0u8, 0u8, 0u8];
        let mut r_bad = PkgReader::new(&bad, &pkg);
        let mut base_bad = MeshBase {
            verts: Vec::new(),
            tris: Vec::new(),
            anim_seqs: Vec::new(),
            textures: Vec::new(),
            frame_verts: 4,
            anim_frames: 2,
            mesh_scale: [1.0; 3],
            mesh_origin: [0.0; 3],
            rot_origin: [0; 3],
            faces: Vec::new(),
            wedges: Vec::new(),
            materials: Vec::new(),
            special_verts: 0,
        };
        assert!(read_dreamcast_lod_tail(&mut r_bad, &mut base_bad).is_err());
    }

    #[test]
    fn build_influences_preserves_multi_bone_weights_per_vertex() {
        let idx = vec![
            RawBoneInfIndex {
                weight_index: 0,
                number: 1,
                _detail_a: 0,
                _detail_b: 0,
            },
            RawBoneInfIndex {
                weight_index: 1,
                number: 1,
                _detail_a: 0,
                _detail_b: 0,
            },
        ];
        let weights = vec![
            RawBoneInfluence {
                point_index: 0,
                bone_weight: 32768,
            },
            RawBoneInfluence {
                point_index: 0,
                bone_weight: 32767,
            },
        ];
        let out = build_influences(&idx, &weights, 1).unwrap();
        assert_eq!(out[0].len(), 2);
        assert_eq!(out[0][0].0, 0);
        assert_eq!(out[0][1].0, 1);
        assert!((out[0][0].1 - (32768.0 / 65535.0)).abs() < 1e-4);
        assert!((out[0][1].1 - (32767.0 / 65535.0)).abs() < 1e-4);
    }
}
