//! UnrealEd `.t3d` map text for UT99 (UnrealEd 2) and UT2004 (UnrealEd 3).
//!
//! The file is what UnrealEd's own Export writes: a `Begin Map` block of
//! `Begin Actor` blocks. Brushes carry their polygons inline and are
//! rebuilt by **Build All** after **File > Import**. Meshes and map pieces
//! become semisolid additive brushes (a triangle soup), except UT2004 static
//! meshes from UT2004 packages, which are placed as `StaticMeshActor`s
//! pointing at the original asset.

use std::fmt::Write;

use super::geometry::degrees_to_rotator as rot;
use super::geometry::{bounds, Poly, Slot};
use super::pieces::{actor_class, item_geometry, PieceCache};
use super::{pickup, Csg, ItemKind, MapItem, MapProject, TargetGame};

/// `PF_Semisolid`: the brush adds polygons without cutting the BSP, which
/// is what an arbitrary (non-convex, open) mesh needs.
const PF_SEMISOLID: u32 = 0x20;

/// The engine's own placeholder texture (UT99 and UT2004 both ship it).
const DEFAULT_TEXTURE: &str = "Engine.DefaultTexture";

/// Polygons above this count in one brush make UnrealEd's CSG slow.
const BIG_BRUSH: usize = 4000;

pub struct T3dOutput {
    pub text: String,
    pub warnings: Vec<String>,
    pub brushes: usize,
    pub actors: usize,
}

fn num(x: f32) -> String {
    format!("{:+013.6}", if x == 0.0 { 0.0 } else { x })
}

fn vec3(x: [f32; 3]) -> String {
    format!("{},{},{}", num(x[0]), num(x[1]), num(x[2]))
}

fn location(p: [f32; 3]) -> String {
    format!("(X={:.6},Y={:.6},Z={:.6})", p[0], p[1], p[2])
}

/// How one brush actor is written.
struct BrushSpec {
    index: usize,
    /// Brush location; polygons are relative to it.
    at: [f32; 3],
    csg: Option<Csg>,
    poly_flags: u32,
    /// Write slot texture names (the game has those textures).
    texture_names: bool,
}

/// Brush T3D lines for `polys`.
fn write_brush(
    out: &mut String,
    spec: BrushSpec,
    polys: &[Poly],
    slots: &[Slot],
    game: TargetGame,
) {
    let BrushSpec {
        index,
        at,
        csg,
        poly_flags,
        texture_names,
    } = spec;
    let name = format!("Brush{index}");
    let model = format!("Model{index}");
    let _ = writeln!(out, "Begin Actor Class=Brush Name={name}");
    match csg {
        Some(Csg::Add) => {
            let _ = writeln!(out, "    CsgOper=CSG_Add");
        }
        Some(Csg::Subtract) => {
            let _ = writeln!(out, "    CsgOper=CSG_Subtract");
        }
        None => {}
    }
    if poly_flags != 0 {
        let _ = writeln!(out, "    PolyFlags={poly_flags}");
    }
    let _ = writeln!(out, "    MainScale=(SheerAxis=SHEER_ZX)");
    let _ = writeln!(out, "    PostScale=(SheerAxis=SHEER_ZX)");
    let _ = writeln!(out, "    Location={}", location(at));
    let _ = writeln!(out, "    Begin Brush Name={model}");
    let _ = writeln!(out, "       Begin PolyList");
    for p in polys {
        let texture = slots
            .get(p.slot)
            .and_then(|s| s.name.as_deref())
            .filter(|_| texture_names)
            // UnrealEd's Map Check flags faces without one ("NULL material").
            .unwrap_or(DEFAULT_TEXTURE);
        let mut head = String::from("          Begin Polygon");
        let _ = write!(head, " Texture={texture}");
        if poly_flags != 0 {
            let _ = write!(head, " Flags={poly_flags}");
        }
        let _ = writeln!(out, "{head}");
        let _ = writeln!(out, "             Origin   {}", vec3(p.origin));
        let _ = writeln!(out, "             Normal   {}", vec3(p.normal));
        let _ = writeln!(out, "             TextureU {}", vec3(p.u));
        let _ = writeln!(out, "             TextureV {}", vec3(p.v));
        for v in &p.verts {
            let _ = writeln!(out, "             Vertex   {}", vec3(*v));
        }
        let _ = writeln!(out, "          End Polygon");
    }
    let _ = writeln!(out, "       End PolyList");
    let _ = writeln!(out, "    End Brush");
    let level = match game {
        TargetGame::Ut99 => "MyLevel",
        TargetGame::Ut2004 => "myLevel",
    };
    let _ = writeln!(out, "    Brush=Model'{level}.{model}'");
    let _ = writeln!(out, "    Name={name}");
    let _ = writeln!(out, "End Actor");
}

fn rotation_line(item: &MapItem) -> Option<String> {
    let r = item.rotation.map(rot);
    (r != [0, 0, 0]).then(|| format!("    Rotation=(Pitch={},Yaw={},Roll={})", r[0], r[1], r[2]))
}

/// `xWeaponBase` default CollisionHeight (XGame class defaults).
const XWEAPONBASE_HEIGHT: f32 = 3.0;

/// Height of the walkable surface under `p` (at or below it), from the
/// brushes: tops of solid brushes and floors of carved ones. Map pieces and
/// meshes are ignored.
fn floor_below(project: &MapProject, cache: &mut PieceCache, p: [f32; 3]) -> Option<f32> {
    let mut best: Option<f32> = None;
    for item in &project.items {
        let ItemKind::Brush { csg, .. } = &item.kind else {
            continue;
        };
        let Ok(g) = item_geometry(item, cache) else {
            continue;
        };
        for poly in &g.geometry.polys {
            // Outward normal: up for a solid top, down for a carved floor.
            let walkable = match csg {
                Csg::Add => poly.normal[2] > 0.7,
                Csg::Subtract => poly.normal[2] < -0.7,
            };
            if !walkable {
                continue;
            }
            let verts: Vec<[f32; 3]> = poly
                .verts
                .iter()
                .map(|v| {
                    [
                        v[0] + item.location[0],
                        v[1] + item.location[1],
                        v[2] + item.location[2],
                    ]
                })
                .collect();
            if !inside_xy(&verts, p) {
                continue;
            }
            // Plane height at (x, y): n . (q - v0) = 0.
            let n = poly.normal;
            let v0 = verts[0];
            let z = v0[2] - (n[0] * (p[0] - v0[0]) + n[1] * (p[1] - v0[1])) / n[2];
            if z <= p[2] + 1.0 && best.is_none_or(|b| z > b) {
                best = Some(z);
            }
        }
    }
    best
}

/// Whether `p`'s X/Y falls inside the convex polygon's X/Y projection.
fn inside_xy(verts: &[[f32; 3]], p: [f32; 3]) -> bool {
    let mut sign = 0.0f32;
    for (i, a) in verts.iter().enumerate() {
        let b = verts[(i + 1) % verts.len()];
        let c = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        if c.abs() < 1e-4 {
            continue;
        }
        if sign == 0.0 {
            sign = c.signum();
        } else if c.signum() != sign {
            return false;
        }
    }
    true
}

/// Write the whole project as T3D.
pub fn write(project: &MapProject, cache: &mut PieceCache) -> T3dOutput {
    let game = project.game;
    let mut out = String::new();
    let mut warnings = project.check();
    let mut brushes = 0usize;
    let mut actors = 0usize;
    let mut counters: std::collections::HashMap<String, usize> = Default::default();
    let mut next_name = |class: &str| {
        let n = counters.entry(class.to_string()).or_default();
        *n += 1;
        format!("{class}{}", *n - 1)
    };

    let _ = writeln!(out, "Begin Map");
    // Level info: title and author shown in the game's map list.
    let _ = writeln!(out, "Begin Actor Class=LevelInfo Name=LevelInfo0");
    let title = if project.title.is_empty() {
        &project.name
    } else {
        &project.title
    };
    let _ = writeln!(out, "    Title=\"{}\"", title.replace('"', "'"));
    if !project.author.is_empty() {
        let _ = writeln!(out, "    Author=\"{}\"", project.author.replace('"', "'"));
    }
    let _ = writeln!(out, "    Name=LevelInfo0");
    let _ = writeln!(out, "End Actor");
    // The builder brush (UnrealEd's red brush), as every exported map has.
    let builder = super::geometry::brush_polys(&super::BrushShape::Box {
        x: 256.0,
        y: 256.0,
        z: 256.0,
    });
    let spec = BrushSpec {
        index: 0,
        at: [0.0; 3],
        csg: None,
        poly_flags: 0,
        texture_names: false,
    };
    write_brush(&mut out, spec, &builder, &[Slot::default()], game);

    for item in &project.items {
        match &item.kind {
            ItemKind::Brush { .. } | ItemKind::Mesh { .. } => {
                let g = match item_geometry(item, cache) {
                    Ok(g) => g,
                    Err(e) => {
                        warnings.push(format!("{} skipped: {e}", item.display_name()));
                        continue;
                    }
                };
                // UT2004 static meshes from UT2004 packages stay real assets.
                if let (TargetGame::Ut2004, Some(path)) = (
                    game,
                    g.piece.as_ref().and_then(|p| p.static_mesh_path.clone()),
                ) {
                    let _ = writeln!(
                        out,
                        "Begin Actor Class=StaticMeshActor Name={}",
                        next_name("StaticMeshActor")
                    );
                    let _ = writeln!(out, "    StaticMesh=StaticMesh'{path}'");
                    let _ = writeln!(out, "    Location={}", location(item.location));
                    if let Some(r) = rotation_line(item) {
                        let _ = writeln!(out, "{r}");
                    }
                    if item.scale != [1.0; 3] {
                        let s = item.scale;
                        let _ = writeln!(
                            out,
                            "    DrawScale3D=(X={:.6},Y={:.6},Z={:.6})",
                            s[0], s[1], s[2]
                        );
                    }
                    let _ = writeln!(out, "End Actor");
                    actors += 1;
                    continue;
                }
                if g.geometry.polys.is_empty() {
                    warnings.push(format!("{} has no polygons", item.display_name()));
                    continue;
                }
                let is_piece = g.piece.is_some();
                if is_piece {
                    let same_game = g.piece.as_ref().and_then(|p| p.game) == Some(game);
                    let is_map = matches!(&item.kind, ItemKind::Mesh { object: None, .. });
                    if is_map {
                        // A map piece's walls face inward; carve room around
                        // it so they stand in open space.
                        let (lo, hi) = bounds(
                            g.geometry
                                .polys
                                .iter()
                                .flat_map(|p| p.verts.iter().copied()),
                        );
                        let margin = 64.0;
                        let size = [0, 1, 2].map(|k| hi[k] - lo[k] + 2.0 * margin);
                        let centre = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
                        let carve = super::geometry::brush_polys(&super::BrushShape::Box {
                            x: size[0],
                            y: size[1],
                            z: size[2],
                        });
                        brushes += 1;
                        let at = [0, 1, 2].map(|k| item.location[k] + centre[k]);
                        let spec = BrushSpec {
                            index: brushes,
                            at,
                            csg: Some(Csg::Subtract),
                            poly_flags: 0,
                            texture_names: false,
                        };
                        write_brush(&mut out, spec, &carve, &[Slot::default()], game);
                    }
                    if g.geometry.polys.len() > BIG_BRUSH {
                        warnings.push(format!(
                            "{} is {} polygons in one brush; UnrealEd's Build will be slow (crop it smaller if it struggles).",
                            item.display_name(),
                            g.geometry.polys.len()
                        ));
                    }
                    if !same_game {
                        warnings.push(format!(
                            "{} comes from another game: its textures are not in {} packages, so it gets the editor's default texture.",
                            item.display_name(),
                            game.label()
                        ));
                    }
                    brushes += 1;
                    let spec = BrushSpec {
                        index: brushes,
                        at: item.location,
                        csg: Some(Csg::Add),
                        poly_flags: PF_SEMISOLID,
                        texture_names: same_game,
                    };
                    write_brush(&mut out, spec, &g.geometry.polys, &g.geometry.slots, game);
                } else {
                    brushes += 1;
                    let spec = BrushSpec {
                        index: brushes,
                        at: item.location,
                        csg: g.csg,
                        poly_flags: 0,
                        texture_names: true,
                    };
                    write_brush(&mut out, spec, &g.geometry.polys, &g.geometry.slots, game);
                }
            }
            _ => {
                let Some(class_path) = actor_class(item, game) else {
                    continue;
                };
                let class = class_path
                    .rsplit('.')
                    .next()
                    .unwrap_or(&class_path)
                    .to_string();
                let _ = writeln!(out, "Begin Actor Class={class} Name={}", next_name(&class));
                let mut at = item.location;
                if class == "xWeaponBase" {
                    // UnrealEd's Map Check traces 10 units down from a base's
                    // origin and reports "is floating" on a miss, so stand it
                    // on the floor below (origin = floor + CollisionHeight 3).
                    if let Some(floor) = floor_below(project, cache, at) {
                        at[2] = floor + XWEAPONBASE_HEIGHT;
                    }
                }
                let _ = writeln!(out, "    Location={}", location(at));
                if let Some(r) = rotation_line(item) {
                    let _ = writeln!(out, "{r}");
                }
                match &item.kind {
                    ItemKind::PlayerStart { team: Some(t) } => {
                        let _ = writeln!(out, "    TeamNumber={t}");
                    }
                    ItemKind::Light {
                        radius,
                        brightness,
                        hue,
                        saturation,
                    } => {
                        let _ = writeln!(
                            out,
                            "    LightBrightness={}",
                            brightness.clamp(0.0, 255.0).round() as i32
                        );
                        let _ = writeln!(out, "    LightHue={hue}");
                        let _ = writeln!(out, "    LightSaturation={saturation}");
                        let _ = writeln!(
                            out,
                            "    LightRadius={}",
                            radius.clamp(0.0, 255.0).round() as i32
                        );
                    }
                    ItemKind::Pickup { pickup: id } if class == "xWeaponBase" => {
                        if let Some(weapon) = pickup(id).and_then(|d| d.ut2004) {
                            let _ = writeln!(out, "    WeaponType=Class'{weapon}'");
                        }
                    }
                    _ => {}
                }
                let _ = writeln!(out, "End Actor");
                actors += 1;
            }
        }
    }
    let _ = writeln!(out, "End Map");
    T3dOutput {
        text: out,
        warnings,
        brushes,
        actors,
    }
}

/// Steps to turn the `.t3d` into a playable map, for the CLI and viewer.
pub fn how_to_play(project: &MapProject, t3d_name: &str) -> String {
    let game = project.game;
    let editor = match game {
        TargetGame::Ut99 => "UnrealEd (UnrealTournament\\System\\UnrealEd.exe)",
        TargetGame::Ut2004 => "UnrealEd (UT2004\\System\\UnrealEd.exe)",
    };
    format!(
        "1. Open {editor}.\n\
         2. File > Import, pick {t3d_name}, answer \"Import Everything\".\n\
         3. Build > Build All (rebuilds geometry, lighting and bot paths).\n\
         4. File > Save As {}.{} in the game's Maps folder.\n\
         5. Start the game: the map is listed under its prefix ({}).",
        project.name,
        game.map_extension(),
        project.name.split('-').next().unwrap_or("DM")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapbuild::{MapItem, MapProject, TargetGame};

    #[test]
    fn starter_t3d_has_rooms_starts_and_pickups() {
        for game in [TargetGame::Ut99, TargetGame::Ut2004] {
            let m = MapProject::starter("DM-Test", game);
            let out = write(&m, &mut PieceCache::default());
            let t = &out.text;
            assert!(t.starts_with("Begin Map\n") && t.ends_with("End Map\n"));
            assert_eq!(
                t.matches("Begin Actor").count(),
                t.matches("End Actor").count()
            );
            assert_eq!(
                t.matches("Begin Polygon").count(),
                t.matches("End Polygon").count()
            );
            assert!(t.contains("CsgOper=CSG_Subtract"));
            // Every face names a texture (UnrealEd flags NULL materials).
            assert_eq!(
                t.matches("Begin Polygon").count(),
                t.matches("Begin Polygon Texture=").count()
            );
            assert_eq!(t.matches("Class=PlayerStart").count(), 4);
            assert_eq!(t.matches("Class=Light ").count(), 4);
            assert_eq!(out.brushes, 3);
            match game {
                TargetGame::Ut99 => {
                    assert!(t.contains("Class=ShockRifle"));
                    assert!(t.contains("Class=MedBox"));
                    assert!(t.contains("Model'MyLevel.Model1'"));
                }
                TargetGame::Ut2004 => {
                    assert!(t.contains("Class=xWeaponBase"));
                    assert!(t.contains("WeaponType=Class'XWeapons.ShockRifle'"));
                    assert!(t.contains("Class=HealthPack"));
                }
            }
            assert!(out.warnings.is_empty(), "{:?}", out.warnings);
        }
    }

    #[test]
    fn weapon_bases_stand_on_the_floor() {
        let m = MapProject::starter("DM-Test", TargetGame::Ut2004);
        let t = write(&m, &mut PieceCache::default()).text;
        // Starter weapons hover at Z=40 over the carved room's floor (Z=0).
        let bases: Vec<&str> = t
            .split("Begin Actor Class=xWeaponBase")
            .skip(1)
            .map(|b| b.lines().find(|l| l.contains("Location=")).unwrap())
            .collect();
        assert_eq!(bases.len(), 2);
        for line in bases {
            assert!(line.ends_with("Z=3.000000)"), "{line}");
        }
    }

    #[test]
    fn numbers_use_unrealed_padding() {
        assert_eq!(num(128.0), "+00128.000000");
        assert_eq!(num(-1.0), "-00001.000000");
        assert_eq!(num(-0.0), "+00000.000000");
    }

    #[test]
    fn rotation_is_written_in_rotator_units() {
        let mut m = MapProject::new("DM-R", TargetGame::Ut2004);
        let mut s = MapItem::new(
            crate::mapbuild::ItemKind::PlayerStart { team: Some(1) },
            [0.0; 3],
        );
        s.rotation = [0.0, 90.0, 0.0];
        m.items.push(s);
        let t = write(&m, &mut PieceCache::default()).text;
        assert!(t.contains("Rotation=(Pitch=0,Yaw=16384,Roll=0)"));
        assert!(t.contains("TeamNumber=1"));
    }

    #[test]
    fn ripper_is_left_out_of_ut2004() {
        let mut m = MapProject::new("DM-R", TargetGame::Ut2004);
        m.items.push(MapItem::new(
            crate::mapbuild::ItemKind::Pickup {
                pickup: "ripper".into(),
            },
            [0.0; 3],
        ));
        let out = write(&m, &mut PieceCache::default());
        assert!(!out.text.contains("Ripper"));
        assert!(out.warnings.iter().any(|w| w.contains("Ripper")));
    }
}
