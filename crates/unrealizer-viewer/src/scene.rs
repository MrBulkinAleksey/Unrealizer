//! Renderer-agnostic scene data the viewport draws.
//!
//! Everything here is plain data in canonical Unreal space (Z-up, centimetres,
//! left-handed), so any producer — a package reader, a glTF folder, or the
//! character part mixer — can hand the viewer a [`Scene`] without touching GPU
//! code. The viewport uploads whatever is in the scene and redraws when
//! [`Scene::revision`] changes.

use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::anim::{Pose, Skin};
use unrealizer_core::ir::material::{legacy_blend_mode, BlendMode, IrMaterial, PF_UNLIT};
use unrealizer_core::ir::{IrSkeletalMesh, IrTexture};

/// An RGBA8 image, row-major, top-to-bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewImage {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl ViewImage {
    /// Base mip of an IR texture, if it has one.
    pub fn from_ir(texture: &IrTexture) -> Option<Self> {
        let mip = texture.mips.first()?;
        Some(ViewImage {
            name: texture.name.clone(),
            width: mip.width,
            height: mip.height,
            pixels: mip.pixels.clone(),
        })
    }
}

/// A tangent-space normal map with a linear image and an XY strength.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewNormalMap {
    pub image: Arc<ViewImage>,
    pub scale: f32,
}

/// One material slot as the viewer shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewMaterial {
    pub name: String,
    pub base_color: [f32; 4],
    pub texture: Option<Arc<ViewImage>>,
    pub normal_map: Option<ViewNormalMap>,
    /// Cut out texels below `alpha_cutoff` (masked materials).
    pub masked: bool,
    pub blend_mode: BlendMode,
    pub alpha_cutoff: f32,
    pub unlit: bool,
    /// Hide faces whose normal points away from the camera (map builder
    /// rooms: see inside a carved room from outside it).
    pub one_sided: bool,
}

impl ViewMaterial {
    pub fn untextured(name: impl Into<String>, slot: usize) -> Self {
        ViewMaterial {
            name: name.into(),
            base_color: slot_color(slot),
            texture: None,
            normal_map: None,
            masked: false,
            blend_mode: BlendMode::Opaque,
            alpha_cutoff: 0.5,
            unlit: false,
            one_sided: false,
        }
    }
}

/// A contiguous run of triangle indices drawn with one material.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewSection {
    pub material: usize,
    pub first_index: u32,
    pub index_count: u32,
}

/// A bone in bind pose, already resolved to model space.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewBone {
    pub name: String,
    pub parent: Option<usize>,
    pub position: Vec3,
}

/// What kind of asset a mesh came from (shown in the Details panel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    Character,
    StaticMesh,
    VertexMesh,
    Map,
    Gltf,
}

impl AssetKind {
    pub fn label(self) -> &'static str {
        match self {
            AssetKind::Character => "Skeletal Mesh",
            AssetKind::StaticMesh => "Static Mesh",
            AssetKind::VertexMesh => "Vertex Mesh",
            AssetKind::Map => "Map",
            AssetKind::Gltf => "glTF Scene",
        }
    }
}

/// A triangle mesh ready for display.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewMesh {
    pub name: String,
    pub kind: AssetKind,
    /// Where it came from, e.g. `UE2 · HumanFemaleA.ukx`.
    pub source: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub sections: Vec<ViewSection>,
    pub materials: Vec<ViewMaterial>,
    pub bones: Vec<ViewBone>,
    pub animation_names: Vec<String>,
    pub morph_target_count: usize,
    /// Skinning data and playable animations (skeletal meshes only).
    pub skin: Option<Arc<Skin>>,
    /// Player starts (maps only): where photo mode stands a character.
    pub spawns: Vec<Spawn>,
}

/// A spawn point in a map, Unreal space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spawn {
    pub position: Vec3,
    /// Facing, radians around Z.
    pub yaw: f32,
}

impl ViewMesh {
    pub(crate) fn with_normal_maps(mut self, textures: &[Option<IrTexture>]) -> Self {
        for (material, texture) in self.materials.iter_mut().zip(textures) {
            material.normal_map =
                texture
                    .as_ref()
                    .and_then(ViewImage::from_ir)
                    .map(|image| ViewNormalMap {
                        image: Arc::new(image),
                        scale: 1.0,
                    });
        }
        self
    }

    /// Convert an IR mesh. `textures` holds optional per-slot skins.
    pub fn from_ir(
        mesh: &IrSkeletalMesh,
        kind: AssetKind,
        source: impl Into<String>,
        textures: &[Option<IrTexture>],
    ) -> Self {
        let positions = mesh.vertices.iter().map(|v| v.position).collect();
        let normals = mesh.vertices.iter().map(|v| v.normal).collect();
        let uvs = mesh.vertices.iter().map(|v| v.uv).collect();

        let slot_count = mesh
            .materials
            .len()
            .max(textures.len())
            .max(
                mesh.sections
                    .iter()
                    .map(|s| s.material_index.max(0) as usize + 1)
                    .max()
                    .unwrap_or(0),
            )
            .max(1);
        let materials = (0..slot_count)
            .map(|slot| {
                let texture = textures.get(slot).and_then(|t| t.as_ref());
                let mut m = ViewMaterial::untextured(
                    texture
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| format!("Slot {slot}")),
                    slot,
                );
                if let Some(image) = texture.and_then(ViewImage::from_ir) {
                    m.base_color = [1.0; 4];
                    m.texture = Some(Arc::new(image));
                }
                // Legacy UE1/UE2 flags: UTexture (`masked`, `alpha_texture`) and poly_flags
                // (`PF_Masked = 0x2`, `PF_Translucent = 0x4`, `PF_Modulated = 0x40`,
                // `PF_AlphaBlend = 0x20000`, `PF_Unlit = 0x400000`).
                let poly_flags = mesh
                    .materials
                    .get(slot)
                    .map(|mat| mat.poly_flags)
                    .unwrap_or(0);
                let blend_mode = legacy_blend_mode(texture, poly_flags);
                m.blend_mode = blend_mode;
                m.masked = blend_mode == BlendMode::Masked;
                m.unlit = poly_flags & PF_UNLIT != 0;
                m
            })
            .collect();

        let sections = if mesh.sections.is_empty() {
            vec![ViewSection {
                material: 0,
                first_index: 0,
                index_count: mesh.indices.len() as u32,
            }]
        } else {
            mesh.sections
                .iter()
                .map(|s| ViewSection {
                    material: s.material_index.max(0) as usize,
                    first_index: s.first_index,
                    index_count: s.index_count,
                })
                .collect()
        };

        let bones = legacy_bind_positions(&mesh.skeleton)
            .into_iter()
            .zip(&mesh.skeleton.bones)
            .map(|(position, b)| ViewBone {
                name: b.name.clone(),
                parent: (b.parent >= 0).then_some(b.parent as usize),
                position,
            })
            .collect();

        let mut out = ViewMesh {
            name: mesh.name.clone(),
            kind,
            source: source.into(),
            positions,
            normals,
            uvs,
            indices: mesh.indices.clone(),
            sections,
            materials,
            bones,
            animation_names: Vec::new(),
            morph_target_count: mesh.morph_targets.len(),
            skin: None,
            spawns: Vec::new(),
        };
        out.repair_normals();
        out
    }

    /// Apply resolved `IrMaterial` + `IrTexture` metadata (blend mode, alpha cutoff,
    /// unlit, base tint, and composited textures) onto this mesh's material slots.
    pub fn apply_ir_materials(
        &mut self,
        materials: &[Option<IrMaterial>],
        textures: &[Option<IrTexture>],
    ) {
        for (slot, ir_opt) in materials.iter().enumerate() {
            let Some(vm) = self.materials.get_mut(slot) else {
                continue;
            };
            if let Some(tex) = textures.get(slot).and_then(|t| t.as_ref()) {
                if let Some(img) = ViewImage::from_ir(tex) {
                    vm.base_color = [1.0; 4];
                    vm.texture = Some(Arc::new(img));
                }
            }
            if let Some(ir_mat) = ir_opt {
                if !ir_mat.name.is_empty() {
                    vm.name = ir_mat.name.clone();
                }
                if vm.texture.is_some() || ir_mat.base_color_tint != [1.0; 4] {
                    vm.base_color = ir_mat.base_color_tint;
                }
                vm.blend_mode = ir_mat.blend_mode;
                vm.masked = ir_mat.blend_mode == BlendMode::Masked;
                vm.alpha_cutoff = ir_mat.alpha_cutoff;
                vm.unlit = ir_mat.unlit;
            }
        }
    }

    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
    }

    /// Axis-aligned bounds `(min, max)` over vertices and bones.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let points = self
            .positions
            .iter()
            .map(|p| Vec3::from(*p))
            .chain(self.bones.iter().map(|b| b.position));
        let mut it = points.peekable();
        let first = *it.peek()?;
        Some(it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
    }

    /// Replace missing or degenerate normals with smooth area-weighted ones.
    /// Several legacy readers leave the IR default `(0,0,1)` everywhere.
    pub fn repair_normals(&mut self) {
        let all_default = self.normals.iter().all(|n| *n == [0.0, 0.0, 1.0]);
        let mismatched = self.normals.len() != self.positions.len();
        if !(all_default || mismatched) || self.positions.is_empty() {
            return;
        }
        let mut acc = vec![Vec3::ZERO; self.positions.len()];
        for tri in self.indices.chunks_exact(3) {
            let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
            if a.max(b).max(c) >= self.positions.len() {
                continue;
            }
            let (pa, pb, pc) = (
                Vec3::from(self.positions[a]),
                Vec3::from(self.positions[b]),
                Vec3::from(self.positions[c]),
            );
            let n = (pb - pa).cross(pc - pa);
            acc[a] += n;
            acc[b] += n;
            acc[c] += n;
        }
        self.normals = acc
            .into_iter()
            .map(|n| n.try_normalize().unwrap_or(Vec3::Z).to_array())
            .collect();
    }
}

/// A mesh placed in the scene. The part mixer adds several of these.
#[derive(Debug, Clone)]
pub struct SceneModel {
    pub mesh: Arc<ViewMesh>,
    /// Model-to-world transform in Unreal space.
    pub transform: Mat4,
    pub visible: bool,
    /// Animated vertices; `None` draws the bind pose.
    pub pose: Option<Arc<Pose>>,
    /// Scenery (a photo-mode map): drawn, but left out of [`Scene::bounds`]
    /// so framing stays on the subject.
    pub backdrop: bool,
}

/// Everything the viewport shows.
#[derive(Debug, Clone, Default)]
pub struct Scene {
    models: Vec<SceneModel>,
    revision: u64,
    pose_revision: u64,
}

impl Scene {
    pub fn models(&self) -> &[SceneModel] {
        &self.models
    }

    /// Bumped on every edit; the renderer re-uploads when it changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Bumped by [`Scene::set_pose`]; cheaper than a full re-upload.
    pub fn pose_revision(&self) -> u64 {
        self.pose_revision
    }

    /// Show model `index` in an animated pose (or back in bind pose).
    pub fn set_pose(&mut self, index: usize, pose: Option<Pose>) {
        if let Some(m) = self.models.get_mut(index) {
            m.pose = pose.map(Arc::new);
            self.pose_revision += 1;
        }
    }

    pub fn clear(&mut self) {
        self.models.clear();
        self.revision += 1;
    }

    /// Replace the scene with a single mesh.
    pub fn set_single(&mut self, mesh: ViewMesh) {
        self.models.clear();
        self.add(mesh, Mat4::IDENTITY);
    }

    /// Add a mesh and return its index.
    pub fn add(&mut self, mesh: ViewMesh, transform: Mat4) -> usize {
        self.models.push(SceneModel {
            mesh: Arc::new(mesh),
            transform,
            visible: true,
            pose: None,
            backdrop: false,
        });
        self.revision += 1;
        self.models.len() - 1
    }

    /// Add shared scenery that framing ignores (see [`SceneModel::backdrop`]).
    pub fn add_backdrop(&mut self, mesh: Arc<ViewMesh>, transform: Mat4) -> usize {
        self.models.push(SceneModel {
            mesh,
            transform,
            visible: true,
            pose: None,
            backdrop: true,
        });
        self.revision += 1;
        self.models.len() - 1
    }

    /// Add a mesh that other models (or the caller) also hold.
    pub fn add_shared(&mut self, mesh: Arc<ViewMesh>, transform: Mat4) -> usize {
        self.models.push(SceneModel {
            mesh,
            transform,
            visible: true,
            pose: None,
            backdrop: false,
        });
        self.revision += 1;
        self.models.len() - 1
    }

    pub fn set_visible(&mut self, index: usize, visible: bool) {
        if let Some(m) = self.models.get_mut(index) {
            if m.visible != visible {
                m.visible = visible;
                self.revision += 1;
            }
        }
    }

    pub fn set_transform(&mut self, index: usize, transform: Mat4) {
        if let Some(m) = self.models.get_mut(index) {
            m.transform = transform;
            self.revision += 1;
        }
    }

    pub fn remove(&mut self, index: usize) {
        if index < self.models.len() {
            self.models.remove(index);
            self.revision += 1;
        }
    }

    /// World-space bounds of the visible models.
    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        self.models
            .iter()
            .filter(|m| m.visible && !m.backdrop)
            .filter_map(|m| {
                let (lo, hi) = m.mesh.bounds()?;
                let corners = (0..8).map(|i| {
                    Vec3::new(
                        if i & 1 == 0 { lo.x } else { hi.x },
                        if i & 2 == 0 { lo.y } else { hi.y },
                        if i & 4 == 0 { lo.z } else { hi.z },
                    )
                });
                corners.map(|c| m.transform.transform_point3(c)).fold(
                    None,
                    |acc: Option<(Vec3, Vec3)>, p| {
                        Some(acc.map_or((p, p), |(a, b)| (a.min(p), b.max(p))))
                    },
                )
            })
            .reduce(|(a0, a1), (b0, b1)| (a0.min(b0), a1.max(b1)))
    }
}

/// Model-space bind positions for a UE1-3 reference skeleton.
///
/// Legacy `VJointPos` orientations are stored inverted for every bone except
/// the root, the same convention `export::gltf` follows (UEViewer: conjugate
/// the root on export). So the root uses its quaternion as-is and the rest
/// use the conjugate.
fn legacy_bind_positions(skeleton: &unrealizer_core::ir::IrSkeleton) -> Vec<Vec3> {
    let mut global: Vec<Mat4> = Vec::with_capacity(skeleton.bones.len());
    for (i, b) in skeleton.bones.iter().enumerate() {
        let [x, y, z, w] = b.bind_rotation;
        let q = glam::Quat::from_xyzw(x, y, z, w).normalize();
        let q = if i == 0 { q } else { q.conjugate() };
        let local = Mat4::from_scale_rotation_translation(
            Vec3::from(b.bind_scale),
            q,
            Vec3::from(b.bind_translation),
        );
        let parent = usize::try_from(b.parent)
            .ok()
            .filter(|&p| p < i)
            .map_or(Mat4::IDENTITY, |p| global[p]);
        global.push(parent * local);
    }
    global.iter().map(|m| m.w_axis.truncate()).collect()
}

/// A distinct, muted colour per material slot (UE "material ID" style).
pub fn slot_color(slot: usize) -> [f32; 4] {
    const PALETTE: [[f32; 3]; 8] = [
        [0.72, 0.72, 0.72],
        [0.85, 0.55, 0.30],
        [0.38, 0.62, 0.86],
        [0.55, 0.78, 0.42],
        [0.80, 0.45, 0.65],
        [0.85, 0.78, 0.38],
        [0.45, 0.75, 0.75],
        [0.65, 0.52, 0.85],
    ];
    let c = PALETTE[slot % PALETTE.len()];
    [c[0], c[1], c[2], 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use unrealizer_core::ir::{IrBone, IrMeshSection, IrVertex};

    fn triangle_mesh() -> IrSkeletalMesh {
        let mut mesh = IrSkeletalMesh::new("Tri");
        mesh.add_vertex(IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]));
        mesh.add_vertex(IrVertex::new([10.0, 0.0, 0.0], [1.0, 0.0]));
        mesh.add_vertex(IrVertex::new([0.0, 10.0, 0.0], [0.0, 1.0]));
        mesh.indices = vec![0, 1, 2];
        mesh.sections.push(IrMeshSection {
            material_index: 1,
            first_index: 0,
            index_count: 3,
        });
        let mut root = IrBone::new("Root", -1);
        root.bind_translation = [0.0, 0.0, 50.0];
        mesh.skeleton.add_bone(root);
        let mut child = IrBone::new("Child", 0);
        child.bind_translation = [0.0, 0.0, 25.0];
        mesh.skeleton.add_bone(child);
        mesh
    }

    #[test]
    fn from_ir_resolves_bones_to_model_space() {
        let view = ViewMesh::from_ir(&triangle_mesh(), AssetKind::Character, "test", &[]);
        assert_eq!(view.bones.len(), 2);
        assert_eq!(view.bones[1].parent, Some(0));
        assert_eq!(view.bones[1].position, Vec3::new(0.0, 0.0, 75.0));
    }

    #[test]
    fn from_ir_creates_a_material_per_referenced_slot() {
        let view = ViewMesh::from_ir(&triangle_mesh(), AssetKind::Character, "test", &[]);
        assert_eq!(view.materials.len(), 2);
        assert_eq!(view.sections[0].material, 1);
    }

    #[test]
    fn default_normals_are_rebuilt_from_faces() {
        let view = ViewMesh::from_ir(&triangle_mesh(), AssetKind::StaticMesh, "test", &[]);
        for n in &view.normals {
            assert!((Vec3::from(*n) - Vec3::Z).length() < 1e-5);
        }
        // Flip winding: normals must follow.
        let mut mesh = triangle_mesh();
        mesh.indices = vec![0, 2, 1];
        let view = ViewMesh::from_ir(&mesh, AssetKind::StaticMesh, "test", &[]);
        assert!((Vec3::from(view.normals[0]) + Vec3::Z).length() < 1e-5);
    }

    #[test]
    fn scene_bounds_follow_transforms_and_visibility() {
        let mut scene = Scene::default();
        let view = ViewMesh::from_ir(&triangle_mesh(), AssetKind::Character, "test", &[]);
        let a = scene.add(view.clone(), Mat4::IDENTITY);
        let b = scene.add(view, Mat4::from_translation(Vec3::new(100.0, 0.0, 0.0)));
        let (_, hi) = scene.bounds().unwrap();
        assert_eq!(hi.x, 110.0);
        let rev = scene.revision();
        scene.set_visible(b, false);
        assert!(scene.revision() > rev);
        let (_, hi) = scene.bounds().unwrap();
        assert_eq!(hi.x, 10.0);
        scene.remove(a);
        assert_eq!(scene.models().len(), 1);
    }

    #[test]
    fn apply_ir_materials_sets_blend_cutoff_and_unlit() {
        let mut view = ViewMesh::from_ir(&triangle_mesh(), AssetKind::StaticMesh, "test", &[]);
        let mut mat = IrMaterial::new("LeafShader");
        mat.blend_mode = BlendMode::Masked;
        mat.alpha_cutoff = 0.25;
        mat.unlit = true;
        mat.base_color_tint = [0.5, 0.8, 0.5, 1.0];

        view.apply_ir_materials(&[None, Some(mat)], &[None, None]);
        let vm = &view.materials[1];
        assert_eq!(vm.name, "LeafShader");
        assert_eq!(vm.blend_mode, BlendMode::Masked);
        assert!(vm.masked);
        assert!((vm.alpha_cutoff - 0.25).abs() < 1e-6);
        assert!(vm.unlit);
        assert_eq!(vm.base_color, [0.5, 0.8, 0.5, 1.0]);
    }

    #[test]
    fn from_ir_classifies_alpha_texture_cutoff_vs_translucent() {
        use unrealizer_core::ir::{IrMeshMaterial, IrTexture, IrTextureMip};

        let make_tex = |pixels: &[[u8; 4]], alpha_texture: bool| {
            let mut t = IrTexture::new("Skin");
            t.alpha_texture = alpha_texture;
            let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
            t.push_mip(IrTextureMip::new(pixels.len() as u32, 1, flat).unwrap())
                .unwrap();
            t
        };

        let mut mesh = triangle_mesh();
        mesh.materials = vec![IrMeshMaterial::default(); 2];

        let all_opaque = make_tex(&[[10, 20, 30, 255]; 4], true);
        let view_opaque = ViewMesh::from_ir(
            &mesh,
            AssetKind::Character,
            "test",
            &[None, Some(all_opaque)],
        );
        assert_eq!(view_opaque.materials[1].blend_mode, BlendMode::Opaque);
        assert!(!view_opaque.materials[1].masked);

        let cutout = make_tex(&[[10, 20, 30, 255], [10, 20, 30, 255], [0, 0, 0, 0]], true);
        let view_cutout =
            ViewMesh::from_ir(&mesh, AssetKind::Character, "test", &[None, Some(cutout)]);
        assert_eq!(view_cutout.materials[1].blend_mode, BlendMode::Masked);
        assert!(view_cutout.materials[1].masked);

        let ghost = make_tex(&[[0, 200, 100, 56], [0, 0, 0, 0]], true);
        let view_ghost =
            ViewMesh::from_ir(&mesh, AssetKind::Character, "test", &[None, Some(ghost)]);
        assert_eq!(view_ghost.materials[1].blend_mode, BlendMode::Translucent);
        assert!(!view_ghost.materials[1].masked);

        // Viewer matches translate_legacy_to_pbr when PF_TRANSLUCENT / PF_ALPHA_BLEND clash with masked.
        use unrealizer_core::ir::material::{
            translate_legacy_to_pbr, PF_ALPHA_BLEND, PF_MASKED, PF_TRANSLUCENT,
        };
        let mut masked_tex = make_tex(&[[10, 20, 30, 255]; 4], false);
        masked_tex.masked = true;
        mesh.materials[1].poly_flags = PF_TRANSLUCENT;
        let view_clash = ViewMesh::from_ir(
            &mesh,
            AssetKind::Character,
            "test",
            &[None, Some(masked_tex.clone())],
        );
        let core_clash = translate_legacy_to_pbr(
            "Skin",
            Some(masked_tex.clone()),
            None,
            None,
            PF_TRANSLUCENT,
            false,
        );
        assert_eq!(view_clash.materials[1].blend_mode, core_clash.blend_mode);
        assert_eq!(view_clash.materials[1].blend_mode, BlendMode::Translucent);

        mesh.materials[1].poly_flags = PF_ALPHA_BLEND | PF_MASKED;
        let view_ab = ViewMesh::from_ir(
            &mesh,
            AssetKind::Character,
            "test",
            &[None, Some(masked_tex)],
        );
        assert_eq!(view_ab.materials[1].blend_mode, BlendMode::Translucent);
    }
}
