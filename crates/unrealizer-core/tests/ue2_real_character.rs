//! Real UT2003-era character package (`HumanFemaleA.ukx`, version 125).

use unrealizer_core::assets::ue2;
use unrealizer_core::export::gltf;
use unrealizer_core::package::Package;

fn human_female() -> Option<Vec<u8>> {
    let path =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn reads_real_ue2_humanfemalea_skeleton() {
    let Some(bytes) = human_female() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse HumanFemaleA.ukx");
    let character = ue2::read_character(&pkg, &bytes).expect("read character");
    assert_eq!(character.skeleton.bone_count(), 31);
    assert!(
        character.animations.len() >= 80,
        "got {} animations",
        character.animations.len()
    );
    assert!(character.animations.iter().any(|a| a.num_frames > 0));
    assert!(!character.mesh.vertices.is_empty());
    assert!(character.skeleton.bones.iter().any(|b| b.parent == -1));
    for bone in &character.skeleton.bones {
        if bone.parent >= 0 {
            assert!(
                (bone.parent as usize) < character.skeleton.bone_count(),
                "bone {} parent {} out of range",
                bone.name,
                bone.parent
            );
        }
    }
}

#[test]
fn exports_real_ue2_humanfemalea_to_gltf() {
    let Some(bytes) = human_female() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse");
    let character = ue2::read_character(&pkg, &bytes).expect("read");
    let doc = gltf::export_character(&character, "HumanFemaleA.bin").expect("gltf");
    assert_eq!(doc.stats.bone_count, 31);
    assert!(doc.stats.vertex_count > 0);
    assert!(doc.json.contains("\"skins\""));
    assert!(!doc.bin.is_empty());
}
