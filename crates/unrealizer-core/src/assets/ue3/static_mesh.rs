//! UE3 `UStaticMesh` deserialization (UEViewer `UnMesh3.cpp`
//! `UStaticMesh3::Serialize` / `FStaticMeshLODModel3`), package versions
//! 472..685 (UT3 is 512).
//!
//! Layout: tagged properties, `Bounds`, `BodySetup`, bulk `kDOPNodes`, bulk
//! `kDOPTriangles` (v0, v1, v2, material as int16: the collision mesh),
//! `InternalVersion`, a name array (InternalVersion >= 17 below ArVer 593),
//! then `TArray<FStaticMeshLODModel3>`. Only LOD 0 is read.

use crate::assets::common::{export_reader, safe_vec_capacity, PkgReader};
use crate::error::{ParseError, Result};
use crate::ir::{IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrVertex};
use crate::package::{ExportEntry, Package};

use super::material::{export_bytes, tagged, tagged_len, Tagged};
use super::mesh::{tangent_with_sign, unpack_normal};
use super::props;

/// A UE3 static mesh: render geometry, the kDOP collision triangles
/// (indices into the same vertex list) and the simple collision shapes of
/// its `RB_BodySetup`.
pub struct Ue3StaticMesh {
    pub mesh: IrSkeletalMesh,
    pub collision: Vec<[u32; 3]>,
    pub hulls: Vec<ConvexHull>,
    pub lightmap_uv: usize,
}

/// One simple collision shape as a closed triangle mesh in mesh space:
/// a `KConvexElem` as stored, a `KBoxElem` as its 8 corners.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvexHull {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[u32; 3]>,
}

pub fn parse_static_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Ue3StaticMesh> {
    let version = pkg.header.version;
    if !(472..686).contains(&version) {
        return Err(ParseError::Unsupported(format!(
            "UE3 StaticMesh for package version {version} (only 472..685 is implemented)"
        )));
    }
    let mut r = export_reader(pkg, export, data)?;
    props::skip_net_index(&mut r)?;
    let mut lightmap_uv = 0;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.name == "LightMapCoordinateIndex" && tag.is_type("IntProperty") && tag.size == 4 {
            lightmap_uv = r.read_i32()?.max(0) as usize;
        } else {
            props::skip_value(&mut r, &tag)?;
        }
    }

    r.skip(28)?; // Bounds: FBoxSphereBounds
    let body_setup = r.read_i32()?;
    skip_bulk(&mut r)?; // kDOPNodes
    let tri_size = r.read_i32()?;
    let tri_count = count(&mut r)?;
    if tri_count > 0 && tri_size != 8 {
        return Err(bad(
            &r,
            format!("kDOP triangle size {tri_size}, expected 8"),
        ));
    }
    let mut collision = Vec::with_capacity(safe_vec_capacity(tri_count, r.remaining(), 8));
    for _ in 0..tri_count {
        let v = [r.read_u16()?, r.read_u16()?, r.read_u16()?];
        let _material = r.read_u16()?;
        collision.push(v.map(u32::from));
    }
    let internal_version = r.read_i32()?;
    if internal_version >= 17 && version < 593 {
        let names = count(&mut r)?;
        r.skip(names as u64 * 8)?;
    }
    if count(&mut r)? == 0 {
        return Err(bad(&r, "static mesh has no LODs".into()));
    }

    // ---- FStaticMeshLODModel3 (LOD 0) ----
    skip_bulk_data(&mut r)?;
    let section_count = count(&mut r)?;
    let is_ut3_xbox360 = pkg.is_ut3_xbox360();
    let mut sections = Vec::with_capacity(safe_vec_capacity(section_count, r.remaining(), 16));
    for _ in 0..section_count {
        let material = r.read_i32()?;
        let _f10 = r.read_i32()?;
        let _f14 = r.read_i32()?;
        if version >= 473 {
            let _shadow = r.read_i32()?;
        }
        let first_index = r.read_i32()?;
        let num_faces = r.read_i32()?;
        let _first_vertex = r.read_i32()?;
        let _last_vertex = r.read_i32()?;
        if version >= 492 {
            let _index = r.read_i32()?;
        }
        if version >= 514 && !is_ut3_xbox360 {
            // f30: TArray<TArray<int>[2]>-like pairs; count of int pairs.
            let n = count(&mut r)?;
            r.skip(n as u64 * 8)?;
        }
        sections.push((material, first_index, num_faces));
    }

    // Vertex stream: VertexSize, NumVerts, bulk FVector.
    let _vertex_size = r.read_i32()?;
    let _num_verts = r.read_i32()?;
    let elem = r.read_i32()?;
    let n = count(&mut r)?;
    if elem != 12 {
        return Err(bad(&r, format!("vertex element size {elem}, expected 12")));
    }
    let mut positions = Vec::with_capacity(safe_vec_capacity(n, r.remaining(), 12));
    for _ in 0..n {
        let v = r.read_fvector()?;
        positions.push([v.x, v.y, v.z]);
    }

    // UV stream: NumTexCoords, ItemSize, NumVerts, bUseFullPrecisionUVs,
    // bulk items (normals, color below 615, UVs).
    let num_uv = r.read_i32()?;
    let _item_size = r.read_i32()?;
    let _uv_verts = r.read_i32()?;
    let full = if version >= 474 {
        r.read_i32()? != 0
    } else {
        true
    };
    let normals: i32 = if version < 477 { 12 } else { 8 };
    let color: i32 = if (434..615).contains(&version) { 4 } else { 0 };
    let uv_size: i32 = if full { 8 } else { 4 };
    let elem = r.read_i32()?;
    let uv_count = count(&mut r)?;
    if !(1..=8).contains(&num_uv) || elem != normals + color + uv_size * num_uv {
        return Err(bad(&r, format!("UV item size {elem} for {num_uv} UV sets")));
    }
    if uv_count != positions.len() {
        return Err(bad(
            &r,
            format!("{uv_count} UV items for {} vertices", positions.len()),
        ));
    }
    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());
    mesh.additional_uvs = (1..num_uv).map(|_| Vec::with_capacity(uv_count)).collect();
    for pos in &positions {
        let tangent = unpack_normal(r.read_u32()?);
        let binormal = if version < 477 {
            Some(unpack_normal(r.read_u32()?))
        } else {
            None
        };
        let packed_normal = r.read_u32()?;
        if color != 0 {
            mesh.vertex_colors.push(read_vertex_color(&mut r)?);
        }
        let mut read_uv = || -> Result<[f32; 2]> {
            if full {
                Ok([r.read_f32()?, r.read_f32()?])
            } else {
                Ok([half(r.read_u16()?), half(r.read_u16()?)])
            }
        };
        let uv = read_uv()?;
        for channel in &mut mesh.additional_uvs {
            channel.push(read_uv()?);
        }
        let mut vertex = IrVertex::new(*pos, uv);
        vertex.normal = unpack_normal(packed_normal);
        vertex.tangent = tangent_with_sign(tangent, binormal, vertex.normal, packed_normal);
        mesh.add_vertex(vertex);
    }
    if version >= 615 {
        let _item = r.read_i32()?;
        if r.read_i32()? != 0 {
            let elem = r.read_i32()?;
            let n = count(&mut r)?;
            if elem == 4 && n == mesh.vertices.len() {
                for _ in 0..n {
                    mesh.vertex_colors.push(read_vertex_color(&mut r)?);
                }
            } else {
                skip_bulk_items(&mut r, elem, n)?;
            }
        }
    }
    if mesh.vertex_colors.iter().all(|color| *color == [255; 4]) {
        mesh.vertex_colors.clear();
    }
    if version < 686 {
        let _item = r.read_i32()?;
        let _n = r.read_i32()?;
        skip_bulk(&mut r)?; // shadow volume stream
    }
    let _num_verts = r.read_i32()?;
    let elem = r.read_i32()?;
    let index_count = count(&mut r)?;
    if elem != 2 {
        return Err(bad(&r, format!("index element size {elem}, expected 2")));
    }
    let mut indices = Vec::with_capacity(safe_vec_capacity(index_count, r.remaining(), 2));
    for _ in 0..index_count {
        indices.push(r.read_u16()? as u32);
    }

    // Sections become material slots (in section order) over index runs.
    for (slot, &(material, first, faces)) in sections.iter().enumerate() {
        mesh.materials.push(IrMeshMaterial {
            texture_ref: material,
            skin_index: slot as i32,
            ..Default::default()
        });
        let start = first.max(0) as usize;
        let end = (start + faces.max(0) as usize * 3).min(indices.len());
        let first_index = mesh.indices.len() as u32;
        mesh.indices
            .extend_from_slice(&indices[start.min(end)..end]);
        if mesh.indices.len() as u32 == first_index {
            continue; // an empty section (NumFaces 0) keeps only its slot
        }
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index,
            index_count: mesh.indices.len() as u32 - first_index,
        });
    }
    let vertex_count = mesh.vertices.len() as u32;
    if mesh.indices.iter().any(|&i| i >= vertex_count) {
        return Err(bad(&r, "index out of range".into()));
    }
    collision.retain(|t| t.iter().all(|&i| i < vertex_count));
    let hulls = body_setup_hulls(pkg, data, body_setup);
    Ok(Ue3StaticMesh {
        mesh,
        collision,
        hulls,
        lightmap_uv,
    })
}

/// The convex and box elements of `RB_BodySetup` export `reference`
/// (`AggGeom`, UEViewer/UE3 `FKAggregateGeom`). Sphere and capsule
/// elements are not converted.
fn body_setup_hulls(pkg: &Package, data: &[u8], reference: i32) -> Vec<ConvexHull> {
    let Some(bytes) = export_bytes(pkg, data, reference) else {
        return Vec::new();
    };
    let Some(tags) = bytes.get(4..).and_then(|b| tagged(pkg, b)) else {
        return Vec::new(); // skip NetIndex, then the tag list
    };
    let Some((_, agg)) = tags.iter().find(|(t, _)| t.name == "AggGeom") else {
        return Vec::new();
    };
    let mut hulls = Vec::new();
    for (tag, payload) in tagged(pkg, agg).unwrap_or_default() {
        let elements = struct_array(pkg, payload);
        match tag.name.as_str() {
            "ConvexElems" => hulls.extend(
                elements
                    .iter()
                    .filter_map(|e| convex_hull(e, pkg.reverse_bytes)),
            ),
            "BoxElems" => hulls.extend(
                elements
                    .iter()
                    .filter_map(|e| box_hull(e, pkg.reverse_bytes)),
            ),
            _ => {}
        }
    }
    hulls
}

fn read_i32_endian(bytes: [u8; 4], big_endian: bool) -> i32 {
    if big_endian {
        i32::from_be_bytes(bytes)
    } else {
        i32::from_le_bytes(bytes)
    }
}

/// The elements of an array-of-structs payload, each a tagged list.
fn struct_array<'a>(pkg: &Package, payload: &'a [u8]) -> Vec<Tagged<'a>> {
    let mut out = Vec::new();
    let Some(n) = payload
        .get(..4)
        .map(|b| read_i32_endian(b.try_into().unwrap(), pkg.reverse_bytes))
    else {
        return out;
    };
    let mut rest = &payload[4..];
    for _ in 0..n.clamp(0, 10_000) {
        let Some((tags, len)) = tagged_len(pkg, rest) else {
            break;
        };
        out.push(tags);
        rest = &rest[len.min(rest.len())..];
    }
    out
}

fn field<'a>(tags: &Tagged<'a>, name: &str) -> Option<&'a [u8]> {
    tags.iter().find(|(t, _)| t.name == name).map(|(_, p)| *p)
}

fn f32s(bytes: &[u8], big_endian: bool) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| {
            let raw: [u8; 4] = c.try_into().unwrap();
            if big_endian {
                f32::from_be_bytes(raw)
            } else {
                f32::from_le_bytes(raw)
            }
        })
        .collect()
}

/// `KConvexElem`: `VertexData` (array of FVector) and `FaceTriData`
/// (array of int, three per triangle).
fn convex_hull(tags: &Tagged<'_>, big_endian: bool) -> Option<ConvexHull> {
    let vertices: Vec<[f32; 3]> = f32s(field(tags, "VertexData")?.get(4..)?, big_endian)
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    let indices: Vec<u32> = field(tags, "FaceTriData")?
        .get(4..)?
        .chunks_exact(4)
        .map(|c| {
            let raw: [u8; 4] = c.try_into().unwrap();
            if big_endian {
                u32::from_be_bytes(raw)
            } else {
                u32::from_le_bytes(raw)
            }
        })
        .collect();
    let triangles: Vec<[u32; 3]> = indices
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .filter(|t| t.iter().all(|&i| (i as usize) < vertices.len()))
        .collect();
    (!triangles.is_empty()).then_some(ConvexHull {
        vertices,
        triangles,
    })
}

/// `KBoxElem`: transform `TM` (FMatrix, rows X/Y/Z axes then origin) and
/// full extents `X`, `Y`, `Z`.
fn box_hull(tags: &Tagged<'_>, big_endian: bool) -> Option<ConvexHull> {
    let m = f32s(field(tags, "TM")?, big_endian);
    if m.len() != 16 {
        return None;
    }
    let extent = |name| field(tags, name).and_then(|p| f32s(p, big_endian).first().copied());
    let half = [extent("X")? / 2.0, extent("Y")? / 2.0, extent("Z")? / 2.0];
    let vertices = (0..8)
        .map(|corner| {
            let local: [f32; 3] = std::array::from_fn(|k| {
                if corner >> k & 1 == 1 {
                    half[k]
                } else {
                    -half[k]
                }
            });
            std::array::from_fn(|c| {
                local[0] * m[c] + local[1] * m[4 + c] + local[2] * m[8 + c] + m[12 + c]
            })
        })
        .collect();
    // Corner bit k set = +half on axis k.
    const FACES: [[u32; 4]; 6] = [
        [0, 2, 6, 4],
        [1, 5, 7, 3],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 1, 3, 2],
        [4, 6, 7, 5],
    ];
    let triangles = FACES
        .iter()
        .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
        .collect();
    Some(ConvexHull {
        vertices,
        triangles,
    })
}

fn count(r: &mut PkgReader<'_>) -> Result<usize> {
    let n = r.read_i32()?;
    if !(0..=50_000_000).contains(&n) || (n as usize) > r.remaining() {
        return Err(bad(r, format!("implausible array count {n}")));
    }
    Ok(n as usize)
}

/// Skip a `BulkSerialize`d array: ElementSize, count, payload.
fn skip_bulk(r: &mut PkgReader<'_>) -> Result<()> {
    let elem = r.read_i32()?;
    let n = count(r)?;
    skip_bulk_items(r, elem, n)
}

fn skip_bulk_items(r: &mut PkgReader<'_>, elem: i32, n: usize) -> Result<()> {
    if !(0..=4096).contains(&elem) {
        return Err(bad(r, format!("implausible bulk element size {elem}")));
    }
    r.skip(elem as u64 * n as u64)
}

fn read_vertex_color(r: &mut PkgReader<'_>) -> Result<[u8; 4]> {
    let [b, g, red, a] = r.read_u32()?.to_le_bytes();
    Ok([red, g, b, a])
}

/// Skip an `FUntypedBulkData` (header + inline payload unless stored
/// elsewhere or unused).
fn skip_bulk_data(r: &mut PkgReader<'_>) -> Result<()> {
    let flags = r.read_u32()?;
    let _count = r.read_i32()?;
    let size = r.read_i32()?;
    let _offset = r.read_i32()?;
    if flags & (0x01 | 0x20) == 0 {
        r.skip(size.max(0) as u64)?;
    }
    Ok(())
}

fn bad(r: &PkgReader<'_>, message: String) -> ParseError {
    ParseError::InvalidData {
        offset: r.pos(),
        message,
    }
}

fn half(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1F) as i32;
    let frac = (h & 0x3FF) as f32;
    match exp {
        0 => sign * frac * 2f32.powi(-24),
        31 => sign * f32::INFINITY,
        _ => sign * (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::{BinaryWriter, Endianness};
    use crate::package::{
        EngineGeneration, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG,
    };

    #[test]
    fn parses_ut3_xbox360_v514_big_endian_without_section_f30() {
        let mut w = BinaryWriter::with_endianness(Endianness::Big);
        w.write_i32(0); // NetIndex
        w.write_i32(0); // "None" terminator (index)
        w.write_i32(0); // "None" terminator (number)
        w.write_bytes(&[0u8; 28]); // Bounds: FBoxSphereBounds
        w.write_i32(0); // BodySetup (null)
                        // kDOPNodes: elem_size=0, count=0
        w.write_i32(0);
        w.write_i32(0);
        // kDOPTriangles: elem_size=8, count=0
        w.write_i32(8);
        w.write_i32(0);
        w.write_i32(16); // InternalVersion (< 17 -> no name array)
        w.write_i32(1); // LOD count = 1

        // LOD 0: FUntypedBulkData (unused -> skip payload)
        w.write_u32(0x20);
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);

        // Sections: count = 1 (v514 UT3 Xbox 360 omits f30)
        w.write_i32(1);
        w.write_i32(0); // material
        w.write_i32(0); // f10
        w.write_i32(0); // f14
        w.write_i32(1); // shadow
        w.write_i32(0); // first_index
        w.write_i32(1); // num_faces
        w.write_i32(0); // first_vertex
        w.write_i32(2); // last_vertex
        w.write_i32(0); // index

        // Vertex stream: 3 positions
        w.write_i32(12); // vertex_size
        w.write_i32(3); // num_verts
        w.write_i32(12); // elem size
        w.write_i32(3); // bulk count
        for p in [[0.0f32, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 10.0, 0.0]] {
            w.write_f32(p[0]);
            w.write_f32(p[1]);
            w.write_f32(p[2]);
        }

        // UV stream: two full-precision sets (8 normals + 4 color + 16 UV bytes).
        w.write_i32(2); // num_uv
        w.write_i32(28); // item_size
        w.write_i32(3); // uv_verts
        w.write_i32(1); // full precision
        w.write_i32(28); // bulk elem size
        w.write_i32(3); // bulk count
        let lightmap_uvs = [[0.125, 0.25], [0.75, 0.25], [0.125, 0.875]];
        for (i, [u, v]) in lightmap_uvs.into_iter().enumerate() {
            w.write_u32(u32::from_le_bytes([255, 128, 128, 128]));
            let sign = if i == 1 { 0 } else { 255 };
            w.write_u32(u32::from_le_bytes([128, 128, 255, sign]));
            w.write_u32(0x80402010); // BGRA color
            w.write_f32(0.0);
            w.write_f32(0.0);
            w.write_f32(u);
            w.write_f32(v);
        }

        // Shadow volume stream (version < 686)
        w.write_i32(0); // item
        w.write_i32(0); // n
        w.write_i32(4); // bulk elem
        w.write_i32(0); // bulk count

        // Index stream: 3 u16 indices
        w.write_i32(3); // num_verts
        w.write_i32(2); // elem size
        w.write_i32(3); // bulk count
        w.write_u16(0);
        w.write_u16(1);
        w.write_u16(2);

        let data = w.into_bytes();
        let pkg = Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue3,
                version: 514,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: "None".into(),
                package_flags: 0,
                name_count: 1,
                name_offset: 0,
                export_count: 1,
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
            names: vec![NameTableEntry {
                name: "None".into(),
                ..Default::default()
            }],
            imports: Vec::new(),
            exports: vec![ExportEntry {
                class: ObjectRef::Null,
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "SM_Xbox360".into(),
                flags: 0,
                serial_size: data.len() as i64,
                serial_offset: 0,
            }],
            reverse_bytes: true,
            source_dir: None,
        };

        let parsed = parse_static_mesh(&pkg, &pkg.exports[0], &data).unwrap();
        assert_eq!(parsed.mesh.vertices.len(), 3);
        assert_eq!(parsed.mesh.indices, vec![0, 1, 2]);
        assert_eq!(parsed.mesh.sections.len(), 1);
        assert_eq!(parsed.mesh.additional_uvs, vec![lightmap_uvs]);
        assert_eq!(parsed.mesh.vertex_colors, vec![[64, 32, 16, 128]; 3]);
        let signs: Vec<_> = parsed
            .mesh
            .vertices
            .iter()
            .map(|v| v.tangent.unwrap()[3])
            .collect();
        assert_eq!(signs, [1.0, -1.0, 1.0]);

        let gltf = crate::export::gltf::export_mesh(&parsed.mesh, "mesh.bin").unwrap();
        let json: serde_json::Value = serde_json::from_str(&gltf.json).unwrap();
        let attributes = &json["meshes"][0]["primitives"][0]["attributes"];
        let uv1 = attributes["TEXCOORD_1"].as_u64().unwrap() as usize;
        let accessor = &json["accessors"][uv1];
        let view = &json["bufferViews"][accessor["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let values: Vec<_> = gltf.bin[offset..offset + 24]
            .chunks_exact(4)
            .map(|bytes| f32::from_le_bytes(bytes.try_into().unwrap()))
            .collect();
        assert_eq!(accessor["count"], 3);
        assert_eq!(values, lightmap_uvs.as_flattened());
    }
}
