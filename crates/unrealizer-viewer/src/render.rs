//! Offscreen wgpu renderer for the viewport.
//!
//! The scene is drawn into our own MSAA colour + depth targets and the
//! resolved texture is handed to egui as an image, so the viewport is an
//! ordinary widget that can live in any panel (the part mixer embeds one too).

use std::sync::Arc;

use eframe::egui_wgpu::{self, wgpu};
use glam::{Mat4, Vec3};
use wgpu::util::DeviceExt;

use crate::anim::Pose;
use crate::camera::OrbitCamera;
use crate::scene::{Scene, ViewImage, ViewMesh};

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SAMPLES: u32 = 4;

/// Viewport shading, matching the Unreal editor's view-mode menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ViewMode {
    #[default]
    Lit,
    Clay,
    Unlit,
    Wireframe,
    LitWireframe,
    Normals,
}

impl ViewMode {
    pub const ALL: [ViewMode; 6] = [
        ViewMode::Lit,
        ViewMode::Clay,
        ViewMode::Unlit,
        ViewMode::LitWireframe,
        ViewMode::Wireframe,
        ViewMode::Normals,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::Lit => "Lit",
            ViewMode::Clay => "Clay (No Texture)",
            ViewMode::Unlit => "Unlit",
            ViewMode::Wireframe => "Wireframe",
            ViewMode::LitWireframe => "Lit Wireframe",
            ViewMode::Normals => "World Normals",
        }
    }

    fn shader_mode(self) -> f32 {
        match self {
            ViewMode::Unlit => 1.0,
            ViewMode::Normals => 2.0,
            ViewMode::Clay => 3.0,
            _ => 0.0,
        }
    }

    fn draws_surface(self) -> bool {
        self != ViewMode::Wireframe
    }

    fn draws_wire(self) -> bool {
        matches!(self, ViewMode::Wireframe | ViewMode::LitWireframe)
    }
}

/// Convert an sRGB byte triple (as chosen in a UI color picker) to linear RGB
/// for the `Rgba8UnormSrgb` swapchain / offscreen target.
pub fn srgb_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|c| {
        let s = c as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    })
}

/// Relative luminance in linear RGB (used to adapt grid and overlay ink).
pub fn linear_luma(rgb: [f32; 3]) -> f32 {
    0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]
}

/// Default sRGB backdrop color shared with `ViewerPrefs::default()`.
pub const DEFAULT_STUDIO_BG_SRGB: [u8; 3] = [126, 132, 142];

pub fn is_light_background(rgb: [f32; 3]) -> bool {
    linear_luma(rgb) > 0.175
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum BackdropPreset {
    #[default]
    StudioGrey,
    LightStudio,
    WarmStudio,
    SlateBlue,
    Charcoal,
    Midnight,
    Custom,
}

impl BackdropPreset {
    pub const ALL: [BackdropPreset; 7] = [
        BackdropPreset::StudioGrey,
        BackdropPreset::LightStudio,
        BackdropPreset::WarmStudio,
        BackdropPreset::SlateBlue,
        BackdropPreset::Charcoal,
        BackdropPreset::Midnight,
        BackdropPreset::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            BackdropPreset::StudioGrey => "Studio Grey (Default)",
            BackdropPreset::LightStudio => "Light Studio",
            BackdropPreset::WarmStudio => "Warm Neutral",
            BackdropPreset::SlateBlue => "Slate Blue",
            BackdropPreset::Charcoal => "Dark Charcoal",
            BackdropPreset::Midnight => "Unreal Black",
            BackdropPreset::Custom => "Custom Color",
        }
    }

    pub fn linear_rgb(self, custom_srgb: [u8; 3]) -> [f32; 3] {
        match self {
            BackdropPreset::StudioGrey => srgb_to_linear(DEFAULT_STUDIO_BG_SRGB),
            BackdropPreset::LightStudio => srgb_to_linear([216, 220, 226]),
            BackdropPreset::WarmStudio => srgb_to_linear([212, 204, 192]),
            BackdropPreset::SlateBlue => srgb_to_linear([74, 90, 114]),
            BackdropPreset::Charcoal => srgb_to_linear([52, 54, 58]),
            BackdropPreset::Midnight => [0.030, 0.032, 0.036],
            BackdropPreset::Custom => srgb_to_linear(custom_srgb),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum LightingPreset {
    #[default]
    StudioBright,
    SoftEven,
    DramaticRim,
    ClassicEditor,
}

impl LightingPreset {
    pub const ALL: [LightingPreset; 4] = [
        LightingPreset::StudioBright,
        LightingPreset::SoftEven,
        LightingPreset::DramaticRim,
        LightingPreset::ClassicEditor,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LightingPreset::StudioBright => "Studio Bright (Default)",
            LightingPreset::SoftEven => "Soft Inspection",
            LightingPreset::DramaticRim => "Dramatic Rim",
            LightingPreset::ClassicEditor => "Classic UE",
        }
    }

    pub fn rig(self) -> Lighting {
        match self {
            LightingPreset::StudioBright => Lighting {
                key_yaw: 0.55,
                key_height: 0.75,
                key_world: None,
                key_color: [1.02, 0.99, 0.95],
                sky: [0.60, 0.63, 0.70],
                ground: [0.34, 0.33, 0.31],
                rim: [0.18, 0.20, 0.24],
                specular: 0.22,
                toon_bands: 0.0,
                headlight: 0.32,
            },
            LightingPreset::SoftEven => Lighting {
                key_yaw: 0.35,
                key_height: 0.50,
                key_world: None,
                key_color: [0.68, 0.68, 0.68],
                sky: [0.76, 0.77, 0.79],
                ground: [0.58, 0.58, 0.58],
                rim: [0.10; 3],
                specular: 0.12,
                toon_bands: 0.0,
                headlight: 0.45,
            },
            LightingPreset::DramaticRim => Lighting {
                key_yaw: 1.25,
                key_height: 0.65,
                key_world: None,
                key_color: [1.20, 1.12, 1.00],
                sky: [0.28, 0.32, 0.40],
                ground: [0.14, 0.13, 0.14],
                rim: [0.42, 0.48, 0.60],
                specular: 0.32,
                toon_bands: 0.0,
                headlight: 0.18,
            },
            LightingPreset::ClassicEditor => Lighting::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    pub mode: ViewMode,
    pub show_grid: bool,
    pub show_bones: bool,
    pub background: [f32; 3],
    pub lighting: Lighting,
    pub exposure: f32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions {
            mode: ViewMode::Lit,
            show_grid: true,
            show_bones: false,
            background: BackdropPreset::default().linear_rgb(DEFAULT_STUDIO_BG_SRGB),
            lighting: LightingPreset::default().rig(),
            exposure: 1.15,
        }
    }
}

/// Lit-mode lighting rig. The default is the editor look; photo mode swaps
/// in its presets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lighting {
    /// Key light: radians around Z from the camera, and its height (added
    /// to the unit camera direction before normalising).
    pub key_yaw: f32,
    pub key_height: f32,
    /// Fixed key direction (towards the light, Unreal space) instead of
    /// following the camera; photo mode aims it at an HDRI's sun.
    pub key_world: Option<Vec3>,
    /// Key colour times intensity.
    pub key_color: [f32; 3],
    /// Hemisphere ambient above and below.
    pub sky: [f32; 3],
    pub ground: [f32; 3],
    /// Fresnel rim colour times intensity.
    pub rim: [f32; 3],
    pub specular: f32,
    /// Cel shading: quantise diffuse into this many bands (0 = smooth).
    pub toon_bands: f32,
    /// Soft fill light along the camera view direction so crevices and
    /// undersides stay readable while orbiting.
    pub headlight: f32,
}

impl Default for Lighting {
    fn default() -> Self {
        Lighting {
            key_yaw: 0.6,
            key_height: 0.9,
            key_world: None,
            key_color: [0.85, 0.8245, 0.782],
            sky: [0.42, 0.45, 0.52],
            ground: [0.18, 0.17, 0.16],
            rim: [0.12; 3],
            specular: 0.18,
            toon_bands: 0.0,
            headlight: 0.0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameUniform {
    view_proj: [f32; 16],
    light_dir: [f32; 4],
    eye: [f32; 4],
    key: [f32; 4],
    sky: [f32; 4],
    ground: [f32; 4],
    rim: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ModelUniform {
    model: [f32; 16],
    normal_matrix: [f32; 16],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MaterialUniform {
    base_color: [f32; 4],
    flags: [f32; 4],
    // x = blend mode (0=opaque, 1=masked, 2=translucent, 3=additive, 4=modulate),
    // y = unlit (0/1), z = alpha_cutoff
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct MeshVertex {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct LineVertex {
    position: [f32; 3],
    color: [f32; 4],
}

struct GpuModel {
    /// Vertex/index buffers, split so each fits `max_buffer_size`. Empty when
    /// the mesh has no drawable triangles.
    parts: Vec<GpuPart>,
    model_bind: wgpu::BindGroup,
    materials: Vec<(wgpu::BindGroup, unrealizer_core::ir::material::BlendMode)>,
    wire: Option<Vec<(wgpu::Buffer, u32)>>,
}

struct GpuPart {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    sections: Vec<(usize, u32, u32)>,
    /// Source vertex of each GPU vertex when the mesh was split; `None` when
    /// the part holds every vertex in order.
    remap: Option<Vec<u32>>,
}

/// CPU side of a [`GpuPart`].
#[derive(Debug, PartialEq)]
struct PartData {
    indices: Vec<u32>,
    sections: Vec<(usize, u32, u32)>,
    remap: Option<Vec<u32>>,
}

struct Targets {
    size: [u32; 2],
    msaa: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolve_texture: wgpu::Texture,
    resolve: wgpu::TextureView,
}

impl Targets {
    fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let make = |label, format, samples, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let attach = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let resolve_texture = make(
            "viewport-color",
            COLOR_FORMAT,
            1,
            attach | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        Targets {
            size,
            msaa: make("viewport-msaa", COLOR_FORMAT, SAMPLES, attach)
                .create_view(&Default::default()),
            depth: make("viewport-depth", DEPTH_FORMAT, SAMPLES, attach)
                .create_view(&Default::default()),
            resolve: resolve_texture.create_view(&Default::default()),
            resolve_texture,
        }
    }
}

/// Largest tile [`ViewportRenderer::capture`] renders in one pass.
const CAPTURE_TILE: u32 = 2048;

/// GPU state for one viewport.
pub struct ViewportRenderer {
    frame_buf: wgpu::Buffer,
    frame_bind: wgpu::BindGroup,
    model_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    mesh_pipeline: wgpu::RenderPipeline,
    translucent_pipeline: wgpu::RenderPipeline,
    additive_pipeline: wgpu::RenderPipeline,
    modulate_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    overlay_pipeline: wgpu::RenderPipeline,
    models: Vec<GpuModel>,
    grid: Option<(wgpu::Buffer, u32, f32, bool)>,
    bones: Option<(wgpu::Buffer, u32)>,
    scene_revision: Option<u64>,
    pose_revision: Option<u64>,
    targets: Option<Targets>,
    texture_id: Option<eframe::egui::TextureId>,
}

impl ViewportRenderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("unrealizer-viewport"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let uniform_entry = |binding, visibility| wgpu::BindGroupLayoutEntry {
            binding,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame"),
            entries: &[uniform_entry(0, vf)],
        });
        let model_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("model"),
            entries: &[uniform_entry(0, vf)],
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let material_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("material"),
            entries: &[
                uniform_entry(0, vf),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                texture_entry(3),
            ],
        });

        let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: std::mem::size_of::<FrameUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let frame_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("frame"),
            layout: &frame_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buf.as_entire_binding(),
            }],
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("base"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let white = upload_image(
            device,
            queue,
            &ViewImage {
                name: "white".into(),
                width: 1,
                height: 1,
                pixels: vec![255; 4],
            },
            wgpu::TextureFormat::Rgba8UnormSrgb,
        );

        let mesh_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("mesh"),
            bind_group_layouts: &[
                Some(&frame_layout),
                Some(&model_layout),
                Some(&material_layout),
            ],
            ..Default::default()
        });
        let line_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("line"),
            bind_group_layouts: &[Some(&frame_layout)],
            ..Default::default()
        });

        let multisample = wgpu::MultisampleState {
            count: SAMPLES,
            ..Default::default()
        };
        let color_target = [Some(wgpu::ColorTargetState {
            format: COLOR_FORMAT,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        })];
        let depth = |write: bool, compare| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare),
            stencil: Default::default(),
            bias: Default::default(),
        };
        // Push filled triangles back a little so wireframe and grid lines
        // drawn on the surface win the depth test (lines can't take a bias).
        let surface_depth = wgpu::DepthStencilState {
            bias: wgpu::DepthBiasState {
                constant: 2,
                slope_scale: 1.5,
                clamp: 0.0,
            },
            ..depth(true, wgpu::CompareFunction::Less)
        };

        let make_mesh_pipeline = |label, blend: wgpu::BlendState, depth_state| {
            let target = [Some(wgpu::ColorTargetState {
                format: COLOR_FORMAT,
                blend: Some(blend),
                write_mask: wgpu::ColorWrites::ALL,
            })];
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&mesh_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_mesh"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<MeshVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: Some(depth_state),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_mesh"),
                    compilation_options: Default::default(),
                    targets: &target,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let mesh_pipeline = make_mesh_pipeline(
            "mesh",
            wgpu::BlendState::ALPHA_BLENDING,
            surface_depth.clone(),
        );
        let alpha_depth = wgpu::DepthStencilState {
            bias: surface_depth.bias,
            ..depth(false, wgpu::CompareFunction::LessEqual)
        };
        let translucent_pipeline = make_mesh_pipeline(
            "mesh-translucent",
            wgpu::BlendState::ALPHA_BLENDING,
            alpha_depth.clone(),
        );
        let additive_pipeline = make_mesh_pipeline(
            "mesh-additive",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::One,
                    dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                    operation: wgpu::BlendOperation::Add,
                },
            },
            alpha_depth.clone(),
        );
        let modulate_pipeline = make_mesh_pipeline(
            "mesh-modulate",
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Dst,
                    dst_factor: wgpu::BlendFactor::Src,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: wgpu::BlendFactor::Zero,
                    dst_factor: wgpu::BlendFactor::One,
                    operation: wgpu::BlendOperation::Add,
                },
            },
            alpha_depth,
        );
        let _ = &color_target;

        let line_pipeline_with = |label, depth_state| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&line_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_line"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<LineVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x4],
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::LineList,
                    ..Default::default()
                },
                depth_stencil: Some(depth_state),
                multisample,
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_line"),
                    compilation_options: Default::default(),
                    targets: &color_target,
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let line_pipeline =
            line_pipeline_with("line", depth(false, wgpu::CompareFunction::LessEqual));
        let overlay_pipeline =
            line_pipeline_with("overlay", depth(false, wgpu::CompareFunction::Always));

        ViewportRenderer {
            frame_buf,
            frame_bind,
            model_layout,
            material_layout,
            sampler,
            white,
            mesh_pipeline,
            translucent_pipeline,
            additive_pipeline,
            modulate_pipeline,
            line_pipeline,
            overlay_pipeline,
            models: Vec::new(),
            grid: None,
            bones: None,
            scene_revision: None,
            pose_revision: None,
            targets: None,
            texture_id: None,
        }
    }

    fn sync_scene(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) {
        if self.scene_revision == Some(scene.revision()) {
            if self.pose_revision != Some(scene.pose_revision()) {
                self.pose_revision = Some(scene.pose_revision());
                self.update_poses(device, queue, scene);
            }
            return;
        }
        self.scene_revision = Some(scene.revision());
        self.pose_revision = Some(scene.pose_revision());
        self.models = scene
            .models()
            .iter()
            .filter(|m| m.visible)
            .map(|m| self.upload_model(device, queue, &m.mesh, m.transform, m.pose.as_deref()))
            .collect();
        self.rebuild_bones(device, scene);
    }

    fn ensure_grid(&mut self, device: &wgpu::Device, scene: &Scene, light_bg: bool) {
        let extent = scene
            .bounds()
            .map(|(lo, hi)| (hi - lo).truncate().length().max(hi.z - lo.z))
            .unwrap_or(500.0);
        let spacing = grid_spacing(extent);
        let needs_rebuild = match &self.grid {
            Some((_, _, prev_spacing, prev_light)) => {
                *prev_spacing != spacing || *prev_light != light_bg
            }
            None => true,
        };
        if needs_rebuild {
            let grid = grid_vertices(spacing, light_bg);
            self.grid = Some((
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("grid"),
                    contents: bytemuck::cast_slice(&grid),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                grid.len() as u32,
                spacing,
                light_bg,
            ));
        }
    }

    fn rebuild_bones(&mut self, device: &wgpu::Device, scene: &Scene) {
        let mut bone_lines = Vec::new();
        for m in scene.models().iter().filter(|m| m.visible) {
            bone_lines.extend(bone_line_vertices(&m.mesh, m.transform, m.pose.as_deref()));
        }
        self.bones = (!bone_lines.is_empty()).then(|| {
            (
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("bones"),
                    contents: bytemuck::cast_slice(&bone_lines),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
                bone_lines.len() as u32,
            )
        });
    }

    /// Animation frame: rewrite vertex data in place, rebuild line overlays.
    fn update_poses(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) {
        let visible = scene.models().iter().filter(|m| m.visible);
        for (gpu, m) in self.models.iter_mut().zip(visible) {
            let vertices = mesh_vertices(&m.mesh, m.pose.as_deref());
            for part in &gpu.parts {
                match &part.remap {
                    None => queue.write_buffer(&part.vertices, 0, bytemuck::cast_slice(&vertices)),
                    Some(remap) => {
                        let picked: Vec<MeshVertex> =
                            remap.iter().map(|&i| vertices[i as usize]).collect();
                        queue.write_buffer(&part.vertices, 0, bytemuck::cast_slice(&picked));
                    }
                }
            }
            gpu.wire = None;
        }
        self.rebuild_bones(device, scene);
    }

    fn sync_wire(&mut self, device: &wgpu::Device, scene: &Scene, mode: ViewMode) {
        if !mode.draws_wire() {
            return;
        }
        let visible = scene.models().iter().filter(|model| model.visible);
        for (gpu, model) in self.models.iter_mut().zip(visible) {
            gpu.wire.get_or_insert_with(|| {
                wire_buffers(device, &model.mesh, model.transform, model.pose.as_deref())
            });
        }
    }

    fn upload_model(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        mesh: &ViewMesh,
        transform: Mat4,
        pose: Option<&Pose>,
    ) -> GpuModel {
        let vertices = mesh_vertices(mesh, pose);
        let vertex_count = vertices.len() as u32;
        // Drop out-of-range triangles rather than fault on a bad reader.
        let mut indices = Vec::with_capacity(mesh.indices.len());
        let mut sections = Vec::new();
        for s in &mesh.sections {
            let start = indices.len() as u32;
            let end = (s.first_index + s.index_count).min(mesh.indices.len() as u32);
            for tri in mesh.indices[s.first_index.min(end) as usize..end as usize].chunks_exact(3) {
                if tri.iter().all(|&i| i < vertex_count) {
                    indices.extend_from_slice(tri);
                }
            }
            sections.push((s.material, start, indices.len() as u32 - start));
        }

        let model_uniform = ModelUniform {
            model: transform.to_cols_array(),
            normal_matrix: transform.inverse().transpose().to_cols_array(),
        };
        let model_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("model"),
            contents: bytemuck::bytes_of(&model_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let model_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("model"),
            layout: &self.model_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: model_buf.as_entire_binding(),
            }],
        });

        let materials = mesh
            .materials
            .iter()
            .map(|m| {
                let view = m.texture.as_ref().map(|img| {
                    upload_image(device, queue, img, wgpu::TextureFormat::Rgba8UnormSrgb)
                });
                let normal = m.normal_map.as_ref().map(|map| {
                    upload_image(device, queue, &map.image, wgpu::TextureFormat::Rgba8Unorm)
                });
                let blend_code = match m.blend_mode {
                    unrealizer_core::ir::material::BlendMode::Opaque => 0.0,
                    unrealizer_core::ir::material::BlendMode::Masked => 1.0,
                    unrealizer_core::ir::material::BlendMode::Translucent => 2.0,
                    unrealizer_core::ir::material::BlendMode::Additive => 3.0,
                    unrealizer_core::ir::material::BlendMode::Modulate => 4.0,
                };
                let uniform = MaterialUniform {
                    base_color: m.base_color,
                    flags: [
                        view.is_some() as u32 as f32,
                        (m.masked
                            || m.blend_mode == unrealizer_core::ir::material::BlendMode::Masked)
                            as u32 as f32,
                        m.one_sided as u32 as f32,
                        m.normal_map.as_ref().map_or(0.0, |map| map.scale),
                    ],
                    params: [blend_code, m.unlit as u32 as f32, m.alpha_cutoff, 0.0],
                };
                let buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("material"),
                    contents: bytemuck::bytes_of(&uniform),
                    usage: wgpu::BufferUsages::UNIFORM,
                });
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("material"),
                    layout: &self.material_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: buf.as_entire_binding(),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::TextureView(
                                view.as_ref().unwrap_or(&self.white),
                            ),
                        },
                        wgpu::BindGroupEntry {
                            binding: 2,
                            resource: wgpu::BindingResource::Sampler(&self.sampler),
                        },
                        wgpu::BindGroupEntry {
                            binding: 3,
                            resource: wgpu::BindingResource::TextureView(
                                normal.as_ref().unwrap_or(&self.white),
                            ),
                        },
                    ],
                });
                (bind, m.blend_mode)
            })
            .collect();

        let parts = split_parts(
            vertices.len(),
            indices,
            sections,
            device.limits().max_buffer_size,
        )
        .into_iter()
        .map(|part| {
            let picked: Vec<MeshVertex>;
            let part_vertices = match &part.remap {
                None => &vertices,
                Some(remap) => {
                    picked = remap.iter().map(|&i| vertices[i as usize]).collect();
                    &picked
                }
            };
            GpuPart {
                vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("vertices"),
                    contents: bytemuck::cast_slice(part_vertices),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                }),
                indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("indices"),
                    contents: bytemuck::cast_slice(&part.indices),
                    usage: wgpu::BufferUsages::INDEX,
                }),
                sections: part.sections,
                remap: part.remap,
            }
        })
        .collect();
        GpuModel {
            parts,
            model_bind,
            materials,
            wire: None,
        }
    }

    fn ensure_targets(&mut self, device: &wgpu::Device, size: [u32; 2]) -> bool {
        if self.targets.as_ref().is_some_and(|t| t.size == size) {
            return false;
        }
        self.targets = Some(Targets::new(device, size));
        true
    }

    /// Render the scene and return the egui texture showing it.
    pub fn render(
        &mut self,
        state: &egui_wgpu::RenderState,
        scene: &Scene,
        camera: &OrbitCamera,
        options: &RenderOptions,
        size: [u32; 2],
    ) -> eframe::egui::TextureId {
        let device = &state.device;
        let queue = &state.queue;
        let size = [size[0].clamp(1, 8192), size[1].clamp(1, 8192)];
        self.sync_scene(device, queue, scene);
        self.sync_wire(device, scene, options.mode);
        self.ensure_grid(device, scene, is_light_background(options.background));
        let resized = self.ensure_targets(device, size);

        let aspect = size[0] as f32 / size[1] as f32;
        let targets = self.targets.as_ref().expect("targets created above");
        self.encode(
            device,
            queue,
            camera,
            camera.view_proj(aspect),
            options,
            targets,
            1.0,
        );

        let mut renderer = state.renderer.write();
        match self.texture_id {
            Some(id) if resized => renderer.update_egui_texture_from_wgpu_texture(
                device,
                &targets.resolve,
                wgpu::FilterMode::Linear,
                id,
            ),
            Some(_) => {}
            None => {
                self.texture_id = Some(renderer.register_native_texture(
                    device,
                    &targets.resolve,
                    wgpu::FilterMode::Linear,
                ))
            }
        }
        self.texture_id.expect("registered above")
    }

    /// Draw the scene into `targets` (the scene must already be synced).
    /// `clear_alpha` 0 leaves the background transparent, premultiplied.
    #[allow(clippy::too_many_arguments)]
    fn encode(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        camera: &OrbitCamera,
        view_proj: Mat4,
        options: &RenderOptions,
        targets: &Targets,
        clear_alpha: f64,
    ) {
        let eye = camera.eye();
        let rig = &options.lighting;
        // Default key: behind the camera's left shoulder, above.
        let light = rig.key_world.unwrap_or_else(|| {
            let l =
                (eye - camera.target).normalize_or(Vec3::X) + Vec3::new(0.0, 0.0, rig.key_height);
            Mat4::from_rotation_z(rig.key_yaw).transform_vector3(l)
        });
        let light = light.normalize_or(Vec3::Z);
        let [kr, kg, kb] = rig.key_color;
        let frame = FrameUniform {
            view_proj: view_proj.to_cols_array(),
            light_dir: [light.x, light.y, light.z, options.mode.shader_mode()],
            eye: [eye.x, eye.y, eye.z, 1.0],
            key: [kr, kg, kb, rig.specular],
            sky: [rig.sky[0], rig.sky[1], rig.sky[2], rig.toon_bands],
            ground: [rig.ground[0], rig.ground[1], rig.ground[2], rig.headlight],
            rim: [
                rig.rim[0],
                rig.rim[1],
                rig.rim[2],
                options.exposure.clamp(0.25, 3.0),
            ],
        };
        queue.write_buffer(&self.frame_buf, 0, bytemuck::bytes_of(&frame));

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let bg = options.background;
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("viewport"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.msaa,
                    depth_slice: None,
                    resolve_target: Some(&targets.resolve),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: bg[0] as f64 * clear_alpha,
                            g: bg[1] as f64 * clear_alpha,
                            b: bg[2] as f64 * clear_alpha,
                            a: clear_alpha,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &targets.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_bind_group(0, &self.frame_bind, &[]);

            if options.mode.draws_surface() {
                use unrealizer_core::ir::material::BlendMode;

                // Pass 1: opaque and alpha-tested (masked) surfaces write depth.
                pass.set_pipeline(&self.mesh_pipeline);
                for (m, p) in self
                    .models
                    .iter()
                    .flat_map(|m| m.parts.iter().map(move |p| (m, p)))
                {
                    pass.set_bind_group(1, &m.model_bind, &[]);
                    pass.set_vertex_buffer(0, p.vertices.slice(..));
                    pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
                    for &(material, start, count) in &p.sections {
                        if count == 0 {
                            continue;
                        }
                        if let Some((bind, mode)) =
                            m.materials.get(material).or(m.materials.first())
                        {
                            if matches!(mode, BlendMode::Opaque | BlendMode::Masked) {
                                pass.set_bind_group(2, bind, &[]);
                                pass.draw_indexed(start..start + count, 0, 0..1);
                            }
                        }
                    }
                }

                // Pass 2: blended (translucent / additive / modulate) surfaces without depth writes.
                for (pipeline, target_mode) in [
                    (&self.translucent_pipeline, BlendMode::Translucent),
                    (&self.additive_pipeline, BlendMode::Additive),
                    (&self.modulate_pipeline, BlendMode::Modulate),
                ] {
                    let mut bound_pipeline = false;
                    for (m, p) in self
                        .models
                        .iter()
                        .flat_map(|m| m.parts.iter().map(move |p| (m, p)))
                    {
                        let has_match = p.sections.iter().any(|&(mat, _, count)| {
                            count > 0
                                && m.materials
                                    .get(mat)
                                    .or(m.materials.first())
                                    .is_some_and(|(_, mode)| *mode == target_mode)
                        });
                        if !has_match {
                            continue;
                        }
                        if !bound_pipeline {
                            pass.set_pipeline(pipeline);
                            bound_pipeline = true;
                        }
                        pass.set_bind_group(1, &m.model_bind, &[]);
                        pass.set_vertex_buffer(0, p.vertices.slice(..));
                        pass.set_index_buffer(p.indices.slice(..), wgpu::IndexFormat::Uint32);
                        for &(material, start, count) in &p.sections {
                            if count == 0 {
                                continue;
                            }
                            if let Some((bind, mode)) =
                                m.materials.get(material).or(m.materials.first())
                            {
                                if *mode == target_mode {
                                    pass.set_bind_group(2, bind, &[]);
                                    pass.draw_indexed(start..start + count, 0, 0..1);
                                }
                            }
                        }
                    }
                }
            }
            if options.show_grid {
                if let Some((buf, count, _, _)) = &self.grid {
                    pass.set_pipeline(&self.line_pipeline);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
            if options.mode.draws_wire() {
                pass.set_pipeline(&self.line_pipeline);
                for m in &self.models {
                    for (buf, count) in m.wire.iter().flatten() {
                        pass.set_vertex_buffer(0, buf.slice(..));
                        pass.draw(0..*count, 0..1);
                    }
                }
            }
            if options.show_bones {
                if let Some((buf, count)) = &self.bones {
                    pass.set_pipeline(&self.overlay_pipeline);
                    pass.set_vertex_buffer(0, buf.slice(..));
                    pass.draw(0..*count, 0..1);
                }
            }
        }
        queue.submit([encoder.finish()]);
    }

    /// Render the scene at any size into premultiplied RGBA8 (transparent
    /// background), in tiles so large shots fit in GPU limits and memory.
    pub fn capture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        scene: &Scene,
        camera: &OrbitCamera,
        options: &RenderOptions,
        size: [u32; 2],
    ) -> Vec<u8> {
        let size = [size[0].max(1), size[1].max(1)];
        self.sync_scene(device, queue, scene);
        self.sync_wire(device, scene, options.mode);
        self.ensure_grid(device, scene, is_light_background(options.background));
        let full = camera.view_proj(size[0] as f32 / size[1] as f32);
        let tile = CAPTURE_TILE.min(device.limits().max_texture_dimension_2d);
        let mut out = vec![0u8; size[0] as usize * size[1] as usize * 4];
        let mut targets: Option<Targets> = None;
        for ty in (0..size[1]).step_by(tile as usize) {
            for tx in (0..size[0]).step_by(tile as usize) {
                let tw = tile.min(size[0] - tx);
                let th = tile.min(size[1] - ty);
                if targets.as_ref().map(|t| t.size) != Some([tw, th]) {
                    targets = Some(Targets::new(device, [tw, th]));
                }
                let t = targets.as_ref().expect("created above");
                let view_proj = tile_projection(size, [tx, ty, tw, th]) * full;
                self.encode(device, queue, camera, view_proj, options, t, 0.0);
                let pixels = read_texture(device, queue, &t.resolve_texture, [tw, th]);
                for row in 0..th as usize {
                    let src = row * tw as usize * 4;
                    let dst = ((ty as usize + row) * size[0] as usize + tx as usize) * 4;
                    out[dst..dst + tw as usize * 4]
                        .copy_from_slice(&pixels[src..src + tw as usize * 4]);
                }
            }
        }
        out
    }
}

/// Clip-space transform that zooms the full frame onto one pixel tile
/// `[x, y, w, h]` (y down), for tiled captures.
pub(crate) fn tile_projection(full: [u32; 2], tile: [u32; 4]) -> Mat4 {
    let (fw, fh) = (full[0] as f32, full[1] as f32);
    let [x, y, w, h] = tile.map(|v| v as f32);
    // Tile centre in NDC (y up) and its scale up to the whole NDC square.
    let cx = (x + w * 0.5) / fw * 2.0 - 1.0;
    let cy = 1.0 - (y + h * 0.5) / fh * 2.0;
    let (sx, sy) = (fw / w, fh / h);
    Mat4::from_cols(
        glam::Vec4::new(sx, 0.0, 0.0, 0.0),
        glam::Vec4::new(0.0, sy, 0.0, 0.0),
        glam::Vec4::Z,
        glam::Vec4::new(-sx * cx, -sy * cy, 0.0, 1.0),
    )
}

/// Copy a single-sample RGBA8 texture back to the CPU, tightly packed.
fn read_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    size: [u32; 2],
) -> Vec<u8> {
    let row = size[0] * 4;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("capture-readback"),
        size: padded as u64 * size[1] as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(size[1]),
            },
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    buffer.map_async(wgpu::MapMode::Read, .., |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let mapped = buffer.get_mapped_range(..).expect("readback buffer mapped");
    let mut out = Vec::with_capacity((row * size[1]) as usize);
    for r in 0..size[1] as usize {
        let start = r * padded as usize;
        out.extend_from_slice(&mapped[start..start + row as usize]);
    }
    out
}

/// Upload an RGBA8 image with a CPU-built box-filtered mip chain.
fn upload_image(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &ViewImage,
    format: wgpu::TextureFormat,
) -> wgpu::TextureView {
    let mips = mip_chain(image);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(&image.name),
        size: wgpu::Extent3d {
            width: image.width.max(1),
            height: image.height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    for (level, (w, h, pixels)) in mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * w),
                rows_per_image: Some(*h),
            },
            wgpu::Extent3d {
                width: *w,
                height: *h,
                depth_or_array_layers: 1,
            },
        );
    }
    texture.create_view(&Default::default())
}

pub(crate) fn mip_chain(image: &ViewImage) -> Vec<(u32, u32, Arc<[u8]>)> {
    let (mut w, mut h) = (image.width.max(1), image.height.max(1));
    let expected = (w * h * 4) as usize;
    let base: Arc<[u8]> = if image.pixels.len() == expected {
        image.pixels.clone().into()
    } else {
        // Malformed decode: show magenta instead of crashing the upload.
        [255u8, 0, 255, 255].repeat(expected / 4).into()
    };
    let mut chain = vec![(w, h, base)];
    while w > 1 || h > 1 {
        let (pw, ph, prev) = chain.last().cloned().unwrap();
        w = (pw / 2).max(1);
        h = (ph / 2).max(1);
        let mut next = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                for c in 0..4 {
                    let mut sum = 0u32;
                    for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                        let sx = (x * 2 + dx).min(pw - 1);
                        let sy = (y * 2 + dy).min(ph - 1);
                        sum += prev[((sy * pw + sx) * 4 + c) as usize] as u32;
                    }
                    next[((y * w + x) * 4 + c) as usize] = (sum / 4) as u8;
                }
            }
        }
        chain.push((w, h, next.into()));
    }
    chain
}

/// Grid spacing (cm) for a scene of the given extent: 1, 10, 100, ...
pub(crate) fn grid_spacing(extent: f32) -> f32 {
    10f32
        .powf((extent.max(1.0) / 10.0).log10().floor())
        .max(1.0)
}

fn grid_vertices(spacing: f32, light_bg: bool) -> Vec<LineVertex> {
    const HALF: i32 = 100;
    let size = spacing * HALF as f32;
    // Fade lines out with distance so the grid has no hard far edge.
    let fade = |x: f32, y: f32| {
        (1.0 - (x * x + y * y).sqrt() / size)
            .clamp(0.0, 1.0)
            .powf(1.5)
    };
    let (major, minor, axis_x, axis_y) = if light_bg {
        (
            [0.20, 0.21, 0.23],
            [0.36, 0.37, 0.39],
            [0.72, 0.16, 0.16],
            [0.14, 0.50, 0.18],
        )
    } else {
        (
            [0.34, 0.35, 0.37],
            [0.19, 0.20, 0.22],
            [0.82, 0.26, 0.24],
            [0.34, 0.72, 0.26],
        )
    };
    let mut out = Vec::new();
    for i in -HALF..=HALF {
        let t = i as f32 * spacing;
        let base = if i % 10 == 0 { major } else { minor };
        // Unreal axis colours: the X axis (y = 0) red, the Y axis (x = 0) green.
        let along_x = if i == 0 { axis_x } else { base };
        let along_y = if i == 0 { axis_y } else { base };
        for j in -HALF..HALF {
            let (a, b) = (j as f32 * spacing, (j + 1) as f32 * spacing);
            let rgba = |c: [f32; 3], alpha: f32| [c[0], c[1], c[2], alpha];
            out.push(LineVertex {
                position: [a, t, 0.0],
                color: rgba(along_x, fade(a, t)),
            });
            out.push(LineVertex {
                position: [b, t, 0.0],
                color: rgba(along_x, fade(b, t)),
            });
            out.push(LineVertex {
                position: [t, a, 0.0],
                color: rgba(along_y, fade(t, a)),
            });
            out.push(LineVertex {
                position: [t, b, 0.0],
                color: rgba(along_y, fade(t, b)),
            });
        }
    }
    out
}

fn mesh_vertices(mesh: &ViewMesh, pose: Option<&Pose>) -> Vec<MeshVertex> {
    let positions = pose.map_or(&mesh.positions, |p| &p.positions);
    let normals = pose.map_or(&mesh.normals, |p| &p.normals);
    (0..mesh.positions.len())
        .map(|i| MeshVertex {
            position: positions.get(i).copied().unwrap_or(mesh.positions[i]),
            normal: normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]),
            uv: mesh.uvs.get(i).copied().unwrap_or([0.0, 0.0]),
        })
        .collect()
}

fn wire_buffers(
    device: &wgpu::Device,
    mesh: &ViewMesh,
    transform: Mat4,
    pose: Option<&Pose>,
) -> Vec<(wgpu::Buffer, u32)> {
    // Each triangle emits three pairs of line vertices. Keep complete triangles
    // together and stay within the device's buffer and draw-count limits.
    let bytes_per_triangle = (6 * std::mem::size_of::<LineVertex>()) as u64;
    let triangles_per_buffer = (device.limits().max_buffer_size / bytes_per_triangle)
        .min(u64::from(u32::MAX / 6)) as usize;
    mesh.indices
        .chunks(3 * triangles_per_buffer)
        .filter_map(|indices| {
            let lines = wire_vertices(mesh, indices, transform, pose);
            if lines.is_empty() {
                return None;
            }
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("wireframe lines"),
                contents: bytemuck::cast_slice(&lines),
                usage: wgpu::BufferUsages::VERTEX,
            });
            Some((buffer, lines.len() as u32))
        })
        .collect()
}

/// Split a mesh's triangles into parts whose vertex and index buffers each fit
/// in `max_bytes`. A mesh that fits stays one part with no remap; a mesh with
/// no triangles gives no parts (wgpu cannot bind an empty buffer slice).
fn split_parts(
    vertex_count: usize,
    indices: Vec<u32>,
    sections: Vec<(usize, u32, u32)>,
    max_bytes: u64,
) -> Vec<PartData> {
    if indices.is_empty() {
        return Vec::new();
    }
    let vertex_size = std::mem::size_of::<MeshVertex>() as u64;
    if vertex_count as u64 * vertex_size <= max_bytes && indices.len() as u64 * 4 <= max_bytes {
        return vec![PartData {
            indices,
            sections,
            remap: None,
        }];
    }
    let max_verts = (max_bytes / vertex_size).max(3) as usize;
    let max_indices = ((max_bytes / 4) as usize / 3 * 3).max(3);
    let mut slot = vec![u32::MAX; vertex_count];
    let mut parts = Vec::new();
    let mut part = PartData {
        indices: Vec::new(),
        sections: Vec::new(),
        remap: Some(Vec::new()),
    };
    for &(material, start, count) in &sections {
        let (tris, _) = indices[start as usize..(start + count) as usize].as_chunks::<3>();
        for tri in tris {
            let remap = part.remap.as_mut().expect("split parts remap");
            let mut fresh = 0;
            for (k, &v) in tri.iter().enumerate() {
                if slot[v as usize] == u32::MAX && !tri[..k].contains(&v) {
                    fresh += 1;
                }
            }
            if remap.len() + fresh > max_verts || part.indices.len() + 3 > max_indices {
                for &v in remap.iter() {
                    slot[v as usize] = u32::MAX;
                }
                parts.push(std::mem::replace(
                    &mut part,
                    PartData {
                        indices: Vec::new(),
                        sections: Vec::new(),
                        remap: Some(Vec::new()),
                    },
                ));
            }
            if part.sections.last().is_none_or(|s| s.0 != material) {
                part.sections.push((material, part.indices.len() as u32, 0));
            }
            let remap = part.remap.as_mut().expect("split parts remap");
            for &v in tri {
                if slot[v as usize] == u32::MAX {
                    slot[v as usize] = remap.len() as u32;
                    remap.push(v);
                }
                part.indices.push(slot[v as usize]);
            }
            part.sections.last_mut().expect("section pushed above").2 += 3;
        }
    }
    if !part.indices.is_empty() {
        parts.push(part);
    }
    parts
}

fn wire_vertices(
    mesh: &ViewMesh,
    indices: &[u32],
    transform: Mat4,
    pose: Option<&Pose>,
) -> Vec<LineVertex> {
    let color = [0.55, 0.78, 1.0, 0.85];
    let positions = pose.map_or(&mesh.positions, |p| &p.positions);
    let n = positions.len().min(mesh.positions.len()) as u32;
    let p = |i: u32| {
        transform
            .transform_point3(Vec3::from(positions[i as usize]))
            .to_array()
    };
    let mut out = Vec::with_capacity(indices.len() * 2);
    for tri in indices.chunks_exact(3) {
        if tri.iter().any(|&i| i >= n) {
            continue;
        }
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            out.push(LineVertex {
                position: p(a),
                color,
            });
            out.push(LineVertex {
                position: p(b),
                color,
            });
        }
    }
    out
}

fn bone_line_vertices(mesh: &ViewMesh, transform: Mat4, pose: Option<&Pose>) -> Vec<LineVertex> {
    let bone = [1.0, 0.78, 0.25, 1.0];
    let joint = [1.0, 1.0, 1.0, 0.9];
    let extent = mesh
        .bounds()
        .map(|(lo, hi)| (hi - lo).length())
        .unwrap_or(100.0);
    let r = extent * 0.006;
    let mut out = Vec::new();
    let at = |i: usize| {
        pose.and_then(|p| p.bones.get(i).copied())
            .unwrap_or(mesh.bones[i].position)
    };
    for (i, b) in mesh.bones.iter().enumerate() {
        let p = transform.transform_point3(at(i));
        if let Some(parent) = b.parent.filter(|&i| i < mesh.bones.len()) {
            out.push(LineVertex {
                position: transform.transform_point3(at(parent)).to_array(),
                color: bone,
            });
            out.push(LineVertex {
                position: p.to_array(),
                color: bone,
            });
        }
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            out.push(LineVertex {
                position: (p - axis * r).to_array(),
                color: joint,
            });
            out.push(LineVertex {
                position: (p + axis * r).to_array(),
                color: joint,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_parts_skips_empty_meshes() {
        assert!(split_parts(0, Vec::new(), vec![(0, 0, 0)], 1 << 20).is_empty());
    }

    #[test]
    fn split_parts_keeps_small_meshes_whole() {
        let parts = split_parts(3, vec![0, 1, 2], vec![(0, 0, 3)], 1 << 20);
        assert_eq!(
            parts,
            vec![PartData {
                indices: vec![0, 1, 2],
                sections: vec![(0, 0, 3)],
                remap: None,
            }]
        );
    }

    #[test]
    fn split_parts_fits_every_part_under_the_limit() {
        // A 4x4 grid quad strip: 25 vertices, 32 triangles, two materials.
        let mut indices = Vec::new();
        for y in 0..4u32 {
            for x in 0..4u32 {
                let v = y * 5 + x;
                indices.extend([v, v + 1, v + 5, v + 1, v + 6, v + 5]);
            }
        }
        let sections = vec![(0, 0, 48), (1, 48, 48)];
        let vsize = std::mem::size_of::<MeshVertex>() as u64;
        let max_bytes = 8 * vsize; // 8 vertices, 8 indices per part
        let parts = split_parts(25, indices.clone(), sections, max_bytes);
        assert!(parts.len() > 1);
        let mut rebuilt = Vec::new();
        for p in &parts {
            let remap = p.remap.as_ref().unwrap();
            assert!(remap.len() as u64 * vsize <= max_bytes);
            assert!(p.indices.len() as u64 * 4 <= max_bytes);
            let mut covered = 0;
            for &(material, start, count) in &p.sections {
                assert_eq!(start, covered);
                covered += count;
                for &i in &p.indices[start as usize..(start + count) as usize] {
                    rebuilt.push((material, remap[i as usize]));
                }
            }
            assert_eq!(covered as usize, p.indices.len());
        }
        let expected: Vec<(usize, u32)> = indices
            .iter()
            .enumerate()
            .map(|(k, &v)| (usize::from(k >= 48), v))
            .collect();
        assert_eq!(rebuilt, expected);
    }

    #[test]
    fn grid_spacing_scales_by_decades() {
        assert_eq!(grid_spacing(5.0), 1.0);
        assert_eq!(grid_spacing(200.0), 10.0);
        assert_eq!(grid_spacing(5_000.0), 100.0);
    }

    #[test]
    fn mip_chain_ends_at_one_pixel() {
        let img = ViewImage {
            name: "t".into(),
            width: 8,
            height: 2,
            pixels: vec![200; 8 * 2 * 4],
        };
        let chain = mip_chain(&img);
        assert_eq!(chain.len(), 4);
        assert_eq!((chain[3].0, chain[3].1), (1, 1));
        assert_eq!(chain[3].2[0], 200);
    }

    #[test]
    fn backdrops_and_lighting_presets_stay_valid() {
        for preset in BackdropPreset::ALL {
            let rgb = preset.linear_rgb([10, 200, 30]);
            assert!(rgb.iter().all(|c| (0.0..=1.0).contains(c)));
        }
        assert!(is_light_background(
            BackdropPreset::LightStudio.linear_rgb([0; 3])
        ));
        assert!(!is_light_background(
            BackdropPreset::Midnight.linear_rgb([0; 3])
        ));
        for lp in LightingPreset::ALL {
            let rig = lp.rig();
            assert!(rig.key_color.iter().all(|&c| c > 0.0));
        }
        assert_ne!(ViewMode::Clay.shader_mode(), ViewMode::Lit.shader_mode());
    }
}
