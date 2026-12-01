use unrealizer_core::assets::ue1;
use unrealizer_core::ir::material::{translate_legacy_to_pbr, BlendMode};
use unrealizer_core::package::Package;

#[test]
fn ue1_texture_becomes_pbr_material_with_defaults() {
    let Some(path) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/Male1Skins.utx")
    else {
        return;
    };
    let bytes = std::fs::read(&path).unwrap();
    let pkg = Package::parse(&bytes).unwrap();
    let tex = ue1::read_texture(&pkg, &bytes).unwrap();
    let pbr = translate_legacy_to_pbr(&tex.name, Some(tex.clone()), None, None, 0, false);
    assert_eq!(pbr.blend_mode, BlendMode::Opaque);
    assert!(pbr.roughness >= 0.0);
    assert_eq!(pbr.name, tex.name);
}
