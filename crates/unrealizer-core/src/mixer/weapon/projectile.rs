//! Projectiles: a mesh plus the numbers that make it fly and hurt, read from
//! a projectile class's defaults so any weapon can fire it.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::classdefs::{class_defaults, ClassDefaults, ClassSearch};
use super::load::{load_mesh, open_package};
use crate::error::{ParseError, Result};
use crate::ir::CharacterClosure;

/// Where to load a projectile from. Give a script `class` (its defaults
/// supply the mesh and the numbers), a mesh `asset`, or both (the asset
/// replaces the class's mesh).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProjectileRef {
    /// Package with the class (`.u`) or mesh (`.u`, `.usx`, `.ukx`, `.upk`).
    pub package: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Extra texture packages for the mesh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skins: Vec<PathBuf>,
}

/// Script property -> canonical key, shared by every game.
pub const PROJECTILE_PROPERTIES: [(&str, &str); 8] = [
    ("speed", "Speed"),
    ("max_speed", "MaxSpeed"),
    ("damage", "Damage"),
    ("damage_radius", "DamageRadius"),
    ("momentum", "MomentumTransfer"),
    ("lifespan", "LifeSpan"),
    ("draw_scale", "DrawScale"),
    ("collision_radius", "CollisionRadius"),
];

/// What a projectile does, in canonical keys (Unreal units and seconds).
#[derive(Debug, Clone, Default, Serialize)]
pub struct ProjectileProfile {
    pub class: Option<String>,
    /// Classes the defaults came from, child first.
    pub class_chain: Vec<String>,
    /// `speed`, `damage`, ... (see [`PROJECTILE_PROPERTIES`]).
    pub properties: BTreeMap<String, f32>,
    /// Every object the class points at (sounds, decals, particle systems,
    /// trail and explosion classes) as `Package.Name`. These are listed so a
    /// port can rebuild them; they are not converted.
    pub effects: BTreeMap<String, String>,
    /// The mesh drawn in flight, if any.
    pub mesh: Option<String>,
}

impl ProjectileProfile {
    pub fn from_defaults(d: &ClassDefaults) -> ProjectileProfile {
        let mut properties = BTreeMap::new();
        for (key, script) in PROJECTILE_PROPERTIES {
            if let Some(v) = d.number(script) {
                properties.insert(key.to_string(), v);
            }
        }
        let skip = ["Mesh", "StaticMesh", "Skin", "Texture"];
        let effects = d
            .objects
            .iter()
            .filter(|(k, _)| !skip.iter().any(|s| k.eq_ignore_ascii_case(s)))
            .map(|(k, v)| (k.clone(), v.to_string()))
            .collect();
        ProjectileProfile {
            class: Some(d.class.clone()),
            class_chain: d.chain.clone(),
            properties,
            effects,
            mesh: None,
        }
    }
}

/// A projectile ready to pair with a weapon.
#[derive(Debug, Clone)]
pub struct LoadedProjectile {
    pub id: String,
    pub profile: ProjectileProfile,
    /// The flight mesh (absent for particle-only projectiles such as most of
    /// UT3's, or when the mesh's package was not found).
    pub mesh: Option<CharacterClosure>,
    /// Why there is no mesh, when there is none.
    pub mesh_note: Option<String>,
}

/// Load a projectile: class defaults (with inheritance) and its mesh.
pub fn load_projectile(id: &str, r: &ProjectileRef) -> Result<LoadedProjectile> {
    if r.class.is_none() && r.asset.is_none() {
        return Err(ParseError::Unsupported(format!(
            "projectile `{id}` names neither a class nor an asset"
        )));
    }
    let (pkg, data) = open_package(&r.package)?;
    let package_name = r
        .package
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(id)
        .to_string();
    let mut search = ClassSearch::new(&r.package);
    let mut profile = ProjectileProfile::default();
    let mut mesh_object = None;
    if let Some(class) = &r.class {
        let d = class_defaults(&pkg, &data, &package_name, class, &mut search)?;
        profile = ProjectileProfile::from_defaults(&d);
        mesh_object = d.object("StaticMesh").or_else(|| d.object("Mesh")).cloned();
    }

    let mut mesh_note = None;
    let mesh = if let Some(asset) = &r.asset {
        profile.mesh = Some(asset.clone());
        Some(load_mesh(&pkg, &data, &r.package, asset, &r.skins)?)
    } else if let Some(object) = mesh_object {
        profile.mesh = Some(object.to_string());
        let loaded = match &object.package {
            None => load_mesh(&pkg, &data, &r.package, &object.name, &r.skins),
            Some(p) if p.eq_ignore_ascii_case(&package_name) => {
                load_mesh(&pkg, &data, &r.package, &object.name, &r.skins)
            }
            Some(p) => match search.path_of(p) {
                Some(path) => {
                    let (mp, md) = open_package(&path)?;
                    load_mesh(&mp, &md, &path, &object.name, &r.skins)
                }
                None => Err(ParseError::Unsupported(format!(
                    "package {p} (for mesh {object}) not found next to {}",
                    r.package.display()
                ))),
            },
        };
        match loaded {
            Ok(m) => Some(m),
            Err(e) => {
                mesh_note = Some(format!("mesh {object} not loaded: {e}"));
                None
            }
        }
    } else {
        mesh_note = Some("the class draws no mesh (sprite or particle projectile)".into());
        None
    };
    Ok(LoadedProjectile {
        id: id.to_string(),
        profile,
        mesh,
        mesh_note,
    })
}
