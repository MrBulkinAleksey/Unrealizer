//! Convert assets between engines/formats.
//!
//! v1: thin dispatcher that validates inputs, calls into the library per target,
//! and writes a conversion report. Real target-package writers are added per
//! engine under `unrealizer_core::convert::<target>`.

use std::path::Path;

use anyhow::{bail, Context};
use std::io::Write;

use unrealizer_core::{convert_material, convert_texture, ConvertedPackage, Provenance};

#[derive(serde::Serialize)]
struct ConvertOutput {
    source: String,
    target: String,
    asset: Option<String>,
    status: String,
    output: Option<String>,
    report: Option<String>,
    warnings: Vec<String>,
    errors: Vec<String>,
    /// Provenance extracted from the source package, if the converter was able
    /// to resolve a concrete asset and target writer for it.
    provenance: Option<unrealizer_core::convert::provenance::Provenance>,
}

#[derive(serde::Serialize)]
struct ConversionReport {
    source: String,
    target: String,
    asset: Option<String>,
    decisions: Vec<String>,
    preserved: Vec<String>,
    dropped: Vec<String>,
    defaulted: Vec<String>,
    needs_editor_steps: Vec<String>,
}

fn supported_targets() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "gltf",
            "one-folder glTF character (UE2 closure: mesh, skeleton, anims, slot textures)",
        ),
        ("fbx", "FBX 7.4 (mesh interchange)"),
        ("png", "PNG texture export"),
        ("ue45", "UE4/UE5-style package (first modern hub writer)"),
        (
            "ut2004",
            "UT2004 static mesh sources (ASE + TGA + #exec script) for `ucc make`; -o is the UT2004 folder",
        ),
    ]
}

fn supported_target_names() -> Vec<String> {
    supported_targets()
        .iter()
        .map(|(t, _)| t.to_string())
        .collect()
}

fn describe_target(target: &str) -> Result<&str, String> {
    supported_targets()
        .iter()
        .find_map(|(t, d)| if *t == target { Some(d) } else { None })
        .copied()
        .ok_or_else(|| {
            let names = supported_target_names().join(", ");
            format!("unknown target `{target}`; supported: {names}")
        })
}

#[allow(clippy::too_many_arguments)]
pub fn run(
    source: &Path,
    asset: Option<&str>,
    target: &str,
    _output: &Path,
    report_path: Option<&Path>,
    skins: &[std::path::PathBuf],
    search: &[std::path::PathBuf],
    anims: &[std::path::PathBuf],
    json: bool,
) -> anyhow::Result<()> {
    let target_desc = describe_target(target).map_err(|e| anyhow::anyhow!("{e}"))?;

    if target == "gltf" {
        let warn_ignored_anims = || {
            if !anims.is_empty() {
                eprintln!(
                    "warning: --anim is only supported when converting UE4/UE5 skeletal meshes to glTF"
                );
            }
        };
        let umap = source
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("umap"));
        if umap {
            warn_ignored_anims();
            return super::ue45::convert_map(source, _output);
        }
        if super::ue45::using_game() {
            let loaded = super::ue45::load(source)?;
            let is_world = loaded.path.to_ascii_lowercase().ends_with(".umap")
                || loaded.package.exports.iter().any(|e| {
                    matches!(
                        unrealizer_core::assets::common::export_class_name(&loaded.package, e)
                            .as_str(),
                        "World" | "Level"
                    )
                });
            if is_world && asset.is_none() {
                warn_ignored_anims();
                return super::ue45::convert_map(source, _output);
            }
            return super::ue45::export_textured_gltf(source, asset, anims, _output, json);
        }
        if source
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("uasset"))
        {
            return super::ue45::export_textured_gltf(source, asset, anims, _output, json);
        }
        warn_ignored_anims();
        if unrealizer_core::games::catalog::sniff_file(source).ok()
            == Some(unrealizer_core::games::catalog::FileKind::Golem)
        {
            return run_gltf_golem(source, asset, _output, report_path, skins, search, json);
        }
        if asset.is_none() && super::convert_map::is_map(source)? {
            return super::convert_map::run(source, _output, report_path, search, json);
        }
        let found;
        let skins = if skins.is_empty() {
            found = auto_skins(source);
            for s in &found {
                eprintln!(
                    "using skins from {} (pass --skins to choose others)",
                    s.display()
                );
            }
            &found[..]
        } else {
            skins
        };
        return run_gltf_closure(source, asset, _output, report_path, skins, search, json);
    }
    if target == "ut2004" {
        if !anims.is_empty() {
            eprintln!("warning: --anim is ignored for --to ut2004");
        }
        return run_ut2004_static_mesh(source, asset, _output, json);
    }
    if !anims.is_empty() {
        eprintln!("warning: --anim is ignored for --to {target}");
    }

    let warnings: Vec<String> = Vec::new();
    let errors: Vec<String> = Vec::new();

    // v1 dispatcher is intentionally small: route by target string and asset
    // type as far as we have real writers, and fail clearly when a path is not
    // yet implemented. This is the surface both the GUI and AI agents call.
    let (status, output_path, mut report_msgs, pkg): (
        &str,
        Option<&Path>,
        Vec<String>,
        Option<ConvertedPackage>,
    ) = match target {
        "fbx" => {
            bail!("fbx conversion is exposed via `export-mesh` for standalone meshes; use `unrealizer export-mesh --help`")
        }
        "png" => {
            bail!("png texture export is exposed via `export-texture`; use `unrealizer export-texture --help`")
        }
        "ue45" => {
            // First modern-hub writer: load the package and route the first
            // texture (or the named asset) through the library. It writes
            // textures only so far, so anything else fails with a pointer to
            // the target that does handle it.
            let mut warnings: Vec<String> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            let mut resolved: Option<ConvertedPackage> = None;

            // Open the package with its raw bytes, because the
            // texture/material readers need the byte stream.
            let (pkg, raw) = super::open_package(source)?;

            let routed = asset.map(str::to_string).or_else(|| {
                pkg.exports.iter().find_map(|e| {
                    pkg.texture_by_name(&e.object_name, &raw)
                        .ok()
                        .map(|_| e.object_name.clone())
                })
            });
            if let Some(name) = routed.as_deref() {
                // Attach provenance from the parsed source package before we hand
                // the IR asset off to the target writer, so the output surface
                // (JSON / report) can describe where the converted asset came from
                // in the same shape `browse`/`info` already expose.
                let provenance = Provenance::from_package(source.display().to_string(), &pkg, name);

                if let Ok(texture) = pkg.texture_by_name(name, &raw) {
                    match convert_texture(source, &texture, target) {
                        Ok(mut cp) => {
                            cp = cp.with_provenance(provenance);
                            resolved = Some(cp);
                        }
                        Err(_) => {
                            errors.push(format!("texture conversion path failed for `{name}`"))
                        }
                    }
                } else if let Ok(_material) = pkg.material_by_name(name, &raw) {
                    // material_by_name is not implemented in this commit, so this
                    // branch is currently unreachable; once material readers exist,
                    // route here.
                    match convert_material(source, &_material, target) {
                        Ok(mut cp) => {
                            cp = cp.with_provenance(provenance);
                            resolved = Some(cp);
                        }
                        Err(_) => errors
                            .push("material conversion path failed for the first export".into()),
                    }
                } else {
                    warnings.push(format!(
                        "export `{name}` is not a texture or material we can write yet"
                    ));
                }
            } else {
                warnings.push("package has no exports we can route yet".into());
            }

            let Some(converted) = resolved else {
                if let Some(e) = errors.first() {
                    bail!("{e}");
                }
                let file = source
                    .file_name()
                    .unwrap_or(source.as_os_str())
                    .to_string_lossy();
                let holds = unrealizer_core::diagnose::PackageContents::of(&pkg).describe();
                let why = match asset {
                    Some(name) => format!("`{name}` in {file} is not a texture"),
                    None => format!("{file} has no texture to write (it holds {holds})"),
                };
                bail!(
                    "--to ue45 writes textures only so far, and {why}.\n  What to do: \
                     For a character, mesh or map use `--to gltf` and import the result \
                     into Unreal Engine."
                );
            };
            ("ok", Some(_output), warnings, Some(converted))
        }
        other => bail!(
            "unsupported target `{other}`; run `unrealizer convert --help` for supported targets"
        ),
    };

    if let Some(ref p) = pkg {
        for w in p.warnings.clone() {
            report_msgs.push(w);
        }
        for e in p.errors.clone() {
            report_msgs.push(e);
        }
    }

    let output_str = output_path.map(|p: &Path| p.display().to_string());
    let report_str = report_path.map(|p| p.display().to_string());

    let mut report_obj = ConversionReport {
        source: source.display().to_string(),
        target: target.to_string(),
        asset: asset.map(String::from),
        decisions: Vec::new(),
        preserved: Vec::new(),
        dropped: Vec::new(),
        defaulted: Vec::new(),
        needs_editor_steps: vec![target_desc.to_string()],
    };

    let out_status = if let Some(ref p) = pkg {
        if !p.errors.is_empty() {
            "error"
        } else if !p.warnings.is_empty() {
            "partial"
        } else {
            "ok"
        }
    } else {
        status
    };
    let out_output = pkg.as_ref().and_then(|p| {
        if p.body_bytes.is_empty() {
            None
        } else {
            Some(output_str.clone().unwrap_or_else(|| "<no path>".into()))
        }
    });
    let out_report = report_str.clone();
    let out_warnings: Vec<String> = if let Some(ref p) = pkg {
        p.warnings.clone()
    } else {
        warnings.clone()
    };
    let out_errors: Vec<String> = if let Some(ref p) = pkg {
        p.errors.clone()
    } else {
        errors.clone()
    };

    if json {
        let out = ConvertOutput {
            source: source.display().to_string(),
            target: target.to_string(),
            asset: asset.map(String::from),
            status: out_status.to_string(),
            output: out_output,
            report: out_report,
            warnings: out_warnings,
            errors: out_errors,
            provenance: pkg.as_ref().and_then(|p| p.provenance.clone()),
        };
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        printer(
            source,
            target,
            asset,
            out_status,
            &out_output,
            &out_report,
            &out_warnings,
            &out_errors,
            &report_obj,
        );
    }

    if let Some(ref p) = pkg {
        if !p.errors.is_empty() {
            anyhow::bail!("conversion had errors");
        }
        if let Some(out_path) = output_path {
            let written = p.write_to(out_path)?;
            report_obj
                .needs_editor_steps
                .push(format!("written: {}", written.display()));
        }
    }

    if let Some(report_path) = report_path {
        serde_json::to_writer_pretty(
            std::fs::File::create(report_path)
                .with_context(|| format!("failed to create report {}", report_path.display()))?,
            &report_obj,
        )?;
    }

    Ok(())
}

/// `--to gltf`: write one folder (`<asset>.gltf`, `<asset>.bin`,
/// `textures/<TexName>.png`, `closure.json`) from a UE2 skeletal character
/// or a UE1 vertex-animated mesh (`LodMesh` / `Mesh`).
/// Skin packages a UE2 game keeps next to a mesh package: for
/// `<install>/Animations/X.ukx`, `<install>/Textures/PlayerSkins.utx`
/// (characters) or `WeaponSkins.utx` (Weapons.ukx), or UC2's `T_CharacterSkins.utx`. Empty when not found.
fn auto_skins(source: &Path) -> Vec<std::path::PathBuf> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "ukx" {
        return Vec::new();
    }
    let Some(root) = source.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let wanted = if stem.contains("weapon") {
        "WeaponSkins.utx"
    } else {
        "PlayerSkins.utx"
    };
    // UC2 keeps every character skin in T_CharacterSkins.utx.
    ["Textures", "textures"]
        .iter()
        .flat_map(|d| {
            [
                root.join(d).join(wanted),
                root.join(d).join("T_CharacterSkins.utx"),
            ]
        })
        .filter(|p| p.is_file())
        .take(1)
        .collect()
}

fn run_gltf_closure(
    source: &Path,
    asset: Option<&str>,
    output_dir: &Path,
    report_path: Option<&Path>,
    skins: &[std::path::PathBuf],
    search: &[std::path::PathBuf],
    json: bool,
) -> anyhow::Result<()> {
    use unrealizer_core::convert::character::{
        load_ue1_skeletal_closure, load_ue1_vertex_closure, load_ue2_closure, load_ue3_closure,
        resolve_ue2_slots_from_search,
    };
    use unrealizer_core::ir::closure::CharacterSource;
    use unrealizer_core::package::{EngineGeneration, Package};

    let (pkg, data) =
        Package::open(source).with_context(|| format!("failed to parse {}", source.display()))?;
    let generation = pkg.header.generation;
    if matches!(generation, EngineGeneration::Ue4 | EngineGeneration::Ue5) {
        return super::ue45::export_textured_gltf(source, asset, &[], output_dir, json);
    }
    if !matches!(
        generation,
        EngineGeneration::Ue1 | EngineGeneration::Ue2 | EngineGeneration::Ue3
    ) {
        bail!(
            "gltf conversion is implemented for UE1-UE5 meshes; {} is {}",
            source.display(),
            generation
        );
    }

    // UE2/UE3 StaticMeshes convert directly to a textured mesh plus collision:
    // either when named explicitly with `--asset`, or when the package has no
    // SkeletalMesh exports (e.g., `.usx` files without `--asset`).
    if let Some((name, extra_count)) = pick_gltf_static_mesh(&pkg, asset) {
        if !skins.is_empty() && !json {
            eprintln!("  note: --skin is ignored when exporting a StaticMesh");
        }
        if asset.is_none() && extra_count > 0 && !json {
            eprintln!(
                "  note: picked {name} ({extra_count} other StaticMesh export(s) in this package; use --asset <name> to choose)"
            );
        }
        return run_gltf_static_mesh(source, &pkg, &data, name, output_dir, search, json);
    }

    let skin_data: Vec<Vec<u8>> = skins
        .iter()
        .map(|p| Package::read_bytes(p).with_context(|| format!("failed to read {}", p.display())))
        .collect::<anyhow::Result<_>>()?;
    let skin_packages: Vec<Package> = skins
        .iter()
        .zip(&skin_data)
        .map(|(p, bytes)| {
            Package::parse(bytes).with_context(|| format!("failed to parse {}", p.display()))
        })
        .collect::<anyhow::Result<_>>()?;
    let skin_refs: Vec<(&Package, &[u8])> = skin_packages
        .iter()
        .zip(&skin_data)
        .map(|(p, bytes)| (p, bytes.as_slice()))
        .collect();

    let package_name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Package")
        .to_string();
    let closure = if generation == EngineGeneration::Ue1 {
        let src = CharacterSource::Ue1Package {
            path: source.display().to_string(),
            package_name,
            object_name: asset.map(String::from),
        };
        let dirs = unrealizer_core::convert::map::default_search_dirs(source, &[]);
        if unrealizer_core::assets::ue1::has_skeletal_mesh(&pkg, asset) {
            load_ue1_skeletal_closure(src, &pkg, &data, asset, &skin_refs, &dirs)
        } else {
            load_ue1_vertex_closure(src, &pkg, &data, asset, &skin_refs, &dirs)
        }
    } else if generation == EngineGeneration::Ue3 {
        load_ue3_closure(
            CharacterSource::Ue3Package {
                path: source.display().to_string(),
                package_name,
                object_name: asset.map(String::from),
            },
            &pkg,
            &data,
            asset,
        )
        .map(|mut closure| {
            let dirs = unrealizer_core::convert::map::default_search_dirs(source, &[]);
            unrealizer_core::convert::character::resolve_ue3_slots_from_search(
                &mut closure,
                &pkg,
                &data,
                &dirs,
            );
            closure
        })
    } else {
        load_ue2_closure(
            CharacterSource::Ue2Package {
                path: source.display().to_string(),
                package_name,
                object_name: asset.map(String::from),
            },
            &pkg,
            &data,
            asset,
            &skin_refs,
        )
        .map(|mut closure| {
            let dirs = unrealizer_core::convert::map::default_search_dirs(source, &[]);
            resolve_ue2_slots_from_search(&mut closure, &pkg, &data, &dirs);
            closure
        })
    }
    .context("failed to load mesh closure")
    .map_err(|e| super::explain_missing_asset(e, source))?;

    write_gltf_closure_dir(source, asset, &closure, output_dir, report_path, json)
}

fn run_gltf_golem(
    source: &Path,
    asset: Option<&str>,
    output_dir: &Path,
    report_path: Option<&Path>,
    skins: &[std::path::PathBuf],
    search: &[std::path::PathBuf],
    json: bool,
) -> anyhow::Result<()> {
    use unrealizer_core::convert::character::load_golem_closure;
    use unrealizer_core::package::Package;

    let raw =
        std::fs::read(source).with_context(|| format!("failed to read {}", source.display()))?;
    let abs_source = std::fs::canonicalize(source).unwrap_or_else(|_| {
        if source.is_relative() {
            std::env::current_dir()
                .map(|cwd| cwd.join(source))
                .unwrap_or_else(|_| source.to_path_buf())
        } else {
            source.to_path_buf()
        }
    });

    let mut gem_paths = Vec::new();
    let mut pkg_paths = Vec::new();
    for p in skins {
        if unrealizer_core::games::catalog::sniff_file(p).ok()
            == Some(unrealizer_core::games::catalog::FileKind::Golem)
        {
            gem_paths.push(p.clone());
        } else {
            pkg_paths.push(p.clone());
        }
    }

    let gem_bytes: Vec<(std::path::PathBuf, Vec<u8>)> = gem_paths
        .iter()
        .map(|p| {
            std::fs::read(p)
                .with_context(|| format!("failed to read {}", p.display()))
                .map(|b| (p.clone(), b))
        })
        .collect::<anyhow::Result<_>>()?;
    let gem_refs: Vec<(&Path, &[u8])> = gem_bytes
        .iter()
        .map(|(p, b)| (p.as_path(), b.as_slice()))
        .collect();

    let skin_data: Vec<Vec<u8>> = pkg_paths
        .iter()
        .map(|p| Package::read_bytes(p).with_context(|| format!("failed to read {}", p.display())))
        .collect::<anyhow::Result<_>>()?;
    let skin_packages: Vec<Package> = pkg_paths
        .iter()
        .zip(&skin_data)
        .map(|(p, bytes)| {
            Package::parse(bytes).with_context(|| format!("failed to parse {}", p.display()))
        })
        .collect::<anyhow::Result<_>>()?;
    let skin_refs: Vec<(&Package, &[u8])> = skin_packages
        .iter()
        .zip(&skin_data)
        .map(|(p, bytes)| (p, bytes.as_slice()))
        .collect();

    let mut extra_search = search.to_vec();
    for p in &pkg_paths {
        if let Some(dir) = p.parent() {
            let dir_buf = if dir.as_os_str().is_empty() {
                std::path::PathBuf::from(".")
            } else {
                dir.to_path_buf()
            };
            if !extra_search.contains(&dir_buf) {
                extra_search.push(dir_buf);
            }
        }
    }
    let search_dirs =
        unrealizer_core::convert::map::default_search_dirs(&abs_source, &extra_search);

    let closure = load_golem_closure(
        &abs_source,
        &raw,
        asset,
        &gem_refs,
        &skin_refs,
        &search_dirs,
    )
    .context("failed to load Golem .gem closure")?;

    write_gltf_closure_dir(&abs_source, asset, &closure, output_dir, report_path, json)
}

pub(crate) fn sanitize_output_stem(name: &str) -> String {
    unrealizer_core::export::gltf::sanitize_file_stem(name, "asset")
}

fn write_gltf_closure_dir(
    source: &Path,
    asset: Option<&str>,
    closure: &unrealizer_core::ir::CharacterClosure,
    output_dir: &Path,
    report_path: Option<&Path>,
    json: bool,
) -> anyhow::Result<()> {
    use unrealizer_core::export::encode_texture_png;
    use unrealizer_core::export::gltf::{closure_texture_files, export_closure};

    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;
    let textures_dir = output_dir.join("textures");
    std::fs::create_dir_all(&textures_dir)
        .with_context(|| format!("failed to create {}", textures_dir.display()))?;

    let raw_name = asset
        .map(str::to_string)
        .unwrap_or_else(|| closure.character.name.clone());
    let asset_name = sanitize_output_stem(&raw_name);
    let gltf_path = output_dir.join(format!("{asset_name}.gltf"));
    let bin_name = format!("{asset_name}.bin");
    let bin_path = output_dir.join(&bin_name);

    let doc =
        export_closure(closure, &bin_name, "textures").context("failed to build glTF document")?;
    std::fs::write(&gltf_path, &doc.json)
        .with_context(|| format!("failed to write {}", gltf_path.display()))?;
    std::fs::write(&bin_path, &doc.bin)
        .with_context(|| format!("failed to write {}", bin_path.display()))?;

    for (file_name, texture) in closure_texture_files(closure) {
        let png = encode_texture_png(texture).context("failed to encode texture PNG")?;
        let png_path = textures_dir.join(&file_name);
        std::fs::write(&png_path, &png)
            .with_context(|| format!("failed to write {}", png_path.display()))?;
    }

    let resolved = closure.textures.iter().filter(|t| t.is_some()).count();
    let unresolved = closure.textures.len() - resolved;

    let closure_json_path = output_dir.join("closure.json");
    serde_json::to_writer_pretty(
        std::fs::File::create(&closure_json_path)
            .with_context(|| format!("failed to create {}", closure_json_path.display()))?,
        &serde_json::json!({ "manifest": closure.manifest, "report": closure.report }),
    )?;

    if json {
        let out = serde_json::json!({
            "source": source.display().to_string(),
            "target": "gltf",
            "asset": asset,
            "status": "ok",
            "output": gltf_path.display().to_string(),
            "vertices": doc.stats.vertex_count,
            "bones": doc.stats.bone_count,
            "animations": doc.stats.animation_count,
            "materials": closure.materials.len(),
            "images_resolved": resolved,
            "images_unresolved": unresolved,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("\nunrealizer convert --to gltf");
        println!("  output: {}", gltf_path.display());
        println!(
            "  {} vertices, {} bones, {} animation(s), {} material(s), {} image(s) resolved, {} unresolved",
            doc.stats.vertex_count,
            doc.stats.bone_count,
            doc.stats.animation_count,
            closure.materials.len(),
            resolved,
            unresolved,
        );
    }

    if let Some(report_path) = report_path {
        let report = serde_json::json!({
            "source": source.display().to_string(),
            "target": "gltf",
            "asset": asset,
            "manifest": closure.manifest,
            "report": closure.report,
        });
        serde_json::to_writer_pretty(
            std::fs::File::create(report_path)
                .with_context(|| format!("failed to create report {}", report_path.display()))?,
            &report,
        )?;
    }

    Ok(())
}

/// Pure selection helper so StaticMesh choice can be unit-tested without fixtures.
/// Returns `(selected_export_name, other_static_mesh_count)`.
fn choose_static_mesh<'a>(
    generation: unrealizer_core::package::EngineGeneration,
    exports: &[(&'a str, String)],
    asset: Option<&str>,
) -> Option<(&'a str, usize)> {
    use unrealizer_core::package::EngineGeneration;

    if generation == EngineGeneration::Ue1 {
        return None;
    }
    if let Some(name) = asset {
        return exports
            .iter()
            .find(|(obj, cls)| obj.eq_ignore_ascii_case(name) && cls == "StaticMesh")
            .map(|(obj, _)| (*obj, 0));
    }
    if exports.iter().any(|(_, cls)| cls == "SkeletalMesh") {
        return None;
    }
    let mut static_meshes = exports
        .iter()
        .filter(|(_, cls)| cls == "StaticMesh")
        .map(|(obj, _)| *obj);
    let first = static_meshes.next()?;
    Some((first, static_meshes.count()))
}

/// Choose which UE2/UE3 `StaticMesh` export to convert to glTF: the explicitly
/// requested `--asset`, or the first `StaticMesh` when no `SkeletalMesh` exists.
fn pick_gltf_static_mesh<'a>(
    pkg: &'a unrealizer_core::package::Package,
    asset: Option<&str>,
) -> Option<(&'a str, usize)> {
    use unrealizer_core::assets::common::export_class_name;

    let exports: Vec<(&'a str, String)> = pkg
        .exports
        .iter()
        .map(|e| (e.object_name.as_str(), export_class_name(pkg, e)))
        .collect();
    choose_static_mesh(pkg.header.generation, &exports, asset)
}

/// Write a UE2/UE3 `StaticMesh` as `<asset>.gltf` + `.bin` with its slot
/// textures in `output_dir/textures/`, resolving companion packages through
/// `search` (shared, so `batch` loads each texture package once).
pub(crate) fn write_gltf_static_mesh(
    source: &Path,
    pkg: &unrealizer_core::package::Package,
    data: &[u8],
    name: &str,
    output_dir: &Path,
    search: &mut unrealizer_core::convert::map::PackageSearch,
) -> anyhow::Result<(
    std::path::PathBuf,
    unrealizer_core::convert::map::StaticMeshClosure,
)> {
    use unrealizer_core::convert::map::{collision_meshes, load_static_mesh, load_ue3_static_mesh};
    use unrealizer_core::export::encode_texture_png;
    use unrealizer_core::export::gltf::export_level;
    use unrealizer_core::package::EngineGeneration;

    let closure = if pkg.header.generation == EngineGeneration::Ue3 {
        load_ue3_static_mesh(pkg, data, name, search)
    } else {
        load_static_mesh(pkg, data, name, search)
    }
    .with_context(|| format!("failed to load StaticMesh {name}"))
    .map_err(|e| super::explain_missing_asset(e, source))?;
    let safe_mesh = sanitize_output_stem(name);
    let mut meshes = vec![closure.mesh.clone()];
    meshes.extend(collision_meshes(&closure, &format!("UCX_{name}")));
    std::fs::create_dir_all(output_dir.join("textures"))
        .with_context(|| format!("failed to create {}", output_dir.display()))?;
    let gltf_path = output_dir.join(format!("{safe_mesh}.gltf"));
    let bin_name = format!("{safe_mesh}.bin");
    // Keep the render node name unique so Interchange can match its UCX hull.
    let doc = export_level(
        &format!("{name}_Scene"),
        &meshes,
        &[],
        &[],
        &closure.materials,
        &closure.textures,
        &closure.normal_textures,
        &bin_name,
        "textures",
    )
    .context("failed to build glTF document")?;
    std::fs::write(&gltf_path, &doc.json)
        .with_context(|| format!("failed to write {}", gltf_path.display()))?;
    std::fs::write(output_dir.join(&bin_name), &doc.bin)?;
    for (file_name, texture) in unrealizer_core::export::gltf::slot_texture_files(
        closure.materials.len(),
        &closure.textures,
        &closure.normal_textures,
    ) {
        let png = encode_texture_png(texture).context("failed to encode texture PNG")?;
        std::fs::write(output_dir.join("textures").join(&file_name), png)?;
    }
    Ok((gltf_path, closure))
}

/// `--to gltf` for a UE2/UE3 `StaticMesh`: `<asset>.gltf`, `<asset>.bin`,
/// `textures/*.png` and `closure.json` (texture manifest). Simple collision
/// shapes (UE3 `RB_BodySetup` hulls), when the source has them, are
/// `UCX_<asset>_NN` nodes.
fn run_gltf_static_mesh(
    source: &Path,
    pkg: &unrealizer_core::package::Package,
    data: &[u8],
    name: &str,
    output_dir: &Path,
    search: &[std::path::PathBuf],
    json: bool,
) -> anyhow::Result<()> {
    use unrealizer_core::convert::map::{default_search_dirs, PackageSearch};

    let mut search = PackageSearch::new(default_search_dirs(source, search));
    let (gltf_path, closure) =
        write_gltf_static_mesh(source, pkg, data, name, output_dir, &mut search)?;
    let resolved = closure.texture_status.iter().filter(|(_, ok)| *ok).count();
    let unresolved = closure.texture_status.len() - resolved;
    let textures: Vec<serde_json::Value> = closure
        .texture_status
        .iter()
        .map(|(n, ok)| serde_json::json!({ "texture": n, "resolved": ok }))
        .collect();
    serde_json::to_writer_pretty(
        std::fs::File::create(output_dir.join("closure.json"))?,
        &serde_json::json!({
            "static_mesh": name,
            "textures": textures,
            "collision_triangles": closure.collision.len(),
            "collision_hulls": closure.hulls.len(),
        }),
    )?;
    if json {
        let out = serde_json::json!({
            "source": source.display().to_string(),
            "target": "gltf",
            "asset": name,
            "status": "ok",
            "output": gltf_path.display().to_string(),
            "vertices": closure.mesh.vertices.len(),
            "collision_triangles": closure.collision.len(),
            "collision_hulls": closure.hulls.len(),
            "images_resolved": resolved,
            "images_unresolved": unresolved,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("\nunrealizer convert --to gltf");
        println!("  output: {}", gltf_path.display());
        println!(
            "  {} vertices, {} triangles, {} collision triangles, {} collision hull(s), static mesh, {} image(s) resolved, {} unresolved",
            closure.mesh.vertices.len(),
            closure.mesh.indices.len() / 3,
            closure.collision.len(),
            closure.hulls.len(),
            resolved,
            unresolved,
        );
    }
    Ok(())
}

/// `--to ut2004` for a UE2/UE3 `StaticMesh`: write the sources `ucc make`
/// imports into `output` (the UT2004 folder): `<Pkg>/Models/<Mesh>.ase`,
/// `<Pkg>/Textures/*.tga`, `<Pkg>/Classes/<Pkg>.uc`. The package is
/// `<Mesh>Pkg`, so its class does not share the mesh's name. Existing files
/// are left alone.
fn run_ut2004_static_mesh(
    source: &Path,
    asset: Option<&str>,
    output: &Path,
    json: bool,
) -> anyhow::Result<()> {
    use unrealizer_core::convert::map::{
        default_search_dirs, load_static_mesh, load_ue3_static_mesh, PackageSearch,
    };
    use unrealizer_core::games::{sanitize_name, ut2004};
    use unrealizer_core::package::{EngineGeneration, Package};

    let Some(name) = asset else {
        bail!("--to ut2004 needs --asset <StaticMesh name>");
    };
    let (pkg, data) =
        Package::open(source).with_context(|| format!("failed to parse {}", source.display()))?;
    let mut search = PackageSearch::new(default_search_dirs(source, &[]));
    let closure = match pkg.header.generation {
        EngineGeneration::Ue3 => load_ue3_static_mesh(&pkg, &data, name, &mut search),
        EngineGeneration::Ue2 => load_static_mesh(&pkg, &data, name, &mut search),
        other => bail!(
            "--to ut2004 reads UE2/UE3 StaticMesh exports; {} is {other}",
            source.display()
        ),
    }
    .with_context(|| format!("failed to load StaticMesh {name}"))
    .map_err(|e| super::explain_missing_asset(e, source))?;
    let package = format!("{}Pkg", sanitize_name(name));
    let files = ut2004::static_mesh_files(&closure, &package);
    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut paths: Vec<_> = files.keys().collect();
    paths.sort();
    for rel in paths {
        let dest = output.join(rel);
        if dest.exists() {
            skipped.push(dest.display().to_string());
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, &files[rel])
            .with_context(|| format!("failed to write {}", dest.display()))?;
        written.push(dest.display().to_string());
    }
    let steps = ut2004::static_mesh_build_steps(&package, &sanitize_name(&closure.mesh.name));
    if json {
        let out = serde_json::json!({
            "source": source.display().to_string(),
            "target": "ut2004",
            "asset": name,
            "package": package,
            "written": written,
            "skipped_existing": skipped,
            "build_steps": steps,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("\nunrealizer convert --to ut2004");
        for w in &written {
            println!("  wrote {w}");
        }
        for s in &skipped {
            println!("  kept existing {s}");
        }
        println!("\nnext steps:");
        for (i, s) in steps.iter().enumerate() {
            println!("  {}. {s}", i + 1);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn printer(
    source: &Path,
    target: &str,
    asset: Option<&str>,
    status: &str,
    output: &Option<String>,
    report: &Option<String>,
    warnings: &[String],
    errors: &[String],
    report_obj: &ConversionReport,
) {
    println!("\nunrealizer convert");
    println!("  source: {}", source.display());
    println!("  target: {target}");
    if let Some(a) = asset {
        println!("  asset: {a}");
    }
    println!("  status: {status}");
    if let Some(o) = output {
        println!("  output: {o}");
    }
    if let Some(r) = report {
        println!("  report: {r}");
    }
    if !warnings.is_empty() {
        println!("\nwarnings:");
        for w in warnings {
            println!("  - {w}");
        }
    }
    if !errors.is_empty() {
        println!("\nerrors:");
        for e in errors {
            println!("  - {e}");
        }
    }
    if !report_obj.needs_editor_steps.is_empty() {
        println!("\nneeds editor steps:");
        for s in &report_obj.needs_editor_steps {
            println!("  - {s}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_targets_lists_the_v1_targets() {
        let names: Vec<_> = supported_targets().iter().map(|(t, _)| *t).collect();
        assert!(names.contains(&"gltf"));
        assert!(names.contains(&"fbx"));
        assert!(names.contains(&"ue45"));
        assert!(names.contains(&"png"));
    }

    #[test]
    fn auto_skins_finds_the_install_skin_package() {
        let root = std::env::temp_dir().join(format!("autoskins-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Animations")).unwrap();
        std::fs::create_dir_all(root.join("Textures")).unwrap();
        std::fs::write(root.join("Textures/PlayerSkins.utx"), b"").unwrap();
        let found = auto_skins(&root.join("Animations/HumanMaleA.ukx"));
        assert_eq!(found, vec![root.join("Textures/PlayerSkins.utx")]);
        assert!(auto_skins(&root.join("Animations/Weapons.ukx")).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn describe_target_rejects_unknown() {
        let err = describe_target("ue5").unwrap_err();
        assert!(err.contains("unknown target `ue5`"));
        assert!(err.contains("png"));
    }

    #[test]
    fn pick_static_mesh_defaults_when_package_has_no_skeletal_mesh() {
        use unrealizer_core::package::EngineGeneration;

        let usx_like = vec![
            ("CancerTrims", "StaticMesh".to_string()),
            ("OtherProp", "StaticMesh".to_string()),
        ];
        assert_eq!(
            choose_static_mesh(EngineGeneration::Ue2, &usx_like, None),
            Some(("CancerTrims", 1))
        );
        // Case-insensitive `--asset` returns the export's canonical casing.
        assert_eq!(
            choose_static_mesh(EngineGeneration::Ue2, &usx_like, Some("cancertrims")),
            Some(("CancerTrims", 0))
        );
        // Packages holding SkeletalMesh keep character/weapon routing unless `--asset` names a StaticMesh.
        let ukx_like = vec![
            ("MercFemaleA", "SkeletalMesh".to_string()),
            ("PropA", "StaticMesh".to_string()),
        ];
        assert_eq!(
            choose_static_mesh(EngineGeneration::Ue2, &ukx_like, None),
            None
        );
        assert_eq!(
            choose_static_mesh(EngineGeneration::Ue2, &ukx_like, Some("propa")),
            Some(("PropA", 0))
        );
        // UE1 never routes through UE2/UE3 StaticMesh.
        assert_eq!(
            choose_static_mesh(EngineGeneration::Ue1, &usx_like, None),
            None
        );
    }
}
