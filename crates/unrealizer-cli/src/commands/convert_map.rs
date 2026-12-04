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
use unrealizer_core::export::gltf::{export_level, export_level_with_lights};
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

    let world_mesh_count = usize::from(!closure.world.vertices.is_empty()) + closure.terrains.len();
    let collision = map_collision(&closure, world_mesh_count, &map_name);
    let transparent_materials: Vec<_> = closure
        .materials
        .iter()
        .enumerate()
        .filter_map(|(slot, mat)| {
            let mat = mat.as_ref()?;
            (mat.blend_mode != unrealizer_core::ir::material::BlendMode::Opaque).then(|| {
                serde_json::json!({
                    "slot": slot, "name": mat.name, "source": mat.source_name, "blend": mat.blend_mode,
                    "unlit": mat.unlit, "note": mat.fidelity_note,
                })
            })
        })
        .collect();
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
        &closure.normal_textures,
        &bin_name,
        "textures",
    )
    .context("failed to build glTF document")?;
    // Animated textures: glTF has no flipbooks, so each animated slot's
    // material carries its frames in `extras.unrealizer_animation` (frame 0
    // is the base colour texture); the frames are written next to it.
    let mut tex_alloc = unrealizer_core::export::gltf::TextureFileAllocator::new();
    let mut texture_files = tex_alloc.alloc_slot_textures(
        closure.materials.len(),
        &closure.textures,
        &closure.normal_textures,
    );
    let mut animations = Vec::new();
    let has_tex_anims = closure.texture_animations.iter().any(Option::is_some);
    let gltf_text = if has_tex_anims || !closure.layered_uvs.is_empty() {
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
        const TRANSFORM: &str = "KHR_texture_transform";
        let mut transformed = false;
        for (&slot, uvs) in &closure.layered_uvs {
            let material = &mut gltf_json["materials"][slot];
            material["extras"]["unrealizer_layer_mixes"] = serde_json::json!(uvs.mixes);
            if uvs.color != [1.0; 2] {
                material["pbrMetallicRoughness"]["baseColorTexture"]["extensions"][TRANSFORM] =
                    serde_json::json!({"scale": uvs.color});
                transformed = true;
            }
            if let Some(scale) = uvs.normal.filter(|scale| *scale != [1.0; 2]) {
                material["normalTexture"]["extensions"][TRANSFORM] =
                    serde_json::json!({"scale": scale});
                transformed = true;
            }
        }
        if transformed {
            let used = &mut gltf_json["extensionsUsed"];
            if used.is_null() {
                *used = serde_json::json!([]);
            }
            used.as_array_mut()
                .context("invalid glTF extensions")?
                .push(serde_json::json!(TRANSFORM));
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
            if l.rendering != Default::default() {
                val["ue3_rendering"] = serde_json::json!(l.rendering);
            }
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
    let mut manifest = serde_json::json!({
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
    if !closure.level.map_actors.is_empty() {
        manifest["map_actors"] = serde_json::json!(&closure.level.map_actors);
    }
    if !closure.level.navigation_links.is_empty() {
        manifest["navigation_links"] = serde_json::json!(&closure.level.navigation_links);
    }
    let world_settings = &closure.level.world_settings;
    if world_settings.kill_z.is_some() || world_settings.music.is_some() {
        manifest["world_settings"] = serde_json::json!(world_settings);
    }
    let mut decal_materials = serde_json::Map::new();
    for actor in &closure.level.map_actors {
        let Some(slot) = actor.decal.as_ref().and_then(|decal| decal.material_slot) else {
            continue;
        };
        decal_materials.entry(slot.to_string()).or_insert_with(|| {
            let material = closure.materials[slot].as_ref().expect("resolved UE3 slot");
            let texture = closure.textures[slot].as_ref();
            serde_json::json!({
                "name": material.source_name,
                "blend": material.blend_mode,
                "tint": material.base_color_tint,
                "alpha_cutoff": (material.blend_mode == unrealizer_core::ir::material::BlendMode::Masked)
                    .then_some(material.alpha_cutoff),
                "texture": texture.map(|texture| format!("textures/{}", tex_alloc.file_name_for(&texture.name).0)),
                "srgb": texture.is_some_and(|texture| texture.srgb),
                "note": material.fidelity_note,
            })
        });
    }
    if !decal_materials.is_empty() {
        manifest["decal_materials"] = serde_json::Value::Object(decal_materials);
    }
    if let Some(collision) = collision {
        manifest["collision"] = collision;
        manifest["transparent_materials"] = serde_json::json!(transparent_materials);
        std::fs::write(
            output_dir.join("import_ue_map.py"),
            include_str!("../../../../scripts/import_ue_map.py"),
        )?;
        std::fs::write(
            output_dir.join("import_ue_gameplay.py"),
            include_str!("../../../../scripts/import_ue_gameplay.py"),
        )?;
        if closure.level.map_actors.iter().any(|actor| actor.lens_flare.is_some()) {
            std::fs::write(
                output_dir.join("import_ue_lens_flare.py"),
                include_str!("../../../../scripts/import_ue_lens_flare.py"),
            )?;
        }
        if !closure.particle_meshes.is_empty() {
            let folder = output_dir.join("particle_meshes");
            std::fs::create_dir_all(&folder)?;
            for (index, mesh) in closure.particle_meshes.iter().enumerate() {
                let name = format!("SM_UE3Particle_{index}");
                let binary = format!("{name}.bin");
                let mut geometry = mesh.clone();
                geometry.sections.retain(|section| section.index_count > 0);
                let section_materials: Vec<_> = geometry.sections.iter_mut().enumerate()
                    .map(|(section_index, section)| {
                        section.material_index = section_index as i32;
                        let mut material = unrealizer_core::ir::material::IrMaterial::new(
                            format!("UE3Particle_{index}_Section_{section_index}"),
                        );
                        material.uses_vertex_color = true;
                        Some(material)
                    })
                    .collect();
                let doc = export_level_with_lights(
                    &name, &[geometry], &[], &[], &[], &section_materials, &[], &[], &binary, "textures",
                ).context("failed to build particle mesh glTF")?;
                std::fs::write(folder.join(format!("{name}.gltf")), doc.json)?;
                std::fs::write(folder.join(binary), doc.bin)?;
            }
        }
        let ambient = &closure.ambient;
        if !ambient.emitters.is_empty()
            || !ambient.unresolved.is_empty()
            || !ambient.movers.is_empty()
            || !ambient.unresolved_mover_cues.is_empty()
        {
            let folder = output_dir.join("audio");
            std::fs::create_dir_all(&folder)?;
            let mut waves = serde_json::Map::new();
            for (index, sound) in ambient.waves.iter().enumerate() {
                let name = unrealizer_core::export::gltf::sanitize_file_stem(&sound.name, "wave");
                let file = format!("ambient_{index}_{name}.wav");
                match unrealizer_core::codecs::audio::to_wav(sound) {
                    Ok(wav) => {
                        std::fs::write(folder.join(&file), wav)?;
                        waves.insert(index.to_string(), serde_json::json!({ "file": file }));
                    }
                    Err(error) => {
                        eprintln!("Could not convert map audio wave {}: {error}", sound.name)
                    }
                }
            }
            manifest["ambient"] = serde_json::json!({
                "emitters": ambient.emitters,
                "waves": waves,
                "unresolved": ambient.unresolved,
                "movers": ambient.movers,
                "unresolved_mover_cues": ambient.unresolved_mover_cues,
            });
        }
        let default_reverb = &closure.level.default_reverb;
        if let Some(settings) = default_reverb {
            manifest["default_reverb"] = serde_json::json!(settings);
        }
        if manifest.get("ambient").is_some()
            || default_reverb.is_some()
            || closure.level.map_actors.iter().any(|a| a.reverb.is_some())
        {
            std::fs::write(
                output_dir.join("import_ue_ambient.py"),
                include_str!("../../../../scripts/import_ue_ambient.py"),
            )?;
        }
        if let Some(graph) = &closure.kismet {
            manifest["kismet"] = serde_json::json!(graph);
        }
        if !closure.matinee.is_empty() {
            manifest["matinee"] = serde_json::json!(&closure.matinee);
        }
        if !closure.matinee.is_empty() || closure.kismet.is_some() {
            std::fs::write(
                output_dir.join("import_ue_matinee.py"),
                include_str!("../../../../scripts/import_ue_matinee.py"),
            )?;
        }
        if !closure.light_beams.is_empty() {
            let folder = output_dir.join("light_beams");
            std::fs::create_dir_all(&folder)?;
            let mut beams = serde_json::Map::new();
            for (slot, beam) in closure.light_beams {
                let mut files = Vec::new();
                for (i, texture) in beam.falloffs.iter().enumerate() {
                    let name = format!("beam_{slot}_{i}.png");
                    std::fs::write(folder.join(&name), encode_texture_png(texture)?)?;
                    files.push(serde_json::json!({
                        "file": name, "srgb": texture.srgb, "address": beam.address[i],
                    }));
                }
                beams.insert(
                    slot.to_string(),
                    serde_json::json!({
                        "falloffs": files, "color": beam.color, "opacity": beam.opacity,
                        "distance": beam.distance, "projection": beam.projection,
                        "depth_scale": beam.depth_scale, "depth_max": beam.depth_max,
                        "two_sided": beam.two_sided,
                    }),
                );
            }
            manifest["light_beams"] = serde_json::Value::Object(beams);
        }
        if !closure.level.height_fog.is_empty() {
            manifest["height_fog"] = serde_json::json!(&closure.level.height_fog);
        }
        if !closure.level.height_fog.is_empty()
            || closure
                .level
                .map_actors
                .iter()
                .any(|a| a.post_process.is_some())
        {
            std::fs::write(
                output_dir.join("import_ue_atmosphere.py"),
                include_str!("../../../../scripts/import_ue_atmosphere.py"),
            )?;
        }
        if !closure.fog_sheets.is_empty() {
            let folder = output_dir.join("fog_sheets");
            std::fs::create_dir_all(&folder)?;
            let mut sheets = serde_json::Map::new();
            for (slot, sheet) in closure.fog_sheets {
                let name = format!("fog_{slot}.png");
                std::fs::write(folder.join(&name), encode_texture_png(&sheet.falloff)?)?;
                sheets.insert(
                    slot.to_string(),
                    serde_json::json!({
                        "file": name, "srgb": sheet.falloff.srgb,
                        "color": sheet.color, "opacity": sheet.opacity, "distance": sheet.distance,
                        "density": sheet.density, "falloff_exponent": sheet.falloff_exponent,
                    }),
                );
            }
            manifest["fog_sheets"] = serde_json::Value::Object(sheets);
        }
        if !closure.surface_layers.is_empty() || !closure.material_channels.is_empty() {
            use unrealizer_core::convert::map::{MapGlassDistortion, MapSurfaceLayer};

            let folder = output_dir.join("surface_layers");
            std::fs::create_dir_all(&folder)?;
            let mut layers = serde_json::Map::new();
            let mut cubes = std::collections::HashMap::new();
            let sorted_layers: std::collections::BTreeMap<_, _> =
                closure.surface_layers.into_iter().collect();
            for (slot, layer) in sorted_layers {
                let write =
                    |texture: &unrealizer_core::ir::IrTexture, role: &str| -> anyhow::Result<_> {
                        let name = format!("layer_{slot}_{role}.png");
                        std::fs::write(folder.join(&name), encode_texture_png(texture)?)?;
                        Ok(serde_json::json!({"file": name, "srgb": texture.srgb}))
                    };
                let record = match layer {
                    MapSurfaceLayer::Glass {
                        mask,
                        channel,
                        gain,
                        bias,
                        stain_gain,
                        distortion,
                        normal,
                        damage,
                        emissive_bias,
                        reflection,
                    } => {
                        let distortion = match distortion {
                            MapGlassDistortion::DirtRamp(gain) => {
                                serde_json::json!({"kind": "dirt_ramp", "gain": gain})
                            }
                            MapGlassDistortion::NormalChannel(channel) => {
                                serde_json::json!({"kind": "normal_channel", "channel": channel})
                            }
                        };
                        let normal = normal.as_ref().map(|t| write(t, "normal")).transpose()?;
                        let reflection = if let Some(reflection) = reflection {
                            let name = match cubes.entry(reflection.asset_key.clone()) {
                                std::collections::hash_map::Entry::Occupied(entry) => {
                                    entry.into_mut()
                                }
                                std::collections::hash_map::Entry::Vacant(entry) => {
                                    let name = format!("layer_{slot}_reflection.dds");
                                    write_cube(&folder.join(&name), &reflection)?;
                                    entry.insert(name)
                                }
                            };
                            Some(serde_json::json!({
                                "file": name, "srgb": reflection.srgb,
                                "direction_scale": reflection.direction_scale, "gain": reflection.gain,
                            }))
                        } else {
                            None
                        };
                        let cracks = damage
                            .as_ref()
                            .map(|(t, _)| write(t, "damage"))
                            .transpose()?;
                        serde_json::json!({
                            "kind": "glass", "mask": write(&mask, "mask")?, "channel": channel,
                            "gain": gain, "bias": bias, "stain_gain": stain_gain,
                            "distortion": distortion, "normal": normal, "damage": cracks,
                            "emissive_bias": emissive_bias, "reflection": reflection,
                            "damage_gain": damage.map_or(0.0, |(_, strength)| strength),
                        })
                    }
                    MapSurfaceLayer::Emissive(graph) => {
                        let kind = if graph.diffuse {
                            "animated_diffuse"
                        } else if graph.distortion.is_some() {
                            "translucent_graph"
                        } else {
                            "emissive"
                        };
                        write_material_graph(&folder, slot, "emissive", kind, &graph, &mut cubes)?
                    }
                    MapSurfaceLayer::Reflection {
                        mask,
                        channel,
                        texture,
                        strength,
                    } => {
                        let mask = mask.as_ref().map(|t| write(t, "mask")).transpose()?;
                        serde_json::json!({
                            "kind": "reflection", "channel": channel, "strength": strength,
                            "texture": write(&texture, "reflection")?, "mask": mask,
                        })
                    }
                };
                layers.insert(slot.to_string(), record);
            }
            let mut channels = serde_json::Map::new();
            for (slot, programs) in std::collections::BTreeMap::from_iter(closure.material_channels)
            {
                let mut outputs = serde_json::Map::new();
                for (channel, graph) in programs {
                    outputs.insert(
                        channel.into(),
                        write_material_graph(&folder, slot, channel, channel, &graph, &mut cubes)?,
                    );
                }
                channels.insert(slot.to_string(), serde_json::Value::Object(outputs));
            }
            if !channels.is_empty() {
                manifest["material_channels"] = serde_json::Value::Object(channels);
            }
            std::fs::write(
                output_dir.join("import_ue_emissive.py"),
                include_str!("../../../../scripts/import_ue_emissive.py"),
            )?;
            manifest["surface_layers"] = serde_json::Value::Object(layers);
            std::fs::write(
                output_dir.join("import_ue_glass.py"),
                include_str!("../../../../scripts/import_ue_glass.py"),
            )?;
        }
        if manifest.get("light_beams").is_some()
            || manifest.get("fog_sheets").is_some()
            || manifest.get("surface_layers").is_some()
        {
            std::fs::write(
                output_dir.join("import_ue_light_beams.py"),
                include_str!("../../../../scripts/import_ue_light_beams.py"),
            )?;
        }
        if !closure.liquids.surfaces.is_empty()
            || !closure.liquids.mist.is_empty()
            || closure.liquids.slime.is_some()
        {
            let folder = output_dir.join("liquids");
            std::fs::create_dir_all(&folder)?;
            let mut surfaces = Vec::new();
            for surface in &closure.liquids.surfaces {
                let textures = write_liquid_textures(&folder, surface.profile, &surface.textures)?;
                surfaces.push(
                    serde_json::json!({"slot": surface.slot, "profile": surface.profile,
                                                 "textures": textures}),
                );
            }
            manifest["liquids"] = serde_json::json!({
                "surfaces": surfaces,
                "mist": write_liquid_textures(&folder, "mist", &closure.liquids.mist)?,
                "slime": closure.liquids.slime,
            });
            std::fs::write(
                output_dir.join("import_ue_liquids.py"),
                include_str!("../../../../scripts/import_ue_liquids.py"),
            )?;
        }
    }
    if let Some(baked) = closure.baked_lighting {
        let directory = output_dir.join("lightmaps");
        std::fs::create_dir_all(&directory)?;
        for texture in &baked.textures {
            std::fs::write(
                directory.join(format!("{}.png", texture.name)),
                encode_texture_png(texture).context("failed to encode UE3 lightmap PNG")?,
            )?;
        }
        manifest["baked_lighting"] = serde_json::json!({
            "version": 1,
            "placements": baked.bindings,
        });
        let mut specular = serde_json::Map::new();
        for (slot, source) in closure.baked_specular {
            let texture = if let Some(texture) = source.texture {
                let name = format!("{}.png", texture.name);
                std::fs::write(
                    directory.join(&name),
                    encode_texture_png(&texture)
                        .context("failed to encode UE3 specular texture")?,
                )?;
                Some(serde_json::json!({"file": name}))
            } else {
                None
            };
            specular.insert(
                slot.to_string(),
                serde_json::json!({
                    "power": source.power,
                    "gain": source.gain,
                    "texture": texture,
                }),
            );
        }
        if !specular.is_empty() {
            manifest["baked_lighting"]["specular"] = serde_json::Value::Object(specular);
        }
        if let Some(bsp) = baked.bsp {
            let stem = format!("{map_name}-bsp-light");
            let name = format!("{stem}.gltf");
            let bin = format!("{stem}.bin");
            let material_slots: Vec<_> = (0..bsp.sections.len())
                .map(|i| {
                    Some(unrealizer_core::ir::material::IrMaterial::new(format!(
                        "BSP_Section_{i}"
                    )))
                })
                .collect();
            let document = export_level(
                &stem,
                &[bsp.mesh],
                &[],
                &[],
                &material_slots,
                &[],
                &[],
                &bin,
                "textures",
            )
            .context("failed to build BSP lightmap glTF")?;
            std::fs::write(output_dir.join(&name), document.json)?;
            std::fs::write(output_dir.join(bin), document.bin)?;
            manifest["baked_lighting"]["bsp"] = serde_json::json!({
                "gltf": name,
                "source_node": 1,
                "sections": bsp.sections,
                "lit_triangles": bsp.lit_triangles,
                "directional_triangles": bsp.directional_triangles,
            });
        }
        std::fs::write(
            output_dir.join("apply_ue_lightmaps.py"),
            include_str!("../../../../scripts/apply_ue_lightmaps.py"),
        )?;
    }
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

/// Writes a single uncompressed mip on each Direct3D cube face.
fn write_material_graph(
    folder: &Path,
    slot: usize,
    role: &str,
    kind: &str,
    graph: &unrealizer_core::convert::map::MapEmissiveGraph,
    cubes: &mut std::collections::HashMap<(Option<String>, usize), String>,
) -> anyhow::Result<serde_json::Value> {
    use unrealizer_core::convert::map::MapGraphTexture;
    let mut samples = Vec::with_capacity(graph.samples.len());
    for (index, sample) in graph.samples.iter().enumerate() {
        let prefix = format!("layer_{slot}_{role}_{index}");
        let mut image = match &sample.texture {
            MapGraphTexture::Image(texture) => {
                let name = format!("{prefix}.png");
                std::fs::write(folder.join(&name), encode_texture_png(texture)?)?;
                serde_json::json!({"file": name, "srgb": texture.srgb})
            }
            MapGraphTexture::Cube(cube) => {
                let name = match cubes.entry(cube.asset_key.clone()) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let name = format!("{prefix}.dds");
                        write_cube(&folder.join(&name), cube)?;
                        entry.insert(name)
                    }
                };
                serde_json::json!({"file": name, "srgb": cube.srgb, "cube": true})
            }
        };
        image["address"] = serde_json::json!(sample.address);
        image["tiling"] = serde_json::json!(sample.tiling);
        image["offset"] = serde_json::json!(sample.offset);
        image["parameter"] = serde_json::json!(sample.parameter);
        if sample.signed_rgb {
            image["signed_rgb"] = serde_json::json!(true);
        }
        if sample.particle_sub_uv {
            image["particle_sub_uv"] = serde_json::json!(true);
        }
        if let Some(coordinates) = &sample.coordinates {
            image["coordinates"] = coordinates.clone();
        }
        samples.push(image);
    }
    Ok(serde_json::json!({
        "kind": kind, "expression": graph.expression, "opacity": graph.opacity,
        "uses_vertex_color": graph.uses_vertex_color, "parameters": graph.parameters,
        "samples": samples, "two_sided": graph.two_sided, "unlit": graph.unlit,
        "blend": graph.blend, "alpha_cutoff": graph.alpha_cutoff,
        "distortion": graph.distortion,
    }))
}

fn write_cube(
    path: &Path,
    cube: &unrealizer_core::convert::map::MapGlassReflection,
) -> anyhow::Result<()> {
    use std::io::{BufWriter, Write};

    let width = cube.faces[0].width;
    let dxgi_format = if cube.srgb { 29 } else { 28 }; // R8G8B8A8_UNORM[_SRGB]
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    let mut header = [0u32; 36];
    header[0] = 124; // DDS_HEADER size
    header[1] = 0x100f; // caps, height, width, pitch, pixel format
    header[2] = width;
    header[3] = width;
    header[4] = width * 4;
    header[6] = 1;
    header[18] = 32; // DDS_PIXELFORMAT size
    header[19] = 0x4; // FOURCC
    header[20] = u32::from_le_bytes(*b"DX10");
    header[26] = 0x1008; // texture, complex
    header[27] = 0xfe00; // cubemap, all six faces
    header[31..35].copy_from_slice(&[dxgi_format, 3, 0x4, 1]); // TEXTURE2D, cube, one cube
    file.write_all(b"DDS ")?;
    for value in header {
        file.write_all(&value.to_le_bytes())?;
    }
    for face in &cube.faces {
        file.write_all(&face.pixels)?;
    }
    file.flush()?;
    Ok(())
}

fn write_liquid_textures(
    folder: &Path,
    profile: &str,
    textures: &[(&str, unrealizer_core::ir::IrTexture)],
) -> anyhow::Result<serde_json::Map<String, serde_json::Value>> {
    textures
        .iter()
        .map(|(role, texture)| {
            let name = format!("{profile}_{role}.png");
            std::fs::write(folder.join(&name), encode_texture_png(texture)?)?;
            Ok((
                role.to_string(),
                serde_json::json!({"file": name, "srgb": texture.srgb}),
            ))
        })
        .collect()
}

/// Collision is sidecar data, so ordinary glTF viewers still see the same scene.
fn map_collision(
    closure: &unrealizer_core::convert::map::MapClosure,
    world_mesh_count: usize,
    map_name: &str,
) -> Option<serde_json::Value> {
    use serde_json::json;

    let placed_collision = closure.placed_collision.as_ref()?;
    let mut meshes = vec![json!({ "mode": "triangles" }); world_mesh_count];
    meshes.extend(
        closure
            .placed_meshes
            .iter()
            .zip(placed_collision)
            .map(|(mesh, collision)| {
                let name = mesh.name.to_ascii_lowercase();
                if [
                    "s_ev_simplelightbeam_",
                    "s_ev_fogsheet_",
                    "s_ev_fogenvironment_",
                    "s_ev_falloffsphere_",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
                {
                    json!({ "mode": "none" })
                } else if !collision.hulls.is_empty() {
                    let hulls: Vec<_> = collision
                        .hulls
                        .iter()
                        .map(|hull| {
                            json!({
                                "vertices": hull.vertices,
                                "triangles": hull.triangles,
                            })
                        })
                        .collect();
                    json!({ "mode": "convex", "hulls": hulls })
                } else if collision.render_triangles {
                    json!({ "mode": "triangles" })
                } else {
                    json!({ "mode": "unavailable" })
                }
            }),
    );
    let disabled_nodes: Vec<_> = closure
        .actors
        .iter()
        .enumerate()
        .filter_map(|(i, (actor, mesh))| {
            (mesh.is_some()
                && (actor.collision_disabled || actor.class.eq_ignore_ascii_case("CameraActor")))
            .then_some(1 + world_mesh_count + i)
        })
        .collect();
    Some(json!({
        "version": 1,
        "gltf": format!("{map_name}.gltf"),
        "meshes": meshes,
        "disabled_nodes": disabled_nodes,
    }))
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
    use super::*;
    use unrealizer_core::assets::ue3::static_mesh::ConvexHull;
    use unrealizer_core::convert::map::{MapClosure, PlacedMeshCollision};
    use unrealizer_core::ir::fidelity::FidelityReport;
    use unrealizer_core::ir::{IrActor, IrLevel, IrSkeletalMesh};

    #[test]
    fn collision_uses_gltf_indices_and_preserves_per_actor_disabling() {
        let mut disabled = IrActor::new("Decoration", "StaticMeshActor");
        disabled.collision_disabled = true;
        let hull = ConvexHull {
            vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            triangles: vec![[2, 1, 0], [0, 1, 3], [1, 2, 3], [2, 0, 3]],
        };
        let closure = MapClosure {
            liquids: Default::default(),
            level: IrLevel::default(),
            world: IrSkeletalMesh::new("BSP"),
            terrains: vec![IrSkeletalMesh::new("Terrain")],
            placed_meshes: vec![
                IrSkeletalMesh::new("Door"),
                IrSkeletalMesh::new("S_EV_SimpleLightBeam_03"),
            ],
            particle_meshes: Vec::new(),
            placed_collision: Some(vec![
                PlacedMeshCollision {
                    hulls: vec![hull],
                    render_triangles: false,
                },
                PlacedMeshCollision {
                    hulls: vec![],
                    render_triangles: true,
                },
            ]),
            baked_lighting: None,
            baked_specular: Default::default(),
            layered_uvs: Default::default(),
            light_beams: Default::default(),
            fog_sheets: Default::default(),
            surface_layers: Default::default(),
            material_channels: Default::default(),
            ambient: Default::default(),
            matinee: Default::default(),
            kismet: None,
            actors: vec![
                (IrActor::new("Door", "StaticMeshActor"), Some(0)),
                (IrActor::new("Light", "PointLight"), None),
                (disabled, Some(0)),
                (IrActor::new("Beam", "StaticMeshActor"), Some(1)),
            ],
            materials: vec![],
            textures: vec![],
            normal_textures: vec![],
            texture_animations: vec![],
            texture_status: vec![],
            report: FidelityReport::new("sample", "test"),
        };
        let collision = map_collision(&closure, 2, "Test").unwrap();
        assert_eq!(collision["gltf"], "Test.gltf");
        assert_eq!(collision["disabled_nodes"], serde_json::json!([5]));
        let meshes = collision["meshes"].as_array().unwrap();
        assert_eq!(meshes.len(), 4);
        assert_eq!(meshes[0]["mode"], "triangles");
        assert_eq!(meshes[1]["mode"], "triangles");
        assert_eq!(meshes[2]["mode"], "convex");
        assert_eq!(
            meshes[2]["hulls"][0]["vertices"][3],
            serde_json::json!([0.0, 0.0, 1.0])
        );
        assert_eq!(meshes[3]["mode"], "none");
    }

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
