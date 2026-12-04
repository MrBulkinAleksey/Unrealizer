//! Canonical skeletal mesh IR: vertices, indices, sections, and influences.
//!
//! Vertices are canonical float32; positions/UVs are never quantized in IR
//! (quantization happens only at write time, per `shared/conversion-rules.md`).
//! Influences canonicalize to up to 8 `(bone, weight)` slots.

use super::skeleton::IrSkeleton;

/// A single skin influence: bone index + normalized weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IrInfluence {
    pub bone: u32,
    pub weight: f32,
}

/// A render vertex. UV and normal are always present in IR (readers synthesize
/// sensible defaults — e.g. flat normals computed at export — when absent).
#[derive(Debug, Clone, PartialEq)]
pub struct IrVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    /// Authored tangent direction and bitangent sign in Unreal space.
    pub tangent: Option<[f32; 4]>,
    pub uv: [f32; 2],
    /// Up to 8 influences, highest weight first.
    pub influences: Vec<IrInfluence>,
}

impl IrVertex {
    pub fn new(position: [f32; 3], uv: [f32; 2]) -> Self {
        IrVertex {
            position,
            normal: [0.0, 0.0, 1.0],
            tangent: None,
            uv,
            influences: Vec::new(),
        }
    }
}

/// A vertex-animation morph target: per-vertex position deltas from the base
/// mesh. UE1 vertex meshes (`.3d`) store animation as a list of full vertex
/// positions per frame; the reader converts those to deltas here so glTF and
/// other exporters can consume them directly.
#[derive(Debug, Clone, PartialEq)]
pub struct IrMorphTarget {
    pub name: String,
    /// Per-render-vertex position deltas, same length as
    /// `IrSkeletalMesh::vertices`.
    pub position_deltas: Vec<[f32; 3]>,
}

impl IrMorphTarget {
    pub fn new(name: impl Into<String>) -> Self {
        IrMorphTarget {
            name: name.into(),
            position_deltas: Vec::new(),
        }
    }
}

/// A named run of vertex-animation frames (UE1 `FMeshAnimSeq`). Frame 0 of
/// the mesh is the base pose; frame `f > 0` is `morph_targets[f - 1]`.
#[derive(Debug, Clone, PartialEq)]
pub struct IrMorphSequence {
    pub name: String,
    /// First mesh frame of the sequence.
    pub start_frame: u32,
    pub num_frames: u32,
    /// Playback rate in frames per second.
    pub rate: f32,
}

/// One material slot of the mesh.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IrMeshMaterial {
    /// Surface flags (PolyFlags) for the slot.
    pub poly_flags: u32,
    /// Package index of the referenced texture object (0 = none). Resolved into
    /// `IrTexture` during the material/texture phase.
    pub texture_ref: i32,
    /// Which entry of an actor's skin list (UE1 `MultiSkins`, UE2 `Skins`)
    /// replaces this slot's texture: the UE1 mesh texture index, else the
    /// slot index.
    pub skin_index: i32,
}

/// A contiguous run of indices sharing one material slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IrMeshSection {
    pub material_index: i32,
    pub first_index: u32,
    pub index_count: u32,
}

/// A named attachment point on a bone (UE3+ `SkeletalMeshSocket`: muzzle
/// flash, weapon hand grip, ...). Offsets are in the bone's local Unreal
/// space; `rotation` is an Unreal-space quaternion.
#[derive(Debug, Clone, PartialEq)]
pub struct IrSocket {
    pub name: String,
    pub bone: u32,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
}

/// UE1/UE2 `ULodMesh` placement: the engine draws a mesh-space vertex at
/// `RotOrigin * ((v - MeshOrigin) * MeshScale)`. Re-imports into those
/// engines (`#exec MESH ORIGIN` / `SCALE`) need it to stand the model up the
/// same way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegacyMeshPlacement {
    pub origin: [f32; 3],
    /// `FRotator` (pitch, yaw, roll) in 65536-per-turn units.
    pub rotation: [i32; 3],
    pub scale: [f32; 3],
}

impl LegacyMeshPlacement {
    /// The tilt part of `RotOrigin` (pitch and roll, yaw dropped) when it is not
    /// zero: what stands a mesh up whose mesh space is not Z-up (UnWheel cars
    /// use roll 16384). Yaw only turns the model about Z, so stand-alone
    /// views and exports leave it, `MeshOrigin` and `MeshScale` out as before.
    pub fn upright_rotator(&self) -> Option<[i32; 3]> {
        let [pitch, _, roll] = self.rotation;
        (pitch & 0xFFFF != 0 || roll & 0xFFFF != 0).then_some([pitch, 0, roll])
    }
}

/// A skinned mesh bound to a reference skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct IrSkeletalMesh {
    pub name: String,
    pub vertices: Vec<IrVertex>,
    /// Texture coordinate sets after UV0, in channel order with one UV per vertex.
    pub additional_uvs: Vec<Vec<[f32; 2]>>,
    /// Optional linear RGBA vertex colors, in render vertex order.
    pub vertex_colors: Vec<[u8; 4]>,
    pub indices: Vec<u32>,
    pub sections: Vec<IrMeshSection>,
    pub materials: Vec<IrMeshMaterial>,
    /// The reference skeleton this mesh is bound to. For UE1-3 this is the mesh's
    /// embedded `RefSkeleton`; for UE4/5 it is copied from the `USkeleton` asset.
    pub skeleton: IrSkeleton,
    /// Vertex-animation morph targets (UE1 `.3d` vertex meshes; empty for
    /// bone-skinned meshes).
    pub morph_targets: Vec<IrMorphTarget>,
    /// Named frame ranges over `morph_targets` (UE1 vertex animation).
    pub morph_sequences: Vec<IrMorphSequence>,
    /// Attachment points (UE3+ sockets).
    pub sockets: Vec<IrSocket>,
    /// `MeshOrigin` / `RotOrigin` / `MeshScale` of a UE2 skeletal mesh.
    pub legacy_placement: Option<LegacyMeshPlacement>,
}

impl IrSkeletalMesh {
    pub fn new(name: impl Into<String>) -> Self {
        IrSkeletalMesh {
            name: name.into(),
            vertices: Vec::new(),
            additional_uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            sections: Vec::new(),
            materials: Vec::new(),
            skeleton: IrSkeleton::new(),
            morph_targets: Vec::new(),
            morph_sequences: Vec::new(),
            sockets: Vec::new(),
            legacy_placement: None,
        }
    }

    /// Push a vertex, returning its index.
    pub fn add_vertex(&mut self, v: IrVertex) -> u32 {
        let index = self.vertices.len() as u32;
        self.vertices.push(v);
        index
    }

    /// Replace placeholder `[0, 0, 1]` / `[0, 0, 0]` vertex normals (left by
    /// UE1/UE2/UC2 readers) with smooth area-weighted vertex normals. Meshes
    /// that already carry real normals are left untouched.
    pub fn ensure_smooth_normals(&mut self) {
        if !has_placeholder_normals(self) {
            return;
        }
        for (idx, normal) in smooth_vertex_normals(self).into_iter().enumerate() {
            self.vertices[idx].normal = normal;
        }
    }
}

/// True when the mesh has geometry and every vertex carries only a placeholder
/// `[0, 0, 1]` or `[0, 0, 0]` normal.
pub fn has_placeholder_normals(mesh: &IrSkeletalMesh) -> bool {
    !mesh.vertices.is_empty()
        && mesh.indices.len() >= 3
        && mesh
            .vertices
            .iter()
            .all(|v| v.normal == [0.0, 0.0, 1.0] || v.normal == [0.0, 0.0, 0.0])
}

fn weld_key(p: [f32; 3]) -> Option<[i64; 3]> {
    (p[0].is_finite() && p[1].is_finite() && p[2].is_finite()).then(|| {
        [
            (p[0] * 1000.0).round() as i64,
            (p[1] * 1000.0).round() as i64,
            (p[2] * 1000.0).round() as i64,
        ]
    })
}

/// Compute smooth area-weighted outward vertex normals in Unreal left-handed
/// space, welding across UV seams that share a position.
pub fn smooth_vertex_normals(mesh: &IrSkeletalMesh) -> Vec<[f32; 3]> {
    let mut welded: std::collections::HashMap<[i64; 3], [f32; 3]> =
        std::collections::HashMap::with_capacity(mesh.vertices.len());
    let mut fallback = vec![[0.0f32; 3]; mesh.vertices.len()];
    for tri in mesh.indices.chunks_exact(3) {
        let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        if a.max(b).max(c) >= mesh.vertices.len() {
            continue;
        }
        let pa = mesh.vertices[a].position;
        let pb = mesh.vertices[b].position;
        let pc = mesh.vertices[c].position;
        let ab = [pb[0] - pa[0], pb[1] - pa[1], pb[2] - pa[2]];
        let ac = [pc[0] - pa[0], pc[1] - pa[1], pc[2] - pa[2]];
        // Unreal left-handed front faces wind clockwise in screen space (`ac x ab` points outward).
        let n = [
            ac[1] * ab[2] - ac[2] * ab[1],
            ac[2] * ab[0] - ac[0] * ab[2],
            ac[0] * ab[1] - ac[1] * ab[0],
        ];
        for idx in [a, b, c] {
            if let Some(key) = weld_key(mesh.vertices[idx].position) {
                let entry = welded.entry(key).or_insert([0.0; 3]);
                entry[0] += n[0];
                entry[1] += n[1];
                entry[2] += n[2];
            } else {
                fallback[idx][0] += n[0];
                fallback[idx][1] += n[1];
                fallback[idx][2] += n[2];
            }
        }
    }
    mesh.vertices
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let n = weld_key(v.position)
                .and_then(|k| welded.get(&k).copied())
                .unwrap_or(fallback[i]);
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            if len > 1e-8 && len.is_finite() {
                [n[0] / len, n[1] / len, n[2] / len]
            } else {
                [0.0, 0.0, 1.0]
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upright_rotator_keeps_only_the_tilt() {
        let placement = |rotation| LegacyMeshPlacement {
            origin: [0.0, 0.0, 116.0],
            rotation,
            scale: [0.39; 3],
        };
        // Stock UT2004 characters: yaw only, nothing to stand up.
        assert_eq!(placement([0, -16384, 0]).upright_rotator(), None);
        assert_eq!(placement([65536, -16384, 0]).upright_rotator(), None);
        // UnWheel FormulaCar.
        assert_eq!(
            placement([0, -16384, 16384]).upright_rotator(),
            Some([0, 0, 16384])
        );
    }

    #[test]
    fn ensure_smooth_normals_replaces_placeholders_only() {
        let mut mesh = IrSkeletalMesh::new("tri");
        // Unreal CW triangle (0,0,0)->(0,0,1)->(1,0,0) has ac x ab = (0, -1, 0).
        mesh.add_vertex(IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]));
        mesh.add_vertex(IrVertex::new([0.0, 0.0, 1.0], [0.0, 0.0]));
        mesh.add_vertex(IrVertex::new([1.0, 0.0, 0.0], [0.0, 0.0]));
        mesh.indices = vec![0, 1, 2];
        mesh.ensure_smooth_normals();
        for v in &mesh.vertices {
            assert!((v.normal[1] - (-1.0)).abs() < 1e-5, "{:?}", v.normal);
        }

        // Custom real normals stay untouched.
        mesh.vertices[0].normal = [1.0, 0.0, 0.0];
        mesh.ensure_smooth_normals();
        assert_eq!(mesh.vertices[0].normal, [1.0, 0.0, 0.0]);
    }

    #[test]
    fn closed_tetrahedron_normals_point_outward_and_weld_seams() {
        // Right-handed glTF vertices transformed back to Unreal ([x, z, y] is its own inverse):
        // glTF CCW faces map to indices with outward (pb'-pa') x (pc'-pa').
        let mut mesh = IrSkeletalMesh::new("tet");
        let pts = [
            [0.0f32, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
        ];
        // Four Unreal CW outward faces (in glTF [x,z,y], each becomes CCW outward):
        // v0=(0,0,0), v1=(1,0,0), v2=(0,1,0), v3=(0,0,1)
        // face -Z (0,0,1): wait - in glTF y'=z, z'=y -> v0=(0,0,0), v1=(1,0,0), v2=(0,0,1), v3=(0,1,0)
        // Check: in glTF, +Y=up: outward bottom (-Y) = (0,1,2) in [x,z,y]?
        // (1,0,0)x(0,0,1) = (0,-1,0) -> outward -Y in glTF! In Unreal that's [0,1,2] -> n=(0,0,-1) outward!
        for (i, &p) in pts.iter().enumerate() {
            mesh.add_vertex(IrVertex::new(p, [i as f32 * 0.1, 0.0]));
        }
        // Duplicate seam vertex at pts[3] with different UV.
        mesh.add_vertex(IrVertex::new(pts[3], [0.9, 0.9]));
        mesh.indices = vec![
            0, 1, 2, // base face (normal -Z)
            0, 2, 3, // side face (normal -X)
            0, 3, 1, // side face (normal -Y)
            1, 3, 2, // slanted face (normal +1,+1,+1)
        ];
        // Adjust face winding above? Let's verify face (0,1,2):
        // pa=(0,0,0), pb=(1,0,0), pc=(0,1,0): ab=(1,0,0), ac=(0,1,0), ac x ab = (0,0,-1) OUTWARD!
        // face (0,2,3): pa=(0,0,0), pb=(0,1,0), pc=(0,0,1): ab=(0,1,0), ac=(0,0,1), ac x ab = (-1,0,0) OUTWARD!
        // face (0,3,1): pa=(0,0,0), pb=(0,0,1), pc=(1,0,0): ab=(0,0,1), ac=(1,0,0), ac x ab = (0,-1,0) OUTWARD!
        // face (1,3,2): pa=(1,0,0), pb=(0,0,1), pc=(0,1,0): ab=(-1,0,1), ac=(-1,1,0), ac x ab = (+1,+1,+1) OUTWARD!
        mesh.ensure_smooth_normals();
        let centroid = [0.25f32, 0.25, 0.25];
        for (i, v) in mesh.vertices.iter().enumerate() {
            let to_v = [
                v.position[0] - centroid[0],
                v.position[1] - centroid[1],
                v.position[2] - centroid[2],
            ];
            let d = v.normal[0] * to_v[0] + v.normal[1] * to_v[1] + v.normal[2] * to_v[2];
            assert!(d > 0.0, "vertex {i} normal {:?} points inward", v.normal);
        }
        assert_eq!(mesh.vertices[3].normal, mesh.vertices[4].normal);
    }
}
