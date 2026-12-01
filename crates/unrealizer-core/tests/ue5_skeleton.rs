//! Phase D3: UE5 `USkeleton` payload read/write.
//!
//! The real UE 5.7 editor save `female_common_Skeleton.uasset` must decode
//! and re-encode byte for byte; a UT2004 skeleton (MercFemaleA) must survive
//! IR -> UE5 Skeleton -> IR.

use unrealizer_core::assets::ue5::skeleton::{
    decode_skeleton, read_skeleton, SkeletonLayout, Ue5Skeleton,
};
use unrealizer_core::package::primitives::FGuid;
use unrealizer_core::package::Package;

fn asset(rel: &str) -> Option<Vec<u8>> {
    let path = unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display())))
}

#[test]
fn decodes_real_ue57_skeleton() {
    let Some(data) = asset("ue5/female_common_Skeleton.uasset") else {
        return;
    };
    let pkg = Package::parse(&data).unwrap();
    let skel = read_skeleton(&data, &pkg, None).unwrap();

    assert_eq!(skel.bones.len(), 54);
    let root = &skel.bones[0];
    assert_eq!(root.name.name, "Lilith_Body");
    assert_eq!(root.parent, -1);
    assert_eq!(root.export_name.as_deref(), Some("Lilith_Body"));
    assert_eq!(&root.pose[7..], &[2.0, 2.0, 2.0]);
    assert_eq!(skel.bones[1].name.name, "nf_b_top");
    assert_eq!(skel.bones[1].parent, 0);
    assert_eq!(skel.bones[2].name.name, "nf_b_hips");
    assert_eq!(skel.bones[2].parent, 1);
    for (i, bone) in skel.bones.iter().enumerate() {
        assert!(bone.parent < i as i32, "bone {i} parent {}", bone.parent);
        assert_eq!(
            bone.retargeting_mode,
            "EBoneTranslationRetargetingMode::Animation"
        );
        let q = &bone.pose[..4];
        let len = q.iter().map(|v| v * v).sum::<f64>().sqrt();
        assert!((len - 1.0).abs() < 1e-3, "bone {i} quat length {len}");
    }
    assert_eq!(skel.preview_mesh, Some(0));
    assert_eq!(skel.trailer, vec![0u8; 10]);
}

#[test]
fn real_ue57_skeleton_reencodes_byte_for_byte() {
    let Some(data) = asset("ue5/female_common_Skeleton.uasset") else {
        return;
    };
    let pkg = Package::parse(&data).unwrap();
    let export = &pkg.exports[0];
    let start = export.serial_offset as usize;
    let original = &data[start..start + export.serial_size as usize];
    let names: Vec<String> = pkg.names.iter().map(|n| n.name.clone()).collect();
    let layout = SkeletonLayout::from_header(&pkg.header);

    let skel = decode_skeleton(original, &names, layout).unwrap();
    let encoded = skel.encode(&names, layout).unwrap();
    assert_eq!(encoded.len(), original.len());
    assert!(
        encoded == original,
        "re-encoded Skeleton differs from the UE 5.7 save"
    );
}

#[test]
fn ut2004_skeleton_round_trips_through_ue5_skeleton() {
    let Some(data) = asset("HumanFemaleA.ukx") else {
        return;
    };
    let pkg = Package::parse(&data).unwrap();
    let character =
        unrealizer_core::assets::ue2::read_character_named(&pkg, &data, Some("MercFemaleA"))
            .unwrap();
    let ir = &character.skeleton;
    assert_eq!(ir.bones.len(), 39);

    let skel = Ue5Skeleton::from_ir(
        ir,
        FGuid {
            a: 1,
            b: 2,
            c: 3,
            d: 4,
        },
    );
    let names = skel.required_names();
    for layout in [
        // UE 5.7 editor save, and the same without editor-only data.
        SkeletonLayout {
            file_version_ue5: 1018,
            editor: true,
        },
        SkeletonLayout {
            file_version_ue5: 1018,
            editor: false,
        },
    ] {
        let bytes = skel.encode(&names, layout).unwrap();
        let back = decode_skeleton(&bytes, &names, layout).unwrap();
        assert_eq!(back.bones.len(), 39);
        assert_eq!(back.guid, skel.guid);
        assert_eq!(back.to_ir().bones, ir.bones);
    }
}

#[test]
fn rejects_truncated_and_pre_54_payloads() {
    let Some(data) = asset("ue5/female_common_Skeleton.uasset") else {
        return;
    };
    let pkg = Package::parse(&data).unwrap();
    let export = &pkg.exports[0];
    let start = export.serial_offset as usize;
    let original = &data[start..start + export.serial_size as usize];
    let names: Vec<String> = pkg.names.iter().map(|n| n.name.clone()).collect();
    let layout = SkeletonLayout::from_header(&pkg.header);

    // Every cut except "only the trailer is shorter" must fail cleanly.
    let trailer_start = original.len() - 10;
    for cut in (0..trailer_start).step_by(7) {
        assert!(
            decode_skeleton(&original[..cut], &names, layout).is_err(),
            "cut at {cut} parsed"
        );
    }
    let old = SkeletonLayout {
        file_version_ue5: 1009,
        editor: true,
    };
    assert!(decode_skeleton(original, &names, old).is_err());
}
