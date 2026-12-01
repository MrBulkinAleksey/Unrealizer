//! End-to-end tests for the UE1 `UTexture` reader: synthetic packages with a
//! P8 texture (and its referenced `UPalette` export) and a DXT1 texture,
//! exercising read -> IR -> PNG export for both formats.

use unrealizer_core::assets::ue1;
use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::codecs::texture::TEXF_DXT1;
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

/// One serialized `FObjectExport` row (class/super/outer are package-index
/// references; the size and data offset are patched in by `assemble`).
struct ExportRow {
    class: i32,
    super_idx: i32,
    outer: i32,
    object_name: i32,
    flags: u32,
}

/// Assemble a minimal UE1 package (version 68) around `bodies` (the raw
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
    u16(&mut h, 68); // version -> UE1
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

/// Serialized import rows for both fixtures: one "Texture"/"Palette" class
/// import each (class_package "Engine", class_name "Class").
fn class_imports(object_names: &[i32]) -> Vec<u8> {
    let mut imports = Vec::new();
    for object_name in object_names {
        ci(&mut imports, 1); // class_package -> "Engine"
        ci(&mut imports, 2); // class_name -> "Class"
        i32(&mut imports, 0); // outer
        ci(&mut imports, *object_name); // "Texture" / "Palette"
    }
    imports
}

/// UTexture export: `Format` = P8, `Palette` = object ref to export 1, then
/// one 2x2 mip whose indices sample palette entries 0-3.
fn texture_data() -> Vec<u8> {
    let mut b = Vec::new();
    // Script property list.
    fname(&mut b, 7); // "Format"
    u8(&mut b, 0x01); // Byte, DataSize 1
    u8(&mut b, 0); // TEXF_P8
    fname(&mut b, 8); // "Palette"
    u8(&mut b, 0x05); // Object, DataSize 1
    ci(&mut b, 2); // object ref -> export 1 (raw index 2)
    fname(&mut b, 0); // "None" terminator

    // Native TArray<FMipmap>: 1 mip.
    ci(&mut b, 1);
    // FMipmap: TLazyArray<byte> data, then dims and log2 sizes.
    i32(&mut b, 0); // skip position (version 68 > 61)
    ci(&mut b, 4); // data length
    b.extend_from_slice(&[0, 1, 2, 3]);
    i32(&mut b, 2); // USize
    i32(&mut b, 2); // VSize
    u8(&mut b, 1); // UBits
    u8(&mut b, 1); // VBits
    b
}

/// UPalette export: empty property list + 256 RGBA colors.
fn palette_data() -> Vec<u8> {
    let mut b = Vec::new();
    fname(&mut b, 0); // empty property list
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

/// A single opaque-red DXT1 block (color0 = red, all pixels index 0).
fn red_dxt1_block() -> [u8; 8] {
    let mut block = Vec::new();
    u16(&mut block, 0xF800); // color0 = red (5-6-5)
    u16(&mut block, 0x07E0); // color1 = green
    block.extend_from_slice(&[0u8; 4]); // all pixels use index 0
    block.try_into().unwrap()
}

/// A single opaque-red DXT5 block (a0=255 > a1=0, all alpha indices 0;
/// opaque red color block, all color indices 0).
fn red_dxt5_block() -> [u8; 16] {
    let mut block = vec![0u8; 16];
    block[0] = 255; // a0
    block[1] = 0; // a1
    block[8..10].copy_from_slice(&0xF800u16.to_le_bytes()); // color0 = red
    block[10..12].copy_from_slice(&0x07E0u16.to_le_bytes()); // color1 = green
    block.try_into().unwrap()
}

/// Build a package with a single non-paletted texture export whose `Format`
/// is `format` (a raw UE1 code) and whose single mip is `mip` bytes at
/// `w`x`h`. `bits` is the mip's log2 size (UBits/VBits).
fn single_texture_package(
    format: u8,
    object_name: &str,
    mip: &[u8],
    w: i32,
    h: i32,
    bits: u8,
) -> Vec<u8> {
    let names = ["None", "Engine", "Class", "Texture", object_name, "Format"];
    let mut body = Vec::new();
    fname(&mut body, 5); // "Format"
    u8(&mut body, 0x01); // Byte, DataSize 1
    u8(&mut body, format);
    fname(&mut body, 0); // "None" terminator

    ci(&mut body, 1); // 1 mip
    i32(&mut body, 0); // skip position (version 68 > 61)
    ci(&mut body, mip.len() as i32);
    body.extend_from_slice(mip);
    i32(&mut body, w); // USize
    i32(&mut body, h); // VSize
    u8(&mut body, bits); // UBits
    u8(&mut body, bits); // VBits

    assemble(
        &names,
        1,
        class_imports(&[3]), // "Texture"
        &[body],
        &[ExportRow {
            class: -1, // import 0 ("Texture")
            super_idx: 0,
            outer: 0,
            object_name: 4, // object_name
            flags: 0,
        }],
    )
}

fn build_package() -> Vec<u8> {
    let names = [
        "None", "Engine", "Class", "Texture", "Palette", "MyTex", "MyPal", "Format", "Palette",
    ];
    let tex = texture_data();
    let pal = palette_data();

    assemble(
        &names,
        2,
        class_imports(&[3, 4]), // "Texture", "Palette"
        &[tex, pal],
        &[
            ExportRow {
                class: -1, // import 0 ("Texture")
                super_idx: 0,
                outer: 0,
                object_name: 5, // "MyTex"
                flags: 0,
            },
            ExportRow {
                class: -2, // import 1 ("Palette")
                super_idx: 0,
                outer: 0,
                object_name: 6, // "MyPal"
                flags: 0,
            },
        ],
    )
}

fn build_dxt_package() -> Vec<u8> {
    single_texture_package(TEXF_DXT1, "MyDxt", &red_dxt1_block(), 4, 4, 2)
}

/// UE1 format 4 is RGB8 (not DXT3 as in the UE2 numbering): a 2x2 raw RGB
/// payload. Guards the generation-aware format resolution.
fn build_ue1_rgb8_package() -> Vec<u8> {
    single_texture_package(
        4, // UE1 TEXF_RGB8
        "MyRgb",
        &[
            255, 0, 0, // red
            0, 255, 0, // green
            0, 0, 255, // blue
            255, 255, 255, // white
        ],
        2,
        2,
        1,
    )
}

/// UE1 format 7 is DXT5 (UE2 would read this code as DXT3).
fn build_ue1_dxt5_package() -> Vec<u8> {
    single_texture_package(7, "MyDxt5", &red_dxt5_block(), 4, 4, 2)
}

#[test]
fn reads_ue1_p8_texture_into_ir() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let texture = ue1::read_texture(&pkg, &data).expect("read texture");

    assert_eq!(texture.name, "MyTex");
    assert_eq!(texture.width, 2);
    assert_eq!(texture.height, 2);
    assert_eq!(texture.mips.len(), 1);

    let mip = texture.base().unwrap();
    assert_eq!(mip.width, 2);
    assert_eq!(mip.height, 2);
    // Indices [0,1,2,3] -> red, green, blue, white.
    assert_eq!(
        mip.pixels,
        vec![
            255, 0, 0, 255, // top-left
            0, 255, 0, 255, // top-right
            0, 0, 255, 255, // bottom-left
            255, 255, 255, 255, // bottom-right
        ]
    );
}

#[test]
fn exports_ue1_p8_texture_to_png() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    let texture = ue1::read_texture(&pkg, &data).expect("read texture");

    let bytes = png::encode_texture_png(&texture).expect("encode PNG");
    assert_eq!(
        &bytes[..8],
        &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
    );

    let (width, height, pixels) = png::decode_png_rgba(&bytes).expect("decode PNG");
    assert_eq!((width, height), (2, 2));
    assert_eq!(pixels, texture.base().unwrap().pixels);
}

#[test]
fn reads_ue1_dxt1_texture_into_ir() {
    let data = build_dxt_package();
    let pkg = Package::parse(&data).expect("parse package");

    // The export reports DXT1 and needs no palette.
    assert_eq!(
        ue1::texture_format(&pkg, &pkg.exports[0], &data).expect("format"),
        TEXF_DXT1
    );

    let textures = ue1::read_all_textures(&pkg, &data).expect("read textures");
    assert_eq!(textures.len(), 1);
    let texture = &textures[0];
    assert_eq!(texture.name, "MyDxt");
    assert_eq!(texture.mips.len(), 1);

    let mip = texture.base().unwrap();
    assert_eq!(mip.width, 4);
    assert_eq!(mip.height, 4);
    // One opaque-red DXT1 block: every pixel is color0 expanded.
    assert!(mip.pixels.chunks_exact(4).all(|px| px == [255, 0, 0, 255]));
}

#[test]
fn exports_ue1_dxt1_texture_to_png() {
    let data = build_dxt_package();
    let pkg = Package::parse(&data).expect("parse package");
    let texture = ue1::read_texture(&pkg, &data).expect("read texture");

    let bytes = png::encode_texture_png(&texture).expect("encode PNG");
    let (width, height, pixels) = png::decode_png_rgba(&bytes).expect("decode PNG");
    assert_eq!((width, height), (4, 4));
    assert_eq!(pixels, texture.base().unwrap().pixels);
}

#[test]
fn reads_ue1_rgb8_texture_using_ue1_format_codes() {
    // UE1 format code 4 = RGB8. Decoding it as DXT3 (the UE2 meaning of
    // code 4) would produce garbage or a size error, so this locks the
    // generation-aware format resolution.
    let data = build_ue1_rgb8_package();
    let pkg = Package::parse(&data).expect("parse package");
    assert_eq!(
        ue1::texture_format(&pkg, &pkg.exports[0], &data).expect("format"),
        4
    );

    let texture = ue1::read_texture(&pkg, &data).expect("read texture");
    assert_eq!(texture.name, "MyRgb");
    let mip = texture.base().unwrap();
    assert_eq!(mip.width, 2);
    assert_eq!(mip.height, 2);
    assert_eq!(
        mip.pixels,
        vec![
            255, 0, 0, 255, // red
            0, 255, 0, 255, // green
            0, 0, 255, 255, // blue
            255, 255, 255, 255, // white
        ]
    );
}

#[test]
fn reads_ue1_dxt5_texture_using_ue1_format_codes() {
    // UE1 format code 7 = DXT5 (UE2 would read code 7 as DXT3).
    let data = build_ue1_dxt5_package();
    let pkg = Package::parse(&data).expect("parse package");
    assert_eq!(
        ue1::texture_format(&pkg, &pkg.exports[0], &data).expect("format"),
        7
    );

    let texture = ue1::read_texture(&pkg, &data).expect("read texture");
    let mip = texture.base().unwrap();
    assert_eq!((mip.width, mip.height), (4, 4));
    assert!(mip.pixels.chunks_exact(4).all(|px| px == [255, 0, 0, 255]));
}

#[test]
fn read_all_textures_finds_only_texture_exports() {
    let data = build_package();
    let pkg = Package::parse(&data).expect("parse package");
    // Only "MyTex" is a Texture export; the UPalette is skipped.
    let textures = ue1::read_all_textures(&pkg, &data).expect("read textures");
    assert_eq!(textures.len(), 1);
    assert_eq!(textures[0].name, "MyTex");
}
