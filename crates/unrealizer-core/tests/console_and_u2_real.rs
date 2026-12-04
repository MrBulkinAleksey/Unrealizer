//! Real UC2, Unreal II and UC1 packages in test-assets/.

use unrealizer_core::assets::{level, ue2};
use unrealizer_core::package::Package;

fn asset(name: &str) -> Option<Vec<u8>> {
    let path = unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), name)?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn uc2_character_reads_with_animations() {
    let Some(bytes) = asset("K_Female.ukx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let c = ue2::read_character_named(&pkg, &bytes, Some("NF_Body")).unwrap();
    assert_eq!(c.mesh.vertices.len(), 5140);
    assert_eq!(c.skeleton.bones.len(), 58);
    assert_eq!(c.animations.len(), 197);
    // Packed flex-track quaternions decode to unit length.
    let q = c.animations[1].tracks[0].rotations[0];
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    assert!((len - 1.0).abs() < 1e-3, "quaternion length {len}");
}

#[test]
fn every_uc2_mesh_in_k_female_reads() {
    let Some(bytes) = asset("K_Female.ukx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let names: Vec<String> = pkg
        .exports
        .iter()
        .filter(|e| unrealizer_core::assets::common::export_class_name(&pkg, e) == "SkeletalMesh")
        .map(|e| e.object_name.clone())
        .collect();
    assert_eq!(names.len(), 22);
    for name in names {
        ue2::read_character_named(&pkg, &bytes, Some(&name))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[test]
fn uc2_textures_decode() {
    let Some(bytes) = asset("T_CharacterSkins.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let t = pkg.texture_by_name("NF_Body_Diffuse", &bytes).unwrap();
    let base = t.base().unwrap();
    assert_eq!((base.width, base.height), (256, 256));
    assert_eq!(ue2::read_all_textures(&pkg, &bytes).unwrap().len(), 225);
}

#[test]
fn uc2_map_reads_actors_and_strip_static_meshes() {
    let Some(bytes) = asset("DM-Praxis.unr") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let lvl = level::read_level(&pkg, &bytes).unwrap();
    assert!(!lvl.bsp.is_empty());
    // Actors saved in a state (16-bit code offset) read too.
    assert_eq!(lvl.actors.len(), 1215);
    assert!(lvl.actors.iter().any(|a| a.class == "StaticMeshActor"));
    // NumFaces 138: a 140-index strip, 18 degenerate triangles dropped.
    let mesh = ue2::read_static_mesh(&pkg, &bytes).unwrap();
    assert_eq!(mesh.indices.len(), 120 * 3);
}

#[test]
fn uc2_dev_map_reads_bsp_with_dead_sphere() {
    // A v128 UC2 development map: its BSP nodes still carry the 16-byte
    // InclusiveSphereBound that UT2004 (also v128) dropped.
    let Some(bytes) = asset("test_ninjaJumping.unr") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    assert_eq!(pkg.header.version, 128);
    let lvl = level::read_level(&pkg, &bytes).unwrap();
    assert!(!lvl.bsp.is_empty());
}

#[test]
fn unreal2_textures_static_meshes_and_map() {
    let Some(bytes) = asset("Glands.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let t = pkg.texture_by_name("MetlWall_U06B441_new", &bytes).unwrap();
    assert_eq!(t.base().unwrap().width, 512);

    let Some(bytes) = asset("PD_Hell.un2") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let mesh = ue2::read_static_mesh(&pkg, &bytes).unwrap();
    assert!(mesh.vertices.len() > 100);
    let lvl = level::read_level(&pkg, &bytes).unwrap();
    assert!(!lvl.bsp.is_empty());
    assert_eq!(lvl.actors.len(), 145);
}

#[test]
fn uc1_texture_skips_the_empty_top_mip() {
    let Some(bytes) = asset("uc1/AdriftML.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();
    let t = ue2::read_texture(&pkg, &bytes).unwrap();
    let base = t.base().unwrap();
    assert_eq!((base.width, base.height), (32, 32));
}
