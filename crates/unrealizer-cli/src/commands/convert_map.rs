//! `convert <map> --to gltf`: one folder holding `<Map>.gltf`, `<Map>.bin`,
//! `textures/*.png` and `map.json` (actors, texture manifest, fidelity).

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Context;
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::convert::map::{
    default_search_dirs, load_linear_map, load_map, PackageSearch,
};
use unrealizer_core::export::encode_texture_png;
use unrealizer_core::export::gltf::export_level_with_lights;
use unrealizer_core::games::catalog::{sniff_file, FileKind};
use unrealizer_core::ir::IrLightKind;
use unrealizer_core::package::Package;

/// Whether `source` is a map package (holds a `Level` export, or a console
/// linear-load `.lin`/`.dat` stream whose Package 0 holds a `Level`).
pub fn is_map(source: &Path) -> anyhow::Result<bool> {
    if let Ok((pkg, _data)) = Package::open(source) {
        return Ok(pkg
            .exports
            .iter()
            .any(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Level")));
    }
    if sniff_file(source).ok() == Some(FileKind::LinearLoad) {
        return Ok(unrealizer_core::assets::linear::has_linear_level(source));
    }
    Ok(false)
}

pub fn run(
    source: &Path,
    output_dir: &Path,
    report_path: Option<&Path>,
    search: &[PathBuf],
    json: bool,
) -> anyhow::Result<()> {
    let mut search = PackageSearch::new(default_search_dirs(source, search));
    let closure = match Package::open(source) {
        Ok((pkg, data)) => load_map(&source.display().to_string(), &pkg, &data, &mut search)
            .context("failed to load map")?,
        Err(open_err) => {
            if sniff_file(source).ok() == Some(FileKind::LinearLoad) {
                let raw = std::fs::read(source)
                    .with_context(|| format!("failed to read {}", source.display()))?;
                load_linear_map(&source.display().to_string(), &raw, &mut search)
                    .context("failed to load linear-load map")?
            } else {
                return Err(open_err)
                    .with_context(|| format!("failed to parse {}", source.display()));
            }
        }
    };

    let raw_map_name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Map")
        .to_string();
    let map_name = super::convert::sanitize_output_stem(&raw_map_name);
    std::fs::create_dir_all(output_dir.join("textures"))
        .with_context(|| format!("failed to create {}", output_dir.display()))?;
    let gltf_path = output_dir.join(format!("{map_name}.gltf"));
    let bin_name = format!("{map_name}.bin");

    let bsp_triangles = closure.world.indices.len() / 3;
    let terrain_triangles: usize = closure.terrains.iter().map(|t| t.indices.len() / 3).sum();
    let mut world_meshes = Vec::with_capacity(1 + closure.terrains.len());
    if !closure.world.vertices.is_empty() {
        world_meshes.push(closure.world);
    }
    world_meshes.extend(closure.terrains);
    let doc = export_level_with_lights(
        &map_name,
        &world_meshes,
        &closure.placed_meshes,
        &closure.actors,
        &closure.level.lights,
        &closure.materials,
        &closure.textures,
        &[],
        &bin_name,
        "textures",
    )
    .context("failed to build glTF document")?;
    // Animated textures: glTF has no flipbooks, so each animated slot's
    // material carries its frames in `extras.unrealizer_animation` (frame 0
    // is the base colour texture); the frames are written next to it.
    let mut tex_alloc = unrealizer_core::export::gltf::TextureFileAllocator::new();
    let mut texture_files =
        tex_alloc.alloc_slot_textures(closure.materials.len(), &closure.textures, &[]);
    let mut animations = Vec::new();
    let has_tex_anims = closure.texture_animations.iter().any(Option::is_some);
    let gltf_text = if has_tex_anims {
        let mut gltf_json: serde_json::Value =
            serde_json::from_str(&doc.json).context("glTF document is not JSON")?;
        for (slot, anim) in closure.texture_animations.iter().enumerate() {
            let Some(anim) = anim else { continue };
            let frames: Vec<String> = anim
                .frames
                .iter()
                .map(|f| {
                    let (file_name, is_new) = tex_alloc.file_name_for(&f.name);
                    if is_new {
                        texture_files.push((file_name.clone(), f));
                    }
                    format!("textures/{file_name}")
                })
                .collect();
            let info = serde_json::json!({ "frames": frames, "fps": anim.fps });
            if let Some(material) = gltf_json["materials"].get_mut(slot) {
                material["extras"]["unrealizer_animation"] = info.clone();
            }
            animations.push(serde_json::json!({
                "texture": closure.textures[slot].as_ref().map(|t| t.name.clone()),
                "frames": frames,
                "fps": anim.fps,
            }));
        }
        serde_json::to_string(&gltf_json)?
    } else {
        doc.json
    };
    std::fs::write(&gltf_path, &gltf_text)
        .with_context(|| format!("failed to write {}", gltf_path.display()))?;
    std::fs::write(output_dir.join(&bin_name), &doc.bin)?;

    for (file_name, texture) in texture_files {
        let png = encode_texture_png(texture).context("failed to encode texture PNG")?;
        std::fs::write(output_dir.join("textures").join(&file_name), png)?;
    }

    let resolved = closure.texture_status.iter().filter(|(_, ok)| *ok).count();
    let unresolved: Vec<&str> = closure
        .texture_status
        .iter()
        .filter(|(_, ok)| !*ok)
        .map(|(name, _)| name.as_str())
        .collect();
    let actors: Vec<serde_json::Value> = closure
        .actors
        .iter()
        .map(|(a, mesh)| {
            serde_json::json!({
                "name": a.name,
                "class": a.class,
                "location": a.location,
                "rotation": a.rotation,
                "draw_scale": a.draw_scale,
                "draw_scale3d": a.draw_scale3d,
                "mesh_exported": mesh.is_some(),
            })
        })
        .collect();
    let lights: Vec<serde_json::Value> = closure
        .level
        .lights
        .iter()
        .map(|l| {
            let kind = match l.kind {
                IrLightKind::Point => "point",
                IrLightKind::Spot => "spot",
                IrLightKind::Directional => "directional",
                IrLightKind::Sky => "sky",
            };
            let mut val = serde_json::json!({
                "name": l.name,
                "class": l.class,
                "kind": kind,
                "location": l.location,
                "rotation": l.rotation,
                "color": l.color,
                "intensity": l.intensity,
                "radius": l.radius,
                "inner_cone_deg": l.inner_cone_deg,
                "outer_cone_deg": l.outer_cone_deg,
            });
            if let Some(lc) = l.lower_color {
                val["lower_color"] = serde_json::json!(lc);
            }
            if let Some(lb) = l.lower_brightness {
                val["lower_brightness"] = serde_json::json!(lb);
            }
            val
        })
        .collect();
    let redacted_source =
        unrealizer_core::ir::closure::redact_home_path(&source.display().to_string());
    let manifest = serde_json::json!({
        "source": redacted_source,
        "target": "gltf",
        "bsp_triangles": bsp_triangles,
        "terrain_triangles": terrain_triangles,
        "light_count": lights.len(),
        "lights": lights,
        "textures_resolved": resolved,
        "textures_unresolved": unresolved,
        "texture_animations": animations,
        "actors": actors,
        "report": closure.report,
    });
    serde_json::to_writer_pretty(
        std::fs::File::create(output_dir.join("map.json"))?,
        &manifest,
    )?;
    if let Some(report_path) = report_path {
        serde_json::to_writer_pretty(std::fs::File::create(report_path)?, &manifest)?;
    }

    let placed = closure.actors.iter().filter(|(_, m)| m.is_some()).count();
    if json {
        let out = serde_json::json!({
            "source": source.display().to_string(),
            "target": "gltf",
            "status": "ok",
            "output": gltf_path.display().to_string(),
            "bsp_triangles": bsp_triangles,
            "terrain_triangles": terrain_triangles,
            "actors": closure.actors.len(),
            "actors_with_mesh": placed,
            "lights": closure.level.lights.len(),
            "textures_resolved": resolved,
            "textures_unresolved": unresolved.len(),
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("\nunrealizer convert --to gltf (map)");
        println!("  output: {}", gltf_path.display());
        println!(
            "  {} BSP triangles, {} terrain triangles, {} actors ({} with meshes), {} lights, {} texture(s) resolved, {} unresolved",
            bsp_triangles,
            terrain_triangles,
            closure.actors.len(),
            placed,
            closure.level.lights.len(),
            resolved,
            unresolved.len()
        );
        if !unresolved.is_empty() {
            println!("  {}", unresolved_summary(&unresolved));
        }
    }
    Ok(())
}

/// One line on the textures a map could not find. A map can miss dozens,
/// nearly all from a handful of packages, so name the packages to look for;
/// every texture name is in `map.json`.
fn unresolved_summary(unresolved: &[&str]) -> String {
    let mut packages: Vec<&str> = Vec::new();
    for name in unresolved {
        if let Some((package, _)) = name.split_once('.') {
            if !packages.iter().any(|p| p.eq_ignore_ascii_case(package)) {
                packages.push(package);
            }
        }
    }
    let from = if packages.is_empty() {
        String::new()
    } else {
        format!(" from {}", packages.join(", "))
    };
    format!(
        "unresolved: {} texture(s){from} (pass --search <dir> for the folder that holds \
         those packages; every name is in map.json)",
        unresolved.len()
    )
}

#[cfg(test)]
mod tests {
    use super::unresolved_summary;

    #[test]
    fn unresolved_summary_names_each_package_once() {
        let line = unresolved_summary(&[
            "T_NK_Tech.Wall01",
            "t_nk_tech.Wall02",
            "T_Terrain.Rock",
            "LooseTexture",
        ]);
        assert!(line.starts_with("unresolved: 4 texture(s) from T_NK_Tech, T_Terrain ("));
        assert!(!line.contains("Wall01"));
        assert!(line.contains("map.json"));
    }

    #[test]
    fn unresolved_summary_without_package_names() {
        let line = unresolved_summary(&["LooseTexture"]);
        assert!(line.starts_with("unresolved: 1 texture(s) (pass --search"));
    }
}
