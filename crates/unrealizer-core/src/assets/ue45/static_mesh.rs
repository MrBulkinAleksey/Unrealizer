//! Cooked UE4/UE5 `StaticMesh`: the first LOD that has geometry, as an
//! [`IrSkeletalMesh`] with no bones (CUE4Parse `UStaticMesh.cs`,
//! `FStaticMeshRenderData.cs`, `FStaticMeshLODResources.cs`).

use super::bulk::{read_bulk, BulkFiles};
use super::props::{skip_object_guid, Ctx, Prop, Props};
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::{IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrVertex};
use crate::package::{ExportEntry, Package};

/// One LOD's render buffers.
pub(crate) struct Buffers {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
}

pub fn read_static_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrSkeletalMesh> {
    let ctx = Ctx::new(pkg)?;
    let mut r = BinaryReader::new(data);
    r.seek(export.serial_offset as u64);
    let props = ctx.read_object_props(&mut r, "StaticMesh")?;
    skip_object_guid(&mut r)?;

    r.skip(2)?; // FStripDataFlags
    let cooked = r.read_bool32()?;
    r.skip(4 + 4)?; // BodySetup, NavCollision
    r.skip(16)?; // LightingGuid
    let sockets = r.read_i32()?;
    r.skip(count(&r, sockets, 4)? * 4)?;
    if !cooked {
        return Err(ParseError::Unsupported(
            "this StaticMesh is not cooked (editor asset): only cooked game meshes are read".into(),
        ));
    }

    let files = BulkFiles {
        data,
        ubulk,
        start: pkg.header.bulk_data_start_offset,
        ue4: ctx.ue4,
    };
    let lods = r.read_i32()?;
    let lods = count(&r, lods, 8)?;
    let need_tail_mats =
        ctx.at_least(4, 14) && !ctx.at_least(4, 23) && !props_have_materials(&props);
    let mut found = None;
    let mut tail_ok = need_tail_mats;
    for _ in 0..lods {
        let (sections, buffers, strip) = match read_lod_with_strip(&mut r, &ctx, &files) {
            Ok(v) => v,
            Err(e) => {
                if found.is_some() {
                    tail_ok = false;
                    break;
                }
                return Err(e);
            }
        };
        let sec_len = sections.len();
        let has_geo = buffers.as_ref().is_some_and(|b| !b.positions.is_empty());
        let has_buffers = buffers.is_some();
        if found.is_none() {
            if let Some(b) = buffers.filter(|b| !b.positions.is_empty()) {
                found = Some((sections, b));
                if !need_tail_mats {
                    break;
                }
            }
        }
        if tail_ok {
            if !has_buffers || !has_geo {
                // Stripped or empty pre-4.23 LODs omit index buffers; stop tail scanning safely.
                tail_ok = false;
                if found.is_some() {
                    break;
                }
            } else if skip_legacy_lod_tail(&mut r, &ctx, strip, sec_len).is_err() {
                tail_ok = false;
                if found.is_some() {
                    break;
                }
            }
        }
    }
    let tail_mats = if tail_ok && found.is_some() {
        read_post_lod_materials(&mut r, &ctx, lods, cooked)
            .unwrap_or_default()
            .into_iter()
            .filter(|&mref| mref == 0 || (mref < 0 && ((-mref - 1) as usize) < pkg.imports.len()))
            .collect()
    } else {
        Vec::new()
    };
    let (sections, b) = found.ok_or_else(|| {
        ParseError::Unsupported(
            "no LOD of this StaticMesh has geometry here (streamed LODs need the package's .ubulk)"
                .into(),
        )
    })?;

    let name = export.object_name.clone();
    let mut mesh = IrSkeletalMesh::new(name);
    for (i, p) in b.positions.iter().enumerate() {
        let mut v = IrVertex::new(*p, b.uvs.get(i).copied().unwrap_or_default());
        v.normal = b.normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]);
        mesh.add_vertex(v);
    }
    mesh.indices = b.indices;
    let n = mesh.indices.len() as u32;
    for s in sections {
        let first = s.first_index.min(n);
        mesh.sections.push(IrMeshSection {
            material_index: s.material_index,
            first_index: first,
            index_count: s.index_count.min(n - first),
        });
    }
    mesh.materials = material_slots(&props, &mesh.sections);
    if !tail_mats.is_empty() && mesh.materials.iter().all(|m| m.texture_ref == 0) {
        if mesh.materials.len() < tail_mats.len() {
            for i in mesh.materials.len()..tail_mats.len() {
                mesh.materials.push(IrMeshMaterial {
                    skin_index: i as i32,
                    ..Default::default()
                });
            }
        }
        for (slot, &mref) in mesh.materials.iter_mut().zip(&tail_mats) {
            slot.texture_ref = mref;
        }
    }
    Ok(mesh)
}

fn props_have_materials(props: &Props) -> bool {
    props
        .get("StaticMaterials")
        .or_else(|| props.get("Materials"))
        .map(|p| {
            p.as_array().iter().any(|m| match m {
                Prop::Struct(_, s) => {
                    s.get("MaterialInterface")
                        .and_then(Prop::as_object)
                        .unwrap_or(0)
                        != 0
                }
                other => other.as_object().unwrap_or(0) != 0,
            })
        })
        .unwrap_or(false)
}

fn skip_weighted_sampler(r: &mut BinaryReader) -> Result<()> {
    let prob = r.read_i32()?;
    r.skip(count(r, prob, 4)? * 4)?;
    let alias = r.read_i32()?;
    r.skip(count(r, alias, 4)? * 4)?;
    r.skip(4) // TotalWeight
}

fn skip_legacy_lod_tail(
    r: &mut BinaryReader,
    ctx: &Ctx,
    strip: [u8; 2],
    section_count: usize,
) -> Result<()> {
    // VER_UE4_SOUND_CONCURRENCY_PACKAGE (489) / CDSF_ReversedIndexBuffer (0x04)
    if ctx.ue4 >= 489 && strip[1] & 4 == 0 {
        read_indices(r, ctx)?; // ReversedIndexBuffer
        read_indices(r, ctx)?; // DepthOnlyIndexBuffer
        read_indices(r, ctx)?; // ReversedDepthOnlyIndexBuffer
    } else {
        read_indices(r, ctx)?; // DepthOnlyIndexBuffer
    }
    if strip[0] & 1 == 0 {
        read_indices(r, ctx)?; // WireframeIndexBuffer
    }
    if strip[1] & 8 == 0 {
        read_indices(r, ctx)?; // AdjacencyIndexBuffer
    }
    if ctx.at_least(4, 16) && !ctx.ver.is_ut4() {
        for _ in 0..section_count {
            skip_weighted_sampler(r)?;
        }
        skip_weighted_sampler(r)?;
    }
    Ok(())
}

fn read_post_lod_materials(
    r: &mut BinaryReader,
    ctx: &Ctx,
    lods: usize,
    cooked: bool,
) -> Result<Vec<i32>> {
    // UE4.5+ optional per-LOD DistanceFieldVolumeData before Bounds.
    if cooked && ctx.ue4 >= 382 {
        let mut df_stripped = false;
        if ctx.ue4 >= 413 {
            let strip2 = r.read_bytes(2)?;
            df_stripped = strip2[0] & 2 != 0;
            if ctx.at_least(4, 21) {
                df_stripped |= strip2[1] & 1 != 0;
            }
        }
        if !df_stripped {
            for _ in 0..lods {
                if r.read_bool32()? {
                    let elem = if ctx.at_least(4, 16) { 1 } else { 2 };
                    let cnt = r.read_i32()?;
                    r.skip(count(r, cnt, elem)? * elem)?;
                    r.skip(12)?; // Size (FIntVector)
                    r.skip(if ctx.lwc() { 49 } else { 25 })?; // LocalBoundingBox (FBox)
                    if ctx.at_least(4, 16) {
                        r.skip(8)?; // DistanceMinMax
                    }
                    r.skip(12)?; // bMeshWasClosed, bBuiltAsIfTwoSided, bMeshWasPlane
                }
            }
        }
    }
    // Bounds (Origin 3 + BoxExtent 3 + SphereRadius 1): 28 bytes (56 with LWC).
    r.skip(if ctx.lwc() { 56 } else { 28 })?;
    // bLODsShareStaticLighting: present in UE4 except vanilla UE4.15.
    if ctx.ver.is_ut4() || !(ctx.at_least(4, 15) && !ctx.at_least(4, 16)) {
        r.skip(4)?;
    }
    // ScreenSize[MAX_STATIC_LODS_UE4 = 8]
    for _ in 0..8 {
        if ctx.at_least(4, 20) {
            r.skip(4)?; // bFloatCooked
        }
        r.skip(4)?;
    }
    if cooked && ctx.at_least(4, 20) {
        let has_occluder = r.read_bool32()?;
        if has_occluder {
            bulk_array(r)?;
            bulk_array(r)?;
        }
    }
    let has_speedtree = r.read_bool32()?;
    if has_speedtree {
        return Ok(Vec::new());
    }
    let n = r.read_i32()?;
    let n = count(r, n, 12)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let mat_ref = r.read_i32()?;
        r.skip(8)?; // MaterialSlotName
        if !cooked {
            r.skip(8)?; // ImportedMaterialSlotName
        }
        if ctx.at_least(4, 14) {
            r.skip(24)?; // FMeshUVChannelInfo
        }
        out.push(mat_ref);
    }
    Ok(out)
}

/// One `IrMeshMaterial` per material slot, pointing at the slot's material
/// object (`StaticMaterials[i].MaterialInterface`).
pub(crate) fn material_slots(props: &Props, sections: &[IrMeshSection]) -> Vec<IrMeshMaterial> {
    let listed: Vec<i32> = props
        .get("StaticMaterials")
        .or_else(|| props.get("Materials"))
        .map(|p| {
            p.as_array()
                .iter()
                .map(|m| match m {
                    Prop::Struct(_, s) => s
                        .get("MaterialInterface")
                        .and_then(Prop::as_object)
                        .unwrap_or(0),
                    other => other.as_object().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    let slots = sections
        .iter()
        .map(|s| s.material_index.max(0) as usize + 1)
        .max()
        .unwrap_or(0)
        .max(listed.len());
    (0..slots)
        .map(|i| IrMeshMaterial {
            texture_ref: listed.get(i).copied().unwrap_or(0),
            skin_index: i as i32,
            ..Default::default()
        })
        .collect()
}

pub(crate) fn count(r: &BinaryReader, n: i32, min_elem: usize) -> Result<usize> {
    if n < 0 || (n as usize).saturating_mul(min_elem) > r.remaining() {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("bad element count {n}"),
        });
    }
    Ok(n as usize)
}

fn read_lod_with_strip<'a>(
    r: &mut BinaryReader<'a>,
    ctx: &Ctx,
    files: &BulkFiles<'a>,
) -> Result<(Vec<IrMeshSection>, Option<Buffers>, [u8; 2])> {
    let strip_bytes = r.read_bytes(2)?;
    let strip = [strip_bytes[0], strip_bytes[1]];
    let av_stripped = strip[0] & 2 != 0;
    let min_lod_stripped = strip[1] & 2 != 0;
    let n = r.read_i32()?;
    let mut sections = Vec::new();
    for _ in 0..count(r, n, 28)? {
        let material_index = r.read_i32()?;
        let first_index = r.read_i32()?.max(0) as u32;
        let tris = r.read_i32()?.max(0) as u32;
        r.skip(8)?; // Min/MaxVertexIndex
        r.skip(8)?; // bEnableCollision, bCastShadow
        if ctx.at_least(4, 25) {
            r.skip(4)?; // bForceOpaque
        }
        if ctx.at_least(4, 26) {
            r.skip(4)?; // bVisibleInRayTracing
        }
        if ctx.at_least(5, 1) {
            r.skip(4)?; // bAffectDistanceFieldLighting
        }
        let index_count = tris.checked_mul(3).ok_or_else(|| ParseError::InvalidData {
            offset: r.position(),
            message: format!("static mesh triangle count {tris} overflows"),
        })?;
        sections.push(IrMeshSection {
            material_index,
            first_index,
            index_count,
        });
    }
    if ctx.at_least(5, 6) {
        r.skip(7 * 4)?; // SourceMeshBounds (FBoxSphereBounds3f)
    }
    r.skip(4)?; // MaxDeviation

    if !ctx.at_least(4, 23) {
        if av_stripped || min_lod_stripped {
            return Ok((sections, None, strip));
        }
        return Ok((sections, Some(read_buffers(r, ctx)?), strip));
    }

    let cooked_out = r.read_bool32()?;
    let inlined = r.read_bool32()?;
    if av_stripped || cooked_out {
        r.skip(12)?; // FStaticMeshBuffersSize
        return Ok((sections, None, strip));
    }
    if ctx.at_least(5, 5) {
        r.skip(4)?; // bHasRayTracingGeometry
    }
    if inlined {
        let b = read_buffers_inlined(r, ctx)?;
        // The rest of an inlined LOD is not needed once it has geometry.
        return Ok((sections, Some(b), strip));
    }
    let payload = read_bulk(r, files)?;
    r.skip(8)?; // DepthOnlyNumTriangles + packed flags
    r.skip(4 * 4 + 2 * 4 + 2 * 4 + 5 * 2 * 4)?; // buffer metadata
    if !ctx.at_least(5, 0) {
        r.skip(2 * 4)?; // AdjacencyIndexBuffer
    }
    if ctx.at_least(5, 6) {
        r.skip(6 * 4)?; // RawDataHeader
    }
    r.skip(12)?; // FStaticMeshBuffersSize
    let buffers = match payload {
        Some(bytes) => {
            let mut br = BinaryReader::new(bytes);
            Some(read_buffers_inlined(&mut br, ctx)?)
        }
        None => None,
    };
    Ok((sections, buffers, strip))
}

/// `SerializeBuffers` (UE4.23+): strip flags, then the four buffers.
fn read_buffers_inlined(r: &mut BinaryReader, ctx: &Ctx) -> Result<Buffers> {
    r.skip(2)?;
    read_buffers(r, ctx)
}

fn read_buffers(r: &mut BinaryReader, ctx: &Ctx) -> Result<Buffers> {
    let positions = read_positions(r)?;
    let (normals, uvs) = read_static_vertices(r, ctx)?;
    skip_colors(r)?;
    let indices = read_indices(r, ctx)?;
    Ok(Buffers {
        positions,
        normals,
        uvs,
        indices,
    })
}

/// `TResourceArray::BulkSerialize`: element size, count, then the bytes.
pub(crate) fn bulk_array<'a>(r: &mut BinaryReader<'a>) -> Result<(usize, usize, &'a [u8])> {
    let at = r.position();
    let size = r.read_i32()?;
    let n = r.read_i32()?;
    if size < 0 || n < 0 {
        return Err(ParseError::InvalidData {
            offset: at,
            message: format!("bulk array of {n} x {size} bytes"),
        });
    }
    let (size, n) = (size as usize, n as usize);
    let bytes = r.read_bytes(size.checked_mul(n).ok_or(ParseError::InvalidData {
        offset: at,
        message: "bulk array too large".into(),
    })?)?;
    Ok((size, n, bytes))
}

pub(crate) fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub(crate) fn half(h: u16) -> f32 {
    crate::assets::ue3::mesh::half_to_f32(h)
}

pub(crate) fn read_positions(r: &mut BinaryReader) -> Result<Vec<[f32; 3]>> {
    r.skip(4)?; // Stride
    let n = r.read_i32()?;
    let (size, count, bytes) = bulk_array(r)?;
    if n > 0 && (count != n as usize || size != 12) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("position buffer: {count} x {size} bytes for {n} vertices"),
        });
    }
    Ok((0..count)
        .map(|i| {
            [
                f32_at(bytes, i * 12),
                f32_at(bytes, i * 12 + 4),
                f32_at(bytes, i * 12 + 8),
            ]
        })
        .collect())
}

/// Decodes the tangent basis normal (`TangentZ`).
pub(crate) fn packed_normal(b: &[u8], high_precision: bool, xor: bool) -> [f32; 3] {
    if high_precision {
        let c = |i: usize| {
            let mut v = u16::from_le_bytes([b[i * 2], b[i * 2 + 1]]) as u32;
            if xor {
                v ^= 0x8000;
            }
            (v as f32 - 32767.5) / 32767.5
        };
        [c(0), c(1), c(2)]
    } else {
        let c = |i: usize| (b[i] ^ if xor { 0x80 } else { 0 }) as f32 / 127.5 - 1.0;
        [c(0), c(1), c(2)]
    }
}

type NormalsAndUvs = (Vec<[f32; 3]>, Vec<[f32; 2]>);

pub(crate) fn read_static_vertices(r: &mut BinaryReader, ctx: &Ctx) -> Result<NormalsAndUvs> {
    let strip = r.read_bytes(2)?;
    let uv_sets = r.read_i32()?.max(0) as usize;
    if !ctx.at_least(4, 19) {
        r.skip(4)?; // Strides
    }
    let n = r.read_i32()?.max(0) as usize;
    let full_uvs = r.read_bool32()?;
    let high = r.read_bool32()?; // UE4.12+
    if strip[0] & 2 != 0 {
        return Ok((Vec::new(), Vec::new()));
    }
    let xor = ctx.at_least(4, 20);
    let tangent_size = if high { 16 } else { 8 };
    let uv_size = if full_uvs { 8 } else { 4 };
    let uv = |b: &[u8]| -> [f32; 2] {
        if full_uvs {
            [f32_at(b, 0), f32_at(b, 4)]
        } else {
            [
                half(u16::from_le_bytes([b[0], b[1]])),
                half(u16::from_le_bytes([b[2], b[3]])),
            ]
        }
    };
    let bad = |what: &str, size: usize, count: usize| ParseError::InvalidData {
        offset: 0,
        message: format!("static mesh {what}: {count} x {size} bytes for {n} vertices"),
    };
    let mut normals = Vec::with_capacity(n.min(65_536));
    let mut uvs = Vec::with_capacity(n.min(65_536));
    if !ctx.at_least(4, 19) {
        let (size, count, bytes) = bulk_array(r)?;
        if count != n || size != tangent_size + uv_size * uv_sets || uv_sets == 0 {
            return Err(bad("vertex items", size, count));
        }
        for i in 0..n {
            let item = &bytes[i * size..];
            normals.push(packed_normal(&item[tangent_size / 2..], high, xor));
            uvs.push(uv(&item[tangent_size..]));
        }
        return Ok((normals, uvs));
    }
    let (size, count, bytes) = bulk_array(r)?;
    if count != n || size != tangent_size {
        return Err(bad("tangents", size, count));
    }
    for i in 0..n {
        normals.push(packed_normal(&bytes[i * size + size / 2..], high, xor));
    }
    let (size, count, bytes) = bulk_array(r)?;
    let need_uvs = n
        .checked_mul(uv_sets)
        .ok_or_else(|| bad("texture coordinates", size, count))?;
    if uv_sets == 0 || size != uv_size || count < need_uvs {
        return Err(bad("texture coordinates", size, count));
    }
    for i in 0..n {
        uvs.push(uv(&bytes[i * uv_sets * size..]));
    }
    Ok((normals, uvs))
}

pub(crate) fn skip_colors(r: &mut BinaryReader) -> Result<()> {
    let strip = r.read_bytes(2)?;
    r.skip(4)?; // Stride
    let n = r.read_i32()?;
    if strip[0] & 2 == 0 && n > 0 {
        bulk_array(r)?;
    }
    Ok(())
}

pub(crate) fn read_indices(r: &mut BinaryReader, ctx: &Ctx) -> Result<Vec<u32>> {
    let wide = r.read_bool32()?;
    let (_, _, bytes) = bulk_array(r)?;
    if ctx.at_least(4, 25) {
        r.skip(4)?; // bShouldExpandTo32Bit
    }
    Ok(if wide {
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
