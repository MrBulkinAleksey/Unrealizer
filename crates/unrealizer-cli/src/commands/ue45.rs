//! Cooked UE4/UE5 packages for the export commands: from disk, or from
//! inside a game's archives when `--game` is given.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use unrealizer_core::archive::{GameFiles, LoadedPackage};
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue45;
use unrealizer_core::assets::ue45::material::{
    resolve_mesh_materials, resolve_mesh_materials_cached, MaterialCache, ResolvedMeshMaterials,
};
use unrealizer_core::export::{encode_texture_png, gltf};
use unrealizer_core::ir::closure::{CharacterClosure, CharacterSource};
use unrealizer_core::ir::material::IrMaterial;
use unrealizer_core::ir::{IrAnimSequence, IrCharacter, IrSkeletalMesh, IrSkeleton, IrTexture};
use unrealizer_core::package::ue_version::{default_version, set_default, UT4};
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
    if default_version().is_none() && g.detect_ut4() {
        set_default(Some(UT4));
        eprintln!("  detected UT4 archives; using UT4 (UE4.16/4.15 hybrid) layout");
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

pub fn content_root_for(source: &Path) -> Option<PathBuf> {
    if using_game() {
        return None;
    }
    source
        .ancestors()
        .find(|a| {
            a.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Content"))
        })
        .map(Path::to_path_buf)
}

fn validate_relative_subpath(rel: &str) -> Result<PathBuf> {
    if rel.is_empty() || rel.contains('\\') {
        bail!("unsafe relative package path `{rel}`");
    }
    let rel_path = Path::new(rel);
    let mut out = PathBuf::new();
    for c in rel_path.components() {
        match c {
            std::path::Component::Normal(s) => out.push(s),
            _ => bail!("unsafe relative package path `{rel}`"),
        }
    }
    Ok(out)
}

/// Loads a `/Game/...` or `/Engine/...` package path via `--game` VFS or a
/// local `Content/` folder above the source file.
pub fn load_relative(pkg_path: &str, content_root: Option<&Path>) -> Result<LoadedPackage> {
    if using_game() {
        return load(Path::new(pkg_path));
    }
    let Some(root) = content_root else {
        bail!("no --game given and no Content folder above the source package");
    };
    if let Some(rel) = pkg_path
        .strip_prefix("/Game/")
        .or_else(|| pkg_path.strip_prefix("/game/"))
    {
        let sub = validate_relative_subpath(rel)?.with_extension("uasset");
        return load(&root.join(sub));
    }
    if let Some(rel) = pkg_path
        .strip_prefix("/Engine/")
        .or_else(|| pkg_path.strip_prefix("/engine/"))
    {
        let sub = validate_relative_subpath(rel)?.with_extension("uasset");
        if let Some(proj) = root.parent() {
            let candidate = proj.join("Engine/Content").join(&sub);
            if candidate.is_file() {
                return load(&candidate);
            }
            if let Some(grand) = proj.parent() {
                let candidate2 = grand.join("Engine/Content").join(&sub);
                if candidate2.is_file() {
                    return load(&candidate2);
                }
            }
        }
    }
    bail!("cannot resolve external package {pkg_path} without --game")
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

fn find_named<'a>(
    p: &'a LoadedPackage,
    asset: Option<&str>,
    classes: &[&str],
) -> Option<(&'a ExportEntry, String)> {
    if let Some(name) = asset {
        return p.package.exports.iter().find_map(|e| {
            let c = export_class_name(&p.package, e);
            (classes.contains(&c.as_str()) && e.object_name.eq_ignore_ascii_case(name))
                .then_some((e, c))
        });
    }
    find(p, classes)
}

/// The named (or first) StaticMesh or SkeletalMesh in `p`.
pub fn read_mesh_named(p: &LoadedPackage, asset: Option<&str>) -> Result<(IrSkeletalMesh, bool)> {
    let (export, class) =
        find_named(p, asset, &["StaticMesh", "SkeletalMesh"]).with_context(|| match asset {
            Some(a) => format!("no StaticMesh or SkeletalMesh named `{a}` in {}", p.path),
            None => format!("no StaticMesh or SkeletalMesh in {}", p.path),
        })?;
    let bulk = p.bulk.as_deref();
    let is_skeletal = class == "SkeletalMesh";
    let mesh = if is_skeletal {
        ue45::skeletal_mesh::read_skeletal_mesh(&p.package, export, &p.data, bulk)
    } else {
        ue45::static_mesh::read_static_mesh(&p.package, export, &p.data, bulk)
    }
    .with_context(|| {
        format!(
            "failed to read {class} {} from {}",
            export.object_name, p.path
        )
    })?;
    Ok((mesh, is_skeletal))
}

/// The package's first StaticMesh or SkeletalMesh.
pub fn read_mesh(p: &LoadedPackage) -> Result<IrSkeletalMesh> {
    read_mesh_named(p, None).map(|(m, _)| m)
}

/// Resolves materials and textures for `mesh` if `--game` or a `Content/` root is available.
pub fn resolve_materials_for(
    mesh_pkg: &LoadedPackage,
    mesh: &IrSkeletalMesh,
    content_root: Option<&Path>,
) -> ResolvedMeshMaterials {
    if !using_game() && content_root.is_none() {
        return ResolvedMeshMaterials::default();
    }
    resolve_mesh_materials(mesh_pkg, mesh, &mut |pkg_path| {
        load_relative(pkg_path, content_root)
            .map_err(|e| unrealizer_core::ParseError::Unsupported(format!("{e:#}")))
    })
}

/// Writes `textures/*.png` into `tex_dir` using the glTF slot allocator naming.
pub fn write_slot_textures(
    tex_dir: &Path,
    slot_count: usize,
    diffuse: &[Option<IrTexture>],
    normals: &[Option<IrTexture>],
) -> Result<usize> {
    let files = gltf::slot_texture_files(slot_count, diffuse, normals);
    if !files.is_empty() {
        std::fs::create_dir_all(tex_dir)
            .with_context(|| format!("failed to create {}", tex_dir.display()))?;
    }
    for (file_name, tex) in &files {
        let png = encode_texture_png(tex).context("failed to encode texture PNG")?;
        std::fs::write(tex_dir.join(file_name), png)?;
    }
    Ok(files.len())
}

fn sanitize_stem(name: &str) -> String {
    gltf::sanitize_file_stem(name, "asset")
}

fn load_anim_package(anim_path: &Path, content_root: Option<&Path>) -> Result<LoadedPackage> {
    let s = anim_path.to_string_lossy();
    let looks_ue_mount = !using_game()
        && (s.starts_with("/Game/")
            || s.starts_with("/Engine/")
            || s.starts_with("/game/")
            || s.starts_with("/engine/"));
    if looks_ue_mount {
        if let Ok(p) = load_relative(&s, content_root) {
            return Ok(p);
        }
        if anim_path.exists() {
            return load(anim_path);
        }
        return load_relative(&s, content_root);
    }
    load(anim_path)
}

fn load_anims_for_mesh(
    anims: &[PathBuf],
    target_skeleton: &IrSkeleton,
    content_root: Option<&Path>,
) -> Result<Vec<IrAnimSequence>> {
    let mut skel_cache: HashMap<String, Option<IrSkeleton>> = HashMap::new();
    let mut out = Vec::with_capacity(anims.len());
    for anim_path in anims {
        let anim_pkg = load_anim_package(anim_path, content_root)
            .with_context(|| format!("failed to load animation {}", anim_path.display()))?;
        let (export, _) = find(&anim_pkg, &["AnimSequence"])
            .with_context(|| format!("no AnimSequence export in {}", anim_pkg.path))?;
        let skel_path = ue45::anim::anim_skeleton_path(&anim_pkg.package, export, &anim_pkg.data)?;
        let source_skel = if let Some(sp) = skel_path {
            skel_cache
                .entry(sp.to_ascii_lowercase())
                .or_insert_with(|| {
                    match load_relative(&sp, content_root).and_then(|spkg| {
                        let (sexp, _) = find(&spkg, &["Skeleton"])
                            .with_context(|| format!("no Skeleton export in {}", spkg.path))?;
                        ue45::skeleton::read_skeleton(&spkg.package, sexp, &spkg.data)
                            .with_context(|| format!("failed to read Skeleton from {}", spkg.path))
                    }) {
                        Ok(s) => Some(s),
                        Err(e) => {
                            eprintln!(
                                "  warning: could not load companion Skeleton {sp} for {} ({e:#}); matching bone indices directly",
                                anim_pkg.path
                            );
                            None
                        }
                    }
                })
                .clone()
        } else {
            None
        };
        let seq = ue45::anim::read_anim_sequence(
            &anim_pkg.package,
            export,
            &anim_pkg.data,
            target_skeleton,
            source_skel.as_ref(),
        )
        .with_context(|| {
            format!(
                "failed to decode AnimSequence {} from {}",
                export.object_name, anim_pkg.path
            )
        })?;
        if seq.tracks.is_empty() {
            eprintln!(
                "  warning: animation {} matched 0 bones on the target skeleton and was skipped",
                seq.name
            );
            continue;
        }
        out.push(seq);
    }
    Ok(out)
}

/// Exports a cooked UE4/UE5 mesh to `<output_dir>/<Name>.gltf` + `.bin` + `textures/*.png`.
pub fn export_textured_gltf(
    source: &Path,
    asset: Option<&str>,
    anims: &[PathBuf],
    output_dir: &Path,
    json: bool,
) -> Result<()> {
    let loaded = load(source)?;
    let content_root = content_root_for(source);
    let (mesh, is_skeletal) = read_mesh_named(&loaded, asset)?;
    let mut resolved = resolve_materials_for(&loaded, &mesh, content_root.as_deref());
    let mesh_name = mesh.name.clone();
    let safe_name = sanitize_stem(&mesh_name);
    let loaded_anims = if is_skeletal && !mesh.skeleton.bones.is_empty() && !anims.is_empty() {
        load_anims_for_mesh(anims, &mesh.skeleton, content_root.as_deref())?
    } else {
        if !anims.is_empty() {
            resolved
                .warnings
                .push("--anim ignored because target asset has no skeletal rig".to_string());
        }
        Vec::new()
    };

    std::fs::create_dir_all(output_dir)
        .with_context(|| format!("failed to create {}", output_dir.display()))?;

    let gltf_path = output_dir.join(format!("{safe_name}.gltf"));
    let bin_name = format!("{safe_name}.bin");
    let slot_materials: Vec<Option<IrMaterial>> =
        resolved.materials.into_iter().map(Some).collect();
    let slot_count = slot_materials.len();

    let (doc, verts, tris, bones, anim_count, tex_written) =
        if is_skeletal && !mesh.skeleton.bones.is_empty() {
            let pkg_name = Path::new(&loaded.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(&mesh_name)
                .to_string();
            let src = CharacterSource::Ue45Package {
                path: loaded.path.clone(),
                package_name: pkg_name,
                object_name: Some(mesh_name.clone()),
            };
            let mut character = IrCharacter::new(mesh_name.clone());
            let bones = mesh.skeleton.bones.len();
            let verts = mesh.vertices.len();
            let tris = mesh.indices.len() / 3;
            let anim_count = loaded_anims.len();
            character.skeleton = mesh.skeleton.clone();
            character.mesh = mesh;
            character.animations = loaded_anims;
            let mut closure = CharacterClosure::new(src, character);
            closure.materials = slot_materials;
            closure.textures = resolved.diffuse_textures;
            closure.normal_textures = resolved.normal_textures;
            let written = write_slot_textures(
                &output_dir.join("textures"),
                slot_count,
                &closure.textures,
                &closure.normal_textures,
            )?;
            let doc = gltf::export_closure(&closure, &bin_name, "textures")
                .context("failed to build glTF document")?;
            (doc, verts, tris, bones, anim_count, written)
        } else {
            let verts = mesh.vertices.len();
            let tris = mesh.indices.len() / 3;
            let written = write_slot_textures(
                &output_dir.join("textures"),
                slot_count,
                &resolved.diffuse_textures,
                &resolved.normal_textures,
            )?;
            let doc = gltf::export_level(
                &mesh_name,
                &[mesh],
                &[],
                &[],
                &slot_materials,
                &resolved.diffuse_textures,
                &resolved.normal_textures,
                &bin_name,
                "textures",
            )
            .context("failed to build glTF document")?;
            (doc, verts, tris, 0, 0, written)
        };

    std::fs::write(&gltf_path, &doc.json)
        .with_context(|| format!("failed to write {}", gltf_path.display()))?;
    std::fs::write(output_dir.join(&bin_name), &doc.bin)
        .with_context(|| format!("failed to write {}", output_dir.join(&bin_name).display()))?;

    if json {
        let out = serde_json::json!({
            "source": loaded.path,
            "target": "gltf",
            "asset": mesh_name,
            "status": "ok",
            "output": gltf_path.display().to_string(),
            "vertices": verts,
            "triangles": tris,
            "bones": bones,
            "animations": anim_count,
            "materials": slot_count,
            "textures_written": tex_written,
            "warnings": resolved.warnings,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("\nunrealizer convert --to gltf");
        println!("  output: {}", gltf_path.display());
        println!(
            "  {verts} vertices, {tris} triangles, {bones} bone(s), {anim_count} animation(s), {slot_count} material(s), {tex_written} texture(s)"
        );
        for w in resolved.warnings.iter().take(5) {
            eprintln!("  warning: {w}");
        }
    }
    Ok(())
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

/// `convert <x.umap> --to gltf`: the level's placed static/instanced/skeletal
/// meshes, landscape heightmaps, and lights as one glTF scene, plus `map.json`
/// listing every placement and what was missing.
pub fn convert_map(source: &Path, output: &Path) -> Result<()> {
    use unrealizer_core::assets::ue45::level::{
        build_landscape_mesh, external_actor_files_on_disk, read_level,
    };
    let map = load(source)?;
    let mut level =
        read_level(&map.package, &map.data).context("failed to read the map's placements")?;
    let mut loaded_from_archive = false;
    if let Some(g) = game()? {
        let pkgs = g.external_actor_packages(&map.path);
        if !pkgs.is_empty() {
            loaded_from_archive = true;
            for ext_path in pkgs {
                match g.load_package(ext_path) {
                    Ok(ext) => match read_level(&ext.package, &ext.data) {
                        Ok(sub) => level.extend(sub, Some((ext_path, &ext.package))),
                        Err(e) => level.skipped.push(format!("{ext_path}: {e}")),
                    },
                    Err(e) => level.skipped.push(format!("{ext_path}: {e}")),
                }
            }
        }
    }
    if !loaded_from_archive && source.is_file() {
        for ext_file in external_actor_files_on_disk(source) {
            let label = ext_file.display().to_string();
            match LoadedPackage::open(&ext_file) {
                Ok(ext) => match read_level(&ext.package, &ext.data) {
                    Ok(sub) => level.extend(sub, Some((&label, &ext.package))),
                    Err(e) => level.skipped.push(format!("{label}: {e}")),
                },
                Err(e) => level.skipped.push(format!("{label}: {e}")),
            }
        }
    }
    let name = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Map")
        .to_string();
    // Disk maps: /Game/X -> <...>/Content/X.uasset
    let content_root = content_root_for(source);
    let mut meshes = Vec::new();
    let mut world_meshes = Vec::new();
    let mut slot_materials: Vec<Option<IrMaterial>> = Vec::new();
    let mut slot_textures: Vec<Option<IrTexture>> = Vec::new();
    let mut slot_normals: Vec<Option<IrTexture>> = Vec::new();
    fn mip0_hash(tex: Option<&IrTexture>) -> Option<(u32, u32, u64)> {
        let t = tex?;
        let m = t.mips.first()?;
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in &m.pixels {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        Some((t.width, t.height, h))
    }
    #[derive(Hash, PartialEq, Eq)]
    struct SlotKey {
        name: String,
        source_name: String,
        base_map: Option<String>,
        norm_map: Option<String>,
        emissive_map: Option<String>,
        opacity_map: Option<String>,
        base_color_tint: [u32; 4],
        emissive_color: [u32; 4],
        roughness: u32,
        metallic: u32,
        blend: u8,
        two_sided: bool,
        opacity_mask: bool,
        diff_hash: Option<(u32, u32, u64)>,
        norm_hash: Option<(u32, u32, u64)>,
    }
    let mut mat_slot_dedup: HashMap<SlotKey, usize> = HashMap::new();
    let mut mat_cache = MaterialCache::default();
    let mut index: HashMap<(String, String), Option<usize>> = Default::default();
    let mut missing = Vec::new();
    let mut actors = Vec::new();

    for tile in &level.landscapes {
        let hm = if let Some(exp_idx) = tile.heightmap_export {
            map.package.exports.get(exp_idx).and_then(|e| {
                ue45::texture::read_texture(&map.package, e, &map.data, map.bulk.as_deref()).ok()
            })
        } else if let Some((ref pkg_path, ref obj_name)) = tile.heightmap_package {
            let loaded = if source.is_file() && Path::new(pkg_path).is_file() {
                LoadedPackage::open(Path::new(pkg_path)).map_err(anyhow::Error::from)
            } else {
                load_relative(pkg_path, content_root.as_deref())
            };
            loaded
                .ok()
                .and_then(|lp| read_texture(&lp, Some(obj_name)).ok())
        } else {
            None
        };
        if let Some(tex) = hm {
            if let Some(lmesh) = build_landscape_mesh(tile, &tex) {
                world_meshes.push(lmesh);
            }
        }
    }

    for p in &level.placements {
        let key = (
            p.mesh_package.to_ascii_lowercase(),
            p.mesh_name.to_ascii_lowercase(),
        );
        let slot = *index.entry(key).or_insert_with(|| {
            let loaded = load_relative(&p.mesh_package, content_root.as_deref());
            let mesh_name = (!p.mesh_name.is_empty()).then_some(p.mesh_name.as_str());
            match loaded.and_then(|l| {
                match mesh_name {
                    Some(name) => read_mesh_named(&l, Some(name)),
                    None => read_mesh(&l).map(|m| (m, false)),
                }
                .map(|(m, _)| (l, m))
            }) {
                Ok((l, mut m)) => {
                    let mut res = if using_game() || content_root.is_some() {
                        resolve_mesh_materials_cached(&l, &m, &mut mat_cache, &mut |pkg_path| {
                            load_relative(pkg_path, content_root.as_deref()).map_err(|e| {
                                unrealizer_core::ParseError::Unsupported(format!("{e:#}"))
                            })
                        })
                    } else {
                        ResolvedMeshMaterials::default()
                    };
                    let needed = m
                        .sections
                        .iter()
                        .filter_map(|s| usize::try_from(s.material_index).ok())
                        .max()
                        .map_or(0, |idx| idx + 1)
                        .max(res.materials.len());
                    while res.materials.len() < needed {
                        res.materials
                            .push(IrMaterial::new(format!("Slot{}", res.materials.len())));
                        res.diffuse_textures.push(None);
                        res.normal_textures.push(None);
                    }
                    let mut slot_remap = Vec::with_capacity(res.materials.len());
                    for ((mat, dtex), ntex) in res
                        .materials
                        .into_iter()
                        .zip(res.diffuse_textures)
                        .zip(res.normal_textures)
                    {
                        let key = SlotKey {
                            name: mat.name.clone(),
                            source_name: mat.source_name.clone(),
                            base_map: mat.base_color_map.clone(),
                            norm_map: mat.normal_map.clone(),
                            emissive_map: mat.emissive_map.clone(),
                            opacity_map: mat.opacity_map.clone(),
                            base_color_tint: mat.base_color_tint.map(f32::to_bits),
                            emissive_color: mat.emissive_color.map(f32::to_bits),
                            roughness: mat.roughness.to_bits(),
                            metallic: mat.metallic.to_bits(),
                            blend: mat.blend_mode as u8,
                            two_sided: mat.two_sided,
                            opacity_mask: mat.opacity_mask,
                            diff_hash: mip0_hash(dtex.as_ref()),
                            norm_hash: mip0_hash(ntex.as_ref()),
                        };
                        let global_idx = *mat_slot_dedup.entry(key).or_insert_with(|| {
                            let idx = slot_materials.len();
                            slot_materials.push(Some(mat));
                            slot_textures.push(dtex);
                            slot_normals.push(ntex);
                            idx
                        });
                        slot_remap.push(global_idx);
                    }
                    for s in &mut m.sections {
                        if let Ok(local_idx) = usize::try_from(s.material_index) {
                            if let Some(&global_idx) = slot_remap.get(local_idx) {
                                s.material_index = global_idx as i32;
                            }
                        }
                    }
                    meshes.push(m);
                    Some(meshes.len() - 1)
                }
                Err(e) => {
                    missing.push(format!("{}: {e:#}", p.mesh_package));
                    None
                }
            }
        });
        if !p.actor.hidden && slot.is_some() {
            actors.push((p.actor.clone(), slot));
        }
    }
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    let tex_written = write_slot_textures(
        &output.join("textures"),
        slot_materials.len(),
        &slot_textures,
        &slot_normals,
    )?;
    let bin = format!("{name}.bin");
    let doc = gltf::export_level_with_lights(
        &name,
        &world_meshes,
        &meshes,
        &actors,
        &level.lights,
        &slot_materials,
        &slot_textures,
        &slot_normals,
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
        "landscapes": world_meshes.len(),
        "lights": level.lights.len(),
        "materials": slot_materials.len(),
        "textures_written": tex_written,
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
        "Exported {}: {} of {} placements with {} meshes, {} landscape(s), {} light(s), {} material(s), {} texture(s) ({} meshes missing, {} components skipped)",
        gltf_path.display(),
        actors.len(),
        level.placements.len(),
        meshes.len(),
        world_meshes.len(),
        level.lights.len(),
        slot_materials.len(),
        tex_written,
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
