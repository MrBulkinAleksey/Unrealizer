//! Loading meshes and map pieces from game packages, placing every item, and
//! assembling the whole map as one scene (for glTF and previews).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::assets::common::export_class_name;
use crate::assets::{ue1, ue2, ue3};
use crate::convert::character::load_ue2_closure;
use crate::convert::map::{default_search_dirs, load_map, PackageSearch};
use crate::ir::closure::CharacterSource;
use crate::ir::level::IrActor;
use crate::ir::material::{translate_legacy_to_pbr, IrMaterial};
use crate::ir::math::{rotate_by_axes, rotator_axes};
use crate::ir::{IrSkeletalMesh, IrTexture};
use crate::package::{EngineGeneration, ObjectRef, Package};
use crate::{ParseError, Result};

use super::geometry::{
    add, append_polys, bounds, brush_polys, degrees_to_rotator, mesh_polys, scale, sub,
    transform_polys, Geometry, Linear, Slot,
};
use super::{pickup, CropBox, Csg, ItemKind, MapItem, MapProject, TargetGame};

/// A loaded mesh or map piece in its own coordinates.
#[derive(Debug, Clone)]
pub struct Piece {
    pub geometry: Geometry,
    /// `StaticMesh'Pkg.Group.Name'` path when this is a UE2 static mesh,
    /// so a UT2004 map can place the original asset instead of a brush.
    pub static_mesh_path: Option<String>,
    /// The game whose packages hold this piece's textures (by engine).
    pub game: Option<TargetGame>,
    pub note: String,
}

/// Loads each distinct piece once.
#[derive(Default)]
pub struct PieceCache {
    pieces: HashMap<String, std::result::Result<Arc<Piece>, String>>,
}

fn crop_key(crop: &Option<CropBox>) -> String {
    crop.map(|c| format!("{:?}{:?}", c.min, c.max))
        .unwrap_or_default()
}

impl PieceCache {
    pub fn get(
        &mut self,
        package: &Path,
        object: Option<&str>,
        crop: &Option<CropBox>,
    ) -> std::result::Result<Arc<Piece>, String> {
        let key = format!(
            "{}|{}|{}",
            package.display(),
            object.unwrap_or(""),
            crop_key(crop)
        );
        self.pieces
            .entry(key)
            .or_insert_with(|| {
                load_piece(package, object, crop)
                    .map(Arc::new)
                    .map_err(|e| format!("{}: {e}", package.display()))
            })
            .clone()
    }
}

fn game_of(generation: EngineGeneration) -> Option<TargetGame> {
    match generation {
        EngineGeneration::Ue1 => Some(TargetGame::Ut99),
        EngineGeneration::Ue2 => Some(TargetGame::Ut2004),
        _ => None,
    }
}

fn unsupported(msg: impl Into<String>) -> ParseError {
    ParseError::Unsupported(msg.into())
}

/// `Pkg.Group.Name` of export `index`.
fn export_path(pkg: &Package, index: usize, package_name: &str) -> String {
    let mut parts = vec![pkg.exports[index].object_name.clone()];
    let mut outer = pkg.exports[index].outer;
    let mut guard = 0;
    while let ObjectRef::Export(i) = outer {
        let Some(e) = pkg.exports.get(i as usize) else {
            break;
        };
        parts.push(e.object_name.clone());
        outer = e.outer;
        guard += 1;
        if guard > 16 {
            break;
        }
    }
    parts.push(package_name.to_string());
    parts.reverse();
    parts.join(".")
}

/// Load `package` (one named mesh, or the whole/cropped map) as polygons.
pub fn load_piece(package: &Path, object: Option<&str>, crop: &Option<CropBox>) -> Result<Piece> {
    let (pkg, data) = Package::open(package)?;
    let generation = pkg.header.generation;
    let stem = package
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let is_map = pkg
        .exports
        .iter()
        .any(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Level"));
    let mut piece = if is_map && object.is_none() {
        map_piece(package, &pkg, &data)?
    } else {
        mesh_piece(package, &pkg, &data, object, &stem)?
    };
    piece.game = game_of(generation);
    if let Some(c) = crop {
        let inside = |p: &[f32; 3]| (0..3).all(|k| p[k] >= c.min[k] && p[k] <= c.max[k]);
        let before = piece.geometry.polys.len();
        piece.geometry.polys.retain(|p| {
            let n = p.verts.len() as f32;
            let centre = scale(p.verts.iter().fold([0.0; 3], |a, v| add(a, *v)), 1.0 / n);
            inside(&centre)
        });
        let centre = scale(add(c.min, c.max), 0.5);
        for p in &mut piece.geometry.polys {
            for v in &mut p.verts {
                *v = sub(*v, centre);
            }
            p.origin = sub(p.origin, centre);
        }
        piece.static_mesh_path = None;
        piece.note = format!(
            "{} (crop kept {} of {} polygons)",
            piece.note,
            piece.geometry.polys.len(),
            before
        );
    }
    Ok(piece)
}

fn map_piece(path: &Path, pkg: &Package, data: &[u8]) -> Result<Piece> {
    let mut search = PackageSearch::new(default_search_dirs(path, &[]));
    let map = load_map(&path.display().to_string(), pkg, data, &mut search)?;
    let slots: Vec<Slot> = map
        .texture_status
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let bare = name.rsplit('.').next().unwrap_or(name).to_string();
            Slot {
                name: (!bare.is_empty() && bare != "Untextured").then_some(bare),
                label: name.clone(),
                texture: map.textures.get(i).cloned().flatten(),
            }
        })
        .collect();
    let size = |s: usize| slots.get(s).map(Slot::size).unwrap_or((256.0, 256.0));
    let mut polys = mesh_polys(&map.world, 0, size);
    for t in &map.terrains {
        polys.extend(mesh_polys(t, 0, size));
    }
    let mut placed = 0;
    for (actor, mesh) in &map.actors {
        let Some(mesh) = mesh.and_then(|i| map.placed_meshes.get(i)) else {
            continue;
        };
        if is_gameplay_actor(&actor.class) {
            continue;
        }
        let axes = rotator_axes(actor.rotation[0], actor.rotation[1], actor.rotation[2]);
        let d = actor.draw_scale3d.map(|k| k * actor.draw_scale);
        let mut moved = mesh.clone();
        for v in &mut moved.vertices {
            let p = v.position;
            v.position = add(
                rotate_by_axes(&axes, [p[0] * d[0], p[1] * d[1], p[2] * d[2]]),
                actor.location,
            );
        }
        if d.iter().filter(|k| **k < 0.0).count() % 2 == 1 {
            for tri in moved.indices.chunks_exact_mut(3) {
                tri.swap(1, 2);
            }
        }
        let local = mesh_polys(&moved, 0, size);
        polys.extend(local);
        placed += 1;
    }
    Ok(Piece {
        geometry: Geometry { polys, slots },
        static_mesh_path: None,
        game: None,
        note: format!(
            "map {} with {} placed meshes",
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default(),
            placed
        ),
    })
}

/// Pickups, weapons and their bases draw meshes in a map but are gameplay,
/// not architecture: a map piece leaves them out (place pickups instead).
fn is_gameplay_actor(class: &str) -> bool {
    const PARTS: [&str; 12] = [
        "pickup", "ammo", "health", "armor", "shield", "weapon", "vial", "medbox", "udamage",
        "belt", "thighpad", "flag",
    ];
    let c = class.to_ascii_lowercase();
    PARTS.iter().any(|p| c.contains(p))
        || super::PICKUPS.iter().any(|d| {
            [d.ut99, d.ut2004].into_iter().flatten().any(|full| {
                full.rsplit('.')
                    .next()
                    .is_some_and(|n| n.eq_ignore_ascii_case(class))
            })
        })
}

fn mesh_piece(
    path: &Path,
    pkg: &Package,
    data: &[u8],
    object: Option<&str>,
    stem: &str,
) -> Result<Piece> {
    let named = |class: &str| {
        pkg.exports.iter().position(|e| {
            export_class_name(pkg, e).eq_ignore_ascii_case(class)
                && object.is_none_or(|o| e.object_name.eq_ignore_ascii_case(o))
        })
    };
    let generation = pkg.header.generation;
    let (mesh, textures, static_mesh_path, kind): (IrSkeletalMesh, Vec<Option<IrTexture>>, _, _) =
        match generation {
            EngineGeneration::Ue2 => {
                let wants_static = named("StaticMesh")
                    .filter(|_| object.is_some() || named("SkeletalMesh").is_none());
                if let Some(i) = wants_static {
                    let mesh = ue2::read_static_mesh_export(pkg, &pkg.exports[i], data)?;
                    (
                        mesh,
                        Vec::new(),
                        Some(export_path(pkg, i, stem)),
                        "static mesh",
                    )
                } else {
                    let closure = load_ue2_closure(
                        CharacterSource::Ue2Package {
                            path: path.display().to_string(),
                            package_name: stem.to_string(),
                            object_name: object.map(String::from),
                        },
                        pkg,
                        data,
                        object,
                        &[(pkg, data)],
                    )?;
                    (
                        closure.character.mesh,
                        closure.textures,
                        None,
                        "skeletal mesh",
                    )
                }
            }
            EngineGeneration::Ue1 if named("SkeletalMesh").is_some() => (
                ue1::read_character(pkg, data)?.mesh,
                Vec::new(),
                None,
                "skeletal mesh",
            ),
            EngineGeneration::Ue1 => {
                let export = ue1::find_vertex_mesh(pkg, object)?;
                (
                    ue1::read_vertex_mesh_export(pkg, export, data)?,
                    Vec::new(),
                    None,
                    "mesh",
                )
            }
            EngineGeneration::Ue3 => (
                ue3::read_character(pkg, data)?.mesh,
                Vec::new(),
                None,
                "mesh",
            ),
            other => return Err(unsupported(format!("{other} meshes cannot be read yet"))),
        };
    let slot_count = mesh
        .sections
        .iter()
        .map(|s| s.material_index.max(0) as usize + 1)
        .max()
        .unwrap_or(1)
        .max(textures.len());
    let slots: Vec<Slot> = (0..slot_count)
        .map(|i| {
            let texture = textures.get(i).cloned().flatten();
            Slot {
                name: texture.as_ref().map(|t| t.name.clone()),
                label: texture
                    .as_ref()
                    .map(|t| t.name.clone())
                    .unwrap_or_else(|| format!("{}_{i}", mesh.name)),
                texture,
            }
        })
        .collect();
    let polys = mesh_polys(&mesh, 0, |s| {
        slots.get(s).map(Slot::size).unwrap_or((256.0, 256.0))
    });
    Ok(Piece {
        geometry: Geometry { polys, slots },
        static_mesh_path,
        game: None,
        note: format!("{kind} {}", mesh.name),
    })
}

/// An item's polygons, placed (rotated/scaled) around its location but not
/// yet moved there.
#[derive(Debug, Clone, Default)]
pub struct ItemGeometry {
    pub geometry: Geometry,
    pub csg: Option<Csg>,
    pub piece: Option<Arc<Piece>>,
}

/// Geometry for a brush or mesh item; empty for actors.
pub fn item_geometry(
    item: &MapItem,
    cache: &mut PieceCache,
) -> std::result::Result<ItemGeometry, String> {
    let lin = Linear::of(item);
    match &item.kind {
        ItemKind::Brush {
            shape,
            csg,
            texture,
        } => {
            let mut polys = brush_polys(shape);
            transform_polys(&mut polys, &lin, true);
            let name = texture.clone().filter(|t| !t.trim().is_empty());
            Ok(ItemGeometry {
                geometry: Geometry {
                    polys,
                    slots: vec![Slot {
                        label: name.clone().unwrap_or_else(|| "Default".into()),
                        name,
                        texture: None,
                    }],
                },
                csg: Some(*csg),
                piece: None,
            })
        }
        ItemKind::Mesh {
            package,
            object,
            crop,
        } => {
            let piece = cache.get(package, object.as_deref(), crop)?;
            let mut geometry = piece.geometry.clone();
            transform_polys(&mut geometry.polys, &lin, false);
            Ok(ItemGeometry {
                geometry,
                csg: Some(Csg::Add),
                piece: Some(piece),
            })
        }
        _ => Ok(ItemGeometry::default()),
    }
}

/// The class a gameplay item becomes in `game`, or `None` when the game has
/// no equivalent. Weapons in UT2004 return `xWeaponBase` (see `weapon_type`).
pub fn actor_class(item: &MapItem, game: TargetGame) -> Option<String> {
    match &item.kind {
        ItemKind::PlayerStart { .. } => Some("PlayerStart".into()),
        ItemKind::Light { .. } => Some("Light".into()),
        ItemKind::Pickup { pickup: id } => {
            let def = pickup(id)?;
            match game {
                TargetGame::Ut99 => def.ut99.map(String::from),
                TargetGame::Ut2004 if def.weapon => def.ut2004.map(|_| "xWeaponBase".into()),
                TargetGame::Ut2004 => def.ut2004.map(String::from),
            }
        }
        _ => None,
    }
}

/// The whole map as one mesh plus actors, for glTF and previews.
pub struct BuiltScene {
    /// Brushes and pieces, carved brushes drawn inside-out (as seen from
    /// the room). No CSG is evaluated: overlaps show both surfaces.
    pub world: IrSkeletalMesh,
    pub materials: Vec<Option<IrMaterial>>,
    pub textures: Vec<Option<IrTexture>>,
    /// Gameplay actors with the target game's class names.
    pub actors: Vec<IrActor>,
    pub warnings: Vec<String>,
}

pub fn build_scene(project: &MapProject, cache: &mut PieceCache) -> BuiltScene {
    let mut world = IrSkeletalMesh::new(project.name.clone());
    let mut slots: Vec<Slot> = Vec::new();
    let mut actors = Vec::new();
    let mut warnings = Vec::new();
    for (index, item) in project.items.iter().enumerate() {
        match item_geometry(item, cache) {
            Ok(g) if !g.geometry.polys.is_empty() => {
                let base = slots.len();
                let mut polys = g.geometry.polys;
                for p in &mut polys {
                    p.slot += base;
                }
                slots.extend(g.geometry.slots);
                let inside_out = g.csg == Some(Csg::Subtract);
                append_polys(&mut world, &polys, &slots, item.location, inside_out);
            }
            Ok(_) => {}
            Err(e) => warnings.push(format!("{}: {e}", item.display_name())),
        }
        if let Some(class) = actor_class(item, project.game) {
            let r = item.rotation.map(degrees_to_rotator);
            let mut actor = IrActor::new(format!("{}{index}", class), class);
            actor.location = item.location;
            actor.rotation = r;
            actors.push(actor);
        }
    }
    let materials = slots
        .iter()
        .map(|s| {
            Some(translate_legacy_to_pbr(
                &s.label,
                s.texture.clone(),
                None,
                None,
                0,
                false,
            ))
        })
        .collect();
    let textures = slots.into_iter().map(|s| s.texture).collect();
    BuiltScene {
        world,
        materials,
        textures,
        actors,
        warnings,
    }
}

/// Write `<dir>/<name>.gltf`, `.bin` and `textures/*.png`. Returns the glTF
/// path and any warnings.
pub fn export_gltf(
    project: &MapProject,
    cache: &mut PieceCache,
    dir: &Path,
) -> Result<(PathBuf, Vec<String>)> {
    let scene = build_scene(project, cache);
    std::fs::create_dir_all(dir.join("textures"))?;
    let bin = format!("{}.bin", project.name);
    let doc = crate::export::gltf::export_level(
        &project.name,
        std::slice::from_ref(&scene.world),
        &[],
        &scene
            .actors
            .iter()
            .map(|a| (a.clone(), None))
            .collect::<Vec<_>>(),
        &scene.materials,
        &scene.textures,
        &[],
        &bin,
        "textures",
    )?;
    let path = dir.join(format!("{}.gltf", project.name));
    std::fs::write(&path, &doc.json)?;
    std::fs::write(dir.join(&bin), &doc.bin)?;
    let mut written = std::collections::HashSet::new();
    for t in scene.textures.iter().flatten() {
        if written.insert(t.name.clone()) {
            let png = crate::export::encode_texture_png(t)?;
            std::fs::write(dir.join("textures").join(format!("{}.png", t.name)), png)?;
        }
    }
    Ok((path, scene.warnings))
}

/// Overall bounds of placed polygons (world space), for framing.
pub fn scene_bounds(scene: &BuiltScene) -> Option<([f32; 3], [f32; 3])> {
    (!scene.world.vertices.is_empty())
        .then(|| bounds(scene.world.vertices.iter().map(|v| v.position)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pickups_are_not_architecture() {
        for class in [
            "MedBox",
            "xWeaponBase",
            "ShockRifle",
            "UT_Eightball",
            "SuperShieldPack",
        ] {
            assert!(is_gameplay_actor(class), "{class}");
        }
        for class in ["StaticMeshActor", "Mover", "Tree5", "Brush"] {
            assert!(!is_gameplay_actor(class), "{class}");
        }
    }

    #[test]
    fn static_mesh_piece_keeps_its_asset_path() {
        let Some(path) =
            crate::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue2/GeneralStatic.usx")
        else {
            eprintln!("skipping: test-assets/ue2/GeneralStatic.usx not present");
            return;
        };
        let piece = load_piece(&path, Some("SkyBoxCylinder"), &None).unwrap();
        assert_eq!(
            piece.static_mesh_path.as_deref(),
            Some("GeneralStatic.SkyBoxes.SkyBoxCylinder")
        );
        assert!(!piece.geometry.polys.is_empty());
        assert_eq!(piece.game, Some(TargetGame::Ut2004));
    }

    #[test]
    fn ue1_map_piece_crops_and_recentres() {
        let Some(path) =
            crate::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UT-Logo-Map.unr")
        else {
            eprintln!("skipping: test-assets/ue1/UT-Logo-Map.unr not present");
            return;
        };
        let whole = load_piece(&path, None, &None).unwrap();
        assert!(!whole.geometry.polys.is_empty());
        let (lo, hi) = bounds(
            whole
                .geometry
                .polys
                .iter()
                .flat_map(|p| p.verts.iter().copied()),
        );
        let crop = Some(CropBox { min: lo, max: hi });
        let cropped = load_piece(&path, None, &crop).unwrap();
        assert_eq!(cropped.geometry.polys.len(), whole.geometry.polys.len());
        let (clo, chi) = bounds(
            cropped
                .geometry
                .polys
                .iter()
                .flat_map(|p| p.verts.iter().copied()),
        );
        for k in 0..3 {
            assert!((clo[k] + chi[k]).abs() < 1.0, "not centred on axis {k}");
        }
    }
}
