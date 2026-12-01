//! UE1 vertex mesh (`.3d`) deserialization.
//!
//! UT99 (and Unreal 1 generally) stores non-skeletal character meshes as a pair
//! of files: `*_d.3d` holds the triangle topology (vertex indices, byte UVs,
//! per-poly surface flags and texture slot) and `*_a.3d` holds the animation:
//! one packed vertex position per base vertex, per frame. There are no bones;
//! animation is pure vertex morphing, so the reader emits a rigid mesh bound to
//! a single root bone plus one `IrMorphTarget` per animation frame.
//!
//! Layout (cross-checked against the community `UE1-VertexMesh-Blender-IO`
//! importer/exporter, which round-trips real UT99 assets):
//!
//! `*_d.3d`:
//! ```text
//! 48-byte header:
//!   u16 poly_count            (offset 0)
//!   u16 vertex_count          (offset 2)
//!   44 bytes of legacy/unused fields
//! poly_count * 16-byte polygons:
//!   u16 vertex_index[3]       (offsets  0..6)
//!   u8  poly_flags           (offset   6)
//!   u8  _unused              (offset   7)
//!   u8  uv[3][2]             (offsets  8..14, byte U/V per corner)
//!   u8  texture_index        (offset  14)
//!   u8  _unused              (offset  15)
//! ```
//!
//! `*_a.3d`:
//! ```text
//! 4-byte header:
//!   u16 frame_count           (offset 0)
//!   u16 frame_size            (offset 2)
//! frame_count * frame_size bytes; frame_size / vertex_count is 4 (Unreal
//! packed) or 8 (Ion Storm int16). Unreal format packs each vertex as a 32-bit
//! word: X = bits 0..11 (11 bits), Y = bits 11..22 (11 bits), Z = bits 22..32
//! (10 bits), signed and scaled by /8, /8, /4.
//! ```

use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::{
    IrBone, IrInfluence, IrMeshMaterial, IrMeshSection, IrMorphTarget, IrSkeletalMesh, IrSkeleton,
    IrVertex,
};

const DATA_HEADER_SIZE: usize = 48;
const ANIM_HEADER_SIZE: usize = 4;

/// One `.3d` polygon: three base-vertex indices plus per-corner byte UVs.
struct RawPolygon {
    vertex_index: [u16; 3],
    poly_flags: u8,
    uv: [[u8; 2]; 3],
    texture_index: u8,
}

/// Sign-extend the low `bits` bits of `v` to a signed integer.
fn sign_extend(v: u32, bits: u32) -> i32 {
    let sign_bit = 1u32 << (bits - 1);
    let mask = (1u32 << bits) - 1;
    let v = v & mask;
    if v & sign_bit != 0 {
        v as i32 - (1i32 << bits)
    } else {
        v as i32
    }
}

/// Decode one Unreal-packed (32-bit) vertex position. The word holds X/Y/Z as
/// 11/11/10-bit signed integers scaled by /8, /8, /4.
fn decode_packed_vertex(word: u32) -> [f32; 3] {
    [
        sign_extend(word, 11) as f32 / 8.0,
        sign_extend(word >> 11, 11) as f32 / 8.0,
        sign_extend(word >> 22, 10) as f32 / 4.0,
    ]
}

/// Read a complete UE1 vertex mesh from its `*_d.3d` and `*_a.3d` byte streams.
/// `anim` may be the whole animation file; if animation data is absent the mesh
/// is still produced with no morph targets.
pub fn read_vertex_mesh(data: &[u8], anim: &[u8]) -> Result<IrSkeletalMesh> {
    let mut r = BinaryReader::new(data);

    let poly_count = r.read_u16()? as usize;
    let vertex_count = r.read_u16()? as usize;
    // Skip the 44 bytes of legacy/unused header fields.
    r.skip(DATA_HEADER_SIZE - 4)?;

    let mut polys = Vec::with_capacity(poly_count.min(1_000_000));
    for _ in 0..poly_count {
        let mut vertex_index = [0u16; 3];
        for v in &mut vertex_index {
            *v = r.read_u16()?;
        }
        let poly_flags = r.read_u8()?;
        let _unused_color = r.read_u8()?;
        let mut uv = [[0u8; 2]; 3];
        for corner in &mut uv {
            corner[0] = r.read_u8()?;
            corner[1] = r.read_u8()?;
        }
        let texture_index = r.read_u8()?;
        let _unused = r.read_u8()?;
        polys.push(RawPolygon {
            vertex_index,
            poly_flags,
            uv,
            texture_index,
        });
    }

    let frames = read_frames(anim, vertex_count)?;

    Ok(build_mesh(polys, frames))
}

/// Read every animation frame's base-vertex positions. Returns an empty vector
/// when no animation bytes are supplied.
fn read_frames(anim: &[u8], vertex_count: usize) -> Result<Vec<Vec<[f32; 3]>>> {
    if anim.is_empty() {
        return Ok(Vec::new());
    }
    let mut r = BinaryReader::new(anim);
    let frame_count = r.read_u16()? as usize;
    let frame_size = r.read_u16()? as usize;

    if vertex_count == 0 {
        return Ok(Vec::new());
    }
    // Frame size is a multiple of the base-vertex count; the per-vertex stride
    // distinguishes the two historical encodings.
    let stride = frame_size / vertex_count;
    if frame_size % vertex_count != 0 || (stride != 4 && stride != 8) {
        return Err(ParseError::InvalidData {
            offset: ANIM_HEADER_SIZE as u64,
            message: format!(
                "unrecognized UE1 vertex-mesh animation frame size {frame_size} for {vertex_count} vertices"
            ),
        });
    }

    let mut frames = Vec::with_capacity(frame_count.min(1_000_000));
    for _ in 0..frame_count {
        let mut positions = Vec::with_capacity(vertex_count);
        for _ in 0..vertex_count {
            let position = if stride == 4 {
                decode_packed_vertex(r.read_u32()?)
            } else {
                let x = r.read_i16()? as f32 / 256.0;
                let y = r.read_i16()? as f32 / 256.0;
                let z = r.read_i16()? as f32 / 256.0;
                let _pad = r.read_i16()?;
                [x, y, z]
            };
            positions.push(position);
        }
        frames.push(positions);
    }
    Ok(frames)
}

/// Build the canonical mesh: one render vertex per polygon corner (wedge), a
/// single rigid root bone, and one morph target per extra animation frame.
fn build_mesh(polys: Vec<RawPolygon>, frames: Vec<Vec<[f32; 3]>>) -> IrSkeletalMesh {
    let base_positions = frames.first().cloned().unwrap_or_default();

    // Material slots: one per unique texture index, ordered by first use.
    let mut material_of_tex: Vec<Option<usize>> = Vec::new();
    let mut materials: Vec<IrMeshMaterial> = Vec::new();
    let mut section_by_tex: Vec<Vec<u32>> = Vec::new();

    let mut vertices: Vec<IrVertex> = Vec::new();
    let mut vertex_base: Vec<usize> = Vec::new(); // base vertex index per render vertex

    for poly in &polys {
        let tex = poly.texture_index as usize;
        if tex >= material_of_tex.len() {
            material_of_tex.resize(tex + 1, None);
            section_by_tex.resize(tex + 1, Vec::new());
        }
        if material_of_tex[tex].is_none() {
            material_of_tex[tex] = Some(materials.len());
            materials.push(IrMeshMaterial {
                poly_flags: poly.poly_flags as u32,
                texture_ref: poly.texture_index as i32,
                skin_index: poly.texture_index as i32,
            });
        }

        for corner in 0..3 {
            let base = poly.vertex_index[corner] as usize;
            let pos = base_positions.get(base).copied().unwrap_or([0.0; 3]);
            let uv = [
                poly.uv[corner][0] as f32 / 255.0,
                poly.uv[corner][1] as f32 / 255.0,
            ];
            let mut vertex = IrVertex::new(pos, uv);
            // Rigid mesh: every vertex is bound to the single root bone.
            vertex.influences.push(IrInfluence {
                bone: 0,
                weight: 1.0,
            });
            let idx = vertices.len() as u32;
            vertices.push(vertex);
            vertex_base.push(base);
            section_by_tex[tex].push(idx);
        }
    }

    // Reorder indices so each material's run is contiguous (the glTF exporter
    // addresses sections as `[first_index, first_index + index_count)`).
    let mut indices = Vec::with_capacity(vertices.len());
    let mut sections = Vec::new();
    for (tex, run) in section_by_tex.into_iter().enumerate() {
        if run.is_empty() {
            continue;
        }
        sections.push(IrMeshSection {
            material_index: material_of_tex[tex].map(|m| m as i32).unwrap_or(tex as i32),
            first_index: indices.len() as u32,
            index_count: run.len() as u32,
        });
        indices.extend(run);
    }

    let mut mesh = IrSkeletalMesh::new("VertexMesh");
    let mut skeleton = IrSkeleton::new();
    skeleton.add_bone(IrBone::new("root", -1));
    mesh.skeleton = skeleton;
    mesh.vertices = vertices;
    mesh.indices = indices;
    mesh.sections = sections;
    mesh.materials = materials;

    // Morph targets: every frame after the first becomes a delta target.
    for (i, frame) in frames.iter().enumerate().skip(1) {
        let mut target = IrMorphTarget::new(format!("frame_{i}"));
        for &base in &vertex_base {
            let delta = match (frame.get(base), base_positions.get(base)) {
                (Some(f), Some(b)) => [f[0] - b[0], f[1] - b[1], f[2] - b[2]],
                _ => [0.0; 3],
            };
            target.position_deltas.push(delta);
        }
        mesh.morph_targets.push(target);
    }

    mesh
}
