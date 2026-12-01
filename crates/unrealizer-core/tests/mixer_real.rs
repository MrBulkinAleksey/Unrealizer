//! Part mixer against real assets: UT2004 HumanFemaleA meshes mixed with each
//! other, and a UT2004 body rebound onto a UE5 skeleton (A-pose, Z-up, ~3.4x
//! taller in Unreal units).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use unrealizer_core::ir::closure::{CharacterClosure, CharacterSource};
use unrealizer_core::ir::{IrCharacter, IrSkeleton};
use unrealizer_core::mixer::{
    load_source, mix, summarize, BodyRegion, MixRecipe, PartPick, SourceRef,
};
use unrealizer_core::package::Package;

fn asset(rel: &str) -> Option<PathBuf> {
    unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
}

fn female(asset_name: &str) -> Option<CharacterClosure> {
    let src = SourceRef {
        package: asset("HumanFemaleA.ukx")?,
        asset: Some(asset_name.into()),
        ..Default::default()
    };
    Some(load_source(asset_name, &src).unwrap_or_else(|e| panic!("load {asset_name}: {e}")))
}

fn ue5_skeleton() -> Option<IrSkeleton> {
    let bytes = std::fs::read(asset("ue5/female_common_Skeleton.uasset")?).unwrap();
    let pkg = Package::parse(&bytes).unwrap();
    Some(
        unrealizer_core::assets::ue5::skeleton::read_skeleton(&bytes, &pkg, None)
            .unwrap()
            .to_ir(),
    )
}

fn bone_pos(s: &IrSkeleton, name: &str) -> [f32; 3] {
    let m = s.global_bind_matrices()[s.bone_index(name).unwrap()];
    [m[12], m[13], m[14]]
}

/// Mean position of vertices whose strongest influence is `bone`.
fn centroid_on(c: &IrCharacter, bone: &str) -> [f32; 3] {
    let b = c.skeleton.bone_index(bone).unwrap() as u32;
    let vs: Vec<_> = c
        .mesh
        .vertices
        .iter()
        .filter(|v| v.influences.first().map(|i| i.bone) == Some(b))
        .collect();
    assert!(!vs.is_empty(), "no vertices on {bone}");
    let mut sum = [0.0f32; 3];
    for v in &vs {
        for (acc, p) in sum.iter_mut().zip(v.position) {
            *acc += p;
        }
    }
    sum.map(|x| x / vs.len() as f32)
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn every_ut2004_female_is_mixable() {
    for name in ["MercFemaleA", "MercFemaleB", "NightFemaleA", "EgyptFemaleA"] {
        let Some(c) = female(name) else {
            return;
        };
        let s = summarize(&c, &HashMap::new());
        assert!(s.missing_core.is_empty(), "{name}: {:?}", s.missing_core);
        for r in [
            BodyRegion::Head,
            BodyRegion::Torso,
            BodyRegion::LeftArm,
            BodyRegion::RightLeg,
        ] {
            assert!(
                s.regions.get(&r).copied().unwrap_or(0) > 0,
                "{name} has no {r:?}"
            );
        }
    }
}

#[test]
fn head_swap_between_ut2004_characters() {
    let (Some(merc), Some(egypt)) = (female("MercFemaleB"), female("EgyptFemaleA")) else {
        return;
    };
    let merc_summary = summarize(&merc, &HashMap::new());
    let egypt_summary = summarize(&egypt, &HashMap::new());
    let recipe = MixRecipe {
        name: "EgyptHeadMerc".into(),
        base: "merc".into(),
        parts: vec![PartPick {
            source: "egypt".into(),
            regions: vec![BodyRegion::Head],
        }],
        sources: BTreeMap::new(),
    };
    let sources = HashMap::from([
        ("merc".to_string(), merc.clone()),
        ("egypt".to_string(), egypt),
    ]);
    let m = mix(&recipe, &sources).unwrap();

    let expect = merc_summary.triangle_count - merc_summary.regions[&BodyRegion::Head]
        + egypt_summary.regions[&BodyRegion::Head];
    assert_eq!(m.character.skeleton, merc.character.skeleton);
    assert_eq!(
        m.character.animations.len(),
        merc.character.animations.len()
    );
    // The new head sits on Merc's head bone (both are 31-bone Biped rigs, so
    // the rebind is close to identity).
    // The neck seam is welded: most of the cut ring snapped together.
    let weld = m
        .report
        .decisions
        .iter()
        .find(|d| d.message.starts_with("welded"))
        .expect("weld note");
    let nums: Vec<usize> = weld
        .message
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|t| t.parse().ok())
        .collect();
    assert!(nums[0] >= 10 && nums[1] < nums[0], "{}", weld.message);
    // Triangles: Merc minus its head plus Egypt's, less the few the weld
    // collapsed (UT2004's importer would drop those anyway).
    let collapsed = nums[3];
    assert!(collapsed < expect / 50, "{}", weld.message);
    assert_eq!(m.character.mesh.indices.len() / 3, expect - collapsed);
    let head = centroid_on(&m.character, "Bip01 Head");
    let base_head = centroid_on(&merc.character, "Bip01 Head");
    assert!(dist(head, base_head) < 5.0, "{head:?} vs {base_head:?}");
}

#[test]
fn ut2004_body_rebinds_onto_ue5_skeleton() {
    let (Some(merc), Some(ue5)) = (female("MercFemaleB"), ue5_skeleton()) else {
        return;
    };
    let mut base = IrCharacter::new("female_common");
    base.skeleton = ue5.clone();
    let base = CharacterClosure::new(
        CharacterSource::Mixed {
            name: "ue5".into(),
            sources: vec![],
        },
        base,
    );
    let recipe = MixRecipe {
        name: "MercOnUe5".into(),
        base: "ue5".into(),
        parts: vec![PartPick {
            source: "merc".into(),
            regions: BodyRegion::ALL.to_vec(),
        }],
        sources: BTreeMap::new(),
    };
    let sources = HashMap::from([
        ("ue5".to_string(), base),
        ("merc".to_string(), merc.clone()),
    ]);
    let m = mix(&recipe, &sources).unwrap();
    assert_eq!(
        m.character.mesh.indices.len(),
        merc.character.mesh.indices.len()
    );

    let height = dist(bone_pos(&ue5, "nf_b_head"), bone_pos(&ue5, "nf_b_hips"));
    // Geometry bound to each UE5 bone ends up along that bone's segment. The
    // bound is loose because a head's or hand's mesh centroid sits off its
    // joint in the source too (~0.16 x pelvis-head height for MercFemaleB's
    // head); a wrong orientation, side or scale misses by about 1 x height.
    for (bone, child) in [
        ("nf_b_head", "nf_b_head_end"),
        ("nf_b_hand_L", "nf_b_finger_L_02"),
        ("nf_b_hand_R", "nf_b_finger_R_02"),
        ("nf_b_armupper_R", "nf_b_armlower_R"),
        ("nf_b_armlower_L", "nf_b_hand_L"),
        ("nf_b_legupper_R", "nf_b_leglower_R"),
        ("nf_b_leglower_L", "nf_b_foot_L"),
        ("nf_b_leglower_R", "nf_b_foot_R"),
    ] {
        let c = centroid_on(&m.character, bone);
        let d = dist_to_segment(c, bone_pos(&ue5, bone), bone_pos(&ue5, child));
        eprintln!("{bone}: {d:.1} ({:.2} x height)", d / height);
        assert!(
            d < 0.2 * height,
            "{bone}: centroid {c:?} is {d:.1} off its segment (height {height:.1})"
        );
    }
}

fn dist_to_segment(p: [f32; 3], a: [f32; 3], b: [f32; 3]) -> f32 {
    let ab = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let ap = [p[0] - a[0], p[1] - a[1], p[2] - a[2]];
    let l2 = ab[0] * ab[0] + ab[1] * ab[1] + ab[2] * ab[2];
    let t = if l2 > 0.0 {
        ((ap[0] * ab[0] + ap[1] * ab[1] + ap[2] * ab[2]) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    dist(p, [a[0] + ab[0] * t, a[1] + ab[1] * t, a[2] + ab[2] * t])
}
