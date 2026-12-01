//! End-to-end validation of the UE1 package parser against real shipped
//! game files in `test-assets/ue1/`: a code package (`.u`), a map (`.unr`),
//! a texture package (`.utx`), a sound package (`.uax`), and a music module
//! (`.umx`).
//!
//! Unlike the synthetic fixtures, these exercise the parser against bytes
//! written by the actual Unreal engine: version 60/61 (null-terminated names,
//! pre-68 heritage tail) and version 68 (compact-index FStrings, GUID +
//! generations).

use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue1;
use unrealizer_core::codecs::texture::TEXF_P8;
use unrealizer_core::export::png;
use unrealizer_core::package::{EngineGeneration, Package};

fn asset(name: &str) -> Option<Vec<u8>> {
    let path = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        &format!("ue1/{name}"),
    )?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

struct Expectation {
    file: &'static str,
    version: i32,
    names: usize,
    exports: usize,
    imports: usize,
    has_guid: bool,
    first_name: &'static str,
}

#[test]
fn parses_real_ue1_packages() {
    let cases = [
        Expectation {
            file: "UPak.u",
            version: 68,
            names: 2628,
            exports: 3339,
            imports: 1042,
            has_guid: true,
            first_name: "None",
        },
        Expectation {
            file: "Chizra.unr",
            version: 60,
            names: 18847,
            exports: 18739,
            imports: 332,
            has_guid: false,
            first_name: "None",
        },
        Expectation {
            file: "Male1Skins.utx",
            version: 61,
            names: 32,
            exports: 14,
            imports: 3,
            has_guid: false,
            first_name: "None",
        },
        Expectation {
            file: "AmbOutside.uax",
            version: 61,
            names: 95,
            exports: 87,
            imports: 4,
            has_guid: false,
            first_name: "None",
        },
        Expectation {
            file: "Chizra1.umx",
            version: 61,
            names: 8,
            exports: 1,
            imports: 2,
            has_guid: false,
            // Tracker-module packages don't use the usual "None" name 0.
            first_name: "s3m",
        },
    ];

    for case in cases {
        let Some(bytes) = asset(case.file) else {
            return;
        };
        let pkg = Package::parse(&bytes)
            .unwrap_or_else(|e| panic!("{}: failed to parse: {e}", case.file));

        assert_eq!(
            pkg.header.generation,
            EngineGeneration::Ue1,
            "{}",
            case.file
        );
        assert_eq!(pkg.header.version, case.version, "{}", case.file);
        assert_eq!(pkg.names.len(), case.names, "{}", case.file);
        assert_eq!(pkg.exports.len(), case.exports, "{}", case.file);
        assert_eq!(pkg.imports.len(), case.imports, "{}", case.file);
        assert_eq!(pkg.header.guid.is_some(), case.has_guid, "{}", case.file);
        assert!(!pkg.reverse_bytes, "{}", case.file);

        assert_eq!(pkg.names[0].name, case.first_name, "{}", case.file);
    }
}

#[test]
fn real_ue1_package_exports_resolve_names() {
    // Male1Skins.utx is a texture package: its exports are UTexture/UPalette
    // objects whose names come from the (null-terminated) name table.
    let Some(bytes) = asset("Male1Skins.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).unwrap();

    // Every export's object name must resolve to a non-empty name-table entry.
    for export in &pkg.exports {
        assert!(!export.object_name.is_empty());
    }

    // Every import references a class name and class package present in the
    // name table.
    for import in &pkg.imports {
        assert!(!import.class_name.is_empty());
        assert!(!import.class_package.is_empty());
        assert!(!import.object_name.is_empty());
    }
}

#[test]
fn reads_real_ue1_p8_texture_from_male1skins() {
    // Male1Skins.utx ships 7 UPalette + 7 UTexture exports; the first Texture
    // export is `t_blue`, a 256x256 P8 texture with a full mip chain.
    let Some(bytes) = asset("Male1Skins.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse Male1Skins.utx");
    let texture = ue1::read_texture(&pkg, &bytes).expect("read texture");

    assert_eq!(texture.name, "t_blue");
    assert_eq!(texture.width, 256);
    assert_eq!(texture.height, 256);
    // 256 -> 1 across 9 levels (256,128,64,32,16,8,4,2,1).
    assert_eq!(texture.mips.len(), 9);

    let mip = texture.base().unwrap();
    assert_eq!(mip.width, 256);
    assert_eq!(mip.height, 256);
    assert_eq!(mip.pixels.len(), 256 * 256 * 4);

    // The palette is real skin data, so the decoded base mip must contain
    // non-transparent, non-uniform pixels (guards against a decode that
    // silently reads garbage indices or an all-zero palette).
    assert!(mip.pixels.iter().any(|&p| p != 0), "all-zero pixels");
    assert!(
        mip.pixels.chunks_exact(4).any(|px| px[3] != 0),
        "fully transparent"
    );
    let first = &mip.pixels[..4];
    assert!(
        mip.pixels.chunks_exact(4).any(|px| px != first),
        "uniform image"
    );
}

#[test]
fn exports_real_ue1_texture_to_png_and_round_trips() {
    let Some(bytes) = asset("Male1Skins.utx") else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse Male1Skins.utx");
    let texture = ue1::read_texture(&pkg, &bytes).expect("read texture");

    let png_bytes = png::encode_texture_png(&texture).expect("encode PNG");
    assert_eq!(
        &png_bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    );

    let (width, height, pixels) = png::decode_png_rgba(&png_bytes).expect("decode PNG");
    assert_eq!((width, height), (256, 256));
    assert_eq!(pixels, texture.base().unwrap().pixels);
}

#[test]
fn reads_all_real_ue1_textures() {
    // Every texture export in both real UE1 packages decodes end-to-end: the
    // 7 skins in Male1Skins.utx and the 112 textures embedded in the UPak.u
    // code package (which include non-square 128x256 chains that clamp at
    // 1x1, and a degenerate single-mip 1x1 texture). These particular UT99
    // assets are all paletted P8.
    let cases = [("Male1Skins.utx", 7), ("UPak.u", 112)];
    let mut total = 0;
    for (file, expected) in cases {
        let Some(bytes) = asset(file) else {
            return;
        };
        let pkg = Package::parse(&bytes).unwrap_or_else(|e| panic!("{file}: parse: {e}"));
        let textures = ue1::read_all_textures(&pkg, &bytes)
            .unwrap_or_else(|e| panic!("{file}: read textures: {e}"));

        let texture_exports: Vec<_> = pkg
            .exports
            .iter()
            .filter(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Texture"))
            .collect();
        assert_eq!(texture_exports.len(), textures.len(), "{file}");
        assert_eq!(textures.len(), expected, "{file}");

        for (export, texture) in texture_exports.iter().zip(&textures) {
            total += 1;
            assert_eq!(
                ue1::texture_format(&pkg, export, &bytes).unwrap(),
                TEXF_P8,
                "{}: format",
                texture.name
            );

            // Full mip chain: each level is half of the previous in each
            // dimension, or stays put once a dimension has clamped at 1. Every
            // mip's payload is tightly-packed RGBA8.
            let mut prev: Option<(u32, u32)> = None;
            for mip in &texture.mips {
                if let Some((w, h)) = prev {
                    assert!(
                        mip.width * 2 == w || mip.width == w,
                        "{}: mip width {} not half of {w}",
                        texture.name,
                        mip.width
                    );
                    assert!(
                        mip.height * 2 == h || mip.height == h,
                        "{}: mip height {} not half of {h}",
                        texture.name,
                        mip.height
                    );
                    assert!(
                        mip.width <= w && mip.height <= h,
                        "{}: mip grows",
                        texture.name
                    );
                }
                prev = Some((mip.width, mip.height));
                assert_eq!(
                    mip.pixels.len() as u64,
                    mip.width as u64 * mip.height as u64 * 4,
                    "{}: mip payload",
                    texture.name
                );
                assert!(
                    mip.pixels.iter().any(|&p| p != 0),
                    "{}: all-zero mip",
                    texture.name
                );
            }

            // The base mip round-trips through PNG losslessly.
            let png_bytes = png::encode_texture_png(texture).expect("encode PNG");
            let (width, height, pixels) = png::decode_png_rgba(&png_bytes).expect("decode PNG");
            assert_eq!(
                (width, height),
                (texture.width, texture.height),
                "{}",
                texture.name
            );
            assert_eq!(pixels, texture.base().unwrap().pixels, "{}", texture.name);
        }
    }
    assert_eq!(total, 7 + 112);
}
