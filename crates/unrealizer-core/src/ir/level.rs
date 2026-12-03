//! Level (map) IR: the world BSP as textured polygons plus the placed actors.
//! All positions are Unreal units in Unreal axes; exporters convert.

use std::collections::BTreeMap;

use crate::package::ObjectRef;

/// One BSP node polygon (a convex, planar n-gon) with its surface mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct IrBspPoly {
    /// Polygon corners in drawing order.
    pub vertices: Vec<[f32; 3]>,
    /// Surface normal (`Vectors[vNormal]`).
    pub normal: [f32; 3],
    /// Surface texture (package reference; `Null` when untextured).
    pub texture: ObjectRef,
    pub poly_flags: u32,
    /// Texture mapping: `u = (dot(p - base, u_vec) + pan_u) / USize`.
    pub base: [f32; 3],
    pub u_vec: [f32; 3],
    pub v_vec: [f32; 3],
    pub pan_u: f32,
    pub pan_v: f32,
    /// Atlas UVs and baked lighting coefficients for this UE3 BSP polygon.
    pub lightmap: Option<IrBspLightmap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IrBspLightmap {
    /// Zero-based index of the atlas export in the level package.
    pub texture: usize,
    pub rgb_scale: [f32; 3],
    pub atlas_uvs: Vec<[f32; 2]>,
    pub directional: Option<[IrLightmapCoefficient; 3]>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IrLightmapCoefficient {
    /// Zero-based index of the coefficient's atlas export in the level package.
    pub texture: usize,
    pub rgb_scale: [f32; 3],
}

/// A placed actor and the transform/visual fields converters care about.
#[derive(Debug, Clone, PartialEq)]
pub struct IrActor {
    pub name: String,
    pub class: String,
    /// One-based source export ID for placed movers.
    pub source_export: Option<u32>,
    pub location: [f32; 3],
    /// Pitch, yaw, roll in Unreal rotation units (65536 per turn).
    pub rotation: [i32; 3],
    pub draw_scale: f32,
    /// UE2 `DrawScale3D` (1,1,1 when absent).
    pub draw_scale3d: [f32; 3],
    /// `Mesh` property (UE1 LodMesh / UE2 SkeletalMesh).
    pub mesh: Option<ObjectRef>,
    /// Package whose tables `mesh` indexes when it came from class
    /// defaults in another package; `None` for the level's own package.
    pub mesh_package: Option<String>,
    /// `Brush` model (movers draw their brush; `DrawType` 3).
    pub brush: Option<ObjectRef>,
    /// Brush pivot: model coordinates are relative to it.
    pub pre_pivot: [f32; 3],
    /// UE2 `StaticMesh` property.
    pub static_mesh: Option<ObjectRef>,
    /// UE3 component that owns the placed mesh's native lightmap.
    pub static_mesh_component: Option<ObjectRef>,
    /// Package whose tables `static_mesh` indexes (see `mesh_package`).
    pub static_mesh_package: Option<String>,
    /// `Skin` property, or the first `Skins` entry on UE2.
    pub skin: Option<ObjectRef>,
    /// Package holding `skin` when it came from class defaults in another
    /// package; `None` for the level's own package.
    pub skin_package: Option<String>,
    /// Per-slot material overrides: UE1 `MultiSkins[i]`, UE2 `Skins[i]`
    /// (`(slot, material)`).
    pub skins: Vec<(u32, ObjectRef)>,
    /// Owning packages for entries in `skins` that came from external class defaults.
    pub skin_packages: BTreeMap<u32, String>,
    /// Raw `DrawType` byte (UE1/UE2 `EDrawType`), when set.
    pub draw_type: Option<u8>,
    pub hidden: bool,
    /// A source actor or component explicitly disabled blocking collision.
    pub collision_disabled: bool,
}

impl IrActor {
    pub fn new(name: impl Into<String>, class: impl Into<String>) -> Self {
        IrActor {
            name: name.into(),
            class: class.into(),
            source_export: None,
            location: [0.0; 3],
            rotation: [0; 3],
            draw_scale: 1.0,
            draw_scale3d: [1.0; 3],
            mesh: None,
            mesh_package: None,
            brush: None,
            pre_pivot: [0.0; 3],
            static_mesh: None,
            static_mesh_component: None,
            static_mesh_package: None,
            skin: None,
            skin_package: None,
            skins: Vec::new(),
            skin_packages: BTreeMap::new(),
            draw_type: None,
            hidden: false,
            collision_disabled: false,
        }
    }
}

/// Kind of placed light source in a level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrLightKind {
    Point,
    Spot,
    Directional,
    Sky,
}

/// Object references for a light attached to another placed actor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IrLightAttachment {
    pub source_export: u32,
    pub base_export: u32,
}

/// Render controls explicitly stored on a source light.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct IrLightRendering {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast_shadows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast_static_shadows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cast_dynamic_shadows: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub falloff_exponent: Option<f32>,
}

/// A placed light actor/component in Unreal space.
#[derive(Debug, Clone, PartialEq)]
pub struct IrLight {
    pub rendering: IrLightRendering,
    pub attachment: Option<IrLightAttachment>,
    pub name: String,
    pub class: String,
    pub kind: IrLightKind,
    pub location: [f32; 3],
    /// Pitch, yaw, roll in Unreal rotation units (65536 per turn).
    pub rotation: [i32; 3],
    /// Linear RGB color in `[0.0, 1.0]`.
    pub color: [f32; 3],
    pub intensity: f32,
    /// Attenuation radius in Unreal units (Point/Spot; 0 for Directional/Sky).
    pub radius: f32,
    /// Spot half-angles in degrees.
    pub inner_cone_deg: f32,
    pub outer_cone_deg: f32,
    /// Optional lower-hemisphere color/brightness for SkyLight.
    pub lower_color: Option<[f32; 3]>,
    pub lower_brightness: Option<f32>,
}

/// A placed gameplay or effects actor. References use one-based package export
/// indices so links remain unique when several instances share a base name.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrMapActor {
    pub id: u32,
    pub name: String,
    pub class: String,
    pub location: [f32; 3],
    /// Pitch, yaw, roll in Unreal rotation units (65536 per turn).
    pub rotation: [i32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teleport_changes_yaw: Option<bool>,
    /// Source trigger cylinder radius and half height.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teleport_trigger: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_respawn_time: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pickup_delayed_spawn: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lift: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lift_motion: Option<IrLiftMotion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decal: Option<IrDecal>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub brush: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_process: Option<IrPostProcess>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverb: Option<IrReverbVolume>,
    /// Brush faces in world-space Unreal units, including the actor transform.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub brush_faces: Vec<Vec<[f32; 3]>>,
}

/// UE3 acoustic brush settings. The preset name is retained for native UE
/// import and for consumers that use a different reverb implementation.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrReverbVolume {
    pub priority: f32,
    pub enabled: bool,
    pub settings: IrReverbSettings,
}

impl Default for IrReverbVolume {
    fn default() -> Self {
        Self {
            priority: 0.0,
            enabled: true,
            settings: IrReverbSettings::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrReverbSettings {
    pub preset: String,
    pub apply: bool,
    pub volume: f32,
    pub fade_time: f32,
}

impl Default for IrReverbSettings {
    fn default() -> Self {
        // UT3's ReverbVolume and WorldInfo defaults.
        Self {
            preset: "REVERB_Default".into(),
            apply: true,
            volume: 0.5,
            fade_time: 2.0,
        }
    }
}

/// Authored UE3 post processing inside a brush volume.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct IrPostProcess {
    pub priority: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bloom_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth_of_field: Option<IrDepthOfField>,
    pub bloom: Option<f32>,
    pub desaturation: Option<f32>,
    pub highlights: Option<[f32; 3]>,
    pub midtones: Option<[f32; 3]>,
    pub shadows: Option<[f32; 3]>,
}

/// Overrides present in the volume. Missing fields inherit UE3 defaults.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct IrDepthOfField {
    pub enabled: Option<bool>,
    pub focus: Option<IrDepthOfFieldFocus>,
    pub distance: Option<f32>,
    pub position: Option<[f32; 3]>,
    pub inner_radius: Option<f32>,
    pub falloff_exponent: Option<f32>,
    pub blur_kernel_size: Option<f32>,
    pub max_near_blur: Option<f32>,
    pub max_far_blur: Option<f32>,
    pub blur_color: Option<[f32; 4]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IrDepthOfFieldFocus {
    Distance,
    Position,
}

/// A UE3 height fog plane and the optical parameters of the layer below it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrHeightFog {
    pub height: f32,
    pub density: f32,
    pub start_distance: f32,
    pub extinction_distance: f32,
    pub color: [f32; 3],
    pub brightness: f32,
}

/// A UE3 projector in Unreal world coordinates, before material resolution.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrDecal {
    pub material: String,
    #[serde(skip)]
    pub material_ref: ObjectRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub material_slot: Option<usize>,
    pub location: [f32; 3],
    pub rotation: [i32; 3],
    pub width: f32,
    pub height: f32,
    pub near_plane: f32,
    pub far_plane: f32,
    pub sort_order: i32,
    pub project_on_bsp: bool,
    pub project_on_static_meshes: bool,
    pub project_on_skeletal_meshes: bool,
    pub project_on_terrain: bool,
    pub project_on_backfaces: bool,
}

/// Supported two-stop lift motion, relative to the imported mover transform.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct IrLiftMotion {
    pub displacement: [f32; 3],
    pub duration: f32,
}

/// A level: world geometry, actors, and lights.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IrLevel {
    pub name: String,
    pub bsp: Vec<IrBspPoly>,
    pub actors: Vec<IrActor>,
    pub lights: Vec<IrLight>,
    pub map_actors: Vec<IrMapActor>,
    pub height_fog: Vec<IrHeightFog>,
    pub default_reverb: Option<IrReverbSettings>,
}

/// UE1/UE2 `EPolyFlags` that matter for export.
pub mod poly_flags {
    /// Not drawn (collision/zone-only surfaces).
    pub const INVISIBLE: u32 = 0x0000_0001;
    pub const MASKED: u32 = 0x0000_0002;
    pub const TRANSLUCENT: u32 = 0x0000_0004;
    pub const TWO_SIDED: u32 = 0x0000_0100;
    /// Sky window: drawn as the skybox, not as geometry.
    pub const FAKE_BACKDROP: u32 = 0x0000_0080;
    /// Zone portal: never drawn.
    pub const PORTAL: u32 = 0x0400_0000;
}
