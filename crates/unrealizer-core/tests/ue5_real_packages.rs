//! Stage 01: parse the real UE 5.7 editor samples in `test-assets/ue5/`
//! (LegacyFileVersion -9, ue5 1018). Expected values are from
//! `stages/01-foundation/references/ue4-ue5-package-layout.md`.

use unrealizer_core::package::{EngineGeneration, ObjectRef, Package};

fn ue5_sample(file: &str) -> Option<Package> {
    let path = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        &format!("ue5/{file}"),
    )?;
    let bytes =
        std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    Some(Package::parse(&bytes).unwrap_or_else(|e| panic!("parse {file}: {e}")))
}

fn class_name(pkg: &Package, class: &ObjectRef) -> String {
    match class {
        ObjectRef::Import(i) => pkg.imports[*i as usize].object_name.clone(),
        other => panic!("expected an imported class, got {other:?}"),
    }
}

#[test]
fn parses_real_ue57_skeleton_package() {
    let Some(pkg) = ue5_sample("female_common_Skeleton.uasset") else {
        return;
    };
    let h = &pkg.header;
    assert_eq!(h.generation, EngineGeneration::Ue5);
    assert_eq!(h.legacy_file_version, -9);
    assert_eq!(h.file_version_ue4, 522);
    assert_eq!(h.file_version_ue5, 1018);
    assert_eq!(h.total_header_size, 3022);
    assert_eq!(
        h.folder_name,
        "/Game/UC2004/Animations/female_common/female_common_Skeleton"
    );
    assert_eq!(h.name_count, 75);
    assert_eq!(h.name_offset, 478);
    assert_eq!(h.depends_offset, Some(2631));
    assert_eq!(pkg.names.len(), 75);
    assert_eq!(pkg.imports.len(), 2);
    assert_eq!(pkg.exports.len(), 1);

    let export = &pkg.exports[0];
    assert_eq!(export.object_name, "female_common_Skeleton");
    assert_eq!(class_name(&pkg, &export.class), "Skeleton");
    assert_eq!(export.serial_size, 10336);
    assert_eq!(export.serial_offset, 3022);
}

#[test]
fn parses_real_ue57_skeletal_mesh_package() {
    let Some(pkg) = ue5_sample("female_common.uasset") else {
        return;
    };
    let h = &pkg.header;
    assert_eq!(h.generation, EngineGeneration::Ue5);
    assert_eq!(h.total_header_size, 7526);
    assert_eq!(h.name_count, 190);
    assert_eq!(h.name_offset, 709);
    assert_eq!(pkg.imports.len(), 9);
    assert_eq!(pkg.exports.len(), 3);

    let classes: Vec<String> = pkg
        .exports
        .iter()
        .map(|e| class_name(&pkg, &e.class))
        .collect();
    assert_eq!(
        classes,
        [
            "InterchangeAssetImportData",
            "SkeletalMesh",
            "SkeletalMeshDescriptionBulkData"
        ]
    );
    let spans: Vec<(i64, i64)> = pkg
        .exports
        .iter()
        .map(|e| (e.serial_size, e.serial_offset))
        .collect();
    assert_eq!(spans, [(55672, 7526), (240212, 63198), (81, 303410)]);
}

#[test]
fn rejects_unversioned_package_instead_of_misparsing() {
    // Zero FileVersionUE4 (offset 12) and FileVersionUE5 (offset 16), as a
    // `-unversioned` cook writes them. The layout then depends on an engine
    // version the file does not carry, so parsing must stop with a clear error.
    let Some(path) = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue5/female_common_Skeleton.uasset",
    ) else {
        return;
    };
    let mut bytes = std::fs::read(&path).unwrap();
    bytes[12..20].fill(0);
    let err = Package::parse(&bytes).expect_err("unversioned package must not parse");
    assert!(err.to_string().contains("unversioned"), "{err}");
}
