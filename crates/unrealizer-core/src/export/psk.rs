//! ActorX `.psk` skeletal mesh export: the format UnrealEd (UE2/UE3), UDK,
//! `ucc` `#exec MESH MODELIMPORT` and the Blender PSK add-on all import.
//!
//! Layout follows UEViewer `Exporters/ExportPsk.cpp` / `Psk.h`: chunks
//! `ACTRHEAD`, `PNTS0000`, `VTXW0000`, `FACE0000` (or `FACE3200` above 65536
//! wedges), `MATT0000`, `REFSKELT`, `RAWWEIGHTS`, each a 32-byte header
//! (20-byte id, type flag, element size, element count) plus packed elements.
//!
//! PSK is right-handed; UnrealEd mirrors Y on import. Like UEViewer we write
//! the mirror: point and bone-position Y negated, bone quaternion Y and W
//! negated, and the first two corners of each face swapped. Bone rotations
//! are written as stored in IR, which for UE1-3 sources is the engine's own
//! `FMeshBone` convention (what UnrealEd expects back).

use std::collections::HashMap;

use crate::error::{ParseError, Result};
use crate::ir::IrSkeletalMesh;

const PSK_VERSION: u32 = 20100422;

/// A wedge's position bits and (bone, weight bits) list: wedges with equal keys share a point.
type PointKey = (Vec<u32>, Vec<(u32, u32)>);

pub(crate) fn chunk(out: &mut Vec<u8>, id: &str, size: usize, count: usize) {
    let mut name = [0u8; 20];
    name[..id.len()].copy_from_slice(id.as_bytes());
    out.extend_from_slice(&name);
    out.extend_from_slice(&PSK_VERSION.to_le_bytes());
    out.extend_from_slice(&(size as i32).to_le_bytes());
    out.extend_from_slice(&(count as i32).to_le_bytes());
}

pub(crate) fn fixed_name(out: &mut Vec<u8>, name: &str) {
    let mut buf = [0u8; 64];
    let bytes = name.as_bytes();
    let n = bytes.len().min(63);
    buf[..n].copy_from_slice(&bytes[..n]);
    out.extend_from_slice(&buf);
}

pub(crate) fn f32s(out: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// Write `mesh` as a `.psk`. `material_names[i]` names slot `i` (UnrealEd
/// matches it to a texture on import); missing names become `material_<i>`.
pub fn export_psk(mesh: &IrSkeletalMesh, material_names: &[String]) -> Result<Vec<u8>> {
    let skeleton = &mesh.skeleton;
    if skeleton.bones.is_empty() {
        return Err(ParseError::Unsupported(format!(
            "{}: PSK needs at least one bone",
            mesh.name
        )));
    }

    // Weld wedges into points: same position and same skin weights. Keeping
    // the weights in the key stops coincident points on different bones
    // (a lip and a chin) from being merged, as UEViewer does.
    let mut point_of: HashMap<PointKey, usize> = HashMap::new();
    let mut points: Vec<usize> = Vec::new(); // first wedge of each point
    let mut wedge_point = Vec::with_capacity(mesh.vertices.len());
    for (i, v) in mesh.vertices.iter().enumerate() {
        let key = (
            v.position.iter().map(|x| x.to_bits()).collect(),
            v.influences
                .iter()
                .map(|f| (f.bone, f.weight.to_bits()))
                .collect(),
        );
        let p = *point_of.entry(key).or_insert_with(|| {
            points.push(i);
            points.len() - 1
        });
        wedge_point.push(p);
    }

    // Material slot of each triangle, and each wedge (the slot of a triangle using it).
    let tri_count = mesh.indices.len() / 3;
    let mut tri_slot = vec![0u8; tri_count];
    for s in &mesh.sections {
        let first = (s.first_index / 3) as usize;
        for slot in tri_slot
            .iter_mut()
            .skip(first)
            .take((s.index_count / 3) as usize)
        {
            *slot = s.material_index.clamp(0, 255) as u8;
        }
    }
    let mut wedge_slot = vec![0u8; mesh.vertices.len()];
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        for &w in tri {
            let w = w as usize;
            if w >= mesh.vertices.len() {
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: format!(
                        "{}: index {w} past {} vertices",
                        mesh.name,
                        mesh.vertices.len()
                    ),
                });
            }
            wedge_slot[w] = tri_slot[t];
        }
    }
    let slot_count = mesh
        .materials
        .len()
        .max(tri_slot.iter().map(|&s| s as usize + 1).max().unwrap_or(0))
        .max(1);

    let mut out = Vec::new();
    chunk(&mut out, "ACTRHEAD", 0, 0);

    chunk(&mut out, "PNTS0000", 12, points.len());
    for &w in &points {
        let p = mesh.vertices[w].position;
        f32s(&mut out, &[p[0], -p[1], p[2]]);
    }

    chunk(&mut out, "VTXW0000", 16, mesh.vertices.len());
    for (i, v) in mesh.vertices.iter().enumerate() {
        out.extend_from_slice(&(wedge_point[i] as i32).to_le_bytes());
        f32s(&mut out, &v.uv);
        out.push(wedge_slot[i]);
        out.extend_from_slice(&[0, 0, 0]); // Reserved + Pad
    }

    let wide = mesh.vertices.len() > 65536;
    chunk(
        &mut out,
        if wide { "FACE3200" } else { "FACE0000" },
        if wide { 18 } else { 12 },
        tri_count,
    );
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        for w in [tri[1], tri[0], tri[2]] {
            if wide {
                out.extend_from_slice(&w.to_le_bytes());
            } else {
                out.extend_from_slice(&(w as u16).to_le_bytes());
            }
        }
        out.push(tri_slot[t]);
        out.push(0); // AuxMatIndex
        out.extend_from_slice(&1u32.to_le_bytes()); // SmoothingGroups
    }

    chunk(&mut out, "MATT0000", 88, slot_count);
    for i in 0..slot_count {
        let name = material_names
            .get(i)
            .filter(|n| !n.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("material_{i}"));
        fixed_name(&mut out, &name);
        out.extend_from_slice(&(i as i32).to_le_bytes()); // TextureIndex
        let poly_flags = mesh.materials.get(i).map_or(0, |m| m.poly_flags);
        out.extend_from_slice(&poly_flags.to_le_bytes());
        out.extend_from_slice(&[0u8; 16]); // AuxMaterial, AuxFlags, LodBias, LodStyle
    }

    let children = skeleton.child_indices();
    chunk(&mut out, "REFSKELT", 120, skeleton.bones.len());
    for (i, b) in skeleton.bones.iter().enumerate() {
        fixed_name(&mut out, &b.name);
        out.extend_from_slice(&0u32.to_le_bytes()); // Flags
        out.extend_from_slice(&(children[i].len() as i32).to_le_bytes());
        out.extend_from_slice(&b.parent.max(0).to_le_bytes());
        let q = b.bind_rotation;
        let t = b.bind_translation;
        f32s(&mut out, &[q[0], -q[1], q[2], -q[3]]);
        f32s(&mut out, &[t[0], -t[1], t[2]]);
        f32s(&mut out, &[0.0, 0.0, 0.0, 0.0]); // Length, Size
    }

    let influences: usize = points
        .iter()
        .map(|&w| mesh.vertices[w].influences.len())
        .sum();
    chunk(&mut out, "RAWWEIGHTS", 12, influences);
    for (p, &w) in points.iter().enumerate() {
        for inf in &mesh.vertices[w].influences {
            out.extend_from_slice(&inf.weight.to_le_bytes());
            out.extend_from_slice(&(p as i32).to_le_bytes());
            out.extend_from_slice(&(inf.bone as i32).to_le_bytes());
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ir::{IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrVertex};

    /// Minimal PSK reader for tests: chunk id -> (element size, count, bytes).
    pub(crate) fn read_chunks(data: &[u8]) -> Vec<(String, i32, i32, Vec<u8>)> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + 32 <= data.len() {
            let id = String::from_utf8_lossy(&data[at..at + 20])
                .trim_end_matches('\0')
                .to_string();
            let size = i32::from_le_bytes(data[at + 24..at + 28].try_into().unwrap());
            let count = i32::from_le_bytes(data[at + 28..at + 32].try_into().unwrap());
            let len = (size * count) as usize;
            out.push((id, size, count, data[at + 32..at + 32 + len].to_vec()));
            at += 32 + len;
        }
        out
    }

    #[test]
    fn writes_chunks_and_welds_shared_points() {
        let mut m = IrSkeletalMesh::new("m");
        m.skeleton.add_bone(IrBone::new("root", -1));
        let mut b = IrBone::new("child", 0);
        b.bind_translation = [1.0, 2.0, 3.0];
        b.bind_rotation = [0.1, 0.2, 0.3, 0.9];
        m.skeleton.add_bone(b);
        // Two wedges at the same point (UV seam) + two more.
        for (p, uv) in [
            ([0.0, 1.0, 0.0], [0.0, 0.0]),
            ([0.0, 1.0, 0.0], [0.5, 0.0]),
            ([1.0, 0.0, 0.0], [1.0, 0.0]),
            ([0.0, 0.0, 1.0], [0.0, 1.0]),
        ] {
            let mut v = IrVertex::new(p, uv);
            v.influences.push(IrInfluence {
                bone: 1,
                weight: 1.0,
            });
            m.add_vertex(v);
        }
        m.indices = vec![0, 2, 3, 1, 3, 2];
        m.sections = vec![
            IrMeshSection {
                material_index: 0,
                first_index: 0,
                index_count: 3,
            },
            IrMeshSection {
                material_index: 1,
                first_index: 3,
                index_count: 3,
            },
        ];
        m.materials = vec![IrMeshMaterial::default(); 2];
        let psk = export_psk(&m, &["Body".into()]).unwrap();
        let chunks = read_chunks(&psk);
        let ids: Vec<&str> = chunks.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(
            ids,
            [
                "ACTRHEAD",
                "PNTS0000",
                "VTXW0000",
                "FACE0000",
                "MATT0000",
                "REFSKELT",
                "RAWWEIGHTS"
            ]
        );
        assert_eq!(chunks[1].2, 3, "4 wedges weld into 3 points");
        assert_eq!(chunks[2].2, 4);
        assert_eq!(chunks[6].2, 3, "one influence per point");
        // Y is mirrored.
        assert_eq!(&chunks[1].3[4..8], &(-1.0f32).to_le_bytes());
        // Winding swapped: first face is (2, 0, 3); second face is slot 1.
        let face = &chunks[3].3;
        assert_eq!([face[0], face[2], face[4], face[6]], [2, 0, 3, 0]);
        assert_eq!(face[12 + 6], 1);
        // Material names: given, then generated.
        assert!(chunks[4].3.starts_with(b"Body\0"));
        assert!(chunks[4].3[88..].starts_with(b"material_1\0"));
        // Bone: root parent written as 0, child quaternion Y/W negated.
        let bone1 = &chunks[5].3[120..240];
        assert_eq!(&bone1[72..76], &0i32.to_le_bytes());
        assert_eq!(&bone1[80..84], &(-0.2f32).to_le_bytes());
        assert_eq!(&bone1[88..92], &(-0.9f32).to_le_bytes());
        // Root bone: NumChildren 1.
        assert_eq!(&chunks[5].3[68..72], &1i32.to_le_bytes());
    }
}
