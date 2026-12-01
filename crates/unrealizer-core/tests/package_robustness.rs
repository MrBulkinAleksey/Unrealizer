//! Stage 01 audit coverage: a minimal synthetic package for each engine
//! generation parses to the right `EngineGeneration`, and no package parser
//! panics on truncated or corrupted input.
//!
//! Real `.u`/`.upk`/`.uasset` samples are not checked into `test-assets/`
//! for UE2-5 yet (see `shared/test-packages.md`), so these fixtures are built
//! in memory against the documented format layout — the same approach as
//! `synthetic_packages.rs`.

use unrealizer_core::binary::BinaryWriter;
use unrealizer_core::package::compact_index::write_compact_index;
use unrealizer_core::package::primitives::write_fstring_compact;
use unrealizer_core::package::{EngineGeneration, Package, PACKAGE_FILE_TAG};

/// Builds a minimal UE1/UE2/UE3 package. `is_ue3` selects the UE3 tail
/// (depends offset, engine/cooker versions, compression flags, chunk count)
/// plus the 64-bit object flags and archetype field on the export entry.
///
/// Table order is header -> imports -> names -> exports; the compact-index
/// readers seek to each table by absolute offset, so the order is arbitrary.
fn build_compact_package(
    version: u16,
    is_ue3: bool,
    class_name: &str,
    object_name: &str,
) -> Vec<u8> {
    let names = ["None", "Core", "Class", class_name, object_name];

    let mut w = BinaryWriter::new();
    w.write_u32(PACKAGE_FILE_TAG);
    w.write_u16(version);
    w.write_u16(0); // licensee
    if is_ue3 {
        write_fstring_compact(&mut w, "None"); // (pre-validation UE3 layout)
    }
    w.write_u32(0); // package flags
    w.write_i32(names.len() as i32); // name count
    let name_offset_pos = w.position();
    w.write_i32(0); // name offset (patched)
    w.write_i32(1); // export count
    let export_offset_pos = w.position();
    w.write_i32(0); // export offset (patched)
    w.write_i32(1); // import count
    let import_offset_pos = w.position();
    w.write_i32(0); // import offset (patched)

    // Tail: UE1/UE2 (>= 68) GUID + generation count; UE3 keeps the
    // pre-validation depends-offset + guid + generations + engine fields.
    if is_ue3 {
        w.write_i32(0); // depends offset
    }
    w.write_u32(0); // guid
    w.write_u32(0);
    w.write_u32(0);
    w.write_u32(0);
    w.write_i32(0); // generation count
    if is_ue3 {
        w.write_i32(0); // engine version
        w.write_i32(0); // cooker version
        w.write_u32(0); // compression flags
        w.write_i32(0); // chunk count
    }

    let import_offset = w.position();
    write_compact_index(&mut w, 1); // class_package -> "Core"
    write_compact_index(&mut w, 2); // class_name -> "Class"
    if is_ue3 {
        write_compact_index(&mut w, 0); // outer -> null (pre-validation UE3)
    } else {
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
    }
    write_compact_index(&mut w, 3); // object_name -> class_name

    let name_offset = w.position();
    for name in names {
        write_fstring_compact(&mut w, name);
        if is_ue3 {
            w.write_u64(0); // UE3 >= 322: 64-bit object flags
        } else {
            w.write_u32(0); // UE1/UE2: 32-bit object flags
        }
    }

    let export_offset = w.position();
    write_compact_index(&mut w, -1); // class -> import 0
    write_compact_index(&mut w, 0); // super -> null
    if is_ue3 {
        write_compact_index(&mut w, 0); // outer -> null (pre-validation UE3)
    } else {
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
    }
    write_compact_index(&mut w, 4); // object_name -> object_name
    if is_ue3 {
        write_compact_index(&mut w, 0); // archetype (UE3 >= 241)
        w.write_u64(0); // 64-bit object flags
    } else {
        w.write_u32(0); // 32-bit object flags
    }
    write_compact_index(&mut w, 0); // serial size (0 -> no serial offset)

    w.patch_bytes(name_offset_pos, &(name_offset as i32).to_le_bytes());
    w.patch_bytes(export_offset_pos, &(export_offset as i32).to_le_bytes());
    w.patch_bytes(import_offset_pos, &(import_offset as i32).to_le_bytes());

    w.into_bytes()
}

/// Builds a minimal UE4/UE5 package with the exact version-gated summary,
/// import and export layouts (shared with the CLI tests via `fixtures`).
fn build_ue4_5_package(
    legacy_file_version: i32,
    file_version_ue4: i32,
    file_version_ue5: i32,
    class_name: &str,
    object_name: &str,
) -> Vec<u8> {
    unrealizer_core::package::fixtures::minimal_ue4_5_package(
        legacy_file_version,
        file_version_ue4,
        file_version_ue5,
        class_name,
        object_name,
    )
}

fn assert_parses(label: &str, bytes: &[u8], generation: EngineGeneration, object_name: &str) {
    let pkg = Package::parse(bytes)
        .unwrap_or_else(|e| panic!("{label}: minimal package failed to parse: {e}"));
    assert_eq!(pkg.header.generation, generation, "{label}: generation");
    assert_eq!(pkg.imports.len(), 1, "{label}: import count");
    assert_eq!(pkg.exports.len(), 1, "{label}: export count");
    assert_eq!(
        pkg.exports[0].object_name, object_name,
        "{label}: export object"
    );
}

#[test]
fn parses_one_package_per_engine_generation() {
    assert_parses(
        "UE1",
        &build_compact_package(68, false, "Texture", "MyTex1"),
        EngineGeneration::Ue1,
        "MyTex1",
    );
    assert_parses(
        "UE2",
        &build_compact_package(126, false, "StaticMesh", "MyMesh2"),
        EngineGeneration::Ue2,
        "MyMesh2",
    );
    assert_parses(
        "UE3",
        &unrealizer_core::package::fixtures::minimal_ue3_package(500, "SkeletalMesh", "MyMesh3"),
        EngineGeneration::Ue3,
        "MyMesh3",
    );
    assert_parses(
        "UE4",
        &build_ue4_5_package(-7, 522, 0, "StaticMesh", "MyCube4"),
        EngineGeneration::Ue4,
        "MyCube4",
    );
    assert_parses(
        "UE5",
        &build_ue4_5_package(-8, 522, 1012, "SkeletalMesh", "MyMesh5"),
        EngineGeneration::Ue5,
        "MyMesh5",
    );
    assert_parses(
        "UE5.7",
        &build_ue4_5_package(-9, 522, 1018, "Skeleton", "MySkeleton5"),
        EngineGeneration::Ue5,
        "MySkeleton5",
    );
}

#[test]
fn truncation_at_every_offset_errors_across_all_generations() {
    let fixtures: [(&str, Vec<u8>); 6] = [
        ("UE1", build_compact_package(68, false, "Texture", "MyTex1")),
        (
            "UE2",
            build_compact_package(126, false, "StaticMesh", "MyMesh2"),
        ),
        (
            "UE3",
            unrealizer_core::package::fixtures::minimal_ue3_package(500, "SkeletalMesh", "MyMesh3"),
        ),
        (
            "UE4",
            build_ue4_5_package(-7, 522, 0, "StaticMesh", "MyCube4"),
        ),
        (
            "UE5",
            build_ue4_5_package(-8, 522, 1012, "SkeletalMesh", "MyMesh5"),
        ),
        (
            "UE5.7",
            build_ue4_5_package(-9, 522, 1018, "Skeleton", "MySkeleton5"),
        ),
    ];

    for (label, bytes) in fixtures {
        for n in 0..bytes.len() {
            assert!(
                Package::parse(&bytes[..n]).is_err(),
                "{label}: parser accepted a {n}-byte truncation of a {}-byte package",
                bytes.len()
            );
        }
    }
}

#[test]
fn arbitrary_garbage_never_panics() {
    // Deterministic pseudo-random bytes across a spread of lengths; the
    // contract is "returns Result::Err, never panics", so a panic fails the
    // test and any Result is acceptable here.
    let mut seed: u64 = 0x1234_5678_9abc_def0;
    for len in 0..512 {
        let mut buf = vec![0u8; len];
        for byte in &mut buf {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *byte = (seed >> 32) as u8;
        }
        let parsed = std::panic::catch_unwind(|| Package::parse(&buf));
        assert!(
            parsed.is_ok(),
            "Package::parse panicked on {len}-byte garbage input"
        );
    }
}
