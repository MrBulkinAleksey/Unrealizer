//! End-to-end test: a synthetic UE2 (version 128, UT2004) package containing a
//! `UStaticMesh` is read into IR and exported to FBX 7.4 ASCII.
//!
//! The synthetic mesh is a unit quad (4 vertices, 6 indices, two triangles in
//! one material section). Field order follows UEViewer `UStaticMesh::Serialize`
//! / `ConvertMesh`: property list + bounds, Sections, repeated bounds, the
//! vertex/color/alpha/UV/index streams, then the dropped collision reference.

use unrealizer_core::assets::ue2;
use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::export::fbx;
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
fn fname(b: &mut Vec<u8>, idx: i32) {
    ci(b, idx);
}
fn fstring(b: &mut Vec<u8>, s: &str) {
    ci(b, s.len() as i32 + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

fn fbox(b: &mut Vec<u8>, min: [f32; 3], max: [f32; 3]) {
    vec3(b, min[0], min[1], min[2]);
    vec3(b, max[0], max[1], max[2]);
    u8(b, 1);
}
fn fsphere(b: &mut Vec<u8>, r: f32) {
    vec3(b, 0.0, 0.0, 0.0);
    f32(b, r);
}

fn static_mesh_data() -> Vec<u8> {
    let mut b = Vec::new();

    // UObject::Serialize property list (empty).
    fname(&mut b, 0); // "None"

    // UPrimitive: bounds.
    fbox(&mut b, [0.0, 0.0, 0.0], [100.0, 100.0, 0.0]);
    fsphere(&mut b, 150.0);

    // Sections: 1 section containing both triangles (FirstIndex 0, 2 faces).
    ci(&mut b, 1);
    i32(&mut b, 0); // f4
    u16(&mut b, 0); // FirstIndex
    u16(&mut b, 0); // FirstVertex
    u16(&mut b, 3); // LastVertex
    u16(&mut b, 6); // fE
    u16(&mut b, 2); // NumFaces

    // Bounds serialized a second time (FBox only).
    fbox(&mut b, [0.0, 0.0, 0.0], [100.0, 100.0, 0.0]);

    // VertexStream: 4 x FStaticMeshVertex (Pos + Normal) + Revision.
    ci(&mut b, 4);
    for (p, n) in [
        ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([100.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
        ([100.0, 100.0, 0.0], [0.0, 0.0, 1.0]),
        ([0.0, 100.0, 0.0], [0.0, 0.0, 1.0]),
    ] {
        vec3(&mut b, p[0], p[1], p[2]);
        vec3(&mut b, n[0], n[1], n[2]);
    }
    i32(&mut b, 0); // Revision

    // ColorStream + AlphaStream: empty + Revision.
    ci(&mut b, 0);
    i32(&mut b, 0);
    ci(&mut b, 0);
    i32(&mut b, 0);

    // UVStream: 1 set of 4 float UVs + f10 + f1C.
    ci(&mut b, 1);
    ci(&mut b, 4);
    for (u, v) in [(0.0f32, 0.0f32), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)] {
        f32(&mut b, u);
        f32(&mut b, v);
    }
    i32(&mut b, 0); // f10
    i32(&mut b, 0); // f1C

    // IndexStream1: 6 x uint16 + Revision.
    ci(&mut b, 6);
    for v in [0u16, 1, 2, 0, 2, 3] {
        u16(&mut b, v);
    }
    i32(&mut b, 0); // Revision

    // IndexStream2: empty + Revision.
    ci(&mut b, 0);
    i32(&mut b, 0);

    // f108 (collision ref): null.
    ci(&mut b, 0);

    b
}

/// Build the package with layout: header, imports, names, mesh data, exports.
fn build_package() -> Vec<u8> {
    let names = ["None", "Engine", "Class", "StaticMesh", "MyCube"];

    let mesh = static_mesh_data();

    // Header + tail (UE2 v128).
    let mut h = Vec::new();
    u32(&mut h, 0x9E2A83C1); // tag
    u16(&mut h, 128); // version -> UE2
    u16(&mut h, 0); // licensee
    u32(&mut h, 0); // package flags
    i32(&mut h, names.len() as i32); // name count
    let name_offset_pos = h.len();
    u32(&mut h, 0); // name offset (patched)
    i32(&mut h, 1); // export count
    let export_offset_pos = h.len();
    u32(&mut h, 0); // export offset (patched)
    i32(&mut h, 1); // import count
    let import_offset_pos = h.len();
    u32(&mut h, 0); // import offset (patched)
                    // Tail: guid + generation count.
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    i32(&mut h, 0);

    // Import table (1 import): class_package, class_name, outer, object_name.
    let mut imports = Vec::new();
    ci(&mut imports, 1); // class_package "Engine"
    ci(&mut imports, 2); // class_name "Class"
    i32(&mut imports, 0); // outer
    ci(&mut imports, 3); // object_name "StaticMesh"

    // Name table: FString + u32 flags.
    let mut name_table = Vec::new();
    for name in names {
        fstring(&mut name_table, name);
        u32(&mut name_table, 0);
    }

    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mesh_offset = (name_offset as usize + name_table.len()) as i32;
    let export_offset = (mesh_offset as usize + mesh.len()) as u32;

    // Export table (1 export): class, super, outer, object_name, u32 flags,
    // serial size, serial offset.
    let mut exports = Vec::new();
    ci(&mut exports, -1); // class "StaticMesh" (import 0)
    ci(&mut exports, 0); // super
    i32(&mut exports, 0); // outer
    ci(&mut exports, 4); // "MyCube"
    u32(&mut exports, 0); // flags
    ci(&mut exports, mesh.len() as i32); // size
    ci(&mut exports, mesh_offset); // offset

    let mut out = h;
    out[name_offset_pos..name_offset_pos + 4].copy_from_slice(&name_offset.to_le_bytes());
    out[export_offset_pos..export_offset_pos + 4].copy_from_slice(&export_offset.to_le_bytes());
    out[import_offset_pos..import_offset_pos + 4].copy_from_slice(&import_offset.to_le_bytes());
    out.extend_from_slice(&imports);
    out.extend_from_slice(&name_table);
    out.extend_from_slice(&mesh);
    out.extend_from_slice(&exports);
    out
}

#[test]
fn reads_ue2_static_mesh_into_ir() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");

    let mesh = ue2::read_static_mesh(&pkg, &data).expect("read static mesh");

    assert_eq!(mesh.name, "MyCube");
    // 4 vertices, 6 indices, one section (2 faces).
    assert_eq!(mesh.vertices.len(), 4);
    assert_eq!(mesh.indices, vec![0, 1, 2, 0, 2, 3]);
    assert_eq!(mesh.sections.len(), 1);
    assert_eq!(mesh.sections[0].index_count, 6);
    assert_eq!(mesh.sections[0].material_index, 0);

    // Positions + normals survive untouched.
    assert_eq!(mesh.vertices[0].position, [0.0, 0.0, 0.0]);
    assert_eq!(mesh.vertices[3].position, [0.0, 100.0, 0.0]);
    assert_eq!(mesh.vertices[0].normal[2], 1.0);

    // UVs come from the UV stream.
    assert_eq!(mesh.vertices[1].uv, [1.0, 0.0]);

    // Static: no skeleton, no skinning influences.
    assert_eq!(mesh.skeleton.bone_count(), 0);
    for v in &mesh.vertices {
        assert!(v.influences.is_empty());
    }
}

#[test]
fn exports_ue2_static_mesh_to_fbx() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let mesh = ue2::read_static_mesh(&pkg, &data).expect("read static mesh");

    let fbx_text = fbx::export_mesh(&mesh).expect("export FBX");

    assert!(fbx_text.starts_with("; FBX 7.4.0 project file"));
    // Static mesh: no Skin/LimbNode.
    assert!(!fbx_text.contains("\"Skin\""));
    assert!(!fbx_text.contains("\"LimbNode\""));
    // Geometry present.
    assert!(fbx_text.contains("Vertices"));
    assert!(fbx_text.contains("PolygonVertexIndex"));
    // Y-up conversion: 100cm Z becomes 1.0 Y.
    assert!(fbx_text.contains("1,1,0"));
}

#[test]
fn exports_ue2_static_mesh_to_gltf() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let mesh = ue2::read_static_mesh(&pkg, &data).expect("read static mesh");

    let doc = gltf::export_mesh(&mesh, "MyCube.bin").expect("export glTF");
    assert_eq!(doc.stats.vertex_count, 4);
    assert_eq!(doc.stats.index_count, 6);
    assert_eq!(doc.stats.bone_count, 0);
    assert!(doc.json.contains("\"version\": \"2.0\""));
    assert!(doc.json.contains("\"meshes\""));
    assert!(!doc.json.contains("\"skins\""));
    assert!(!doc.json.contains("JOINTS_0"));
    assert!(!doc.bin.is_empty());
}
