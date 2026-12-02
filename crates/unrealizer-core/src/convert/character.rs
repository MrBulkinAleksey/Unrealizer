//! Character closure loading (Phase A/B).

use crate::assets::common::export_class_name;
use crate::assets::common::object_name;
use crate::assets::ue2::material::Ue2PackageResolver;
use crate::assets::{ue1, ue2, ue3};
use crate::error::Result;
use crate::ir::closure::{CharacterClosure, CharacterSource, ClosureManifestEntry};
use crate::ir::material::{translate_legacy_to_pbr, IrMaterial};
use crate::ir::{IrCharacter, IrTexture};
use crate::package::{ObjectRef, Package};

/// Load a named UE2 skeletal character plus per-slot textures from extra packages.
pub fn load_ue2_closure(
    source: CharacterSource,
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
    skin_packages: &[(&Package, &[u8])],
) -> Result<CharacterClosure> {
    let character = ue2::read_character_named(pkg, data, mesh_name)?;
    let mut closure = CharacterClosure::new(source, character);

    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: "SkeletalMesh".into(),
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });

    if !closure.character.animations.is_empty() {
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: closure
                .character
                .animations
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "MeshAnimation".into()),
            source_class: "MeshAnimation".into(),
            required: true,
            target_name: None,
            status: "resolved".into(),
        });
    }

    resolve_slot_textures(&mut closure, pkg, data, skin_packages);
    Ok(closure)
}

/// Fill slots left unresolved by [`load_ue2_closure`] by following their
/// materials (Shader, FinalBlend, ...) into packages found in `search_dirs`
/// (e.g. UT2004 `Textures/WeaponSkins.utx` for `Animations/Weapons.ukx`).
pub fn resolve_ue2_slots_from_search(
    closure: &mut CharacterClosure,
    pkg: &Package,
    data: &[u8],
    search_dirs: &[std::path::PathBuf],
) {
    let missing: Vec<usize> = (0..closure.textures.len())
        .filter(|&i| closure.textures[i].is_none())
        .collect();
    if missing.is_empty() {
        return;
    }
    let refs: Vec<(i32, u32)> = missing
        .iter()
        .map(|&i| {
            let m = &closure.character.mesh.materials[i];
            (m.texture_ref, m.poly_flags)
        })
        .collect();
    let mut search = crate::convert::map::PackageSearch::new(search_dirs.to_vec());
    let found = crate::convert::map::resolve_ue2_material_refs(pkg, data, &refs, &mut search);
    for (&i, resolved) in missing.iter().zip(found) {
        let Some(res) = resolved else { continue };
        let Some(texture) = res.diffuse.or(res.emissive) else {
            continue;
        };
        let slot = &closure.character.mesh.materials[i];
        closure.materials[i] = Some(res.material);
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: object_name(pkg, ObjectRef::from_raw(slot.texture_ref)),
            source_class: res.shader_class,
            required: false,
            target_name: Some(texture.name.clone()),
            status: "resolved".into(),
        });
        closure.textures[i] = Some(texture);
    }
}

/// Load a named UE3 skeletal mesh (first one when `mesh_name` is `None`),
/// every `AnimSet` in the package whose tracks all name bones of the mesh's
/// skeleton, and each slot's diffuse texture found through its material.
/// A weapon package holds several meshes (1P, 3P, pickup) and anim sets for
/// each, plus the 1P arms' sets, which this filter leaves out.
pub fn load_ue3_closure(
    source: CharacterSource,
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
) -> Result<CharacterClosure> {
    let export = pkg
        .exports
        .iter()
        .filter(|e| export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh"))
        .find(|e| mesh_name.is_none_or(|n| e.object_name.eq_ignore_ascii_case(n)))
        .ok_or_else(|| crate::error::ParseError::MissingExport {
            name: mesh_name.unwrap_or("SkeletalMesh").into(),
        })?;
    let mesh = ue3::read_skeletal_mesh_export(pkg, export, data)?;
    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(source, character);
    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: "SkeletalMesh".into(),
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });

    for set in pkg
        .exports
        .iter()
        .filter(|e| export_class_name(pkg, e).eq_ignore_ascii_case("AnimSet"))
    {
        let skeleton = &closure.character.skeleton;
        let fits = ue3::anim_set_track_bones(pkg, set, data).is_ok_and(|bones| {
            !bones.is_empty() && bones.iter().all(|b| skeleton.bone_index(b).is_some())
        });
        if !fits {
            continue;
        }
        let sequences = ue3::read_anim_set(pkg, set, data, skeleton)?;
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: set.object_name.clone(),
            source_class: "AnimSet".into(),
            required: false,
            target_name: None,
            status: format!("resolved ({} sequences)", sequences.len()),
        });
        closure.character.animations.extend(sequences);
    }
    let sockets = &closure.character.mesh.sockets;
    if !sockets.is_empty() {
        closure.report.preserve(format!(
            "{} sockets as bone child nodes: {}",
            sockets.len(),
            sockets
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    // Slots hold material references; extract UE3 Material / MIC metadata and
    // resolve textures (preserving original material refs for cross-package search).
    let orig_refs: Vec<i32> = closure
        .character
        .mesh
        .materials
        .iter()
        .map(|s| s.texture_ref)
        .collect();
    closure.normal_textures = orig_refs
        .iter()
        .map(|&mat_ref| {
            let normal = ue3::material::normal_texture(pkg, data, mat_ref)?;
            let name = object_name(pkg, ObjectRef::from_raw(normal));
            pkg.texture_by_name(&name, data).ok()?.to_gltf_normal()
        })
        .collect();

    let slot_count = orig_refs.len();
    closure.textures = Vec::with_capacity(slot_count);
    closure.materials = Vec::with_capacity(slot_count);
    for (i, &mat_ref) in orig_refs.iter().enumerate() {
        let mat_name = object_name(pkg, ObjectRef::from_raw(mat_ref));
        let info = ue3::material::read_material_info(pkg, data, mat_ref);
        let diff_name = info
            .as_ref()
            .and_then(|m| m.diffuse_ref.or(m.emissive_ref))
            .map(|r| object_name(pkg, ObjectRef::from_raw(r)))
            .or_else(|| {
                ue3::material::diffuse_texture(pkg, data, mat_ref)
                    .map(|r| object_name(pkg, ObjectRef::from_raw(r)))
            });
        let mut resolved = diff_name
            .as_deref()
            .and_then(|n| resolve_texture(n, pkg, data, &[]));
        if let Some(m) = info.as_ref() {
            if matches!(
                m.blend_mode,
                crate::ir::material::BlendMode::Masked
                    | crate::ir::material::BlendMode::Translucent
            ) {
                if let Some(op_ref) = m.opacity_ref {
                    let op_name = object_name(pkg, ObjectRef::from_raw(op_ref));
                    if diff_name.as_deref() != Some(op_name.as_str()) {
                        if let Some(op_tex) = resolve_texture(&op_name, pkg, data, &[]) {
                            if let Some(comp) = ue2::material::composite_opacity(
                                resolved.as_ref(),
                                &op_tex,
                                &m.name,
                            ) {
                                resolved = Some(comp);
                            }
                        }
                    }
                }
            }
        }

        let label = diff_name.unwrap_or_else(|| mat_name.clone());
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: label.clone(),
            source_class: "Material".into(),
            required: false,
            target_name: resolved.as_ref().map(|t| t.name.clone()),
            status: if resolved.is_some() {
                "resolved"
            } else {
                "unresolved"
            }
            .into(),
        });
        let norm_tex = closure
            .normal_textures
            .get(i)
            .and_then(|n| n.as_ref())
            .cloned();
        let mut material = translate_legacy_to_pbr(
            &format!("slot_{i}_{mat_name}"),
            resolved.clone(),
            norm_tex,
            None,
            0,
            info.as_ref().is_some_and(|m| m.two_sided),
        );
        if let Some(m) = info {
            material.blend_mode = m.blend_mode;
            material.opacity_mask = m.blend_mode == crate::ir::material::BlendMode::Masked;
            material.alpha_cutoff = m.alpha_cutoff;
            material.unlit = m.unlit;
            if m.unlit && resolved.is_some() {
                material.emissive_color = [1.0; 4];
            }
        }
        closure.materials.push(Some(material));
        closure.textures.push(resolved);
    }
    Ok(closure)
}

/// Fill any UE3 skeletal mesh material/texture slots left unresolved (or
/// inheriting from cross-package `Parent` materials / streamed `.tfc` mips)
/// using packages found in `search_dirs`.
pub fn resolve_ue3_slots_from_search(
    closure: &mut CharacterClosure,
    pkg: &Package,
    data: &[u8],
    search_dirs: &[std::path::PathBuf],
) {
    let mut search = crate::convert::map::PackageSearch::new(search_dirs.to_vec());
    for (i, slot) in closure.character.mesh.materials.clone().iter().enumerate() {
        if slot.texture_ref == 0 {
            continue;
        }
        let res = crate::convert::map::resolve_ue3_material_in(
            None,
            ObjectRef::from_raw(slot.texture_ref),
            (pkg, data),
            &mut search,
        );
        if let Some(norm) = res.normal {
            if i < closure.normal_textures.len() && closure.normal_textures[i].is_none() {
                closure.normal_textures[i] = norm.to_gltf_normal();
            }
        }
        let mut mat = res.material;
        mat.name = format!("slot_{i}_{}", mat.name);
        if res.diffuse.is_none() && closure.textures.get(i).and_then(Option::as_ref).is_some() {
            // Keep locally decoded texture when search did not override it,
            // while still applying inherited blend/two-sided/cutoff/unlit flags.
            if let Some(local_tex) = closure.textures[i].as_ref() {
                mat.base_color_map = Some(local_tex.name.clone());
            }
        } else if let Some(tex) = res.diffuse {
            closure.textures[i] = Some(tex);
        }
        closure.materials[i] = Some(mat);
    }
}

/// Load a named UE4/UE5 `SkeletalMesh` (first one when `mesh_name` is `None`)
/// from an already-opened [`crate::archive::LoadedPackage`], resolving its
/// materials and textures via `load_pkg`.
pub fn load_ue45_closure_from_loaded<F>(
    source: CharacterSource,
    lp: &crate::archive::LoadedPackage,
    mesh_name: Option<&str>,
    mut load_pkg: F,
) -> Result<CharacterClosure>
where
    F: FnMut(&str) -> Result<crate::archive::LoadedPackage>,
{
    let export = lp
        .package
        .exports
        .iter()
        .filter(|e| export_class_name(&lp.package, e).eq_ignore_ascii_case("SkeletalMesh"))
        .find(|e| mesh_name.is_none_or(|n| e.object_name.eq_ignore_ascii_case(n)))
        .ok_or_else(|| crate::error::ParseError::MissingExport {
            name: mesh_name.unwrap_or("SkeletalMesh").into(),
        })?;
    let mesh = crate::assets::ue45::skeletal_mesh::read_skeletal_mesh(
        &lp.package,
        export,
        &lp.data,
        lp.bulk.as_deref(),
    )?;
    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();

    let mut closure = CharacterClosure::new(source, character);
    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: "SkeletalMesh".into(),
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });

    let mut cache = crate::assets::ue45::material::MaterialCache::default();
    let res = crate::assets::ue45::material::resolve_mesh_materials_cached(
        lp,
        &closure.character.mesh,
        &mut cache,
        &mut load_pkg,
    );
    let slots = closure
        .character
        .mesh
        .materials
        .len()
        .max(res.materials.len());
    closure.materials = vec![None; slots];
    closure.textures = vec![None; slots];
    closure.normal_textures = vec![None; slots];
    for (i, ((mat, dtex), ntex)) in res
        .materials
        .into_iter()
        .zip(res.diffuse_textures)
        .zip(res.normal_textures)
        .enumerate()
    {
        let status = if dtex.is_some() {
            "resolved"
        } else {
            "material-only"
        };
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: mat.name.clone(),
            source_class: "Material".into(),
            required: false,
            target_name: mat.base_color_map.clone(),
            status: status.into(),
        });
        closure.materials[i] = Some(mat);
        closure.textures[i] = dtex;
        closure.normal_textures[i] = ntex;
    }
    Ok(closure)
}

fn validate_content_rel(rel: &str) -> Result<std::path::PathBuf> {
    if rel.is_empty() || rel.contains('\\') {
        return Err(crate::error::ParseError::Unsupported(format!(
            "unsafe relative package path: {rel}"
        )));
    }
    let mut out = std::path::PathBuf::new();
    for c in std::path::Path::new(rel).components() {
        match c {
            std::path::Component::Normal(s) => out.push(s),
            _ => {
                return Err(crate::error::ParseError::Unsupported(format!(
                    "unsafe relative package path: {rel}"
                )));
            }
        }
    }
    Ok(out)
}

fn find_case_insensitive(
    base: &std::path::Path,
    rel: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if base.join(rel).is_file() {
        return Some(base.join(rel));
    }
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        let want = comp.as_os_str().to_str()?;
        let entries = std::fs::read_dir(&cur).ok()?;
        let hit = entries.flatten().find(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.eq_ignore_ascii_case(want))
        })?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

fn open_with_package_ext(
    base: &std::path::Path,
    rel: &std::path::Path,
) -> Option<crate::archive::LoadedPackage> {
    let exact = base.join(rel);
    if let Some(found) = find_case_insensitive(base, rel) {
        if let Ok(lp) = crate::archive::LoadedPackage::open(&found) {
            return Some(lp);
        }
    }
    let _ = exact;
    for ext in [".uasset", ".umap"] {
        let mut with_ext = rel.as_os_str().to_os_string();
        with_ext.push(ext);
        if let Some(found) = find_case_insensitive(base, std::path::Path::new(&with_ext)) {
            if let Ok(lp) = crate::archive::LoadedPackage::open(&found) {
                return Some(lp);
            }
        }
    }
    None
}

/// Resolves a cooked `/Game/...` or `/Engine/...` package reference relative to
/// an ancestor `Content/` directory on disk, validating every path component and
/// appending `.uasset`/`.umap` without corrupting stems containing dots.
pub fn open_relative_content_package(
    content_root: Option<&std::path::Path>,
    pkg_path: &str,
) -> Result<crate::archive::LoadedPackage> {
    let Some(root) = content_root else {
        return Err(crate::error::ParseError::Unsupported(format!(
            "cannot resolve {pkg_path} without a Content folder"
        )));
    };
    let lower = pkg_path.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("/game/") {
        let orig_rel = &pkg_path["/game/".len()..];
        let sub = validate_content_rel(orig_rel)?;
        let _ = rest;
        if let Some(lp) = open_with_package_ext(root, &sub) {
            return Ok(lp);
        }
        let mut fallback = root.join(&sub);
        let mut os = fallback.as_os_str().to_os_string();
        os.push(".uasset");
        fallback = std::path::PathBuf::from(os);
        return crate::archive::LoadedPackage::open(&fallback);
    }
    if lower.starts_with("/engine/") {
        let orig_rel = &pkg_path["/engine/".len()..];
        let sub = validate_content_rel(orig_rel)?;
        if let Some(proj) = root.parent() {
            for base in [
                proj.join("Engine/Content"),
                proj.parent()
                    .map(|g| g.join("Engine/Content"))
                    .unwrap_or_default(),
            ] {
                if !base.as_os_str().is_empty() {
                    if let Some(lp) = open_with_package_ext(&base, &sub) {
                        return Ok(lp);
                    }
                }
            }
        }
    }
    Err(crate::error::ParseError::Unsupported(format!(
        "cannot resolve external package {pkg_path} without --game"
    )))
}

/// Load a named UE4/UE5 `SkeletalMesh` closure from a `.uasset` on disk,
/// resolving `/Game/...` material and texture references against an ancestor
/// `Content/` directory when one exists.
pub fn load_ue45_closure(
    source: CharacterSource,
    package_path: &std::path::Path,
    mesh_name: Option<&str>,
) -> Result<CharacterClosure> {
    let lp = crate::archive::LoadedPackage::open(package_path)?;
    let content_root = package_path.ancestors().find(|a| {
        a.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("content"))
    });
    load_ue45_closure_from_loaded(source, &lp, mesh_name, |pkg_path| {
        open_relative_content_package(content_root, pkg_path)
    })
}

/// Load a named UE1 skeletal character (`SkeletalMesh` + `Animation`/`MeshAnimation`,
/// e.g. UT99 Bonus Pack 4 `SkeletalChars.u`) plus per-slot textures.
pub fn load_ue1_skeletal_closure(
    source: CharacterSource,
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
    extra_packages: &[(&Package, &[u8])],
    search_dirs: &[std::path::PathBuf],
) -> Result<CharacterClosure> {
    let character = ue1::read_character_named(pkg, data, mesh_name)?;
    let export_index = pkg
        .exports
        .iter()
        .position(|e| {
            e.object_name.eq_ignore_ascii_case(&character.name)
                && export_class_name(pkg, e).eq_ignore_ascii_case("SkeletalMesh")
        })
        .ok_or_else(|| crate::error::ParseError::MissingExport {
            name: character.name.clone(),
        })?;
    let mut closure = CharacterClosure::new(source, character);
    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: "SkeletalMesh".into(),
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });
    if !closure.character.animations.is_empty() {
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: closure
                .character
                .animations
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "Animation".into()),
            source_class: "Animation".into(),
            required: false,
            target_name: None,
            status: format!(
                "resolved ({} sequences)",
                closure.character.animations.len()
            ),
        });
    }
    finish_ue1_skins(
        &mut closure,
        pkg,
        data,
        export_index,
        extra_packages,
        search_dirs,
    );
    Ok(closure)
}

/// Load a named UE1 vertex-animated mesh (`LodMesh` / `Mesh`: UT99 weapons,
/// pickups and player models) plus per-slot textures. Textures are looked
/// up in the mesh package first, then in `extra_packages`.
pub fn load_ue1_vertex_closure(
    source: CharacterSource,
    pkg: &Package,
    data: &[u8],
    mesh_name: Option<&str>,
    extra_packages: &[(&Package, &[u8])],
    search_dirs: &[std::path::PathBuf],
) -> Result<CharacterClosure> {
    let export = ue1::find_vertex_mesh(pkg, mesh_name)?;
    let export_index = pkg
        .exports
        .iter()
        .position(|e| std::ptr::eq(e, export))
        .unwrap_or_default();
    let class = crate::assets::common::export_class_name(pkg, export);
    let mesh = ue1::read_vertex_mesh_export(pkg, export, data)?;
    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(source, character);
    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: class,
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });
    closure.report.preserve(format!(
        "vertex animation: {} frames as morph targets, {} sequences",
        closure.character.mesh.morph_targets.len() + 1,
        closure.character.mesh.morph_sequences.len()
    ));
    finish_ue1_skins(
        &mut closure,
        pkg,
        data,
        export_index,
        extra_packages,
        search_dirs,
    );
    Ok(closure)
}

fn finish_ue1_skins(
    closure: &mut CharacterClosure,
    pkg: &Package,
    data: &[u8],
    export_index: usize,
    extra_packages: &[(&Package, &[u8])],
    search_dirs: &[std::path::PathBuf],
) {
    // Player models keep their textures in the class defaults
    // (`MultiSkins`/`Skin` of the class whose `Mesh` is this mesh), pointing
    // into skin packages that are loaded from the search dirs.
    let mut loaded = Vec::new();
    let skins = class_skins(pkg, data, export_index);
    if let Some(skins) = &skins {
        let mut wanted = Vec::new();
        for slot in &mut closure.character.mesh.materials {
            let skin = usize::try_from(slot.skin_index)
                .ok()
                .and_then(|i| skins.multi.get(i).copied().flatten())
                .or(skins.skin);
            if let Some(r) = skin {
                slot.texture_ref = r.to_raw();
                if let ObjectRef::Import(i) = r {
                    if let Some(top) = top_package(pkg, i) {
                        wanted.push(top);
                    }
                }
            }
        }
        if !wanted.is_empty() {
            closure
                .report
                .preserve(format!("skins from the {} class defaults", skins.class));
        }
        let mut search = crate::convert::map::PackageSearch::new(search_dirs.to_vec());
        wanted.sort();
        wanted.dedup();
        loaded.extend(wanted.iter().filter_map(|name| search.take(name)));
    }
    let mut packages: Vec<(&Package, &[u8])> = extra_packages.to_vec();
    packages.extend(loaded.iter().map(|(p, d)| (p, d.as_slice())));
    resolve_slot_textures(closure, pkg, data, &packages);

    // UT99 player classes name their skin instead (`DefaultSkinName`,
    // e.g. "SoldierSkins.blkt"); the game script picks `<skin><n>` per slot.
    if let Some((skin_package, base)) = skins
        .as_ref()
        .and_then(|s| s.default_skin_name.as_deref())
        .and_then(|n| n.split_once('.'))
    {
        if closure.textures.iter().any(Option::is_none) {
            let mut search = crate::convert::map::PackageSearch::new(search_dirs.to_vec());
            let found = extra_packages
                .iter()
                .find(|(p, _)| {
                    p.exports
                        .iter()
                        .any(|e| e.object_name.eq_ignore_ascii_case(&format!("{base}1")))
                })
                .map(|(p, d)| ((*p).clone(), d.to_vec()))
                .or_else(|| search.take(skin_package));
            if let Some((skin_pkg, skin_data)) = found {
                let class = skins.as_ref().map(|s| s.class.clone()).unwrap_or_default();
                apply_default_skin(closure, &skin_pkg, &skin_data, base, &class);
            }
        }
    }
}

/// Fill unresolved slots from a UT99 player skin: slot with skin index `i`
/// draws `<base><i + k>` (`Blkt1`..), or the first texture whose name starts
/// with it (face textures such as `blkt4Malcom`). `k` (0 or 1) is whichever
/// numbering resolves more slots.
fn apply_default_skin(
    closure: &mut CharacterClosure,
    skin_pkg: &Package,
    skin_data: &[u8],
    base: &str,
    class: &str,
) {
    let find = |name: &str| {
        let is_texture = |e: &&crate::package::ExportEntry| {
            crate::assets::common::export_class_name(skin_pkg, e) == "Texture"
        };
        skin_pkg
            .exports
            .iter()
            .position(|e| e.object_name.eq_ignore_ascii_case(name) && is_texture(&e))
            .or_else(|| {
                let lower = name.to_ascii_lowercase();
                skin_pkg.exports.iter().position(|e| {
                    e.object_name.to_ascii_lowercase().starts_with(&lower)
                        && e.object_name[lower.len()..]
                            .starts_with(|c: char| c.is_ascii_uppercase())
                        && is_texture(&e)
                })
            })
    };
    let slots: Vec<(usize, i32, u32)> = closure
        .character
        .mesh
        .materials
        .iter()
        .enumerate()
        .filter(|(i, _)| closure.textures.get(*i).is_some_and(Option::is_none))
        .map(|(i, m)| (i, m.skin_index, m.poly_flags))
        .collect();
    let hits = |k: i32| {
        slots
            .iter()
            .filter(|(_, s, _)| find(&format!("{base}{}", s + k)).is_some())
            .count()
    };
    let k = if hits(1) > hits(0) { 1 } else { 0 };
    let mut resolved = 0;
    for (i, skin_index, flags) in slots {
        let name = format!("{base}{}", skin_index + k);
        let Some(index) = find(&name) else { continue };
        let Ok(texture) = crate::assets::read_texture(skin_data, skin_pkg, index) else {
            continue;
        };
        closure.materials[i] = Some(translate_legacy_to_pbr(
            &texture.name.clone(),
            Some(texture.clone()),
            None,
            None,
            flags,
            false,
        ));
        if let Some(entry) = closure.manifest.entries.get_mut(i + 1) {
            entry.source_name = texture.name.clone();
            entry.target_name = Some(texture.name.clone());
            entry.status = "resolved".into();
        }
        closure.textures[i] = Some(texture);
        resolved += 1;
    }
    if resolved > 0 {
        closure.report.preserve(format!(
            "{resolved} slot(s) skinned from {class} DefaultSkinName {base}"
        ));
    }
}

/// Skin overrides from the defaults of the first class in `pkg` whose
/// `Mesh` default is export `mesh_index`.
struct ClassSkins {
    class: String,
    /// `MultiSkins[0..8]`.
    multi: Vec<Option<ObjectRef>>,
    skin: Option<ObjectRef>,
    /// UT99 `DefaultSkinName` ("SoldierSkins.blkt").
    default_skin_name: Option<String>,
}

fn class_skins(pkg: &Package, data: &[u8], mesh_index: usize) -> Option<ClassSkins> {
    let mesh_ref = ObjectRef::Export(mesh_index as u32);
    pkg.exports
        .iter()
        .filter(|e| e.class.is_null() && e.object_name != "None")
        .find_map(|e| {
            let props = crate::assets::level::read_class_defaults(pkg, e, data)?;
            let mesh = props.iter().find(|p| p.name == "Mesh")?.as_object()?;
            if mesh != mesh_ref {
                return None;
            }
            let mut multi = vec![None; 8];
            let mut skin = None;
            let mut default_skin_name = None;
            for p in &props {
                let r = p.as_object().filter(|o| !o.is_null());
                match p.name.as_str() {
                    "MultiSkins" if (p.array_index as usize) < 8 => {
                        multi[p.array_index as usize] = r
                    }
                    "Skin" => skin = r,
                    "DefaultSkinName" if p.type_id == 13 => {
                        default_skin_name = ue_string(pkg, &p.value)
                    }
                    _ => {}
                }
            }
            let any =
                multi.iter().any(Option::is_some) || skin.is_some() || default_skin_name.is_some();
            any.then(|| ClassSkins {
                class: e.object_name.clone(),
                multi,
                skin,
                default_skin_name,
            })
        })
}

/// A UE1/UE2 string property value (compact length, bytes, NUL).
fn ue_string(pkg: &Package, value: &[u8]) -> Option<String> {
    let mut r = crate::assets::common::PkgReader::new(value, pkg);
    let len = usize::try_from(r.read_compact_index().ok()?).ok()?;
    let start = r.pos() as usize;
    let bytes = value.get(start..start + len.checked_sub(1)?)?;
    Some(String::from_utf8_lossy(bytes).into_owned())
}

/// The outermost package name of import `index`.
fn top_package(pkg: &Package, index: u32) -> Option<String> {
    let mut import = pkg.imports.get(index as usize)?;
    while let ObjectRef::Import(i) = import.outer {
        import = pkg.imports.get(i as usize)?;
    }
    Some(import.object_name.clone())
}

struct SliceUe2Resolver<'a> {
    pkg: &'a Package,
    data: &'a [u8],
    extra: &'a [(&'a Package, &'a [u8])],
}

impl ue2::material::Ue2PackageResolver for SliceUe2Resolver<'_> {
    fn resolve_ref(
        &mut self,
        from_pkg: Option<&str>,
        reference: ObjectRef,
    ) -> Option<(Option<String>, usize)> {
        let cur_pkg = self.get_package(from_pkg)?.0;
        match reference {
            ObjectRef::Null => None,
            ObjectRef::Export(i) => {
                cur_pkg.exports.get(i as usize)?;
                Some((from_pkg.map(str::to_string), i as usize))
            }
            ObjectRef::Import(i) => {
                let imp = cur_pkg.imports.get(i as usize)?;
                let name = imp.object_name.clone();
                let class = imp.class_name.clone();
                let find_in = |p: &Package| -> Option<usize> {
                    p.exports
                        .iter()
                        .position(|e| {
                            e.object_name.eq_ignore_ascii_case(&name)
                                && export_class_name(p, e).eq_ignore_ascii_case(&class)
                        })
                        .or_else(|| {
                            (class.eq_ignore_ascii_case("Material")
                                || ue2::material::is_ue2_material_class(&class))
                            .then(|| {
                                p.exports.iter().position(|e| {
                                    e.object_name.eq_ignore_ascii_case(&name)
                                        && ue2::material::is_ue2_material_class(&export_class_name(
                                            p, e,
                                        ))
                                })
                            })
                            .flatten()
                        })
                };
                if let Some(idx) = find_in(self.pkg) {
                    return Some((None, idx));
                }
                for (k, (p, _)) in self.extra.iter().enumerate() {
                    if let Some(idx) = find_in(p) {
                        return Some((Some(format!("extra:{k}")), idx));
                    }
                }
                None
            }
        }
    }

    fn get_package(&mut self, owner: Option<&str>) -> Option<(&Package, &[u8])> {
        match owner {
            None => Some((self.pkg, self.data)),
            Some(tag) => {
                let idx: usize = tag.strip_prefix("extra:")?.parse().ok()?;
                self.extra.get(idx).map(|&(p, d)| (p, d))
            }
        }
    }
}

/// Resolve each mesh material slot's texture (mesh package first, then the
/// extra packages) and build its PBR material.
fn resolve_slot_textures(
    closure: &mut CharacterClosure,
    pkg: &Package,
    data: &[u8],
    skin_packages: &[(&Package, &[u8])],
) {
    let slot_count = closure.character.mesh.materials.len();
    closure.textures = Vec::with_capacity(slot_count);
    closure.materials = Vec::with_capacity(slot_count);
    let is_ue2 = pkg.header.generation == crate::package::EngineGeneration::Ue2;

    for (i, slot) in closure.character.mesh.materials.iter().enumerate() {
        let mut tex_name = object_name(pkg, ObjectRef::from_raw(slot.texture_ref));
        let mut ue2_material = None;
        let mut resolved = None;
        if is_ue2 && slot.texture_ref != 0 {
            let mut resolver = SliceUe2Resolver {
                pkg,
                data,
                extra: skin_packages,
            };
            let target = resolver.resolve_ref(None, ObjectRef::from_raw(slot.texture_ref));
            if let Some((owner, idx)) = target {
                if let Some(res) = ue2::material::resolve_ue2_material(
                    owner.as_deref(),
                    idx,
                    &mut resolver,
                    slot.poly_flags,
                ) {
                    resolved = res.diffuse.or(res.emissive);
                    if resolved.is_some() {
                        ue2_material = Some(res.material);
                    }
                }
            }
        }
        if resolved.is_none() {
            resolved = resolve_texture(&tex_name, pkg, data, skin_packages);
        }
        // UC2 meshes keep no skin reference (the character class assigns it),
        // so try the skin package's `<Mesh>_Diffuse` / `<Mesh>` texture.
        if resolved.is_none() && slot.texture_ref == 0 && i == 0 {
            let mesh = closure.character.mesh.name.clone();
            for candidate in [format!("{mesh}_Diffuse"), mesh] {
                if let Some(t) = resolve_texture(&candidate, pkg, data, skin_packages) {
                    closure
                        .report
                        .defaulted(format!("skin {} matched by mesh name", t.name));
                    tex_name = t.name.clone();
                    resolved = Some(t);
                    break;
                }
            }
        }
        let status = if resolved.is_some() {
            "resolved"
        } else {
            "unresolved"
        };
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: tex_name.clone(),
            source_class: "Texture".into(),
            required: false,
            target_name: resolved.as_ref().map(|t| t.name.clone()),
            status: status.into(),
        });
        let mut material = ue2_material.unwrap_or_else(|| {
            translate_legacy_to_pbr(
                &format!("slot_{i}_{tex_name}"),
                resolved.clone(),
                None,
                None,
                slot.poly_flags,
                false,
            )
        });
        if material.base_color_map.is_none() && !tex_name.starts_with('<') {
            material.base_color_map = Some(tex_name);
        }
        closure.report.defaulted("roughness 0.8");
        closure.report.defaulted("metallic 0.0");
        closure.materials.push(Some(material));
        closure.textures.push(resolved);
    }
}

fn resolve_texture(
    name: &str,
    pkg: &Package,
    data: &[u8],
    extra: &[(&Package, &[u8])],
) -> Option<IrTexture> {
    if name.starts_with('<') {
        return None;
    }
    let packages = std::iter::once((pkg, data)).chain(extra.iter().copied());
    for (p, bytes) in packages {
        if let Ok(t) = p.texture_by_name(name, bytes) {
            return Some(t);
        }
        // A ScriptedTexture (UT99 ammo counters) is drawn at run time over its
        // SourceTexture; export that background.
        if let Some(source) = scripted_source(p, bytes, name) {
            if let Ok(t) = p.texture_by_name(&source, bytes) {
                return Some(t);
            }
        }
    }
    None
}

/// The `SourceTexture` of the `ScriptedTexture` export `name`, if it is one.
fn scripted_source(pkg: &Package, data: &[u8], name: &str) -> Option<String> {
    use crate::assets::common::{export_reader, read_property_list_ue12, skip_state_frame};
    let export = pkg.exports.iter().find(|e| {
        e.object_name.eq_ignore_ascii_case(name) && export_class_name(pkg, e) == "ScriptedTexture"
    })?;
    let mut r = export_reader(pkg, export, data).ok()?;
    skip_state_frame(&mut r, export).ok()?;
    let props = read_property_list_ue12(&mut r, pkg).ok()?;
    let source = props
        .iter()
        .find(|p| p.name == "SourceTexture")?
        .as_object()
        .filter(|o| !o.is_null())?;
    Some(object_name(pkg, source))
}

/// Load an Unreal II Golem `.gem` (`LGEM`) character/weapon/creature closure:
/// mesh, skeleton, animations (from `source_path`, `extra_gems`, or bounded
/// companion `*Anims.gem` discovery), and resolved `.utx` slot textures.
pub fn load_golem_closure(
    source_path: &std::path::Path,
    data: &[u8],
    asset_name: Option<&str>,
    extra_gems: &[(&std::path::Path, &[u8])],
    skin_packages: &[(&Package, &[u8])],
    search_dirs: &[std::path::PathBuf],
) -> Result<CharacterClosure> {
    use crate::assets::golem::{self, GolemCharacterData, GolemFile};

    let abs_source = std::fs::canonicalize(source_path).unwrap_or_else(|_| {
        if source_path.is_relative() {
            std::env::current_dir()
                .map(|cwd| cwd.join(source_path))
                .unwrap_or_else(|_| source_path.to_path_buf())
        } else {
            source_path.to_path_buf()
        }
    });

    let primary = GolemFile::parse(data)?;
    let explicit_bytes: Vec<&[u8]> = extra_gems.iter().map(|(_, b)| *b).collect();
    let mut parsed_extra: Vec<GolemFile<'_>> = Vec::with_capacity(explicit_bytes.len());
    for bytes in &explicit_bytes {
        parsed_extra.push(GolemFile::parse(bytes)?);
    }

    // Bounded companion animation/hierarchy/geometry discovery when `primary` has
    // unsatisfied imports or no local animations.
    let has_local_anims = primary
        .objects
        .iter()
        .any(|o| o.class_name == "GemBoneFrames");
    let imported_scripts = primary.imported_by_class("GemScripts");
    let mut missing_objects: Vec<(String, String)> = Vec::new();
    for class_name in [
        "GemVertices",
        "GemTriangles",
        "GemBonePoints",
        "GemTexUVFrames",
        "GemMaterials",
        "GemBoneHierarchy",
    ] {
        for name in primary.imported_by_class(class_name) {
            let already_provided = parsed_extra.iter().any(|gf| {
                gf.objects.iter().any(|o| {
                    o.name.eq_ignore_ascii_case(&name)
                        && o.class_name.eq_ignore_ascii_case(class_name)
                })
            });
            if !already_provided {
                missing_objects.push((name, class_name.to_string()));
            }
        }
    }

    let need_anims = !has_local_anims && parsed_extra.is_empty() && !imported_scripts.is_empty();
    let mut companion_buffers: Vec<Vec<u8>> = Vec::new();
    if need_anims || !missing_objects.is_empty() {
        companion_buffers = discover_golem_companions(
            &abs_source,
            if need_anims { &imported_scripts } else { &[] },
            &missing_objects,
        );
    }
    let mut companion_parsed: Vec<GolemFile<'_>> =
        Vec::with_capacity(parsed_extra.len() + companion_buffers.len());
    for buf in &companion_buffers {
        if let Ok(gf) = GolemFile::parse(buf) {
            companion_parsed.push(gf);
        }
    }
    let mut extra_refs: Vec<&GolemFile<'_>> = Vec::new();
    extra_refs.extend(parsed_extra.iter());
    extra_refs.extend(companion_parsed.iter());

    let GolemCharacterData {
        character,
        material_slots,
        skeleton_warning,
        static_mesh_attachments,
        bone_bind_world_pos,
        ..
    } = golem::read_golem_character(&primary, asset_name, &extra_refs)?;

    let source = CharacterSource::Unreal2Golem {
        path: abs_source.display().to_string(),
        blueprint: Some(character.name.clone()),
    };
    let mut closure = CharacterClosure::new(source, character);
    if let Some(warn) = skeleton_warning {
        closure.report.defaulted(warn);
    }
    closure.manifest.entries.push(ClosureManifestEntry {
        source_name: closure.character.name.clone(),
        source_class: "GemBlueprint".into(),
        required: true,
        target_name: Some(closure.character.name.clone()),
        status: "resolved".into(),
    });
    if !closure.character.animations.is_empty() {
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: closure
                .character
                .animations
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_else(|| "GemBoneFrames".into()),
            source_class: "GemBoneFrames".into(),
            required: false,
            target_name: None,
            status: format!(
                "resolved ({} sequences)",
                closure.character.animations.len()
            ),
        });
    }

    let golem_dirs = g_collect_golem_dirs(&abs_source, search_dirs);
    resolve_golem_slots(
        &mut closure,
        &abs_source,
        &material_slots,
        skin_packages,
        &golem_dirs,
    );
    if !static_mesh_attachments.is_empty() {
        attach_golem_static_meshes(
            &mut closure,
            &static_mesh_attachments,
            &bone_bind_world_pos,
            &golem_dirs,
        );
    }
    Ok(closure)
}

fn g_collect_golem_dirs(
    abs_source: &std::path::Path,
    search_dirs: &[std::path::PathBuf],
) -> Vec<std::path::PathBuf> {
    let mut dirs = search_dirs.to_vec();
    let mut cur = abs_source.parent();
    for _ in 0..5 {
        let Some(dir) = cur else { break };
        for sub in ["StaticMeshes", "staticmeshes", "textures", "Textures"] {
            let cand = dir.join(sub);
            if cand.is_dir() && !dirs.contains(&cand) {
                dirs.push(cand);
            }
        }
        cur = dir.parent();
    }
    dirs
}

fn discover_golem_companions(
    source_path: &std::path::Path,
    imported_scripts: &[String],
    imported_objects: &[(String, String)],
) -> Vec<Vec<u8>> {
    use crate::assets::golem::GolemFile;

    let Some(parent) = source_path.parent() else {
        return Vec::new();
    };
    let mut dirs = vec![parent.to_path_buf()];
    if let Some(grand) = parent.parent() {
        dirs.push(grand.join("Biped"));
        dirs.push(grand.to_path_buf());
        // Cross-category siblings under Meshes/{Characters,Creatures,Weapons,Decorations}
        // when an imported object name prefix matches a sibling subfolder (e.g. KaiTransformation -> Creatures/Tosc).
        if let Some(meshes_root) = grand.parent() {
            for cat in ["Creatures", "Characters", "Decorations", "Weapons"] {
                let cat_dir = meshes_root.join(cat);
                if let Ok(subs) = std::fs::read_dir(&cat_dir) {
                    for sub in subs.flatten() {
                        let sp = sub.path();
                        if !sp.is_dir() || dirs.contains(&sp) {
                            continue;
                        }
                        let sub_low = sub.file_name().to_string_lossy().to_ascii_lowercase();
                        let matches_import = !sub_low.is_empty()
                            && imported_objects
                                .iter()
                                .any(|(n, _)| n.to_ascii_lowercase().starts_with(&sub_low));
                        if matches_import {
                            dirs.push(sp);
                        }
                    }
                }
            }
        }
    }

    let mut candidates = Vec::new();
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == source_path || !path.is_file() {
                continue;
            }
            if !path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gem"))
            {
                continue;
            }
            if !candidates.contains(&path) {
                candidates.push(path);
            }
        }
    }

    // Rank candidates matching imported object prefixes or script names first.
    candidates.sort_by_key(|p| {
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let exact_obj = !stem.is_empty()
            && imported_objects
                .iter()
                .any(|(n, _)| n.to_ascii_lowercase().starts_with(&stem));
        let exact_script = !stem.is_empty()
            && imported_scripts.iter().any(|s| {
                let sl = s.to_ascii_lowercase();
                !sl.is_empty() && (sl.starts_with(&stem) || stem.contains(&sl))
            });
        let anim_like = stem.contains("anim");
        let rank = if exact_obj {
            0u8
        } else if exact_script {
            1
        } else if anim_like {
            2
        } else {
            3
        };
        (rank, stem)
    });
    candidates.truncate(32);

    let mut remaining_objs: Vec<(String, String)> = imported_objects.to_vec();
    let mut found_anim = imported_scripts.is_empty();
    let mut out = Vec::new();
    for path in candidates {
        if remaining_objs.is_empty() && found_anim {
            break;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let Ok(gf) = GolemFile::parse(&bytes) else {
            continue;
        };
        let provides_obj = remaining_objs.iter().any(|(name, cls)| {
            gf.objects.iter().any(|o| {
                o.name.eq_ignore_ascii_case(name) && o.class_name.eq_ignore_ascii_case(cls)
            })
        });
        let provides_script = !imported_scripts.is_empty()
            && gf.objects.iter().any(|o| {
                o.class_name == "GemScripts"
                    && imported_scripts
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(&o.name))
            })
            && gf.objects.iter().any(|o| o.class_name == "GemBoneFrames");
        if provides_obj || provides_script {
            if provides_obj {
                remaining_objs.retain(|(name, cls)| {
                    !gf.objects.iter().any(|o| {
                        o.name.eq_ignore_ascii_case(name) && o.class_name.eq_ignore_ascii_case(cls)
                    })
                });
            }
            if provides_script {
                found_anim = true;
            }
            out.push(bytes);
        }
    }
    out
}

fn resolve_golem_slots(
    closure: &mut CharacterClosure,
    source_path: &std::path::Path,
    material_slots: &[crate::assets::golem::GolemMaterialSlot],
    skin_packages: &[(&Package, &[u8])],
    search_dirs: &[std::path::PathBuf],
) {
    use crate::convert::map::{resolve_package_object_material, PackageSearch};

    let mut dirs = search_dirs.to_vec();
    let mut cur = source_path.parent();
    for _ in 0..5 {
        let Some(dir) = cur else { break };
        for sub in ["textures", "Textures"] {
            let cand = dir.join(sub);
            if cand.is_dir() && !dirs.contains(&cand) {
                dirs.push(cand);
            }
        }
        cur = dir.parent();
    }

    let mut search = PackageSearch::new(dirs);
    // Inspect only the file name and up to 2 immediate parent directories so user
    // home folder names do not skew preferred category package selection.
    let local_scope: String = source_path
        .components()
        .rev()
        .take(3)
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("/");
    let preferred_pkg = if local_scope.contains("weapon") {
        "GlmWeaponsT"
    } else if local_scope.contains("creature") {
        "GlmCreaturesT"
    } else if local_scope.contains("decoration") {
        "GlmDecorationsT"
    } else if local_scope.contains("projectile") {
        "GlmProjectilesT"
    } else {
        "GlmCharactersT"
    };
    let fallback_pkgs = [
        preferred_pkg,
        "MattT",
        "GlmCharactersT",
        "GlmCreaturesT",
        "GlmWeaponsT",
        "GlmDecorationsT",
        "GlmProjectilesT",
        "CharacterFXT",
        "WeaponFXT",
        "XMPT",
        "JamesT",
        "GrantT",
        "GraysonT",
        "MalekythT",
        "ScottT",
        "TedT",
        "ryanT",
    ];

    let slot_count = closure.character.mesh.materials.len();
    closure.textures = Vec::with_capacity(slot_count);
    closure.materials = Vec::with_capacity(slot_count);
    type GolemSlotEntry = Option<(IrTexture, Option<IrMaterial>)>;
    let mut tex_cache: std::collections::HashMap<(Option<String>, String), GolemSlotEntry> =
        std::collections::HashMap::new();

    for (i, slot) in closure.character.mesh.materials.iter().enumerate() {
        let meta = material_slots.get(i);
        let mat_path = meta.and_then(|m| m.material_path.as_deref());
        let tex_name = meta.and_then(|m| m.texture_name.as_deref());

        let cache_key = (
            mat_path.map(str::to_ascii_lowercase),
            tex_name.unwrap_or("").to_ascii_lowercase(),
        );
        let entry = if let Some(cached) = tex_cache.get(&cache_key) {
            cached.clone()
        } else {
            let mut found: Option<(IrTexture, Option<IrMaterial>)> = None;
            // Let explicit `--skins` `.utx` packages override stock textures/materials.
            if !skin_packages.is_empty() {
                if let Some(tname) = tex_name {
                    for &(p, bytes) in skin_packages {
                        if let Ok(t) = p.texture_by_name(tname, bytes) {
                            found = Some((t, None));
                            break;
                        }
                    }
                }
                if found.is_none() {
                    if let Some(obj_name) = mat_path.and_then(|f| f.split('.').next_back()) {
                        for &(p, bytes) in skin_packages {
                            if let Ok(t) = p.texture_by_name(obj_name, bytes) {
                                found = Some((t, None));
                                break;
                            }
                        }
                    }
                }
            }
            if found.is_none() {
                if let Some(full) = mat_path {
                    let parts: Vec<&str> = full.split('.').collect();
                    if parts.len() >= 2 {
                        let pkg_name = parts[0];
                        let obj_name = parts[parts.len() - 1];
                        let group_name = (parts.len() >= 3).then_some(parts[parts.len() - 2]);
                        if let Some(res) = resolve_package_object_material(
                            pkg_name,
                            group_name,
                            obj_name,
                            &mut search,
                        ) {
                            if let Some(tex) = res.diffuse.or(res.emissive) {
                                found = Some((tex, Some(res.material)));
                            }
                        }
                    }
                }
            }
            if found.is_none() {
                if let Some(tname) = tex_name {
                    let mut fallback_tried_preferred = false;
                    for pkg_name in fallback_pkgs {
                        if pkg_name == preferred_pkg && !fallback_tried_preferred {
                            fallback_tried_preferred = true;
                        } else if pkg_name == preferred_pkg {
                            continue;
                        }
                        if let Some(res) =
                            resolve_package_object_material(pkg_name, None, tname, &mut search)
                        {
                            if let Some(tex) = res.diffuse.or(res.emissive) {
                                found = Some((tex, Some(res.material)));
                                break;
                            }
                        }
                    }
                }
            }
            tex_cache.insert(cache_key, found.clone());
            found
        };

        let (resolved, mat_override) = match entry {
            Some((tex, mat)) => (Some(tex), mat),
            None => (None, None),
        };
        let label = mat_path
            .or(tex_name)
            .or_else(|| meta.map(|m| m.slot_name.as_str()))
            .unwrap_or("Untextured")
            .to_string();
        let status = if resolved.is_some() {
            "resolved"
        } else {
            "unresolved"
        };
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: label.clone(),
            source_class: "Texture".into(),
            required: false,
            target_name: resolved.as_ref().map(|t| t.name.clone()),
            status: status.into(),
        });
        let material = match mat_override {
            Some(mut m) => {
                m.name = format!("slot_{i}_{label}");
                m
            }
            None => translate_legacy_to_pbr(
                &format!("slot_{i}_{label}"),
                resolved.clone(),
                None,
                None,
                slot.poly_flags,
                false,
            ),
        };
        closure.materials.push(Some(material));
        closure.textures.push(resolved);
    }
}

/// Resolve Unreal II `AttachStaticMesh` parts (`.usx` `StaticMesh` objects) onto
/// their target skeleton bones. Replace dummy `<=3`-vertex placeholder rigs cleanly
/// once at least one static-mesh part attaches successfully.
fn attach_golem_static_meshes(
    closure: &mut CharacterClosure,
    attachments: &[crate::assets::golem::GolemStaticMeshAttachment],
    bone_bind_world_pos: &[[f32; 3]],
    search_dirs: &[std::path::PathBuf],
) {
    use crate::convert::map::{load_static_mesh, PackageSearch};
    use crate::ir::{IrInfluence, IrMeshMaterial, IrMeshSection, IrVertex};

    let mut search = PackageSearch::new(search_dirs.to_vec());
    let mut usx_cache: std::collections::HashMap<String, Option<(Package, Vec<u8>)>> =
        std::collections::HashMap::new();

    let is_dummy =
        closure.character.mesh.vertices.len() <= 3 && closure.character.mesh.indices.len() <= 3;
    let fallback_slot = closure
        .textures
        .iter()
        .position(Option::is_some)
        .map(|i| i as i32);

    let mut new_verts: Vec<IrVertex> = Vec::new();
    let mut new_indices: Vec<u32> = Vec::new();
    let mut new_sections: Vec<IrMeshSection> = Vec::new();
    let base_vertex = if is_dummy {
        0u32
    } else {
        closure.character.mesh.vertices.len() as u32
    };
    let base_index = if is_dummy {
        0u32
    } else {
        closure.character.mesh.indices.len() as u32
    };
    let mut attached_count = 0usize;

    for att in attachments {
        let mut parts = att.static_mesh_path.split('.');
        let Some(pkg_name) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(mesh_name) = att
            .static_mesh_path
            .rsplit('.')
            .next()
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let key = pkg_name.to_ascii_lowercase();
        if !usx_cache.contains_key(&key) {
            let loaded = search.take(pkg_name);
            usx_cache.insert(key.clone(), loaded);
        }
        let Some(Some((ref usx_pkg, ref usx_data))) = usx_cache.get(&key) else {
            closure.manifest.entries.push(ClosureManifestEntry {
                source_name: att.static_mesh_path.clone(),
                source_class: "StaticMesh".into(),
                required: false,
                target_name: None,
                status: "unresolved (package not found)".into(),
            });
            continue;
        };
        let Ok(sm) = load_static_mesh(usx_pkg, usx_data, mesh_name, &mut search) else {
            closure.manifest.entries.push(ClosureManifestEntry {
                source_name: att.static_mesh_path.clone(),
                source_class: "StaticMesh".into(),
                required: false,
                target_name: None,
                status: "unresolved (mesh not found)".into(),
            });
            continue;
        };
        if sm.mesh.vertices.is_empty() || sm.mesh.indices.is_empty() {
            continue;
        }

        let bone_idx = match closure
            .character
            .skeleton
            .bones
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(&att.node_name))
        {
            Some(i) => i,
            None => {
                closure.report.defaulted(format!(
                    "attachment bone `{}` not found for `{}`; bound to root bone",
                    att.node_name, att.static_mesh_path
                ));
                0
            }
        };
        let bp = bone_bind_world_pos
            .get(bone_idx)
            .copied()
            .unwrap_or([0.0, 0.0, 0.0]);
        let infl = vec![IrInfluence {
            bone: bone_idx as u32,
            weight: 1.0,
        }];

        let v_offset = base_vertex + new_verts.len() as u32;
        for v in &sm.mesh.vertices {
            // StaticMesh (+X forward, +Y right, +Z up) -> Golem facing (+Y forward, -X right, +Z up).
            new_verts.push(IrVertex {
                position: [
                    bp[0] - v.position[1],
                    bp[1] + v.position[0],
                    bp[2] + v.position[2],
                ],
                normal: [-v.normal[1], v.normal[0], v.normal[2]],
                uv: v.uv,
                influences: infl.clone(),
            });
        }

        let i_offset = base_index + new_indices.len() as u32;
        new_indices.extend(sm.mesh.indices.iter().map(|&idx| v_offset + idx));

        // Map StaticMesh sections onto resolved `.usx` textures or fall back to the
        // `.gem` blueprint's resolved primary texture slot.
        let mut slot_remap: Vec<i32> = Vec::with_capacity(sm.textures.len().max(1));
        for si in 0..sm.textures.len().max(1) {
            let tex = sm.textures.get(si).and_then(|t| t.clone());
            if let Some(t) = tex {
                let new_slot = closure.textures.len();
                let mat_name = sm
                    .materials
                    .get(si)
                    .and_then(|m| m.as_ref())
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| format!("attach_{new_slot}_{mesh_name}"));
                let mat = translate_legacy_to_pbr(&mat_name, Some(t.clone()), None, None, 0, false);
                closure.textures.push(Some(t));
                closure.materials.push(Some(mat));
                closure.character.mesh.materials.push(IrMeshMaterial {
                    poly_flags: 0,
                    texture_ref: 0,
                    skin_index: new_slot as i32,
                });
                slot_remap.push(new_slot as i32);
            } else if let Some(fb) = fallback_slot {
                slot_remap.push(fb);
            } else {
                let new_slot = closure.textures.len();
                let mat = translate_legacy_to_pbr(
                    &format!("attach_{new_slot}_{mesh_name}"),
                    None,
                    None,
                    None,
                    0,
                    false,
                );
                closure.textures.push(None);
                closure.materials.push(Some(mat));
                closure.character.mesh.materials.push(IrMeshMaterial {
                    poly_flags: 0,
                    texture_ref: 0,
                    skin_index: new_slot as i32,
                });
                slot_remap.push(new_slot as i32);
            }
        }

        if sm.mesh.sections.is_empty() {
            new_sections.push(IrMeshSection {
                material_index: slot_remap.first().copied().unwrap_or(0),
                first_index: i_offset,
                index_count: sm.mesh.indices.len() as u32,
            });
        } else {
            for sec in &sm.mesh.sections {
                let mapped = usize::try_from(sec.material_index)
                    .ok()
                    .and_then(|i| slot_remap.get(i).copied())
                    .unwrap_or_else(|| slot_remap.first().copied().unwrap_or(0));
                new_sections.push(IrMeshSection {
                    material_index: mapped,
                    first_index: i_offset + sec.first_index,
                    index_count: sec.index_count,
                });
            }
        }

        attached_count += 1;
        closure.manifest.entries.push(ClosureManifestEntry {
            source_name: att.static_mesh_path.clone(),
            source_class: "StaticMesh".into(),
            required: false,
            target_name: Some(att.node_name.clone()),
            status: "resolved".into(),
        });
    }

    if attached_count > 0 {
        if is_dummy {
            closure.character.mesh.vertices = new_verts;
            closure.character.mesh.indices = new_indices;
            closure.character.mesh.sections = new_sections;
        } else {
            closure.character.mesh.vertices.extend(new_verts);
            closure.character.mesh.indices.extend(new_indices);
            closure.character.mesh.sections.extend(new_sections);
        }
        closure.character.sync_mesh_skeleton();
    }
}
