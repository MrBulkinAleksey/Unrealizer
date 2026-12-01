//! End-to-end tests for the shared UE1/UE2 `UTexture` reader against a
//! synthetic UE2 (version 126, UT2004) package: a DXT1 texture, a P8 texture
//! with its referenced `UPalette`, and an L8 grayscale texture — the formats
//! UT2003/2004 shipped in. Exercises read -> IR -> PNG export.

use unrealizer_core::assets::ue2;
use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::export::png;
use unrealizer_core::package::compact_index::write_compact_index;
use unrealizer_core::package::{Package, PACKAGE_FILE_TAG};

fn ci(b: &mut Vec<u8>, v: i32) {
    let mut w = BinaryWriter::new();
    write_compact_index(&mut w, v);
    b.extend_from_slice(&w.into_bytes());
}

fn fstring(b: &mut Vec<u8>, s: &str) {
    ci(b, s.len() as i32 + 1);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

fn fname(b: &mut Vec<u8>, idx: i32) {
    ci(b, idx);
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

struct ExportRow {
    class: i32,
    super_idx: i32,
    outer: i32,
    object_name: i32,
    flags: u32,
}

/// Assemble a minimal UE2 package (version 126) around `bodies` (the raw
/// serialized bytes of each export) and `imports` (serialized import rows).
/// The name table, export table, and all header offsets are computed here.
#[allow(clippy::too_many_arguments)]
fn assemble(
    names: &[&str],
    import_count: i32,
    imports: Vec<u8>,
    bodies: &[Vec<u8>],
    rows: &[ExportRow],
) -> Vec<u8> {
    let mut h = Vec::new();
    u32(&mut h, PACKAGE_FILE_TAG);
    u16(&mut h, 126); // version -> UE2 (UT2004)
    u16(&mut h, 0); // licensee
    u32(&mut h, 0); // package flags
    i32(&mut h, names.len() as i32); // name count
    let name_offset_pos = h.len();
    u32(&mut h, 0); // name offset (patched)
    i32(&mut h, bodies.len() as i32); // export count
    let export_offset_pos = h.len();
    u32(&mut h, 0); // export offset (patched)
    i32(&mut h, import_count); // import count
    let import_offset_pos = h.len();
    u32(&mut h, 0); // import offset (patched)
    u32(&mut h, 0); // guid
    u32(&mut h, 0);
    u32(&mut h, 0);
    u32(&mut h, 0);
    i32(&mut h, 0); // generation count

    let mut name_table = Vec::new();
    for name in names {
        fstring(&mut name_table, name);
        u32(&mut name_table, 0);
    }

    let import_offset = h.len() as u32;
    let name_offset = (import_offset as usize + imports.len()) as u32;
    let mut body_offset = (name_offset as usize + name_table.len()) as i32;

    let mut export_table = Vec::new();
    for (row, body) in rows.iter().zip(bodies) {
        ci(&mut export_table, row.class);
        ci(&mut export_table, row.super_idx);
        i32(&mut export_table, row.outer);
        ci(&mut export_table, row.object_name);
        u32(&mut export_table, row.flags);
        ci(&mut export_table, body.len() as i32);
        ci(&mut export_table, body_offset);
        body_offset += body.len() as i32;
    }
    let export_offset = body_offset as u32;

    let mut out = h;
    out[name_offset_pos..name_offset_pos + 4].copy_from_slice(&name_offset.to_le_bytes());
    out[export_offset_pos..export_offset_pos + 4].copy_from_slice(&export_offset.to_le_bytes());
    out[import_offset_pos..import_offset_pos + 4].copy_from_slice(&import_offset.to_le_bytes());
    out.extend_from_slice(&imports);
    out.extend_from_slice(&name_table);
    for body in bodies {
        out.extend_from_slice(body);
    }
    out.extend_from_slice(&export_table);
    out
}

/// Serialized class imports: class_package "Engine", class_name "Class",
/// outer 0, object_name from the name table.
fn class_imports(object_names: &[i32]) -> Vec<u8> {
    let mut imports = Vec::new();
    for object_name in object_names {
        ci(&mut imports, 1); // class_package -> "Engine"
        ci(&mut imports, 2); // class_name -> "Class"
        i32(&mut imports, 0); // outer
        ci(&mut imports, *object_name);
    }
    imports
}

/// Texture body: `Format` property, optional `Palette` object ref, then one
/// mip (TLazyArray payload + dims + log2 sizes).
fn texture_body(
    format_name_idx: i32,
    format: u8,
    palette_ref: Option<i32>,
    mip: &[u8],
    w: i32,
    h: i32,
    bits: u8,
) -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, format_name_idx); // "Format"
    u8(&mut b, 0x01); // Byte, DataSize 1
    u8(&mut b, format);
    if let Some(reference) = palette_ref {
        fname(&mut b, 4); // "Palette"
        u8(&mut b, 0x05); // Object, DataSize 1
        ci(&mut b, reference);
    }
    fname(&mut b, 0); // "None" terminator

    ci(&mut b, 1); // 1 mip
    i32(&mut b, 0); // TLazyArray skip position (version 126 > 61)
    ci(&mut b, mip.len() as i32);
    b.extend_from_slice(mip);
    i32(&mut b, w); // USize
    i32(&mut b, h); // VSize
    u8(&mut b, bits); // UBits
    u8(&mut b, bits); // VBits
    b
}

/// UPalette body: empty property list + 256 RGBA colors.
fn palette_body() -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, 0);
    ci(&mut b, 256);
    for i in 0..256 {
        let (r, g, bl, a) = match i {
            0 => (255, 0, 0, 255),
            1 => (0, 255, 0, 255),
            2 => (0, 0, 255, 255),
            3 => (255, 255, 255, 255),
            _ => (0, 0, 0, 255),
        };
        u8(&mut b, r);
        u8(&mut b, g);
        u8(&mut b, bl);
        u8(&mut b, a);
    }
    b
}

/// A single opaque-red DXT1 block.
fn red_dxt1_block() -> [u8; 8] {
    let mut block = Vec::new();
    u16(&mut block, 0xF800); // color0 = red
    u16(&mut block, 0x07E0); // color1 = green
    block.extend_from_slice(&[0u8; 4]); // all pixels index 0
    block.try_into().unwrap()
}

fn build_package() -> Vec<u8> {
    let names = [
        "None", "Engine", "Class", "Texture", "Palette", "MyDxt", "MyP8", "MyPal", "MyGray",
        "Format",
    ];

    let dxt = texture_body(9, 3, None, &red_dxt1_block(), 4, 4, 2);
    // P8 palette ref: raw package index 3 = export 2 (MyPal).
    let p8 = texture_body(9, 0, Some(3), &[0, 1, 2, 3], 2, 2, 1);
    let pal = palette_body();
    let gray = texture_body(9, 9, None, &[0, 128, 255, 64], 4, 1, 0);

    assemble(
        &names,
        2,
        class_imports(&[3, 4]), // "Texture", "Palette"
        &[dxt, p8, pal, gray],
        &[
            ExportRow {
                class: -1,
                super_idx: 0,
                outer: 0,
                object_name: 5, // "MyDxt"
                flags: 0,
            },
            ExportRow {
                class: -1,
                super_idx: 0,
                outer: 0,
                object_name: 6, // "MyP8"
                flags: 0,
            },
            ExportRow {
                class: -2, // "Palette"
                super_idx: 0,
                outer: 0,
                object_name: 7, // "MyPal"
                flags: 0,
            },
            ExportRow {
                class: -1,
                super_idx: 0,
                outer: 0,
                object_name: 8, // "MyGray"
                flags: 0,
            },
        ],
    )
}

#[test]
fn reads_ue2_textures_into_ir() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    assert_eq!(
        pkg.header.generation,
        unrealizer_core::package::EngineGeneration::Ue2
    );

    // Only the three Texture exports are read; the UPalette is skipped.
    let textures = ue2::read_all_textures(&pkg, &data).expect("read textures");
    assert_eq!(textures.len(), 3);

    // Raw format codes are preserved per export.
    assert_eq!(
        ue2::texture_format(&pkg, &pkg.exports[0], &data).unwrap(),
        3, // TEXF_DXT1
        "MyDxt"
    );
    assert_eq!(
        ue2::texture_format(&pkg, &pkg.exports[1], &data).unwrap(),
        0, // TEXF_P8
        "MyP8"
    );
    assert_eq!(
        ue2::texture_format(&pkg, &pkg.exports[3], &data).unwrap(),
        9, // TEXF_L8
        "MyGray"
    );

    // DXT1: every pixel is opaque red.
    let dxt = &textures[0];
    assert_eq!(dxt.name, "MyDxt");
    assert_eq!((dxt.width, dxt.height), (4, 4));
    assert!(dxt
        .base()
        .unwrap()
        .pixels
        .chunks_exact(4)
        .all(|px| px == [255, 0, 0, 255]));

    // P8: indices [0,1,2,3] through the palette.
    let p8 = &textures[1];
    assert_eq!(p8.name, "MyP8");
    assert_eq!(
        p8.base().unwrap().pixels,
        vec![
            255, 0, 0, 255, // top-left
            0, 255, 0, 255, // top-right
            0, 0, 255, 255, // bottom-left
            255, 255, 255, 255, // bottom-right
        ]
    );

    // L8: each byte becomes gray RGB.
    let gray = &textures[2];
    assert_eq!(gray.name, "MyGray");
    assert_eq!(gray.width, 4);
    assert_eq!(gray.height, 1);
    assert_eq!(
        gray.base().unwrap().pixels,
        vec![0, 0, 0, 255, 128, 128, 128, 255, 255, 255, 255, 255, 64, 64, 64, 255]
    );
}

#[test]
fn exports_ue2_textures_to_png() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let textures = ue2::read_all_textures(&pkg, &data).expect("read textures");

    for texture in &textures {
        let bytes = png::encode_texture_png(texture).expect("encode PNG");
        let (width, height, pixels) = png::decode_png_rgba(&bytes).expect("decode PNG");
        assert_eq!((width, height), (texture.width, texture.height));
        assert_eq!(pixels, texture.base().unwrap().pixels);
    }
}

#[test]
fn ue1_reader_path_also_serves_ue2_packages() {
    // The shared reader is exported from both engine modules; the UE1 entry
    // point must handle a UE2 package identically.
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let textures = unrealizer_core::assets::ue1::read_all_textures(&pkg, &data)
        .expect("read textures via ue1 module");
    assert_eq!(textures.len(), 3);
}
