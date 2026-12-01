//! Phase A/B: named UT2004 character closure from HumanFemaleA.ukx.

use unrealizer_core::convert::character::load_ue2_closure;
use unrealizer_core::ir::closure::CharacterSource;
use unrealizer_core::ir::material::{blend_mode_from_poly_flags, BlendMode};
use unrealizer_core::package::Package;

fn human_female() -> Option<Vec<u8>> {
    let path =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

#[test]
fn loads_named_merc_female_a_closure() {
    let Some(bytes) = human_female() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse HumanFemaleA.ukx");
    let closure = load_ue2_closure(
        CharacterSource::Ue2Package {
            path: "HumanFemaleA.ukx".into(),
            package_name: "HumanFemaleA".into(),
            object_name: Some("MercFemaleA".into()),
        },
        &pkg,
        &bytes,
        Some("MercFemaleA"),
        &[],
    )
    .expect("load closure");

    assert_eq!(closure.character.name, "MercFemaleA");
    assert!(
        closure.character.skeleton.bone_count() >= 20,
        "bones {}",
        closure.character.skeleton.bone_count()
    );
    assert!(
        closure.character.animations.len() >= 80,
        "anims {}",
        closure.character.animations.len()
    );
    assert!(
        !closure.character.mesh.materials.is_empty(),
        "expected material slots"
    );
    assert_eq!(
        closure.textures.len(),
        closure.character.mesh.materials.len()
    );
    assert_eq!(
        closure.materials.len(),
        closure.character.mesh.materials.len()
    );
    assert!(
        closure
            .manifest
            .entries
            .iter()
            .any(|e| e.source_name == "MercFemaleA"),
        "manifest missing mesh"
    );
    assert!(
        closure
            .manifest
            .entries
            .iter()
            .any(|e| e.source_class.eq_ignore_ascii_case("MeshAnimation")),
        "manifest missing animation"
    );
    let slot_tex: Vec<&str> = closure
        .materials
        .iter()
        .flatten()
        .filter_map(|m| m.base_color_map.as_deref())
        .collect();
    assert!(
        slot_tex.iter().any(|n| *n == "MercFemaleABodyA"),
        "slot texture names: {slot_tex:?}"
    );
    assert!(
        slot_tex.iter().any(|n| *n == "MercFemaleAHeadA"),
        "slot texture names: {slot_tex:?}"
    );
    assert!(
        closure.textures.iter().all(|t| t.is_none()),
        "skins live in PlayerSkins.utx, not the .ukx"
    );
}

#[test]
fn resolves_skin_textures_when_player_skins_is_present() {
    // Read HOME at run time: it is not set when compiling on Windows CI.
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let skins_path = std::path::Path::new(&home)
        .join("Projects/Unreal/Unreal Tournament 2004/Textures/PlayerSkins.utx");
    if !skins_path.is_file() {
        return;
    }
    let Some(mesh_bytes) = human_female() else {
        return;
    };
    let mesh_pkg = Package::parse(&mesh_bytes).unwrap();
    let skin_bytes = std::fs::read(&skins_path).unwrap();
    let skin_pkg = Package::parse(&skin_bytes).expect("parse PlayerSkins.utx");
    let closure = load_ue2_closure(
        CharacterSource::Ue2Package {
            path: "HumanFemaleA.ukx".into(),
            package_name: "HumanFemaleA".into(),
            object_name: Some("MercFemaleA".into()),
        },
        &mesh_pkg,
        &mesh_bytes,
        Some("MercFemaleA"),
        &[(&skin_pkg, skin_bytes.as_slice())],
    )
    .unwrap();
    assert_eq!(
        closure.textures.len(),
        closure.character.mesh.materials.len()
    );
    let resolved: Vec<&str> = closure
        .textures
        .iter()
        .flatten()
        .map(|t| t.name.as_str())
        .collect();
    assert!(
        resolved.iter().any(|n| *n == "MercFemaleABodyA"),
        "resolved skins: {resolved:?}"
    );
    assert!(
        resolved.iter().any(|n| *n == "MercFemaleAHeadA"),
        "resolved skins: {resolved:?}"
    );
}

#[test]
fn merc_female_a_materials_are_pbr_and_list_defaults() {
    let Some(bytes) = human_female() else {
        return;
    };
    let pkg = Package::parse(&bytes).expect("parse HumanFemaleA.ukx");
    let closure = load_ue2_closure(
        CharacterSource::Ue2Package {
            path: "HumanFemaleA.ukx".into(),
            package_name: "HumanFemaleA".into(),
            object_name: Some("MercFemaleA".into()),
        },
        &pkg,
        &bytes,
        Some("MercFemaleA"),
        &[],
    )
    .expect("load closure");

    assert_eq!(closure.materials.len(), 2);
    for (i, slot) in closure.character.mesh.materials.iter().enumerate() {
        let mat = closure.materials[i]
            .as_ref()
            .unwrap_or_else(|| panic!("slot {i} missing PBR material"));
        assert_eq!(mat.roughness, 0.8, "slot {i} roughness");
        assert_eq!(mat.metallic, 0.0, "slot {i} metallic");
        assert_eq!(
            mat.blend_mode,
            blend_mode_from_poly_flags(slot.poly_flags),
            "slot {i} blend from poly_flags {:#x}",
            slot.poly_flags
        );
        assert_eq!(
            mat.blend_mode,
            BlendMode::Opaque,
            "MercFemaleA slot {i} poly_flags {:#x}",
            slot.poly_flags
        );
        assert!(
            mat.fidelity_note
                .as_deref()
                .is_some_and(|n| n.contains("roughness") && n.contains("metallic")),
            "slot {i} fidelity_note: {:?}",
            mat.fidelity_note
        );
    }

    let maps: Vec<&str> = closure
        .materials
        .iter()
        .flatten()
        .filter_map(|m| m.base_color_map.as_deref())
        .collect();
    assert!(
        maps.iter().any(|n| *n == "MercFemaleABodyA"),
        "base color maps: {maps:?}"
    );
    assert!(
        maps.iter().any(|n| *n == "MercFemaleAHeadA"),
        "base color maps: {maps:?}"
    );

    assert!(
        closure
            .report
            .defaulted
            .iter()
            .any(|d| d.contains("roughness") && d.contains("0.8")),
        "report.defaulted: {:?}",
        closure.report.defaulted
    );
    assert!(
        closure
            .report
            .defaulted
            .iter()
            .any(|d| d.contains("metallic") && d.contains("0.0")),
        "report.defaulted: {:?}",
        closure.report.defaulted
    );
}

#[test]
fn poly_flags_map_to_unreal_blend_modes() {
    assert_eq!(blend_mode_from_poly_flags(0), BlendMode::Opaque);
    assert_eq!(blend_mode_from_poly_flags(0x0000_0002), BlendMode::Masked);
    assert_eq!(
        blend_mode_from_poly_flags(0x0000_0004),
        BlendMode::Translucent
    );
    assert_eq!(blend_mode_from_poly_flags(0x0000_0040), BlendMode::Modulate);
    assert_eq!(
        blend_mode_from_poly_flags(0x0002_0000),
        BlendMode::Translucent
    );
}
