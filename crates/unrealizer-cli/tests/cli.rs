//! End-to-end tests for the `unrealizer` binary: command wiring for `info`,
//! `list`, and `export`, exercised against synthetic packages.

use std::path::PathBuf;
use std::process::Command;

use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::package::compact_index::write_compact_index;
use unrealizer_core::package::fixtures::minimal_ue4_5_package;
use unrealizer_core::package::primitives::write_fstring_compact;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_unrealizer"))
}

fn temp_file(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("unrealizer-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Minimal UE1 package: header + one import (class "Texture") + one export
/// ("MyTex"). Enough for `info`/`list` and to exercise `export`'s
/// dispatch-and-fail path without a full character payload.
fn minimal_ue1_package() -> Vec<u8> {
    let names = ["None", "Engine", "Class", "Texture", "MyTex"];

    let mut w = BinaryWriter::new();
    w.write_u32(0x9E2A_83C1); // tag
    w.write_u16(68); // version -> UE1
    w.write_u16(0); // licensee
    w.write_u32(0); // package flags (UE1/UE2 have no folder-name field)
    w.write_i32(names.len() as i32); // name count
    let name_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // export count
    let export_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // import count
    let import_offset_pos = w.position();
    w.write_i32(0);

    // UE1 tail: guid + generation count.
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_i32(0);

    let import_offset = w.position();
    write_compact_index(&mut w, 1); // class_package -> "Engine"
    write_compact_index(&mut w, 2); // class_name -> "Class"
    w.write_i32(0); // outer (plain int32 PackageIndex)
    write_compact_index(&mut w, 3); // object_name -> "Texture"

    let name_offset = w.position();
    for name in names {
        write_fstring_compact(&mut w, name);
        w.write_u32(0); // name flags
    }

    let export_offset = w.position();
    write_compact_index(&mut w, -1); // class -> import 0
    write_compact_index(&mut w, 0); // super
    w.write_i32(0); // outer (plain int32 PackageIndex)
    write_compact_index(&mut w, 4); // object_name -> "MyTex"
    w.write_u32(0); // object flags
    write_compact_index(&mut w, 0); // serial size (0 -> no offset field)

    w.patch_bytes(name_offset_pos, &(name_offset as i32).to_le_bytes());
    w.patch_bytes(export_offset_pos, &(export_offset as i32).to_le_bytes());
    w.patch_bytes(import_offset_pos, &(import_offset as i32).to_le_bytes());

    w.into_bytes()
}

#[test]
fn info_prints_package_metadata() {
    let path = temp_file("info.u");
    std::fs::write(&path, minimal_ue1_package()).unwrap();

    let out = Command::new(bin()).arg("info").arg(&path).output().unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Generation: UE1"));
    assert!(stdout.contains("Names: 5"));
    assert!(stdout.contains("Exports: 1"));
    assert!(stdout.contains("Imports: 1"));

    // --json mode returns structured output.
    let json_out = Command::new(bin())
        .arg("--json")
        .arg("info")
        .arg(&path)
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let json_stdout = String::from_utf8_lossy(&json_out.stdout);
    let json: serde_json::Value = serde_json::from_str(&json_stdout).unwrap();
    assert_eq!(json["generation"], "UE1");
    assert_eq!(json["names"], 5);
    assert_eq!(json["exports"], 1);
    assert_eq!(json["imports"], 1);
}

#[test]
fn list_prints_exports_with_resolved_class_names() {
    let path = temp_file("list.u");
    std::fs::write(&path, minimal_ue1_package()).unwrap();

    let out = Command::new(bin()).arg("list").arg(&path).output().unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("MyTex"));
    assert!(stdout.contains("Texture"));

    // --json mode returns structured output.
    let json_out = Command::new(bin())
        .arg("--json")
        .arg("list")
        .arg(&path)
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let json_stdout = String::from_utf8_lossy(&json_out.stdout);
    let json: serde_json::Value = serde_json::from_str(&json_stdout).unwrap();
    let first = &json["exports"][0];
    assert_eq!(first["object"], "MyTex");
    assert_eq!(first["class"], "Texture");
}

#[test]
fn export_missing_package_fails() {
    let out = Command::new(bin())
        .arg("export")
        .arg("/nonexistent/definitely-missing.u")
        .arg("-o")
        .arg(temp_file("out.gltf"))
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("failed to open"));
}

/// `unrealizer list pkg | head` closes the pipe early; that must end the
/// command quietly, not with a "failed printing to stdout" panic.
#[cfg(unix)]
#[test]
fn closed_output_pipe_does_not_panic() {
    let path = temp_file("pipe.u");
    std::fs::write(&path, minimal_ue1_package()).unwrap();

    let mut child = Command::new(bin())
        .arg("list")
        .arg(&path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take()); // the reader goes away before anything is written
    let out = child.wait_with_output().unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("panicked"), "stderr: {stderr}");
}

#[test]
fn export_package_without_skeletal_mesh_fails_cleanly() {
    let path = temp_file("no-mesh.u");
    std::fs::write(&path, minimal_ue1_package()).unwrap();

    let out = Command::new(bin())
        .arg("export")
        .arg(&path)
        .arg("-o")
        .arg(temp_file("no-mesh.gltf"))
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no SkeletalMesh export found"));
    // Wrong command for the file: say what it holds and where to look, in
    // place of the parser's "invalid data at offset 0".
    assert!(stderr.contains("it holds 1 texture"), "stderr: {stderr}");
    assert!(stderr.contains("unrealizer scan"), "stderr: {stderr}");
    assert!(!stderr.contains("invalid data"), "stderr: {stderr}");
}

#[test]
fn print_and_render_without_a_mesh_say_what_the_package_holds() {
    // UE2 tries a character, then a static mesh; a texture package has neither.
    let path = temp_file("no-mesh-ue2.utx");
    std::fs::write(
        &path,
        minimal_compact_package(126, false, "Texture", "Skin"),
    )
    .unwrap();

    for (command, output) in [("print", "no-mesh.3mf"), ("render", "no-mesh.png")] {
        let out = Command::new(bin())
            .arg(command)
            .arg(&path)
            .arg("-o")
            .arg(temp_file(output))
            .output()
            .unwrap();

        assert!(!out.status.success(), "{command} succeeded");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("it holds 1 texture"),
            "{command} stderr: {stderr}"
        );
        assert!(
            stderr.contains("unrealizer scan"),
            "{command} stderr: {stderr}"
        );
        assert!(
            !stderr.contains("invalid data"),
            "{command} stderr: {stderr}"
        );
    }
}

#[test]
fn weapon_info_without_asset_or_class_says_what_to_pass() {
    let path = temp_file("weapon-info.usx");
    std::fs::write(
        &path,
        minimal_compact_package(126, false, "StaticMesh", "MyMesh2"),
    )
    .unwrap();

    let out = Command::new(bin())
        .arg("weapon-info")
        .arg(&path)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--asset"), "stderr: {stderr}");
    assert!(stderr.contains("--class"), "stderr: {stderr}");
    assert!(stderr.contains("unrealizer scan"), "stderr: {stderr}");
    // The mixer's internal source label is not something the user typed.
    assert!(!stderr.contains("weapon source"), "stderr: {stderr}");
}

#[test]
fn print_names_a_scale_it_cannot_read() {
    let out = Command::new(bin())
        .arg("print")
        .arg(temp_file("scale.ukx"))
        .args(["--scale", "banana"])
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--scale banana"), "stderr: {stderr}");
    assert!(stderr.contains("1:10"), "stderr: {stderr}");
}

#[test]
fn mix_and_build_map_say_a_package_is_not_a_recipe() {
    let path = temp_file("not-a-recipe.utx");
    std::fs::write(&path, minimal_ue1_package()).unwrap();

    for command in ["mix", "build-map"] {
        let out = Command::new(bin())
            .arg(command)
            .arg(&path)
            .arg("-o")
            .arg(temp_file("not-a-recipe-out"))
            .output()
            .unwrap();

        assert!(!out.status.success(), "{command} succeeded");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(".json"), "{command} stderr: {stderr}");
        assert!(!stderr.contains("UTF-8"), "{command} stderr: {stderr}");
    }
}

#[test]
fn games_names_a_folder_that_does_not_exist() {
    let missing = temp_file("no-such-install");
    let out = Command::new(bin())
        .arg("games")
        .arg(&missing)
        .env("HOME", temp_file("empty-home"))
        .env("USERPROFILE", temp_file("empty-home"))
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no-such-install"), "stderr: {stderr}");
    assert!(stderr.contains("does not exist"), "stderr: {stderr}");
}

// ---------------------------------------------------------------------------
// UE1 character fixture (mirrors unrealizer-core/tests/ue1_character.rs)
// ---------------------------------------------------------------------------

fn ci(b: &mut Vec<u8>, v: i32) {
    let mut w = BinaryWriter::new();
    write_compact_index(&mut w, v);
    b.extend_from_slice(&w.into_bytes());
}

/// UE1-3 FString: compact-index length (incl. NUL) + bytes + NUL.
fn fstring(b: &mut Vec<u8>, s: &str) {
    ci(b, s.len() as i32 + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

/// UE1 pre-64 name: null-terminated string, no length prefix.
fn cstring(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(s.as_bytes());
    b.push(0);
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

fn fbox(b: &mut Vec<u8>) {
    vec3(b, 0.0, 0.0, 0.0);
    vec3(b, 0.0, 0.0, 0.0);
    u8(b, 0);
}

fn fsphere(b: &mut Vec<u8>) {
    vec3(b, 0.0, 0.0, 0.0);
    f32(b, 0.0);
}

/// UE1 `TLazyArray` with zero items (skip position + compact count).
fn tlazy_empty(b: &mut Vec<u8>) {
    let skip = (b.len() + 4 + 1) as i32;
    i32(b, skip);
    ci(b, 0);
}

fn mesh_data() -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, 0); // property list (empty)
    fbox(&mut b);
    fsphere(&mut b);
    tlazy_empty(&mut b);
    tlazy_empty(&mut b);
    ci(&mut b, 0); // AnimSeqs
    tlazy_empty(&mut b);
    fbox(&mut b);
    fsphere(&mut b);
    tlazy_empty(&mut b); // VertLinks
    ci(&mut b, 0); // Textures
    ci(&mut b, 0); // BoundingBoxes
    ci(&mut b, 0); // BoundingSpheres
    i32(&mut b, 3); // VertexCount
    i32(&mut b, 1); // FrameCount
    u32(&mut b, 0); // AndFlags
    u32(&mut b, 0); // OrFlags
    vec3(&mut b, 1.0, 1.0, 1.0); // MeshScale
    vec3(&mut b, 0.0, 0.0, 0.0); // MeshOrigin
    i32(&mut b, 0); // RotOrigin pitch
    i32(&mut b, 0); // yaw
    i32(&mut b, 0); // roll
    i32(&mut b, 0); // CurPoly
    i32(&mut b, 0); // CurVertex
    ci(&mut b, 0); // CollapsePointThus
    ci(&mut b, 0); // FaceLevel
    ci(&mut b, 1); // Faces: 1
    u16(&mut b, 0);
    u16(&mut b, 1);
    u16(&mut b, 2);
    u16(&mut b, 0); // material 0
    ci(&mut b, 0); // CollapseWedgeThus
    ci(&mut b, 3); // Wedges: 3
    u16(&mut b, 0);
    u8(&mut b, 0);
    u8(&mut b, 0);
    u16(&mut b, 1);
    u8(&mut b, 255);
    u8(&mut b, 0);
    u16(&mut b, 2);
    u8(&mut b, 0);
    u8(&mut b, 255);
    ci(&mut b, 1); // Materials: 1
    u32(&mut b, 0); // PolyFlags
    i32(&mut b, 0); // TextureIndex
    ci(&mut b, 0); // SpecialFaces
    i32(&mut b, 0); // ModelVerts
    i32(&mut b, 0); // SpecialVerts
    f32(&mut b, 0.0); // MeshScaleMax
    f32(&mut b, 0.0); // LODHysteresis
    f32(&mut b, 0.0); // LODStrength
    i32(&mut b, 0); // LODMinVerts
    f32(&mut b, 0.0); // LODMorph
    f32(&mut b, 0.0); // LODZDisplace
    ci(&mut b, 0); // RemapAnimVerts
    i32(&mut b, 0); // OldFrameVerts
    ci(&mut b, 0); // Wedges2 (float UV, discarded)
    ci(&mut b, 3); // Points
    vec3(&mut b, 0.0, 0.0, 0.0);
    vec3(&mut b, 1.0, 0.0, 0.0);
    vec3(&mut b, 0.0, 1.0, 0.0);
    ci(&mut b, 1); // RefSkeleton: 1 bone "Root"
    fname(&mut b, 7);
    u32(&mut b, 0); // flags
    quat(&mut b, 0.0, 0.0, 0.0, 1.0); // orientation
    vec3(&mut b, 0.0, 0.0, 0.0); // position
    f32(&mut b, 0.0); // length
    vec3(&mut b, 0.0, 0.0, 0.0); // size
    i32(&mut b, 0); // NumChildren
    i32(&mut b, 0); // ParentIndex
    ci(&mut b, 1); // VBoneInfIndex
    u16(&mut b, 0); // WeightIndex
    u16(&mut b, 3); // Number
    u16(&mut b, 0); // DetailA
    u16(&mut b, 0); // DetailB
    ci(&mut b, 3); // VBoneInfluence1
    u16(&mut b, 0);
    u16(&mut b, 65535);
    u16(&mut b, 1);
    u16(&mut b, 65535);
    u16(&mut b, 2);
    u16(&mut b, 65535);
    ci(&mut b, 0); // Points2
    i32(&mut b, 1); // SkeletalDepth
    ci(&mut b, 2); // Animation -> export index 1
    i32(&mut b, 0); // WeaponBoneIndex
    vec3(&mut b, 0.0, 0.0, 0.0); // WeaponAdjust FCoords
    vec3(&mut b, 0.0, 0.0, 0.0);
    vec3(&mut b, 0.0, 0.0, 0.0);
    vec3(&mut b, 0.0, 0.0, 0.0);
    b
}

fn anim_data() -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, 0); // property list (empty)
    ci(&mut b, 1); // RefBones: 1 ("Root")
    fname(&mut b, 7);
    u32(&mut b, 0);
    i32(&mut b, 0);
    ci(&mut b, 1); // Moves: 1 MotionChunk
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
    u32(&mut b, 0); // RootTrack: empty AnalogTrack
    ci(&mut b, 0);
    ci(&mut b, 0);
    ci(&mut b, 0);
    ci(&mut b, 1); // AnimSeqs: 1 ("Walk")
    fname(&mut b, 8);
    fname(&mut b, 0); // group "None"
    i32(&mut b, 0); // StartFrame
    i32(&mut b, 10); // NumFrames
    ci(&mut b, 0); // Notifys
    f32(&mut b, 30.0); // Rate
    b
}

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

    let mut h = Vec::new();
    u32(&mut h, 0x9E2A83C1); // tag
    u16(&mut h, 63); // version -> UE1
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
                    // Tail (v63 < 68): unused heritage count + offset pair.
    i32(&mut h, 0);
    i32(&mut h, 0);

    let mut imports = Vec::new();
    for name_idx in [3i32, 4i32] {
        ci(&mut imports, 1); // class_package "Engine"
        ci(&mut imports, 2); // class_name "Class"
        i32(&mut imports, 0); // outer (plain int32 PackageIndex)
        ci(&mut imports, name_idx); // object_name
    }

    let mut name_table = Vec::new();
    for name in names {
        cstring(&mut name_table, name); // pre-64 names are null-terminated
        u32(&mut name_table, 0);
    }

    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mesh_offset = (name_offset as usize + name_table.len()) as i32;
    let anim_offset = mesh_offset + mesh.len() as i32;
    let export_offset = (anim_offset as usize + anim.len()) as u32;

    let mut exports = Vec::new();
    ci(&mut exports, -1); // class "SkeletalMesh" (import 0)
    ci(&mut exports, 0); // super
    i32(&mut exports, 0); // outer (plain int32 PackageIndex)
    ci(&mut exports, 5); // object_name "MyMesh"
    u32(&mut exports, 0); // flags
    ci(&mut exports, mesh.len() as i32); // serial size
    ci(&mut exports, mesh_offset); // serial offset
    ci(&mut exports, -2); // class "MeshAnimation" (import 1)
    ci(&mut exports, 0);
    i32(&mut exports, 0); // outer (plain int32 PackageIndex)
    ci(&mut exports, 6); // object_name "MyAnim"
    u32(&mut exports, 0);
    ci(&mut exports, anim.len() as i32);
    ci(&mut exports, anim_offset);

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
fn export_writes_gltf_and_bin() {
    let path = temp_file("character.u");
    std::fs::write(&path, build_package()).unwrap();
    let output = temp_file("character.gltf");

    let out = Command::new(bin())
        .arg("export")
        .arg(&path)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported"));
    assert!(stdout.contains("3 vertices"));

    let gltf = std::fs::read_to_string(&output).unwrap();
    assert!(gltf.contains("\"version\": \"2.0\""));
    assert!(gltf.contains("\"meshes\""));
    assert!(gltf.contains("\"skins\""));
    assert!(gltf.contains("\"animations\""));

    let bin_path = output.with_extension("bin");
    assert!(bin_path.is_file());
    assert!(!std::fs::read(&bin_path).unwrap().is_empty());
}

#[test]
fn export_mesh3d_writes_gltf_and_bin() {
    let Some(data) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/Naliskel_d.3d")
    else {
        return;
    };
    let output = temp_file("naliskel.gltf");

    let out = Command::new(bin())
        .arg("export-mesh3d")
        .arg(&data)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported"));
    assert!(stdout.contains("582 vertices")); // 194 tris * 3 wedges
    assert!(stdout.contains("2 morph target(s)"));

    let gltf = std::fs::read_to_string(&output).unwrap();
    assert!(gltf.contains("\"targets\""));

    let bin_path = output.with_extension("bin");
    assert!(bin_path.is_file());
    assert!(!std::fs::read(&bin_path).unwrap().is_empty());
}

// ---------------------------------------------------------------------------
// One minimal package per engine generation, so `info` and `list` are
// exercised against UE2/UE3/UE4/UE5 as well as the UE1 fixture above.
// ---------------------------------------------------------------------------

/// Compact-index UE1/UE2/UE3 package (see `package_robustness.rs` for the
/// byte-level rationale).
fn minimal_compact_package(
    version: u16,
    is_ue3: bool,
    class_name: &str,
    object_name: &str,
) -> Vec<u8> {
    let names = ["None", "Core", "Class", class_name, object_name];

    let mut w = BinaryWriter::new();
    w.write_u32(0x9E2A_83C1); // tag
    w.write_u16(version);
    w.write_u16(0); // licensee
    if is_ue3 {
        write_fstring_compact(&mut w, "None"); // (pre-validation UE3 layout)
    }
    w.write_u32(0); // package flags
    w.write_i32(names.len() as i32); // name count
    let name_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // export count
    let export_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // import count
    let import_offset_pos = w.position();
    w.write_i32(0);

    if is_ue3 {
        w.write_i32(0); // depends offset (>= 415)
    }
    w.write_u32(0); // guid
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_i32(0); // generation count
    if is_ue3 {
        w.write_i32(0); // engine version
        w.write_i32(0); // cooker version
        w.write_u32(0); // compression flags
        w.write_i32(0); // chunk count
    }

    let import_offset = w.position();
    write_compact_index(&mut w, 1); // class_package -> "Core"
    write_compact_index(&mut w, 2); // class_name -> "Class"
    if is_ue3 {
        write_compact_index(&mut w, 0); // outer (pre-validation UE3)
    } else {
        w.write_i32(0); // outer (plain int32 PackageIndex)
    }
    write_compact_index(&mut w, 3); // object_name -> class_name

    let name_offset = w.position();
    for name in names {
        write_fstring_compact(&mut w, name);
        if is_ue3 {
            w.write_u64(0);
        } else {
            w.write_u32(0);
        }
    }

    let export_offset = w.position();
    write_compact_index(&mut w, -1); // class -> import 0
    write_compact_index(&mut w, 0); // super
    if is_ue3 {
        write_compact_index(&mut w, 0); // outer (pre-validation UE3)
    } else {
        w.write_i32(0); // outer (plain int32 PackageIndex)
    }
    write_compact_index(&mut w, 4); // object_name -> object_name
    if is_ue3 {
        write_compact_index(&mut w, 0); // archetype
        w.write_u64(0); // 64-bit flags
    } else {
        w.write_u32(0); // 32-bit flags
    }
    write_compact_index(&mut w, 0); // serial size (0 -> no offset)

    w.patch_bytes(name_offset_pos, &(name_offset as i32).to_le_bytes());
    w.patch_bytes(export_offset_pos, &(export_offset as i32).to_le_bytes());
    w.patch_bytes(import_offset_pos, &(import_offset as i32).to_le_bytes());

    w.into_bytes()
}

fn assert_info_and_list(
    path: &std::path::Path,
    generation: &str,
    names: i32,
    class_name: &str,
    object_name: &str,
) {
    let info = Command::new(bin()).arg("info").arg(path).output().unwrap();
    assert!(
        info.status.success(),
        "info stderr: {}",
        String::from_utf8_lossy(&info.stderr)
    );
    let info_stdout = String::from_utf8_lossy(&info.stdout);
    assert!(
        info_stdout.contains(&format!("Generation: {generation}")),
        "info output: {info_stdout}"
    );
    assert!(info_stdout.contains(&format!("Names: {names}")));
    assert!(info_stdout.contains("Exports: 1"));
    assert!(info_stdout.contains("Imports: 1"));

    let list = Command::new(bin()).arg("list").arg(path).output().unwrap();
    assert!(
        list.status.success(),
        "list stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_stdout = String::from_utf8_lossy(&list.stdout);
    assert!(
        list_stdout.contains(class_name),
        "list should show class {class_name}: {list_stdout}"
    );
    assert!(
        list_stdout.contains(object_name),
        "list should show object {object_name}: {list_stdout}"
    );
}

#[test]
fn info_and_list_ue2() {
    let path = temp_file("ue2.u");
    std::fs::write(
        &path,
        minimal_compact_package(126, false, "StaticMesh", "MyMesh2"),
    )
    .unwrap();
    assert_info_and_list(&path, "UE2", 5, "StaticMesh", "MyMesh2");
}

#[test]
fn info_and_list_ue3() {
    let path = temp_file("ue3.upk");
    std::fs::write(
        &path,
        unrealizer_core::package::fixtures::minimal_ue3_package(500, "SkeletalMesh", "MyMesh3"),
    )
    .unwrap();
    assert_info_and_list(&path, "UE3", 5, "SkeletalMesh", "MyMesh3");
}

#[test]
fn info_and_list_ue4() {
    let path = temp_file("ue4.uasset");
    std::fs::write(
        &path,
        minimal_ue4_5_package(-7, 522, 0, "StaticMesh", "MyCube4"),
    )
    .unwrap();
    assert_info_and_list(&path, "UE4", 4, "StaticMesh", "MyCube4");
}

#[test]
fn info_and_list_ue5() {
    let path = temp_file("ue5.uasset");
    std::fs::write(
        &path,
        minimal_ue4_5_package(-8, 522, 1012, "SkeletalMesh", "MyMesh5"),
    )
    .unwrap();
    assert_info_and_list(&path, "UE5", 4, "SkeletalMesh", "MyMesh5");
}

fn ue5_sample(file: &str) -> Option<std::path::PathBuf> {
    unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), &format!("ue5/{file}"))
}

#[test]
fn info_and_list_real_ue5_samples() {
    for (file, class_name) in [
        ("female_common_Skeleton.uasset", "Skeleton"),
        ("female_common.uasset", "SkeletalMesh"),
    ] {
        let Some(path) = ue5_sample(file) else {
            return;
        };
        let info = Command::new(bin()).arg("info").arg(&path).output().unwrap();
        assert!(
            info.status.success(),
            "{file} info stderr: {}",
            String::from_utf8_lossy(&info.stderr)
        );
        let list = Command::new(bin()).arg("list").arg(&path).output().unwrap();
        assert!(
            list.status.success(),
            "{file} list stderr: {}",
            String::from_utf8_lossy(&list.stderr)
        );
        let list_stdout = String::from_utf8_lossy(&list.stdout);
        assert!(
            list_stdout.contains(class_name),
            "{file} list should show {class_name}: {list_stdout}"
        );
    }
}

// ---------------------------------------------------------------------------
// UE1 P8 texture fixture for the `export-texture` command (mirrors
// unrealizer-core/tests/ue1_texture.rs).
// ---------------------------------------------------------------------------

/// Build a package with `count` P8 textures (each a 2x2 mip sampling palette
/// entries 0-3) plus `count` referenced `UPalette` exports, named
/// `Tex0..Tex{n-1}` / `Pal0..Pal{n-1}`.
fn build_texture_package(count: usize) -> Vec<u8> {
    let mut names = vec![
        "None".to_string(),
        "Engine".to_string(),
        "Class".to_string(),
        "Texture".to_string(),
        "Palette".to_string(),
        "Format".to_string(),
    ];
    for i in 0..count {
        names.push(format!("Tex{i}"));
        names.push(format!("Pal{i}"));
    }

    let mut bodies = Vec::new();
    for i in 0..count {
        let mut tex = Vec::new();
        fname(&mut tex, 5); // "Format"
        u8(&mut tex, 0x01); // Byte, DataSize 1
        u8(&mut tex, 0); // TEXF_P8
        fname(&mut tex, 4); // "Palette"
        u8(&mut tex, 0x05); // Object, DataSize 1
        ci(&mut tex, (2 * i + 2) as i32); // raw index of the Pal{i} export
        fname(&mut tex, 0); // "None"
        ci(&mut tex, 1); // 1 mip
        i32(&mut tex, 0); // TLazyArray skip position
        ci(&mut tex, 4); // data length
        tex.extend_from_slice(&[0, 1, 2, 3]);
        i32(&mut tex, 2); // USize
        i32(&mut tex, 2); // VSize
        u8(&mut tex, 1); // UBits
        u8(&mut tex, 1); // VBits
        bodies.push(tex);

        let mut pal = Vec::new();
        fname(&mut pal, 0); // empty property list
        ci(&mut pal, 256);
        for c in 0..256 {
            let (r, g, bl, a) = match c {
                0 => (255, 0, 0, 255),
                1 => (0, 255, 0, 255),
                2 => (0, 0, 255, 255),
                3 => (255, 255, 255, 255),
                _ => (0, 0, 0, 255),
            };
            u8(&mut pal, r);
            u8(&mut pal, g);
            u8(&mut pal, bl);
            u8(&mut pal, a);
        }
        bodies.push(pal);
    }

    let mut h = Vec::new();
    u32(&mut h, 0x9E2A83C1);
    u16(&mut h, 68);
    u16(&mut h, 0);
    u32(&mut h, 0); // package flags (UE1/UE2 have no folder-name field)
    i32(&mut h, names.len() as i32);
    let name_offset_pos = h.len();
    u32(&mut h, 0);
    i32(&mut h, bodies.len() as i32);
    let export_offset_pos = h.len();
    u32(&mut h, 0);
    i32(&mut h, 2);
    let import_offset_pos = h.len();
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    i32(&mut h, 0);

    let mut imports = Vec::new();
    for object_name in [3i32, 4i32] {
        ci(&mut imports, 1);
        ci(&mut imports, 2);
        i32(&mut imports, 0); // outer (plain int32 PackageIndex)
        ci(&mut imports, object_name);
    }

    let mut name_table = Vec::new();
    for name in &names {
        fstring(&mut name_table, name);
        u32(&mut name_table, 0);
    }

    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mut body_offset = (name_offset as usize + name_table.len()) as i32;

    let mut exports = Vec::new();
    for i in 0..count {
        // Texture export: class import 0 ("Texture"), name "Tex{i}".
        ci(&mut exports, -1);
        ci(&mut exports, 0);
        i32(&mut exports, 0); // outer (plain int32 PackageIndex)
        ci(&mut exports, (6 + 2 * i) as i32);
        u32(&mut exports, 0);
        ci(&mut exports, bodies[2 * i].len() as i32);
        ci(&mut exports, body_offset);
        body_offset += bodies[2 * i].len() as i32;
        // Palette export: class import 1 ("Palette"), name "Pal{i}".
        ci(&mut exports, -2);
        ci(&mut exports, 0);
        i32(&mut exports, 0); // outer (plain int32 PackageIndex)
        ci(&mut exports, (7 + 2 * i) as i32);
        u32(&mut exports, 0);
        ci(&mut exports, bodies[2 * i + 1].len() as i32);
        ci(&mut exports, body_offset);
        body_offset += bodies[2 * i + 1].len() as i32;
    }
    let export_offset = body_offset as u32;

    let mut out = h;
    out[name_offset_pos..name_offset_pos + 4].copy_from_slice(&name_offset.to_le_bytes());
    out[export_offset_pos..export_offset_pos + 4].copy_from_slice(&export_offset.to_le_bytes());
    out[import_offset_pos..import_offset_pos + 4].copy_from_slice(&import_offset.to_le_bytes());
    out.extend_from_slice(&imports);
    out.extend_from_slice(&name_table);
    for body in &bodies {
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&exports);
    out
}

#[test]
fn export_texture_writes_png() {
    let path = temp_file("texture.utx");
    std::fs::write(&path, build_texture_package(1)).unwrap();
    let output = temp_file("texture.png");

    let out = Command::new(bin())
        .arg("export-texture")
        .arg(&path)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported"));
    assert!(stdout.contains("2x2"));

    let png = std::fs::read(&output).unwrap();
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
}

#[test]
fn export_texture_by_name_to_tga_with_mip_selection() {
    // Single-export path: resolve by export name, pick a mip level, and let
    // the output extension select the format (TGA here).
    let path = temp_file("named-texture.utx");
    std::fs::write(&path, build_texture_package(1)).unwrap();
    let output = temp_file("named-texture.tga");

    let out = Command::new(bin())
        .arg("export-texture")
        .arg(&path)
        .arg("Tex0")
        .arg("-o")
        .arg(&output)
        .arg("--mip")
        .arg("0")
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported"));
    assert!(stdout.contains("2x2"));

    // TGA, not PNG: non-empty and lacking the PNG magic.
    let tga = std::fs::read(&output).unwrap();
    assert!(!tga.is_empty());
    assert_ne!(&tga[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
}

#[test]
fn export_texture_all_writes_every_texture() {
    // Batch mode: 3 textures (plus their palettes) become Tex0.png..Tex2.png
    // in the output directory; palette exports are skipped.
    let path = temp_file("multi-texture.utx");
    std::fs::write(&path, build_texture_package(3)).unwrap();
    let dir = temp_file("textures-out");
    let _ = std::fs::remove_dir_all(&dir);

    let out = Command::new(bin())
        .arg("export-texture")
        .arg("--all")
        .arg(&path)
        .arg("-o")
        .arg(&dir)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported 3 texture(s)"));

    for name in ["Tex0", "Tex1", "Tex2"] {
        let png = std::fs::read(dir.join(format!("{name}.png")))
            .unwrap_or_else(|e| panic!("missing {name}.png: {e}"));
        assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 3);
}

#[test]
fn export_texture_all_rejects_package_without_texture2d() {
    // A UE4/UE5 package with no Texture2D exports must fail cleanly without
    // creating an empty output directory. (Distinct filename from
    // `info_and_list_ue4`'s `ue4.uasset` — tests share one temp dir and run
    // in parallel.)
    let path = temp_file("ue4-tex.uasset");
    std::fs::write(&path, minimal_ue4_5_package(-7, 522, 0, "Texture", "MyTex")).unwrap();
    let dir = temp_file("ue4-textures-out");
    let _ = std::fs::remove_dir_all(&dir);

    let out = Command::new(bin())
        .arg("export-texture")
        .arg("--all")
        .arg(&path)
        .arg("-o")
        .arg(&dir)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("no Texture2D exports found"),
        "stderr: {stderr}"
    );
    assert!(!dir.exists());
}

// ---------------------------------------------------------------------------
// `convert --to gltf`: one-folder character export (Phase C).
// ---------------------------------------------------------------------------

#[test]
fn convert_to_gltf_writes_a_character_folder() {
    let Some(source) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")
    else {
        return;
    };
    let out_dir = temp_file("merc-female-a-gltf");
    let _ = std::fs::remove_dir_all(&out_dir);

    let out = Command::new(bin())
        .arg("convert")
        .arg(&source)
        .arg("--asset")
        .arg("MercFemaleA")
        .arg("--to")
        .arg("gltf")
        .arg("-o")
        .arg(&out_dir)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    assert!(out_dir.join("MercFemaleA.gltf").is_file());
    assert!(out_dir.join("MercFemaleA.bin").is_file());
    assert!(out_dir.join("closure.json").is_file());
}

#[test]
fn convert_to_ue45_fails_when_the_package_has_no_texture() {
    // `--to ue45` writes textures only; a character package used to print
    // "unimplemented_or_partial", write nothing and exit 0.
    let Some(source) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")
    else {
        return;
    };
    let out_path = temp_file("merc-female-a-ue45");
    let _ = std::fs::remove_file(&out_path);

    let out = Command::new(bin())
        .arg("convert")
        .arg(&source)
        .arg("--to")
        .arg("ue45")
        .arg("-o")
        .arg(&out_path)
        .output()
        .unwrap();

    assert!(!out.status.success());
    assert!(!out_path.exists());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("textures only"), "stderr: {stderr}");
    assert!(stderr.contains("skeletal mesh"), "stderr: {stderr}");
    assert!(stderr.contains("--to gltf"), "stderr: {stderr}");
}

#[test]
fn convert_to_gltf_writes_a_ue1_weapon_folder() {
    // UT99-era first-person grenade launcher: a UE1 LodMesh with four
    // textures in the same package and eight vertex-animation sequences.
    let Some(source) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")
    else {
        return;
    };
    let out_dir = temp_file("gl1st-gltf");
    let _ = std::fs::remove_dir_all(&out_dir);

    let out = Command::new(bin())
        .args(["convert"])
        .arg(&source)
        .args(["--asset", "GL1st", "--to", "gltf", "-o"])
        .arg(&out_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out_dir.join("GL1st.gltf")).unwrap())
            .unwrap();
    assert_eq!(gltf["animations"].as_array().unwrap().len(), 8);
    assert_eq!(
        gltf["animations"][0]["channels"][0]["target"]["path"],
        "weights"
    );
    assert_eq!(gltf["images"].as_array().unwrap().len(), 4);
    assert!(out_dir.join("textures/JGL1st1.png").is_file());
}

#[test]
fn convert_to_gltf_writes_a_ue1_map_folder() {
    // A shipped UT99 map (one room, 19 actors); its textures live in
    // packages that are not in test-assets, so they are reported unresolved.
    let Some(source) = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue1/UT-Logo-Map.unr",
    ) else {
        return;
    };
    let out_dir = temp_file("logo-map-gltf");
    let _ = std::fs::remove_dir_all(&out_dir);

    let out = Command::new(bin())
        .args(["--json", "convert"])
        .arg(&source)
        .args(["--to", "gltf", "-o"])
        .arg(&out_dir)
        // Unresolved counts below assume no game install to fall back to.
        .env("UNREALIZER_NO_GAME_SEARCH", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["bsp_triangles"], 37);
    assert_eq!(summary["actors"], 19);

    let gltf: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out_dir.join("UT-Logo-Map.gltf")).unwrap())
            .unwrap();
    assert_eq!(gltf["nodes"][0]["children"].as_array().unwrap().len(), 21);
    assert_eq!(
        gltf["extensions"]["KHR_lights_punctual"]["lights"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out_dir.join("map.json")).unwrap()).unwrap();
    assert_eq!(manifest["textures_unresolved"].as_array().unwrap().len(), 4);
}

#[test]
fn convert_to_gltf_writes_a_ue2_static_mesh_folder() {
    // A shipped UT2004 static mesh; its texture package is not in
    // test-assets, so the one material slot is reported unresolved.
    let Some(source) = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue2/GeneralStatic.usx",
    ) else {
        return;
    };
    let out_dir = temp_file("static-mesh-gltf");
    let _ = std::fs::remove_dir_all(&out_dir);

    let out = Command::new(bin())
        .args(["--json", "convert"])
        .arg(&source)
        .args(["--asset", "SkyBoxCylinder", "--to", "gltf", "-o"])
        .arg(&out_dir)
        // Unresolved counts below assume no game install to fall back to.
        .env("UNREALIZER_NO_GAME_SEARCH", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["vertices"], 48);
    assert_eq!(summary["images_unresolved"], 1);
    let gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("SkyBoxCylinder.gltf")).unwrap(),
    )
    .unwrap();
    assert_eq!(gltf["meshes"].as_array().unwrap().len(), 1);
    assert!(gltf.get("skins").is_none());
}

#[test]
fn ut3_krall_resolves_neighboring_textures_in_convert_and_viewer() {
    let _ = check_ut3_krall_materials("SK_CH_Krall_Cine_Male01", |slot, channel| {
        let part = ["MBody", "MHead"][slot];
        format!("T_CH_Krall_{part}01_{channel}01_V01_SK1")
    });
}

#[test]
fn ut3_krall_rebuilds_cooked_composites_in_convert_and_viewer() {
    let asset = "SK_CH_Krall_Crowd_02";
    let Some(output) = check_ut3_krall_materials(asset, |slot, channel| {
        let part = ["HEAD", "BODY"][slot];
        format!("{asset}_{part}_{channel}01")
    }) else {
        return;
    };
    let closure: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("closure.json")).unwrap()).unwrap();
    let preserved = closure["report"]["preserved"].as_array().unwrap();
    for parts in [
        "SK_CH_Krall_Male_Head01",
        "SK_CH_Krall_Male_Arms05, SK_CH_Krall_Male_Thighs04, SK_CH_Krall_Male_Torso01",
    ] {
        assert!(preserved
            .iter()
            .any(|entry| { entry.as_str().is_some_and(|text| text.ends_with(parts)) }));
    }
}

fn check_ut3_krall_materials(
    asset: &str,
    expected_texture: impl Fn(usize, char) -> String,
) -> Option<PathBuf> {
    let Some(package_dir) =
        unrealizer_core::test_support::test_assets_dir(env!("CARGO_MANIFEST_DIR"))
    else {
        return None;
    };
    let cine = package_dir.join("CH_Krall_Cine.upk");
    if !cine.is_file() || !package_dir.join("CH_Krall_Male.upk").is_file() {
        return None;
    }

    let output = temp_file(asset);
    let result = Command::new(bin())
        .current_dir(&package_dir)
        .args(["convert", "CH_Krall_Cine.upk", "--asset", asset, "-o"])
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );

    let gltf: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join(format!("{asset}.gltf"))).unwrap())
            .unwrap();
    let materials = gltf["materials"].as_array().unwrap();
    assert_eq!(materials.len(), 2);
    assert_eq!(gltf["images"].as_array().unwrap().len(), 4);

    let view = unrealizer_viewer::loaders::load(
        &cine,
        Some(&unrealizer_viewer::loaders::PackageEntry {
            name: asset.into(),
            class: "SkeletalMesh".into(),
        }),
    )
    .unwrap();
    assert_eq!(view.name, asset);
    assert_eq!(view.materials.len(), materials.len());
    for (slot, material) in materials.iter().enumerate() {
        let base_color = &material["pbrMetallicRoughness"]["baseColorTexture"];
        for (reference, channel) in [(base_color, 'D'), (&material["normalTexture"], 'N')] {
            let texture = reference["index"].as_u64().unwrap() as usize;
            let image = gltf["textures"][texture]["source"].as_u64().unwrap() as usize;
            let uri = gltf["images"][image]["uri"].as_str().unwrap();
            let expected = expected_texture(slot, channel);
            assert_eq!(uri, format!("textures/{expected}.png"));
            let png = std::fs::read(output.join(uri)).unwrap();
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1024);
            assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 1024);
            if channel == 'D' {
                let preview = view.materials[slot].texture.as_ref().unwrap();
                assert_eq!(preview.name, expected);
                assert_eq!((preview.width, preview.height), (1024, 1024));
            } else {
                let preview = &view.materials[slot].normal_map.as_ref().unwrap().image;
                assert_eq!(preview.name, expected);
                assert_eq!((preview.width, preview.height), (1024, 1024));
            }
        }
    }
    Some(output)
}

#[test]
fn convert_to_gltf_writes_a_ue3_static_mesh_with_collision() {
    // A UT3 (v512) static mesh: 12 render triangles, 12 kDOP collision
    // triangles, and its RB_BodySetup convex hull (8 corners, 12 triangles)
    // as a `UCX_` mesh node.
    let Some(source) = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue3/UN_SimpleMeshes.upk",
    ) else {
        return;
    };
    let out_dir = temp_file("ue3-static-mesh-gltf");
    let _ = std::fs::remove_dir_all(&out_dir);

    let out = Command::new(bin())
        .args(["--json", "convert"])
        .arg(&source)
        .args(["--asset", "TexPropCube_Dup", "--to", "gltf", "-o"])
        .arg(&out_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["vertices"], 48);
    assert_eq!(summary["collision_triangles"], 12);
    assert_eq!(summary["collision_hulls"], 1);
    let gltf: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(out_dir.join("TexPropCube_Dup.gltf")).unwrap(),
    )
    .unwrap();
    let names: Vec<&str> = gltf["meshes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["TexPropCube_Dup", "UCX_TexPropCube_Dup_00"]);
    let collision = &gltf["meshes"][1]["primitives"][0];
    assert!(collision.get("material").is_none());
    let index_accessor = collision["indices"].as_u64().unwrap() as usize;
    assert_eq!(gltf["accessors"][index_accessor]["count"], 36);
    // The hull wraps the cube: same bounds as the render mesh.
    let bounds = |mesh: usize| {
        let a = gltf["meshes"][mesh]["primitives"][0]["attributes"]["POSITION"]
            .as_u64()
            .unwrap() as usize;
        ["min", "max"].map(|k| {
            gltf["accessors"][a][k]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect::<Vec<_>>()
        })
    };
    for (r, h) in bounds(0).iter().flatten().zip(bounds(1).iter().flatten()) {
        assert!((r - h).abs() < 0.001, "render {r} vs hull {h}");
    }
    let view = unrealizer_viewer::loaders::load(&source, None).unwrap();
    assert_eq!(view.name, "TexPropCube_Dup");
    assert_eq!(view.triangle_count(), 12);
}

#[test]
fn export_texture_from_real_ue1_package() {
    // Real UT99 texture package: 7 UPalette + 7 UTexture exports. The first
    // Texture export is `t_blue`, a 256x256 P8 texture with a 9-level mip
    // chain. This exercises the full read -> decode -> PNG path against
    // engine-written bytes rather than a synthetic fixture.
    let Some(real) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/Male1Skins.utx")
    else {
        return;
    };
    let output = temp_file("male1skins.png");

    let out = Command::new(bin())
        .arg("export-texture")
        .arg(&real)
        .arg("-o")
        .arg(&output)
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Exported"));
    assert!(stdout.contains("256x256"));
    assert!(stdout.contains("9 mip level(s)"));

    let png = std::fs::read(&output).unwrap();
    assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
}

#[test]
fn mix_builds_a_weapon_from_a_weapon_recipe() {
    // Unreal Mission Pack: the CAR with the rocket launcher's barrel, firing
    // the rocket launcher's rockets and the grenade launcher's grenades.
    let Some(upak) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")
    else {
        return;
    };
    let recipe = temp_file("rocket-car.recipe.json");
    std::fs::write(
        &recipe,
        serde_json::to_vec(&serde_json::json!({
            "name": "RocketCAR",
            "base": "car",
            "parts": [{ "source": "rl", "parts": ["barrel"] }],
            "fire_modes": [
                { "mode": "primary", "projectile": "rocket", "overrides": { "damage": 120 } },
                { "mode": "alt", "projectile": "grenade" }
            ],
            "sources": {
                "car": { "package": upak, "class": "CARifle" },
                "rl": { "package": upak, "class": "RocketLauncher" }
            },
            "projectiles": {
                "rocket": { "package": upak, "class": "UPakRocket" },
                "grenade": { "package": upak, "class": "GLGrenade" }
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let out_dir = temp_file("rocket-car");
    let _ = std::fs::remove_dir_all(&out_dir);
    let out = Command::new(bin())
        .args(["--json", "mix"])
        .arg(&recipe)
        .arg("-o")
        .arg(&out_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["kind"], "weapon");
    assert_eq!(summary["parts"]["barrel"], "rl");
    assert_eq!(summary["fire_modes"][0]["properties"]["damage"], 120.0);
    for f in [
        "RocketCAR.gltf",
        "weapon.json",
        "projectiles/rocket/rocketL.gltf",
        "projectiles/grenade/Grenade.gltf",
    ] {
        assert!(out_dir.join(f).is_file(), "{f}");
    }

    let out = Command::new(bin())
        .args(["--json", "weapon-info"])
        .arg(&upak)
        .args(["--class", "RocketLauncher"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["analysis"]["name"], "RL1st");
    assert_eq!(
        info["class"]["fire_modes"][0]["projectile_class"],
        "UPakRocket"
    );
}

#[test]
fn mix_installs_character_and_weapon_into_ut2004_folder() {
    let Some(ukx) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")
    else {
        return;
    };
    let Some(upak) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")
    else {
        return;
    };
    let game_dir = temp_file("ut2004-install");
    let _ = std::fs::remove_dir_all(&game_dir);
    std::fs::create_dir_all(game_dir.join("System")).unwrap();
    std::fs::write(game_dir.join("System/UT2004.exe"), b"").unwrap();
    std::fs::write(
        game_dir.join("System/UT2004.ini"),
        b"[Editor.EditorEngine]\r\n",
    )
    .unwrap();

    // Character install
    let char_recipe = temp_file("install-char.recipe.json");
    std::fs::write(
        &char_recipe,
        serde_json::to_vec(&serde_json::json!({
            "name": "TestMerc",
            "base": "merc",
            "sources": { "merc": { "package": ukx, "asset": "MercFemaleB" } },
            "parts": [{ "source": "merc", "regions": ["head"] }]
        }))
        .unwrap(),
    )
    .unwrap();
    let char_out = temp_file("install-char-out");
    let _ = std::fs::remove_dir_all(&char_out);
    let out = Command::new(bin())
        .args(["--json", "mix"])
        .arg(&char_recipe)
        .arg("-o")
        .arg(&char_out)
        .arg("--install")
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(game_dir.join("TestMerc/Classes/TestMerc.uc").is_file());
    assert!(game_dir.join("TestMerc/Models/TestMerc.psk").is_file());
    assert!(game_dir.join("System/TestMerc.upl").is_file());

    // Weapon install
    let w_recipe = temp_file("install-weapon.recipe.json");
    std::fs::write(
        &w_recipe,
        serde_json::to_vec(&serde_json::json!({
            "name": "InstallCAR",
            "base": "car",
            "fire_modes": [{ "mode": "primary", "overrides": { "damage": 80 } }],
            "sources": { "car": { "package": upak, "class": "CARifle" } }
        }))
        .unwrap(),
    )
    .unwrap();
    let w_out = temp_file("install-weapon-out");
    let _ = std::fs::remove_dir_all(&w_out);
    let out = Command::new(bin())
        .args(["--json", "mix"])
        .arg(&w_recipe)
        .arg("-o")
        .arg(&w_out)
        .arg("--install")
        .arg(&game_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(game_dir.join("InstallCAR/Classes/InstallCAR.uc").is_file());
    assert!(game_dir
        .join("InstallCAR/Classes/InstallCARFire.uc")
        .is_file());
    assert!(game_dir
        .join("InstallCAR/Classes/InstallCARPickup.uc")
        .is_file());
    assert!(game_dir.join("InstallCAR/Models/InstallCAR.psk").is_file());
}
