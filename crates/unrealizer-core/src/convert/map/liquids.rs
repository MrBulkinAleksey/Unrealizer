//! Textures for supported animated UT3 liquid material families.

use super::{ue3_texture, Channel, PackageSearch};
use crate::assets::common::export_reader;
use crate::assets::ue3::props;
use crate::ir::{level::IrMapActor, material::IrMaterial, IrTexture};
use crate::package::{ObjectRef, Package};

const POOL: &[(&str, &str)] = &[
    ("surface", "T_EV_DustPanner_01"),
    ("normal", "T_UN_Liquid_BSP_SoftRiver_01_normal_a"),
    ("normal_detail", "T_UN_Liquid_BSP_SoftRiver_01_normal_b"),
];
const WATERFALL: &[(&str, &str)] = &[
    ("surface", "T_UN_Liquid_BSP_Waterfall1_D"),
    ("mask", "T_UN_Liquid_BSP_Waterfall1_Mask"),
    ("normal", "T_UN_Liquid_BSP_Waterfall1_N"),
    ("normal_detail", "T_ASC_VisCP_SM_WaterFall01Tile_N"),
];
const MIST: &[(&str, &str)] = &[
    ("surface", "T_Dust_Panner"),
    ("detail", "T_EFX_Energy_Tile_01"),
];
const FOG: &[(&str, &str)] = &[("surface", "T_EV_FogSheet_Falloff_01")];

#[derive(Default)]
pub struct MapLiquids {
    pub surfaces: Vec<MapLiquidSurface>,
    pub mist: Vec<(&'static str, IrTexture)>,
    pub slime: Option<MapSlimeDefaults>,
}

pub struct MapLiquidSurface {
    pub slot: usize,
    pub profile: &'static str,
    pub textures: Vec<(&'static str, IrTexture)>,
}

#[derive(serde::Serialize)]
pub struct MapSlimeDefaults {
    damage_per_second: f32,
    fluid_friction: f32,
    terminal_velocity: f32,
}

pub(super) fn collect(
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
    materials: &[Option<IrMaterial>],
    actors: &[IrMapActor],
) -> MapLiquids {
    let mut liquids = MapLiquids::default();
    for (slot, material) in materials.iter().enumerate() {
        let Some(material) = material else { continue };
        let source = material.source_name.as_str();
        let (profile, names) = match source {
            "M_HU_Deck_Goo_Translucent" => ("acid_pool", POOL),
            "M_UN_Volumetrics_TexturedFogSheet_01_Goo" => ("acid_fog", FOG),
            "M_UN_Liquid_BSP_Waterfall_02_1024_Goo" | "M_UN_Liquid_BSP_Waterfall_03_GooPot" => {
                ("acid_waterfall", WATERFALL)
            }
            _ => continue,
        };
        let textures = decode(names, map, search);
        if textures.len() == names.len() {
            liquids.surfaces.push(MapLiquidSurface {
                slot,
                profile,
                textures,
            });
        } else {
            tracing::warn!(
                material = source,
                "missing texture channels for a UE3 liquid"
            );
        }
    }
    if actors
        .iter()
        .any(|actor| actor.particle_system.as_deref() == Some("P_UN_Liquid_GooFalls"))
    {
        liquids.mist = decode(MIST, map, search);
        if liquids.mist.len() != MIST.len() {
            liquids.mist.clear();
            tracing::warn!("missing texture channels for UE3 goo mist");
        }
    }
    if actors.iter().any(|actor| actor.class == "UTSlimeVolume") {
        liquids.slime = read_slime_defaults(search);
    }
    liquids
}

fn read_slime_defaults(search: &mut PackageSearch) -> Option<MapSlimeDefaults> {
    let (pkg, data) = search.get("UTGame")?;
    let export = pkg
        .exports
        .iter()
        .find(|export| export.object_name == "Default__UTSlimeVolume")?;
    let mut r = export_reader(pkg, export, data).ok()?;
    props::skip_net_index(&mut r).ok()?;
    let (mut damage_per_second, mut fluid_friction, mut terminal_velocity) = (None, None, None);
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        let target = match tag.name.as_str() {
            "DamagePerSec" => &mut damage_per_second,
            "FluidFriction" => &mut fluid_friction,
            "TerminalVelocity" => &mut terminal_velocity,
            _ => {
                props::skip_value(&mut r, &tag).ok()?;
                continue;
            }
        };
        *target =
            Some(props::read_f32_value(&mut r, &tag).ok()?).filter(|v| v.is_finite() && *v >= 0.0);
    }
    Some(MapSlimeDefaults {
        damage_per_second: damage_per_second?,
        fluid_friction: fluid_friction?,
        terminal_velocity: terminal_velocity?,
    })
}

fn decode(
    names: &[(&'static str, &str)],
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
) -> Vec<(&'static str, IrTexture)> {
    names
        .iter()
        .filter_map(|&(role, name)| {
            let package = map.0;
            let reference = package
                .exports
                .iter()
                .position(|entry| entry.object_name.eq_ignore_ascii_case(name))
                .map(|index| ObjectRef::Export(index as u32))
                .or_else(|| {
                    package
                        .imports
                        .iter()
                        .position(|entry| entry.object_name.eq_ignore_ascii_case(name))
                        .map(|index| ObjectRef::Import(index as u32))
                })?;
            let mut texture = ue3_texture(reference, map, search, Channel::Diffuse).texture?;
            if role.starts_with("normal") {
                texture = texture.to_unreal_normal()?;
            }
            Some((role, texture))
        })
        .collect()
}
