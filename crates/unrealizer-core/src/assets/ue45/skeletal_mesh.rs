//! Cooked UE4/UE5 `SkeletalMesh`: reference skeleton, material slots and
//! LOD0 with skin weights (CUE4Parse `USkeletalMesh.cs`,
//! `FStaticLODModel.cs`, `FSkelMeshSection.cs`, `FSkinWeightVertexBuffer.cs`).
//!
//! Three cooked layouts: UE4.13–4.18 keep the editor-shaped LOD model,
//! UE4.19–4.23 the first render-data form, UE4.24+ the current one with
//! optional streaming to `.ubulk`.

use super::bulk::{read_bulk, BulkFiles};
use super::props::{skip_object_guid, Ctx};
use super::static_mesh::{
    bulk_array, count, f32_at, half, packed_normal, read_positions, read_static_vertices,
};
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::{
    IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrSkeleton, IrVertex,
};
use crate::package::{ExportEntry, Package};

/// `FSkeletalMeshCustomVersion` the engine shipped with (`D78A4A00-E858-4697-BAA8-19B5487D46B4`).
fn skel_ver(ctx: &Ctx) -> u8 {
    if let Some(cv) = ctx.custom_version(0xD78A4A00, 0xE8584697, 0xBAA819B5, 0x487D46B4) {
        return cv.clamp(0, 255) as u8;
    }
    if ctx.ver.is_ut4() {
        return 5;
    }
    let v = |a, b| ctx.at_least(a, b);
    if v(4, 26) {
        18
    } else if v(4, 23) {
        16
    } else if v(4, 19) {
        15
    } else if v(4, 18) {
        10
    } else if v(4, 16) {
        9
    } else if v(4, 15) {
        7
    } else if v(4, 14) {
        5
    } else if v(4, 13) {
        4
    } else {
        0
    }
}

struct Section {
    material: i32,
    first_index: u32,
    tris: u32,
    base_vertex: u32,
    vertices: u32,
    bone_map: Vec<u16>,
}

struct Lod {
    sections: Vec<Section>,
    indices: Vec<u32>,
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    uvs: Vec<[f32; 2]>,
    /// Per vertex: (section-local bone, weight 0..1).
    weights: Vec<Vec<(u16, f32)>>,
}

pub fn read_skeletal_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSkeletalMesh> {
    let ctx = Ctx::new(pkg)?;
    let mut r = BinaryReader::new(data);
    r.seek(export.serial_offset as u64);
    ctx.read_object_props(&mut r, "SkeletalMesh")?;
    skip_object_guid(&mut r)?;

    r.skip(2)?; // FStripDataFlags
    r.skip(if ctx.lwc() { 7 * 8 } else { 7 * 4 })?; // ImportedBounds
    let materials = read_materials(&mut r, &ctx)?;

    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());
    read_ref_skeleton_into(&mut r, &ctx, &mut mesh.skeleton)?;

    let sv = skel_ver(&ctx);
    if sv < 4 {
        return Err(ParseError::Unsupported(
            "skeletal meshes cooked before UE4.13 are not supported yet".into(),
        ));
    }
    let files = BulkFiles {
        data,
        ubulk,
        start: pkg.header.bulk_data_start_offset,
        ue4: ctx.ue4,
    };
    let lod = if sv < 12 {
        let lod_pos = r.position();
        let n = r.read_i32()?;
        if count(&r, n, 8)? == 0 {
            return Err(ParseError::Unsupported(
                "this SkeletalMesh has no LODs".into(),
            ));
        }
        match read_lod_presplit(&mut r, &ctx, sv) {
            Ok(lod) => lod,
            Err(err) if sv == 9 && !ctx.ver.is_ut4() => {
                r.seek(lod_pos);
                let n2 = r.read_i32()?;
                if count(&r, n2, 8)? == 0 {
                    return Err(err);
                }
                read_lod_presplit(&mut r, &ctx, 5).map_err(|_| err)?
            }
            Err(err) => return Err(err),
        }
    } else {
        let cooked = r.read_bool32()?;
        let n = r.read_i32()?;
        if !cooked || count(&r, n, 8)? == 0 {
            return Err(ParseError::Unsupported(
                "this SkeletalMesh has no cooked render data".into(),
            ));
        }
        if ctx.at_least(4, 24) {
            read_lod_render(&mut r, &ctx, &files)?
        } else {
            read_lod_render_legacy(&mut r, &ctx)?
        }
    };
    build(&mut mesh, lod, materials)?;
    Ok(mesh)
}

fn read_materials(r: &mut BinaryReader, ctx: &Ctx) -> Result<Vec<i32>> {
    let n = r.read_i32()?;
    let mut out = Vec::new();
    for _ in 0..count(r, n, 4)? {
        out.push(r.read_i32()?);
        if ctx.at_least(4, 14) {
            r.skip(8)?; // MaterialSlotName
            if ctx.at_least(4, 22) && r.read_bool32()? {
                r.skip(8)?; // ImportedMaterialSlotName
            }
        } else {
            r.skip(4)?; // bEnableShadowCasting
            if ctx.at_least(4, 12) {
                r.skip(4)?; // bRecomputeTangent
            }
        }
        if ctx.at_least(4, 14) {
            r.skip(24)?; // FMeshUVChannelInfo
        }
        if ctx.at_least(5, 6) {
            r.skip(4)?; // OverlayMaterialInterface
        }
    }
    Ok(out)
}

pub(crate) fn read_ref_skeleton_into(
    r: &mut BinaryReader,
    ctx: &Ctx,
    skeleton: &mut IrSkeleton,
) -> Result<()> {
    let n = r.read_i32()?;
    let n = count(r, n, 12)?;
    let mut bones = Vec::with_capacity(n);
    for _ in 0..n {
        let name = ctx.name(r)?;
        let parent = r.read_i32()?;
        if ctx.ue4 < 310 {
            r.skip(4)?; // FColor before VER_UE4_REFERENCE_SKELETON_REFACTOR
        }
        bones.push(IrBone::new(name, parent));
    }
    let poses = r.read_i32()?;
    if poses as usize != n {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("{poses} bind poses for {n} bones"),
        });
    }
    for (i, b) in bones.iter_mut().enumerate() {
        let q = [ctx.real(r)?, ctx.real(r)?, ctx.real(r)?, ctx.real(r)?].map(|v| v as f32);
        let t = ctx.vector(r)?.map(|v| v as f32);
        let s = ctx.vector(r)?.map(|v| v as f32);
        // The IR keeps the UE1-3 (PSK) convention: child rotations conjugated.
        b.bind_rotation = if i == 0 {
            q
        } else {
            [-q[0], -q[1], -q[2], q[3]]
        };
        b.bind_translation = t;
        b.bind_scale = s;
    }
    if ctx.ue4 >= 310 {
        let m = r.read_i32()?;
        r.skip(count(r, m, 12)? * 12)?; // FinalNameToIndexMap
    }
    if let Some(root) = bones.first_mut() {
        root.parent = -1;
    }
    for b in bones {
        skeleton.add_bone(b);
    }
    Ok(())
}

/// `FMultisizeIndexContainer`.
fn read_multisize_indices(r: &mut BinaryReader) -> Result<Vec<u32>> {
    let size = r.read_u8()?;
    let (_, _, bytes) = bulk_array(r)?;
    Ok(if size == 4 {
        bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
            .collect()
    } else {
        bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]) as u32)
            .collect()
    })
}

fn skip_i16_array(r: &mut BinaryReader) -> Result<()> {
    let n = r.read_i32()?;
    r.skip(count(r, n, 2)? * 2)
}

fn read_bone_map(r: &mut BinaryReader) -> Result<Vec<u16>> {
    let n = r.read_i32()?;
    let n = count(r, n, 2)?;
    (0..n).map(|_| r.read_u16()).collect()
}

/// `TArray` of fixed-size elements.
fn skip_fixed_array(r: &mut BinaryReader, elem: usize) -> Result<()> {
    let n = r.read_i32()?;
    r.skip(count(r, n, elem)? * elem)
}

// ------------------------------------------------------------ UE4.13-4.18

fn read_lod_presplit(r: &mut BinaryReader, ctx: &Ctx, sv: u8) -> Result<Lod> {
    let strip = r.read_bytes(2)?;
    if strip[0] & 2 != 0 {
        return Err(ParseError::Unsupported(
            "LOD0 of this SkeletalMesh is stripped".into(),
        ));
    }
    let n = r.read_i32()?;
    let mut sections = Vec::new();
    for _ in 0..count(r, n, 16)? {
        r.skip(2)?; // FStripDataFlags
        let material = r.read_i16()? as i32;
        let first_index = r.read_i32()?.max(0) as u32;
        let tris = r.read_i32()?.max(0) as u32;
        r.skip(1)?; // TriangleSorting
        if sv < 15 {
            r.skip(4)?; // bLegacyClothingSection
        }
        if sv < 14 {
            r.skip(2)?; // CorrespondClothSectionIndex
        }
        r.skip(1)?; // bEnableClothLOD
        if ctx.at_least(4, 12) {
            r.skip(4)?; // bRecomputeTangent
        }
        if ctx.at_least(4, 14) {
            r.skip(4)?; // bCastShadow
        }
        let base_vertex = r.read_u32()?;
        let bone_map = read_bone_map(r)?;
        let vertices = r.read_i32()?.max(0) as u32; // SaveNumVertices (4.13+)
        r.skip(4)?; // MaxBoneInfluences
        skip_fixed_array(r, 64)?; // ClothMappingData
        if sv < 14 {
            skip_fixed_array(r, 12)?; // PhysicalMeshVertices
            skip_fixed_array(r, 12)?; // PhysicalMeshNormals
        }
        r.skip(2)?; // CorrespondClothAssetIndex
        r.skip(if sv < 8 { 2 } else { 20 })?; // ClothingData
        sections.push(Section {
            material,
            first_index,
            tris,
            base_vertex,
            vertices,
            bone_map,
        });
    }
    let indices = read_multisize_indices(r)?;
    skip_i16_array(r)?; // ActiveBoneIndices
    r.skip(4)?; // Size
    let num_vertices = r.read_i32()?.max(0) as usize;
    skip_i16_array(r)?; // RequiredBones
    skip_fixed_array(r, 4)?; // MeshToImportVertexMap
    r.skip(4)?; // MaxImportVertex
    r.skip(4)?; // NumTexCoords

    // FSkeletalMeshVertexBuffer
    r.skip(2)?;
    let uv_sets = r.read_i32()?.max(1) as usize;
    let full_uvs = r.read_bool32()?;
    let extra = if sv < 7 { r.read_bool32()? } else { false };
    r.skip(24)?; // MeshExtension, MeshOrigin
    let infl = if extra { 8 } else { 4 };
    let inline_weights = sv < 7;
    let (size, n, bytes) = bulk_array(r)?;
    let uv_size = if full_uvs { 8 } else { 4 };
    let expect = 8 + if inline_weights { infl * 2 } else { 0 } + 12 + uv_size * uv_sets;
    if size != expect || n != num_vertices {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!(
                "skeletal vertices: {n} x {size} bytes, expected {num_vertices} x {expect}"
            ),
        });
    }
    let mut lod = Lod {
        sections,
        indices,
        positions: Vec::with_capacity(n),
        normals: Vec::with_capacity(n),
        uvs: Vec::with_capacity(n),
        weights: Vec::with_capacity(n),
    };
    for i in 0..n {
        let v = &bytes[i * size..(i + 1) * size];
        lod.normals
            .push(packed_normal(&v[4..8], false, ctx.at_least(4, 20)));
        let mut o = 8;
        if inline_weights {
            lod.weights
                .push(weights_u8(&v[o..o + infl], &v[o + infl..o + 2 * infl]));
            o += infl * 2;
        }
        lod.positions
            .push([f32_at(v, o), f32_at(v, o + 4), f32_at(v, o + 8)]);
        o += 12;
        lod.uvs.push(if full_uvs {
            [f32_at(v, o), f32_at(v, o + 4)]
        } else {
            [
                half(u16::from_le_bytes([v[o], v[o + 1]])),
                half(u16::from_le_bytes([v[o + 2], v[o + 3]])),
            ]
        });
    }
    if !inline_weights {
        lod.weights = read_skin_weights(r, ctx)?;
    }
    Ok(lod)
}

fn weights_u8(bones: &[u8], weights: &[u8]) -> Vec<(u16, f32)> {
    bones
        .iter()
        .zip(weights)
        .filter(|(_, &w)| w > 0)
        .map(|(&b, &w)| (b as u16, w as f32 / 255.0))
        .collect()
}

// ------------------------------------------------------------ UE4.19+

fn read_render_section(r: &mut BinaryReader, ctx: &Ctx) -> Result<Section> {
    let strip = r.read_bytes(2)?;
    let class_strip = strip[1];
    let material = r.read_i16()? as i32;
    let first_index = r.read_i32()?.max(0) as u32;
    let tris = r.read_i32()?.max(0) as u32;
    r.skip(4)?; // bRecomputeTangent
    if ctx.at_least(4, 26) {
        r.skip(1)?; // RecomputeTangentsVertexMaskChannel
    }
    r.skip(4)?; // bCastShadow
    if ctx.at_least(5, 0) {
        r.skip(4)?; // bVisibleInRayTracing
    }
    let base_vertex = r.read_u32()?;
    if ctx.at_least(5, 0) {
        let n = r.read_i32()?;
        for _ in 0..count(r, n, 4)? {
            skip_fixed_array(r, 64)?;
        }
    } else {
        skip_fixed_array(r, 64)?; // ClothMappingData
    }
    let bone_map = read_bone_map(r)?;
    let vertices = r.read_i32()?.max(0) as u32;
    r.skip(4)?; // MaxBoneInfluences
    r.skip(2)?; // CorrespondClothAssetIndex
    r.skip(20)?; // ClothingData
    if !ctx.at_least(4, 23) || class_strip & 1 == 0 {
        skip_fixed_array(r, 4)?; // DupVertData
        skip_fixed_array(r, 8)?; // DupVertIndexData
    }
    r.skip(4)?; // bDisabled (4.19+)
    Ok(Section {
        material,
        first_index,
        tris,
        base_vertex,
        vertices,
        bone_map,
    })
}

fn read_sections(r: &mut BinaryReader, ctx: &Ctx) -> Result<Vec<Section>> {
    let n = r.read_i32()?;
    (0..count(r, n, 40)?)
        .map(|_| read_render_section(r, ctx))
        .collect()
}

/// Positions, tangents/UVs and skin weights (shared by both render forms).
fn read_vertex_buffers(
    r: &mut BinaryReader,
    ctx: &Ctx,
    sections: Vec<Section>,
    indices: Vec<u32>,
) -> Result<Lod> {
    let positions = read_positions(r)?;
    let (normals, uvs) = read_static_vertices(r, ctx)?;
    let weights = read_skin_weights(r, ctx)?;
    Ok(Lod {
        sections,
        indices,
        positions,
        normals,
        uvs,
        weights,
    })
}

fn read_lod_render_legacy(r: &mut BinaryReader, ctx: &Ctx) -> Result<Lod> {
    let strip = r.read_bytes(2)?;
    let sections = read_sections(r, ctx)?;
    let indices = read_multisize_indices(r)?;
    skip_i16_array(r)?; // ActiveBoneIndices
    skip_i16_array(r)?; // RequiredBones
    if strip[0] & 2 != 0 || strip[1] & 2 != 0 {
        return Err(ParseError::Unsupported(
            "LOD0 of this SkeletalMesh is stripped".into(),
        ));
    }
    read_vertex_buffers(r, ctx, sections, indices)
}

fn read_lod_render<'a>(r: &mut BinaryReader<'a>, ctx: &Ctx, files: &BulkFiles<'a>) -> Result<Lod> {
    let strip = r.read_bytes(2)?;
    let cooked_out = r.read_bool32()?;
    let inlined = r.read_bool32()?;
    skip_i16_array(r)?; // RequiredBones
    if strip[0] & 2 != 0 || cooked_out {
        return Err(ParseError::Unsupported(
            "LOD0 of this SkeletalMesh is cooked out".into(),
        ));
    }
    let sections = read_sections(r, ctx)?;
    skip_i16_array(r)?; // ActiveBoneIndices
    r.skip(4)?; // BuffersSize
    let streamed = |r: &mut BinaryReader, sections| -> Result<Lod> {
        r.skip(2)?; // FStripDataFlags
        let indices = read_multisize_indices(r)?;
        read_vertex_buffers(r, ctx, sections, indices)
    };
    if inlined && !ctx.at_least(5, 8) {
        return streamed(r, sections);
    }
    match read_bulk(r, files)? {
        Some(bytes) => streamed(&mut BinaryReader::new(bytes), sections),
        None => Err(ParseError::Unsupported(
            "LOD0 of this SkeletalMesh is streamed: it needs the package's .ubulk".into(),
        )),
    }
}

/// `FSkinWeightVertexBuffer` -> per-vertex (local bone, weight).
fn read_skin_weights(r: &mut BinaryReader, ctx: &Ctx) -> Result<Vec<Vec<(u16, f32)>>> {
    let strip = r.read_bytes(2)?;
    let stripped = strip[0] & 2 != 0;
    let new_format = ctx.at_least(4, 25);
    let (variable, max_infl, vertices, bone16, weight16);
    if !ctx.at_least(4, 24) {
        let extra = r.read_bool32()?;
        vertices = r.read_u32()? as usize;
        (variable, max_infl, bone16, weight16) = (false, if extra { 8 } else { 4 }, false, false);
    } else if !new_format {
        let extra = r.read_bool32()?;
        r.skip(4)?; // Stride
        vertices = r.read_u32()? as usize;
        (variable, max_infl, bone16, weight16) = (false, if extra { 8 } else { 4 }, false, false);
    } else {
        variable = r.read_bool32()?;
        max_infl = r.read_u32()? as usize;
        r.skip(4)?; // NumBones
        vertices = r.read_u32()? as usize;
        bone16 = r.read_bool32()?;
        weight16 = ctx.at_least(5, 2) && r.read_bool32()?;
    }
    if stripped {
        return Ok(Vec::new());
    }
    let (_, n, bytes) = bulk_array(r)?;
    let (bytes, lookup) = if new_format {
        let lstrip = r.read_bytes(2)?;
        r.skip(4)?; // NumVertices
        let lookup = if lstrip[0] & 2 == 0 {
            let (_, _, l) = bulk_array(r)?;
            l.chunks_exact(4)
                .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
                .collect()
        } else {
            Vec::new()
        };
        (bytes, lookup)
    } else {
        let _ = n;
        (bytes, Vec::new())
    };
    let bsize = if bone16 { 2 } else { 1 };
    let wsize = if weight16 { 2 } else { 1 };
    let read_one = |at: usize, k: usize| -> Option<Vec<(u16, f32)>> {
        let b = bytes.get(at..at + k * bsize)?;
        let w = bytes.get(at + k * bsize..at + k * (bsize + wsize))?;
        Some(
            (0..k)
                .filter_map(|j| {
                    let bone = if bone16 {
                        u16::from_le_bytes([b[j * 2], b[j * 2 + 1]])
                    } else {
                        b[j] as u16
                    };
                    let wt = if weight16 {
                        u16::from_le_bytes([w[j * 2], w[j * 2 + 1]]) as f32 / 65535.0
                    } else {
                        w[j] as f32 / 255.0
                    };
                    (wt > 0.0).then_some((bone, wt))
                })
                .collect(),
        )
    };
    let stride = max_infl
        .checked_mul(bsize + wsize)
        .ok_or_else(|| ParseError::InvalidData {
            offset: r.position(),
            message: "skin weight stride overflow".into(),
        })?;
    let mut out = Vec::with_capacity(vertices.min(65_536));
    for i in 0..vertices {
        let (at, k) = if variable {
            let l = *lookup.get(i).ok_or(ParseError::InvalidData {
                offset: r.position(),
                message: "skin weight lookup is short".into(),
            })?;
            ((l >> 8) as usize, (l & 0xFF) as usize)
        } else {
            let at = i
                .checked_mul(stride)
                .ok_or_else(|| ParseError::InvalidData {
                    offset: r.position(),
                    message: "skin weight offset overflow".into(),
                })?;
            (at, max_infl)
        };
        out.push(read_one(at, k).ok_or(ParseError::InvalidData {
            offset: r.position(),
            message: format!("skin weights end early at vertex {i}"),
        })?);
    }
    Ok(out)
}

// ------------------------------------------------------------ to IR

fn build(mesh: &mut IrSkeletalMesh, lod: Lod, materials: Vec<i32>) -> Result<()> {
    let n = lod.positions.len();
    if n == 0 {
        return Err(ParseError::Unsupported(
            "LOD0 of this SkeletalMesh has no vertices".into(),
        ));
    }
    let bones = mesh.skeleton.bones.len();
    for i in 0..n {
        let mut v = IrVertex::new(
            lod.positions[i],
            lod.uvs.get(i).copied().unwrap_or_default(),
        );
        v.normal = lod.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
        mesh.add_vertex(v);
    }
    for s in &lod.sections {
        let end = (s.base_vertex as usize)
            .saturating_add(s.vertices as usize)
            .min(n);
        for vi in s.base_vertex as usize..end {
            let Some(w) = lod.weights.get(vi) else {
                continue;
            };
            let total: f32 = w.iter().map(|x| x.1).sum();
            mesh.vertices[vi].influences = w
                .iter()
                .filter_map(|&(local, wt)| {
                    let bone = *s.bone_map.get(local as usize)? as usize;
                    (bone < bones).then_some(IrInfluence {
                        bone: bone as u32,
                        weight: if total > 0.0 { wt / total } else { wt },
                    })
                })
                .collect();
        }
    }
    let ni = lod.indices.len() as u32;
    mesh.indices = lod.indices;
    let mut slots = materials.len();
    for s in &lod.sections {
        let first = s.first_index.min(ni);
        mesh.sections.push(IrMeshSection {
            material_index: s.material,
            first_index: first,
            index_count: s.tris.saturating_mul(3).min(ni - first),
        });
        slots = slots.max(s.material.max(0) as usize + 1);
    }
    mesh.materials = (0..slots)
        .map(|i| IrMeshMaterial {
            texture_ref: materials.get(i).copied().unwrap_or(0),
            skin_index: i as i32,
            ..Default::default()
        })
        .collect();
    Ok(())
}
