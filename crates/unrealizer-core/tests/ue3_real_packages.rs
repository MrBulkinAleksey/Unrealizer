//! Stage 02: parse a real UT3 package so the UE3 texture path can be
//! reached. `CH_Krall_Cine.upk` is a cinematic character package: it has
//! no inline `Texture2D` exports (skins are `Texture2DComposite` plus
//! imported textures from other packages).

use unrealizer_core::package::{EngineGeneration, Package};

fn krall_cine() -> Option<Vec<u8>> {
    let path =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "CH_Krall_Cine.upk")?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn parses_real_ut3_package_tables() {
    let Some(bytes) = krall_cine() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse CH_Krall_Cine.upk");
    assert_eq!(pkg.header.generation, EngineGeneration::Ue3);
    assert_eq!(pkg.header.version, 512);
    assert_eq!(pkg.names.len(), 261);
    assert_eq!(pkg.imports.len(), 27);
    assert_eq!(pkg.exports.len(), 59);
    assert!(pkg.names.iter().any(|n| n.name == "AnimSequence"));
    assert!(pkg
        .exports
        .iter()
        .any(|e| e.object_name == "SK_CH_Krall_Cine_Male01"));
    assert!(pkg.imports.iter().any(|i| i.class_name == "Texture2D"));
}

#[test]
fn reads_real_ut3_skeletal_mesh() {
    let Some(bytes) = krall_cine() else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let export = pkg
        .exports
        .iter()
        .find(|e| e.object_name == "SK_CH_Krall_Cine_Male01")
        .unwrap();
    let mesh = unrealizer_core::assets::ue3::read_skeletal_mesh_export(&pkg, export, &bytes)
        .expect("read SK_CH_Krall_Cine_Male01");
    assert_eq!(mesh.vertices.len(), 7084);
    assert_eq!(mesh.skeleton.bones.len(), 83);
    assert_eq!(mesh.materials.len(), 2);
    // Two SkeletalMeshSocket exports, each on a bone of this skeleton.
    assert_eq!(mesh.sockets.len(), 2);
    assert!(mesh
        .sockets
        .iter()
        .all(|s| (s.bone as usize) < 83 && !s.name.is_empty()));
    assert!(!mesh.indices.is_empty() && mesh.indices.len() % 3 == 0);
    let n = mesh.vertices.len() as u32;
    assert!(mesh.indices.iter().all(|&i| i < n));
    // Every vertex is skinned to a real bone with weights summing to ~1.
    for v in &mesh.vertices {
        let total: f32 = v.influences.iter().map(|i| i.weight).sum();
        assert!((total - 1.0).abs() < 0.02, "weights sum {total}");
        assert!(v.influences.iter().all(|i| (i.bone as usize) < 83));
    }
}

#[test]
fn reads_real_ut3_compressed_animations() {
    let Some(bytes) = krall_cine() else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let character = unrealizer_core::assets::ue3::read_character(&pkg, &bytes).unwrap();
    // Cine_runs: two Float96NoW-rotation sequences over 89 tracked bones.
    assert_eq!(character.animations.len(), 2);
    for seq in &character.animations {
        assert!(seq.num_frames > 1);
        assert!(seq.tracks.len() > 80, "{} tracks", seq.tracks.len());
        for track in &seq.tracks {
            for q in &track.rotations {
                let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
                assert!((n - 1.0).abs() < 1e-3);
            }
        }
    }
}
