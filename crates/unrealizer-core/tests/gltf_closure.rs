//! Phase C: `export_closure` against the real HumanFemaleA.ukx fixture (no
//! skin packages, so textures stay unresolved but materials/skeleton/anim
//! must still come through).

use unrealizer_core::convert::character::load_ue2_closure;
use unrealizer_core::export::gltf::export_closure;
use unrealizer_core::ir::closure::CharacterSource;
use unrealizer_core::package::Package;

fn human_female() -> Option<Vec<u8>> {
    let path =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn export_closure_for_merc_female_a() {
    let Some(bytes) = human_female() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse HumanFemaleA.ukx");
    let closure = load_ue2_closure(
        CharacterSource::Ue2Package {
            path: "HumanFemaleA.ukx".into(),
            package_name: "HumanFemaleA".into(),
            object_name: Some("MercFemaleA".into()),
        },
        &pkg,
        &bytes,
        Some("MercFemaleA"),
        &[],
    )
    .expect("load closure");

    let doc = export_closure(&closure, "MercFemaleA.bin", "textures").expect("export closure");
    let json: serde_json::Value = serde_json::from_str(&doc.json).expect("glTF JSON should parse");

    assert_eq!(json["materials"].as_array().unwrap().len(), 2);
    assert_eq!(
        json["images"].as_array().map(|a| a.len()).unwrap_or(0),
        0,
        "skins live in PlayerSkins.utx, not the .ukx"
    );
    assert_eq!(json["skins"][0]["joints"].as_array().unwrap().len(), 39);
    assert!(!json["animations"].as_array().unwrap().is_empty());
}
