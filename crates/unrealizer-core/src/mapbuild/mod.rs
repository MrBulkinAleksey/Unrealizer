//! Map builder: a small, newcomer-friendly level description that mixes
//! simple brushes, meshes and map pieces from any supported Unreal game, and
//! gameplay actors (player starts, pickups, lights), then writes it out as
//!
//! - an UnrealEd `.t3d` map for UT99 or UT2004 (File > Import in UnrealEd,
//!   then Build All and save), see [`t3d`];
//! - a glTF scene for Blender, UE5 (Interchange) and other tools, see
//!   [`build_scene`].
//!
//! Everything is in Unreal units and axes (Z up, 1 unit ~ 1 cm in UE2).

pub mod geometry;
pub mod pieces;
pub mod t3d;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use geometry::{Geometry, Poly, Slot};
pub use pieces::{build_scene, item_geometry, BuiltScene, PieceCache};

/// The game a built map is meant to be opened in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TargetGame {
    Ut99,
    #[default]
    Ut2004,
}

impl TargetGame {
    pub fn label(self) -> &'static str {
        match self {
            TargetGame::Ut99 => "UT99",
            TargetGame::Ut2004 => "UT2004",
        }
    }

    /// Map file extension the game saves (after Build All + Save in UnrealEd).
    pub fn map_extension(self) -> &'static str {
        match self {
            TargetGame::Ut99 => "unr",
            TargetGame::Ut2004 => "ut2",
        }
    }
}

/// A map being built.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapProject {
    /// Map name, e.g. `DM-MyFirstMap` (the game lists maps by prefix).
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub game: TargetGame,
    #[serde(default)]
    pub items: Vec<MapItem>,
}

/// One thing placed in the map.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MapItem {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub location: [f32; 3],
    /// Pitch, yaw, roll in degrees.
    #[serde(default)]
    pub rotation: [f32; 3],
    #[serde(default = "one3")]
    pub scale: [f32; 3],
    #[serde(flatten)]
    pub kind: ItemKind,
}

fn one3() -> [f32; 3] {
    [1.0; 3]
}

/// What an item is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemKind {
    /// A CSG brush. `Subtract` carves space out of the solid world (rooms,
    /// corridors); `Add` puts solid back (pillars, platforms, stairs).
    Brush {
        shape: BrushShape,
        #[serde(default)]
        csg: Csg,
        /// Texture name the game should paint the brush with, e.g.
        /// `"Wal2"` (UT99) or `"Floor_Gray"`; empty = editor default.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        texture: Option<String>,
    },
    /// A mesh from any supported package (UE1/UE2/UE3 static, skeletal or
    /// vertex mesh), or a whole map / a cropped box of one when `package`
    /// is a map and `object` is empty.
    Mesh {
        package: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        object: Option<String>,
        /// Keep only the part of a map inside this box (source-map
        /// coordinates). The piece is then centred on the box centre.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<CropBox>,
    },
    PlayerStart {
        /// Team for team games (0 red, 1 blue); `None` for deathmatch.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team: Option<u8>,
    },
    Light {
        #[serde(default = "default_light_radius")]
        radius: f32,
        #[serde(default = "default_brightness")]
        brightness: f32,
        #[serde(default)]
        hue: u8,
        #[serde(default)]
        saturation: u8,
    },
    /// A pickup by id from [`PICKUPS`] (`health_pack`, `shock`, ...).
    Pickup { pickup: String },
}

fn default_light_radius() -> f32 {
    64.0
}
fn default_brightness() -> f32 {
    128.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Csg {
    #[default]
    Add,
    Subtract,
}

/// Brush shapes, sized in Unreal units before the item's scale.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum BrushShape {
    /// Centred on the pivot.
    Box { x: f32, y: f32, z: f32 },
    /// Upright cylinder centred on the pivot.
    Cylinder {
        radius: f32,
        height: f32,
        sides: u32,
    },
    /// A wedge rising along +X, centred on the pivot.
    Ramp { x: f32, y: f32, z: f32 },
    /// Stairs climbing along +X, centred on the pivot.
    Stairs {
        steps: u32,
        width: f32,
        step_depth: f32,
        step_height: f32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// A pickup and the class each target game uses for it.
pub struct PickupDef {
    pub id: &'static str,
    pub label: &'static str,
    /// UT99 class (`Botpack.*`); `None` when UT99 has no equivalent.
    pub ut99: Option<&'static str>,
    /// UT2004 class. Weapons are written as an `xWeaponBase` with this
    /// `WeaponType`, as stock UT2004 maps place them.
    pub ut2004: Option<&'static str>,
    pub weapon: bool,
}

const fn p(
    id: &'static str,
    label: &'static str,
    ut99: Option<&'static str>,
    ut2004: Option<&'static str>,
    weapon: bool,
) -> PickupDef {
    PickupDef {
        id,
        label,
        ut99,
        ut2004,
        weapon,
    }
}

/// Pickups the builder knows, mapped to each game's stock classes.
pub const PICKUPS: &[PickupDef] = &[
    p(
        "health_vial",
        "Health vial (+5)",
        Some("Botpack.HealthVial"),
        Some("XPickups.MiniHealthPack"),
        false,
    ),
    p(
        "health_pack",
        "Health pack (+20/+25)",
        Some("Botpack.MedBox"),
        Some("XPickups.HealthPack"),
        false,
    ),
    p(
        "health_keg",
        "Big health (+100)",
        Some("Botpack.HealthPack"),
        Some("XPickups.SuperHealthPack"),
        false,
    ),
    p(
        "armor_small",
        "Small armor / shield",
        Some("Botpack.ThighPads"),
        Some("XPickups.ShieldPack"),
        false,
    ),
    p(
        "armor_big",
        "Big armor / super shield",
        Some("Botpack.Armor2"),
        Some("XPickups.SuperShieldPack"),
        false,
    ),
    p(
        "shield_belt",
        "Shield belt",
        Some("Botpack.UT_ShieldBelt"),
        Some("XPickups.SuperShieldPack"),
        false,
    ),
    p(
        "damage_amp",
        "Damage amplifier",
        Some("Botpack.UDamage"),
        Some("XPickups.UDamagePack"),
        false,
    ),
    p(
        "assault",
        "Enforcer / Assault Rifle",
        Some("Botpack.Enforcer"),
        Some("XWeapons.AssaultRifle"),
        true,
    ),
    p(
        "bio",
        "Bio Rifle",
        Some("Botpack.UT_BioRifle"),
        Some("XWeapons.BioRifle"),
        true,
    ),
    p(
        "shock",
        "Shock Rifle",
        Some("Botpack.ShockRifle"),
        Some("XWeapons.ShockRifle"),
        true,
    ),
    p(
        "link",
        "Pulse / Link Gun",
        Some("Botpack.PulseGun"),
        Some("XWeapons.LinkGun"),
        true,
    ),
    p(
        "minigun",
        "Minigun",
        Some("Botpack.Minigun2"),
        Some("XWeapons.Minigun"),
        true,
    ),
    p(
        "flak",
        "Flak Cannon",
        Some("Botpack.UT_FlakCannon"),
        Some("XWeapons.FlakCannon"),
        true,
    ),
    p(
        "rocket",
        "Rocket Launcher",
        Some("Botpack.UT_Eightball"),
        Some("XWeapons.RocketLauncher"),
        true,
    ),
    p(
        "sniper",
        "Sniper / Lightning Gun",
        Some("Botpack.SniperRifle"),
        Some("XWeapons.SniperRifle"),
        true,
    ),
    p("ripper", "Ripper", Some("Botpack.Ripper"), None, true),
    p(
        "redeemer",
        "Redeemer",
        Some("Botpack.WarheadLauncher"),
        Some("XWeapons.Redeemer"),
        true,
    ),
    p(
        "assault_ammo",
        "Enforcer / Assault ammo",
        Some("Botpack.EClip"),
        Some("XWeapons.AssaultAmmoPickup"),
        false,
    ),
    p(
        "bio_ammo",
        "Bio ammo",
        Some("Botpack.BioAmmo"),
        Some("XWeapons.BioAmmoPickup"),
        false,
    ),
    p(
        "shock_ammo",
        "Shock ammo",
        Some("Botpack.ShockCore"),
        Some("XWeapons.ShockAmmoPickup"),
        false,
    ),
    p(
        "link_ammo",
        "Pulse / Link ammo",
        Some("Botpack.PAmmo"),
        Some("XWeapons.LinkAmmoPickup"),
        false,
    ),
    p(
        "minigun_ammo",
        "Minigun ammo",
        Some("Botpack.Miniammo"),
        Some("XWeapons.MinigunAmmoPickup"),
        false,
    ),
    p(
        "flak_ammo",
        "Flak ammo",
        Some("Botpack.FlakAmmo"),
        Some("XWeapons.FlakAmmoPickup"),
        false,
    ),
    p(
        "rocket_ammo",
        "Rocket ammo",
        Some("Botpack.RocketPack"),
        Some("XWeapons.RocketAmmoPickup"),
        false,
    ),
    p(
        "sniper_ammo",
        "Sniper / Lightning ammo",
        Some("Botpack.BulletBox"),
        Some("XWeapons.SniperAmmoPickup"),
        false,
    ),
];

pub fn pickup(id: &str) -> Option<&'static PickupDef> {
    PICKUPS.iter().find(|p| p.id.eq_ignore_ascii_case(id))
}

impl MapItem {
    pub fn new(kind: ItemKind, location: [f32; 3]) -> Self {
        MapItem {
            label: String::new(),
            location,
            rotation: [0.0; 3],
            scale: [1.0; 3],
            kind,
        }
    }

    /// A short name for lists: the label, else what the item is.
    pub fn display_name(&self) -> String {
        if !self.label.is_empty() {
            return self.label.clone();
        }
        match &self.kind {
            ItemKind::Brush { shape, csg, .. } => {
                let s = match shape {
                    BrushShape::Box { .. } => "box",
                    BrushShape::Cylinder { .. } => "cylinder",
                    BrushShape::Ramp { .. } => "ramp",
                    BrushShape::Stairs { .. } => "stairs",
                };
                match csg {
                    Csg::Add => format!("Solid {s}"),
                    Csg::Subtract => format!("Carved {s}"),
                }
            }
            ItemKind::Mesh {
                package,
                object,
                crop,
            } => {
                let file = package
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                match (object, crop) {
                    (Some(o), _) => format!("{o} ({file})"),
                    (None, Some(_)) => format!("Piece of {file}"),
                    (None, None) => file,
                }
            }
            ItemKind::PlayerStart { team: None } => "Player start".into(),
            ItemKind::PlayerStart { team: Some(t) } => format!("Player start (team {t})"),
            ItemKind::Light { .. } => "Light".into(),
            ItemKind::Pickup { pickup: id } => pickup(id)
                .map(|p| p.label.to_string())
                .unwrap_or_else(|| id.clone()),
        }
    }
}

impl MapProject {
    pub fn new(name: impl Into<String>, game: TargetGame) -> Self {
        MapProject {
            name: name.into(),
            title: String::new(),
            author: String::new(),
            game,
            items: Vec::new(),
        }
    }

    /// A playable starter: one carved room with a platform, a ramp up to it,
    /// four player starts, lights, health, armor and two weapons.
    pub fn starter(name: impl Into<String>, game: TargetGame) -> Self {
        let mut m = MapProject::new(name, game);
        m.title = "My First Map".into();
        let brush = |shape, csg| ItemKind::Brush {
            shape,
            csg,
            texture: None,
        };
        let mut room = MapItem::new(
            brush(
                BrushShape::Box {
                    x: 2048.0,
                    y: 2048.0,
                    z: 768.0,
                },
                Csg::Subtract,
            ),
            [0.0, 0.0, 384.0],
        );
        room.label = "Main room".into();
        m.items.push(room);
        let mut platform = MapItem::new(
            brush(
                BrushShape::Box {
                    x: 512.0,
                    y: 512.0,
                    z: 192.0,
                },
                Csg::Add,
            ),
            [512.0, 0.0, 96.0],
        );
        platform.label = "Platform".into();
        m.items.push(platform);
        let mut ramp = MapItem::new(
            brush(
                BrushShape::Ramp {
                    x: 512.0,
                    y: 256.0,
                    z: 192.0,
                },
                Csg::Add,
            ),
            [0.0, 0.0, 96.0],
        );
        ramp.label = "Ramp".into();
        m.items.push(ramp);
        for (i, (x, y, yaw)) in [
            (-768.0, -768.0, 45.0),
            (-768.0, 768.0, -45.0),
            (768.0, -768.0, 135.0),
            (768.0, 768.0, -135.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut s = MapItem::new(ItemKind::PlayerStart { team: None }, [x, y, 64.0]);
            s.rotation = [0.0, yaw, 0.0];
            s.label = format!("Start {}", i + 1);
            m.items.push(s);
        }
        for (x, y) in [
            (-512.0, -512.0),
            (-512.0, 512.0),
            (512.0, -512.0),
            (512.0, 512.0),
        ] {
            m.items.push(MapItem::new(
                ItemKind::Light {
                    radius: 64.0,
                    brightness: 160.0,
                    hue: 0,
                    saturation: 255,
                },
                [x, y, 640.0],
            ));
        }
        let pick = |id: &str, at: [f32; 3]| {
            MapItem::new(
                ItemKind::Pickup {
                    pickup: id.to_string(),
                },
                at,
            )
        };
        m.items.push(pick("health_pack", [-768.0, 0.0, 40.0]));
        m.items.push(pick("armor_big", [512.0, 0.0, 232.0]));
        m.items.push(pick("shock", [0.0, -768.0, 40.0]));
        m.items.push(pick("rocket", [0.0, 768.0, 40.0]));
        m
    }

    pub fn from_json(text: &str) -> crate::Result<Self> {
        serde_json::from_str(text)
            .map_err(|e| crate::ParseError::Unsupported(format!("map project JSON: {e}")))
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    /// Plain-language problems that would make the map unplayable or the
    /// export lossy. Empty when the map looks ready.
    pub fn check(&self) -> Vec<String> {
        let mut out = Vec::new();
        let has_room = self.items.iter().any(|i| {
            matches!(
                i.kind,
                ItemKind::Brush {
                    csg: Csg::Subtract,
                    ..
                }
            ) || matches!(i.kind, ItemKind::Mesh { .. })
        });
        if !has_room {
            out.push(
                "No carved (subtract) brush: UT99/UT2004 worlds start solid, so there is no space to play in."
                    .into(),
            );
        }
        if !self
            .items
            .iter()
            .any(|i| matches!(i.kind, ItemKind::PlayerStart { .. }))
        {
            out.push("No player start: the game cannot spawn anyone.".into());
        }
        if !self
            .items
            .iter()
            .any(|i| matches!(i.kind, ItemKind::Light { .. }))
        {
            out.push("No lights: the map will be dark after Build All.".into());
        }
        for item in &self.items {
            if let ItemKind::Pickup { pickup: id } = &item.kind {
                match pickup(id) {
                    None => out.push(format!("Unknown pickup '{id}'.")),
                    Some(def) => {
                        let class = match self.game {
                            TargetGame::Ut99 => def.ut99,
                            TargetGame::Ut2004 => def.ut2004,
                        };
                        if class.is_none() {
                            out.push(format!(
                                "{} has no {} equivalent and is left out.",
                                def.label,
                                self.game.label()
                            ));
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_round_trips_through_json() {
        let m = MapProject::starter("DM-Test", TargetGame::Ut2004);
        let text = m.to_json();
        assert!(text.contains("\"type\": \"brush\""));
        assert!(text.contains("\"shape\": \"box\""));
        let back = MapProject::from_json(&text).unwrap();
        assert_eq!(back, m);
        assert!(m.check().is_empty(), "{:?}", m.check());
    }

    #[test]
    fn check_names_missing_basics() {
        let m = MapProject::new("DM-Empty", TargetGame::Ut99);
        let problems = m.check();
        assert_eq!(problems.len(), 3, "{problems:?}");
    }

    #[test]
    fn every_pickup_maps_to_at_least_one_game() {
        for p in PICKUPS {
            assert!(p.ut99.is_some() || p.ut2004.is_some(), "{}", p.id);
        }
    }
}
