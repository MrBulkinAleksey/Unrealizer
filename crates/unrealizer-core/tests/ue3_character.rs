//! End-to-end Phase B3 test: a synthetic UE3 (package version 780, UDK era)
//! package containing a `USkeletalMesh`, a `UAnimSet`, and two `UAnimSequence`
//! objects (one raw `ACF_None`, one compressed `ACF_Fixed48NoW` rotation) is
//! read into IR and exported to glTF 2.0.
//!
//! The synthetic mesh is a 4-vertex quad (2 triangles) bound to a 2-bone
//! skeleton via the modern GPU-skin vertex buffer (`FGPUVert3Float`).

use std::collections::HashMap;

use unrealizer_core::assets::ue3;
use unrealizer_core::export::gltf;
use unrealizer_core::package::{EngineGeneration, Package};

// ---------------------------------------------------------------------------
// Byte writers
// ---------------------------------------------------------------------------

fn u8(b: &mut Vec<u8>, v: u8) {
    b.push(v);
}
fn u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn i16(b: &mut Vec<u8>, v: i16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn i32(b: &mut Vec<u8>, v: i32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn f32(b: &mut Vec<u8>, v: f32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn vec3(b: &mut Vec<u8>, x: f32, y: f32, z: f32) {
    f32(b, x);
    f32(b, y);
    f32(b, z);
}
fn quat(b: &mut Vec<u8>, x: f32, y: f32, z: f32, w: f32) {
    f32(b, x);
    f32(b, y);
    f32(b, z);
    f32(b, w);
}

/// UE3 FName reference: int32 index + int32 extra index (version >= 343).
fn fname(b: &mut Vec<u8>, idx: i32) {
    i32(b, idx);
    i32(b, 0);
}

/// Package-table FString: i32 length including NUL + bytes + NUL.
fn fstring_fixed(b: &mut Vec<u8>, s: &str) {
    i32(b, s.len() as i32 + 1);
    b.extend_from_slice(s.as_bytes());
    u8(b, 0);
}

/// Name table accumulator so callers can refer to names by text.
struct Names {
    list: Vec<String>,
    map: HashMap<String, i32>,
}

impl Names {
    fn new() -> Self {
        let mut map = HashMap::new();
        map.insert("None".to_string(), 0);
        Names {
            list: vec!["None".to_string()],
            map,
        }
    }
    fn add(&mut self, s: &str) -> i32 {
        if let Some(&i) = self.map.get(s) {
            return i;
        }
        let i = self.list.len() as i32;
        self.list.push(s.to_string());
        self.map.insert(s.to_string(), i);
        i
    }
}

// ---------------------------------------------------------------------------
// Property-tag writers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn tag(b: &mut Vec<u8>, name: i32, type_: i32, size: i32, array_index: i32) {
    fname(b, name);
    fname(b, type_);
    i32(b, size);
    i32(b, array_index);
}

fn prop_bool(b: &mut Vec<u8>, n: &mut Names, name: &str, value: bool) {
    let type_ = n.add("BoolProperty");
    tag(b, n.add(name), type_, 0, 0);
    u8(b, value as u8); // BoolValue byte (ArVer >= 673)
}

fn prop_name(b: &mut Vec<u8>, n: &mut Names, name: &str, value: i32) {
    let type_ = n.add("NameProperty");
    tag(b, n.add(name), type_, 8, 0);
    fname(b, value);
}

fn prop_f32(b: &mut Vec<u8>, n: &mut Names, name: &str, value: f32) {
    let type_ = n.add("FloatProperty");
    tag(b, n.add(name), type_, 4, 0);
    f32(b, value);
}

fn prop_i32(b: &mut Vec<u8>, n: &mut Names, name: &str, value: i32) {
    let type_ = n.add("IntProperty");
    tag(b, n.add(name), type_, 4, 0);
    i32(b, value);
}

/// ByteProperty with an enum, stored as an FName (uncooked form).
fn prop_enum(b: &mut Vec<u8>, n: &mut Names, name: &str, value: &str) {
    let type_ = n.add("ByteProperty");
    let enum_name = n.add("AnimationCompressionFormat");
    tag(b, n.add(name), type_, 8, 0);
    fname(b, enum_name); // EnumName (ArVer >= 633)
    fname(b, n.add(value));
}

fn prop_int_array(b: &mut Vec<u8>, n: &mut Names, name: &str, values: &[i32]) {
    let type_ = n.add("ArrayProperty");
    tag(b, n.add(name), type_, 4 + 4 * values.len() as i32, 0);
    i32(b, values.len() as i32);
    for &v in values {
        i32(b, v);
    }
}

fn prop_name_array(b: &mut Vec<u8>, n: &mut Names, name: &str, values: &[i32]) {
    let type_ = n.add("ArrayProperty");
    tag(b, n.add(name), type_, 4 + 8 * values.len() as i32, 0);
    i32(b, values.len() as i32);
    for &v in values {
        fname(b, v);
    }
}

fn prop_obj_array(b: &mut Vec<u8>, n: &mut Names, name: &str, values: &[i32]) {
    let type_ = n.add("ArrayProperty");
    tag(b, n.add(name), type_, 4 + 4 * values.len() as i32, 0);
    i32(b, values.len() as i32);
    for &v in values {
        i32(b, v);
    }
}

/// Empty struct array (e.g. LODInfo): the payload is just the zero count.
fn prop_empty_array(b: &mut Vec<u8>, n: &mut Names, name: &str) {
    let type_ = n.add("ArrayProperty");
    tag(b, n.add(name), type_, 4, 0);
    i32(b, 0);
}

// ---------------------------------------------------------------------------
// Export payloads
// ---------------------------------------------------------------------------

fn mesh_data(n: &mut Names) -> Vec<u8> {
    let root = n.add("Root");
    let bone2 = n.add("Bone2");

    let mut b = Vec::new();
    i32(&mut b, -1); // NetIndex (ArVer >= 322)

    // UObject::Serialize property list.
    prop_empty_array(&mut b, n, "LODInfo");
    prop_empty_array(&mut b, n, "Sockets");
    prop_bool(&mut b, n, "bHasVertexColors", false);
    fname(&mut b, 0); // "None"

    // Bounds: FBoxSphereBounds.
    vec3(&mut b, 0.0, 0.0, 0.0);
    vec3(&mut b, 100.0, 100.0, 100.0);
    f32(&mut b, 100.0);

    // Materials: one empty slot.
    i32(&mut b, 1);
    i32(&mut b, 0);

    // MeshOrigin + RotOrigin (int32 pitch/yaw/roll).
    vec3(&mut b, 0.0, 0.0, 0.0);
    i32(&mut b, 0);
    i32(&mut b, 0);
    i32(&mut b, 0);

    // RefSkeleton: two bones.
    i32(&mut b, 2);
    // Bone 0: Root.
    fname(&mut b, root);
    u32(&mut b, 0);
    quat(&mut b, 0.0, 0.0, 0.0, 1.0);
    vec3(&mut b, 0.0, 0.0, 0.0);
    i32(&mut b, 1);
    i32(&mut b, 0);
    // Bone 1: Bone2.
    fname(&mut b, bone2);
    u32(&mut b, 0);
    quat(&mut b, 0.0, 0.0, 0.0, 1.0);
    vec3(&mut b, 1.0, 0.0, 0.0);
    i32(&mut b, 0);
    i32(&mut b, 0);

    // SkeletalDepth.
    i32(&mut b, 2);

    // LODModels: 1.
    i32(&mut b, 1);

    // ---- FStaticLODModel3 ----
    // Sections: 1 (2 triangles).
    i32(&mut b, 1);
    i16(&mut b, 0); // MaterialIndex
    i16(&mut b, 0); // ChunkIndex
    i32(&mut b, 0); // FirstIndex
    u16(&mut b, 2); // NumTriangles (uint16 below version 806)
    u8(&mut b, 0); // unk2 (>= 599)

    // Index buffer: bulk TArray of 6 uint16 indices.
    i32(&mut b, 2); // ElementSize
    i32(&mut b, 6);
    for v in [0u16, 1, 2, 0, 2, 3] {
        u16(&mut b, v);
    }

    // UsedBones: 2 int16.
    i32(&mut b, 2);
    i16(&mut b, 0);
    i16(&mut b, 1);

    // Chunks: 1.
    i32(&mut b, 1);
    i32(&mut b, 0); // FirstVertex
    i32(&mut b, 0); // RigidVerts count
    i32(&mut b, 0); // SoftVerts count
    i32(&mut b, 2); // Bones
    i16(&mut b, 0);
    i16(&mut b, 1);
    i32(&mut b, 0); // NumRigidVerts
    i32(&mut b, 4); // NumSoftVerts
    i32(&mut b, 4); // MaxInfluences

    i32(&mut b, 0); // f80
    i32(&mut b, 4); // NumVertices

    // f24 (required bones): 2 bytes.
    i32(&mut b, 2);
    u8(&mut b, 0);
    u8(&mut b, 1);

    // BulkData (FWordBulkData): header + 4 inline uint16.
    u32(&mut b, 0); // flags
    i32(&mut b, 4); // ElementCount
    i32(&mut b, 8); // SizeOnDisk
    i32(&mut b, 0); // OffsetInFile
    for v in [0u16, 1, 2, 3] {
        u16(&mut b, v);
    }

    // Lod.NumUVSets.
    i32(&mut b, 1);

    // GPU skin buffer (FSkeletalMeshVertexBuffer3).
    i32(&mut b, 1); // NumUVSets
    i32(&mut b, 1); // bUseFullPrecisionUVs
    i32(&mut b, 0); // bUsePackedPosition
    vec3(&mut b, 1.0, 1.0, 1.0); // MeshExtension
    vec3(&mut b, 0.0, 0.0, 0.0); // MeshOrigin

    // VertsFloat: bulk TArray of 4 x FGPUVert3Float (36 bytes each).
    i32(&mut b, 36); // ElementSize
    i32(&mut b, 4);
    let packed_normal_z = 0xFF0000u32; // (0,0,1)
    for (pos, bone) in [
        ([0.0f32, 0.0, 0.0], 0u8),
        ([1.0, 0.0, 0.0], 0),
        ([1.0, 1.0, 0.0], 1),
        ([0.0, 1.0, 0.0], 1),
    ] {
        u32(&mut b, 0); // tangent (unused)
        u32(&mut b, packed_normal_z); // normal
        for i in 0..4u8 {
            u8(&mut b, if i == 0 { bone } else { 0 }); // BoneIndex[0] = local bone
        }
        for i in 0..4u8 {
            u8(&mut b, if i == 0 { 255 } else { 0 }); // BoneWeight[0]
        }
        vec3(&mut b, pos[0], pos[1], pos[2]);
        f32(&mut b, pos[0]); // UV u
        f32(&mut b, pos[1]); // UV v
    }

    b
}

fn animset_data(n: &mut Names, root: i32, bone2: i32, mesh: i32) -> Vec<u8> {
    let mut b = Vec::new();
    i32(&mut b, -1); // NetIndex (ArVer >= 322)
    prop_bool(&mut b, n, "bAnimRotationOnly", true);
    prop_name_array(&mut b, n, "TrackBoneNames", &[root, bone2]);
    prop_obj_array(&mut b, n, "Sequences", &[3, 4]); // package indices
    prop_name_array(&mut b, n, "UseTranslationBoneNames", &[]);
    prop_name_array(&mut b, n, "ForceMeshTranslationBoneNames", &[]);
    prop_name(&mut b, n, "PreviewSkelMeshName", mesh);
    fname(&mut b, 0); // "None"
    b
}

fn raw_sequence_data(n: &mut Names, name: &str) -> Vec<u8> {
    let mut b = Vec::new();
    i32(&mut b, -1); // NetIndex (ArVer >= 322)
    let seq_name = n.add(name);
    prop_name(&mut b, n, "SequenceName", seq_name);
    prop_f32(&mut b, n, "SequenceLength", 1.0);
    prop_i32(&mut b, n, "NumFrames", 2);
    prop_f32(&mut b, n, "RateScale", 1.0);
    prop_bool(&mut b, n, "bNoLoopingInterpolation", false);
    prop_enum(&mut b, n, "TranslationCompressionFormat", "ACF_None");
    prop_enum(&mut b, n, "RotationCompressionFormat", "ACF_None");
    prop_enum(&mut b, n, "KeyEncodingFormat", "AKF_ConstantKeyLerp");
    prop_int_array(&mut b, n, "CompressedTrackOffsets", &[]);
    prop_bool(&mut b, n, "bIsAdditive", false);
    prop_name(&mut b, n, "AdditiveRefName", 0);
    fname(&mut b, 0); // "None"

    // Native tail (version >= 577): RawAnimData + CompressedByteStream.
    i32(&mut b, 2); // 2 tracks
    for i in 0..2 {
        i32(&mut b, 2); // PosKeys
        vec3(&mut b, 0.0, 0.0, 0.0);
        vec3(&mut b, if i == 0 { 10.0 } else { 1.0 }, 0.0, 0.0);
        i32(&mut b, 2); // RotKeys
        quat(&mut b, 0.0, 0.0, 0.0, 1.0);
        quat(&mut b, 0.0, 0.0, 0.0, 1.0);
    }
    i32(&mut b, 0); // CompressedByteStream
    b
}

fn compressed_sequence_data(n: &mut Names, name: &str) -> Vec<u8> {
    let mut b = Vec::new();
    i32(&mut b, -1); // NetIndex (ArVer >= 322)
    let seq_name = n.add(name);
    prop_name(&mut b, n, "SequenceName", seq_name);
    prop_f32(&mut b, n, "SequenceLength", 1.0);
    prop_i32(&mut b, n, "NumFrames", 2);
    prop_f32(&mut b, n, "RateScale", 1.0);
    prop_bool(&mut b, n, "bNoLoopingInterpolation", false);
    prop_enum(&mut b, n, "TranslationCompressionFormat", "ACF_None");
    prop_enum(&mut b, n, "RotationCompressionFormat", "ACF_Fixed48NoW");
    prop_enum(&mut b, n, "KeyEncodingFormat", "AKF_ConstantKeyLerp");
    // 2 tracks x [transOffset, transKeys, rotOffset, rotKeys].
    prop_int_array(
        &mut b,
        n,
        "CompressedTrackOffsets",
        &[0, 2, 24, 2, 36, 2, 60, 2],
    );
    prop_bool(&mut b, n, "bIsAdditive", false);
    prop_name(&mut b, n, "AdditiveRefName", 0);
    fname(&mut b, 0); // "None"

    // Native tail: empty RawAnimData, then the compressed byte stream.
    i32(&mut b, 0); // RawAnimData
    let mut stream = Vec::new();
    // Track 0 translation (offset 0): 2 x FVector.
    vec3(&mut stream, 0.0, 0.0, 0.0);
    vec3(&mut stream, 10.0, 0.0, 0.0);
    // Track 0 rotation (offset 24): 2 x FQuatFixed48NoW (identity).
    for _ in 0..2 {
        u16(&mut stream, 32767);
        u16(&mut stream, 32767);
        u16(&mut stream, 32767);
    }
    // Track 1 translation (offset 36).
    vec3(&mut stream, 0.0, 0.0, 0.0);
    vec3(&mut stream, 1.0, 0.0, 0.0);
    // Track 1 rotation (offset 60).
    for _ in 0..2 {
        u16(&mut stream, 32767);
        u16(&mut stream, 32767);
        u16(&mut stream, 32767);
    }
    i32(&mut b, stream.len() as i32);
    b.extend_from_slice(&stream);
    b
}

// ---------------------------------------------------------------------------
// Package assembly
// ---------------------------------------------------------------------------

fn build_package() -> Vec<u8> {
    let mut n = Names::new();
    let class_skeletal = n.add("SkeletalMesh");
    let class_animset = n.add("AnimSet");
    let class_animseq = n.add("AnimSequence");
    let core = n.add("Core");
    let class = n.add("Class");
    let mesh_name = n.add("MyMesh");
    let animset_name = n.add("MyAnimSet");
    let idle_name = n.add("MyIdle");
    let run_name = n.add("MyRun");
    let root = n.add("Root");
    let bone2 = n.add("Bone2");

    let mesh = mesh_data(&mut n);
    let animset = animset_data(&mut n, root, bone2, mesh_name);
    let idle = raw_sequence_data(&mut n, "Idle");
    let run = compressed_sequence_data(&mut n, "Run");

    let export_count = 4;
    let import_count = 3;

    // Header + UE3 tail (version 780: depends offset, guid, empty generations,
    // engine/cooker versions, no compression, no chunks). Positions are tracked
    // so the variable-length FString folder name cannot shift the patch sites.
    let mut h = Vec::new();
    u32(&mut h, 0x9E2A83C1); // tag
    u16(&mut h, 780); // version -> UE3
    u16(&mut h, 0); // licensee
    i32(&mut h, 0); // HeadersSize
    fstring_fixed(&mut h, "None"); // PackageGroup
    u32(&mut h, 0); // package flags
    let name_count_pos = h.len();
    i32(&mut h, 0); // name count (patched)
    let name_offset_pos = h.len();
    u32(&mut h, 0); // name offset (patched)
    i32(&mut h, export_count);
    let export_offset_pos = h.len();
    u32(&mut h, 0); // export offset (patched)
    i32(&mut h, import_count);
    let import_offset_pos = h.len();
    u32(&mut h, 0); // import offset (patched)
                    // Tail: depends offset, guid, generation count, engine/cooker versions,
                    // compression flags, chunk count.
    i32(&mut h, 0); // depends offset (>= 415)
    u32(&mut h, 0); // guid
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    i32(&mut h, 0); // generation count
    i32(&mut h, 0); // engine version
    i32(&mut h, 0); // cooker version
    u32(&mut h, 0); // compression flags
    i32(&mut h, 0); // chunk count

    // Import table: 3 class imports (int32 FNames).
    let mut imports = Vec::new();
    for obj in [class_skeletal, class_animset, class_animseq] {
        fname(&mut imports, core); // class_package
        fname(&mut imports, class); // class_name
        i32(&mut imports, 0); // outer
        fname(&mut imports, obj); // object_name
    }

    // Name table: i32 FString + u64 flags.
    let mut name_table = Vec::new();
    for name in &n.list {
        fstring_fixed(&mut name_table, name);
        u32(&mut name_table, 0);
        u32(&mut name_table, 0);
    }

    // Offsets: header | imports | names | export data | export table.
    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mesh_offset = (name_offset as usize + name_table.len()) as i32;
    let animset_offset = mesh_offset + mesh.len() as i32;
    let idle_offset = animset_offset + animset.len() as i32;
    let run_offset = idle_offset + idle.len() as i32;
    let export_offset = (run_offset as usize + run.len()) as u32;

    // Export table (UE3 v780): int32 indices, no ComponentMap (>= 543),
    // ExportFlags + empty NetObjectCount + Guid + U3unk6C.
    let mut exports = Vec::new();
    for (class_idx, obj_idx, size, offset) in [
        (-1i32, mesh_name, mesh.len(), mesh_offset),
        (-2, animset_name, animset.len(), animset_offset),
        (-3, idle_name, idle.len(), idle_offset),
        (-3, run_name, run.len(), run_offset),
    ] {
        i32(&mut exports, class_idx);
        i32(&mut exports, 0); // super
        i32(&mut exports, 0); // outer
        fname(&mut exports, obj_idx); // object_name
        i32(&mut exports, 0); // archetype
        u32(&mut exports, 0); // object flags (u64)
        u32(&mut exports, 0);
        i32(&mut exports, size as i32); // serial size
        i32(&mut exports, offset as i32); // serial offset
        u32(&mut exports, 0); // ExportFlags
        i32(&mut exports, 0); // NetObjectCount
        exports.extend_from_slice(&[0u8; 16]); // Guid
        i32(&mut exports, 0); // U3unk6C
    }

    let mut out = h;
    out[name_count_pos..name_count_pos + 4].copy_from_slice(&(n.list.len() as i32).to_le_bytes());
    out[name_offset_pos..name_offset_pos + 4].copy_from_slice(&(name_offset as u32).to_le_bytes());
    out[export_offset_pos..export_offset_pos + 4]
        .copy_from_slice(&(export_offset as u32).to_le_bytes());
    out[import_offset_pos..import_offset_pos + 4]
        .copy_from_slice(&(import_offset as u32).to_le_bytes());

    out.extend_from_slice(&imports);
    out.extend_from_slice(&name_table);
    out.extend_from_slice(&mesh);
    out.extend_from_slice(&animset);
    out.extend_from_slice(&idle);
    out.extend_from_slice(&run);
    out.extend_from_slice(&exports);
    out
}

#[test]
fn reads_ue3_character_into_ir() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    assert_eq!(pkg.header.generation, EngineGeneration::Ue3);

    let character = ue3::read_character(&pkg, &data).expect("read character");

    assert_eq!(character.name, "MyMesh");

    // Skeleton: Root -> Bone2.
    assert_eq!(character.skeleton.bone_count(), 2);
    assert_eq!(character.skeleton.bones[0].name, "Root");
    assert_eq!(character.skeleton.bones[0].parent, -1);
    assert_eq!(character.skeleton.bones[1].name, "Bone2");
    assert_eq!(character.skeleton.bones[1].parent, 0);

    // Mesh: 4 GPU-skin vertices, 6 indices, one section.
    let mesh = &character.mesh;
    assert_eq!(mesh.vertices.len(), 4);
    assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(mesh.sections.len(), 1);
    assert_eq!(mesh.sections[0].index_count, 6);

    // Positions survive the GPU-skin read untouched.
    assert_eq!(mesh.vertices[0].position, [0.0, 0.0, 0.0]);
    assert_eq!(mesh.vertices[2].position, [1.0, 1.0, 0.0]);
    // Unpacked normal points up.
    assert!(mesh.vertices[0].normal[2] > 0.99);
    // Influences: bone 0 for vertices 0/1, bone 1 for vertices 2/3.
    assert_eq!(mesh.vertices[0].influences[0].bone, 0);
    assert!((mesh.vertices[0].influences[0].weight - 1.0).abs() < 1e-5);
    assert_eq!(mesh.vertices[2].influences[0].bone, 1);

    // Animations: Idle (raw) and Run (compressed).
    assert_eq!(character.animations.len(), 2);
    let idle = character
        .animations
        .iter()
        .find(|s| s.name == "Idle")
        .expect("Idle sequence");
    let run = character
        .animations
        .iter()
        .find(|s| s.name == "Run")
        .expect("Run sequence");

    assert_eq!(idle.rate, 2.0); // 2 frames / 1 second
    assert_eq!(idle.num_frames, 2);
    assert_eq!(idle.tracks.len(), 2);
    assert_eq!(idle.tracks[0].bone, 0);
    assert_eq!(idle.tracks[0].key_count(), 2);
    assert_eq!(idle.tracks[0].times, vec![0.0, 0.5]);
    assert_eq!(idle.tracks[0].translations[1], [10.0, 0.0, 0.0]);

    // Compressed Fixed48NoW identity rotation round-trips.
    assert_eq!(run.tracks.len(), 2);
    assert_eq!(run.tracks[0].rotations.len(), 2);
    for q in &run.tracks[0].rotations {
        assert!((q[0] - 0.0).abs() < 1e-4);
        assert!((q[1] - 0.0).abs() < 1e-4);
        assert!((q[2] - 0.0).abs() < 1e-4);
        assert!((q[3] - 1.0).abs() < 1e-4);
    }
    assert_eq!(run.tracks[0].translations[1], [10.0, 0.0, 0.0]);
}

#[test]
fn exports_ue3_character_to_gltf() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let character = ue3::read_character(&pkg, &data).expect("read character");

    let doc = gltf::export_character(&character, "character.bin").expect("export glTF");
    assert_eq!(doc.stats.vertex_count, 4);
    assert_eq!(doc.stats.index_count, 6);
    assert_eq!(doc.stats.bone_count, 2);
    assert_eq!(doc.stats.animation_count, 2);
    assert!(!doc.bin.is_empty());

    let json: serde_json::Value = serde_json::from_str(&doc.json).expect("valid JSON");
    assert_eq!(json["asset"]["version"], "2.0");
    assert_eq!(json["meshes"].as_array().unwrap().len(), 1);
    assert_eq!(json["skins"].as_array().unwrap().len(), 1);
    assert_eq!(json["nodes"].as_array().unwrap().len(), 3); // mesh + 2 bones
    assert_eq!(json["animations"].as_array().unwrap().len(), 2);
}
