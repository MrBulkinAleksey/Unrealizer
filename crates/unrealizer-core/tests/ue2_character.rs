//! End-to-end Phase B2 test: a synthetic UE2 (version 128, UT2004) package
//! containing a `USkeletalMesh` + `UMeshAnimation` is read into IR and exported
//! to glTF 2.0.
//!
//! The synthetic mesh is a single triangle (3 points, 3 float-UV wedges, one
//! `VTriangle` face, three single-weight `FVertInfluence`s), one root bone, and
//! one animation sequence with a single keyframe.

use unrealizer_core::assets::ue2;
use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::export::gltf;
use unrealizer_core::package::compact_index::write_compact_index;
use unrealizer_core::package::Package;

fn ci(b: &mut Vec<u8>, v: i32) {
    let mut w = BinaryWriter::new();
    write_compact_index(&mut w, v);
    b.extend_from_slice(&w.into_bytes());
}

fn i32(b: &mut Vec<u8>, v: i32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn u16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn u8(b: &mut Vec<u8>, v: u8) {
    b.push(v);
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
fn fname(b: &mut Vec<u8>, idx: i32) {
    ci(b, idx);
}

/// UE2 FString (compact length incl. NUL + bytes + NUL).
fn fstring(b: &mut Vec<u8>, s: &str) {
    ci(b, s.len() as i32 + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

fn fbox(b: &mut Vec<u8>) {
    vec3(b, 0.0, 0.0, 0.0);
    vec3(b, 0.0, 0.0, 0.0);
    u8(b, 0);
}

fn fsphere(b: &mut Vec<u8>) {
    vec3(b, 0.0, 0.0, 0.0);
    f32(b, 0.0);
}

/// A UE2 `TLazyArray` header (absolute skip position + compact count).
fn tlazy(b: &mut Vec<u8>, count: i32) {
    i32(b, 0); // skip position is read and discarded
    ci(b, count);
}

fn mesh_data() -> Vec<u8> {
    let mut b = Vec::new();
    // UObject::Serialize property list (empty).
    fname(&mut b, 0); // "None"
                      // UPrimitive: bounding box + sphere.
    fbox(&mut b);
    fsphere(&mut b);
    // ULodMesh::Serialize.
    i32(&mut b, 4); // Version (UT2003/UT2004)
    i32(&mut b, 0); // VertexCount
    ci(&mut b, 0); // Verts (TArray<FMeshVert>, empty for skeletal meshes)
    ci(&mut b, 0); // Textures (object refs)
    vec3(&mut b, 1.0, 1.0, 1.0); // MeshScale
    vec3(&mut b, 0.0, 0.0, 0.0); // MeshOrigin
    i32(&mut b, 0); // RotOrigin pitch
    i32(&mut b, 0); // yaw
    i32(&mut b, 0); // roll
    ci(&mut b, 0); // FaceLevel
    ci(&mut b, 0); // Faces
    ci(&mut b, 0); // CollapseWedgeThus
    ci(&mut b, 0); // Wedges
    ci(&mut b, 1); // Materials: 1
    u32(&mut b, 0); // PolyFlags
    i32(&mut b, 0); // TextureIndex
    f32(&mut b, 0.0); // MeshScaleMax
    f32(&mut b, 0.0); // LODHysteresis
    f32(&mut b, 0.0); // LODStrength
    i32(&mut b, 0); // LODMinVerts
    f32(&mut b, 0.0); // LODMorph
    f32(&mut b, 0.0); // LODZDisplace
                      // Version >= 3: impostor fields.
    i32(&mut b, 0); // HasImpostor
    ci(&mut b, 0); // SpriteMaterial
    vec3(&mut b, 0.0, 0.0, 0.0); // ImpLocation
    i32(&mut b, 0); // ImpRotation pitch
    i32(&mut b, 0); // yaw
    i32(&mut b, 0); // roll
    vec3(&mut b, 0.0, 0.0, 0.0); // ImpScale
    u8(&mut b, 0); // ImpColor R
    u8(&mut b, 0); // G
    u8(&mut b, 0); // B
    u8(&mut b, 0); // A
    i32(&mut b, 0); // ImpSpaceMode
    i32(&mut b, 0); // ImpDrawMode
    i32(&mut b, 0); // ImpLightMode
                    // Version >= 4.
    f32(&mut b, 0.0); // SkinTesselationFactor
                      // USkeletalMesh fields.
    ci(&mut b, 0); // Points2
    ci(&mut b, 1); // RefSkeleton: 1 bone
    fname(&mut b, 7); // "Root"
    u32(&mut b, 0); // flags
    quat(&mut b, 0.0, 0.0, 0.0, 1.0); // orientation
    vec3(&mut b, 0.0, 0.0, 0.0); // position
    f32(&mut b, 0.0); // length
    vec3(&mut b, 0.0, 0.0, 0.0); // size
    i32(&mut b, 0); // NumChildren
    i32(&mut b, 0); // ParentIndex
    ci(&mut b, 2); // Animation -> export index 1 (package index 2)
    i32(&mut b, 1); // SkeletalDepth
    ci(&mut b, 0); // WeightIndices
    ci(&mut b, 0); // BoneInfluences
    ci(&mut b, 0); // AttachAliases
    ci(&mut b, 0); // AttachBoneNames
    ci(&mut b, 0); // AttachCoords
                   // Version >= 2: LODModels + base mesh TLazyArrays.
    ci(&mut b, 0); // LODModels (empty -> use base mesh)
    ci(&mut b, 0); // f224
    tlazy(&mut b, 3); // Points
    vec3(&mut b, 0.0, 0.0, 0.0);
    vec3(&mut b, 1.0, 0.0, 0.0);
    vec3(&mut b, 0.0, 1.0, 0.0);
    tlazy(&mut b, 3); // Wedges (float UVs)
    u16(&mut b, 0);
    f32(&mut b, 0.0);
    f32(&mut b, 0.0);
    u16(&mut b, 1);
    f32(&mut b, 1.0);
    f32(&mut b, 0.0);
    u16(&mut b, 2);
    f32(&mut b, 0.0);
    f32(&mut b, 1.0);
    tlazy(&mut b, 1); // Triangles (VTriangle)
    u16(&mut b, 0);
    u16(&mut b, 1);
    u16(&mut b, 2);
    u8(&mut b, 0); // MatIndex
    u8(&mut b, 0); // AuxMatIndex
    u32(&mut b, 0); // SmoothingGroups
    tlazy(&mut b, 3); // VertInfluences (FVertInfluence)
    f32(&mut b, 1.0);
    u16(&mut b, 0);
    u16(&mut b, 0);
    f32(&mut b, 1.0);
    u16(&mut b, 1);
    u16(&mut b, 0);
    f32(&mut b, 1.0);
    u16(&mut b, 2);
    u16(&mut b, 0);
    tlazy(&mut b, 0); // CollapseWedge
    tlazy(&mut b, 0); // f1C8
                      // Version >= 120: AuthKey.
    u32(&mut b, 0);
    // (Collision/physics tail is deferred and skipped to export end.)
    b
}

fn anim_data() -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, 0); // property list (empty)
    i32(&mut b, 0); // UMeshAnimation::Version (UE2+ only)
                    // RefBones: 1 ("Root").
    ci(&mut b, 1);
    fname(&mut b, 7);
    u32(&mut b, 0);
    i32(&mut b, 0);
    // Moves: 1 MotionChunk.
    ci(&mut b, 1);
    vec3(&mut b, 0.0, 0.0, 0.0); // RootSpeed3D
    f32(&mut b, 10.0); // TrackTime
    i32(&mut b, 0); // StartBone
    u32(&mut b, 0); // Flags
    ci(&mut b, 1); // BoneIndices
    i32(&mut b, 0);
    ci(&mut b, 1); // AnimTracks: 1
    u32(&mut b, 0); // track flags
    ci(&mut b, 1); // KeyQuat
    quat(&mut b, 0.0, 0.0, 0.0, 1.0);
    ci(&mut b, 1); // KeyPos
    vec3(&mut b, 0.0, 0.0, 0.0);
    ci(&mut b, 1); // KeyTime
    f32(&mut b, 0.0);
    // RootTrack: empty AnalogTrack.
    u32(&mut b, 0);
    ci(&mut b, 0);
    ci(&mut b, 0);
    ci(&mut b, 0);
    // AnimSeqs: 1 ("Walk").
    ci(&mut b, 1);
    f32(&mut b, 0.0); // f28 (version >= 115)
    fname(&mut b, 8); // "Walk"
    ci(&mut b, 0); // Groups
    i32(&mut b, 0); // StartFrame
    i32(&mut b, 10); // NumFrames
    ci(&mut b, 0); // Notifys
    f32(&mut b, 30.0); // Rate
    b
}

/// Build the package with layout: header, imports, names, mesh data, anim data,
/// export table.
fn build_package() -> Vec<u8> {
    let names = [
        "None",
        "Engine",
        "Class",
        "SkeletalMesh",
        "MeshAnimation",
        "MyMesh",
        "MyAnim",
        "Root",
        "Walk",
    ];

    let mesh = mesh_data();
    let anim = anim_data();

    // Header + tail (UE2 v128: no folder name, GUID + empty generations).
    let mut h = Vec::new();
    u32(&mut h, 0x9E2A83C1); // tag
    u16(&mut h, 128); // version -> UE2
    u16(&mut h, 0); // licensee
    u32(&mut h, 0); // package flags
    i32(&mut h, names.len() as i32); // name count
    let name_offset_pos = h.len();
    u32(&mut h, 0); // name offset (patched)
    i32(&mut h, 2); // export count
    let export_offset_pos = h.len();
    u32(&mut h, 0); // export offset (patched)
    i32(&mut h, 2); // import count
    let import_offset_pos = h.len();
    u32(&mut h, 0); // import offset (patched)
                    // Tail: guid + generation count.
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    i32(&mut h, 0);

    // Import table (2 imports): class_package, class_name, outer, object_name.
    let mut imports = Vec::new();
    for name_idx in [3i32, 4i32] {
        ci(&mut imports, 1); // class_package "Engine"
        ci(&mut imports, 2); // class_name "Class"
        i32(&mut imports, 0); // outer (plain int32 PackageIndex)
        ci(&mut imports, name_idx); // object_name
    }

    // Name table: FString + u32 flags.
    let mut name_table = Vec::new();
    for name in names {
        fstring(&mut name_table, name);
        u32(&mut name_table, 0);
    }

    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mesh_offset = (name_offset as usize + name_table.len()) as i32;
    let anim_offset = mesh_offset + mesh.len() as i32;
    let export_offset = (anim_offset as usize + anim.len()) as u32;

    // Export table (2 exports): class, super, outer, object_name, u32 flags,
    // serial size, serial offset.
    let mut exports = Vec::new();
    // Export 0: class "SkeletalMesh" (import 0), name "MyMesh".
    ci(&mut exports, -1);
    ci(&mut exports, 0);
    i32(&mut exports, 0); // outer (plain int32 PackageIndex)
    ci(&mut exports, 5);
    u32(&mut exports, 0);
    ci(&mut exports, mesh.len() as i32);
    ci(&mut exports, mesh_offset);
    // Export 1: class "MeshAnimation" (import 1), name "MyAnim".
    ci(&mut exports, -2);
    ci(&mut exports, 0);
    i32(&mut exports, 0); // outer (plain int32 PackageIndex)
    ci(&mut exports, 6);
    u32(&mut exports, 0);
    ci(&mut exports, anim.len() as i32);
    ci(&mut exports, anim_offset);

    // Assemble + patch the header offsets.
    let mut out = h;
    out[name_offset_pos..name_offset_pos + 4].copy_from_slice(&name_offset.to_le_bytes());
    out[export_offset_pos..export_offset_pos + 4].copy_from_slice(&export_offset.to_le_bytes());
    out[import_offset_pos..import_offset_pos + 4].copy_from_slice(&import_offset.to_le_bytes());
    out.extend_from_slice(&imports);
    out.extend_from_slice(&name_table);
    out.extend_from_slice(&mesh);
    out.extend_from_slice(&anim);
    out.extend_from_slice(&exports);
    out
}

#[test]
fn reads_ue2_character_into_ir() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let character = ue2::read_character(&pkg, &data).expect("read character");

    assert_eq!(character.name, "MyMesh");
    // Skeleton: one root bone.
    assert_eq!(character.skeleton.bone_count(), 1);
    assert_eq!(character.skeleton.bones[0].name, "Root");
    assert_eq!(character.skeleton.bones[0].parent, -1);

    // Mesh: 3 vertices (one per wedge), 3 indices, one section.
    let mesh = &character.mesh;
    assert_eq!(mesh.vertices.len(), 3);
    assert_eq!(mesh.indices, vec![0, 1, 2]); // UE2 uses stored order (no mirror)
    assert_eq!(mesh.sections.len(), 1);
    assert_eq!(mesh.sections[0].index_count, 3);

    // UE2 has no X-mirror: point (1,0,0) stays (1,0,0).
    assert_eq!(mesh.vertices[1].position, [1.0, 0.0, 0.0]);
    // Float UVs are used directly.
    assert_eq!(mesh.vertices[1].uv, [1.0, 0.0]);
    assert_eq!(mesh.vertices[2].uv, [0.0, 1.0]);
    // Every vertex is weighted to bone 0 at 1.0.
    for v in &mesh.vertices {
        assert_eq!(v.influences.len(), 1);
        assert_eq!(v.influences[0].bone, 0);
        assert!((v.influences[0].weight - 1.0).abs() < 1e-5);
    }

    // Animation: one sequence "Walk" with one bone track and one key.
    assert_eq!(character.animations.len(), 1);
    let seq = &character.animations[0];
    assert_eq!(seq.name, "Walk");
    assert_eq!(seq.num_frames, 10);
    assert_eq!(seq.tracks.len(), 1);
    assert_eq!(seq.tracks[0].bone, 0);
    assert_eq!(seq.tracks[0].key_count(), 1);
}

#[test]
fn exports_ue2_character_to_gltf() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let character = ue2::read_character(&pkg, &data).expect("read character");

    let doc = gltf::export_character(&character, "character.bin").expect("export glTF");
    assert_eq!(doc.stats.vertex_count, 3);
    assert_eq!(doc.stats.index_count, 3);
    assert_eq!(doc.stats.bone_count, 1);
    assert_eq!(doc.stats.animation_count, 1);
    assert!(!doc.bin.is_empty());

    let json: serde_json::Value = serde_json::from_str(&doc.json).expect("valid JSON");
    assert_eq!(json["asset"]["version"], "2.0");
    assert_eq!(json["meshes"].as_array().unwrap().len(), 1);
    assert_eq!(json["skins"].as_array().unwrap().len(), 1);
    assert_eq!(json["nodes"].as_array().unwrap().len(), 2); // mesh node + root bone
    assert_eq!(json["animations"].as_array().unwrap().len(), 1);
    assert_eq!(json["accessors"].as_array().unwrap().len(), 10);
}
