//! UE3 level placement reading: placed static-mesh actors (`StaticMeshActor`,
//! `InterpActor`, `KActor`, ...), world BSP (`UModel`), `Terrain`, and lights.
//!
//! Verified binary prefixes on UT3 PC (`v512`), PS3 (`v512` BE), and Xbox 360
//! (`v514` BE):
//! - Actors with `RF_HasStack` (`0x0200_0000_0000_0000`) serialize a 28-byte+
//!   `FStateFrame` before `NetIndex` (`i32`) and tagged properties.
//! - `UComponent` (`StaticMeshComponent`, light components) serializes
//!   `TemplateOwnerClass` (`i32`), an 8-byte `TemplateName` (`FName`) when
//!   template subobject flag `0x0000_0004_0000_0000` is set, then `NetIndex`
//!   and tagged properties.

use std::collections::{HashMap, HashSet};

use crate::assets::common::{export_class_name, export_reader, object_name, PkgReader};
use crate::binary::Endianness;
use crate::error::{ParseError, Result};
use crate::ir::level::{
    IrBspLightmap, IrDecal, IrDecalReceiver, IrMapActor, IrNavigationLink, IrNavigationLinkKind,
    IrReverbSettings, IrWorldSettings,
};
use crate::ir::math::{rotate_by_axes, rotator_axes};
use crate::ir::{IrActor, IrBspPoly, IrLevel, IrLight, IrLightKind};
use crate::package::{ExportEntry, ObjectRef, Package};

use super::{lightmap, props};

/// UE3 64-bit `RF_HasStack` (`1 << 57`): precedes `NetIndex` with `FStateFrame`.
const RF_HAS_STACK_UE3: u64 = 0x0200_0000_0000_0000;
/// UE3 `UComponent` template subobjects carry an extra `TemplateName` FName.
const RF_COMPONENT_TEMPLATE_NAME: u64 = 0x0000_0004_0000_0000;
const DEG_TO_ROT: f32 = 65536.0 / 360.0;

#[derive(Debug, Clone)]
struct ComponentProps {
    outer: ObjectRef,
    static_mesh: Option<ObjectRef>,
    materials: Vec<i32>,
    scale: f32,
    scale3d: [f32; 3],
    translation: [f32; 3],
    rotation: [i32; 3],
    hidden_game: bool,
    collision_disabled: bool,
}

impl Default for ComponentProps {
    fn default() -> Self {
        Self {
            outer: ObjectRef::Null,
            static_mesh: None,
            materials: Vec::new(),
            scale: 1.0,
            scale3d: [1.0; 3],
            translation: [0.0; 3],
            rotation: [0; 3],
            hidden_game: false,
            collision_disabled: false,
        }
    }
}

#[derive(Debug, Clone)]
struct ActorProps {
    base: Option<u32>,
    component_ref: Option<ObjectRef>,
    light_component_ref: Option<ObjectRef>,
    location: [f32; 3],
    rotation: [i32; 3],
    draw_scale: f32,
    draw_scale3d: [f32; 3],
    hidden: bool,
    collision_disabled: bool,
}

impl Default for ActorProps {
    fn default() -> Self {
        Self {
            base: None,
            component_ref: None,
            light_component_ref: None,
            location: [0.0; 3],
            rotation: [0; 3],
            draw_scale: 1.0,
            draw_scale3d: [1.0; 3],
            hidden: false,
            collision_disabled: false,
        }
    }
}

#[derive(Debug, Clone)]
struct LightComponentProps {
    rendering: crate::ir::level::IrLightRendering,
    outer: ObjectRef,
    kind: IrLightKind,
    enabled: bool,
    color: [f32; 3],
    intensity: f32,
    radius: f32,
    inner_cone_deg: f32,
    outer_cone_deg: f32,
    lower_color: Option<[f32; 3]>,
    lower_brightness: Option<f32>,
}

/// One layer on a UE3 `Terrain` actor.
#[derive(Debug, Clone)]
pub struct Ue3TerrainLayer {
    pub name: String,
    pub setup: Option<ObjectRef>,
    pub alpha_map_index: i32,
    pub hidden: bool,
}

/// Decoded UE3 `Terrain` heightfield, quad flags, alpha maps, and layers.
#[derive(Debug, Clone)]
pub struct Ue3Terrain {
    pub name: String,
    pub location: [f32; 3],
    pub rotation: [i32; 3],
    pub draw_scale: f32,
    pub draw_scale3d: [f32; 3],
    pub num_vertices_x: usize,
    pub num_vertices_y: usize,
    pub heights: Vec<u16>,
    pub info_data: Vec<u8>,
    pub alpha_maps: Vec<Vec<u8>>,
    pub layers: Vec<Ue3TerrainLayer>,
}

pub(super) fn skip_state_frame_ue3(r: &mut PkgReader<'_>, export: &ExportEntry) -> Result<()> {
    if export.flags & RF_HAS_STACK_UE3 != 0 {
        let node = r.read_i32()?;
        let _state_node = r.read_i32()?;
        let _probe_mask = (r.read_u32()?, r.read_u32()?);
        let _latent_action = r.read_i32()?;
        let stack_count = r.read_i32()?;
        if !(0..=256).contains(&stack_count) {
            return Err(ParseError::InvalidData {
                offset: r.pos(),
                message: format!("implausible UE3 StateStack count {stack_count}"),
            });
        }
        r.skip(stack_count as u64 * 12)?;
        if node != 0 {
            let _offset = r.read_i32()?;
        }
    }
    props::skip_net_index(r)
}

pub(super) fn skip_component_prefix_ue3(r: &mut PkgReader<'_>) -> Result<()> {
    let _template_owner_class = r.read_i32()?;
    props::skip_net_index(r)
}

fn read_vec3(r: &mut PkgReader<'_>) -> Result<[f32; 3]> {
    Ok([r.read_f32()?, r.read_f32()?, r.read_f32()?])
}

fn read_rot3(r: &mut PkgReader<'_>) -> Result<[i32; 3]> {
    Ok([r.read_i32()?, r.read_i32()?, r.read_i32()?])
}

fn payload_end(r: &PkgReader<'_>, tag: &props::PropTag) -> Result<u64> {
    if tag.size < 0 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("negative property size {} for {}", tag.size, tag.name),
        });
    }
    r.pos()
        .checked_add(tag.size as u64)
        .ok_or_else(|| ParseError::InvalidData {
            offset: r.pos(),
            message: "property size overflow".into(),
        })
}

fn is_blocking_collision_flag(name: &str) -> bool {
    [
        "CollideActors",
        "bCollideActors",
        "BlockActors",
        "bBlockActors",
    ]
    .iter()
    .any(|property| name.eq_ignore_ascii_case(property))
}

fn read_component_props(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<ComponentProps> {
    let mut r = export_reader(pkg, export, data)?;
    skip_component_prefix_ue3(&mut r)?;
    let mut out = ComponentProps {
        outer: export.outer,
        ..Default::default()
    };
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            if tag.name.eq_ignore_ascii_case("HiddenGame") {
                out.hidden_game = props::read_bool_value(&tag)?;
            } else if is_blocking_collision_flag(&tag.name) {
                out.collision_disabled |= !props::read_bool_value(&tag)?;
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("StaticMesh") && tag.size == 4 {
            let raw = r.read_i32()?;
            if raw != 0 {
                out.static_mesh = Some(ObjectRef::from_raw(raw));
            }
        } else if tag.name.eq_ignore_ascii_case("Materials") && tag.is_type("ArrayProperty") {
            out.materials = props::read_obj_array(&mut r, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("Scale") && tag.size == 4 {
            out.scale = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("Scale3D") && tag.size == 12 {
            out.scale3d = read_vec3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("Translation") && tag.size == 12 {
            out.translation = read_vec3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("Rotation") && tag.size == 12 {
            out.rotation = read_rot3(&mut r)?;
        }
        r.seek(end)?;
    }
    Ok(out)
}

fn read_actor_props(pkg: &Package, export: &ExportEntry, data: &[u8]) -> Result<ActorProps> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;
    let mut out = ActorProps::default();
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            if tag.name.eq_ignore_ascii_case("bHidden") {
                out.hidden = props::read_bool_value(&tag)?;
            } else if is_blocking_collision_flag(&tag.name) {
                out.collision_disabled |= !props::read_bool_value(&tag)?;
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("StaticMeshComponent") && tag.size == 4 {
            let raw = r.read_i32()?;
            if raw != 0 {
                out.component_ref = Some(ObjectRef::from_raw(raw));
            }
        } else if tag.name.eq_ignore_ascii_case("LightComponent") && tag.size == 4 {
            let raw = r.read_i32()?;
            if raw != 0 {
                out.light_component_ref = Some(ObjectRef::from_raw(raw));
            }
        } else if tag.name == "Base" && tag.is_type("ObjectProperty") && tag.size == 4 {
            if let ObjectRef::Export(index) = ObjectRef::from_raw(r.read_i32()?) {
                out.base = Some(index + 1);
            }
        } else if tag.name.eq_ignore_ascii_case("Location") && tag.size == 12 {
            out.location = read_vec3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("Rotation") && tag.size == 12 {
            out.rotation = read_rot3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("DrawScale") && tag.size == 4 {
            out.draw_scale = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("DrawScale3D") && tag.size == 12 {
            out.draw_scale3d = read_vec3(&mut r)?;
        }
        r.seek(end)?;
    }
    Ok(out)
}

fn is_map_actor_class(class: &str) -> bool {
    let class = class.to_ascii_lowercase();
    matches!(
        class.as_str(),
        "playerstart"
            | "utteamplayerstart"
            | "utweaponpickupfactory"
            | "utteleporter"
            | "teleporter"
            | "liftcenter"
            | "liftexit"
            | "utjumpliftexit"
            | "interpactor"
            | "blockingvolume"
            | "postprocessvolume"
            | "reverbvolume"
            | "utslimevolume"
            | "pathnode"
            | "decalactor"
            | "emitter"
            | "lensflaresource"
            | "utjumppad"
            | "utdroppedpickup"
    ) || [
        "utammo_",
        "utammopickup",
        "utpickupfactory_",
        "utarmorpickup_",
    ]
    .iter()
    .any(|prefix| class.starts_with(prefix))
}

fn read_post_process(
    pkg: &Package,
    bytes: &[u8],
    settings: &mut crate::ir::level::IrPostProcess,
) -> Result<()> {
    use crate::ir::level::{IrDepthOfField, IrDepthOfFieldFocus};

    let mut r = PkgReader::new(bytes, pkg);
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            match tag.name.as_str() {
                "bEnableBloom" => settings.bloom_enabled = Some(props::read_bool_value(&tag)?),
                "bEnableSceneEffect" => {
                    settings.scene_enabled = Some(props::read_bool_value(&tag)?)
                }
                "bEnableDOF" => {
                    let dof = settings
                        .depth_of_field
                        .get_or_insert_with(IrDepthOfField::default);
                    dof.enabled = Some(props::read_bool_value(&tag)?);
                }
                _ => {}
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        let vec = |r: &mut PkgReader<'_>| {
            read_vec3(r).map(|values| values.iter().all(|v| v.is_finite()).then_some(values))
        };
        match (tag.name.as_str(), tag.size) {
            ("Bloom_Scale", 4) => settings.bloom = finite(r.read_f32()?),
            ("Scene_Desaturation", 4) => settings.desaturation = finite(r.read_f32()?),
            ("Scene_HighLights", 12) => settings.highlights = vec(&mut r)?,
            ("Scene_MidTones", 12) => settings.midtones = vec(&mut r)?,
            ("Scene_Shadows", 12) => settings.shadows = vec(&mut r)?,
            (name, size) if name.starts_with("DOF_") => {
                let dof = settings
                    .depth_of_field
                    .get_or_insert_with(IrDepthOfField::default);
                match (name, size) {
                    ("DOF_FocusType", _) if tag.is_type("ByteProperty") => {
                        dof.focus = match props::read_enum_value(&mut r, pkg, &tag)?.as_str() {
                            "FOCUS_Distance" | "0" => Some(IrDepthOfFieldFocus::Distance),
                            "FOCUS_Position" | "1" => Some(IrDepthOfFieldFocus::Position),
                            _ => None,
                        };
                    }
                    ("DOF_FocusDistance", 4) => dof.distance = finite(r.read_f32()?),
                    ("DOF_FocusPosition", 12) => dof.position = vec(&mut r)?,
                    ("DOF_FocusInnerRadius", 4) => dof.inner_radius = finite(r.read_f32()?),
                    ("DOF_FalloffExponent", 4) => dof.falloff_exponent = finite(r.read_f32()?),
                    ("DOF_BlurKernelSize", 4) => dof.blur_kernel_size = finite(r.read_f32()?),
                    ("DOF_MaxNearBlurAmount", 4) => dof.max_near_blur = finite(r.read_f32()?),
                    ("DOF_MaxFarBlurAmount", 4) => dof.max_far_blur = finite(r.read_f32()?),
                    ("DOF_ModulateBlurColor", 4) => {
                        let color = r.read_u32()?;
                        let [r, g, b] = fcolor_dw_to_linear_rgb(color);
                        dof.blur_color = Some([r, g, b, (color >> 24) as f32 / 255.0]);
                    }
                    ("DOF_ModulateBlurColor", 16) => {
                        let color = [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?];
                        dof.blur_color = color.iter().all(|v| v.is_finite()).then_some(color);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        r.seek(end)?;
    }
    Ok(())
}

fn finite(value: f32) -> Option<f32> {
    value.is_finite().then_some(value)
}

fn read_height_fog(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    actor_height: f32,
) -> Result<Option<crate::ir::level::IrHeightFog>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_component_prefix_ue3(&mut r)?;
    // Defaults from UE3's HeightFogComponent.
    let mut layer = crate::ir::level::IrHeightFog {
        height: actor_height,
        density: 0.00005,
        start_distance: 0.0,
        extinction_distance: 1.0e8,
        color: [1.0; 3],
        brightness: 0.1,
    };
    let mut enabled = true;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            if tag.name == "bEnabled" {
                enabled = tag.bool_value;
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        match (tag.name.as_str(), tag.size) {
            ("Height", 4) => layer.height = r.read_f32()?,
            ("Density", 4) => layer.density = r.read_f32()?,
            ("StartDistance", 4) => layer.start_distance = r.read_f32()?,
            ("ExtinctionDistance", 4) => layer.extinction_distance = r.read_f32()?,
            ("LightBrightness", 4) => layer.brightness = r.read_f32()?,
            ("LightColor", 4) => layer.color = fcolor_dw_to_linear_rgb(r.read_u32()?),
            _ => {}
        }
        r.seek(end)?;
    }
    let valid = enabled
        && layer.density > 0.0
        && layer.extinction_distance > 0.0
        && layer.start_distance >= 0.0
        && layer.brightness >= 0.0
        && [
            layer.height,
            layer.density,
            layer.start_distance,
            layer.extinction_distance,
            layer.brightness,
        ]
        .into_iter()
        .all(f32::is_finite);
    Ok(valid.then_some(layer))
}

fn read_reverb(pkg: &Package, bytes: &[u8]) -> Result<crate::ir::level::IrReverbSettings> {
    let mut settings = crate::ir::level::IrReverbSettings::default();
    let mut r = PkgReader::new(bytes, pkg);
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        let end = payload_end(&r, &tag)?;
        match (tag.name.as_str(), tag.type_name.as_str(), tag.size) {
            ("ReverbType", "ByteProperty", 8) => {
                settings.preset = crate::assets::common::read_fname_text(&mut r, pkg)?;
            }
            ("Volume", "FloatProperty", 4) => {
                settings.volume = finite(r.read_f32()?).unwrap_or(settings.volume);
            }
            ("FadeTime", "FloatProperty", 4) => {
                settings.fade_time = finite(r.read_f32()?).unwrap_or(settings.fade_time);
            }
            ("bApplyReverb", "BoolProperty", _) => settings.apply = props::read_bool_value(&tag)?,
            _ => {}
        }
        r.seek(end)?;
    }
    Ok(settings)
}

fn read_map_music(pkg: &Package, map_info: ObjectRef, data: &[u8]) -> Result<Option<String>> {
    let ObjectRef::Export(index) = map_info else {
        return Ok(None);
    };
    let Some(export) = pkg.exports.get(index as usize) else {
        return Ok(None);
    };
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        let end = payload_end(&r, &tag)?;
        if tag.name == "MapMusicInfo" && tag.is_type("ObjectProperty") && tag.size == 4 {
            let reference = ObjectRef::from_raw(r.read_i32()?);
            return Ok((reference != ObjectRef::Null).then(|| object_name(pkg, reference)));
        }
        r.seek(end)?;
    }
    Ok(None)
}

fn read_world_settings(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(IrWorldSettings, Option<IrReverbSettings>)> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;
    let mut settings = IrWorldSettings::default();
    let mut reverb = None;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        let end = payload_end(&r, &tag)?;
        match (tag.name.as_str(), tag.type_name.as_str(), tag.size) {
            ("KillZ", "FloatProperty", 4) => settings.kill_z = finite(r.read_f32()?),
            ("MyMapInfo", "ObjectProperty", 4) => {
                let reference = ObjectRef::from_raw(r.read_i32()?);
                match read_map_music(pkg, reference, data) {
                    Ok(music) => settings.music = music,
                    Err(error) => tracing::warn!(%error, "could not read UE3 map music"),
                }
            }
            ("DefaultReverbSettings", "StructProperty", _)
                if tag.struct_name.as_deref() == Some("ReverbSettings") =>
            {
                match read_reverb(pkg, r.read_bytes(tag.size as usize)?) {
                    Ok(settings) => reverb = Some(settings),
                    Err(error) => {
                        tracing::warn!(%error, "could not read UE3 world reverb settings")
                    }
                }
            }
            _ => {}
        }
        r.seek(end)?;
    }
    Ok((settings, reverb))
}

fn teleport_trigger(
    pkg: &Package,
    component: &ExportEntry,
    data: &[u8],
    mut dimensions: [f32; 2],
) -> Result<[f32; 2]> {
    let mut r = export_reader(pkg, component, data)?;
    skip_component_prefix_ue3(&mut r)?;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        let end = payload_end(&r, &tag)?;
        if tag.is_type("FloatProperty") && tag.size == 4 {
            match tag.name.as_str() {
                "CollisionRadius" => dimensions[0] = r.read_f32()?,
                "CollisionHeight" => dimensions[1] = r.read_f32()?,
                _ => {}
            }
        }
        r.seek(end)?;
    }
    Ok(dimensions)
}

fn read_map_actor(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    id: u32,
    class: String,
) -> Result<IrMapActor> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;
    let mut post_process = class
        .eq_ignore_ascii_case("PostProcessVolume")
        .then(crate::ir::level::IrPostProcess::default);
    let mut reverb = class
        .eq_ignore_ascii_case("ReverbVolume")
        .then(crate::ir::level::IrReverbVolume::default);
    let mut actor = IrMapActor {
        id,
        name: export.object_name.clone(),
        class,
        location: [0.0; 3],
        rotation: [0; 3],
        tag: None,
        weapon: None,
        url: None,
        teleport_changes_yaw: None,
        teleport_trigger: None,
        pickup_respawn_time: None,
        pickup_delayed_spawn: None,
        lift: None,
        base: None,
        lift_motion: None,
        decal: None,
        particle_system: None,
        particle_template_ref: None,
        particle_materials: Vec::new(),
        particle_lods: Vec::new(),
        particle_settings: None,
        particle_emitter_count: None,
        particle_scale: None,
        particle_auto_activate: None,
        particle_parameters: Vec::new(),
        lens_flare_component: None,
        lens_flare: None,
        lens_flare_hidden: false,
        brush: None,
        post_process: None,
        reverb: None,
        brush_faces: Vec::new(),
    };
    let class = actor.class.to_ascii_lowercase();
    // Cylinder defaults in PC UT3, from UTTeleporterBase and Engine.Teleporter.
    actor.teleport_trigger = match class.as_str() {
        "utteleporter" => Some([50.0, 30.0]),
        "teleporter" => Some([40.0, 80.0]),
        _ => None,
    };
    let teleporter = actor.teleport_trigger.is_some();
    let pickup = class.contains("pickup") || class.starts_with("utammo_");
    let mut pivot = [0.0; 3];
    let mut scale = 1.0;
    let mut scale3d = [1.0; 3];
    let mut collision_enabled = true;
    let mut decal_component = ObjectRef::Null;
    let mut emitter_component = ObjectRef::Null;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            if tag.name == "bHidden" && class == "lensflaresource" {
                actor.lens_flare_hidden = props::read_bool_value(&tag)?;
            }
            if is_blocking_collision_flag(&tag.name) {
                collision_enabled &= props::read_bool_value(&tag)?;
            }
            if teleporter && tag.name == "bChangesYaw" {
                actor.teleport_changes_yaw = Some(props::read_bool_value(&tag)?);
            }
            if pickup && tag.name == "bDelayedSpawn" {
                actor.pickup_delayed_spawn = Some(props::read_bool_value(&tag)?);
            }
            if tag.name == "bEnabled" {
                if let Some(settings) = post_process.as_mut() {
                    settings.enabled = Some(props::read_bool_value(&tag)?);
                }
                if let Some(volume) = reverb.as_mut() {
                    volume.enabled = props::read_bool_value(&tag)?;
                }
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        match (tag.name.as_str(), tag.size) {
            ("Priority", 4) if post_process.is_some() => {
                if let Some(settings) = post_process.as_mut() {
                    settings.priority = finite(r.read_f32()?).unwrap_or_default();
                }
            }
            ("Settings", size)
                if size >= 0 && post_process.is_some() && tag.is_type("StructProperty") =>
            {
                if let Some(settings) = post_process.as_mut() {
                    read_post_process(pkg, r.read_bytes(size as usize)?, settings)?;
                }
            }
            ("Priority", 4) if reverb.is_some() && tag.is_type("FloatProperty") => {
                if let Some(volume) = reverb.as_mut() {
                    volume.priority = finite(r.read_f32()?).unwrap_or_default();
                }
            }
            ("Settings", size)
                if reverb.is_some() && tag.struct_name.as_deref() == Some("ReverbSettings") =>
            {
                if let Some(volume) = reverb.as_mut() {
                    volume.settings = read_reverb(pkg, r.read_bytes(size as usize)?)?;
                }
            }
            ("Location", 12) => actor.location = read_vec3(&mut r)?,
            ("Rotation", 12) => actor.rotation = read_rot3(&mut r)?,
            ("PrePivot", 12) => pivot = read_vec3(&mut r)?,
            ("DrawScale", 4) => scale = r.read_f32()?,
            ("DrawScale3D", 12) => scale3d = read_vec3(&mut r)?,
            ("Tag", 8) if tag.is_type("NameProperty") => {
                actor.tag = Some(props::read_fname_value(&mut r, pkg, &tag)?);
            }
            ("CylinderComponent", 4) if teleporter && tag.is_type("ObjectProperty") => {
                if let ObjectRef::Export(index) = ObjectRef::from_raw(r.read_i32()?) {
                    if let Some(component) = pkg.exports.get(index as usize).filter(|component| {
                        component.outer == ObjectRef::Export(id - 1)
                            && export_class_name(pkg, component) == "CylinderComponent"
                    }) {
                        if let Some(defaults) = actor.teleport_trigger {
                            if let Ok(actual) = teleport_trigger(pkg, component, data, defaults) {
                                if actual.iter().all(|value| value.is_finite() && *value > 0.0) {
                                    actor.teleport_trigger = Some(actual);
                                }
                            }
                        }
                    }
                }
            }
            ("RespawnTime", 4) if pickup && tag.is_type("FloatProperty") => {
                actor.pickup_respawn_time = finite(r.read_f32()?).filter(|value| *value >= 0.0);
            }
            ("WeaponPickupClass", 4) if tag.is_type("ObjectProperty") => {
                let reference = ObjectRef::from_raw(r.read_i32()?);
                if reference != ObjectRef::Null {
                    actor.weapon = Some(object_name(pkg, reference));
                }
            }
            ("Decal", 4) if tag.is_type("ObjectProperty") => {
                decal_component = ObjectRef::from_raw(r.read_i32()?);
            }
            ("LensFlareComp", 4) if tag.is_type("ObjectProperty") => {
                let reference = ObjectRef::from_raw(r.read_i32()?);
                actor.lens_flare_component = (!reference.is_null()).then_some(reference);
            }
            ("ParticleSystemComponent", 4) if tag.is_type("ObjectProperty") => {
                emitter_component = ObjectRef::from_raw(r.read_i32()?);
            }
            ("URL", size) if size >= 4 && tag.is_type("StrProperty") => {
                // UE3 actor properties serialize the FString count as int32.
                let mut value = crate::binary::BinaryReader::with_endianness(
                    r.read_bytes(size as usize)?,
                    if pkg.reverse_bytes {
                        Endianness::Big
                    } else {
                        Endianness::Little
                    },
                );
                actor.url = Some(crate::package::primitives::read_fstring_fixed(&mut value)?);
            }
            ("MyLift" | "MyLiftCenter" | "Brush" | "Base", 4) if tag.is_type("ObjectProperty") => {
                if let ObjectRef::Export(index) = ObjectRef::from_raw(r.read_i32()?) {
                    match tag.name.as_str() {
                        "Brush" => actor.brush = Some(index + 1),
                        "Base"
                            if actor.class.eq_ignore_ascii_case("InterpActor")
                                || actor.lens_flare_component.is_some()
                                || actor.class.eq_ignore_ascii_case("LensFlareSource") =>
                        {
                            actor.base = Some(index + 1)
                        }
                        "MyLift" | "MyLiftCenter" => actor.lift = Some(index + 1),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        r.seek(end)?;
    }
    if let ObjectRef::Export(index) = decal_component {
        let component = pkg.exports.get(index as usize).filter(|component| {
            component.outer == ObjectRef::Export(id - 1)
                && export_class_name(pkg, component).eq_ignore_ascii_case("DecalComponent")
        });
        if let Some(component) = component {
            match read_decal(pkg, component, data, &actor) {
                Ok(decal) => actor.decal = decal,
                Err(error) => {
                    tracing::warn!(actor = %actor.name, %error, "could not read UE3 decal")
                }
            }
        }
    }
    if let ObjectRef::Export(index) = emitter_component {
        if let Some(component) = pkg.exports.get(index as usize).filter(|component| {
            component.outer == ObjectRef::Export(id - 1)
                && export_class_name(pkg, component) == "ParticleSystemComponent"
        }) {
            match particle_template(pkg, component, data) {
                Ok((template, auto_activate, parameters)) => {
                    actor.particle_template_ref = template;
                    actor.particle_auto_activate = auto_activate;
                    actor.particle_parameters = parameters;
                    actor.particle_system = template.map(|reference| object_name(pkg, reference));
                    actor.particle_scale = actor
                        .particle_system
                        .as_ref()
                        .and_then(|_| (scale.is_finite() && scale > 0.0).then_some(scale));
                }
                Err(error) => {
                    tracing::warn!(actor = %actor.name, %error, "could not read UE3 particle template")
                }
            }
        }
    }
    if actor.location.iter().any(|value| !value.is_finite()) {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: "non-finite actor location".into(),
        });
    }
    let model = actor
        .brush
        .and_then(|id| pkg.exports.get((id - 1) as usize))
        .filter(|model| {
            (collision_enabled || post_process.is_some() || reverb.is_some())
                && export_class_name(pkg, model) == "Model"
        });
    if let Some(model) = model {
        match read_ue3_model_polys(pkg, model, data) {
            Ok(polys) => {
                let [pitch, yaw, roll] = actor.rotation;
                let axes = rotator_axes(pitch, yaw, roll);
                let mirrored = scale * scale3d.iter().product::<f32>() < 0.0;
                actor.brush_faces = polys
                    .into_iter()
                    .filter_map(|poly| {
                        let mut points: Vec<_> = poly
                            .vertices
                            .into_iter()
                            .map(|point| {
                                let local = std::array::from_fn(|i| {
                                    (point[i] - pivot[i]) * scale * scale3d[i]
                                });
                                let rotated = rotate_by_axes(&axes, local);
                                std::array::from_fn(|i| rotated[i] + actor.location[i])
                            })
                            .collect();
                        if mirrored {
                            points.reverse();
                        }
                        points
                            .iter()
                            .flatten()
                            .all(|value| value.is_finite())
                            .then_some(points)
                    })
                    .collect();
            }
            Err(error) => {
                tracing::warn!(actor = %actor.name, %error, "could not read UE3 brush faces")
            }
        }
    }
    actor.post_process = post_process;
    actor.reverb = reverb;
    Ok(actor)
}

fn particle_template(
    pkg: &Package,
    component: &ExportEntry,
    data: &[u8],
) -> Result<(Option<ObjectRef>, Option<bool>, Vec<crate::ir::level::IrParticleInstanceParameter>)> {
    if component.flags & RF_COMPONENT_TEMPLATE_NAME != 0 {
        return Ok((None, None, Vec::new()));
    }
    let mut r = export_reader(pkg, component, data)?;
    skip_component_prefix_ue3(&mut r)?;
    let mut template = None;
    let mut auto_activate = None;
    let mut parameters = Vec::new();
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.name == "Template" && tag.size == 4 && tag.is_type("ObjectProperty") {
            let reference = ObjectRef::from_raw(r.read_i32()?);
            template = (!reference.is_null()).then_some(reference);
        } else if tag.name == "bAutoActivate" && tag.is_type("BoolProperty") {
            auto_activate = Some(props::read_bool_value(&tag)?);
        } else if tag.name == "InstanceParameters" && tag.is_type("ArrayProperty") && tag.size >= 0 {
            let bytes = r.read_bytes(tag.size as usize)?;
            parameters = super::particle::instance_parameters(pkg, bytes).unwrap_or_default();
        } else {
            props::skip_value(&mut r, &tag)?;
        }
    }
    Ok((template, auto_activate, parameters))
}

fn read_decal(
    pkg: &Package,
    component: &ExportEntry,
    data: &[u8],
    actor: &IrMapActor,
) -> Result<Option<IrDecal>> {
    if component.flags & RF_COMPONENT_TEMPLATE_NAME != 0 {
        return Ok(None);
    }
    let mut r = export_reader(pkg, component, data)?;
    skip_component_prefix_ue3(&mut r)?;
    let mut decal = IrDecal {
        material: String::new(),
        material_ref: ObjectRef::Null,
        material_slot: None,
        location: actor.location,
        rotation: actor.rotation,
        width: 200.0,
        height: 200.0,
        near_plane: 0.0,
        far_plane: 300.0,
        sort_order: 0,
        project_on_bsp: true,
        project_on_static_meshes: true,
        project_on_skeletal_meshes: true,
        project_on_terrain: true,
        project_on_backfaces: false,
        receivers: None,
    };
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            let value = props::read_bool_value(&tag)?;
            match tag.name.as_str() {
                "bProjectOnBSP" => decal.project_on_bsp = value,
                "bProjectOnStaticMeshes" => decal.project_on_static_meshes = value,
                "bProjectOnSkeletalMeshes" => decal.project_on_skeletal_meshes = value,
                "bProjectOnTerrain" => decal.project_on_terrain = value,
                "bProjectOnBackfaces" => decal.project_on_backfaces = value,
                _ => {}
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        match (tag.name.as_str(), tag.size) {
            ("DecalMaterial", 4) if tag.is_type("ObjectProperty") => {
                decal.material_ref = ObjectRef::from_raw(r.read_i32()?);
            }
            ("Width", 4) => decal.width = r.read_f32()?,
            ("Height", 4) => decal.height = r.read_f32()?,
            ("NearPlane", 4) => decal.near_plane = r.read_f32()?,
            ("FarPlane", 4) => decal.far_plane = r.read_f32()?,
            ("SortOrder", 4) => decal.sort_order = r.read_i32()?,
            ("Location", 12) => decal.location = read_vec3(&mut r)?,
            ("Orientation", 12) => decal.rotation = read_rot3(&mut r)?,
            _ => {}
        }
        r.seek(end)?;
    }
    if decal.material_ref.is_null()
        || ![decal.width, decal.height, decal.near_plane, decal.far_plane]
            .into_iter()
            .chain(decal.location)
            .all(f32::is_finite)
        || decal.width <= 0.0
        || decal.height <= 0.0
        || decal.far_plane <= decal.near_plane
    {
        return Ok(None);
    }
    decal.material = object_name(pkg, decal.material_ref);
    // UT3 PC cooked FStaticReceiverData follows the tagged properties.
    if pkg.header.version == 512 && !pkg.reverse_bytes && r.remaining() != 0 {
        decal.receivers = read_decal_receivers(&mut r, pkg);
        if decal.receivers.is_none() {
            tracing::warn!(
                actor = actor.id,
                "could not read cooked UE3 decal receivers"
            );
        }
    }
    Ok(Some(decal))
}

fn read_decal_receivers(r: &mut PkgReader<'_>, pkg: &Package) -> Option<Vec<IrDecalReceiver>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count == 0 {
        return (r.remaining() == 0).then(Vec::new);
    }
    if count > r.remaining() / 28 {
        return None;
    }
    let mut receivers = Vec::with_capacity(count);
    for _ in 0..count {
        let component = u32::try_from(r.read_i32().ok()?).ok()?;
        pkg.exports.get(component.checked_sub(1)? as usize)?;
        let stride = r.read_i32().ok()?;
        let vertex_count = usize::try_from(r.read_i32().ok()?).ok()?;
        if stride != 52 || vertex_count > (u16::MAX as usize + 1).min(r.remaining() / 52) {
            return None;
        }
        let mut positions = Vec::with_capacity(vertex_count);
        let mut normals = Vec::with_capacity(vertex_count);
        let mut uv = Vec::with_capacity(vertex_count);
        for _ in 0..vertex_count {
            let position = read_vec3(r).ok()?;
            r.skip(4).ok()?; // Packed tangent X.
            let normal = [r.read_u8().ok()?, r.read_u8().ok()?, r.read_u8().ok()?];
            r.skip(1).ok()?; // Tangent handedness.
            let texcoord = [r.read_f32().ok()?, r.read_f32().ok()?];
            r.skip(24).ok()?; // Lightmap UV and tangent transform.
            if !position.into_iter().chain(texcoord).all(f32::is_finite) {
                return None;
            }
            positions.push(position);
            normals.push(normal.map(|value| f32::from(value) / 127.5 - 1.0));
            uv.push(texcoord);
        }
        let index_stride = r.read_i32().ok()?;
        let index_count = usize::try_from(r.read_i32().ok()?).ok()?;
        if index_stride != 2 || index_count % 3 != 0 || index_count > r.remaining() / 2 {
            return None;
        }
        let mut triangles = Vec::with_capacity(index_count / 3);
        for _ in 0..index_count / 3 {
            let triangle = [r.read_u16().ok()?, r.read_u16().ok()?, r.read_u16().ok()?];
            if triangle
                .iter()
                .any(|&index| usize::from(index) >= vertex_count)
            {
                return None;
            }
            triangles.push(triangle);
        }
        let triangles_written = r.read_i32().ok()?;
        let lightmap_type = r.read_i32().ok()?;
        if lightmap_type != 0 || usize::try_from(triangles_written).ok()? != triangles.len() {
            return None;
        }
        if !triangles.is_empty() {
            receivers.push(IrDecalReceiver {
                component,
                actor: None,
                positions,
                normals,
                uv,
                triangles,
            });
        }
    }
    (r.remaining() == 0).then_some(receivers)
}

fn resolve_decal_receivers(pkg: &Package, actors: &[IrActor], map_actors: &mut [IrMapActor]) {
    let placements: HashMap<_, _> = actors
        .iter()
        .filter_map(|actor| Some((actor.static_mesh_component?, actor)))
        .collect();
    for decal in map_actors
        .iter_mut()
        .filter_map(|actor| actor.decal.as_mut())
    {
        let Some(receivers) = decal.receivers.as_mut() else {
            continue;
        };
        let projection_axes = rotator_axes(decal.rotation[0], decal.rotation[1], decal.rotation[2]);
        receivers.retain_mut(|receiver| {
            let reference = ObjectRef::Export(receiver.component - 1);
            let (origin, axes, scale, transform_normals) =
                if let Some(actor) = placements.get(&reference) {
                    receiver.actor = actor.source_export;
                    let [pitch, yaw, roll] = actor.rotation;
                    (
                        actor.location,
                        rotator_axes(pitch, yaw, roll),
                        actor.draw_scale3d.map(|v| v * actor.draw_scale),
                        true,
                    )
                } else if export_class_name(pkg, &pkg.exports[(receiver.component - 1) as usize])
                    == "ModelComponent"
                {
                    // BSP receiver positions are expressed in the projector frame with the
                    // horizontal axis inverted. Their packed normals are already world-space.
                    (decal.location, projection_axes, [1.0, -1.0, 1.0], false)
                } else {
                    tracing::warn!(
                        component = receiver.component,
                        "no imported placement for cooked UE3 decal receiver"
                    );
                    return false;
                };
            if scale.iter().any(|&v| v == 0.0 || !v.is_finite()) {
                return false;
            }
            for position in &mut receiver.positions {
                let local = std::array::from_fn(|i| position[i] * scale[i]);
                let world = rotate_by_axes(&axes, local);
                *position = std::array::from_fn(|i| world[i] + origin[i]);
            }
            if transform_normals {
                for normal in &mut receiver.normals {
                    let local = std::array::from_fn(|i| normal[i] / scale[i]);
                    *normal = rotate_by_axes(&axes, local);
                }
            }
            if scale.into_iter().product::<f32>() < 0.0 {
                for triangle in &mut receiver.triangles {
                    triangle.swap(1, 2);
                }
            }
            true
        });
    }
}

fn axes_to_rotator(xa: [f32; 3], ya: [f32; 3], za: [f32; 3]) -> [i32; 3] {
    let pitch = xa[2]
        .atan2((xa[0] * xa[0] + xa[1] * xa[1]).sqrt())
        .to_degrees();
    let yaw = xa[1].atan2(xa[0]).to_degrees();
    let to_rot = |deg: f32| (deg * DEG_TO_ROT).round() as i32;
    let sy = rotator_axes(to_rot(pitch), to_rot(yaw), 0)[1];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let roll = dot(za, sy).atan2(dot(ya, sy)).to_degrees();
    [to_rot(pitch), to_rot(yaw), to_rot(roll)]
}

fn compose_rotators(parent: [i32; 3], child: [i32; 3]) -> [i32; 3] {
    if child == [0, 0, 0] {
        return parent;
    }
    if parent == [0, 0, 0] {
        return child;
    }
    let pa = rotator_axes(parent[0], parent[1], parent[2]);
    let ca = rotator_axes(child[0], child[1], child[2]);
    let combined = ca.map(|row| rotate_by_axes(&pa, row));
    axes_to_rotator(combined[0], combined[1], combined[2])
}

/// Decompose a UE3 row-major `FMatrix` (`LocalToWorld`) into
/// `(location, rotation, scale3d)`. Preserves negative-determinant reflections
/// on `scale3d[2]`.
fn decompose_fmatrix(m: [[f32; 4]; 4]) -> ([f32; 3], [i32; 3], [f32; 3]) {
    let location = [m[3][0], m[3][1], m[3][2]];
    let r0 = [m[0][0], m[0][1], m[0][2]];
    let r1 = [m[1][0], m[1][1], m[1][2]];
    let r2 = [m[2][0], m[2][1], m[2][2]];
    let len = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let sx = len(r0);
    let sy = len(r1);
    let mut sz = len(r2);
    let cross01 = [
        r0[1] * r1[2] - r0[2] * r1[1],
        r0[2] * r1[0] - r0[0] * r1[2],
        r0[0] * r1[1] - r0[1] * r1[0],
    ];
    let det = cross01[0] * r2[0] + cross01[1] * r2[1] + cross01[2] * r2[2];
    if det < 0.0 {
        sz = -sz;
    }
    let norm = |v: [f32; 3], s: f32, fallback: [f32; 3]| {
        if s.abs() > 1e-6 && s.is_finite() {
            [v[0] / s, v[1] / s, v[2] / s]
        } else {
            fallback
        }
    };
    let xa = norm(r0, sx, [1.0, 0.0, 0.0]);
    let ya = norm(r1, sy, [0.0, 1.0, 0.0]);
    let za = norm(r2, sz, [0.0, 0.0, 1.0]);
    let rotation = axes_to_rotator(xa, ya, za);
    let safe_s = |s: f32| {
        if s.is_finite() && s.abs() > 1e-6 {
            s
        } else {
            1.0
        }
    };
    (location, rotation, [safe_s(sx), safe_s(sy), safe_s(sz)])
}

/// Read a cooked console `StaticMeshCollectionActor` (`StaticMeshComponents`) or
/// `StaticLightCollectionActor` (`LightComponents`): after `None`, it serializes
/// `refs.len()` raw 64-byte row-major `FMatrix` entries with no extra count.
fn read_collection_actor(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    array_prop_name: &str,
) -> Result<Vec<(i32, [[f32; 4]; 4])>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;
    let mut refs = Vec::new();
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case(array_prop_name) && tag.is_type("ArrayProperty") {
            refs = props::read_obj_array(&mut r, &tag)?;
        }
        r.seek(end)?;
    }
    let mut out = Vec::with_capacity(refs.len());
    for raw_ref in refs {
        if r.remaining() < 64 {
            return Err(ParseError::InvalidData {
                offset: r.pos(),
                message: format!(
                    "truncated {array_prop_name} FMatrix table: {} bytes remaining",
                    r.remaining()
                ),
            });
        }
        let mut m = [[0.0f32; 4]; 4];
        for row in &mut m {
            for cell in row.iter_mut() {
                *cell = r.read_f32()?;
            }
        }
        if raw_ref != 0 {
            out.push((raw_ref, m));
        }
    }
    Ok(out)
}

fn srgb_byte_to_linear(c: u8) -> f32 {
    let s = c as f32 / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Decode `FColor::DWColor()` (`u32`: `A << 24 | R << 16 | G << 8 | B`, identical
/// value across LE PC and BE PS3/Xbox 360) into linear RGB `[0.0, 1.0]`.
fn fcolor_dw_to_linear_rgb(dw: u32) -> [f32; 3] {
    let r = ((dw >> 16) & 0xff) as u8;
    let g = ((dw >> 8) & 0xff) as u8;
    let b = (dw & 0xff) as u8;
    [
        srgb_byte_to_linear(r),
        srgb_byte_to_linear(g),
        srgb_byte_to_linear(b),
    ]
}

fn light_kind_for_component(class: &str) -> Option<IrLightKind> {
    if class.eq_ignore_ascii_case("PointLightComponent") {
        Some(IrLightKind::Point)
    } else if class.eq_ignore_ascii_case("SpotLightComponent") {
        Some(IrLightKind::Spot)
    } else if class.eq_ignore_ascii_case("DirectionalLightComponent") {
        Some(IrLightKind::Directional)
    } else if class.eq_ignore_ascii_case("SkyLightComponent") {
        Some(IrLightKind::Sky)
    } else {
        None
    }
}

fn is_light_actor_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("PointLight")
        || class.eq_ignore_ascii_case("PointLightMovable")
        || class.eq_ignore_ascii_case("PointLightToggleable")
        || class.eq_ignore_ascii_case("SpotLight")
        || class.eq_ignore_ascii_case("SpotLightMovable")
        || class.eq_ignore_ascii_case("SpotLightToggleable")
        || class.eq_ignore_ascii_case("DirectionalLight")
        || class.eq_ignore_ascii_case("DirectionalLightToggleable")
        || class.eq_ignore_ascii_case("SkyLight")
}

fn read_light_component_props(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    kind: IrLightKind,
) -> Result<LightComponentProps> {
    let mut r = export_reader(pkg, export, data)?;
    skip_component_prefix_ue3(&mut r)?;
    let mut out = LightComponentProps {
        rendering: Default::default(),
        outer: export.outer,
        kind,
        enabled: true,
        color: [1.0, 1.0, 1.0],
        intensity: 1.0,
        radius: 1024.0,
        inner_cone_deg: 0.0,
        outer_cone_deg: 44.0,
        lower_color: None,
        lower_brightness: None,
    };
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            match tag.name.to_ascii_lowercase().as_str() {
                "benabled" => out.enabled = props::read_bool_value(&tag)?,
                "castshadows" => out.rendering.cast_shadows = Some(props::read_bool_value(&tag)?),
                "caststaticshadows" => {
                    out.rendering.cast_static_shadows = Some(props::read_bool_value(&tag)?)
                }
                "castdynamicshadows" => {
                    out.rendering.cast_dynamic_shadows = Some(props::read_bool_value(&tag)?)
                }
                _ => {}
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("Brightness") && tag.size == 4 {
            out.intensity = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("LightColor") && tag.size == 4 {
            out.color = fcolor_dw_to_linear_rgb(r.read_u32()?);
        } else if tag.name.eq_ignore_ascii_case("Radius") && tag.size == 4 {
            out.radius = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("InnerConeAngle") && tag.size == 4 {
            out.inner_cone_deg = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("OuterConeAngle") && tag.size == 4 {
            out.outer_cone_deg = r.read_f32()?;
        } else if tag.name == "FalloffExponent" && tag.is_type("FloatProperty") && tag.size == 4 {
            out.rendering.falloff_exponent = finite(r.read_f32()?).filter(|e| *e >= 0.0);
        } else if tag.name.eq_ignore_ascii_case("LowerColor") && tag.size == 4 {
            out.lower_color = Some(fcolor_dw_to_linear_rgb(r.read_u32()?));
        } else if tag.name.eq_ignore_ascii_case("LowerBrightness") && tag.size == 4 {
            out.lower_brightness = Some(r.read_f32()?);
        }
        r.seek(end)?;
    }
    Ok(out)
}

fn read_ue3_fstring(r: &mut PkgReader<'_>) -> Result<String> {
    let offset = r.pos();
    let count = r.read_i32()?;
    if count == 0 {
        return Ok(String::new());
    }
    if count > 0 {
        if count > 1_000_000 {
            return Err(ParseError::InvalidStringLength {
                offset,
                length: count as i64,
            });
        }
        let bytes = r.read_bytes(count as usize)?;
        let text = &bytes[..bytes.len().saturating_sub(1)];
        Ok(String::from_utf8_lossy(text).into_owned())
    } else {
        let units = count.unsigned_abs() as usize;
        if units > 1_000_000 {
            return Err(ParseError::InvalidStringLength {
                offset,
                length: count as i64,
            });
        }
        let byte_len = units * 2;
        let bytes = r.read_bytes(byte_len)?;
        let mut code_units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| match r.endianness() {
                Endianness::Little => u16::from_le_bytes([pair[0], pair[1]]),
                Endianness::Big => u16::from_be_bytes([pair[0], pair[1]]),
            })
            .collect();
        if code_units.last() == Some(&0) {
            code_units.pop();
        }
        Ok(String::from_utf16_lossy(&code_units))
    }
}

fn read_checked_count(r: &mut PkgReader<'_>, max: i32, label: &str) -> Result<usize> {
    let count = r.read_i32()?;
    if count < 0 || count > max {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("implausible {label} count {count}"),
        });
    }
    Ok(count as usize)
}

/// Read world BSP geometry (`Vectors`, `Points`, `Nodes`, `Surfs`, `Verts`) from a
/// UE3 `UModel` export.
pub fn read_ue3_model_polys(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Vec<IrBspPoly>> {
    let mut r = export_reader(pkg, export, data)?;
    props::skip_net_index(&mut r)?;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        props::skip_value(&mut r, &tag)?;
    }
    // FBoxSphereBounds: Origin(3f), BoxExtent(3f), SphereRadius(1f)
    r.skip(28)?;

    let vec_elem = r.read_i32()?;
    if vec_elem != 12 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("unexpected UE3 UModel Vectors element size {vec_elem}"),
        });
    }
    let vec_count = read_checked_count(&mut r, 1_000_000, "UModel Vectors")?;
    let mut vectors = Vec::with_capacity(vec_count);
    for _ in 0..vec_count {
        vectors.push(read_vec3(&mut r)?);
    }

    let pt_elem = r.read_i32()?;
    if pt_elem != 12 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("unexpected UE3 UModel Points element size {pt_elem}"),
        });
    }
    let pt_count = read_checked_count(&mut r, 1_000_000, "UModel Points")?;
    let mut points = Vec::with_capacity(pt_count);
    for _ in 0..pt_count {
        points.push(read_vec3(&mut r)?);
    }

    struct RawNode {
        i_vert_pool: i32,
        i_surf: i32,
        component: u16,
        num_vertices: u8,
    }
    let node_elem = r.read_i32()?;
    if node_elem != 64 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("unsupported UE3 UModel Nodes element size {node_elem} (expected 64)"),
        });
    }
    let node_count = read_checked_count(&mut r, 1_000_000, "UModel Nodes")?;
    let node_tail = (node_elem - 56) as u64;
    let mut nodes = Vec::with_capacity(node_count);
    for _ in 0..node_count {
        r.skip(16)?; // Plane (FPlane)
        let i_vert_pool = r.read_i32()?;
        let i_surf = r.read_i32()?;
        r.skip(4)?; // iVertexIndex
        let component = r.read_u16()?;
        r.skip(22)?; // ComponentNodeIndex, ComponentElementIndex, iBack, iFront, iPlane, iCollisionBound
        let _iz0 = r.read_u8()?;
        let _iz1 = r.read_u8()?;
        let num_vertices = r.read_u8()?;
        let _node_flags = r.read_u8()?;
        r.skip(node_tail)?;
        nodes.push(RawNode {
            i_vert_pool,
            i_surf,
            component,
            num_vertices,
        });
    }

    struct RawSurf {
        material: ObjectRef,
        poly_flags: u32,
        p_base: i32,
        v_normal: i32,
        v_texture_u: i32,
        v_texture_v: i32,
    }
    let _surfs_owner = r.read_i32()?; // TTransArray owner
    let surf_count = read_checked_count(&mut r, 1_000_000, "UModel Surfs")?;
    if r.remaining() < surf_count.saturating_mul(56) {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("truncated UE3 UModel Surfs table ({surf_count} surfs)"),
        });
    }
    let mut surfs = Vec::with_capacity(surf_count);
    for _ in 0..surf_count {
        let material = ObjectRef::from_raw(r.read_i32()?);
        let poly_flags = r.read_u32()?;
        let p_base = r.read_i32()?;
        let v_normal = r.read_i32()?;
        let v_texture_u = r.read_i32()?;
        let v_texture_v = r.read_i32()?;
        r.skip(32)?; // iBrushPoly, Actor, Plane (16), ShadowMapScale, LightingChannels
        surfs.push(RawSurf {
            material,
            poly_flags,
            p_base,
            v_normal,
            v_texture_u,
            v_texture_v,
        });
    }

    let vert_elem = r.read_i32()?;
    if vert_elem != 24 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("unsupported UE3 UModel Verts element size {vert_elem} (expected 24)"),
        });
    }
    let vert_count = read_checked_count(&mut r, 5_000_000, "UModel Verts")?;
    let mut vert_points = Vec::with_capacity(vert_count);
    for _ in 0..vert_count {
        let p_vertex = r.read_i32()?;
        r.skip(4)?; // iSide
        let shadow_uv = [r.read_f32()?, r.read_f32()?];
        r.skip(8)?; // BackfaceShadowTexCoord
        vert_points.push((p_vertex, shadow_uv));
    }

    let mut polys = Vec::with_capacity(nodes.len());
    let lightmaps = pkg
        .exports
        .iter()
        .position(|entry| entry == export)
        .map(|index| lightmap::bsp_bindings(pkg, data, index))
        .unwrap_or_default();
    for (node_index, node) in nodes.into_iter().enumerate() {
        if node.num_vertices < 3 {
            continue;
        }
        let Ok(surf_idx) = usize::try_from(node.i_surf) else {
            continue;
        };
        let Some(surf) = surfs.get(surf_idx) else {
            continue;
        };
        let Ok(vp_start) = usize::try_from(node.i_vert_pool) else {
            continue;
        };
        let Some(vp_end) = vp_start.checked_add(node.num_vertices as usize) else {
            continue;
        };
        if vp_end > vert_points.len() {
            continue;
        }
        let (Some(&base), Some(&normal), Some(&u_vec), Some(&v_vec)) = (
            usize::try_from(surf.p_base)
                .ok()
                .and_then(|i| points.get(i)),
            usize::try_from(surf.v_normal)
                .ok()
                .and_then(|i| vectors.get(i)),
            usize::try_from(surf.v_texture_u)
                .ok()
                .and_then(|i| vectors.get(i)),
            usize::try_from(surf.v_texture_v)
                .ok()
                .and_then(|i| vectors.get(i)),
        ) else {
            continue;
        };
        let mut vertices = Vec::with_capacity(node.num_vertices as usize);
        let mut valid = true;
        let corners = &vert_points[vp_start..vp_end];
        for &(pv, _) in corners {
            if let Some(&pt) = usize::try_from(pv).ok().and_then(|i| points.get(i)) {
                vertices.push(pt);
            } else {
                valid = false;
                break;
            }
        }
        if !valid || vertices.len() < 3 {
            continue;
        }
        let lightmap = u16::try_from(node_index)
            .ok()
            .and_then(|index| lightmaps.get(&index).and_then(Option::as_ref))
            .filter(|binding| {
                binding.component == node.component && binding.material == surf.material
            })
            .and_then(|binding| {
                let lm = binding.lightmap;
                let atlas_uvs: Vec<_> = corners
                    .iter()
                    .map(|&(_, uv)| [0, 1].map(|i| uv[i] * lm.uv_scale[i] + lm.uv_bias[i]))
                    .collect();
                atlas_uvs
                    .iter()
                    .flatten()
                    .all(|v| (-0.001..=1.001).contains(v))
                    .then_some(IrBspLightmap {
                        texture: lm.texture,
                        rgb_scale: lm.rgb_scale,
                        atlas_uvs,
                        directional: lm.directional,
                    })
            });
        polys.push(IrBspPoly {
            vertices,
            normal,
            texture: surf.material,
            poly_flags: surf.poly_flags,
            base,
            u_vec,
            v_vec,
            pan_u: 0.0,
            pan_v: 0.0,
            lightmap,
        });
    }
    Ok(polys)
}

fn find_world_model_ref(pkg: &Package, level_idx: usize, data: &[u8]) -> Option<usize> {
    let level_export = pkg.exports.get(level_idx)?;
    if let Ok(mut r) = export_reader(pkg, level_export, data) {
        let parsed = (|| -> Result<Option<usize>> {
            props::skip_net_index(&mut r)?;
            while let Some(tag) = props::read_tag(&mut r, pkg)? {
                props::skip_value(&mut r, &tag)?;
            }
            let _actors_owner = r.read_i32()?;
            let actor_count = read_checked_count(&mut r, 500_000, "Level actors")?;
            r.skip(actor_count as u64 * 4)?;
            for _ in 0..4 {
                read_ue3_fstring(&mut r)?;
            }
            let op_count = read_checked_count(&mut r, 1024, "Level URL options")?;
            for _ in 0..op_count {
                read_ue3_fstring(&mut r)?;
            }
            let _port = r.read_i32()?;
            let _valid = r.read_i32()?;
            let model_ref = ObjectRef::from_raw(r.read_i32()?);
            if let ObjectRef::Export(i) = model_ref {
                return Ok(Some(i as usize));
            }
            Ok(None)
        })();
        match parsed {
            Ok(Some(idx)) if pkg.exports.get(idx).is_some() => return Some(idx),
            Ok(_) => {
                tracing::debug!(
                    "UE3 Level header did not reference an in-package Model; falling back"
                );
            }
            Err(e) => {
                tracing::debug!(error = %e, "failed to parse UE3 Level header before Model ref; falling back");
            }
        }
    }
    // Fallback: largest Model export owned by PersistentLevel.
    let level_ref = ObjectRef::Export(level_idx as u32);
    pkg.exports
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.outer == level_ref && export_class_name(pkg, e).eq_ignore_ascii_case("Model")
        })
        .max_by_key(|(_, e)| e.serial_size)
        .map(|(i, _)| i)
}

/// Read world BSP polygons from the map's `Level` -> `Model` export.
pub fn read_world_bsp(pkg: &Package, data: &[u8]) -> Result<Vec<IrBspPoly>> {
    let Some(level_idx) = pkg
        .exports
        .iter()
        .position(|e| export_class_name(pkg, e).eq_ignore_ascii_case("Level"))
    else {
        return Ok(Vec::new());
    };
    let Some(model_idx) = find_world_model_ref(pkg, level_idx, data) else {
        return Ok(Vec::new());
    };
    read_ue3_model_polys(pkg, &pkg.exports[model_idx], data)
}

fn read_terrain_export(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Option<Ue3Terrain>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_state_frame_ue3(&mut r, export)?;

    let mut hidden = false;
    let mut location = [0.0f32; 3];
    let mut rotation = [0i32; 3];
    let mut draw_scale = 1.0f32;
    // Verified default DrawScale3D for UT3 ATerrain (observed on WAR-Torlan Terrain [70717]).
    let mut draw_scale3d = [256.0f32, 256.0, 256.0];
    let mut num_vertices_x: usize = 0;
    let mut num_vertices_y: usize = 0;
    let mut layers = Vec::new();

    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            if tag.name.eq_ignore_ascii_case("bHidden") {
                hidden = props::read_bool_value(&tag)?;
            }
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("Location") && tag.size == 12 {
            location = read_vec3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("Rotation") && tag.size == 12 {
            rotation = read_rot3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("DrawScale") && tag.size == 4 {
            draw_scale = r.read_f32()?;
        } else if tag.name.eq_ignore_ascii_case("DrawScale3D") && tag.size == 12 {
            draw_scale3d = read_vec3(&mut r)?;
        } else if tag.name.eq_ignore_ascii_case("NumVerticesX") && tag.size == 4 {
            num_vertices_x = read_checked_count(&mut r, 8192, "NumVerticesX")?;
        } else if tag.name.eq_ignore_ascii_case("NumVerticesY") && tag.size == 4 {
            num_vertices_y = read_checked_count(&mut r, 8192, "NumVerticesY")?;
        } else if tag.name.eq_ignore_ascii_case("Layers") && tag.is_type("ArrayProperty") {
            let count = read_checked_count(&mut r, 64, "Terrain Layers")?;
            for _ in 0..count {
                let mut layer = Ue3TerrainLayer {
                    name: String::new(),
                    setup: None,
                    alpha_map_index: -1,
                    hidden: false,
                };
                while let Some(ltag) = props::read_tag(&mut r, pkg)? {
                    if ltag.is_type("BoolProperty") {
                        if ltag.name.eq_ignore_ascii_case("Hidden") {
                            layer.hidden = props::read_bool_value(&ltag)?;
                        }
                        continue;
                    }
                    let lend = payload_end(&r, &ltag)?;
                    if ltag.name.eq_ignore_ascii_case("Name") && ltag.is_type("StrProperty") {
                        layer.name = read_ue3_fstring(&mut r)?;
                    } else if ltag.name.eq_ignore_ascii_case("Setup") && ltag.size == 4 {
                        let raw = r.read_i32()?;
                        if raw != 0 {
                            layer.setup = Some(ObjectRef::from_raw(raw));
                        }
                    } else if ltag.name.eq_ignore_ascii_case("AlphaMapIndex") && ltag.size == 4 {
                        layer.alpha_map_index = r.read_i32()?;
                    }
                    r.seek(lend)?;
                }
                layers.push(layer);
            }
        }
        r.seek(end)?;
    }

    if hidden || num_vertices_x < 2 || num_vertices_y < 2 {
        return Ok(None);
    }

    let h_count = read_checked_count(&mut r, 4_194_304, "Terrain Heights")?;
    let expected =
        num_vertices_x
            .checked_mul(num_vertices_y)
            .ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: "terrain grid size overflow".into(),
            })?;
    if h_count != expected {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!(
                "terrain height count {h_count} does not match {num_vertices_x}x{num_vertices_y}"
            ),
        });
    }
    let mut heights = Vec::with_capacity(h_count);
    for _ in 0..h_count {
        heights.push(r.read_u16()?);
    }

    let i_count = read_checked_count(&mut r, 4_194_304, "Terrain InfoData")?;
    let info_data = r.read_bytes(i_count)?.to_vec();

    let a_count = read_checked_count(&mut r, 128, "Terrain AlphaMaps")?;
    let mut alpha_maps = Vec::with_capacity(a_count);
    for _ in 0..a_count {
        let len = read_checked_count(&mut r, 4_194_304, "Terrain AlphaMap")?;
        alpha_maps.push(r.read_bytes(len)?.to_vec());
    }

    Ok(Some(Ue3Terrain {
        name: export.object_name.clone(),
        location,
        rotation,
        draw_scale,
        draw_scale3d,
        num_vertices_x,
        num_vertices_y,
        heights,
        info_data,
        alpha_maps,
        layers,
    }))
}

/// Read all visible `Terrain` actors in a UE3 map package.
pub fn read_terrains(pkg: &Package, data: &[u8]) -> Vec<Ue3Terrain> {
    let mut out = Vec::new();
    for export in &pkg.exports {
        if export.object_name.starts_with("Default__") {
            continue;
        }
        if !export_class_name(pkg, export).eq_ignore_ascii_case("Terrain") {
            continue;
        }
        match read_terrain_export(pkg, export, data) {
            Ok(Some(t)) => out.push(t),
            Ok(None) => {}
            Err(e) => {
                tracing::warn!(
                    terrain = %export.object_name,
                    error = %e,
                    "failed to parse UE3 Terrain"
                );
            }
        }
    }
    out
}

/// Extract the first `TerrainMaterial` reference from a `TerrainLayerSetup` export.
pub fn read_terrain_layer_setup(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Option<ObjectRef>> {
    let mut r = export_reader(pkg, export, data)?;
    props::skip_net_index(&mut r)?;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("Materials") && tag.is_type("ArrayProperty") {
            let count = read_checked_count(&mut r, 64, "TerrainLayerSetup Materials")?;
            for _ in 0..count {
                let mut mat_ref = None;
                while let Some(mtag) = props::read_tag(&mut r, pkg)? {
                    if mtag.is_type("BoolProperty") {
                        continue;
                    }
                    let mend = payload_end(&r, &mtag)?;
                    if mtag.name.eq_ignore_ascii_case("Material") && mtag.size == 4 {
                        let raw = r.read_i32()?;
                        if raw != 0 {
                            mat_ref = Some(ObjectRef::from_raw(raw));
                        }
                    }
                    r.seek(mend)?;
                }
                if mat_ref.is_some() {
                    return Ok(mat_ref);
                }
            }
        }
        r.seek(end)?;
    }
    Ok(None)
}

/// Extract `(Material, MappingScale)` from a UE3 `TerrainMaterial` export.
pub fn read_terrain_material(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(Option<ObjectRef>, f32)> {
    let mut r = export_reader(pkg, export, data)?;
    props::skip_net_index(&mut r)?;
    let mut material = None;
    let mut mapping_scale = 4.0f32;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.is_type("BoolProperty") {
            continue;
        }
        let end = payload_end(&r, &tag)?;
        if tag.name.eq_ignore_ascii_case("Material") && tag.size == 4 {
            let raw = r.read_i32()?;
            if raw != 0 {
                material = Some(ObjectRef::from_raw(raw));
            }
        } else if tag.name.eq_ignore_ascii_case("MappingScale") && tag.size == 4 {
            let val = r.read_f32()?;
            if val.is_finite() && val > 0.0 {
                mapping_scale = val;
            }
        }
        r.seek(end)?;
    }
    Ok((material, mapping_scale))
}

fn is_skippable_actor_export(pkg: &Package, export: &ExportEntry) -> Option<String> {
    if export.object_name.starts_with("Default__") {
        return None;
    }
    let class = export_class_name(pkg, export);
    if class.eq_ignore_ascii_case("Class") {
        return None;
    }
    Some(class)
}

fn is_placed_actor_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("StaticMeshActor")
        || class.eq_ignore_ascii_case("InterpActor")
        || class.eq_ignore_ascii_case("KActor")
        || class.eq_ignore_ascii_case("DynamicSMActor")
        || class.eq_ignore_ascii_case("FracturedStaticMeshActor")
}

fn is_collection_actor_class(class: &str) -> bool {
    class.eq_ignore_ascii_case("StaticMeshCollectionActor")
        || class.eq_ignore_ascii_case("StaticLightCollectionActor")
}

fn build_placed_actor(
    name: String,
    class: String,
    base_location: [f32; 3],
    base_rotation: [i32; 3],
    base_draw_scale: f32,
    base_draw_scale3d: [f32; 3],
    comp: &ComponentProps,
) -> Option<IrActor> {
    let mesh_ref = comp.static_mesh.filter(|r| !r.is_null())?;
    let mut actor = IrActor::new(name, class);
    let mut location = base_location;
    if comp.translation != [0.0; 3] {
        let scaled =
            [0, 1, 2].map(|k| comp.translation[k] * base_draw_scale * base_draw_scale3d[k]);
        let axes = rotator_axes(base_rotation[0], base_rotation[1], base_rotation[2]);
        let rotated = rotate_by_axes(&axes, scaled);
        for k in 0..3 {
            location[k] += rotated[k];
        }
    }
    actor.location = location;
    actor.rotation = compose_rotators(base_rotation, comp.rotation);
    // glTF nodes represent TRS without shear, so non-uniform parent scale
    // combined with non-zero component rotation approximates scale along axes.
    actor.draw_scale = base_draw_scale * comp.scale;
    actor.draw_scale3d = [0, 1, 2].map(|k| base_draw_scale3d[k] * comp.scale3d[k]);
    actor.static_mesh = Some(mesh_ref);
    actor.collision_disabled = comp.collision_disabled;
    actor.draw_type = Some(8);
    actor.skins = comp
        .materials
        .iter()
        .enumerate()
        .filter_map(|(slot, &raw)| {
            let obj = ObjectRef::from_raw(raw);
            (!obj.is_null()).then_some((slot as u32, obj))
        })
        .collect();
    Some(actor)
}

fn build_light(
    name: String,
    class: String,
    location: [f32; 3],
    rotation: [i32; 3],
    comp: &LightComponentProps,
) -> IrLight {
    let radius = match comp.kind {
        IrLightKind::Point | IrLightKind::Spot => comp.radius.max(0.0),
        IrLightKind::Directional | IrLightKind::Sky => 0.0,
    };
    IrLight {
        rendering: comp.rendering,
        attachment: None,
        name,
        class,
        kind: comp.kind,
        location,
        rotation,
        color: comp.color,
        intensity: comp.intensity.max(0.0),
        radius,
        inner_cone_deg: comp.inner_cone_deg,
        outer_cone_deg: comp.outer_cone_deg,
        lower_color: comp.lower_color,
        lower_brightness: comp.lower_brightness,
    }
}

fn read_navigation_link(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    id: u32,
    kind: IrNavigationLinkKind,
) -> Option<IrNavigationLink> {
    use super::lifts::{positive_ref, property, reader, value};

    let mut r = reader(pkg, data, export)?;
    let (mut start, mut end) = (None, None);
    let mut reach_flags = 0;
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        let mut field = value(&mut r, &tag)?;
        if tag.name == "Start" && tag.is_type("ObjectProperty") {
            start = positive_ref(&mut field);
        } else if tag.name == "End" && tag.struct_name.as_deref() == Some("NavReference") {
            let mut reference = property(field, "Nav", "ObjectProperty")?;
            end = positive_ref(&mut reference);
        } else if tag.name.eq_ignore_ascii_case("reachFlags")
            && tag.is_type("IntProperty")
            && tag.size == 4
        {
            reach_flags = field.read_u32().ok()?;
        }
    }
    // UE3's ordinary ReachSpec uses bit 3 for R_JUMP.
    if kind == IrNavigationLinkKind::Jump && reach_flags & 0x08 == 0 {
        return None;
    }
    let (start, end) = (start?, end?);
    (start != end).then_some(IrNavigationLink {
        id,
        start,
        end,
        kind,
    })
}

/// Read placed UE3 static-mesh actors, world BSP (`UModel`), and lights from
/// a map package.
pub fn read_level(pkg: &Package, data: &[u8]) -> Result<IrLevel> {
    let mut components: HashMap<i32, ComponentProps> = HashMap::new();
    let mut by_outer: HashMap<usize, i32> = HashMap::new();
    let mut candidate_actors: HashSet<usize> = HashSet::new();

    let mut light_components: HashMap<i32, LightComponentProps> = HashMap::new();
    let mut light_by_outer: HashMap<usize, i32> = HashMap::new();
    let mut candidate_light_actors: HashSet<usize> = HashSet::new();
    let mut map_actors = Vec::new();
    let mut navigation_links = Vec::new();
    let mut height_fog = Vec::new();
    let mut default_reverb = None;
    let mut world_settings = IrWorldSettings::default();
    let level_index = pkg
        .exports
        .iter()
        .position(|e| export_class_name(pkg, e) == "Level");

    for (idx, export) in pkg.exports.iter().enumerate() {
        let class = export_class_name(pkg, export);
        let navigation_kind = match class.as_str() {
            "ReachSpec" => Some(IrNavigationLinkKind::Jump),
            "ForcedReachSpec" => Some(IrNavigationLinkKind::Forced),
            "ProscribedReachSpec" => Some(IrNavigationLinkKind::Proscribed),
            "UTTranslocatorReachSpec" => Some(IrNavigationLinkKind::Translocator),
            _ => None,
        };
        if let Some(link) = navigation_kind
            .and_then(|kind| read_navigation_link(pkg, export, data, idx as u32 + 1, kind))
        {
            navigation_links.push(link);
        }
        if class == "WorldInfo"
            && matches!(export.outer, ObjectRef::Export(i) if Some(i as usize) == level_index)
        {
            match read_world_settings(pkg, export, data) {
                Ok(settings) => (world_settings, default_reverb) = settings,
                Err(error) => tracing::warn!(%error, "could not read UE3 world settings"),
            }
        }
        if class == "HeightFogComponent" && export.flags & RF_COMPONENT_TEMPLATE_NAME == 0 {
            if let ObjectRef::Export(owner) = export.outer {
                if let Some(actor) = pkg
                    .exports
                    .get(owner as usize)
                    .filter(|actor| export_class_name(pkg, actor) == "HeightFog")
                {
                    if let Ok(actor) = read_actor_props(pkg, actor, data) {
                        match read_height_fog(pkg, export, data, actor.location[2]) {
                            Ok(Some(layer)) => height_fog.push(layer),
                            Ok(None) => {}
                            Err(error) => {
                                tracing::warn!(component = %export.object_name, %error, "could not read UE3 height fog")
                            }
                        }
                    }
                }
            }
        }
        if is_map_actor_class(&class)
            && matches!(export.outer, ObjectRef::Export(i)
                if pkg.exports.get(i as usize)
                    .is_some_and(|outer| export_class_name(pkg, outer) == "Level"))
            && !export.object_name.starts_with("Default__")
        {
            match read_map_actor(pkg, export, data, idx as u32 + 1, class.clone()) {
                Ok(actor) => map_actors.push(actor),
                Err(error) => {
                    tracing::warn!(actor = %export.object_name, %error, "could not read UE3 map actor")
                }
            }
        }
        if class.eq_ignore_ascii_case("StaticMeshComponent") {
            if export.flags & RF_COMPONENT_TEMPLATE_NAME != 0 {
                continue;
            }
            match read_component_props(pkg, export, data) {
                Ok(comp) => {
                    if comp.static_mesh.is_none() || comp.hidden_game {
                        continue;
                    }
                    let raw_ref = idx as i32 + 1;
                    if let ObjectRef::Export(outer_idx) = comp.outer {
                        let outer_i = outer_idx as usize;
                        if let Some(outer_exp) = pkg.exports.get(outer_i) {
                            let outer_cls = export_class_name(pkg, outer_exp);
                            if !is_collection_actor_class(&outer_cls)
                                && (is_placed_actor_class(&outer_cls)
                                    || outer_cls.to_ascii_lowercase().ends_with("actor"))
                            {
                                by_outer.entry(outer_i).or_insert(raw_ref);
                                candidate_actors.insert(outer_i);
                            }
                        }
                    }
                    components.insert(raw_ref, comp);
                }
                Err(e) => {
                    tracing::warn!(
                        component = %export.object_name,
                        error = %e,
                        "failed to parse UE3 StaticMeshComponent"
                    );
                }
            }
        } else if let Some(kind) = light_kind_for_component(&class) {
            if export.flags & RF_COMPONENT_TEMPLATE_NAME != 0
                || export.object_name.starts_with("Default__")
            {
                continue;
            }
            match read_light_component_props(pkg, export, data, kind) {
                Ok(comp) => {
                    if !comp.enabled {
                        continue;
                    }
                    let raw_ref = idx as i32 + 1;
                    if let ObjectRef::Export(outer_idx) = comp.outer {
                        let outer_i = outer_idx as usize;
                        if let Some(outer_exp) = pkg.exports.get(outer_i) {
                            let outer_cls = export_class_name(pkg, outer_exp);
                            if !is_collection_actor_class(&outer_cls)
                                && !outer_exp.object_name.starts_with("Default__")
                                && !outer_cls.eq_ignore_ascii_case("Class")
                            {
                                light_by_outer.entry(outer_i).or_insert(raw_ref);
                                candidate_light_actors.insert(outer_i);
                            }
                        }
                    }
                    light_components.insert(raw_ref, comp);
                }
                Err(e) => {
                    tracing::warn!(
                        component = %export.object_name,
                        error = %e,
                        "failed to parse UE3 light component"
                    );
                }
            }
        } else if is_placed_actor_class(&class) {
            candidate_actors.insert(idx);
        } else if is_light_actor_class(&class) {
            candidate_light_actors.insert(idx);
        }
    }

    let mut actor_indices: Vec<usize> = candidate_actors.into_iter().collect();
    actor_indices.sort_unstable();

    let mut actors = Vec::new();
    for idx in actor_indices {
        let Some(export) = pkg.exports.get(idx) else {
            continue;
        };
        let Some(class) = is_skippable_actor_export(pkg, export) else {
            continue;
        };
        let actor_props = match read_actor_props(pkg, export, data) {
            Ok(props) => props,
            Err(e) => {
                tracing::warn!(
                    actor = %export.object_name,
                    class = %class,
                    error = %e,
                    "failed to parse UE3 actor properties"
                );
                continue;
            }
        };
        if actor_props.hidden {
            continue;
        }
        let comp_raw = actor_props
            .component_ref
            .and_then(|r| match r {
                ObjectRef::Export(i) => Some(i as i32 + 1),
                _ => None,
            })
            .or_else(|| by_outer.get(&idx).copied());
        let Some(comp) = comp_raw.and_then(|raw| components.get(&raw)) else {
            continue;
        };
        if let Some(mut actor) = build_placed_actor(
            export.object_name.clone(),
            class,
            actor_props.location,
            actor_props.rotation,
            actor_props.draw_scale,
            actor_props.draw_scale3d,
            comp,
        ) {
            actor.static_mesh_component = comp_raw.map(ObjectRef::from_raw);
            actor.source_export = Some(idx as u32 + 1);
            actor.collision_disabled |= actor_props.collision_disabled;
            actors.push(actor);
        }
    }

    let mut light_indices: Vec<usize> = candidate_light_actors.into_iter().collect();
    light_indices.sort_unstable();
    let mut lights = Vec::new();
    for idx in light_indices {
        let Some(export) = pkg.exports.get(idx) else {
            continue;
        };
        let Some(class) = is_skippable_actor_export(pkg, export) else {
            continue;
        };
        let actor_props = match read_actor_props(pkg, export, data) {
            Ok(props) => props,
            Err(e) => {
                tracing::warn!(
                    light = %export.object_name,
                    class = %class,
                    error = %e,
                    "failed to parse UE3 light actor properties"
                );
                continue;
            }
        };
        if actor_props.hidden {
            continue;
        }
        let comp_raw = actor_props
            .light_component_ref
            .and_then(|r| match r {
                ObjectRef::Export(i) => Some(i as i32 + 1),
                _ => None,
            })
            .or_else(|| light_by_outer.get(&idx).copied());
        let Some(comp) = comp_raw.and_then(|raw| light_components.get(&raw)) else {
            continue;
        };
        if !comp.enabled {
            continue;
        }
        let mut light = build_light(
            export.object_name.clone(),
            class,
            actor_props.location,
            actor_props.rotation,
            comp,
        );
        light.attachment =
            actor_props
                .base
                .map(|base_export| crate::ir::level::IrLightAttachment {
                    source_export: idx as u32 + 1,
                    base_export,
                });
        lights.push(light);
    }

    for export in &pkg.exports {
        if export.object_name.starts_with("Default__") {
            continue;
        }
        let class = export_class_name(pkg, export);
        if class.eq_ignore_ascii_case("StaticMeshCollectionActor") {
            match read_collection_actor(pkg, export, data, "StaticMeshComponents") {
                Ok(entries) => {
                    for (comp_ref, mat) in entries {
                        let Some(comp) = components.get(&comp_ref) else {
                            continue;
                        };
                        let name = usize::try_from(comp_ref - 1)
                            .ok()
                            .and_then(|i| pkg.exports.get(i))
                            .map(|e| e.object_name.clone())
                            .unwrap_or_else(|| export.object_name.clone());
                        let (loc, rot, scale3d) = decompose_fmatrix(mat);
                        if let Some(mut actor) = build_placed_actor(
                            name,
                            "StaticMeshActor".into(),
                            loc,
                            rot,
                            1.0,
                            scale3d,
                            comp,
                        ) {
                            actor.static_mesh_component = Some(ObjectRef::from_raw(comp_ref));
                            actors.push(actor);
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        actor = %export.object_name,
                        error = %e,
                        "failed to parse UE3 StaticMeshCollectionActor"
                    );
                }
            }
        } else if class.eq_ignore_ascii_case("StaticLightCollectionActor") {
            match read_collection_actor(pkg, export, data, "LightComponents") {
                Ok(entries) => {
                    for (comp_ref, mat) in entries {
                        let Some(comp) = light_components.get(&comp_ref) else {
                            continue;
                        };
                        if !comp.enabled {
                            continue;
                        }
                        let name = usize::try_from(comp_ref - 1)
                            .ok()
                            .and_then(|i| pkg.exports.get(i))
                            .map(|e| e.object_name.clone())
                            .unwrap_or_else(|| export.object_name.clone());
                        let light_cls = match comp.kind {
                            IrLightKind::Point => "PointLight",
                            IrLightKind::Spot => "SpotLight",
                            IrLightKind::Directional => "DirectionalLight",
                            IrLightKind::Sky => "SkyLight",
                        };
                        let (loc, rot, _) = decompose_fmatrix(mat);
                        lights.push(build_light(name, light_cls.into(), loc, rot, comp));
                    }
                }
                Err(e) => {
                    tracing::warn!(
                        actor = %export.object_name,
                        error = %e,
                        "failed to parse UE3 StaticLightCollectionActor"
                    );
                }
            }
        }
    }

    let light_bases: std::collections::HashSet<_> = lights
        .iter()
        .filter_map(|light| light.attachment.map(|link| link.base_export))
        .collect();
    for actor in &mut actors {
        if !actor.class.eq_ignore_ascii_case("InterpActor")
            && !actor
                .source_export
                .is_some_and(|id| light_bases.contains(&id))
        {
            actor.source_export = None;
        }
    }

    let bsp = match read_world_bsp(pkg, data) {
        Ok(polys) => polys,
        Err(e) => {
            tracing::warn!(error = %e, "failed to parse UE3 world BSP");
            Vec::new()
        }
    };

    let name = pkg
        .exports
        .iter()
        .find(|e| export_class_name(pkg, e).eq_ignore_ascii_case("World"))
        .map(|e| e.object_name.clone())
        .unwrap_or_else(|| "PersistentLevel".into());

    resolve_decal_receivers(pkg, &actors, &mut map_actors);
    super::lifts::resolve(pkg, data, &mut map_actors);
    Ok(IrLevel {
        name,
        bsp,
        actors,
        lights,
        map_actors,
        height_fog,
        default_reverb,
        world_settings,
        navigation_links,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::{BinaryWriter, Endianness};
    use crate::package::{
        EngineGeneration, ImportEntry, NameTableEntry, PackageHeader, PACKAGE_FILE_TAG,
    };

    fn write_fname(w: &mut BinaryWriter, index: i32) {
        w.write_i32(index);
        w.write_i32(0);
    }

    fn build_synthetic_map(endianness: Endianness, version: i32) -> (Package, Vec<u8>) {
        // Names:
        // 0=None 1=StaticMeshActor 2=StaticMeshComponent 3=ObjectProperty
        // 4=Location 5=StructProperty 6=Vector 7=Rotation 8=Rotator
        // 9=DrawScale 10=FloatProperty 11=StaticMesh 12=Materials 13=ArrayProperty
        let ns: Vec<NameTableEntry> = [
            "None",
            "StaticMeshActor",
            "StaticMeshComponent",
            "ObjectProperty",
            "Location",
            "StructProperty",
            "Vector",
            "Rotation",
            "Rotator",
            "DrawScale",
            "FloatProperty",
            "StaticMesh",
            "Materials",
            "ArrayProperty",
        ]
        .iter()
        .map(|s| NameTableEntry {
            name: (*s).into(),
            ..Default::default()
        })
        .collect();

        // Imports:
        // -1: StaticMeshActor class
        // -2: StaticMeshComponent class
        // -3: Mesh_SM (StaticMesh ref)
        // -4: OverrideMat (MaterialInstanceConstant ref)
        let imports = vec![
            ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "StaticMeshActor".into(),
            },
            ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "StaticMeshComponent".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "StaticMesh".into(),
                outer: ObjectRef::Null,
                object_name: "SM_Box".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "Material".into(),
                outer: ObjectRef::Null,
                object_name: "M_Override".into(),
            },
        ];

        let mut w = BinaryWriter::with_endianness(endianness);

        // Export 0 (ref 1): StaticMeshActor with RF_HasStack
        let actor_off = w.position();
        // FStateFrame (28 bytes): node=-1, state_node=-1, probe_mask=0, latent=0, stack=0, code_off=-1
        w.write_i32(-1);
        w.write_i32(-1);
        w.write_u64(u64::MAX);
        w.write_i32(0);
        w.write_i32(0); // StateStack empty
        w.write_i32(-1); // offset (since node != 0)
        w.write_i32(1); // NetIndex
        write_fname(&mut w, 2); // StaticMeshComponent
        write_fname(&mut w, 3); // ObjectProperty
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(2); // Export 1 (ref 2)
        write_fname(&mut w, 4); // Location
        write_fname(&mut w, 5); // StructProperty
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 6); // Vector
        w.write_f32(100.0);
        w.write_f32(200.0);
        w.write_f32(300.0);
        write_fname(&mut w, 7); // Rotation
        write_fname(&mut w, 5); // StructProperty
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 8); // Rotator
        w.write_i32(0);
        w.write_i32(16384);
        w.write_i32(0);
        write_fname(&mut w, 9); // DrawScale
        write_fname(&mut w, 10); // FloatProperty
        w.write_i32(4);
        w.write_i32(0);
        w.write_f32(2.0);
        write_fname(&mut w, 0); // None
        let actor_len = w.position() - actor_off;

        // Export 1 (ref 2): StaticMeshComponent owned by Export 0
        let comp_off = w.position();
        w.write_i32(0); // TemplateOwnerClass
        w.write_i32(2); // NetIndex
        write_fname(&mut w, 11); // StaticMesh
        write_fname(&mut w, 3); // ObjectProperty
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(-3); // Import 2 (SM_Box)
        write_fname(&mut w, 12); // Materials
        write_fname(&mut w, 13); // ArrayProperty
        w.write_i32(8);
        w.write_i32(0);
        w.write_i32(1); // array count
        w.write_i32(-4); // Import 3 (M_Override)
        write_fname(&mut w, 0); // None
        let comp_len = w.position() - comp_off;

        let data = w.into_bytes();
        let pkg = Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue3,
                version,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: "None".into(),
                package_flags: 0,
                name_count: ns.len() as i32,
                name_offset: 0,
                export_count: 2,
                export_offset: 0,
                import_count: imports.len() as i32,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                soft_object_path_count: 0,
                unversioned: false,
            },
            names: ns,
            imports,
            exports: vec![
                ExportEntry {
                    class: ObjectRef::Import(0),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Null,
                    object_name: "StaticMeshActor_0".into(),
                    flags: RF_HAS_STACK_UE3,
                    serial_size: actor_len as i64,
                    serial_offset: actor_off as i64,
                },
                ExportEntry {
                    class: ObjectRef::Import(1),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Export(0),
                    object_name: "StaticMeshComponent_0".into(),
                    flags: 0,
                    serial_size: comp_len as i64,
                    serial_offset: comp_off as i64,
                },
            ],
            reverse_bytes: endianness == Endianness::Big,
            source_dir: None,
        };
        (pkg, data)
    }

    #[test]
    fn reads_le_and_be_ue3_static_mesh_actors() {
        for (endianness, ver) in [(Endianness::Little, 512), (Endianness::Big, 514)] {
            let (pkg, data) = build_synthetic_map(endianness, ver);
            let level = read_level(&pkg, &data).unwrap();
            assert_eq!(level.actors.len(), 1);
            let actor = &level.actors[0];
            assert_eq!(actor.name, "StaticMeshActor_0");
            assert_eq!(actor.class, "StaticMeshActor");
            assert_eq!(actor.location, [100.0, 200.0, 300.0]);
            assert_eq!(actor.rotation, [0, 16384, 0]);
            assert_eq!(actor.draw_scale, 2.0);
            assert_eq!(actor.static_mesh, Some(ObjectRef::Import(2)));
            assert_eq!(actor.skins, vec![(0, ObjectRef::Import(3))]);
        }
    }

    #[test]
    fn skips_state_stack_node_zero_and_composes_component_transforms() {
        // 0=None 1=StaticMeshActor 2=StaticMeshComponent 3=ObjectProperty
        // 4=Rotation 5=StructProperty 6=Rotator 7=StaticMesh
        // 8=Translation 9=Vector
        let ns: Vec<NameTableEntry> = [
            "None",
            "StaticMeshActor",
            "StaticMeshComponent",
            "ObjectProperty",
            "Rotation",
            "StructProperty",
            "Rotator",
            "StaticMesh",
            "Translation",
            "Vector",
        ]
        .iter()
        .map(|s| NameTableEntry {
            name: (*s).into(),
            ..Default::default()
        })
        .collect();
        let imports = vec![
            ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "StaticMeshActor".into(),
            },
            ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "StaticMeshComponent".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "StaticMesh".into(),
                outer: ObjectRef::Null,
                object_name: "SM_Prop".into(),
            },
        ];
        let mut w = BinaryWriter::new();
        let actor_off = w.position();
        // FStateFrame with node=0 (no code_off) and 1 StateStack entry (12 bytes)
        w.write_i32(0); // node
        w.write_i32(0); // state_node
        w.write_u64(0); // probe_mask
        w.write_i32(0); // latent_action
        w.write_i32(1); // StateStack count = 1
        w.write_bytes(&[0u8; 12]);
        w.write_i32(1); // NetIndex
        write_fname(&mut w, 4); // Rotation: pitch +90 deg (gimbal lock), yaw 16384
        write_fname(&mut w, 5);
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 6);
        w.write_i32(16384);
        w.write_i32(16384);
        w.write_i32(0);
        write_fname(&mut w, 0); // None
        let actor_len = w.position() - actor_off;

        let comp_off = w.position();
        w.write_i32(0); // TemplateOwnerClass
        w.write_i32(2); // NetIndex
        write_fname(&mut w, 7); // StaticMesh
        write_fname(&mut w, 3);
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(-3);
        write_fname(&mut w, 8); // Translation
        write_fname(&mut w, 5);
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 9);
        w.write_f32(10.0);
        w.write_f32(0.0);
        w.write_f32(0.0);
        write_fname(&mut w, 4); // Rotation: +90 deg yaw
        write_fname(&mut w, 5);
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 6);
        w.write_i32(0);
        w.write_i32(16384);
        w.write_i32(0);
        write_fname(&mut w, 0); // None
        let comp_len = w.position() - comp_off;

        let data = w.into_bytes();
        let pkg = Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue3,
                version: 512,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: "None".into(),
                package_flags: 0,
                name_count: ns.len() as i32,
                name_offset: 0,
                export_count: 2,
                export_offset: 0,
                import_count: imports.len() as i32,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                soft_object_path_count: 0,
                unversioned: false,
            },
            names: ns,
            imports,
            exports: vec![
                ExportEntry {
                    class: ObjectRef::Import(0),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Null,
                    object_name: "ActorPitch90".into(),
                    flags: RF_HAS_STACK_UE3,
                    serial_size: actor_len as i64,
                    serial_offset: actor_off as i64,
                },
                ExportEntry {
                    class: ObjectRef::Import(1),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Export(0),
                    object_name: "SMC".into(),
                    flags: 0,
                    serial_size: comp_len as i64,
                    serial_offset: comp_off as i64,
                },
            ],
            reverse_bytes: false,
            source_dir: None,
        };
        let level = read_level(&pkg, &data).unwrap();
        assert_eq!(level.actors.len(), 1);
        let a = &level.actors[0];
        // Parent pitch +90 deg maps local +X=[10,0,0] straight up to world +Z=10.
        assert!((a.location[2] - 10.0).abs() < 1e-3, "loc={:?}", a.location);
        // Combined rotation forward axis matches expected rotator axes (no NaN / wild drift).
        let composed = rotator_axes(a.rotation[0], a.rotation[1], a.rotation[2]);
        let expected_fwd =
            rotate_by_axes(&rotator_axes(16384, 16384, 0), rotator_axes(0, 16384, 0)[0]);
        for k in 0..3 {
            assert!((composed[0][k] - expected_fwd[k]).abs() < 1e-3);
        }
    }

    fn test_pkg(
        endianness: Endianness,
        version: i32,
        ns: Vec<NameTableEntry>,
        imports: Vec<ImportEntry>,
        exports: Vec<ExportEntry>,
    ) -> Package {
        Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue3,
                version,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: "None".into(),
                package_flags: 0,
                name_count: ns.len() as i32,
                name_offset: 0,
                export_count: exports.len() as i32,
                export_offset: 0,
                import_count: imports.len() as i32,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                soft_object_path_count: 0,
                unversioned: false,
            },
            names: ns,
            imports,
            exports,
            reverse_bytes: endianness == Endianness::Big,
            source_dir: None,
        }
    }

    fn write_ue3_fstr(w: &mut BinaryWriter, s: &str) {
        if s.is_empty() {
            w.write_i32(0);
        } else {
            w.write_i32((s.len() + 1) as i32);
            w.write_bytes(s.as_bytes());
            w.write_u8(0);
        }
    }

    #[test]
    fn cascade_resolves_serialized_trail_sources_and_actor_parameters() {
        use crate::ir::level::{IrParticleLod, IrParticleParameterValue, IrParticleTrail};

        let names = [
            "None", "SourceMethod", "ByteProperty", "PET2SRCM_Particle", "PET2SRCM_Actor",
            "SourceName", "NameProperty", "Driver", "SelectionMethod", "EPSSM_Random",
            "Name", "ParamType", "PSPT_Actor", "Actor", "ObjectProperty",
            "PET2SRCM_Default", "SourceOffsetCount", "IntProperty", "SourceOffsetDefaults",
            "ArrayProperty",
        ];
        let name_index = |name| names.iter().position(|&entry| entry == name).unwrap() as i32;
        let name_value = |w: &mut BinaryWriter, name| write_fname(w, name_index(name));
        let property = |w: &mut BinaryWriter, name, kind, size| {
            name_value(w, name);
            name_value(w, kind);
            w.write_i32(size);
            w.write_i32(0);
        };
        let mut pkg = test_pkg(
            Endianness::Little,
            512,
            names.iter().map(|name| NameTableEntry { name: (*name).into(), ..Default::default() }).collect(),
            vec![ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "ParticleModuleTrailSource".into(),
            }],
            vec![ExportEntry {
                class: ObjectRef::Import(0),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "TrailSource".into(),
                flags: 0,
                serial_size: 0,
                serial_offset: 0,
            }],
        );
        for (method, expected, offsets) in [
            ("PET2SRCM_Default", 0, true),
            ("PET2SRCM_Particle", 1, false),
            ("PET2SRCM_Particle", 1, true),
            ("PET2SRCM_Actor", 2, false),
            ("PET2SRCM_Actor", 2, true),
        ] {
            let mut w = BinaryWriter::with_endianness(Endianness::Little);
            w.write_i32(0);
            property(&mut w, "SourceMethod", "ByteProperty", 8);
            name_value(&mut w, method);
            property(&mut w, "SourceName", "NameProperty", 8);
            name_value(&mut w, "Driver");
            property(&mut w, "SelectionMethod", "ByteProperty", 8);
            name_value(&mut w, "EPSSM_Random");
            if offsets {
                property(&mut w, "SourceOffsetCount", "IntProperty", 4);
                w.write_i32(3);
                property(&mut w, "SourceOffsetDefaults", "ArrayProperty", 16);
                w.write_i32(1);
                for coordinate in [40.0, -20.0, 7.0] {
                    w.write_f32(coordinate);
                }
            }
            name_value(&mut w, "None");
            let data = w.into_bytes();
            pkg.exports[0].serial_size = data.len() as i64;
            let mut lod = IrParticleLod {
                trail: Some(IrParticleTrail {
                    max_trail_count: 1,
                    max_particles: 40,
                    tessellation_factor: 1,
                    tessellation_distance: 0.0,
                    tessellation_strength: 25.0,
                    clip_source_segment: false,
                    render_geometry: true,
                }),
                ..Default::default()
            };
            super::super::particle::read_module(&pkg, &data, 0, &mut lod);
            assert!(!lod.requires_template);
            let source = lod.trail_source.unwrap();
            assert_eq!(source.method, expected);
            assert_eq!(source.name, "Driver");
            assert_eq!(source.selection, 0);
            if offsets {
                assert_eq!(source.offset_count, 3);
                assert_eq!(source.offset_defaults, [[40.0, -20.0, 7.0]]);
            } else {
                assert_eq!(source.offset_count, 0);
                assert!(source.offset_defaults.is_empty());
            }
        }

        let mut w = BinaryWriter::with_endianness(Endianness::Little);
        w.write_i32(3);
        for reference in [0, -1, 1] {
            property(&mut w, "Name", "NameProperty", 8);
            name_value(&mut w, "Driver");
            property(&mut w, "ParamType", "ByteProperty", 8);
            name_value(&mut w, "PSPT_Actor");
            property(&mut w, "Actor", "ObjectProperty", 4);
            w.write_i32(reference);
            name_value(&mut w, "None");
        }
        let params = super::super::particle::instance_parameters(&pkg, &w.into_bytes()).unwrap();
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "Driver");
        assert_eq!(params[0].value, IrParticleParameterValue::Actor(1));
    }

    #[test]
    fn reverb_keeps_authored_preset_and_wet_level_with_default_fade() {
        let names = [
            "None",
            "ReverbType",
            "ByteProperty",
            "ReverbPreset",
            "REVERB_StoneCorridor",
            "Volume",
            "FloatProperty",
            "bApplyReverb",
            "BoolProperty",
        ]
        .into_iter()
        .map(|name| NameTableEntry {
            name: name.into(),
            ..Default::default()
        })
        .collect();
        let pkg = test_pkg(Endianness::Little, 684, names, vec![], vec![]);
        let mut writer = BinaryWriter::with_endianness(Endianness::Little);
        write_fname(&mut writer, 1);
        write_fname(&mut writer, 2);
        writer.write_i32(8);
        writer.write_i32(0);
        write_fname(&mut writer, 3);
        write_fname(&mut writer, 4);
        write_fname(&mut writer, 5);
        write_fname(&mut writer, 6);
        writer.write_i32(4);
        writer.write_i32(0);
        writer.write_f32(0.25);
        write_fname(&mut writer, 7);
        write_fname(&mut writer, 8);
        writer.write_i32(0);
        writer.write_i32(0);
        writer.write_u8(0);
        write_fname(&mut writer, 0);

        let settings = read_reverb(&pkg, &writer.into_bytes()).unwrap();
        assert_eq!(settings.preset, "REVERB_StoneCorridor");
        assert_eq!(settings.volume, 0.25);
        assert_eq!(settings.fade_time, 2.0);
        assert!(!settings.apply);
    }

    #[test]
    fn reads_post_process_switches_without_losing_authored_values() {
        for (endianness, version) in [(Endianness::Big, 514), (Endianness::Little, 684)] {
            let names = [
                "None",
                "bEnableBloom",
                "bEnableSceneEffect",
                "BoolProperty",
                "Bloom_Scale",
                "FloatProperty",
            ]
            .into_iter()
            .map(|name| NameTableEntry {
                name: name.into(),
                ..Default::default()
            })
            .collect();
            let pkg = test_pkg(endianness, version, names, vec![], vec![]);
            let mut writer = BinaryWriter::with_endianness(endianness);
            for (name, value) in [(1, 0), (2, 1)] {
                write_fname(&mut writer, name);
                write_fname(&mut writer, 3);
                writer.write_i32(0); // Booleans are stored in the tag.
                writer.write_i32(0);
                if version < 673 {
                    writer.write_i32(value);
                } else {
                    writer.write_u8(value as u8);
                }
            }
            write_fname(&mut writer, 4);
            write_fname(&mut writer, 5);
            writer.write_i32(4);
            writer.write_i32(0);
            writer.write_f32(0.25);
            write_fname(&mut writer, 0);

            let mut settings = crate::ir::level::IrPostProcess::default();
            read_post_process(&pkg, &writer.into_bytes(), &mut settings).unwrap();
            assert_eq!(settings.bloom_enabled, Some(false));
            assert_eq!(settings.scene_enabled, Some(true));
            assert_eq!(settings.bloom, Some(0.25));
            assert_eq!(settings.enabled, None);
        }
    }

    #[test]
    fn reads_ue3_depth_of_field_focus_and_blur_limits() {
        use crate::ir::level::{IrDepthOfFieldFocus, IrPostProcess};

        for (endianness, version) in [(Endianness::Big, 514), (Endianness::Little, 684)] {
            let names = [
                "None",
                "bEnableDOF",
                "BoolProperty",
                "DOF_FocusType",
                "ByteProperty",
                "EDOFType",
                "FOCUS_Position",
                "DOF_FocusPosition",
                "StructProperty",
                "Vector",
                "DOF_MaxFarBlurAmount",
                "FloatProperty",
            ]
            .into_iter()
            .map(|name| NameTableEntry {
                name: name.into(),
                ..Default::default()
            })
            .collect();
            let pkg = test_pkg(endianness, version, names, vec![], vec![]);
            let mut writer = BinaryWriter::with_endianness(endianness);
            fn tag(w: &mut BinaryWriter, name: i32, ty: i32, size: i32) {
                write_fname(w, name);
                write_fname(w, ty);
                w.write_i32(size);
                w.write_i32(0);
            }

            tag(&mut writer, 1, 2, 0);
            if version < 673 {
                writer.write_i32(1);
            } else {
                writer.write_u8(1);
            }
            if version < 633 {
                tag(&mut writer, 3, 4, 1);
                writer.write_u8(1);
            } else {
                tag(&mut writer, 3, 4, 8);
                write_fname(&mut writer, 5);
                write_fname(&mut writer, 6);
            }
            tag(&mut writer, 7, 8, 12);
            write_fname(&mut writer, 9);
            for axis in [125.0, -80.0, 400.0] {
                writer.write_f32(axis);
            }
            tag(&mut writer, 10, 11, 4);
            writer.write_f32(0.35);
            write_fname(&mut writer, 0);
            let mut settings = IrPostProcess::default();
            read_post_process(&pkg, &writer.into_bytes(), &mut settings).unwrap();
            let dof = settings.depth_of_field.unwrap();
            assert_eq!(dof.enabled, Some(true));
            assert_eq!(dof.focus, Some(IrDepthOfFieldFocus::Position));
            assert_eq!(dof.position, Some([125.0, -80.0, 400.0]));
            assert_eq!(dof.max_far_blur, Some(0.35));
            assert_eq!(dof.distance, None);
        }
    }

    #[test]
    fn reads_le_and_be_ue3_world_bsp() {
        for (endianness, ver) in [(Endianness::Little, 512), (Endianness::Big, 514)] {
            // 0=None
            let ns = vec![NameTableEntry {
                name: "None".into(),
                ..Default::default()
            }];
            let imports = vec![
                ImportEntry {
                    class_package: "Core".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "Level".into(),
                },
                ImportEntry {
                    class_package: "Core".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "Model".into(),
                },
            ];
            let mut w = BinaryWriter::with_endianness(endianness);
            // Export 0 (ref 1): Level -> Model ref 2
            let lvl_off = w.position();
            w.write_i32(0); // NetIndex
            write_fname(&mut w, 0); // None
            w.write_i32(1); // TTransArray owner
            w.write_i32(0); // 0 actors
            write_ue3_fstr(&mut w, "unreal");
            write_ue3_fstr(&mut w, "");
            write_ue3_fstr(&mut w, "DM-Test");
            write_ue3_fstr(&mut w, "");
            w.write_i32(0); // 0 URL options
            w.write_i32(7777);
            w.write_i32(1);
            w.write_i32(2); // Model export (1-based)
            let lvl_len = w.position() - lvl_off;

            // Export 1 (ref 2): Model (1 quad)
            let mdl_off = w.position();
            w.write_i32(0); // NetIndex
            write_fname(&mut w, 0); // None
            w.write_bytes(&[0u8; 28]); // FBoxSphereBounds
                                       // Vectors (3): normal +Z, U +X, V +Y
            w.write_i32(12);
            w.write_i32(3);
            for v in [[0.0f32, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]] {
                for c in v {
                    w.write_f32(c);
                }
            }
            // Points (4 corners)
            w.write_i32(12);
            w.write_i32(4);
            for p in [
                [0.0f32, 0.0, 0.0],
                [128.0, 0.0, 0.0],
                [128.0, 128.0, 0.0],
                [0.0, 128.0, 0.0],
            ] {
                for c in p {
                    w.write_f32(c);
                }
            }
            // Nodes (1 node, 64 bytes; NumVertices at byte 54)
            w.write_i32(64);
            w.write_i32(1);
            w.write_bytes(&[0u8; 16]); // Plane
            w.write_i32(0); // iVertPool
            w.write_i32(0); // iSurf
            w.write_bytes(&[0u8; 28]);
            w.write_u8(0);
            w.write_u8(0);
            w.write_u8(4); // NumVertices (byte order identical BE & LE)
            w.write_u8(0);
            w.write_bytes(&[0u8; 8]); // iLeaf[2]
                                      // Surfs (1 surf, 56 bytes)
            w.write_i32(2); // TTransArray owner
            w.write_i32(1); // count
            w.write_i32(0); // Material
            w.write_u32(0x200); // PolyFlags
            w.write_i32(0); // pBase
            w.write_i32(0); // vNormal
            w.write_i32(1); // vTextureU
            w.write_i32(2); // vTextureV
            w.write_bytes(&[0u8; 32]);
            // Verts (4 verts, 24 bytes each)
            w.write_i32(24);
            w.write_i32(4);
            for pv in 0..4 {
                w.write_i32(pv);
                w.write_bytes(&[0u8; 20]);
            }
            let mdl_len = w.position() - mdl_off;

            let data = w.into_bytes();
            let pkg = test_pkg(
                endianness,
                ver,
                ns,
                imports,
                vec![
                    ExportEntry {
                        class: ObjectRef::Import(0),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Null,
                        object_name: "PersistentLevel".into(),
                        flags: 0,
                        serial_size: lvl_len as i64,
                        serial_offset: lvl_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(1),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Export(0),
                        object_name: "Model".into(),
                        flags: 0,
                        serial_size: mdl_len as i64,
                        serial_offset: mdl_off as i64,
                    },
                ],
            );
            let level = read_level(&pkg, &data).unwrap();
            assert_eq!(level.bsp.len(), 1);
            assert_eq!(level.bsp[0].vertices.len(), 4);
            assert_eq!(level.bsp[0].poly_flags, 0x200);
            assert_eq!(level.bsp[0].u_vec, [1.0, 0.0, 0.0]);
        }
    }

    #[test]
    fn reads_le_and_be_ue3_lights_and_filters_disabled() {
        for (endianness, ver) in [(Endianness::Little, 512), (Endianness::Big, 514)] {
            // 0=None 1=SpotLight 2=SpotLightComponent 3=SkyLight 4=SkyLightComponent
            // 5=ObjectProperty 6=LightComponent 7=Location 8=StructProperty 9=Vector
            // 10=Rotation 11=Rotator 12=Brightness 13=FloatProperty 14=LightColor
            // 15=Color 16=Radius 17=InnerConeAngle 18=OuterConeAngle 19=bEnabled 20=BoolProperty
            let ns: Vec<NameTableEntry> = [
                "None",
                "SpotLight",
                "SpotLightComponent",
                "SkyLight",
                "SkyLightComponent",
                "ObjectProperty",
                "LightComponent",
                "Location",
                "StructProperty",
                "Vector",
                "Rotation",
                "Rotator",
                "Brightness",
                "FloatProperty",
                "LightColor",
                "Color",
                "Radius",
                "InnerConeAngle",
                "OuterConeAngle",
                "bEnabled",
                "BoolProperty",
            ]
            .iter()
            .map(|s| NameTableEntry {
                name: (*s).into(),
                ..Default::default()
            })
            .collect();
            let imports = vec![
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "SpotLight".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "SpotLightComponent".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "SkyLight".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "SkyLightComponent".into(),
                },
            ];
            let mut w = BinaryWriter::with_endianness(endianness);
            // Export 0: SpotLight actor
            let spot_off = w.position();
            w.write_i32(1); // NetIndex
            write_fname(&mut w, 6);
            write_fname(&mut w, 5);
            w.write_i32(4);
            w.write_i32(0);
            w.write_i32(2); // SpotLightComponent (ref 2)
            write_fname(&mut w, 7);
            write_fname(&mut w, 8);
            w.write_i32(12);
            w.write_i32(0);
            write_fname(&mut w, 9);
            w.write_f32(100.0);
            w.write_f32(0.0);
            w.write_f32(200.0);
            write_fname(&mut w, 10);
            write_fname(&mut w, 8);
            w.write_i32(12);
            w.write_i32(0);
            write_fname(&mut w, 11);
            w.write_i32(-8192);
            w.write_i32(16384);
            w.write_i32(0);
            write_fname(&mut w, 0);
            let spot_len = w.position() - spot_off;

            // Export 1: SpotLightComponent (pure red in FColor::DWColor 0x00FF0000)
            let sc_off = w.position();
            w.write_i32(0);
            w.write_i32(2);
            write_fname(&mut w, 12);
            write_fname(&mut w, 13);
            w.write_i32(4);
            w.write_i32(0);
            w.write_f32(5.0);
            write_fname(&mut w, 14);
            write_fname(&mut w, 8);
            w.write_i32(4);
            w.write_i32(0);
            write_fname(&mut w, 15);
            w.write_u32(0x00FF_0000); // A=0, R=255, G=0, B=0
            write_fname(&mut w, 16);
            write_fname(&mut w, 13);
            w.write_i32(4);
            w.write_i32(0);
            w.write_f32(2500.0);
            write_fname(&mut w, 17);
            write_fname(&mut w, 13);
            w.write_i32(4);
            w.write_i32(0);
            w.write_f32(10.0);
            write_fname(&mut w, 18);
            write_fname(&mut w, 13);
            w.write_i32(4);
            w.write_i32(0);
            w.write_f32(30.0);
            write_fname(&mut w, 0);
            let sc_len = w.position() - sc_off;

            // Export 2: Disabled SkyLight actor
            let sky_off = w.position();
            w.write_i32(3);
            write_fname(&mut w, 0);
            let sky_len = w.position() - sky_off;

            // Export 3: SkyLightComponent with bEnabled = false
            let skyc_off = w.position();
            w.write_i32(0);
            w.write_i32(4);
            write_fname(&mut w, 19);
            write_fname(&mut w, 20);
            w.write_i32(0);
            w.write_i32(0);
            w.write_i32(0); // false
            write_fname(&mut w, 0);
            let skyc_len = w.position() - skyc_off;

            let data = w.into_bytes();
            let pkg = test_pkg(
                endianness,
                ver,
                ns,
                imports,
                vec![
                    ExportEntry {
                        class: ObjectRef::Import(0),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Null,
                        object_name: "SpotLight_0".into(),
                        flags: 0,
                        serial_size: spot_len as i64,
                        serial_offset: spot_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(1),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Export(0),
                        object_name: "SpotLightComponent_0".into(),
                        flags: 0,
                        serial_size: sc_len as i64,
                        serial_offset: sc_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(2),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Null,
                        object_name: "SkyLight_0".into(),
                        flags: 0,
                        serial_size: sky_len as i64,
                        serial_offset: sky_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(3),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Export(2),
                        object_name: "SkyLightComponent_0".into(),
                        flags: 0,
                        serial_size: skyc_len as i64,
                        serial_offset: skyc_off as i64,
                    },
                ],
            );
            let level = read_level(&pkg, &data).unwrap();
            assert_eq!(level.lights.len(), 1);
            let l = &level.lights[0];
            assert_eq!(l.kind, IrLightKind::Spot);
            assert_eq!(l.intensity, 5.0);
            assert_eq!(l.radius, 2500.0);
            assert_eq!(l.inner_cone_deg, 10.0);
            assert_eq!(l.outer_cone_deg, 30.0);
            assert!((l.color[0] - 1.0).abs() < 1e-5 && l.color[1] < 1e-5 && l.color[2] < 1e-5);
        }
    }

    #[test]
    fn reads_ue3_terrain_defaults_and_layers() {
        // 0=None 1=NumVerticesX 2=NumVerticesY 3=IntProperty 4=Location 5=StructProperty
        // 6=Vector 7=Layers 8=ArrayProperty 9=Name 10=StrProperty 11=Setup
        // 12=ObjectProperty 13=AlphaMapIndex 14=Materials 15=MappingScale 16=FloatProperty
        // 17=Material
        let ns: Vec<NameTableEntry> = [
            "None",
            "NumVerticesX",
            "NumVerticesY",
            "IntProperty",
            "Location",
            "StructProperty",
            "Vector",
            "Layers",
            "ArrayProperty",
            "Name",
            "StrProperty",
            "Setup",
            "ObjectProperty",
            "AlphaMapIndex",
            "Materials",
            "MappingScale",
            "FloatProperty",
            "Material",
        ]
        .iter()
        .map(|s| NameTableEntry {
            name: (*s).into(),
            ..Default::default()
        })
        .collect();
        let imports = vec![
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "Terrain".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "TerrainLayerSetup".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "TerrainMaterial".into(),
            },
            ImportEntry {
                class_package: "Engine".into(),
                class_name: "Material".into(),
                outer: ObjectRef::Null,
                object_name: "M_Rock".into(),
            },
        ];

        let mut w = BinaryWriter::new();
        // Export 0 (ref 1): Terrain (2x2) omitting DrawScale3D -> must default to [256, 256, 256]
        let t_off = w.position();
        w.write_i32(1); // NetIndex
        write_fname(&mut w, 1);
        write_fname(&mut w, 3);
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(2);
        write_fname(&mut w, 2);
        write_fname(&mut w, 3);
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(2);
        write_fname(&mut w, 4);
        write_fname(&mut w, 5);
        w.write_i32(12);
        w.write_i32(0);
        write_fname(&mut w, 6);
        w.write_f32(10.0);
        w.write_f32(20.0);
        w.write_f32(30.0);

        // Layers array payload
        let mut layer_buf = BinaryWriter::new();
        layer_buf.write_i32(1);
        write_fname(&mut layer_buf, 9);
        write_fname(&mut layer_buf, 10);
        let name_bytes = b"Rock\0";
        layer_buf.write_i32(4 + name_bytes.len() as i32);
        layer_buf.write_i32(0);
        layer_buf.write_i32(name_bytes.len() as i32);
        layer_buf.write_bytes(name_bytes);
        write_fname(&mut layer_buf, 11);
        write_fname(&mut layer_buf, 12);
        layer_buf.write_i32(4);
        layer_buf.write_i32(0);
        layer_buf.write_i32(2); // Export 1 (TerrainLayerSetup)
        write_fname(&mut layer_buf, 13);
        write_fname(&mut layer_buf, 3);
        layer_buf.write_i32(4);
        layer_buf.write_i32(0);
        layer_buf.write_i32(0);
        write_fname(&mut layer_buf, 0);
        let lbytes = layer_buf.into_bytes();
        write_fname(&mut w, 7);
        write_fname(&mut w, 8);
        w.write_i32(lbytes.len() as i32);
        w.write_i32(0);
        w.write_bytes(&lbytes);
        write_fname(&mut w, 0); // None
                                // Heights (4 u16), InfoData (4 bytes), AlphaMaps (1 x 4 bytes)
        w.write_i32(4);
        for h in [32768u16, 32896, 32768, 32896] {
            w.write_u16(h);
        }
        w.write_i32(4);
        w.write_bytes(&[0, 1, 2, 0]);
        w.write_i32(1);
        w.write_i32(4);
        w.write_bytes(&[255, 128, 64, 0]);
        let t_len = w.position() - t_off;

        // Export 1 (ref 2): TerrainLayerSetup -> Materials[0].Material = 3
        let ls_off = w.position();
        w.write_i32(2); // NetIndex
        let mut mat_buf = BinaryWriter::new();
        mat_buf.write_i32(1);
        write_fname(&mut mat_buf, 17);
        write_fname(&mut mat_buf, 12);
        mat_buf.write_i32(4);
        mat_buf.write_i32(0);
        mat_buf.write_i32(3); // Export 2 (TerrainMaterial)
        write_fname(&mut mat_buf, 0);
        let mbytes = mat_buf.into_bytes();
        write_fname(&mut w, 14);
        write_fname(&mut w, 8);
        w.write_i32(mbytes.len() as i32);
        w.write_i32(0);
        w.write_bytes(&mbytes);
        write_fname(&mut w, 0);
        let ls_len = w.position() - ls_off;

        // Export 2 (ref 3): TerrainMaterial -> MappingScale = 8.0, Material = -4
        let tm_off = w.position();
        w.write_i32(3); // NetIndex
        write_fname(&mut w, 17);
        write_fname(&mut w, 12);
        w.write_i32(4);
        w.write_i32(0);
        w.write_i32(-4);
        write_fname(&mut w, 15);
        write_fname(&mut w, 16);
        w.write_i32(4);
        w.write_i32(0);
        w.write_f32(8.0);
        write_fname(&mut w, 0);
        let tm_len = w.position() - tm_off;

        let data = w.into_bytes();
        let pkg = test_pkg(
            Endianness::Little,
            512,
            ns,
            imports,
            vec![
                ExportEntry {
                    class: ObjectRef::Import(0),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Null,
                    object_name: "Terrain_0".into(),
                    flags: 0,
                    serial_size: t_len as i64,
                    serial_offset: t_off as i64,
                },
                ExportEntry {
                    class: ObjectRef::Import(1),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Null,
                    object_name: "TLS_Rock".into(),
                    flags: 0,
                    serial_size: ls_len as i64,
                    serial_offset: ls_off as i64,
                },
                ExportEntry {
                    class: ObjectRef::Import(2),
                    super_field: ObjectRef::Null,
                    archetype: ObjectRef::Null,
                    outer: ObjectRef::Null,
                    object_name: "TM_Rock".into(),
                    flags: 0,
                    serial_size: tm_len as i64,
                    serial_offset: tm_off as i64,
                },
            ],
        );

        let terrains = read_terrains(&pkg, &data);
        assert_eq!(terrains.len(), 1);
        let t = &terrains[0];
        assert_eq!(t.draw_scale3d, [256.0, 256.0, 256.0]);
        assert_eq!((t.num_vertices_x, t.num_vertices_y), (2, 2));
        assert_eq!(t.heights, vec![32768, 32896, 32768, 32896]);
        assert_eq!(t.info_data, vec![0, 1, 2, 0]);
        assert_eq!(t.layers.len(), 1);
        assert_eq!(t.layers[0].name, "Rock");
        assert_eq!(t.layers[0].setup, Some(ObjectRef::Export(1)));
        assert_eq!(
            read_terrain_layer_setup(&pkg, &pkg.exports[1], &data).unwrap(),
            Some(ObjectRef::Export(2))
        );
        assert_eq!(
            read_terrain_material(&pkg, &pkg.exports[2], &data).unwrap(),
            (Some(ObjectRef::Import(3)), 8.0)
        );
    }

    #[test]
    fn expands_le_and_be_console_collection_actors_and_mirrors() {
        for (endianness, ver) in [(Endianness::Little, 512), (Endianness::Big, 514)] {
            // 0=None 1=StaticMeshCollectionActor 2=StaticLightCollectionActor
            // 3=StaticMeshComponent 4=PointLightComponent 5=StaticMeshComponents
            // 6=LightComponents 7=ArrayProperty 8=StaticMesh 9=ObjectProperty
            // 10=Scale3D 11=StructProperty 12=Vector 13=Brightness 14=FloatProperty
            let ns: Vec<NameTableEntry> = [
                "None",
                "StaticMeshCollectionActor",
                "StaticLightCollectionActor",
                "StaticMeshComponent",
                "PointLightComponent",
                "StaticMeshComponents",
                "LightComponents",
                "ArrayProperty",
                "StaticMesh",
                "ObjectProperty",
                "Scale3D",
                "StructProperty",
                "Vector",
                "Brightness",
                "FloatProperty",
            ]
            .iter()
            .map(|s| NameTableEntry {
                name: (*s).into(),
                ..Default::default()
            })
            .collect();
            let imports = vec![
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "StaticMeshCollectionActor".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "StaticLightCollectionActor".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "StaticMeshComponent".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "PointLightComponent".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "StaticMesh".into(),
                    outer: ObjectRef::Null,
                    object_name: "SM_Arch".into(),
                },
            ];

            let write_mat = |w: &mut BinaryWriter, m: [[f32; 4]; 4]| {
                for row in m {
                    for v in row {
                        w.write_f32(v);
                    }
                }
            };

            let mut w = BinaryWriter::with_endianness(endianness);
            // Export 0 (ref 1): StaticMeshCollectionActor holding ref 3 (+90 yaw) & ref 3 mirrored (-2 Z scale)
            let sm_col_off = w.position();
            w.write_i32(1);
            write_fname(&mut w, 5); // StaticMeshComponents
            write_fname(&mut w, 7); // ArrayProperty
            w.write_i32(12);
            w.write_i32(0);
            w.write_i32(2);
            w.write_i32(3); // Export 2
            w.write_i32(3); // Export 2
            write_fname(&mut w, 0);
            // Matrix 0: +90 deg yaw (X->Y, Y->-X), scale 1, pos (10,20,30)
            write_mat(
                &mut w,
                [
                    [0.0, 1.0, 0.0, 0.0],
                    [-1.0, 0.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [10.0, 20.0, 30.0, 1.0],
                ],
            );
            // Matrix 1: mirrored Z (-2.0) at pos (40,50,60)
            write_mat(
                &mut w,
                [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, -2.0, 0.0],
                    [40.0, 50.0, 60.0, 1.0],
                ],
            );
            let sm_col_len = w.position() - sm_col_off;

            // Export 1 (ref 2): StaticLightCollectionActor holding ref 4
            let lt_col_off = w.position();
            w.write_i32(2);
            write_fname(&mut w, 6); // LightComponents
            write_fname(&mut w, 7);
            w.write_i32(8);
            w.write_i32(0);
            w.write_i32(1);
            w.write_i32(4); // Export 3
            write_fname(&mut w, 0);
            write_mat(
                &mut w,
                [
                    [10.0, 0.0, 0.0, 0.0],
                    [0.0, 10.0, 0.0, 0.0],
                    [0.0, 0.0, 10.0, 0.0],
                    [400.0, 500.0, 60.0, 1.0],
                ],
            );
            let lt_col_len = w.position() - lt_col_off;

            // Export 2 (ref 3): StaticMeshComponent owned by Export 0 with Scale3D [0.5, 0.5, 0.5]
            let smc_off = w.position();
            w.write_i32(0);
            w.write_i32(3);
            write_fname(&mut w, 8);
            write_fname(&mut w, 9);
            w.write_i32(4);
            w.write_i32(0);
            w.write_i32(-5);
            write_fname(&mut w, 10);
            write_fname(&mut w, 11);
            w.write_i32(12);
            w.write_i32(0);
            write_fname(&mut w, 12);
            w.write_f32(0.5);
            w.write_f32(0.5);
            w.write_f32(0.5);
            write_fname(&mut w, 0);
            let smc_len = w.position() - smc_off;

            // Export 3 (ref 4): PointLightComponent owned by Export 1
            let plc_off = w.position();
            w.write_i32(0);
            w.write_i32(4);
            write_fname(&mut w, 13);
            write_fname(&mut w, 14);
            w.write_i32(4);
            w.write_i32(0);
            w.write_f32(7.5);
            write_fname(&mut w, 0);
            let plc_len = w.position() - plc_off;

            let data = w.into_bytes();
            let pkg = test_pkg(
                endianness,
                ver,
                ns,
                imports,
                vec![
                    ExportEntry {
                        class: ObjectRef::Import(0),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Null,
                        object_name: "StaticMeshCollectionActor_0".into(),
                        flags: 0,
                        serial_size: sm_col_len as i64,
                        serial_offset: sm_col_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(1),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Null,
                        object_name: "StaticLightCollectionActor_0".into(),
                        flags: 0,
                        serial_size: lt_col_len as i64,
                        serial_offset: lt_col_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(2),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Export(0),
                        object_name: "SM_Arch_SMC".into(),
                        flags: 0,
                        serial_size: smc_len as i64,
                        serial_offset: smc_off as i64,
                    },
                    ExportEntry {
                        class: ObjectRef::Import(3),
                        super_field: ObjectRef::Null,
                        archetype: ObjectRef::Null,
                        outer: ObjectRef::Export(1),
                        object_name: "PointLight_0_PLC".into(),
                        flags: 0,
                        serial_size: plc_len as i64,
                        serial_offset: plc_off as i64,
                    },
                ],
            );

            let level = read_level(&pkg, &data).unwrap();
            assert_eq!(level.actors.len(), 2);
            assert_eq!(level.actors[0].name, "SM_Arch_SMC");
            assert_eq!(level.actors[0].location, [10.0, 20.0, 30.0]);
            assert_eq!(level.actors[0].rotation, [0, 16384, 0]);
            assert_eq!(level.actors[0].draw_scale3d, [0.5, 0.5, 0.5]);
            assert_eq!(level.actors[1].location, [40.0, 50.0, 60.0]);
            assert_eq!(level.actors[1].draw_scale3d, [0.5, 0.5, -1.0]);

            assert_eq!(level.lights.len(), 1);
            assert_eq!(level.lights[0].name, "PointLight_0_PLC");
            assert_eq!(level.lights[0].location, [400.0, 500.0, 60.0]);
            assert_eq!(level.lights[0].intensity, 7.5);
        }
    }
}
