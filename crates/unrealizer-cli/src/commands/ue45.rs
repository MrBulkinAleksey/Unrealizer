//! Cooked UE4/UE5 packages for the export commands: from disk, or from
//! inside a game's archives when `--game` is given.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use unrealizer_core::archive::{GameFiles, LoadedPackage};
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue45;
use unrealizer_core::ir::{IrSkeletalMesh, IrTexture};
use unrealizer_core::package::ExportEntry;

static SOURCE: OnceLock<(Option<PathBuf>, Option<String>)> = OnceLock::new();
static GAME: OnceLock<GameFiles> = OnceLock::new();

pub fn set_source(game: Option<PathBuf>, aes_key: Option<String>) {
    let _ = SOURCE.set((game, aes_key));
}

/// The `--game` archives, mounted on first use.
pub fn game() -> Result<Option<&'static GameFiles>> {
    let Some((Some(dir), _)) = SOURCE.get() else {
        return Ok(None);
    };
    if let Some(g) = GAME.get() {
        return Ok(Some(g));
    }
    let g = GameFiles::open(std::slice::from_ref(dir), self::key()?)
        .with_context(|| format!("failed to open the archives in {}", dir.display()))?;
    for (p, why) in &g.skipped {
        eprintln!("skipped {}: {why}", p.display());
    }
    Ok(Some(GAME.get_or_init(|| g)))
}

/// The AES key from `--aes-key` or UNREALIZER_AES_KEY.
pub fn key() -> Result<Option<unrealizer_core::archive::AesKey>> {
    super::unpack::aes_key(SOURCE.get().and_then(|(_, k)| k.as_deref()))
}

pub fn using_game() -> bool {
    matches!(SOURCE.get(), Some((Some(_), _)))
}

/// Loads `package`: a path inside `--game`, else a file on disk.
pub fn load(package: &Path) -> Result<LoadedPackage> {
    match game()? {
        Some(g) => g.load_package(&package.to_string_lossy()).with_context(|| {
            format!(
                "failed to load {} from the game archives",
                package.display()
            )
        }),
        None => LoadedPackage::open(package)
            .with_context(|| format!("failed to open {}", package.display())),
    }
}

fn find<'a>(p: &'a LoadedPackage, classes: &[&str]) -> Option<(&'a ExportEntry, String)> {
    p.package.exports.iter().find_map(|e| {
        let c = export_class_name(&p.package, e);
        classes.contains(&c.as_str()).then_some((e, c))
    })
}

/// The package's first StaticMesh or SkeletalMesh.
pub fn read_mesh(p: &LoadedPackage) -> Result<IrSkeletalMesh> {
    let (export, class) = find(p, &["StaticMesh", "SkeletalMesh"])
        .context("no StaticMesh or SkeletalMesh in this package")?;
    let bulk = p.bulk.as_deref();
    if class == "SkeletalMesh" {
        ue45::skeletal_mesh::read_skeletal_mesh(&p.package, export, &p.data, bulk)
    } else {
        ue45::static_mesh::read_static_mesh(&p.package, export, &p.data, bulk)
    }
    .with_context(|| {
        format!(
            "failed to read {class} {} from {}",
            export.object_name, p.path
        )
    })
}

/// The named texture export, or the package's first Texture2D.
pub fn read_texture(p: &LoadedPackage, name: Option<&str>) -> Result<IrTexture> {
    let export = match name {
        Some(n) => p
            .package
            .exports
            .iter()
            .enumerate()
            .find(|(i, e)| e.object_name.eq_ignore_ascii_case(n) || i.to_string() == n)
            .map(|(_, e)| e)
            .with_context(|| format!("no export {n:?} in {}", p.path))?,
        None => {
            find(p, &["Texture2D"])
                .context("no Texture2D in this package")?
                .0
        }
    };
    ue45::texture::read_texture(&p.package, export, &p.data, p.bulk.as_deref()).with_context(|| {
        format!(
            "failed to decode texture {} from {}",
            export.object_name, p.path
        )
    })
}

/// `convert <x.umap> --to gltf`: the level's placed static meshes as one
/// glTF scene, plus `map.json` listing every placement and what was missing.
/// Meshes are loaded from `--game`, or from the `Content` folder the map
/// sits in.
pub fn convert_map(source: &Path, output: &Path) -> Result<()> {
    use unrealizer_core::assets::ue45::level::read_level;
    let map = load(source)?;
    let level =
        read_level(&map.package, &map.data).context("failed to read the map's placements")?;
    let name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Map")
        .to_string();
    // Disk maps: /Game/X -> <...>/Content/X.uasset
    let content_root = (!using_game())
        .then(|| {
            source
                .ancestors()
                .find(|a| {
                    a.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("Content"))
                })
                .map(Path::to_path_buf)
        })
        .flatten();
    let mut meshes = Vec::new();
    let mut index: std::collections::HashMap<String, Option<usize>> = Default::default();
    let mut missing = Vec::new();
    let mut actors = Vec::new();
    for p in &level.placements {
        let slot = *index.entry(p.mesh_package.clone()).or_insert_with(|| {
            let loaded = if using_game() {
                load(Path::new(&p.mesh_package))
            } else {
                match (&content_root, p.mesh_package.strip_prefix("/Game/")) {
                    (Some(root), Some(rel)) => load(&root.join(format!("{rel}.uasset"))),
                    _ => Err(anyhow::anyhow!(
                        "no --game given and no Content folder above the map"
                    )),
                }
            };
            match loaded.and_then(|l| read_mesh(&l)) {
                Ok(m) => {
                    meshes.push(m);
                    Some(meshes.len() - 1)
                }
                Err(e) => {
                    missing.push(format!("{}: {e:#}", p.mesh_package));
                    None
                }
            }
        });
        if slot.is_some() {
            actors.push((p.actor.clone(), slot));
        }
    }
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    let bin = format!("{name}.bin");
    let doc = unrealizer_core::export::gltf::export_level(
        &name,
        &[],
        &meshes,
        &actors,
        &[],
        &[],
        &[],
        &bin,
        "textures",
    )
    .context("failed to build glTF document")?;
    let gltf_path = output.join(format!("{name}.gltf"));
    std::fs::write(&gltf_path, &doc.json)?;
    std::fs::write(output.join(&bin), &doc.bin)?;
    let report = serde_json::json!({
        "map": map.path,
        "placed": actors.len(),
        "meshes": meshes.len(),
        "placements": level.placements.iter().map(|p| serde_json::json!({
            "actor": p.actor.name,
            "mesh": format!("{}.{}", p.mesh_package, p.mesh_name),
            "location": p.actor.location,
            "rotation_degrees": p.actor.rotation.map(|r| r as f32 * 360.0 / 65536.0),
            "scale": p.actor.draw_scale3d,
        })).collect::<Vec<_>>(),
        "missing_meshes": missing,
        "skipped": level.skipped,
    });
    std::fs::write(
        output.join("map.json"),
        serde_json::to_string_pretty(&report)?,
    )?;
    println!(
        "Exported {}: {} of {} placements with {} meshes ({} meshes missing, {} components skipped)",
        gltf_path.display(),
        actors.len(),
        level.placements.len(),
        meshes.len(),
        missing.len(),
        level.skipped.len()
    );
    if !missing.is_empty() && !using_game() {
        println!(
            "  Meshes live in the game's archives: add --game <Content/Paks folder> to place them."
        );
    }
    Ok(())
}
