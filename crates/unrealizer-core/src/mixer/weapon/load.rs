//! Loading weapon and projectile meshes from any supported package, by mesh
//! name or through a script class's defaults.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::classdefs::{class_defaults, ClassDefaults, ClassSearch, ObjectPath};
use crate::assets::common::export_class_name;
use crate::convert::character::{
    load_ue1_vertex_closure, load_ue2_closure, load_ue3_closure, resolve_ue2_slots_from_search,
};
use crate::convert::map::{default_search_dirs, load_static_mesh, PackageSearch};
use crate::error::{ParseError, Result};
use crate::ir::closure::CharacterSource;
use crate::ir::{CharacterClosure, IrBone, IrCharacter, IrInfluence, IrMeshMaterial};
use crate::package::{EngineGeneration, Package};

/// Which of a weapon class's meshes to load.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponView {
    /// The 1st-person view mesh (UE1 `PlayerViewMesh`, UE2 `Mesh`).
    #[default]
    FirstPerson,
    /// What other players see (UE1 `ThirdPersonMesh`, UE2 attachment).
    ThirdPerson,
    /// The pickup lying in the level.
    Pickup,
}

impl WeaponView {
    fn is_default(&self) -> bool {
        *self == WeaponView::FirstPerson
    }
}

/// Where to load one weapon from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WeaponSourceRef {
    pub package: PathBuf,
    /// Mesh export name (`RL1st`, `AssaultRifle_1st`, `SK_WP_LinkGun_1P`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Weapon script class (`RocketLauncher`, `xWeapons.RocketLauncher`).
    /// Supplies the mesh when `asset` is absent (UE1/UE2) and the original
    /// fire modes and projectile classes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "WeaponView::is_default")]
    pub view: WeaponView,
    /// Extra texture packages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skins: Vec<PathBuf>,
    /// Override the guessed muzzle direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<super::Axis>,
    /// Override the guessed up direction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up: Option<super::Axis>,
    /// Geometric split thresholds.
    #[serde(default, skip_serializing_if = "super::SplitRule::is_default")]
    pub split: super::SplitRule,
    /// Exact bone name -> part, for bones the naming rules miss.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bone_parts: BTreeMap<String, super::WeaponPart>,
}

/// One fire mode of a weapon class, as shipped.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FireModeInfo {
    /// `primary` / `alt`.
    pub mode: String,
    /// Projectile class it fires (`None` for instant-hit modes).
    pub projectile_class: Option<String>,
    pub instant_hit: bool,
    /// `fire_rate` (seconds between shots), `ammo_per_fire`, `damage`
    /// (instant hit), when the class has them.
    pub properties: BTreeMap<String, f32>,
}

/// What a weapon class says about itself.
#[derive(Debug, Clone, Default, Serialize)]
pub struct WeaponClassInfo {
    pub class: String,
    pub fire_modes: Vec<FireModeInfo>,
    /// Sounds, effects and other objects the class points at.
    pub references: BTreeMap<String, String>,
}

/// A loaded weapon source.
#[derive(Debug, Clone)]
pub struct LoadedWeapon {
    pub id: String,
    pub closure: CharacterClosure,
    pub class_info: Option<WeaponClassInfo>,
}

pub fn open_package(path: &Path) -> Result<(Package, Vec<u8>)> {
    Ok(Package::open(path)?)
}

fn read_all(paths: &[PathBuf]) -> Result<Vec<(Package, Vec<u8>)>> {
    paths.iter().map(|p| open_package(p)).collect()
}

/// Load the mesh export `name` of `pkg` (found at `path`) as a closure:
/// UE1 `LodMesh`/`Mesh`, UE2 `SkeletalMesh`/`StaticMesh`, UE3
/// `SkeletalMesh`. Textures are resolved from `skins` and the game folders
/// around `path`. Static meshes get a single `root` bone.
pub fn load_mesh(
    pkg: &Package,
    data: &[u8],
    path: &Path,
    name: &str,
    skins: &[PathBuf],
) -> Result<CharacterClosure> {
    // Mesh and animation often share a name (UT2004 `FloorCannon`).
    const MESH_CLASSES: [&str; 4] = ["LodMesh", "Mesh", "SkeletalMesh", "StaticMesh"];
    let named = |e: &&crate::package::ExportEntry| {
        e.object_name.eq_ignore_ascii_case(name) && !e.class.is_null()
    };
    let export = pkg
        .exports
        .iter()
        .filter(named)
        .find(|e| MESH_CLASSES.contains(&export_class_name(pkg, e).as_str()))
        .or_else(|| pkg.exports.iter().find(named))
        .ok_or_else(|| ParseError::MissingExport { name: name.into() })?;
    let class = export_class_name(pkg, export);
    let package_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let display = path.display().to_string();
    let dirs = default_search_dirs(path, &[]);
    let skin_pkgs = read_all(skins)?;
    let skin_refs: Vec<(&Package, &[u8])> =
        skin_pkgs.iter().map(|(p, d)| (p, d.as_slice())).collect();
    let mut closure = match (pkg.header.generation, class.as_str()) {
        (EngineGeneration::Ue1, "LodMesh" | "Mesh") => load_ue1_vertex_closure(
            CharacterSource::Ue1Package {
                path: display,
                package_name,
                object_name: Some(name.into()),
            },
            pkg,
            data,
            Some(&export.object_name),
            &skin_refs,
            &dirs,
        )?,
        (EngineGeneration::Ue2, "SkeletalMesh") => {
            let mut c = load_ue2_closure(
                CharacterSource::Ue2Package {
                    path: display,
                    package_name,
                    object_name: Some(name.into()),
                },
                pkg,
                data,
                Some(&export.object_name),
                &skin_refs,
            )?;
            resolve_ue2_slots_from_search(&mut c, pkg, data, &dirs);
            c
        }
        (EngineGeneration::Ue2, "StaticMesh") => {
            let mut search = PackageSearch::new(dirs);
            let s = load_static_mesh(pkg, data, &export.object_name, &mut search)?;
            let mut mesh = s.mesh;
            mesh.name = export.object_name.clone();
            let mut ch = IrCharacter::new(export.object_name.clone());
            ch.skeleton.add_bone(IrBone::new("root", -1));
            for v in &mut mesh.vertices {
                v.influences = vec![IrInfluence {
                    bone: 0,
                    weight: 1.0,
                }];
            }
            while mesh.materials.len() < s.materials.len() {
                let i = mesh.materials.len() as i32;
                mesh.materials.push(IrMeshMaterial {
                    skin_index: i,
                    ..Default::default()
                });
            }
            ch.mesh = mesh;
            ch.sync_mesh_skeleton();
            let mut c = CharacterClosure::new(
                CharacterSource::Ue2Package {
                    path: display,
                    package_name,
                    object_name: Some(name.into()),
                },
                ch,
            );
            c.materials = s.materials;
            c.textures = s.textures;
            c.materials.resize(c.character.mesh.materials.len(), None);
            c.textures.resize(c.character.mesh.materials.len(), None);
            c
        }
        (EngineGeneration::Ue3, "SkeletalMesh") => load_ue3_closure(
            CharacterSource::Ue3Package {
                path: display,
                package_name,
                object_name: Some(name.into()),
            },
            pkg,
            data,
            Some(&export.object_name),
        )?,
        (EngineGeneration::Ue4 | EngineGeneration::Ue5, "SkeletalMesh") => {
            crate::convert::character::load_ue45_closure(
                CharacterSource::Ue45Package {
                    path: display,
                    package_name,
                    object_name: Some(name.into()),
                },
                path,
                Some(&export.object_name),
            )?
        }
        (EngineGeneration::Ue4 | EngineGeneration::Ue5, "StaticMesh") => {
            let lp = crate::archive::LoadedPackage::open(path)?;
            let idx = lp
                .package
                .exports
                .iter()
                .position(|e| {
                    e.object_name.eq_ignore_ascii_case(&export.object_name)
                        && export_class_name(&lp.package, e) == "StaticMesh"
                })
                .ok_or_else(|| ParseError::MissingExport { name: name.into() })?;
            let mut mesh = crate::assets::ue45::static_mesh::read_static_mesh(
                &lp.package,
                &lp.package.exports[idx],
                &lp.data,
                lp.bulk.as_deref(),
            )?;
            let mut ch = IrCharacter::new(mesh.name.clone());
            ch.skeleton.add_bone(IrBone::new("root", -1));
            for v in &mut mesh.vertices {
                if v.influences.is_empty() {
                    v.influences = vec![IrInfluence {
                        bone: 0,
                        weight: 1.0,
                    }];
                }
            }
            ch.mesh = mesh;
            ch.sync_mesh_skeleton();
            CharacterClosure::new(
                CharacterSource::Ue45Package {
                    path: display,
                    package_name,
                    object_name: Some(name.into()),
                },
                ch,
            )
        }
        (generation, class) => {
            return Err(ParseError::Unsupported(format!(
                "{name} is a {generation} {class}; weapon meshes load from UE1 LodMesh/Mesh, \
                 UE2 SkeletalMesh/StaticMesh, UE3 SkeletalMesh, and UE4/UE5 SkeletalMesh/StaticMesh"
            )))
        }
    };
    closure.character.mesh.ensure_smooth_normals();
    Ok(closure)
}

/// Load `object` (seen from the package at `from`): same package when it
/// has no package or names this one, else a package found next to `from`.
pub fn load_object_mesh(
    from: (&Package, &[u8], &Path),
    object: &ObjectPath,
    skins: &[PathBuf],
    search: &ClassSearch,
) -> Result<CharacterClosure> {
    let (pkg, data, path) = from;
    let own = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    match &object.package {
        Some(p) if !p.eq_ignore_ascii_case(own) => {
            let file = search.path_of(p).ok_or_else(|| {
                ParseError::Unsupported(format!(
                    "package {p} (for {object}) not found next to {}",
                    path.display()
                ))
            })?;
            let (mp, md) = open_package(&file)?;
            load_mesh(&mp, &md, &file, &object.name, skins)
        }
        _ => load_mesh(pkg, data, path, &object.name, skins),
    }
}

/// Split `Pkg.Class` into its parts.
fn split_class(class: &str) -> (Option<&str>, &str) {
    match class.rsplit_once('.') {
        Some((p, c)) => (Some(p), c),
        None => (None, class),
    }
}

/// Defaults of `class` (optionally `Pkg.Class`) as seen from the package at
/// `path`.
pub fn class_defaults_at(
    pkg: &Package,
    data: &[u8],
    path: &Path,
    class: &str,
    search: &mut ClassSearch,
) -> Result<ClassDefaults> {
    let own = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let (package, name) = split_class(class);
    match package {
        Some(p) if !p.eq_ignore_ascii_case(own) => {
            let file = search.path_of(p).ok_or_else(|| {
                ParseError::Unsupported(format!(
                    "package {p} (for class {class}) not found next to {}",
                    path.display()
                ))
            })?;
            let (cp, cd) = open_package(&file)?;
            class_defaults(&cp, &cd, p, name, search)
        }
        _ => class_defaults(pkg, data, own, name, search),
    }
}

/// Load a weapon source: its mesh (named, or from the class) and, when a
/// class is given, its fire modes.
pub fn load_weapon(id: &str, r: &WeaponSourceRef) -> Result<LoadedWeapon> {
    let (pkg, data) = open_package(&r.package)?;
    let mut search = ClassSearch::new(&r.package);
    let defaults = r
        .class
        .as_deref()
        .map(|c| class_defaults_at(&pkg, &data, &r.package, c, &mut search))
        .transpose()?;
    let closure = match (&r.asset, &defaults) {
        (Some(asset), _) => load_mesh(&pkg, &data, &r.package, asset, &r.skins)?,
        (None, Some(d)) => {
            let object = view_mesh(&pkg, &data, &r.package, d, r.view, &mut search)?;
            load_object_mesh((&pkg, &data, &r.package), &object, &r.skins, &search)?
        }
        (None, None)
            if matches!(
                pkg.header.generation,
                EngineGeneration::Ue4 | EngineGeneration::Ue5
            ) =>
        {
            const MESH_CLASSES: [&str; 2] = ["SkeletalMesh", "StaticMesh"];
            let export = pkg
                .exports
                .iter()
                .find(|e| MESH_CLASSES.contains(&export_class_name(&pkg, e).as_str()))
                .ok_or_else(|| {
                    ParseError::Unsupported(format!(
                        "weapon source `{id}` ({}) has no SkeletalMesh or StaticMesh export",
                        r.package.display()
                    ))
                })?;
            load_mesh(&pkg, &data, &r.package, &export.object_name, &r.skins)?
        }
        (None, None) => {
            return Err(ParseError::Unsupported(format!(
                "weapon source `{id}` names neither an asset nor a class"
            )))
        }
    };
    let class_info = defaults.map(|d| weapon_class_info(&pkg, &data, &r.package, &d, &mut search));
    Ok(LoadedWeapon {
        id: id.to_string(),
        closure,
        class_info,
    })
}

/// The mesh a weapon class shows in `view`.
fn view_mesh(
    pkg: &Package,
    data: &[u8],
    path: &Path,
    d: &ClassDefaults,
    view: WeaponView,
    search: &mut ClassSearch,
) -> Result<ObjectPath> {
    let missing = |what: &str| {
        ParseError::Unsupported(format!(
            "class {} has no {what}; name the mesh with `asset`",
            d.class
        ))
    };
    match pkg.header.generation {
        EngineGeneration::Ue1 => {
            let key = match view {
                WeaponView::FirstPerson => "PlayerViewMesh",
                WeaponView::ThirdPerson => "ThirdPersonMesh",
                WeaponView::Pickup => "PickupViewMesh",
            };
            d.object(key)
                .or_else(|| d.object("Mesh"))
                .cloned()
                .ok_or_else(|| missing(key))
        }
        EngineGeneration::Ue2 => {
            // 1st person: the weapon's own Mesh. Others: the attachment /
            // pickup class's mesh.
            let (via, key) = match view {
                WeaponView::FirstPerson => {
                    return d.object("Mesh").cloned().ok_or_else(|| missing("Mesh"))
                }
                WeaponView::ThirdPerson => ("AttachmentClass", "Mesh"),
                WeaponView::Pickup => ("PickupClass", "StaticMesh"),
            };
            let class = d.object(via).ok_or_else(|| missing(via))?.to_string();
            let sub = class_defaults_at(pkg, data, path, &class, search)?;
            sub.object(key).cloned().ok_or_else(|| missing(key))
        }
        _ => Err(ParseError::Unsupported(format!(
            "{} weapon classes keep their meshes in components; name the SkeletalMesh with `asset`",
            pkg.header.generation
        ))),
    }
}

/// Fire modes of a weapon class: UE1 `ProjectileClass` / `AltProjectileClass`,
/// UE2 `FireModeClass[0..1]` (each a fire class with `ProjectileClass`,
/// `FireRate`), UE3 `WeaponProjectiles[i]` / `FireInterval[i]`.
fn weapon_class_info(
    pkg: &Package,
    data: &[u8],
    path: &Path,
    d: &ClassDefaults,
    search: &mut ClassSearch,
) -> WeaponClassInfo {
    let mut info = WeaponClassInfo {
        class: d.class.clone(),
        references: d
            .objects
            .iter()
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect(),
        ..Default::default()
    };
    let modes = ["primary", "alt"];
    match pkg.header.generation {
        EngineGeneration::Ue1 => {
            for (i, mode) in modes.iter().enumerate() {
                let prefix = if i == 0 { "" } else { "Alt" };
                let projectile = d.object(&format!("{prefix}ProjectileClass"));
                let instant = d.flag(&format!("b{prefix}InstantHit")).unwrap_or(false);
                if projectile.is_none() && !instant {
                    continue;
                }
                let mut properties = BTreeMap::new();
                if let Some(v) = d.number(&format!("{prefix}ProjectileSpeed")) {
                    properties.insert("speed".to_string(), v);
                }
                info.fire_modes.push(FireModeInfo {
                    mode: mode.to_string(),
                    projectile_class: projectile.map(|p| p.to_string()),
                    instant_hit: instant,
                    properties,
                });
            }
        }
        EngineGeneration::Ue2 => {
            for (i, mode) in modes.iter().enumerate() {
                let key = if i == 0 {
                    "FireModeClass".to_string()
                } else {
                    format!("FireModeClass[{i}]")
                };
                let Some(fire) = d.object(&key).map(|o| o.to_string()) else {
                    continue;
                };
                let Ok(f) = class_defaults_at(pkg, data, path, &fire, search) else {
                    info.fire_modes.push(FireModeInfo {
                        mode: mode.to_string(),
                        ..Default::default()
                    });
                    continue;
                };
                let mut properties = BTreeMap::new();
                for (k, script) in [
                    ("fire_rate", "FireRate"),
                    ("ammo_per_fire", "AmmoPerFire"),
                    ("damage", "DamageMax"),
                ] {
                    if let Some(v) = f.number(script) {
                        properties.insert(k.to_string(), v);
                    }
                }
                let projectile = f.object("ProjectileClass").map(|p| p.to_string());
                info.fire_modes.push(FireModeInfo {
                    mode: mode.to_string(),
                    instant_hit: projectile.is_none(),
                    projectile_class: projectile,
                    properties,
                });
            }
        }
        _ => {
            for (i, mode) in modes.iter().enumerate() {
                let k = |n: &str| {
                    if i == 0 {
                        n.to_string()
                    } else {
                        format!("{n}[{i}]")
                    }
                };
                let projectile = d.object(&k("WeaponProjectiles")).map(|p| p.to_string());
                let mut properties = BTreeMap::new();
                if let Some(v) = d.number(&k("FireInterval")) {
                    properties.insert("fire_rate".to_string(), v);
                }
                if let Some(v) = d.number(&k("InstantHitDamage")) {
                    properties.insert("damage".to_string(), v);
                }
                if projectile.is_none() && properties.is_empty() {
                    continue;
                }
                info.fire_modes.push(FireModeInfo {
                    mode: mode.to_string(),
                    instant_hit: projectile.is_none(),
                    projectile_class: projectile,
                    properties,
                });
            }
        }
    }
    info
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_ue4_skeletal_mesh_as_weapon_source() {
        let Some(uasset) = crate::test_support::test_asset(
            env!("CARGO_MANIFEST_DIR"),
            "ue4/cooked/CodeVein/SK_Inner_Female1.uasset",
        ) else {
            return;
        };
        struct VerGuard {
            _lock: std::sync::MutexGuard<'static, ()>,
            prev: Option<crate::package::ue_version::UeVersion>,
        }
        impl Drop for VerGuard {
            fn drop(&mut self) {
                crate::package::ue_version::set_default(self.prev);
            }
        }
        let _guard = VerGuard {
            _lock: crate::package::ue_version::test_lock(),
            prev: crate::package::ue_version::default_version(),
        };
        crate::package::ue_version::set_default(Some(crate::package::ue_version::ue(4, 18)));
        let loaded = load_weapon(
            "cv",
            &WeaponSourceRef {
                package: uasset,
                ..Default::default()
            },
        )
        .unwrap();
        let mesh = &loaded.closure.character.mesh;
        assert!(!mesh.vertices.is_empty());
        assert!(!mesh.indices.is_empty());
    }
}
