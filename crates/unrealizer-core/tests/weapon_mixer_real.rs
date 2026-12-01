//! Weapon mixer against real packages in `test-assets/`: the Unreal Mission
//! Pack's `UPak.u` (UE1 weapons, projectile classes and their meshes) and
//! UT2004's `Cannons.ukx` (UE2 skeletal turrets) / `EffectMeshes.usx` (a
//! static mesh standing in for a projectile).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use unrealizer_core::mixer::weapon::*;

fn asset(rel: &str) -> Option<PathBuf> {
    unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
}

fn load_all(
    recipe: &WeaponRecipe,
) -> (
    HashMap<String, LoadedWeapon>,
    HashMap<String, LoadedProjectile>,
) {
    let sources = recipe
        .sources
        .iter()
        .map(|(k, v)| (k.clone(), load_weapon(k, v).unwrap()))
        .collect();
    let projectiles = recipe
        .projectiles
        .iter()
        .map(|(k, v)| (k.clone(), load_projectile(k, v).unwrap()))
        .collect();
    (sources, projectiles)
}

fn upak_recipe(upak: &Path) -> WeaponRecipe {
    let json = serde_json::json!({
        "name": "RocketCAR",
        "base": "car",
        "parts": [
            { "source": "rl", "parts": ["barrel"] },
            { "source": "gl", "parts": ["body"] }
        ],
        "fire_modes": [
            { "mode": "primary", "projectile": "rocket", "overrides": { "damage": 120 } },
            { "mode": "alt", "projectile": "grenade" }
        ],
        "sources": {
            "car": { "package": upak, "class": "CARifle" },
            "rl": { "package": upak, "class": "RocketLauncher" },
            "gl": { "package": upak, "asset": "GL1st" }
        },
        "projectiles": {
            "rocket": { "package": upak, "class": "UPakRocket" },
            "grenade": { "package": upak, "class": "GLGrenade" }
        }
    });
    serde_json::from_value(json).unwrap()
}

#[test]
fn ue1_weapon_classes_give_meshes_and_fire_modes() {
    let Some(upak) = asset("ue1/UPak.u") else {
        return;
    };
    let r = WeaponSourceRef {
        package: upak.clone(),
        class: Some("RocketLauncher".into()),
        ..Default::default()
    };
    let w = load_weapon("rl", &r).unwrap();
    assert_eq!(w.closure.character.name, "RL1st");
    let info = w.class_info.unwrap();
    let modes: Vec<_> = info
        .fire_modes
        .iter()
        .map(|m| (m.mode.as_str(), m.projectile_class.as_deref()))
        .collect();
    assert_eq!(
        modes,
        [("primary", Some("UPakRocket")), ("alt", Some("TowRocket"))]
    );

    // The 3rd-person view of the CAR: instant-hit primary, projectile alt.
    let r = WeaponSourceRef {
        package: upak,
        class: Some("CARifle".into()),
        view: WeaponView::ThirdPerson,
        ..Default::default()
    };
    let w = load_weapon("car", &r).unwrap();
    assert_eq!(w.closure.character.name, "Car3rd");
    let info = w.class_info.unwrap();
    assert!(info.fire_modes[0].instant_hit);
    assert_eq!(
        info.fire_modes[1].projectile_class.as_deref(),
        Some("ExplosiveBullet")
    );
}

#[test]
fn ue1_weapons_split_along_their_forward_axis() {
    let Some(upak) = asset("ue1/UPak.u") else {
        return;
    };
    for class in ["CARifle", "RocketLauncher", "GrenadeLauncher"] {
        let r = WeaponSourceRef {
            package: upak.clone(),
            class: Some(class.into()),
            ..Default::default()
        };
        let w = load_weapon(class, &r).unwrap();
        let a = analyze(&w.closure, &r);
        // Unreal meshes face +X; the barrel is the front, the stock the rear.
        assert_eq!(a.frame.forward, Axis::PosX, "{class}");
        assert_eq!(a.frame.up, Axis::PosZ, "{class}");
        let barrel = a.boxes[&WeaponPart::Barrel];
        let stock = a.boxes[&WeaponPart::Stock];
        assert!(barrel.center()[0] > stock.center()[0], "{class}");
        assert!(a.vertex_animated, "{class}");
        assert_eq!(
            a.muzzle[0], a.frame.extent.max[0],
            "{class}: muzzle at the front"
        );
    }
}

#[test]
fn ue1_three_weapon_mix_with_two_projectiles() {
    let Some(upak) = asset("ue1/UPak.u") else {
        return;
    };
    let recipe = upak_recipe(&upak);
    let (sources, projectiles) = load_all(&recipe);
    let w = mix_weapon(&recipe, &sources, &projectiles).unwrap();

    // Triangles: the CAR minus its barrel and body, plus the RL barrel and
    // the GL body.
    let count = |id: &str, parts: &[WeaponPart]| {
        let s = &sources[id];
        let a = analyze(&s.closure, &recipe.sources[id]);
        parts
            .iter()
            .map(|p| a.part_triangles.get(p).copied().unwrap_or(0))
            .sum::<usize>()
    };
    let car_kept = count(
        "car",
        &[
            WeaponPart::Stock,
            WeaponPart::Grip,
            WeaponPart::Magazine,
            WeaponPart::Scope,
            WeaponPart::Hands,
        ],
    );
    let expected = car_kept + count("rl", &[WeaponPart::Barrel]) + count("gl", &[WeaponPart::Body]);
    let mesh = &w.closure.character.mesh;
    assert_eq!(mesh.indices.len() / 3, expected);
    assert_eq!(w.parts[&WeaponPart::Barrel], "rl");
    assert_eq!(w.parts[&WeaponPart::Stock], "car");

    // The CAR's vertex animation drives every vertex, moved parts included.
    let base = &sources["car"].closure.character.mesh;
    assert_eq!(mesh.morph_targets.len(), base.morph_targets.len());
    assert_eq!(mesh.morph_sequences, base.morph_sequences);
    for m in &mesh.morph_targets {
        assert_eq!(m.position_deltas.len(), mesh.vertices.len());
    }

    // Every slot keeps a texture: 3 weapons' skins.
    assert!(w.closure.textures.iter().all(Option::is_some));

    // The muzzle is the tip of the RL barrel (the slots textured JRL1st*).
    let muzzle = w.sockets.iter().find(|s| s.name == "Muzzle").unwrap();
    let rl_slots: Vec<i32> = (0..w.closure.textures.len())
        .filter(|&i| {
            w.closure.textures[i]
                .as_ref()
                .is_some_and(|t| t.name.starts_with("JRL1st"))
        })
        .map(|i| i as i32)
        .collect();
    let mut front = f32::MIN;
    for s in mesh
        .sections
        .iter()
        .filter(|s| rl_slots.contains(&s.material_index))
    {
        let range = s.first_index as usize..(s.first_index + s.index_count) as usize;
        for &i in &mesh.indices[range] {
            front = front.max(mesh.vertices[i as usize].position[0]);
        }
    }
    assert!(
        (muzzle.position[0] - front).abs() < 1e-3,
        "{:?} vs {front}",
        muzzle.position
    );
    assert!(mesh.sockets.iter().any(|s| s.name == "Muzzle"));

    // Fire modes: projectile numbers, then the override.
    let primary = &w.fire_modes[0];
    assert_eq!(primary.projectile_class.as_deref(), Some("UPakRocket"));
    assert_eq!(primary.properties["speed"], 850.0);
    assert_eq!(primary.properties["damage"], 120.0);
    let alt = &w.fire_modes[1];
    assert_eq!(alt.properties["speed"], 600.0);
    assert_eq!(alt.effects["ImpactSound"], "GrenadeHit");

    // The folder: weapon + both projectiles as glTF, weapon.json, recipe.
    let dir = std::env::temp_dir().join(format!("unrealizer-weapon-{}", std::process::id()));
    let files = write_weapon_folder(&dir, &recipe, &w, &projectiles).unwrap();
    for f in [
        "RocketCAR.gltf",
        "projectiles/rocket/rocketL.gltf",
        "projectiles/grenade/Grenade.gltf",
        "weapon.json",
        "RocketCAR.recipe.json",
    ] {
        assert!(files.contains(&PathBuf::from(f)), "{f} missing");
        assert!(dir.join(f).is_file());
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("weapon.json")).unwrap()).unwrap();
    assert_eq!(
        manifest["fire_modes"][0]["projectile_mesh"],
        "projectiles/rocket/rocketL.gltf"
    );
    let back: WeaponRecipe =
        serde_json::from_slice(&std::fs::read(dir.join("RocketCAR.recipe.json")).unwrap()).unwrap();
    assert_eq!(back, recipe);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ue2_turret_muzzle_comes_from_its_flash_bone() {
    let Some(cannons) = asset("ue2/Cannons.ukx") else {
        return;
    };
    let r = WeaponSourceRef {
        package: cannons,
        asset: Some("FloorCannon".into()),
        ..Default::default()
    };
    let w = load_weapon("c", &r).unwrap();
    let a = analyze(&w.closure, &r);
    assert_eq!(a.muzzle_from, "bone Bone_Flash");
    assert_eq!(a.frame.forward, Axis::PosX);
    // The flash bone sits at the tip of the barrels.
    let barrel = a.boxes[&WeaponPart::Barrel];
    let tip = a.frame.to_frame(a.muzzle)[0];
    assert!((tip - barrel.max[0]).abs() < 0.05 * a.frame.length());
}

#[test]
fn cross_engine_mix_ue1_base_with_ue2_barrel_and_static_projectile() {
    let (Some(upak), Some(cannons), Some(effects)) = (
        asset("ue1/UPak.u"),
        asset("ue2/Cannons.ukx"),
        asset("ue2/EffectMeshes.usx"),
    ) else {
        return;
    };
    let recipe: WeaponRecipe = serde_json::from_value(serde_json::json!({
        "name": "CannonCAR",
        "base": "car",
        "parts": [{ "source": "cannon", "parts": ["barrel"], "scale": 1.5 }],
        "remove": ["grip"],
        "fire_modes": [{ "mode": "primary", "projectile": "chunk", "overrides": { "speed": 2000 } }],
        "sources": {
            "car": { "package": upak, "class": "CARifle" },
            "cannon": { "package": cannons, "asset": "FloorCannon" }
        },
        "projectiles": {
            "chunk": { "package": effects, "asset": "DirtChunk_01aw" }
        }
    }))
    .unwrap();
    let (sources, projectiles) = load_all(&recipe);
    let w = mix_weapon(&recipe, &sources, &projectiles).unwrap();
    assert!(!w.parts.contains_key(&WeaponPart::Grip));
    assert_eq!(w.fire_modes[0].properties["speed"], 2000.0);
    assert!(projectiles["chunk"].mesh.is_some());
    // The UE2 barrel's skeleton is gone; it rides the CAR's vertex animation.
    assert_eq!(
        w.closure.character.skeleton.bone_count(),
        sources["car"].closure.character.skeleton.bone_count()
    );
    assert!(w
        .closure
        .report
        .decisions
        .iter()
        .any(|d| d.message.contains("Barrel from cannon")));
}

#[test]
fn ue2_base_binds_a_moved_ue1_barrel_to_its_barrel_bone() {
    let (Some(upak), Some(cannons)) = (asset("ue1/UPak.u"), asset("ue2/Cannons.ukx")) else {
        return;
    };
    let recipe: WeaponRecipe = serde_json::from_value(serde_json::json!({
        "name": "RocketTurret",
        "base": "cannon",
        "parts": [{ "source": "rl", "parts": ["barrel"] }],
        "sources": {
            "cannon": { "package": cannons, "asset": "FloorCannon" },
            "rl": { "package": upak, "class": "RocketLauncher" }
        }
    }))
    .unwrap();
    let (sources, projectiles) = load_all(&recipe);
    let w = mix_weapon(&recipe, &sources, &projectiles).unwrap();
    let ch = &w.closure.character;
    assert_eq!(
        ch.animations.len(),
        sources["cannon"].closure.character.animations.len()
    );
    // Every moved vertex is rigidly bound to the bone that carried the
    // cannon's own barrel.
    let base_count = sources["cannon"].closure.character.mesh.vertices.len();
    let moved: Vec<_> = ch.mesh.vertices.iter().skip(base_count / 2).collect();
    let bone = ch.skeleton.bone_index("bone_cannon").expect("cannon bone") as u32;
    assert!(moved
        .iter()
        .rev()
        .take(20)
        .all(|v| v.influences.len() == 1 && v.influences[0].bone == bone));
    let muzzle = w.sockets.iter().find(|s| s.name == "Muzzle").unwrap();
    assert_eq!(muzzle.bone, "bone_cannon");
}
