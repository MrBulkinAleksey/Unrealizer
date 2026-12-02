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

/// A skinned mesh bound to a reference skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct IrSkeletalMesh {
    pub name: String,
    pub vertices: Vec<IrVertex>,
    /// Texture coordinate sets after UV0, in channel order with one UV per vertex.
    pub additional_uvs: Vec<Vec<[f32; 2]>>,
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
}
