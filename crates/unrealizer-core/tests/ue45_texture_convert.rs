//! Stage 02 audit: convert a real UE1 texture through the UE4/UE5 hub
//! writer and read the cooked mips back identically.

use std::path::Path;

use unrealizer_core::assets::ue1;
use unrealizer_core::convert_texture;
use unrealizer_core::package::Package;

fn male1_skins() -> Option<Vec<u8>> {
    let path = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue1/Male1Skins.utx",
    )?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn convert_real_ue1_texture_to_ue45_round_trips_decoded_mips() {
    let Some(bytes) = male1_skins() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse Male1Skins.utx");
    let texture = ue1::read_texture(&pkg, &bytes).expect("read first UE1 texture");
    assert!(
        !texture.mips.is_empty(),
        "source texture must have at least a base mip"
    );

    let converted = convert_texture(Path::new("Male1Skins.utx"), &texture, "ue45")
        .expect("convert_texture to ue45");
    assert!(converted.errors.is_empty(), "{:?}", converted.errors);
    assert!(!converted.body_bytes.is_empty());

    let parsed = Package::parse(&converted.body_bytes).expect("parse written ue45 package");
    let read = unrealizer_core::assets::read_texture(&converted.body_bytes, &parsed, 0)
        .expect("read cooked Texture2D back");

    assert_eq!(read.width, texture.width);
    assert_eq!(read.height, texture.height);
    assert_eq!(read.mips.len(), texture.mips.len());
    for (src, dst) in texture.mips.iter().zip(read.mips.iter()) {
        assert_eq!((dst.width, dst.height), (src.width, src.height));
        assert_eq!(dst.pixels, src.pixels);
    }
}
