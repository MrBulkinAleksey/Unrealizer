//! Turn files on disk into [`ViewMesh`]es.
//!
//! Source packages go through the same `unrealizer-core` readers the CLI uses,
//! so the viewer shows exactly what a conversion would produce. Converted
//! glTF folders load through the `gltf` crate and are mapped back to Unreal
//! space (the exporter writes `(x, z, y) * 0.01`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context};
use glam::{Mat4, Vec3};
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::{ue1, ue2};
use unrealizer_core::convert::character::{load_ue2_closure, load_ue3_closure};
use unrealizer_core::convert::map::{default_search_dirs, load_ue3_static_mesh, PackageSearch};
use unrealizer_core::ir::closure::CharacterSource;
use unrealizer_core::ir::IrCharacter;
use unrealizer_core::package::{EngineGeneration, Package};

use crate::scene::{
    AssetKind, ViewBone, ViewImage, ViewMaterial, ViewMesh, ViewNormalMap, ViewSection,
};

/// File extensions the content browser lists.
pub const BROWSABLE_EXTENSIONS: &[&str] = &[
    "u", "ukx", "usx", "utx", "unr", "ut2", "un2", "upk", "udk", "ut3", "uasset", "umap", "gltf",
    "glb", "3d",
];

/// Export classes the viewer can open from inside a package.
const VIEWABLE_CLASSES: &[&str] = &["SkeletalMesh", "StaticMesh", "LodMesh", "Mesh"];

/// Which game family a file most likely belongs to, from its extension alone.
pub fn guess_family(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "unr" | "3d" => "UT99",
        "ukx" | "usx" | "ut2" | "un2" => "UT2004 / UC2",
        "upk" | "udk" | "ut3" => "UT3",
        "uasset" | "umap" => "UE4 / UE5",
        "gltf" | "glb" => "Converted",
        _ => "Unreal",
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// One openable object inside a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    pub name: String,
    pub class: String,
}

/// Summary of a package for the content browser.
#[derive(Debug, Clone)]
pub struct PackageListing {
    pub generation: String,
    pub export_count: usize,
    pub viewable: Vec<PackageEntry>,
}

/// List the exports of a package that the viewer can display.
pub fn list_package(path: &Path) -> anyhow::Result<PackageListing> {
    let (pkg, _) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let viewable = pkg
        .exports
        .iter()
        .filter_map(|e| {
            let class = export_class_name(&pkg, e);
            VIEWABLE_CLASSES
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&class))
                .then(|| PackageEntry {
                    name: e.object_name.clone(),
                    class,
                })
        })
        .collect();
    Ok(PackageListing {
        generation: pkg.header.generation.to_string(),
        export_count: pkg.exports.len(),
        viewable,
    })
}

/// Load a file (optionally one named object inside a package) for display.
pub fn load(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<ViewMesh> {
    match extension(path).as_str() {
        "gltf" | "glb" => load_gltf(path),
        "3d" => load_vertex_mesh(path),
        _ => load_package(path, object),
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A character closure (e.g. a mixer result) as a textured, animated mesh.
pub fn view_closure(
    closure: &unrealizer_core::ir::CharacterClosure,
    source: impl Into<String>,
) -> ViewMesh {
    from_character(
        &closure.character,
        AssetKind::Character,
        source.into(),
        &closure.textures,
    )
    .with_normal_maps(&closure.normal_textures)
}

fn from_character(
    character: &IrCharacter,
    kind: AssetKind,
    source: String,
    textures: &[Option<unrealizer_core::ir::IrTexture>],
) -> ViewMesh {
    let mut view = ViewMesh::from_ir(&character.mesh, kind, source, textures);
    view.animation_names = character
        .animations
        .iter()
        .map(|a| a.name.clone())
        .collect();
    view.skin =
        crate::anim::Skin::from_ir(&character.mesh, &character.skeleton, &character.animations)
            .map(Arc::new);
    view
}

fn load_package(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<ViewMesh> {
    let (pkg, data) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let generation = pkg.header.generation;
    let source = format!("{generation} · {}", file_label(path));
    let is_map = pkg
        .exports
        .iter()
        .any(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Level"));
    let ue45 = matches!(generation, EngineGeneration::Ue4 | EngineGeneration::Ue5);
    if is_map && object.is_none() && !ue45 {
        return load_map(path, &pkg, &data, source);
    }
    let wants_static = object.is_some_and(|o| o.class.eq_ignore_ascii_case("StaticMesh"));

    match generation {
        EngineGeneration::Ue1 => {
            let character = ue1::read_character(&pkg, &data)
                .with_context(|| format!("no readable mesh in {}", path.display()))?;
            Ok(from_character(
                &character,
                AssetKind::Character,
                source,
                &[],
            ))
        }
        EngineGeneration::Ue2 if wants_static => {
            let mesh = ue2::read_static_mesh(&pkg, &data)?;
            Ok(ViewMesh::from_ir(&mesh, AssetKind::StaticMesh, source, &[]))
        }
        EngineGeneration::Ue2 => {
            // Characters first, with skins resolved from the package itself and
            // from imported texture packages found next to it (the CLI's
            // `--skins`, discovered automatically), then the static mesh.
            let skins: Vec<(Package, Vec<u8>)> = imported_texture_packages(path, &pkg)
                .iter()
                .filter_map(|p| Package::open(p).ok())
                .collect();
            let mut skin_refs: Vec<(&Package, &[u8])> = vec![(&pkg, data.as_slice())];
            skin_refs.extend(skins.iter().map(|(p, d)| (p, d.as_slice())));
            let closure = load_ue2_closure(
                CharacterSource::Ue2Package {
                    path: path.display().to_string(),
                    package_name: file_label(path),
                    object_name: object.map(|o| o.name.clone()),
                },
                &pkg,
                &data,
                object.map(|o| o.name.as_str()),
                &skin_refs,
            );
            match closure {
                Ok(c) => Ok(from_character(
                    &c.character,
                    AssetKind::Character,
                    source,
                    &c.textures,
                )),
                Err(char_err) => {
                    let mesh = ue2::read_static_mesh(&pkg, &data)
                        .map_err(|_| anyhow!("no readable skeletal or static mesh: {char_err}"))?;
                    Ok(ViewMesh::from_ir(&mesh, AssetKind::StaticMesh, source, &[]))
                }
            }
        }
        EngineGeneration::Ue3 => {
            let mesh_name = object.map(|entry| entry.name.as_str());
            if wants_static
                || (object.is_none()
                    && !pkg
                        .exports
                        .iter()
                        .any(|export| export_class_name(&pkg, export) == "SkeletalMesh"))
            {
                let name = mesh_name
                    .or_else(|| {
                        pkg.exports
                            .iter()
                            .find(|export| export_class_name(&pkg, export) == "StaticMesh")
                            .map(|export| export.object_name.as_str())
                    })
                    .with_context(|| format!("no readable mesh in {}", path.display()))?;
                let mut search = PackageSearch::new(default_search_dirs(path, &[]));
                let closure = load_ue3_static_mesh(&pkg, &data, name, &mut search)?;
                return Ok(ViewMesh::from_ir(
                    &closure.mesh,
                    AssetKind::StaticMesh,
                    source,
                    &closure.textures,
                )
                .with_normal_maps(&closure.normal_textures));
            }
            let closure = load_ue3_closure(
                CharacterSource::Ue3Package {
                    path: path.display().to_string(),
                    package_name: file_label(path),
                    object_name: mesh_name.map(str::to_string),
                },
                &pkg,
                &data,
                mesh_name,
            )
            .with_context(|| format!("no readable skeletal mesh in {}", path.display()))?;
            Ok(view_closure(&closure, source))
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => load_ue45(path, object, source),
    }
}

/// A cooked UE4/UE5 static or skeletal mesh (the named export, else the
/// first mesh). Unversioned files need UNREALIZER_UE_VERSION (and
/// UNREALIZER_USMAP for unversioned properties).
fn load_ue45(
    path: &Path,
    object: Option<&PackageEntry>,
    source: String,
) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::assets::ue45;
    let p = unrealizer_core::archive::LoadedPackage::open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let export = p
        .package
        .exports
        .iter()
        .find(|e| {
            let class = export_class_name(&p.package, e);
            let mesh = class == "StaticMesh" || class == "SkeletalMesh";
            mesh && object.is_none_or(|o| o.name == e.object_name)
        })
        .with_context(|| format!("no static or skeletal mesh in {}", path.display()))?;
    if export_class_name(&p.package, export) == "SkeletalMesh" {
        let mesh = ue45::skeletal_mesh::read_skeletal_mesh(
            &p.package,
            export,
            &p.data,
            p.bulk.as_deref(),
        )?;
        let mut character = IrCharacter::new(mesh.name.clone());
        character.skeleton = mesh.skeleton.clone();
        character.mesh = mesh;
        Ok(from_character(
            &character,
            AssetKind::Character,
            source,
            &[],
        ))
    } else {
        let mesh =
            ue45::static_mesh::read_static_mesh(&p.package, export, &p.data, p.bulk.as_deref())?;
        Ok(ViewMesh::from_ir(&mesh, AssetKind::StaticMesh, source, &[]))
    }
}

/// `.utx` files for the packages `pkg` imports, looked up in the package's
/// own folder and the game's sibling `Textures` folder.
pub(crate) fn imported_texture_packages(path: &Path, pkg: &Package) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let wanted: Vec<String> = pkg
        .imports
        .iter()
        .filter(|i| i.class_name.eq_ignore_ascii_case("Package"))
        .map(|i| format!("{}.utx", i.object_name.to_ascii_lowercase()))
        .collect();
    let mut found = Vec::new();
    for candidate in [
        dir.to_path_buf(),
        dir.join("../Textures"),
        dir.join("../textures"),
    ] {
        let Ok(entries) = std::fs::read_dir(&candidate) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if wanted.contains(&name)
                && !found
                    .iter()
                    .any(|f: &PathBuf| f.file_name() == Some(&entry.file_name()))
            {
                found.push(entry.path());
            }
        }
    }
    found.truncate(16);
    found
}

/// A level: BSP world, terrains and every actor's mesh merged into one
/// mesh in world space, sharing the map's texture slots (so each texture
/// uploads once however many actors use it).
fn load_map(path: &Path, pkg: &Package, data: &[u8], source: String) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::convert::map::load_map;
    use unrealizer_core::ir::math::rotator_axes;

    let mut search = PackageSearch::new(default_search_dirs(path, &[]));
    let map = load_map(&path.display().to_string(), pkg, data, &mut search)
        .context("failed to load map")?;

    let mut merged = map.world.clone();
    merged.name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| map.world.name.clone());
    merged.skeleton = Default::default();
    merged.morph_targets.clear();
    for terrain in &map.terrains {
        append_mesh(&mut merged, terrain, Mat4::IDENTITY);
    }
    let mut placed = 0;
    for (actor, mesh) in &map.actors {
        let Some(mesh) = mesh.and_then(|i| map.placed_meshes.get(i)) else {
            continue;
        };
        let [x, y, z] = rotator_axes(actor.rotation[0], actor.rotation[1], actor.rotation[2]);
        let scale = Vec3::from(actor.draw_scale3d) * actor.draw_scale;
        let xf = Mat4::from_translation(Vec3::from(actor.location))
            * Mat4::from_cols(
                Vec3::from(x).extend(0.0),
                Vec3::from(y).extend(0.0),
                Vec3::from(z).extend(0.0),
                glam::Vec4::W,
            )
            * Mat4::from_scale(scale);
        append_mesh(&mut merged, mesh, xf);
        placed += 1;
    }
    for v in &mut merged.vertices {
        v.influences.clear();
    }
    let mut view = ViewMesh::from_ir(&merged, AssetKind::Map, source, &map.textures);
    view.spawns = map
        .actors
        .iter()
        .filter(|(a, _)| a.class.contains("PlayerStart"))
        .map(|(a, _)| crate::scene::Spawn {
            position: Vec3::from(a.location),
            yaw: a.rotation[1] as f32 * std::f32::consts::TAU / 65536.0,
        })
        .collect();
    // Name slots after their textures even when the texture didn't resolve.
    for (slot, (name, _)) in map.texture_status.iter().enumerate() {
        if let Some(m) = view.materials.get_mut(slot) {
            m.name = name.clone();
        }
    }
    tracing::info!(
        "map {}: {} actors, {} placed meshes, {}/{} textures resolved",
        view.name,
        map.actors.len(),
        placed,
        map.texture_status.iter().filter(|(_, ok)| *ok).count(),
        map.texture_status.len()
    );
    Ok(view)
}

/// Append `src` to `dst` transformed by `xf`, keeping its section slots.
fn append_mesh(
    dst: &mut unrealizer_core::ir::IrSkeletalMesh,
    src: &unrealizer_core::ir::IrSkeletalMesh,
    xf: Mat4,
) {
    let base = dst.vertices.len() as u32;
    let first = dst.indices.len() as u32;
    let nxf = xf.inverse().transpose();
    for v in &src.vertices {
        let mut v = v.clone();
        v.position = xf.transform_point3(Vec3::from(v.position)).to_array();
        v.normal = nxf
            .transform_vector3(Vec3::from(v.normal))
            .normalize_or(Vec3::Z)
            .to_array();
        dst.vertices.push(v);
    }
    dst.indices.extend(src.indices.iter().map(|i| i + base));
    if src.sections.is_empty() {
        dst.sections.push(unrealizer_core::ir::IrMeshSection {
            material_index: 0,
            first_index: first,
            index_count: src.indices.len() as u32,
        });
    } else {
        dst.sections.extend(
            src.sections
                .iter()
                .map(|s| unrealizer_core::ir::IrMeshSection {
                    first_index: s.first_index + first,
                    ..*s
                }),
        );
    }
    if dst.materials.len() < src.materials.len() {
        dst.materials
            .extend_from_slice(&src.materials[dst.materials.len()..]);
    }
}

fn load_vertex_mesh(path: &Path) -> anyhow::Result<ViewMesh> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base = stem
        .strip_suffix("_d")
        .or_else(|| stem.strip_suffix("_a"))
        .ok_or_else(|| anyhow!("expected a *_d.3d or *_a.3d file"))?;
    let data_path: PathBuf = path.with_file_name(format!("{base}_d.3d"));
    let anim_path: PathBuf = path.with_file_name(format!("{base}_a.3d"));
    let data = std::fs::read(&data_path)
        .with_context(|| format!("failed to read {}", data_path.display()))?;
    let anim = std::fs::read(&anim_path)
        .with_context(|| format!("failed to read {}", anim_path.display()))?;
    let mesh = ue1::read_vertex_mesh(&data, &anim)?;
    Ok(ViewMesh::from_ir(
        &mesh,
        AssetKind::VertexMesh,
        format!("UE1 · {base}_d.3d"),
        &[],
    ))
}

/// glTF (Y-up, metres, right-handed) → Unreal (Z-up, cm): swap Y/Z, ×100.
fn gltf_to_unreal(p: Vec3) -> Vec3 {
    Vec3::new(p.x, p.z, p.y) * 100.0
}

fn load_gltf(path: &Path) -> anyhow::Result<ViewMesh> {
    let (doc, buffers, images) =
        gltf::import(path).with_context(|| format!("failed to import {}", path.display()))?;

    let images: Vec<Option<Arc<ViewImage>>> = images
        .into_iter()
        .enumerate()
        .map(|(i, img)| gltf_image_rgba(img, format!("Image {i}")).map(Arc::new))
        .collect();

    let materials: Vec<ViewMaterial> = doc
        .materials()
        .enumerate()
        .map(|(i, m)| {
            let pbr = m.pbr_metallic_roughness();
            let texture = pbr
                .base_color_texture()
                .and_then(|t| images.get(t.texture().source().index()).cloned().flatten());
            let normal_map = m
                .normal_texture()
                .filter(|t| t.tex_coord() == 0)
                .and_then(|t| {
                    let image = images.get(t.texture().source().index())?.clone()?;
                    Some(ViewNormalMap {
                        image,
                        scale: t.scale(),
                    })
                });
            ViewMaterial {
                name: m
                    .name()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Material {i}")),
                base_color: pbr.base_color_factor(),
                texture,
                normal_map,
                masked: matches!(m.alpha_mode(), gltf::material::AlphaMode::Mask),
                one_sided: false,
            }
        })
        .collect();
    let default_material = materials.len();

    // World matrices of every node.
    let mut world: HashMap<usize, Mat4> = HashMap::new();
    let mut parent_of: HashMap<usize, usize> = HashMap::new();
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| anyhow!("glTF has no scene"))?;
    let mut stack: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    while let Some((node, parent)) = stack.pop() {
        let m = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        world.insert(node.index(), m);
        for child in node.children() {
            parent_of.insert(child.index(), node.index());
            stack.push((child, m));
        }
    }

    let mut out = ViewMesh {
        name: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        kind: AssetKind::Gltf,
        source: format!("glTF · {}", file_label(path)),
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        indices: Vec::new(),
        sections: Vec::new(),
        materials,
        bones: Vec::new(),
        spawns: Vec::new(),
        animation_names: doc
            .animations()
            .enumerate()
            .map(|(i, a)| {
                a.name()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Anim {i}"))
            })
            .collect(),
        morph_target_count: 0,
        skin: None,
    };
    let mut needs_default_material = false;
    let mut computed_normals = false;
    let mut vertex_sets: HashMap<(usize, Option<usize>), (u32, u32)> = HashMap::new();

    for node in doc.nodes() {
        let Some(mesh) = node.mesh() else { continue };
        // Skinned meshes are drawn in bind pose, which glTF defines in the
        // mesh's own space; only rigid meshes take the node transform.
        let xf = if node.skin().is_some() {
            Mat4::IDENTITY
        } else {
            world.get(&node.index()).copied().unwrap_or(Mat4::IDENTITY)
        };
        let nxf = xf.inverse().transpose();
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
            // Primitives often share one vertex set (the Unrealizer exporter
            // writes one per mesh); upload each set once per node.
            let key = (
                node.index(),
                prim.get(&gltf::Semantic::Positions).map(|a| a.index()),
            );
            let base = match vertex_sets.get(&key) {
                Some(&(base, _)) => base,
                None => {
                    let Some(positions) = reader.read_positions() else {
                        continue;
                    };
                    let base = out.positions.len() as u32;
                    let positions: Vec<Vec3> = positions.map(Vec3::from).collect();
                    let count = positions.len();
                    out.positions.extend(
                        positions
                            .iter()
                            .map(|p| gltf_to_unreal(xf.transform_point3(*p)).to_array()),
                    );
                    match reader.read_normals() {
                        Some(n) => out.normals.extend(n.map(|n| {
                            let n = nxf.transform_vector3(Vec3::from(n)).normalize_or_zero();
                            [n.x, n.z, n.y]
                        })),
                        None => {
                            computed_normals = true;
                            out.normals
                                .extend(std::iter::repeat_n([0.0, 0.0, 1.0], count));
                        }
                    }
                    match reader.read_tex_coords(0) {
                        Some(uv) => out.uvs.extend(uv.into_f32()),
                        None => out.uvs.extend(std::iter::repeat_n([0.0, 0.0], count)),
                    }
                    vertex_sets.insert(key, (base, count as u32));
                    base
                }
            };
            let count = vertex_sets[&key].1;
            let first_index = out.indices.len() as u32;
            match reader.read_indices() {
                Some(idx) => out.indices.extend(idx.into_u32().map(|i| i + base)),
                None => out.indices.extend((0..count).map(|i| i + base)),
            }
            let material = prim.material().index().unwrap_or_else(|| {
                needs_default_material = true;
                default_material
            });
            out.sections.push(ViewSection {
                material,
                first_index,
                index_count: out.indices.len() as u32 - first_index,
            });
        }
    }
    if needs_default_material {
        out.materials
            .push(ViewMaterial::untextured("Default", default_material));
    }
    if out.positions.is_empty() {
        bail!("glTF has no triangle meshes");
    }
    if computed_normals {
        out.normals.clear(); // force a rebuild for the whole mesh
        out.repair_normals();
    }

    if let Some(skin) = doc.skins().next() {
        let joints: Vec<usize> = skin.joints().map(|j| j.index()).collect();
        let slot: HashMap<usize, usize> = joints.iter().enumerate().map(|(i, j)| (*j, i)).collect();
        out.bones = skin
            .joints()
            .map(|j| {
                let m = world.get(&j.index()).copied().unwrap_or(Mat4::IDENTITY);
                ViewBone {
                    name: j.name().unwrap_or("bone").to_string(),
                    parent: parent_of.get(&j.index()).and_then(|p| slot.get(p).copied()),
                    position: gltf_to_unreal(m.w_axis.truncate()),
                }
            })
            .collect();
    }
    Ok(out)
}

fn gltf_image_rgba(img: gltf::image::Data, name: String) -> Option<ViewImage> {
    use gltf::image::Format;
    let pixels = match img.format {
        Format::R8G8B8A8 => img.pixels,
        Format::R8G8B8 => img
            .pixels
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        Format::R8 => img.pixels.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        Format::R8G8 => img
            .pixels
            .chunks_exact(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        _ => return None,
    };
    Some(ViewImage {
        name,
        width: img.width,
        height: img.height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(rel: &str) -> Option<PathBuf> {
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
    }

    #[test]
    fn families_follow_extensions() {
        assert_eq!(guess_family(Path::new("DM-Deck16.unr")), "UT99");
        assert_eq!(guess_family(Path::new("HumanFemaleA.ukx")), "UT2004 / UC2");
        assert_eq!(guess_family(Path::new("Foo.UPK")), "UT3");
    }

    #[test]
    fn gltf_axes_map_back_to_unreal() {
        assert_eq!(
            gltf_to_unreal(Vec3::new(0.01, 0.02, 0.03)),
            Vec3::new(1.0, 3.0, 2.0)
        );
    }

    #[test]
    fn loads_ue1_vertex_mesh_sample() {
        let Some(path) = asset("ue1/Marine_d.3d") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert!(mesh.triangle_count() > 0);
        assert_eq!(mesh.normals.len(), mesh.positions.len());
    }

    #[test]
    fn loads_cooked_ue4_skeletal_mesh() {
        let Some(path) = asset("ue4/cooked/CodeVein/SK_Inner_Female1.uasset") else {
            return;
        };
        use unrealizer_core::package::ue_version::{set_default, ue};
        set_default(Some(ue(4, 18)));
        let view = load(&path, None).unwrap();
        assert!(view.skin.is_some());
    }

    #[test]
    fn loads_ut99_map_as_one_merged_mesh() {
        let Some(path) = asset("ue1/UT-Logo-Map.unr") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert_eq!(mesh.kind, AssetKind::Map);
        assert!(mesh.triangle_count() > 0);
        assert!(mesh.materials.iter().any(|m| m.name.contains("UTLogo")));
    }

    #[test]
    fn loads_ue2_static_mesh_sample() {
        let Some(path) = asset("ue2/GeneralStatic.usx") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert_eq!(mesh.kind, AssetKind::StaticMesh);
        assert!(mesh.triangle_count() > 0);
    }

    #[test]
    fn round_trips_a_converted_gltf() {
        // Export a vertex mesh with the core glTF writer, then load it back.
        let (Some(data_path), Some(anim_path)) =
            (asset("ue1/Marine_d.3d"), asset("ue1/Marine_a.3d"))
        else {
            return;
        };
        let direct = load(&data_path, None).unwrap();
        let data = std::fs::read(&data_path).unwrap();
        let anim = std::fs::read(&anim_path).unwrap();
        let ir = ue1::read_vertex_mesh(&data, &anim).unwrap();
        let doc = unrealizer_core::export::gltf::export_mesh(&ir, "m.bin").unwrap();
        let dir = std::env::temp_dir().join(format!("unrealizer-viewer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.gltf"), &doc.json).unwrap();
        std::fs::write(dir.join("m.bin"), &doc.bin).unwrap();
        let back = load(&dir.join("m.gltf"), None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(back.positions.len(), direct.positions.len());
        let (lo_a, hi_a) = direct.bounds().unwrap();
        let (lo_b, hi_b) = back.bounds().unwrap();
        assert!((lo_a - lo_b).length() < 0.1 && (hi_a - hi_b).length() < 0.1);
    }
}
