//! Turn any supported input into a glTF the poser can read: converted glTF
//! is used as is; game packages, UE1 `.3d` meshes and mixer recipes are
//! converted with the same core readers the `convert` and `mix` commands use.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use unrealizer_core::assets::{ue1, ue2, ue45};
use unrealizer_core::convert::character::{
    load_ue1_vertex_closure, load_ue2_closure, load_ue3_closure, load_ue45_closure,
};
use unrealizer_core::export::encode_texture_png;
use unrealizer_core::export::gltf::{closure_texture_files, export_closure, export_mesh};
use unrealizer_core::ir::closure::{CharacterClosure, CharacterSource};
use unrealizer_core::ir::IrCharacter;
use unrealizer_core::package::{EngineGeneration, Package};

/// Where an input comes from.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub path: PathBuf,
    /// Object inside a package (mesh name); first readable one when `None`.
    pub asset: Option<String>,
    /// Extra texture packages for skins (found automatically when empty).
    pub skins: Vec<PathBuf>,
}

fn ext(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Return a glTF path for `source`, converting into `work_dir` if needed.
pub fn to_gltf(source: &Source, work_dir: &Path) -> anyhow::Result<PathBuf> {
    let path = &source.path;
    match ext(path).as_str() {
        "gltf" | "glb" => return Ok(path.clone()),
        "json" => return stage_recipe(path, work_dir),
        "3d" => return stage_vertex_mesh(path, work_dir),
        "gem" => return stage_golem(path, source.asset.as_deref(), &source.skins, work_dir),
        _ => {}
    }
    let (pkg, data) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let package_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Package")
        .to_string();
    let asset = source.asset.as_deref();

    let mut skin_paths = source.skins.clone();
    if skin_paths.is_empty() {
        skin_paths = imported_texture_packages(path, &pkg);
    }
    let skins: Vec<(Package, Vec<u8>)> = skin_paths
        .iter()
        .filter_map(|p| Package::open(p).ok())
        .collect();
    let mut skin_refs: Vec<(&Package, &[u8])> = vec![(&pkg, data.as_slice())];
    skin_refs.extend(skins.iter().map(|(p, d)| (p, d.as_slice())));

    let closure = match pkg.header.generation {
        EngineGeneration::Ue1 => load_ue1_vertex_closure(
            CharacterSource::Ue1Package {
                path: path.display().to_string(),
                package_name: package_name.clone(),
                object_name: asset.map(String::from),
            },
            &pkg,
            &data,
            asset,
            &skin_refs,
            &unrealizer_core::convert::map::default_search_dirs(path, &[]),
        ),
        EngineGeneration::Ue2 => load_ue2_closure(
            CharacterSource::Ue2Package {
                path: path.display().to_string(),
                package_name: package_name.clone(),
                object_name: asset.map(String::from),
            },
            &pkg,
            &data,
            asset,
            &skin_refs,
        ),
        EngineGeneration::Ue3 => load_ue3_closure(
            CharacterSource::Ue3Package {
                path: path.display().to_string(),
                package_name: package_name.clone(),
                object_name: asset.map(String::from),
            },
            &pkg,
            &data,
            asset,
        ),
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => load_ue45_closure(
            CharacterSource::Ue45Package {
                path: path.display().to_string(),
                package_name: package_name.clone(),
                object_name: asset.map(String::from),
            },
            path,
            asset,
        ),
    };
    match closure {
        Ok(c) => write_closure(&c, asset.unwrap_or(&c.character.name).to_string(), work_dir),
        Err(char_err) if pkg.header.generation == EngineGeneration::Ue2 => {
            // Static meshes (.usx) have no character closure.
            let sm_export = unrealizer_core::assets::common::find_static_mesh_export(&pkg, asset)
                .ok_or_else(|| {
                anyhow::anyhow!(
                    "no printable skeletal or static mesh in {}: {char_err}",
                    path.display()
                )
            })?;
            let mesh = ue2::read_static_mesh_export(&pkg, sm_export, &data).map_err(|e| {
                anyhow::anyhow!(
                    "no printable skeletal or static mesh in {}: {char_err}; {e}",
                    path.display()
                )
            })?;
            write_static_mesh(&mesh, asset, work_dir)
        }
        Err(char_err) if pkg.header.generation == EngineGeneration::Ue3 => {
            use unrealizer_core::assets::{common::find_static_mesh_export, ue3};

            let sm_export = find_static_mesh_export(&pkg, asset).ok_or_else(|| {
                anyhow::anyhow!(
                    "no printable skeletal or static mesh in {}: {char_err}",
                    path.display()
                )
            })?;
            let parsed =
                ue3::static_mesh::parse_static_mesh(&pkg, sm_export, &data).map_err(|e| {
                    anyhow::anyhow!(
                        "no printable skeletal or static mesh in {}: {char_err}; {e}",
                        path.display()
                    )
                })?;
            write_static_mesh(
                &parsed.mesh,
                asset.or(Some(&sm_export.object_name)),
                work_dir,
            )
        }
        Err(char_err)
            if matches!(
                pkg.header.generation,
                EngineGeneration::Ue4 | EngineGeneration::Ue5
            ) =>
        {
            let lp = unrealizer_core::archive::LoadedPackage::open(path).map_err(|_| {
                anyhow::anyhow!(
                    "no printable skeletal or static mesh in {}: {char_err}",
                    path.display()
                )
            })?;
            let export =
                unrealizer_core::assets::common::find_static_mesh_export(&lp.package, asset)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "no printable skeletal or static mesh in {}: {char_err}",
                            path.display()
                        )
                    })?;
            let mesh = ue45::static_mesh::read_static_mesh(
                &lp.package,
                export,
                &lp.data,
                lp.bulk.as_deref(),
            )
            .map_err(|e| {
                anyhow::anyhow!(
                    "no printable skeletal or static mesh in {}: {char_err}; {e}",
                    path.display()
                )
            })?;
            write_static_mesh(&mesh, asset, work_dir)
        }
        Err(e) => Err(e).with_context(|| format!("no printable mesh in {}", path.display())),
    }
}

fn write_static_mesh(
    mesh: &unrealizer_core::ir::IrSkeletalMesh,
    asset: Option<&str>,
    work_dir: &Path,
) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(work_dir)?;
    let name = safe_stem(asset.unwrap_or(&mesh.name));
    let bin = format!("{name}.bin");
    let doc = export_mesh(mesh, &bin).context("failed to build glTF")?;
    let gltf = work_dir.join(format!("{name}.gltf"));
    std::fs::write(&gltf, &doc.json)?;
    std::fs::write(work_dir.join(&bin), &doc.bin)?;
    Ok(gltf)
}

fn safe_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '_') {
        "asset".to_string()
    } else {
        cleaned
    }
}

fn write_closure(closure: &CharacterClosure, name: String, dir: &Path) -> anyhow::Result<PathBuf> {
    let name = safe_stem(&name);
    std::fs::create_dir_all(dir.join("textures"))?;
    let bin = format!("{name}.bin");
    let doc = export_closure(closure, &bin, "textures").context("failed to build glTF")?;
    let gltf = dir.join(format!("{name}.gltf"));
    std::fs::write(&gltf, &doc.json)?;
    std::fs::write(dir.join(&bin), &doc.bin)?;
    for (file, tex) in closure_texture_files(closure) {
        let png = encode_texture_png(tex).context("failed to encode texture PNG")?;
        std::fs::write(dir.join("textures").join(file), png)?;
    }
    Ok(gltf)
}

fn stage_golem(
    path: &Path,
    asset: Option<&str>,
    skins: &[PathBuf],
    dir: &Path,
) -> anyhow::Result<PathBuf> {
    use unrealizer_core::convert::character::load_golem_closure;
    use unrealizer_core::convert::map::default_search_dirs;

    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut search_dirs = default_search_dirs(path, &[]);
    if let Some(parent) = path.parent() {
        for anc in parent.ancestors().take(4) {
            for sub in ["textures", "Textures", "StaticMeshes", "staticmeshes"] {
                let cand = anc.join(sub);
                if cand.is_dir() && !search_dirs.contains(&cand) {
                    search_dirs.push(cand);
                }
            }
        }
    }
    let skins_loaded: Vec<(Package, Vec<u8>)> = skins
        .iter()
        .filter_map(|p| {
            let bytes = Package::read_bytes(p).ok()?;
            let pkg = Package::parse(&bytes).ok()?;
            Some((pkg, bytes))
        })
        .collect();
    let skin_refs: Vec<(&Package, &[u8])> = skins_loaded
        .iter()
        .map(|(p, d)| (p, d.as_slice()))
        .collect();
    let closure = load_golem_closure(path, &bytes, asset, &[], &skin_refs, &search_dirs)
        .with_context(|| format!("failed to load Golem model {}", path.display()))?;
    let name = asset.unwrap_or(&closure.character.name).to_string();
    write_closure(&closure, name, dir)
}

fn stage_vertex_mesh(path: &Path, dir: &Path) -> anyhow::Result<PathBuf> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base = stem
        .strip_suffix("_d")
        .or_else(|| stem.strip_suffix("_a"))
        .ok_or_else(|| anyhow::anyhow!("expected a *_d.3d or *_a.3d file"))?;
    let data = std::fs::read(path.with_file_name(format!("{base}_d.3d")))?;
    let anim = std::fs::read(path.with_file_name(format!("{base}_a.3d")))?;
    let mesh = ue1::read_vertex_mesh(&data, &anim)?;
    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();
    let bin = format!("{base}.bin");
    let doc = unrealizer_core::export::gltf::export_character(&character, &bin)?;
    std::fs::create_dir_all(dir)?;
    let gltf = dir.join(format!("{base}.gltf"));
    std::fs::write(&gltf, &doc.json)?;
    std::fs::write(dir.join(&bin), &doc.bin)?;
    Ok(gltf)
}

fn stage_recipe(path: &Path, dir: &Path) -> anyhow::Result<PathBuf> {
    use unrealizer_core::mixer::{load_source, mix, MixRecipe};
    let text = std::fs::read_to_string(path)?;
    let mut recipe: MixRecipe = serde_json::from_str(&text)
        .with_context(|| format!("invalid recipe {}", path.display()))?;
    let recipe_dir = path.parent().unwrap_or(Path::new("."));
    for src in recipe.sources.values_mut() {
        if src.package.is_relative() {
            src.package = recipe_dir.join(&src.package);
        }
        for skin in &mut src.skins {
            if skin.is_relative() {
                *skin = recipe_dir.join(&*skin);
            }
        }
    }
    let mut closures = HashMap::new();
    for (id, src) in &recipe.sources {
        closures.insert(id.clone(), load_source(id, src)?);
    }
    let mixed = mix(&recipe, &closures).context("mix failed")?;
    write_closure(&mixed, recipe.name.clone(), dir)
}

/// `.utx` packages the package imports, from its folder or the game's
/// sibling `Textures` folder (the viewer's lookup, shared here).
fn imported_texture_packages(path: &Path, pkg: &Package) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let wanted: Vec<String> = pkg
        .imports
        .iter()
        .filter(|i| i.class_name.eq_ignore_ascii_case("Package"))
        .map(|i| format!("{}.utx", i.object_name.to_ascii_lowercase()))
        .collect();
    let mut found: Vec<PathBuf> = Vec::new();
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
                    .any(|f| f.file_name() == Some(&entry.file_name()))
            {
                found.push(entry.path());
            }
        }
    }
    found.truncate(16);
    found
}
