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
    #[serde(skip)]
    pub particle_template_ref: Option<crate::package::ObjectRef>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub particle_materials: Vec<(usize, usize)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_emitter_count: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub particle_lods: Vec<Vec<Option<IrParticleLod>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_settings: Option<IrParticleSettings>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub particle_auto_activate: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub particle_parameters: Vec<IrParticleInstanceParameter>,
    #[serde(skip)]
    pub lens_flare_component: Option<crate::package::ObjectRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lens_flare: Option<IrLensFlare>,
    #[serde(skip)]
    pub(crate) lens_flare_hidden: bool,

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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receivers: Option<Vec<IrDecalReceiver>>,
}

/// Cooked decal geometry. Positions and normals are resolved to UE world space.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrDecalReceiver {
    pub component: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<u32>,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uv: Vec<[f32; 2]>,
    pub triangles: Vec<[u16; 3]>,
}

/// Supported two-stop lift motion, relative to the imported mover transform.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct IrLiftMotion {
    pub displacement: [f32; 3],
    pub duration: f32,
}

/// An authored navigation rule between two one-based actor exports.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrNavigationLink {
    pub id: u32,
    pub start: u32,
    pub end: u32,
    pub kind: IrNavigationLinkKind,
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IrNavigationLinkKind {
    Jump,
    Forced,
    Proscribed,
    Translocator,
}

/// Authored settings for the persistent world.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct IrWorldSettings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kill_z: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music: Option<String>,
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
    pub world_settings: IrWorldSettings,
    pub navigation_links: Vec<IrNavigationLink>,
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

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct IrParticleSettings {
    pub warmup: f32,
    pub lod_distances: Vec<f32>,
    pub lod_check_time: Option<f32>,
    pub direct_lod: bool,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct IrParticleLod {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emitter_name: Option<String>,
    pub material_slot: Option<usize>,
    pub enabled: bool,
    pub local_space: bool,
    pub duration: f32,
    pub duration_low: Option<f32>,
    pub delay: f32,
    pub loops: i32,
    pub sub_uv: [i32; 3],
    pub random_image_time: f32,
    pub screen_alignment: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub axis_lock: Option<u8>,
    pub spawn_rate: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawn_rate_parameter: Option<IrParticleScalarParameter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bursts: Option<Vec<IrParticleBurst>>,
    pub interpolated_bursts: bool,
    pub lifetime: Option<[f32; 2]>,
    pub location: Option<[[f32; 3]; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sphere: Option<IrParticleSphere>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cylinder: Option<IrParticleCylinder>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub point_attractor: Option<IrParticlePointAttractor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collision: Option<IrParticleCollision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beam: Option<IrParticleBeam>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beam_source: Option<IrParticleBeamEndpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beam_target: Option<IrParticleBeamEndpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub beam_noise: Option<IrParticleBeamNoise>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trail: Option<IrParticleTrail>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trail_spawn: Option<IrParticleTrailSpawn>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trail_source: Option<IrParticleTrailSource>,
    pub velocity: Option<[[f32; 3]; 2]>,
    pub acceleration: Option<[[f32; 3]; 2]>,
    pub size: Option<[[f32; 3]; 2]>,
    pub color: Option<[[f32; 3]; 2]>,
    pub alpha: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color_parameter: Option<IrParticleColorParameter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation_rate: Option<[f32; 2]>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sub_uv_index: Vec<IrDistributionKey>,
    pub sub_uv_real_time: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub color_over_life: Vec<IrDistributionKey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alpha_over_life: Vec<IrDistributionKey>,
    pub clamp_alpha_over_life: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub color_scale_over_life: Vec<IrDistributionKey>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alpha_scale_over_life: Vec<IrDistributionKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alpha_scale_over_life_parameter: Option<IrParticleScalarParameter>,
    pub color_scale_emitter_time: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub size_over_life: Vec<IrDistributionKey>,
    pub size_over_life_axes: [Option<bool>; 3],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub size_scale: Vec<IrDistributionKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size_scale_parameter: Option<IrParticleVectorParameter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<usize>,
    /// Effective map material slots in the order of the source mesh sections.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mesh_section_materials: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_alignment: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_rotation: Option<[[f32; 3]; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_rotation_rate: Option<[[f32; 3]; 2]>,
    pub mesh_rotation_inherits_parent: bool,
    pub requires_template: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unsupported_modules: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleSphere {
    pub radius: [f32; 2],
    pub center: [[f32; 3]; 2],
    pub positive: [bool; 3],
    pub negative: [bool; 3],
    pub surface_only: bool,
    pub velocity_scale: Option<[f32; 2]>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleCylinder {
    #[serde(flatten)]
    pub volume: IrParticleSphere,
    pub height: [f32; 2],
    pub height_axis: u8,
    pub radial_velocity: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticlePointAttractor {
    pub position: [[f32; 3]; 2],
    pub range: [f32; 2],
    pub strength: [f32; 2],
    pub strength_by_distance: bool,
    pub affect_base_velocity: bool,
    pub override_velocity: bool,
    pub world_space_position: bool,
    pub positive: [bool; 3],
    pub negative: [bool; 3],
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleCollision {
    pub damping: [[f32; 3]; 2],
    pub rotation_damping: [[f32; 3]; 2],
    pub max_collisions: [f32; 2],
    pub particle_mass: [f32; 2],
    pub delay: [f32; 2],
    pub completion: u8,
    pub direction_scale: f32,
    pub vertical_fudge: f32,
    pub apply_physics: bool,
    pub pawns_do_not_decrement: bool,
    pub only_vertical_normals_decrement: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IrBeamDistribution {
    Range([[f32; 3]; 2]),
    Curve(Vec<IrDistributionKey>),
    VectorUniformCurve(IrVectorUniformCurve),
    VectorParameter { name: String, constant: [f32; 3] },
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrVectorUniformCurve {
    pub keys: Vec<IrCurveKey<[[f32; 3]; 2]>>,
    pub locked_axes: [u8; 2],
    pub mirror_flags: [u8; 3],
    pub use_extremes: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleScalarParameter {
    pub name: String,
    pub constant: f32,
    pub min_input: f32,
    pub max_input: f32,
    pub min_output: f32,
    pub max_output: f32,
    pub mode: u8,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleVectorParameter {
    pub name: String,
    pub constant: [f32; 3],
    pub min_input: [f32; 3],
    pub max_input: [f32; 3],
    pub min_output: [f32; 3],
    pub max_output: [f32; 3],
    pub mode: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleInstanceParameter {
    pub name: String,
    #[serde(flatten)]
    pub value: IrParticleParameterValue,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IrParticleParameterValue {
    Actor(u32),
    Scalar(f32),
    Vector([f32; 3]),
    Color([u8; 4]),
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleColorParameter {
    pub name: String,
    pub default_color: [u8; 4],
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleTrail {
    pub max_trail_count: i32,
    pub max_particles: i32,
    pub tessellation_factor: i32,
    pub tessellation_distance: f32,
    pub tessellation_strength: f32,
    pub clip_source_segment: bool,
    pub render_geometry: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleTrailSource {
    pub method: u8,
    pub name: String,
    pub selection: u8,
    pub strength: [f32; 2],
    pub offset_count: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub offset_defaults: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleTrailSpawn {
    pub distance: [f32; 2],
    pub count: [f32; 2],
    pub min_velocity: f32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleBeam {
    pub method: u8,
    pub texture_tile: i32,
    pub texture_tile_distance: f32,
    pub sheets: i32,
    pub max_beam_count: i32,
    pub speed: f32,
    pub interpolation_points: i32,
    pub always_on: bool,
    pub up_vector_step_size: i32,
    pub distance: IrBeamDistribution,
    pub taper_method: u8,
    pub taper_factor: IrBeamDistribution,
    pub taper_scale: IrBeamDistribution,
    pub render_geometry: bool,
    pub render_direct_line: bool,
    pub render_lines: bool,
    pub render_tessellation: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleBeamEndpoint {
    pub method: u8,
    pub tangent_method: u8,
    pub absolute: bool,
    pub lock_position: bool,
    pub lock_tangent: bool,
    pub lock_strength: bool,
    pub position: IrBeamDistribution,
    pub tangent: IrBeamDistribution,
    pub strength: IrBeamDistribution,
    pub lock_radius: f32,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleBeamNoise {
    pub low_freq_enabled: bool,
    pub frequency: i32,
    pub frequency_low_range: i32,
    pub range: IrBeamDistribution,
    pub range_scale: IrBeamDistribution,
    pub range_scale_emitter_time: bool,
    pub speed: IrBeamDistribution,
    pub smooth: bool,
    pub lock_radius: f32,
    pub lock: bool,
    pub oscillate: bool,
    pub lock_time: f32,
    pub tension: f32,
    pub use_noise_tangents: bool,
    pub tangent_strength: IrBeamDistribution,
    pub tessellation: i32,
    pub target_noise: bool,
    pub frequency_distance: f32,
    pub scale: Option<IrBeamDistribution>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrParticleBurst {
    pub count: i32,
    pub count_low: i32,
    pub time: f32,
}

pub type IrDistributionKey = IrCurveKey<[f32; 3]>;

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrCurveKey<T> {
    pub time: f32,
    pub value: T,
    pub arrive: T,
    pub leave: T,
    pub mode: &'static str,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrLensFlare {
    pub initially_active: bool,
    pub initially_hidden: bool,
    pub color: [f32; 4],
    pub sort_priority: i32,
    pub radius: f32,
    pub cone: [f32; 2],
    pub occlusion: Vec<IrDistributionKey>,
    pub occlusion_half_extent: f32,
    pub elements: Vec<IrLensFlareElement>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct IrLensFlareElement {
    pub ray_distance: f32,
    pub screen_space: bool,
    pub size: [f32; 2],
    pub modulate_source_color: bool,
    pub normalize_radius: bool,
    pub source_distance: bool,
    pub material_slots: Vec<Option<usize>>,
    pub material_index: Vec<IrDistributionKey>,
    pub scale: Vec<IrDistributionKey>,
    pub axis_scale: Vec<IrDistributionKey>,
    pub rotation: Vec<IrDistributionKey>,
    pub offset: Vec<IrDistributionKey>,
    pub color: Vec<IrDistributionKey>,
    pub alpha: Vec<IrDistributionKey>,
    pub distance_scale: Vec<IrDistributionKey>,
    pub distance_color: Vec<IrDistributionKey>,
    pub distance_alpha: Vec<IrDistributionKey>,
}
