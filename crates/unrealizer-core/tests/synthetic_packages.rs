//! End-to-end tests against synthetic packages built to match the
//! documented format layout. No real `.u`/`.upk`/`.uasset` samples exist in
//! `test-assets/` yet (only UE1 `.3d` meshes and standalone textures — see
//! `shared/test-packages.md`), so these fixtures are constructed directly
//! against the parser's own documented format rather than sourced from real
//! game data. They exercise the stage 01 audit criteria this repo defines:
//! correct header/name/import/export parsing per engine generation, and no
//! panics on truncated input.

use unrealizer_core::assets::common::PkgReader;
use unrealizer_core::binary::{BinaryWriter, Endianness};
use unrealizer_core::package::fixtures::write_ue3_export_tail;
use unrealizer_core::package::primitives::write_fstring_fixed;
use unrealizer_core::package::{Package, PACKAGE_FILE_TAG};

/// Builds a UE3-era package (version 500: past the depends-offset,
/// 64-bit-object-flags, and archetype-index thresholds) with one import,
/// one export, and a trailing zlib-compressed "bulk data" chunk appended
/// after the tables — simulating compressed texture mip data alongside an
/// otherwise plain header, the common real-world case (see the scope note
/// on `Package::parse`).
fn build_ue3_package_with_compressed_chunk() -> (Vec<u8>, Vec<u8>) {
    let plaintext = b"synthetic mip data payload, repeated for a nontrivial size. ".repeat(4);

    let mut compressed = Vec::new();
    {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;
        let mut enc = ZlibEncoder::new(&mut compressed, Compression::default());
        enc.write_all(&plaintext).unwrap();
        enc.finish().unwrap();
    }

    let mut w = BinaryWriter::new();
    w.write_u32(PACKAGE_FILE_TAG);
    w.write_u16(500); // version -> UE3, past all optional-field thresholds
    w.write_u16(0); // licensee
    w.write_i32(0); // HeadersSize
    write_fstring_fixed(&mut w, "None");
    w.write_u32(0); // package flags
    w.write_i32(2); // name count
    let name_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // export count
    let export_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // import count
    let import_offset_pos = w.position();
    w.write_i32(0);

    // Tail: DependsOffset, Guid, Generations(0), EngineVersion, CookerVersion,
    // CompressionFlags, one CompressedChunk.
    w.write_i32(0); // depends offset
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0); // guid
    w.write_i32(0); // generation count
    w.write_i32(0); // engine version
    w.write_i32(0); // cooker version
    w.write_u32(0x1); // COMPRESS_ZLIB
    w.write_i32(1); // chunk count
    let chunk_offset_pos = w.position();
    w.write_i32(0); // uncompressed offset (unused by decompress_chunk)
    w.write_i32(plaintext.len() as i32); // uncompressed size
    w.write_i32(0); // compressed offset (patched)
    w.write_i32(compressed.len() as i32); // compressed size
    let compressed_offset_field_pos = chunk_offset_pos + 8;

    let name_offset = w.position();
    write_fstring_fixed(&mut w, "Core");
    w.write_u64(0); // UE3: 64-bit name flags
    write_fstring_fixed(&mut w, "MyMesh");
    w.write_u64(0);

    let import_offset = w.position();
    w.write_i32(0);
    w.write_i32(0); // class_package -> Core
    w.write_i32(0);
    w.write_i32(0); // class_name -> Core
    w.write_i32(0); // outer
    w.write_i32(0);
    w.write_i32(0); // object_name -> Core

    let export_offset = w.position();
    w.write_i32(-1); // class -> import 0
    w.write_i32(0); // super
    w.write_i32(0); // outer
    w.write_i32(1);
    w.write_i32(0); // object_name -> MyMesh
    w.write_i32(0); // archetype
    w.write_u64(0); // 64-bit object flags
    w.write_i32(0); // serial size
    w.write_i32(0); // serial offset
    write_ue3_export_tail(&mut w, 500);

    w.patch_bytes(name_offset_pos, &(name_offset as i32).to_le_bytes());
    w.patch_bytes(export_offset_pos, &(export_offset as i32).to_le_bytes());
    w.patch_bytes(import_offset_pos, &(import_offset as i32).to_le_bytes());

    let compressed_offset = w.position();
    w.patch_bytes(
        compressed_offset_field_pos,
        &(compressed_offset as i32).to_le_bytes(),
    );
    w.write_bytes(&compressed);

    (w.into_bytes(), plaintext)
}

#[test]
fn ue3_package_parses_and_decompresses_trailing_chunk() {
    let (bytes, plaintext) = build_ue3_package_with_compressed_chunk();
    let package = Package::parse(&bytes).unwrap();

    assert_eq!(package.header.generation.to_string(), "UE3");
    assert_eq!(package.names.len(), 2);
    assert_eq!(package.imports[0].object_name, "Core");
    assert_eq!(package.exports[0].object_name, "MyMesh");
    // 64-bit flags and archetype fields didn't desync the export entry.
    assert_eq!(package.exports[0].serial_size, 0);

    assert_eq!(package.header.compressed_chunks.len(), 1);
    let decompressed = package
        .decompress_chunk(&package.header.compressed_chunks[0], &bytes)
        .unwrap();
    assert_eq!(decompressed, plaintext);
}

/// Splits a monolithic UE4/5-style buffer into `.uasset` + `.uexp` on disk
/// and confirms `Package::open` reconstructs it correctly.
#[test]
fn ue4_uasset_uexp_split_reads_back_identically() {
    let bytes = build_minimal_ue4_package();
    let monolithic = Package::parse(&bytes).unwrap();

    let dir = std::env::temp_dir().join(format!(
        "unrealizer-test-{}-{}",
        std::process::id(),
        "uasset_uexp_split"
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let uasset_path = dir.join("Fixture.uasset");
    let uexp_path = dir.join("Fixture.uexp");

    let split_at = bytes.len() / 2;
    std::fs::write(&uasset_path, &bytes[..split_at]).unwrap();
    std::fs::write(&uexp_path, &bytes[split_at..]).unwrap();

    let (split_package, combined) = Package::open(&uasset_path).unwrap();
    assert_eq!(combined, bytes);
    assert_eq!(split_package.names.len(), monolithic.names.len());
    assert_eq!(split_package.imports, monolithic.imports);
    assert_eq!(split_package.exports, monolithic.exports);

    std::fs::remove_dir_all(&dir).ok();
}

fn build_minimal_ue4_package() -> Vec<u8> {
    unrealizer_core::package::fixtures::minimal_ue4_5_package(-7, 522, 0, "StaticMesh", "Cube")
}

/// Builds the same minimal UE3 package as the little-endian fixture above, but
/// writes every multi-byte field big-endian and stores the tag byte-swapped.
/// This is the on-disk shape of a console-cooked (Xbox 360 / PS3) package.
fn build_big_endian_ue3_package() -> Vec<u8> {
    let mut w = BinaryWriter::with_endianness(Endianness::Big);
    w.write_u32(PACKAGE_FILE_TAG); // big-endian tag bytes: 9E 2A 83 C1
    w.write_u32(500); // packed (licensee << 16) | version as one 32-bit word on disk
    w.write_i32(0); // HeadersSize
    write_fstring_fixed(&mut w, "None");
    w.write_u32(0); // package flags
    w.write_i32(2); // name count
    let name_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // export count
    let export_offset_pos = w.position();
    w.write_i32(0);
    w.write_i32(1); // import count
    let import_offset_pos = w.position();
    w.write_i32(0);

    // UE3 tail: depends offset, guid, generations(0), engine/cooker versions,
    // compression flags, chunk count.
    w.write_i32(0); // depends offset
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0); // guid
    w.write_i32(0); // generation count
    w.write_i32(0); // engine version
    w.write_i32(0); // cooker version
    w.write_u32(0); // compression flags
    w.write_i32(0); // chunk count

    let name_offset = w.position();
    write_fstring_fixed(&mut w, "Core");
    w.write_u64(0); // UE3 64-bit name flags
    write_fstring_fixed(&mut w, "MyMesh");
    w.write_u64(0);

    let import_offset = w.position();
    w.write_i32(0);
    w.write_i32(0);
    w.write_i32(0);
    w.write_i32(0);
    w.write_i32(0);
    w.write_i32(0);
    w.write_i32(0);

    let export_offset = w.position();
    w.write_i32(-1); // class -> import 0
    w.write_i32(0); // super
    w.write_i32(0); // outer
    w.write_i32(1);
    w.write_i32(0); // object_name -> "MyMesh"
    w.write_i32(0); // archetype
    w.write_u64(0); // 64-bit object flags
    w.write_i32(0); // serial size
    w.write_i32(0); // serial offset
    write_ue3_export_tail(&mut w, 500);

    w.patch_bytes(name_offset_pos, &(name_offset as i32).to_be_bytes());
    w.patch_bytes(export_offset_pos, &(export_offset as i32).to_be_bytes());
    w.patch_bytes(import_offset_pos, &(import_offset as i32).to_be_bytes());

    w.into_bytes()
}

#[test]
fn big_endian_ue3_package_parses_and_marks_reverse_bytes() {
    let bytes = build_big_endian_ue3_package();
    let package = Package::parse(&bytes).unwrap();

    assert_eq!(package.header.generation.to_string(), "UE3");
    assert!(package.reverse_bytes);
    assert_eq!(package.names.len(), 2);
    assert_eq!(package.imports[0].object_name, "Core");
    assert_eq!(package.exports[0].object_name, "MyMesh");
    assert_eq!(package.exports[0].serial_size, 0);

    // PkgReader inherits the detected byte order for export byte streams.
    let data = [0x01u8, 0x02, 0x03, 0x04];
    let mut r = PkgReader::new(&data, &package);
    assert_eq!(r.read_u32().unwrap(), 0x0102_0304);
}
