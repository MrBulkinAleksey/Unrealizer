//! UE2 `UStaticMesh` deserialization (UEViewer `UnMesh2.h` /
//! `UnMesh2.cpp` `UStaticMesh::Serialize` / `ConvertMesh`).
//!
//! A UE2 StaticMesh stores render geometry as parallel streams: a float
//! position+normal vertex stream, a color/alpha stream each, one UV stream per
//! set, and two uint16 index buffers. Sections describe index runs (first
//! index + face count); materials are assigned to sections by order (section
//! *i* uses material *i*, per `ConvertMesh`).
//!
//! The collision tree (kDOP / `FStaticMeshCollision*`) is intentionally
//! dropped — UEViewer skips it the same way (`goto skip_remaining`), and the
//! per-game layouts differ. This reader supports the standard UE2 (UT2003 /
//! UT2004 / UE2Runtime) layout at package version >= 112; game-specific paths
//! (Bioshock, Vanguard, UE2X engine) return `Unsupported`.
//!
//! Output is a static `IrSkeletalMesh` (no skeleton, no influences). The glTF
//! and FBX exporters treat influence-less meshes as static, so this reader
//! plugs straight into both without any skin data.

use crate::assets::common::{ensure_count, export_reader, PkgReader};
use crate::error::{ParseError, Result};
use crate::ir::{IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrVertex};
use crate::package::{ExportEntry, Package};

/// `FStaticMeshSection`: position + index-run metadata for one material slot.
struct RawSection {
    is_strip: bool,
    first_index: u32,
    num_faces: u32,
}

/// A parsed vertex: float position + normal (UVs come from the UV stream).
struct RawVertex {
    position: [f32; 3],
    normal: [f32; 3],
}

/// Parse a UE2 `UStaticMesh` export into a static IR mesh (no skeleton, no
/// skinning influences). To the exporters this reads as a static mesh: FBX
/// emits a plain `Mesh` model with no `Skin` deformer, and glTF the same.
pub(super) fn parse_static_mesh(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<IrSkeletalMesh> {
    let mut r = export_reader(pkg, export, data)?;

    // UObject::Serialize: script-property tag list. Materials are a serialized
    // property here (`Materials`, an array of FStaticMeshMaterial whose
    // elements are themselves tagged lists), giving each section's material.
    // UPrimitive::Serialize: bounds.
    let props =
        crate::assets::common::read_property_list_ue12_struct_arrays(&mut r, pkg, &["Materials"])?;
    let section_materials = materials_from_props(pkg, &props);
    let _bounds = crate::assets::common::read_fbox(&mut r)?;
    let _sphere = crate::assets::common::read_fsphere(&mut r)?;

    // Unreal II (version 110) already writes the version-112 layout.
    if r.version < 112 && !pkg.header.is_unreal2() {
        return Err(ParseError::Unsupported(format!(
            "UE2 StaticMesh for package version {} (< 112) is not supported yet",
            r.version
        )));
    }

    // Sections.
    let section_count = ensure_count(r.read_array_count()?, "sections")?;
    let mut sections = Vec::with_capacity(section_count.min(1024));
    for _ in 0..section_count {
        let is_strip = r.read_i32()? != 0;
        let first_index = r.read_u16()? as u32;
        let _first_vertex = r.read_u16()?;
        let _last_vertex = r.read_u16()?;
        let _f_e = r.read_u16()?;
        let num_faces = r.read_u16()? as u32;
        sections.push(RawSection {
            is_strip,
            first_index,
            num_faces,
        });
    }

    // Serialized a second time (UPrimitive field duplicated in the stream).
    let _bounds2 = crate::assets::common::read_fbox(&mut r)?;

    if pkg.header.is_uc2() {
        // UC2 adds a quantization header (`is_uc2` guarantees version >= 135):
        // f120, VectorScale, four ints (>= 135) and VectorBase (>= 137).
        r.skip(12 + 12 + 16)?;
        if r.version >= 137 {
            r.skip(12)?;
        }
        // Licensee 1 packs vertices and moves the streams to .xpr files
        // (UEViewer); licensee 0 packages keep the plain UE2 layout.
        if pkg.header.licensee_version == 1 {
            return Err(ParseError::Unsupported(format!(
                "UC2 StaticMesh {}: its triangles are stored in the Xbox .xpr resource files, which Unrealizer does not read yet",
                export.object_name
            )));
        }
    }

    // Vertex stream: TArray<FStaticMeshVertex> + Revision.
    let vertex_count = ensure_count(r.read_array_count()?, "vertex stream")?;
    let mut vertices = Vec::with_capacity(vertex_count);
    for _ in 0..vertex_count {
        let position = r.read_fvector()?;
        let normal = r.read_fvector()?;
        vertices.push(RawVertex {
            position: [position.x, position.y, position.z],
            normal: [normal.x, normal.y, normal.z],
        });
    }
    let _vertex_revision = r.read_i32()?;

    // Color stream: TArray<FColor> + Revision (skipped).
    skip_color_stream(&mut r)?;
    // Alpha stream: same.
    skip_color_stream(&mut r)?;

    // UV streams: one TArray<FMeshUVFloat> + two ints per set.
    let uv_set_count = ensure_count(r.read_array_count()?, "UV streams")?;
    let mut uvs: Vec<Vec<[f32; 2]>> = Vec::with_capacity(uv_set_count);
    for _ in 0..uv_set_count {
        let count = ensure_count(r.read_array_count()?, "UV stream")?;
        let mut set = Vec::with_capacity(count);
        for _ in 0..count {
            let u = r.read_f32()?;
            let v = r.read_f32()?;
            set.push([u, v]);
        }
        let _f10 = r.read_i32()?;
        let _f1c = r.read_i32()?;
        uvs.push(set);
    }

    // Index buffers: TArray<uint16> + Revision each.
    let indices = read_index_stream(&mut r)?;
    let _indices2 = read_index_stream(&mut r)?;

    // Collision reference object (f108) — dropped.
    let _f108 = r.read_compact_index()?;

    // UC2 index buffers are triangle strips. A strip section's `NumFaces`
    // counts its triangles, so the strip spans `NumFaces + 2` indices (every
    // UC2 section checked runs exactly to the next section's `FirstIndex`).
    let (sections, indices) = if pkg.header.is_uc2() {
        strips_to_lists(&sections, &indices)
    } else {
        (sections, indices)
    };
    let mut mesh = build_mesh(
        export,
        &sections,
        &vertices,
        uvs.first().map(|v| &**v),
        &indices,
    )?;
    // One material slot per section (section i -> material i).
    mesh.materials = (0..sections.len())
        .map(|i| IrMeshMaterial {
            poly_flags: 0,
            texture_ref: section_materials.get(i).copied().unwrap_or(0),
            skin_index: i as i32,
        })
        .collect();
    Ok(mesh)
}

/// Turn each strip section into a triangle list (flipping every other
/// triangle to keep winding and dropping degenerate ones), while passing
/// non-strip (`is_strip == false`) sections through as triangle lists.
fn strips_to_lists(sections: &[RawSection], strip: &[u32]) -> (Vec<RawSection>, Vec<u32>) {
    let mut out_sections = Vec::with_capacity(sections.len());
    let mut out = Vec::new();
    for sec in sections {
        let start = (sec.first_index as usize).min(strip.len());
        let first = out.len() as u32;
        if sec.is_strip {
            // A strip of N triangles has N + 2 indices.
            let end = start
                .saturating_add(sec.num_faces as usize + 2)
                .min(strip.len());
            for i in start..end.saturating_sub(2) {
                let (a, b, c) = (strip[i], strip[i + 1], strip[i + 2]);
                if a == b || b == c || a == c {
                    continue;
                }
                if (i - start).is_multiple_of(2) {
                    out.extend([a, b, c]);
                } else {
                    out.extend([b, a, c]);
                }
            }
        } else {
            let count = (sec.num_faces as usize)
                .saturating_mul(3)
                .min(strip.len().saturating_sub(start));
            let tris = count / 3;
            out.extend_from_slice(&strip[start..start + tris * 3]);
        }
        out_sections.push(RawSection {
            is_strip: false,
            first_index: first,
            num_faces: (out.len() as u32 - first) / 3,
        });
    }
    (out_sections, out)
}

fn skip_color_stream(r: &mut PkgReader<'_>) -> Result<()> {
    let count = ensure_count(r.read_array_count()?, "color stream")?;
    r.skip((count * 4) as u64)?; // FColor = 4 bytes
    r.read_i32()?; // Revision
    Ok(())
}

fn read_index_stream(r: &mut PkgReader<'_>) -> Result<Vec<u32>> {
    let count = ensure_count(r.read_array_count()?, "index stream")?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_u16()? as u32);
    }
    r.read_i32()?; // Revision
    Ok(out)
}

fn build_mesh(
    export: &ExportEntry,
    sections: &[RawSection],
    vertices: &[RawVertex],
    uvs: Option<&[[f32; 2]]>,
    indices: &[u32],
) -> Result<IrSkeletalMesh> {
    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());

    for (i, v) in vertices.iter().enumerate() {
        let uv = uvs.and_then(|s| s.get(i)).copied().unwrap_or([0.0, 0.0]);
        let mut ir = IrVertex::new(v.position, uv);
        ir.normal = v.normal;
        mesh.add_vertex(ir);
    }

    // Sections map to material slots by order (section i -> material i).
    for (i, sec) in sections.iter().enumerate() {
        let start = (sec.first_index as usize).min(indices.len());
        let count = (sec.num_faces as usize * 3).min(indices.len().saturating_sub(start));
        if count == 0 {
            continue;
        }
        // Material index = section order.
        let material_index = i as i32;
        mesh.sections.push(IrMeshSection {
            material_index,
            first_index: start as u32,
            index_count: count as u32,
        });
    }

    // Keep the full index buffer so standalone-mesh export can address it.
    mesh.indices = indices.to_vec();

    if mesh.vertices.is_empty() {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "empty static mesh: UE2 StaticMesh {} has no vertices or triangles (saved empty, nothing to convert)",
                export.object_name
            ),
        });
    }
    // A misread layout can still "succeed" (e.g. 31 vertices and no
    // triangles); report that instead of exporting a broken mesh.
    let indexed = mesh.sections.iter().flat_map(|s| {
        let start = s.first_index as usize;
        &mesh.indices[start..start + s.index_count as usize]
    });
    if mesh.sections.is_empty() || indexed.clone().any(|&i| i as usize >= vertices.len()) {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "UE2 StaticMesh {} misread: {} vertices but {} (layout not understood)",
                export.object_name,
                vertices.len(),
                if mesh.sections.is_empty() {
                    "no triangles"
                } else {
                    "indices past the vertex stream"
                }
            ),
        });
    }

    Ok(mesh)
}
/// The `Material` object ref (raw package index) of each `Materials` entry.
fn materials_from_props(pkg: &Package, props: &[crate::assets::common::Ue12Property]) -> Vec<i32> {
    let Some(list) = props
        .iter()
        .find(|p| p.name == "Materials" && p.type_id == 9)
    else {
        return Vec::new();
    };
    let mut r = PkgReader::new(&list.value, pkg);
    let Ok(count) = r.read_compact_index() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for _ in 0..count.clamp(0, 256) {
        let Ok(fields) = crate::assets::common::read_property_list_ue12(&mut r, pkg) else {
            break;
        };
        let material = fields
            .iter()
            .find(|f| f.name == "Material")
            .and_then(|f| f.as_object())
            .map_or(0, |o| o.to_raw());
        out.push(material);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_to_lists_handles_strip_and_triangle_list_sections() {
        let sections = [
            RawSection {
                is_strip: true,
                first_index: 0,
                num_faces: 2,
            },
            RawSection {
                is_strip: false,
                first_index: 4,
                num_faces: 2,
            },
        ];
        // Strip of 2 triangles: [0, 1, 2, 3] -> (0,1,2), (2,1,3).
        // List: [4, 5, 6, 7, 8, 9] -> unchanged.
        let indices = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let (out_secs, out_idx) = strips_to_lists(&sections, &indices);
        assert_eq!(out_secs.len(), 2);
        assert_eq!((out_secs[0].first_index, out_secs[0].num_faces), (0, 2));
        assert_eq!((out_secs[1].first_index, out_secs[1].num_faces), (6, 2));
        assert_eq!(out_idx, vec![0, 1, 2, 2, 1, 3, 4, 5, 6, 7, 8, 9]);
    }

    #[test]
    fn strips_to_lists_keeps_the_last_two_indices_of_each_strip() {
        // A UC2 flat plane: one strip section, NumFaces 2, four indices.
        // Reading only NumFaces indices left it with no triangles at all.
        let sections = [RawSection {
            is_strip: true,
            first_index: 0,
            num_faces: 2,
        }];
        let (out_secs, out_idx) = strips_to_lists(&sections, &[1, 2, 0, 3]);
        assert_eq!(out_secs[0].num_faces, 2);
        assert_eq!(out_idx, vec![1, 2, 0, 0, 2, 3]);
    }
}
