//! glTF 2.0 export for characters.
//!
//! Produces a `.gltf` JSON document plus a single `.bin` buffer. Coordinate
//! conversion follows UEViewer's `ExportGLTF.cpp`: positions become
//! `(x, z, y) * 0.01` (Unreal cm → glTF m, Z-up → Y-up), rotations swap `Y/Z`,
//! and the root bone's quaternion is conjugated.

use std::collections::HashMap;

use serde::Serialize;

use crate::error::Result;
use crate::ir::closure::CharacterClosure;
use crate::ir::material::{BlendMode, IrMaterial};
use crate::ir::math::{compose, mat4_inverse, mat4_mul, IDENTITY};
use crate::ir::{IrCharacter, IrSkeletalMesh, IrSkeleton, IrTexture};

const LINEAR: u32 = 9729;
const LINEAR_MIPMAP_LINEAR: u32 = 9987;
const REPEAT: u32 = 10497;

const FLOAT: u32 = 5126;
const UNSIGNED_SHORT: u32 = 5123;
const UNSIGNED_INT: u32 = 5125;
const ARRAY_BUFFER: u32 = 34962;
const ELEMENT_ARRAY_BUFFER: u32 = 34963;

/// A finished glTF document: JSON text + binary payload.
#[derive(Debug, Clone)]
pub struct GltfDocument {
    pub json: String,
    pub bin: Vec<u8>,
    /// Number of vertices/indices/bones, for tests and reporting.
    pub stats: GltfStats,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GltfStats {
    pub vertex_count: usize,
    pub index_count: usize,
    pub bone_count: usize,
    pub animation_count: usize,
}

/// Export a character as glTF 2.0. `bin_uri` is the `.bin` file name written
/// into the JSON (the caller writes `GltfDocument::bin` there).
pub fn export_character(character: &IrCharacter, bin_uri: &str) -> Result<GltfDocument> {
    let (doc, stats) = build_character_document(character, bin_uri);
    Ok(doc.finish(stats))
}

/// Export a resolved character closure as glTF 2.0: the same document as
/// [`export_character`] plus one material per mesh slot (named from
/// `closure.materials`) and images/textures for resolved slot textures,
/// referencing `<texture_dir>/<TexName>.png`.
pub fn export_closure(
    closure: &CharacterClosure,
    bin_uri: &str,
    texture_dir: &str,
) -> Result<GltfDocument> {
    let (mut doc, stats) = build_character_document(&closure.character, bin_uri);
    doc.add_slot_materials(
        &closure.materials,
        &closure.textures,
        &closure.normal_textures,
        texture_dir,
    );
    Ok(doc.finish(stats))
}

/// Sanitize a texture/asset/sound name into a single safe filename stem with no
/// path separators, drive letters, URI-unsafe delimiters (`#`, `?`, `%`,
/// whitespace), control characters, or `.` / `..` segments.
pub fn sanitize_file_stem(name: &str, fallback: &str) -> String {
    let mut cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' | ':' | '#' | '?' | '%' => '_',
            _ if c.is_control() || c.is_whitespace() => '_',
            _ => c,
        })
        .collect();
    while cleaned.contains("..") {
        cleaned = cleaned.replace("..", "_");
    }
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Sanitize a texture name into a safe filename stem (`texture` fallback).
pub fn safe_texture_file_stem(name: &str) -> String {
    sanitize_file_stem(name, "texture")
}

/// Deterministic, case-insensitive PNG filename allocator shared by glTF writers
/// and callers writing PNG files to disk.
#[derive(Debug, Default)]
pub struct TextureFileAllocator {
    by_name: HashMap<String, String>,
    used_stems: std::collections::HashSet<String>,
}

impl TextureFileAllocator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Return `(file_name, is_new)` for `tex_name`, disambiguating
    /// case-insensitive stem collisions with `_{n}.png` in call order.
    pub fn file_name_for(&mut self, tex_name: &str) -> (String, bool) {
        if let Some(existing) = self.by_name.get(tex_name) {
            return (existing.clone(), false);
        }
        let base = safe_texture_file_stem(tex_name);
        let mut stem = base.clone();
        let mut suffix = 1usize;
        while !self.used_stems.insert(stem.to_ascii_lowercase()) {
            stem = format!("{base}_{suffix}");
            suffix += 1;
        }
        let file_name = format!("{stem}.png");
        self.by_name.insert(tex_name.to_string(), file_name.clone());
        (file_name, true)
    }

    /// Collect unique `(file_name, texture)` pairs in the exact slot traversal
    /// order used by glTF material generation (`0..slot_count`, base then normal).
    pub fn alloc_slot_textures<'a>(
        &mut self,
        slot_count: usize,
        slot_textures: &'a [Option<IrTexture>],
        slot_normals: &'a [Option<IrTexture>],
    ) -> Vec<(String, &'a IrTexture)> {
        let mut out = Vec::new();
        for i in 0..slot_count {
            for tex in [slot_textures.get(i), slot_normals.get(i)]
                .into_iter()
                .flatten()
                .flatten()
            {
                let (file_name, is_new) = self.file_name_for(&tex.name);
                if is_new {
                    out.push((file_name, tex));
                }
            }
        }
        out
    }
}

/// Unique `(file_name, texture)` pairs matching [`export_level`] /
/// [`export_level_with_lights`] material image URIs.
pub fn slot_texture_files<'a>(
    slot_count: usize,
    slot_textures: &'a [Option<IrTexture>],
    slot_normals: &'a [Option<IrTexture>],
) -> Vec<(String, &'a IrTexture)> {
    TextureFileAllocator::new().alloc_slot_textures(slot_count, slot_textures, slot_normals)
}

/// The `(file_name, texture)` pairs an `export_closure` caller should write as
/// PNGs into `texture_dir`, deduplicated by texture name and sanitized against
/// path traversal and case-insensitive filename collisions.
pub fn closure_texture_files(closure: &CharacterClosure) -> Vec<(String, &IrTexture)> {
    slot_texture_files(
        closure.materials.len(),
        &closure.textures,
        &closure.normal_textures,
    )
}

fn build_character_document(character: &IrCharacter, bin_uri: &str) -> (Document, GltfStats) {
    let mut doc = Document::new(bin_uri);

    // Nodes: 0 = mesh node, 1..=N = bone nodes.
    let bone_count = character.skeleton.bone_count();
    let joints: Vec<u32> = (1..=bone_count as u32).collect();

    // Mesh data.
    let mesh_index = doc.add_mesh(&character.mesh);

    // Skeleton nodes + inverse bind matrices (computed from the node transforms).
    let children = character.skeleton.child_indices();
    let roots = character.skeleton.root_indices();
    let mut node_translations = Vec::with_capacity(bone_count);
    let mut node_rotations = Vec::with_capacity(bone_count);
    let mut inverse_bind = Vec::with_capacity(bone_count * 16);

    let mut global = vec![IDENTITY; bone_count];
    for (i, bone) in character.skeleton.bones.iter().enumerate() {
        let translation = transform_position(bone.bind_translation);
        let rotation = transform_rotation(bone.bind_rotation, i == 0);
        node_translations.push(translation);
        node_rotations.push(rotation);

        let local_gltf = compose(translation, rotation, [1.0, 1.0, 1.0]);
        let parent = if bone.parent >= 0 && (bone.parent as usize) < i {
            global[bone.parent as usize]
        } else {
            IDENTITY
        };
        global[i] = mat4_mul(parent, local_gltf);
        inverse_bind.extend_from_slice(&mat4_inverse(global[i]));
    }

    // Node graph.
    let mut nodes = Vec::with_capacity(bone_count + 1);
    let mut mesh_children: Vec<u32> = roots.iter().map(|&r| r as u32 + 1).collect();
    if mesh_children.is_empty() {
        mesh_children = vec![1];
    }
    // A UE2 RotOrigin tilt stands the model up: the root bones inherit it
    // from this node (a skinned mesh follows its joints, not its own node).
    let upright = character
        .mesh
        .legacy_placement
        .and_then(|p| p.upright_rotator())
        .map(rotator_to_gltf_quat);
    nodes.push(GltfNode {
        name: Some(character.mesh.name.clone()),
        mesh: Some(mesh_index),
        skin: Some(0),
        children: Some(mesh_children),
        rotation: upright,
        ..Default::default()
    });
    for (i, bone) in character.skeleton.bones.iter().enumerate() {
        let kids: Vec<u32> = children[i].iter().map(|&c| c as u32 + 1).collect();
        nodes.push(GltfNode {
            name: Some(bone.name.clone()),
            children: if kids.is_empty() { None } else { Some(kids) },
            translation: Some(node_translations[i]),
            rotation: Some(node_rotations[i]),
            ..Default::default()
        });
    }
    // Sockets: child nodes of their bone. Socket rotations are true Unreal
    // rotations, which map to glTF like the (unflipped) root bone's.
    for socket in &character.mesh.sockets {
        let index = nodes.len() as u32;
        let Some(bone_node) = nodes.get_mut(socket.bone as usize + 1) else {
            continue;
        };
        bone_node.children.get_or_insert_with(Vec::new).push(index);
        nodes.push(GltfNode {
            name: Some(socket.name.clone()),
            translation: Some(transform_position(socket.translation)),
            rotation: Some(transform_rotation(socket.rotation, true)),
            ..Default::default()
        });
    }
    doc.nodes = nodes;

    // Skin.
    let ibm_accessor = doc.add_f32_matrix_accessor(&inverse_bind, bone_count, "MAT4");
    doc.skins.push(GltfSkin {
        inverse_bind_matrices: Some(ibm_accessor),
        skeleton: Some(1),
        joints,
    });

    // Animations.
    let mut animation_count = 0;
    for seq in &character.animations {
        if seq.tracks.is_empty() {
            continue;
        }
        doc.add_animation(seq, &character.skeleton);
        animation_count += 1;
    }
    for seq in &character.mesh.morph_sequences {
        doc.add_morph_animation(seq, character.mesh.morph_targets.len());
        animation_count += 1;
    }

    (
        doc,
        GltfStats {
            vertex_count: character.mesh.vertices.len(),
            index_count: character.mesh.indices.len(),
            bone_count,
            animation_count,
        },
    )
}

/// Export a standalone mesh (static or skinned, no animation) as glTF 2.0.
pub fn export_mesh(mesh: &IrSkeletalMesh, bin_uri: &str) -> Result<GltfDocument> {
    let mut doc = Document::new(bin_uri);
    let mesh_index = doc.add_mesh(mesh);
    doc.nodes.push(GltfNode {
        name: Some(mesh.name.clone()),
        mesh: Some(mesh_index),
        ..Default::default()
    });
    Ok(doc.finish(GltfStats {
        vertex_count: mesh.vertices.len(),
        index_count: mesh.indices.len(),
        bone_count: mesh.skeleton.bone_count(),
        animation_count: 0,
    }))
}

/// Export a level as one glTF scene: a root `Map` node whose children are one
/// node per entry of `meshes` placed at the origin (index 0 is the world BSP)
/// and one node per actor, carrying the actor's transform and, when the
/// actor draws a mesh, that mesh. Section `material_index` values index the
/// shared `slot_materials` / `slot_textures` lists. Actor class and name go
/// in node `extras`.
pub fn export_level(
    name: &str,
    world_meshes: &[IrSkeletalMesh],
    placed_meshes: &[IrSkeletalMesh],
    actors: &[(crate::ir::IrActor, Option<usize>)],
    slot_materials: &[Option<IrMaterial>],
    slot_textures: &[Option<IrTexture>],
    slot_normals: &[Option<IrTexture>],
    bin_uri: &str,
    texture_dir: &str,
) -> Result<GltfDocument> {
    export_level_with_lights(
        name,
        world_meshes,
        placed_meshes,
        actors,
        &[],
        slot_materials,
        slot_textures,
        slot_normals,
        bin_uri,
        texture_dir,
    )
}

/// Same as [`export_level`], plus punctual lights emitted via glTF's
/// `KHR_lights_punctual` extension (Point, Spot, Directional).
#[allow(clippy::too_many_arguments)]
pub fn export_level_with_lights(
    name: &str,
    world_meshes: &[IrSkeletalMesh],
    placed_meshes: &[IrSkeletalMesh],
    actors: &[(crate::ir::IrActor, Option<usize>)],
    lights: &[crate::ir::IrLight],
    slot_materials: &[Option<IrMaterial>],
    slot_textures: &[Option<IrTexture>],
    slot_normals: &[Option<IrTexture>],
    bin_uri: &str,
    texture_dir: &str,
) -> Result<GltfDocument> {
    use crate::ir::IrLightKind;

    let mut doc = Document::new(bin_uri);
    doc.nodes.push(GltfNode {
        name: Some(name.to_string()),
        ..Default::default()
    });
    let mut children = Vec::new();
    let mut stats = GltfStats::default();
    for mesh in world_meshes {
        let index = doc.add_mesh(mesh);
        stats.vertex_count += mesh.vertices.len();
        stats.index_count += mesh.indices.len();
        children.push(doc.nodes.len() as u32);
        doc.nodes.push(GltfNode {
            name: Some(mesh.name.clone()),
            mesh: Some(index),
            ..Default::default()
        });
    }
    let placed: Vec<u32> = placed_meshes
        .iter()
        .map(|mesh| doc.add_mesh_with_materials(mesh, slot_materials))
        .collect();
    for (actor, mesh) in actors {
        let mut extras = serde_json::json!({ "class": actor.class });
        if let Some(id) = actor.source_export {
            extras["unrealizer_source_export"] = serde_json::json!(id);
        }
        let scale = [
            actor.draw_scale * actor.draw_scale3d[0],
            actor.draw_scale * actor.draw_scale3d[2],
            actor.draw_scale * actor.draw_scale3d[1],
        ];
        children.push(doc.nodes.len() as u32);
        doc.nodes.push(GltfNode {
            name: Some(actor.name.clone()),
            mesh: mesh.and_then(|i| placed.get(i).copied()),
            translation: Some(transform_position(actor.location)),
            rotation: Some(rotator_to_gltf_quat(actor.rotation)),
            scale: (scale != [1.0, 1.0, 1.0]).then_some(scale),
            extras: Some(extras),
            ..Default::default()
        });
    }

    let sanitize = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
    let mut punctual_lights = Vec::new();
    for light in lights {
        let kind_str = match light.kind {
            IrLightKind::Point => "point",
            IrLightKind::Spot => "spot",
            IrLightKind::Directional => "directional",
            IrLightKind::Sky => continue,
        };
        let light_idx = punctual_lights.len();
        let color = light.color.map(|c| sanitize(c, 1.0).clamp(0.0, 1.0));
        let intensity = sanitize(light.intensity, 1.0).max(0.0);
        let radius = sanitize(light.radius, 0.0).max(0.0);
        let mut entry = serde_json::json!({
            "name": light.name,
            "type": kind_str,
            "color": color,
            "intensity": intensity,
        });
        if matches!(light.kind, IrLightKind::Point | IrLightKind::Spot) && radius > 0.0 {
            entry["range"] = serde_json::json!(radius * UNREAL_TO_GLTF_SCALE);
        }
        if light.kind == IrLightKind::Spot {
            let outer = sanitize(light.outer_cone_deg, 44.0)
                .clamp(0.1, 89.9)
                .to_radians();
            let inner = sanitize(light.inner_cone_deg, 0.0)
                .clamp(0.0, 89.8)
                .to_radians()
                .min(outer * 0.999);
            entry["spot"] = serde_json::json!({
                "innerConeAngle": inner,
                "outerConeAngle": outer,
            });
        }
        punctual_lights.push(entry);

        let rotation = matches!(light.kind, IrLightKind::Spot | IrLightKind::Directional)
            .then(|| light_rotator_to_gltf_quat(light.rotation));
        let mut extras = serde_json::json!({ "class": light.class });
        if let Some(link) = light.attachment {
            extras["unrealizer_source_export"] = serde_json::json!(link.source_export);
            extras["unrealizer_base_export"] = serde_json::json!(link.base_export);
        }
        if light.rendering != Default::default() {
            extras["unrealizer_ue3_light"] = serde_json::json!(light.rendering);
        }
        children.push(doc.nodes.len() as u32);
        doc.nodes.push(GltfNode {
            name: Some(light.name.clone()),
            translation: Some(transform_position(light.location)),
            rotation,
            extras: Some(extras),
            extensions: Some(serde_json::json!({
                "KHR_lights_punctual": { "light": light_idx }
            })),
            ..Default::default()
        });
    }
    if !punctual_lights.is_empty() {
        if !doc
            .extensions_used
            .iter()
            .any(|e| e == "KHR_lights_punctual")
        {
            doc.extensions_used.push("KHR_lights_punctual".to_string());
        }
        let root_ext = doc.extensions.get_or_insert_with(|| serde_json::json!({}));
        if let Some(obj) = root_ext.as_object_mut() {
            obj.insert(
                "KHR_lights_punctual".to_string(),
                serde_json::json!({ "lights": punctual_lights }),
            );
        }
    }

    doc.nodes[0].children = (!children.is_empty()).then_some(children);
    doc.add_slot_materials(slot_materials, slot_textures, slot_normals, texture_dir);
    Ok(doc.finish(stats))
}

fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// Orientation for glTF `KHR_lights_punctual` nodes: glTF lights shine along
/// `-Z`, whereas Unreal lights shine along `+X`. Composes `-90°` around `+Y`
/// (`-Z -> +X`) before applying the actor's glTF rotation.
fn light_rotator_to_gltf_quat(rotation: [i32; 3]) -> [f32; 4] {
    let q_minus_z_to_plus_x = [
        0.0,
        -std::f32::consts::FRAC_1_SQRT_2,
        0.0,
        std::f32::consts::FRAC_1_SQRT_2,
    ];
    quat_mul(rotator_to_gltf_quat(rotation), q_minus_z_to_plus_x)
}

/// An Unreal `FRotator` as a glTF-space quaternion `(x, y, z, w)`: the
/// Unreal rotation matrix conjugated by the Y/Z axis swap.
fn rotator_to_gltf_quat(rotation: [i32; 3]) -> [f32; 4] {
    let rows = crate::ir::math::rotator_axes(rotation[0], rotation[1], rotation[2]);
    // Unreal column-vector matrix: M[r][c] = rows[c][r]. Swap Y/Z on both
    // sides (S M S) to get the glTF-space matrix.
    let swap = |i: usize| [0, 2, 1][i];
    let m = |r: usize, c: usize| rows[swap(c)][swap(r)];
    let trace = m(0, 0) + m(1, 1) + m(2, 2);
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (m(2, 1) - m(1, 2)) / s,
            (m(0, 2) - m(2, 0)) / s,
            (m(1, 0) - m(0, 1)) / s,
            0.25 * s,
        ]
    } else if m(0, 0) > m(1, 1) && m(0, 0) > m(2, 2) {
        let s = (1.0 + m(0, 0) - m(1, 1) - m(2, 2)).sqrt() * 2.0;
        [
            0.25 * s,
            (m(0, 1) + m(1, 0)) / s,
            (m(0, 2) + m(2, 0)) / s,
            (m(2, 1) - m(1, 2)) / s,
        ]
    } else if m(1, 1) > m(2, 2) {
        let s = (1.0 + m(1, 1) - m(0, 0) - m(2, 2)).sqrt() * 2.0;
        [
            (m(0, 1) + m(1, 0)) / s,
            0.25 * s,
            (m(1, 2) + m(2, 1)) / s,
            (m(0, 2) - m(2, 0)) / s,
        ]
    } else {
        let s = (1.0 + m(2, 2) - m(0, 0) - m(1, 1)).sqrt() * 2.0;
        [
            (m(0, 2) + m(2, 0)) / s,
            (m(1, 2) + m(2, 1)) / s,
            0.25 * s,
            (m(1, 0) - m(0, 1)) / s,
        ]
    };
    let len = q.iter().map(|v| v * v).sum::<f32>().sqrt();
    q.map(|v| v / len)
}

// ---------------------------------------------------------------------------
// Coordinate conversion (UEViewer ExportGLTF.cpp)
// ---------------------------------------------------------------------------

fn alpha_mode_for(blend_mode: BlendMode) -> &'static str {
    match blend_mode {
        BlendMode::Translucent | BlendMode::Additive => "BLEND",
        BlendMode::Masked => "MASK",
        BlendMode::Opaque | BlendMode::Modulate => "OPAQUE",
    }
}

const UNREAL_TO_GLTF_SCALE: f32 = 0.01;

fn transform_position(p: [f32; 3]) -> [f32; 3] {
    [p[0], p[2], p[1]].map(|v| v * UNREAL_TO_GLTF_SCALE)
}

fn transform_rotation(q: [f32; 4], conjugate_root: bool) -> [f32; 4] {
    let mut r = [q[0], q[2], q[1], q[3]]; // swap Y/Z
    if conjugate_root {
        r[0] = -r[0];
        r[1] = -r[1];
        r[2] = -r[2];
    }
    r
}

// ---------------------------------------------------------------------------
// JSON model
// ---------------------------------------------------------------------------

#[derive(Serialize)]
struct GltfRoot {
    asset: GltfAsset,
    scene: u32,
    scenes: Vec<GltfScene>,
    nodes: Vec<GltfNode>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skins: Vec<GltfSkin>,
    meshes: Vec<GltfMesh>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    materials: Vec<GltfMaterial>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    textures: Vec<GltfTexture>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<GltfImage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    samplers: Vec<GltfSampler>,
    buffers: Vec<GltfBuffer>,
    #[serde(rename = "bufferViews")]
    buffer_views: Vec<GltfBufferView>,
    accessors: Vec<GltfAccessor>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    animations: Vec<GltfAnimation>,
    #[serde(rename = "extensionsUsed", skip_serializing_if = "Vec::is_empty")]
    extensions_used: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extensions: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct GltfAsset {
    version: &'static str,
    generator: &'static str,
}

#[derive(Serialize)]
struct GltfScene {
    nodes: Vec<u32>,
}

#[derive(Serialize, Default)]
struct GltfNode {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mesh: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skin: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    children: Option<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    translation: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rotation: Option<[f32; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<[f32; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extras: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extensions: Option<serde_json::Value>,
}

#[derive(Serialize)]
struct GltfSkin {
    #[serde(
        rename = "inverseBindMatrices",
        skip_serializing_if = "Option::is_none"
    )]
    inverse_bind_matrices: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    skeleton: Option<u32>,
    joints: Vec<u32>,
}

#[derive(Serialize)]
struct GltfMesh {
    name: String,
    primitives: Vec<GltfPrimitive>,
}

#[derive(Serialize)]
struct GltfPrimitive {
    attributes: HashMap<String, u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    indices: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    material: Option<u32>,
    mode: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    targets: Vec<HashMap<String, u32>>,
    /// The section's material slot index, kept around so `export_closure` can
    /// fill in `material` once the slot materials are known. Not serialized.
    #[serde(skip)]
    material_slot: i32,
}

#[derive(Serialize)]
struct GltfMaterial {
    name: String,
    #[serde(rename = "pbrMetallicRoughness")]
    pbr_metallic_roughness: GltfPbrMetallicRoughness,
    #[serde(rename = "normalTexture", skip_serializing_if = "Option::is_none")]
    normal_texture: Option<GltfTextureRef>,
    #[serde(rename = "emissiveTexture", skip_serializing_if = "Option::is_none")]
    emissive_texture: Option<GltfTextureRef>,
    #[serde(rename = "emissiveFactor", skip_serializing_if = "Option::is_none")]
    emissive_factor: Option<[f32; 3]>,
    #[serde(rename = "alphaMode")]
    alpha_mode: &'static str,
    #[serde(rename = "alphaCutoff", skip_serializing_if = "Option::is_none")]
    alpha_cutoff: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extensions: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    extras: Option<serde_json::Value>,
    #[serde(rename = "doubleSided")]
    double_sided: bool,
}

#[derive(Serialize)]
struct GltfPbrMetallicRoughness {
    #[serde(rename = "baseColorFactor")]
    base_color_factor: [f32; 4],
    #[serde(rename = "baseColorTexture", skip_serializing_if = "Option::is_none")]
    base_color_texture: Option<GltfTextureRef>,
    #[serde(rename = "roughnessFactor")]
    roughness_factor: f32,
    #[serde(rename = "metallicFactor")]
    metallic_factor: f32,
}

#[derive(Serialize)]
struct GltfTextureRef {
    index: u32,
}

#[derive(Serialize)]
struct GltfTexture {
    sampler: u32,
    source: u32,
}

#[derive(Serialize)]
struct GltfImage {
    uri: String,
}

#[derive(Serialize)]
struct GltfSampler {
    #[serde(rename = "magFilter")]
    mag_filter: u32,
    #[serde(rename = "minFilter")]
    min_filter: u32,
    #[serde(rename = "wrapS")]
    wrap_s: u32,
    #[serde(rename = "wrapT")]
    wrap_t: u32,
}

#[derive(Serialize)]
struct GltfBuffer {
    #[serde(rename = "byteLength")]
    byte_length: u32,
    uri: String,
}

#[derive(Serialize)]
struct GltfBufferView {
    buffer: u32,
    #[serde(rename = "byteOffset")]
    byte_offset: u32,
    #[serde(rename = "byteLength")]
    byte_length: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<u32>,
}

#[derive(Serialize)]
struct GltfAccessor {
    #[serde(rename = "bufferView", skip_serializing_if = "Option::is_none")]
    buffer_view: Option<u32>,
    #[serde(rename = "byteOffset", skip_serializing_if = "Option::is_none")]
    byte_offset: Option<u32>,
    #[serde(rename = "componentType")]
    component_type: u32,
    count: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<Vec<f32>>,
}

#[derive(Serialize)]
struct GltfAnimation {
    name: String,
    samplers: Vec<GltfAnimationSampler>,
    channels: Vec<GltfAnimationChannel>,
}

#[derive(Serialize)]
struct GltfAnimationSampler {
    input: u32,
    output: u32,
    interpolation: &'static str,
}

#[derive(Serialize)]
struct GltfAnimationChannel {
    sampler: u32,
    target: GltfAnimationTarget,
}

#[derive(Serialize)]
struct GltfAnimationTarget {
    node: u32,
    path: &'static str,
}

// ---------------------------------------------------------------------------
// Builder
// ---------------------------------------------------------------------------

struct Document {
    bin: Vec<u8>,
    buffer_views: Vec<GltfBufferView>,
    accessors: Vec<GltfAccessor>,
    meshes: Vec<GltfMesh>,
    materials: Vec<GltfMaterial>,
    textures: Vec<GltfTexture>,
    images: Vec<GltfImage>,
    samplers: Vec<GltfSampler>,
    nodes: Vec<GltfNode>,
    skins: Vec<GltfSkin>,
    animations: Vec<GltfAnimation>,
    bin_uri: String,
    extensions_used: Vec<String>,
    extensions: Option<serde_json::Value>,
}

impl Document {
    fn new(bin_uri: &str) -> Self {
        Document {
            bin: Vec::new(),
            buffer_views: Vec::new(),
            accessors: Vec::new(),
            meshes: Vec::new(),
            materials: Vec::new(),
            textures: Vec::new(),
            images: Vec::new(),
            samplers: Vec::new(),
            nodes: Vec::new(),
            skins: Vec::new(),
            animations: Vec::new(),
            bin_uri: bin_uri.to_string(),
            extensions_used: Vec::new(),
            extensions: None,
        }
    }

    fn align4(&mut self) {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
    }

    /// Allocate a buffer view and accessor header and reserve `byte_len` bytes
    /// directly inside `self.bin`, avoiding intermediate per-accessor `Vec<u8>`.
    fn begin_accessor(
        &mut self,
        byte_len: usize,
        component_type: u32,
        count: usize,
        kind: &'static str,
        target: Option<u32>,
    ) -> u32 {
        self.align4();
        let byte_offset = self.bin.len() as u32;
        self.bin.reserve(byte_len);
        let view = self.buffer_views.len() as u32;
        self.buffer_views.push(GltfBufferView {
            buffer: 0,
            byte_offset,
            byte_length: byte_len as u32,
            target,
        });
        let accessor = self.accessors.len() as u32;
        self.accessors.push(GltfAccessor {
            buffer_view: Some(view),
            byte_offset: None,
            component_type,
            count: count as u32,
            kind,
            min: None,
            max: None,
        });
        accessor
    }

    fn add_f32_vec_accessor(&mut self, data: &[f32], components: usize, kind: &'static str) -> u32 {
        let accessor = self.begin_accessor(
            data.len() * 4,
            FLOAT,
            data.len() / components,
            kind,
            Some(ARRAY_BUFFER),
        );
        for v in data {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        accessor
    }

    /// Animation sampler output: same layout as a vertex attribute, but its
    /// buffer view must not carry the ARRAY_BUFFER target.
    fn add_f32_anim_output(&mut self, data: &[f32], components: usize, kind: &'static str) -> u32 {
        let accessor =
            self.begin_accessor(data.len() * 4, FLOAT, data.len() / components, kind, None);
        for v in data {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        accessor
    }

    fn add_u16_vec_accessor(&mut self, data: &[u16], components: usize, kind: &'static str) -> u32 {
        let accessor = self.begin_accessor(
            data.len() * 2,
            UNSIGNED_SHORT,
            data.len() / components,
            kind,
            Some(ARRAY_BUFFER),
        );
        for v in data {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        accessor
    }

    fn add_u32_scalar_accessor(&mut self, data: &[u32]) -> u32 {
        let accessor = self.begin_accessor(
            data.len() * 4,
            UNSIGNED_INT,
            data.len(),
            "SCALAR",
            Some(ELEMENT_ARRAY_BUFFER),
        );
        for v in data {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        accessor
    }

    fn add_f32_scalar_accessor(&mut self, data: &[f32]) -> u32 {
        let accessor = self.begin_accessor(data.len() * 4, FLOAT, data.len(), "SCALAR", None);
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in data {
            lo = lo.min(v);
            hi = hi.max(v);
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        // glTF requires min/max on animation sampler inputs (every scalar
        // float accessor here is one, or a weights output).
        if !data.is_empty() {
            if let Some(acc) = self.accessors.get_mut(accessor as usize) {
                acc.min = Some(vec![lo]);
                acc.max = Some(vec![hi]);
            }
        }
        accessor
    }

    fn add_f32_matrix_accessor(&mut self, data: &[f32], count: usize, kind: &'static str) -> u32 {
        let accessor = self.begin_accessor(data.len() * 4, FLOAT, count, kind, None);
        for v in data {
            self.bin.extend_from_slice(&v.to_le_bytes());
        }
        accessor
    }

    fn add_mesh(&mut self, mesh: &IrSkeletalMesh) -> u32 {
        self.add_mesh_with_materials(mesh, &[])
    }

    fn add_mesh_with_materials(
        &mut self,
        mesh: &IrSkeletalMesh,
        slot_materials: &[Option<IrMaterial>],
    ) -> u32 {
        // Vertex attributes (shared across all primitives).
        let mut positions = Vec::with_capacity(mesh.vertices.len() * 3);
        let mut normals = Vec::with_capacity(mesh.vertices.len() * 3);
        let mut uvs = Vec::with_capacity(mesh.vertices.len() * 2);
        let mut joints = Vec::with_capacity(mesh.vertices.len() * 4);
        let mut weights = Vec::with_capacity(mesh.vertices.len() * 4);

        let mut pos_min = [f32::INFINITY; 3];
        let mut pos_max = [f32::NEG_INFINITY; 3];

        let fallback_normals = crate::ir::mesh::has_placeholder_normals(mesh)
            .then(|| crate::ir::mesh::smooth_vertex_normals(mesh));

        for (vi, v) in mesh.vertices.iter().enumerate() {
            let p = transform_position(v.position);
            for k in 0..3 {
                positions.push(p[k]);
                pos_min[k] = pos_min[k].min(p[k]);
                pos_max[k] = pos_max[k].max(p[k]);
            }
            let raw_n = fallback_normals.as_ref().map_or(v.normal, |calc| calc[vi]);
            let n = [raw_n[0], raw_n[2], raw_n[1]];
            normals.extend_from_slice(&unit_normal(n));
            // Some shipped meshes carry NaN UVs; glTF forbids non-finite floats.
            uvs.extend(v.uv.map(|c| if c.is_finite() { c } else { 0.0 }));
            // glTF JOINTS_0/WEIGHTS_0 are VEC4: merge duplicate bones, keep
            // the 4 heaviest influences and renormalize them to sum to 1.
            let mut merged: Vec<(u32, f32)> = Vec::with_capacity(v.influences.len());
            for inf in &v.influences {
                match merged.iter_mut().find(|(b, _)| *b == inf.bone) {
                    Some(entry) => entry.1 += inf.weight,
                    None => merged.push((inf.bone, inf.weight)),
                }
            }
            merged.sort_by(|a, b| b.1.total_cmp(&a.1));
            merged.truncate(4);
            let total: f32 = merged.iter().map(|(_, w)| *w).sum();
            for k in 0..4 {
                match merged.get(k) {
                    Some(&(bone, weight)) if total > 0.0 => {
                        joints.push(bone as u16);
                        weights.push(weight / total);
                    }
                    _ => {
                        joints.push(0);
                        weights.push(0.0);
                    }
                }
            }
        }

        let position_accessor = self.add_f32_vec_accessor(&positions, 3, "VEC3");
        let normal_accessor = self.add_f32_vec_accessor(&normals, 3, "VEC3");
        let tangent_accessor = mesh
            .vertices
            .iter()
            .zip(normals.chunks_exact(3))
            .map(|(vertex, normal)| transform_tangent(vertex.tangent?, normal))
            .collect::<Option<Vec<_>>>()
            .filter(|tangents| !tangents.is_empty())
            .map(|tangents| self.add_f32_vec_accessor(tangents.as_flattened(), 4, "VEC4"));
        let uv_accessor = self.add_f32_vec_accessor(&uvs, 2, "VEC2");
        let additional_uv_accessors: Vec<_> = mesh
            .additional_uvs
            .iter()
            .take_while(|channel| channel.len() == mesh.vertices.len())
            .enumerate()
            .map(|(index, channel)| {
                let values: Vec<_> = channel
                    .as_flattened()
                    .iter()
                    .map(|&value| if value.is_finite() { value } else { 0.0 })
                    .collect();
                (
                    format!("TEXCOORD_{}", index + 1),
                    self.add_f32_vec_accessor(&values, 2, "VEC2"),
                )
            })
            .collect();
        let skinned = mesh.vertices.iter().any(|v| !v.influences.is_empty());
        let (joints_accessor, weights_accessor) = if skinned {
            (
                Some(self.add_u16_vec_accessor(&joints, 4, "VEC4")),
                Some(self.add_f32_vec_accessor(&weights, 4, "VEC4")),
            )
        } else {
            (None, None)
        };
        if let Some(acc) = self.accessors.get_mut(position_accessor as usize) {
            acc.min = Some(pos_min.to_vec());
            acc.max = Some(pos_max.to_vec());
        }

        // Morph targets (vertex animation). Each target's POSITION accessor
        // holds per-vertex deltas, transformed the same way as base positions.
        let mut targets = Vec::with_capacity(mesh.morph_targets.len());
        for morph in &mesh.morph_targets {
            let mut deltas = Vec::with_capacity(morph.position_deltas.len() * 3);
            for d in &morph.position_deltas {
                let t = transform_position(*d);
                deltas.extend_from_slice(&t);
            }
            let delta_accessor = self.add_f32_vec_accessor(&deltas, 3, "VEC3");
            // glTF requires bounds on every POSITION accessor, targets included.
            let (mut lo, mut hi) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
            for d in deltas.chunks_exact(3) {
                for k in 0..3 {
                    lo[k] = lo[k].min(d[k]);
                    hi[k] = hi[k].max(d[k]);
                }
            }
            if let Some(acc) = self.accessors.get_mut(delta_accessor as usize) {
                acc.min = Some(lo.to_vec());
                acc.max = Some(hi.to_vec());
            }
            let mut target = HashMap::new();
            target.insert("POSITION".to_string(), delta_accessor);
            targets.push(target);
        }

        // One primitive per section, each with its own index accessor.
        let mut primitives = Vec::new();
        let mut color_accessor = None;
        for section in &mesh.sections {
            let start = section.first_index as usize;
            let end = start + section.index_count as usize;
            let index_slice =
                &mesh.indices[start.min(mesh.indices.len())..end.min(mesh.indices.len())];
            let index_accessor = self.add_u32_scalar_accessor(index_slice);
            let mut attributes = HashMap::new();
            attributes.insert("POSITION".to_string(), position_accessor);
            attributes.insert("NORMAL".to_string(), normal_accessor);
            if let Some(tangent) = tangent_accessor {
                attributes.insert("TANGENT".to_string(), tangent);
            }
            attributes.insert("TEXCOORD_0".to_string(), uv_accessor);
            attributes.extend(additional_uv_accessors.iter().cloned());
            if !mesh.vertex_colors.is_empty()
                && mesh.vertex_colors.len() == mesh.vertices.len()
                && slot_materials
                    .get(section.material_index as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|material| material.uses_vertex_color)
            {
                let accessor = color_accessor.get_or_insert_with(|| {
                    let colors: Vec<_> = mesh
                        .vertex_colors
                        .as_flattened()
                        .iter()
                        .map(|&value| f32::from(value) / 255.0)
                        .collect();
                    self.add_f32_vec_accessor(&colors, 4, "VEC4")
                });
                attributes.insert("COLOR_0".to_string(), *accessor);
            }
            if let (Some(j), Some(w)) = (joints_accessor, weights_accessor) {
                attributes.insert("JOINTS_0".to_string(), j);
                attributes.insert("WEIGHTS_0".to_string(), w);
            }
            primitives.push(GltfPrimitive {
                attributes,
                indices: Some(index_accessor),
                material: None,
                mode: 4,
                targets: targets.clone(),
                material_slot: section.material_index,
            });
        }
        if primitives.is_empty() {
            // A mesh with no sections still exports its vertices.
            let mut attributes = HashMap::new();
            attributes.insert("POSITION".to_string(), position_accessor);
            primitives.push(GltfPrimitive {
                attributes,
                indices: None,
                material: None,
                mode: 4,
                targets,
                material_slot: -1,
            });
        }

        let index = self.meshes.len() as u32;
        self.meshes.push(GltfMesh {
            name: mesh.name.clone(),
            primitives,
        });
        index
    }

    fn add_animation(&mut self, seq: &crate::ir::IrAnimSequence, skeleton: &IrSkeleton) {
        let mut samplers = Vec::new();
        let mut channels = Vec::new();

        for track in &seq.tracks {
            if track.bone >= skeleton.bone_count() || track.times.is_empty() {
                continue;
            }
            let node = track.bone as u32 + 1;
            let times_accessor = self.add_f32_scalar_accessor(&track.times);

            if !track.rotations.is_empty() {
                let mut rotations = Vec::with_capacity(track.rotations.len() * 4);
                for q in &track.rotations {
                    rotations.extend_from_slice(&transform_rotation(*q, track.bone == 0));
                }
                let output = self.add_f32_anim_output(&rotations, 4, "VEC4");
                let sampler = samplers.len() as u32;
                samplers.push(GltfAnimationSampler {
                    input: times_accessor,
                    output,
                    interpolation: "LINEAR",
                });
                channels.push(GltfAnimationChannel {
                    sampler,
                    target: GltfAnimationTarget {
                        node,
                        path: "rotation",
                    },
                });
            }

            if !track.translations.is_empty() {
                let mut translations = Vec::with_capacity(track.translations.len() * 3);
                for p in &track.translations {
                    translations.extend_from_slice(&transform_position(*p));
                }
                let output = self.add_f32_anim_output(&translations, 3, "VEC3");
                let sampler = samplers.len() as u32;
                samplers.push(GltfAnimationSampler {
                    input: times_accessor,
                    output,
                    interpolation: "LINEAR",
                });
                channels.push(GltfAnimationChannel {
                    sampler,
                    target: GltfAnimationTarget {
                        node,
                        path: "translation",
                    },
                });
            }
        }

        self.animations.push(GltfAnimation {
            name: seq.name.clone(),
            samplers,
            channels,
        });
    }

    /// Vertex animation: one `weights` channel on the mesh node (node 0).
    /// Mesh frame `f > 0` is morph target `f - 1` at weight 1 (frame 0 is the
    /// base pose, all weights 0); LINEAR interpolation between one-hot keys
    /// blends neighbouring frames the way the engine does.
    fn add_morph_animation(&mut self, seq: &crate::ir::IrMorphSequence, target_count: usize) {
        if target_count == 0 || seq.num_frames == 0 {
            return;
        }
        let rate = if seq.rate > 0.0 { seq.rate } else { 30.0 };
        let times: Vec<f32> = (0..seq.num_frames).map(|k| k as f32 / rate).collect();
        let mut weights = vec![0.0f32; seq.num_frames as usize * target_count];
        for k in 0..seq.num_frames as usize {
            let frame = seq.start_frame as usize + k;
            if frame > 0 && frame <= target_count {
                weights[k * target_count + frame - 1] = 1.0;
            }
        }
        let input = self.add_f32_scalar_accessor(&times);
        let output = self.add_f32_scalar_accessor(&weights);
        self.animations.push(GltfAnimation {
            name: seq.name.clone(),
            samplers: vec![GltfAnimationSampler {
                input,
                output,
                interpolation: "LINEAR",
            }],
            channels: vec![GltfAnimationChannel {
                sampler: 0,
                target: GltfAnimationTarget {
                    node: 0,
                    path: "weights",
                },
            }],
        });
    }

    /// Build one glTF material per slot and wire up images/textures/sampler
    /// for resolved slot textures, then set each primitive's `material` from
    /// its section's slot index.
    fn add_slot_materials(
        &mut self,
        slot_materials: &[Option<IrMaterial>],
        slot_textures: &[Option<IrTexture>],
        slot_normals: &[Option<IrTexture>],
        texture_dir: &str,
    ) {
        let have_textures = slot_textures
            .iter()
            .chain(slot_normals)
            .any(Option::is_some);
        let sampler_index = if have_textures {
            self.samplers.push(GltfSampler {
                mag_filter: LINEAR,
                min_filter: LINEAR_MIPMAP_LINEAR,
                wrap_s: REPEAT,
                wrap_t: REPEAT,
            });
            Some(0u32)
        } else {
            None
        };

        let mut texture_by_name: HashMap<String, u32> = HashMap::new();
        let mut tex_alloc = TextureFileAllocator::new();
        for (i, material) in slot_materials.iter().enumerate() {
            let name = material
                .as_ref()
                .map(|m| m.name.clone())
                .unwrap_or_else(|| format!("Slot{i}"));
            let (
                base_color_factor,
                roughness_factor,
                metallic_factor,
                alpha_mode,
                alpha_cutoff,
                double_sided,
                emissive_color,
                unlit,
                has_emissive_map,
            ) = match material {
                Some(m) => {
                    let am = alpha_mode_for(m.blend_mode);
                    (
                        m.base_color_tint,
                        m.roughness,
                        m.metallic,
                        am,
                        (am == "MASK").then_some(m.alpha_cutoff),
                        m.two_sided,
                        [
                            m.emissive_color[0],
                            m.emissive_color[1],
                            m.emissive_color[2],
                        ],
                        m.unlit,
                        m.emissive_map.is_some(),
                    )
                }
                None => (
                    [1.0, 1.0, 1.0, 1.0],
                    0.8,
                    0.0,
                    "OPAQUE",
                    None,
                    false,
                    [0.0, 0.0, 0.0],
                    false,
                    false,
                ),
            };

            let mut texture_ref = |tex: &IrTexture| {
                let index = *texture_by_name.entry(tex.name.clone()).or_insert_with(|| {
                    let (file_name, _) = tex_alloc.file_name_for(&tex.name);
                    let image_index = self.images.len() as u32;
                    self.images.push(GltfImage {
                        uri: format!("{texture_dir}/{file_name}"),
                    });
                    let texture_index = self.textures.len() as u32;
                    self.textures.push(GltfTexture {
                        sampler: sampler_index.expect("sampler present when a texture resolved"),
                        source: image_index,
                    });
                    texture_index
                });
                GltfTextureRef { index }
            };
            let base_color_texture = slot_textures
                .get(i)
                .and_then(Option::as_ref)
                .map(&mut texture_ref);
            let normal_texture = slot_normals
                .get(i)
                .and_then(Option::as_ref)
                .map(&mut texture_ref);
            let (emissive_texture, emissive_factor) = if unlit {
                let tex = base_color_texture
                    .as_ref()
                    .map(|r| GltfTextureRef { index: r.index });
                let factor = if emissive_color != [0.0, 0.0, 0.0] {
                    Some(emissive_color)
                } else if tex.is_some() {
                    Some([1.0, 1.0, 1.0])
                } else {
                    None
                };
                (tex, factor)
            } else if emissive_color != [0.0, 0.0, 0.0] && !has_emissive_map {
                (None, Some(emissive_color))
            } else {
                (None, None)
            };

            let extensions = material.as_ref().filter(|m| m.unlit).map(|_| {
                let name = "KHR_materials_unlit";
                if !self
                    .extensions_used
                    .iter()
                    .any(|extension| extension == name)
                {
                    self.extensions_used.push(name.to_string());
                }
                serde_json::json!({ name: {} })
            });
            let extras = material
                .as_ref()
                .filter(|m| m.blend_mode == BlendMode::Additive)
                .map(|_| serde_json::json!({ "unrealizer_ue3_blend": "additive" }));
            self.materials.push(GltfMaterial {
                name,
                pbr_metallic_roughness: GltfPbrMetallicRoughness {
                    base_color_factor,
                    base_color_texture,
                    roughness_factor,
                    metallic_factor,
                },
                normal_texture,
                emissive_texture,
                emissive_factor,
                alpha_mode,
                alpha_cutoff,
                extensions,
                extras,
                double_sided,
            });
        }

        let slot_count = self.materials.len() as i32;
        for mesh in &mut self.meshes {
            for primitive in &mut mesh.primitives {
                if primitive.material_slot >= 0 && primitive.material_slot < slot_count {
                    primitive.material = Some(primitive.material_slot as u32);
                }
            }
        }
    }

    fn finish(self, stats: GltfStats) -> GltfDocument {
        let byte_length = self.bin.len() as u32;
        let root = GltfRoot {
            asset: GltfAsset {
                version: "2.0",
                generator: "unrealizer",
            },
            scene: 0,
            scenes: vec![GltfScene { nodes: vec![0] }],
            nodes: self.nodes,
            skins: self.skins,
            meshes: self.meshes,
            materials: self.materials,
            textures: self.textures,
            images: self.images,
            samplers: self.samplers,
            buffers: vec![GltfBuffer {
                byte_length,
                uri: self.bin_uri,
            }],
            buffer_views: self.buffer_views,
            accessors: self.accessors,
            animations: self.animations,
            extensions_used: self.extensions_used,
            extensions: self.extensions,
        };
        let json = serde_json::to_string_pretty(&root).expect("glTF JSON serialization");
        GltfDocument {
            json,
            bin: self.bin,
            stats,
        }
    }
}

// Swapping Y and Z reflects the basis. The exported normal map also flips
// its green channel, so we keep the authored bitangent sign in glTF.
fn transform_tangent([x, y, z, sign]: [f32; 4], normal: &[f32]) -> Option<[f32; 4]> {
    let [nx, ny, nz] = [normal[0], normal[1], normal[2]];
    let projection = x * nx + z * ny + y * nz;
    let [tx, ty, tz] = [
        x - nx * projection,
        z - ny * projection,
        y - nz * projection,
    ];
    let length = (tx * tx + ty * ty + tz * tz).sqrt();
    (length.is_finite() && length > 1e-6).then(|| [tx / length, ty / length, tz / length, sign])
}

/// glTF requires unit-length normals. Source meshes sometimes carry zero
/// or unnormalized ones (degenerate UE2 static mesh triangles); those get
/// normalized, and a zero normal falls back to +Y.
fn unit_normal(n: [f32; 3]) -> [f32; 3] {
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len.is_finite() && len > 1e-6 {
        [n[0] / len, n[1] / len, n[2] / len]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::closure::CharacterSource;
    use crate::ir::material::IrMaterial;
    use crate::ir::{IrMeshMaterial, IrMeshSection, IrTextureMip};

    fn two_slot_character() -> IrCharacter {
        let mut character = IrCharacter::new("Test");
        character.mesh.materials = vec![IrMeshMaterial::default(), IrMeshMaterial::default()];
        character.mesh.sections = vec![
            IrMeshSection {
                material_index: 0,
                first_index: 0,
                index_count: 0,
            },
            IrMeshSection {
                material_index: 1,
                first_index: 0,
                index_count: 0,
            },
        ];
        character
    }

    fn one_pixel_texture(name: &str) -> IrTexture {
        let mut texture = IrTexture::new(name);
        texture
            .push_mip(IrTextureMip::new(1, 1, vec![255, 255, 255, 255]).unwrap())
            .unwrap();
        texture
    }

    fn two_slot_closure() -> CharacterClosure {
        let mut closure = CharacterClosure::new(
            CharacterSource::Ue2Package {
                path: "Test.ukx".into(),
                package_name: "Test".into(),
                object_name: None,
            },
            two_slot_character(),
        );
        closure.materials = vec![Some(IrMaterial::new("Mat0")), None];
        closure.textures = vec![Some(one_pixel_texture("Tex0")), None];
        closure
    }

    #[test]
    fn placed_mesh_vertex_colors_are_bound_only_to_materials_using_them() {
        let mut mesh = two_slot_character().mesh;
        mesh.add_vertex(crate::ir::mesh::IrVertex::new([0.0; 3], [0.0; 2]));
        mesh.vertex_colors = vec![[255, 0, 0, 128]; mesh.vertices.len()];
        let mut flare = IrMaterial::new("Flare");
        flare.uses_vertex_color = true;
        let slots = [Some(flare), Some(IrMaterial::new("Wall"))];
        let mut document = Document::new("map.bin");
        document.add_mesh_with_materials(&mesh, &slots);
        let primitives = &document.meshes[0].primitives;
        assert!(primitives[0].attributes.contains_key("COLOR_0"));
        assert!(!primitives[1].attributes.contains_key("COLOR_0"));
    }

    #[test]
    fn unlit_blend_keeps_the_native_mode_and_mask_cutoff() {
        let mut closure = two_slot_closure();
        let mut additive = IrMaterial::new("Beam");
        additive.blend_mode = BlendMode::Additive;
        additive.unlit = true;
        let mut masked = IrMaterial::new("Fence");
        masked.blend_mode = BlendMode::Masked;
        masked.alpha_cutoff = 0.35;
        closure.materials = vec![Some(additive), Some(masked)];
        let doc = export_closure(&closure, "char.bin", "textures").unwrap();
        let root: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        let mats = &root["materials"];
        assert_eq!(mats[0]["alphaMode"], "BLEND");
        assert!(mats[0]["extensions"]["KHR_materials_unlit"].is_object());
        assert_eq!(mats[0]["extras"]["unrealizer_ue3_blend"], "additive");
        assert_eq!(root["extensionsUsed"][0], "KHR_materials_unlit");
        assert_eq!(mats[1]["alphaMode"], "MASK");
        assert_eq!(mats[1]["alphaCutoff"], 0.35);
    }

    #[test]
    fn export_closure_builds_one_material_per_slot() {
        let closure = two_slot_closure();
        let doc = export_closure(&closure, "char.bin", "textures").expect("export closure");
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();

        assert_eq!(json["materials"].as_array().unwrap().len(), 2);
        let images = json["images"].as_array().unwrap();
        assert_eq!(images.len(), 1);
        assert!(images[0]["uri"].as_str().unwrap().starts_with("textures/"));

        let primitives = json["meshes"][0]["primitives"].as_array().unwrap();
        assert_eq!(primitives[0]["material"], 0);
        assert_eq!(primitives[1]["material"], 1);
    }

    #[test]
    fn export_closure_emits_mask_cutoff_double_sided_and_emissive() {
        let mut closure = two_slot_closure();
        let mut mask_mat = IrMaterial::new("LeafMask");
        mask_mat.blend_mode = BlendMode::Masked;
        mask_mat.alpha_cutoff = 0.25;
        mask_mat.two_sided = true;

        let mut glow_mat = IrMaterial::new("UnlitGlow");
        glow_mat.unlit = true;

        closure.materials = vec![Some(mask_mat), Some(glow_mat)];
        closure.textures = vec![
            Some(one_pixel_texture("LeafTex")),
            Some(one_pixel_texture("GlowTex")),
        ];
        let doc = export_closure(&closure, "char.bin", "textures").expect("export closure");
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        let mats = json["materials"].as_array().unwrap();
        assert_eq!(mats[0]["alphaMode"], "MASK");
        assert!((mats[0]["alphaCutoff"].as_f64().unwrap() - 0.25).abs() < 1e-6);
        assert_eq!(mats[0]["doubleSided"], true);
        assert!(mats[0].get("emissiveFactor").is_none());

        assert_eq!(mats[1]["alphaMode"], "OPAQUE");
        assert!(mats[1].get("alphaCutoff").is_none());
        assert_eq!(
            mats[1]["emissiveFactor"],
            serde_json::json!([1.0, 1.0, 1.0])
        );
        assert!(mats[1]["emissiveTexture"]["index"].is_number());

        // Lit shader with separate emissive_map must not reuse base_color_texture as emissiveTexture.
        let mut lit_glow = IrMaterial::new("LitWithGlowMap");
        lit_glow.emissive_map = Some("GlowMask".into());
        lit_glow.emissive_color = [1.0; 4];
        closure.materials = vec![Some(lit_glow)];
        closure.textures = vec![Some(one_pixel_texture("DiffuseTex"))];
        let doc = export_closure(&closure, "char.bin", "textures").expect("export closure");
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        let m0 = &json["materials"][0];
        assert!(m0.get("emissiveTexture").is_none());
        assert!(m0.get("emissiveFactor").is_none());
    }

    #[test]
    fn export_character_has_no_materials_key() {
        let character = two_slot_character();
        let doc = export_character(&character, "char.bin").expect("export character");
        assert!(!doc.json.contains("\"materials\""));
    }

    #[test]
    fn normals_are_written_unit_length() {
        assert_eq!(unit_normal([0.0, 0.0, 0.0]), [0.0, 1.0, 0.0]);
        assert_eq!(unit_normal([0.0, 2.0, 0.0]), [0.0, 1.0, 0.0]);
    }

    #[test]
    fn exports_authored_tangents_as_unit_vectors_with_sign() {
        use crate::ir::IrVertex;

        let mut mesh = IrSkeletalMesh::new("Tangent");
        let mut vertex = IrVertex::new([0.0; 3], [0.0; 2]);
        vertex.tangent = Some([0.0, 0.8, 0.02, -1.0]);
        mesh.add_vertex(vertex);
        mesh.indices = vec![0, 0, 0];
        mesh.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: 3,
        });

        let doc = export_mesh(&mesh, "tangent.bin").unwrap();
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        let attributes = &json["meshes"][0]["primitives"][0]["attributes"];
        let index = attributes["TANGENT"].as_u64().unwrap() as usize;
        let accessor = &json["accessors"][index];
        assert_eq!(accessor["type"], "VEC4");
        let view = &json["bufferViews"][accessor["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let tangent: Vec<_> = doc.bin[offset..offset + 16]
            .chunks_exact(4)
            .map(|component| f32::from_le_bytes(component.try_into().unwrap()))
            .collect();
        assert_eq!(tangent, [0.0, 0.0, 1.0, -1.0]);
    }

    #[test]
    fn skin_weights_merge_duplicates_keep_four_and_normalize() {
        use crate::ir::{IrInfluence, IrVertex};
        let mut mesh = IrSkeletalMesh::new("W");
        let mut v = IrVertex::new([0.0; 3], [0.0; 2]);
        for (bone, weight) in [(1, 0.2), (2, 0.1), (1, 0.2), (3, 0.1), (4, 0.05), (5, 0.02)] {
            v.influences.push(IrInfluence { bone, weight });
        }
        mesh.add_vertex(v);
        mesh.indices = vec![0, 0, 0];
        mesh.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: 3,
        });
        let doc = export_mesh(&mesh, "w.bin").unwrap();
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        let prim = &json["meshes"][0]["primitives"][0]["attributes"];
        let read = |acc: u64, size: usize| {
            let a = &json["accessors"][acc as usize];
            let view = &json["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
            let off = view["byteOffset"].as_u64().unwrap() as usize;
            doc.bin[off..off + size].to_vec()
        };
        let j = read(prim["JOINTS_0"].as_u64().unwrap(), 8);
        let joints: Vec<u16> = j
            .chunks(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(joints, vec![1, 2, 3, 4]);
        let w = read(prim["WEIGHTS_0"].as_u64().unwrap(), 16);
        let weights: Vec<f32> = w
            .chunks(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        assert!((weights.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert!((weights[0] - 0.4 / 0.65).abs() < 1e-6);
    }

    #[test]
    fn rotator_quat_matches_axis_swapped_rotation() {
        // Rotate Unreal +X by the rotator, then swap to glTF; must equal the
        // glTF quaternion applied to glTF(+X).
        let rot_q = |q: [f32; 4], v: [f32; 3]| {
            let m = crate::ir::math::quat_to_matrix(q);
            [
                m[0] * v[0] + m[4] * v[1] + m[8] * v[2],
                m[1] * v[0] + m[5] * v[1] + m[9] * v[2],
                m[2] * v[0] + m[6] * v[1] + m[10] * v[2],
            ]
        };
        for rotator in [
            [0, 16384, 0],
            [4000, -9000, 1200],
            [16384, 0, 0],
            [0, 0, -16384],
        ] {
            let axes = crate::ir::math::rotator_axes(rotator[0], rotator[1], rotator[2]);
            let q = rotator_to_gltf_quat(rotator);
            for v in [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]] {
                let u = crate::ir::math::rotate_by_axes(&axes, v);
                let want = [u[0], u[2], u[1]];
                let got = rot_q(q, [v[0], v[2], v[1]]);
                for k in 0..3 {
                    assert!(
                        (want[k] - got[k]).abs() < 1e-5,
                        "{rotator:?} {v:?}: {got:?} != {want:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn export_level_with_lights_emits_khr_lights_punctual_and_aligns_minus_z() {
        use crate::ir::{IrLight, IrLightKind};

        let rot_q = |q: [f32; 4], v: [f32; 3]| {
            let m = crate::ir::math::quat_to_matrix(q);
            [
                m[0] * v[0] + m[4] * v[1] + m[8] * v[2],
                m[1] * v[0] + m[5] * v[1] + m[9] * v[2],
                m[2] * v[0] + m[6] * v[1] + m[10] * v[2],
            ]
        };
        // Unreal +X rotated by actor -> glTF (x, z, y) must equal glTF -Z rotated by light_rotator_to_gltf_quat.
        for (rot, expected_gltf_dir) in [
            ([0, 0, 0], [1.0f32, 0.0, 0.0]),
            ([0, 16384, 0], [0.0, 0.0, 1.0]),
            ([-16384, 0, 0], [0.0, -1.0, 0.0]),
        ] {
            let got = rot_q(light_rotator_to_gltf_quat(rot), [0.0, 0.0, -1.0]);
            for k in 0..3 {
                assert!(
                    (got[k] - expected_gltf_dir[k]).abs() < 1e-5,
                    "rot={rot:?}: got={got:?} expected={expected_gltf_dir:?}"
                );
            }
        }

        let lights = vec![
            IrLight {
                rendering: Default::default(),
                attachment: None,
                name: "Point_0".into(),
                class: "PointLight".into(),
                kind: IrLightKind::Point,
                location: [100.0, 200.0, 300.0],
                rotation: [0, 0, 0],
                color: [1.0, 0.5, 0.25],
                intensity: 4.0,
                radius: 500.0,
                inner_cone_deg: 0.0,
                outer_cone_deg: 0.0,
                lower_color: None,
                lower_brightness: None,
            },
            IrLight {
                rendering: Default::default(),
                attachment: None,
                name: "Spot_0".into(),
                class: "SpotLight".into(),
                kind: IrLightKind::Spot,
                location: [0.0, 0.0, 100.0],
                rotation: [-16384, 0, 0],
                color: [0.5, 0.5, 1.0],
                intensity: 10.0,
                radius: 2000.0,
                inner_cone_deg: 95.0,
                outer_cone_deg: 120.0,
                lower_color: None,
                lower_brightness: None,
            },
            IrLight {
                rendering: Default::default(),
                attachment: None,
                name: "Sky_0".into(),
                class: "SkyLight".into(),
                kind: IrLightKind::Sky,
                location: [0.0, 0.0, 0.0],
                rotation: [0, 0, 0],
                color: [0.2, 0.3, 0.4],
                intensity: 1.0,
                radius: 0.0,
                inner_cone_deg: 0.0,
                outer_cone_deg: 0.0,
                lower_color: Some([0.1, 0.1, 0.1]),
                lower_brightness: Some(0.2),
            },
        ];
        let doc =
            export_level_with_lights("Map", &[], &[], &[], &lights, &[], &[], &[], "m.bin", "tex")
                .unwrap();
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        assert_eq!(
            json["extensionsUsed"],
            serde_json::json!(["KHR_lights_punctual"])
        );
        let khr_lights = json["extensions"]["KHR_lights_punctual"]["lights"]
            .as_array()
            .unwrap();
        // SkyLight is kept out of KHR_lights_punctual (no punctual glTF equivalent).
        assert_eq!(khr_lights.len(), 2);
        assert_eq!(khr_lights[0]["type"], "point");
        assert_eq!(khr_lights[0]["range"], 5.0);
        assert_eq!(khr_lights[1]["type"], "spot");
        let inner = khr_lights[1]["spot"]["innerConeAngle"].as_f64().unwrap();
        let outer = khr_lights[1]["spot"]["outerConeAngle"].as_f64().unwrap();
        assert!(inner >= 0.0 && inner < outer && outer <= std::f64::consts::FRAC_PI_2);
    }
}
