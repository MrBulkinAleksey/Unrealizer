//! Cooked UE4/UE5 `Material` and `MaterialInstanceConstant` resolution.
//!
//! Resolves material parameter chains (`Parent` -> parent `MaterialInstance*` ->
//! base `Material`), extracts PBR scalar/vector/blend overrides, locates texture
//! packages (parameter arrays, `CachedExpressionData`, sibling material
//! expression exports, and `Texture2D` imports), and decodes diffuse + normal
//! maps into IR for glTF export.

use std::collections::{HashMap, HashSet};

use super::props::{Ctx, Prop, Props};
use super::texture::read_texture;
use crate::archive::LoadedPackage;
use crate::assets::common::export_class_name;
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::material::{BlendMode, IrMaterial};
use crate::ir::{IrSkeletalMesh, IrTexture};
use crate::package::{ExportEntry, ObjectRef, Package};

const MAX_PARENT_DEPTH: usize = 16;

#[derive(Debug, Clone)]
pub struct ResolvedMaterial {
    pub material: IrMaterial,
    pub diffuse_package: Option<String>,
    pub normal_package: Option<String>,
    pub roughness_package: Option<String>,
    pub emissive_package: Option<String>,
    pub mask_package: Option<String>,
    pub(crate) diffuse_object: Option<String>,
    pub(crate) normal_object: Option<String>,
}

#[derive(Debug, Default)]
pub struct ResolvedMeshMaterials {
    pub materials: Vec<IrMaterial>,
    pub diffuse_textures: Vec<Option<IrTexture>>,
    pub normal_textures: Vec<Option<IrTexture>>,
    pub warnings: Vec<String>,
}

/// Shared cache across meshes in a map or batch export so repeated material
/// instances and `Texture2D` assets are loaded and BC-decoded only once.
#[derive(Default)]
pub struct MaterialCache {
    materials: HashMap<(String, String), ResolvedMaterial>,
    diffuse_textures: HashMap<(String, String), Option<IrTexture>>,
    normal_textures: HashMap<(String, String), Option<IrTexture>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TexRole {
    Diffuse,
    Normal,
    Roughness,
    Metallic,
    PackedOrm,
    Emissive,
    Mask,
    Unknown,
}

#[derive(Debug, Clone)]
struct TexCandidate {
    package: String,
    object: String,
    param_name: Option<String>,
    role_hint: Option<TexRole>,
}

/// Resolves an `ObjectRef` to `(package_path, object_name)`:
/// - `Import(i)` walks the outer chain to its root `/Game/...` or `/Engine/...`
///   `Package` import and returns `(outer_package_path, imp.object_name)`.
/// - `Export(i)` returns `("", export.object_name)`.
pub fn resolve_object_package_path(pkg: &Package, obj: ObjectRef) -> Option<(String, String)> {
    match obj {
        ObjectRef::Null => None,
        ObjectRef::Export(i) => pkg
            .exports
            .get(i as usize)
            .map(|e| (String::new(), e.object_name.clone())),
        ObjectRef::Import(i) => {
            let imp = pkg.imports.get(i as usize)?;
            let mut outer = imp.outer;
            let mut top = None;
            for _ in 0..MAX_PARENT_DEPTH {
                match outer {
                    ObjectRef::Import(o) => {
                        let e = pkg.imports.get(o as usize)?;
                        top = Some(e.object_name.clone());
                        outer = e.outer;
                    }
                    _ => break,
                }
            }
            Some((top?, imp.object_name.clone()))
        }
    }
}

/// Reads and resolves one `Material` or `MaterialInstance*` export, walking its
/// `Parent` chain up to [`MAX_PARENT_DEPTH`] hops with cycle detection.
pub fn read_material<F>(
    loaded: &LoadedPackage,
    export_name: Option<&str>,
    load_pkg: &mut F,
) -> Result<ResolvedMaterial>
where
    F: FnMut(&str) -> Result<LoadedPackage>,
{
    let mut visited: HashSet<(String, String)> = HashSet::new();
    let mut chain: Vec<(String, Props, Vec<TexCandidate>, bool)> = Vec::new();
    let mut owned_packages: Vec<LoadedPackage> = Vec::new();

    // First hop uses the caller's `&LoadedPackage`; parents are owned in `owned_packages`.
    let mut current_name = export_name.map(str::to_string);
    let mut next_parent: Option<(String, String)> = None;
    let mut parent_warning: Option<String> = None;

    for depth in 0..MAX_PARENT_DEPTH {
        let pkg_ref: &LoadedPackage = if depth == 0 {
            loaded
        } else {
            let (pkg_path, obj_name) = next_parent.take().unwrap();
            let key = (pkg_path.to_ascii_lowercase(), obj_name.to_ascii_lowercase());
            if !visited.insert(key) {
                break;
            }
            if pkg_path.is_empty() {
                current_name = Some(obj_name);
                owned_packages.last().unwrap_or(loaded)
            } else {
                match load_pkg(&pkg_path) {
                    Ok(p) => {
                        current_name = Some(obj_name);
                        owned_packages.push(p);
                        owned_packages.last().unwrap()
                    }
                    Err(e) => {
                        parent_warning = Some(format!("parent material {pkg_path}: {e}"));
                        break;
                    }
                }
            }
        };

        let export = match find_material_export(&pkg_ref.package, current_name.as_deref()) {
            Ok(e) => e,
            Err(e) => {
                if depth == 0 {
                    return Err(e);
                }
                parent_warning = Some(format!("parent export: {e}"));
                break;
            }
        };
        if depth == 0 {
            let normalized = pkg_ref
                .path
                .strip_suffix(".uasset")
                .or_else(|| pkg_ref.path.strip_suffix(".umap"))
                .unwrap_or(&pkg_ref.path);
            visited.insert((
                normalized.to_ascii_lowercase(),
                export.object_name.to_ascii_lowercase(),
            ));
        }

        let class = export_class_name(&pkg_ref.package, export);
        let props = read_export_props(pkg_ref, export, &class).unwrap_or_default();
        let is_base = !class.contains("Instance");

        let mut candidates = collect_instance_textures(&pkg_ref.package, &props);
        if is_base {
            candidates.extend(collect_base_material_textures(pkg_ref, export, &props));
        }
        let parent_ref = props
            .get("Parent")
            .and_then(Prop::as_object)
            .map(ObjectRef::from_raw)
            .and_then(|r| resolve_object_package_path(&pkg_ref.package, r));

        chain.push((export.object_name.clone(), props, candidates, is_base));

        match parent_ref {
            Some((p_pkg, p_obj)) => {
                next_parent = Some((p_pkg, p_obj));
            }
            None => break,
        }
    }

    let root_name = chain
        .first()
        .map(|(n, _, _, _)| n.clone())
        .unwrap_or_else(|| "Material".to_string());
    let mut mat = IrMaterial::new(root_name.clone());
    mat.source_name = root_name;
    if let Some(w) = parent_warning {
        mat.note(&w);
    }
    let mut out = ResolvedMaterial {
        material: mat,
        diffuse_package: None,
        normal_package: None,
        roughness_package: None,
        emissive_package: None,
        mask_package: None,
        diffuse_object: None,
        normal_object: None,
    };

    // Apply scalar/vector/blend settings parent-first so child overrides win.
    for (_name, props, _candidates, is_base) in chain.iter().rev() {
        apply_blend_and_two_sided(&mut out.material, props, *is_base);
        apply_scalar_and_vector_params(&mut out.material, props);
    }

    // Build parameter-name -> role map from base Material wiring so instance overrides
    // with custom parameter names (e.g. "BaseTexture", "Layer1") map to the right slot.
    let mut base_param_roles: HashMap<String, TexRole> = HashMap::new();
    for (_name, _props, candidates, _is_base) in chain.iter().rev() {
        for cand in candidates {
            if let (Some(pname), Some(hint)) = (&cand.param_name, cand.role_hint) {
                base_param_roles.insert(pname.to_ascii_lowercase(), hint);
            }
        }
    }

    // Apply texture candidates child-first because `assign_role` keeps the first match.
    let mut fallback_candidates: Vec<(TexCandidate, usize)> = Vec::new();
    for (depth, (_name, _props, candidates, _is_base)) in chain.iter().enumerate() {
        for cand in candidates {
            let role = cand
                .role_hint
                .or_else(|| {
                    cand.param_name
                        .as_deref()
                        .and_then(|n| base_param_roles.get(&n.to_ascii_lowercase()).copied())
                })
                .unwrap_or_else(|| classify_texture_role(cand.param_name.as_deref(), &cand.object));
            assign_role(&mut out, cand, role);
            if role == TexRole::Unknown {
                fallback_candidates.push((cand.clone(), depth));
            }
        }
    }

    if out.diffuse_package.is_none() {
        // Fallback: closest non-engine texture candidate that doesn't look like utility noise.
        if let Some((cand, _)) = fallback_candidates
            .iter()
            .filter(|(c, _)| !is_utility_texture(&c.package, &c.object))
            .min_by_key(|(_, depth)| *depth)
            .or_else(|| fallback_candidates.first())
        {
            assign_role(&mut out, cand, TexRole::Diffuse);
        }
    }

    if let Some(name) = out
        .diffuse_object
        .clone()
        .or_else(|| out.diffuse_package.as_deref().map(package_stem))
    {
        out.material.base_color_map = Some(name);
    } else {
        out.material.note("no diffuse texture resolved");
    }
    if let Some(name) = out
        .normal_object
        .clone()
        .or_else(|| out.normal_package.as_deref().map(package_stem))
    {
        out.material.normal_map = Some(name);
    }

    Ok(out)
}

/// Resolves every material slot on `mesh` against `mesh_pkg` and `load_pkg`,
/// decoding diffuse and normal `Texture2D` assets into `IrTexture`.
pub fn resolve_mesh_materials<F>(
    mesh_pkg: &LoadedPackage,
    mesh: &IrSkeletalMesh,
    load_pkg: &mut F,
) -> ResolvedMeshMaterials
where
    F: FnMut(&str) -> Result<LoadedPackage>,
{
    let mut cache = MaterialCache::default();
    resolve_mesh_materials_cached(mesh_pkg, mesh, &mut cache, load_pkg)
}

/// Same as [`resolve_mesh_materials`], reusing `cache` across multiple meshes.
pub fn resolve_mesh_materials_cached<F>(
    mesh_pkg: &LoadedPackage,
    mesh: &IrSkeletalMesh,
    cache: &mut MaterialCache,
    load_pkg: &mut F,
) -> ResolvedMeshMaterials
where
    F: FnMut(&str) -> Result<LoadedPackage>,
{
    let mut out = ResolvedMeshMaterials {
        materials: Vec::with_capacity(mesh.materials.len()),
        diffuse_textures: Vec::with_capacity(mesh.materials.len()),
        normal_textures: Vec::with_capacity(mesh.materials.len()),
        warnings: Vec::new(),
    };

    for (slot_idx, slot) in mesh.materials.iter().enumerate() {
        let obj_ref = ObjectRef::from_raw(slot.texture_ref);
        let Some((mat_pkg_path, mat_obj_name)) =
            resolve_object_package_path(&mesh_pkg.package, obj_ref)
        else {
            out.materials.push(default_slot_material(slot_idx));
            out.diffuse_textures.push(None);
            out.normal_textures.push(None);
            continue;
        };

        let mat_key = (
            if mat_pkg_path.is_empty() {
                mesh_pkg.path.to_ascii_lowercase()
            } else {
                mat_pkg_path.to_ascii_lowercase()
            },
            mat_obj_name.to_ascii_lowercase(),
        );
        let resolved = if let Some(cached) = cache.materials.get(&mat_key) {
            cached.clone()
        } else {
            let loaded_mat = if mat_pkg_path.is_empty() {
                read_material(mesh_pkg, Some(&mat_obj_name), load_pkg)
            } else {
                match load_pkg(&mat_pkg_path) {
                    Ok(p) => read_material(&p, Some(&mat_obj_name), load_pkg),
                    Err(e) => Err(e),
                }
            };
            match loaded_mat {
                Ok(rm) => {
                    cache.materials.insert(mat_key, rm.clone());
                    rm
                }
                Err(e) => {
                    out.warnings
                        .push(format!("slot {slot_idx} ({mat_obj_name}): {e}"));
                    let mut fallback = IrMaterial::new(mat_obj_name);
                    fallback.note("material could not be loaded");
                    out.materials.push(fallback);
                    out.diffuse_textures.push(None);
                    out.normal_textures.push(None);
                    continue;
                }
            }
        };

        let mut ir_mat = resolved.material.clone();
        let diff_tex = load_decoded_texture(
            resolved.diffuse_package.as_deref(),
            resolved.diffuse_object.as_deref(),
            &mut cache.diffuse_textures,
            load_pkg,
            &mut out.warnings,
            false,
        );
        if let Some(t) = &diff_tex {
            ir_mat.base_color_map = Some(t.name.clone());
        } else if resolved.diffuse_package.is_some() {
            ir_mat.base_color_map = None;
        }

        let norm_tex = load_decoded_texture(
            resolved.normal_package.as_deref(),
            resolved.normal_object.as_deref(),
            &mut cache.normal_textures,
            load_pkg,
            &mut out.warnings,
            true,
        );
        if let Some(t) = &norm_tex {
            ir_mat.normal_map = Some(t.name.clone());
        } else if resolved.normal_package.is_some() {
            ir_mat.normal_map = None;
        }

        out.materials.push(ir_mat);
        out.diffuse_textures.push(diff_tex);
        out.normal_textures.push(norm_tex);
    }
    out
}

fn load_decoded_texture<F>(
    pkg_path: Option<&str>,
    obj_name: Option<&str>,
    cache: &mut HashMap<(String, String), Option<IrTexture>>,
    load_pkg: &mut F,
    warnings: &mut Vec<String>,
    as_gltf_normal: bool,
) -> Option<IrTexture>
where
    F: FnMut(&str) -> Result<LoadedPackage>,
{
    let pkg_path = pkg_path?;
    if pkg_path.is_empty() {
        return None;
    }
    let key = (
        pkg_path.to_ascii_lowercase(),
        obj_name.unwrap_or("").to_ascii_lowercase(),
    );
    if let Some(t) = cache.get(&key) {
        return t.clone();
    }
    let loaded = match load_pkg(pkg_path) {
        Ok(p) => p,
        Err(e) => {
            warnings.push(format!("texture {pkg_path}: {e}"));
            cache.insert(key, None);
            return None;
        }
    };
    let export = find_texture_export(&loaded.package, obj_name);
    let Some(export) = export else {
        warnings.push(format!("texture {pkg_path}: no Texture2D export"));
        cache.insert(key, None);
        return None;
    };
    match read_texture(
        &loaded.package,
        export,
        &loaded.data,
        loaded.bulk.as_deref(),
    ) {
        Ok(tex) => {
            let final_tex = if as_gltf_normal {
                tex.to_gltf_normal().unwrap_or(tex)
            } else {
                tex
            };
            cache.insert(key, Some(final_tex.clone()));
            Some(final_tex)
        }
        Err(e) => {
            warnings.push(format!("texture {pkg_path} ({}): {e}", export.object_name));
            cache.insert(key, None);
            None
        }
    }
}

fn find_texture_export<'a>(pkg: &'a Package, name: Option<&str>) -> Option<&'a ExportEntry> {
    if let Some(n) = name {
        if let Some(e) = pkg.exports.iter().find(|e| {
            e.object_name.eq_ignore_ascii_case(n) && export_class_name(pkg, e) == "Texture2D"
        }) {
            return Some(e);
        }
    }
    pkg.exports
        .iter()
        .find(|e| export_class_name(pkg, e) == "Texture2D")
}

fn find_material_export<'a>(pkg: &'a Package, name: Option<&str>) -> Result<&'a ExportEntry> {
    let is_mat = |e: &ExportEntry| {
        let c = export_class_name(pkg, e);
        c == "Material" || c.starts_with("MaterialInstance")
    };
    if let Some(n) = name {
        if let Some(e) = pkg
            .exports
            .iter()
            .find(|e| e.object_name.eq_ignore_ascii_case(n))
        {
            return Ok(e);
        }
    }
    pkg.exports
        .iter()
        .find(|e| is_mat(e))
        .ok_or_else(|| ParseError::MissingExport {
            name: name.unwrap_or("Material").to_string(),
        })
}

fn read_export_props(loaded: &LoadedPackage, export: &ExportEntry, class: &str) -> Result<Props> {
    let ctx = Ctx::new(&loaded.package)?;
    let off = u64::try_from(export.serial_offset).map_err(|_| ParseError::InvalidData {
        offset: 0,
        message: format!("negative serial offset on {}", export.object_name),
    })?;
    let mut r = BinaryReader::new(&loaded.data);
    r.seek(off);
    ctx.read_object_props(&mut r, class)
}

fn default_slot_material(slot_idx: usize) -> IrMaterial {
    let mut m = IrMaterial::new(format!("Slot{slot_idx}"));
    m.note("unlinked material slot");
    m
}

fn package_stem(path: &str) -> String {
    path.rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .split('.')
        .next()
        .unwrap_or(path)
        .to_string()
}

fn extract_param_name(s: &Props) -> Option<&str> {
    s.get("ParameterInfo")
        .and_then(Prop::as_struct)
        .and_then(|pi| pi.get("Name"))
        .and_then(Prop::as_str)
        .or_else(|| s.get("ParameterName").and_then(Prop::as_str))
}

fn collect_instance_textures(pkg: &Package, props: &Props) -> Vec<TexCandidate> {
    let mut out = Vec::new();
    let Some(arr) = props.get("TextureParameterValues").map(Prop::as_array) else {
        return out;
    };
    for item in arr {
        let Some(s) = item.as_struct() else {
            continue;
        };
        let param_name = extract_param_name(s).map(str::to_string);
        let Some(obj) = s.get("ParameterValue").and_then(Prop::as_object) else {
            continue;
        };
        if let Some((package, object)) = resolve_object_package_path(pkg, ObjectRef::from_raw(obj))
        {
            if !package.is_empty() {
                out.push(TexCandidate {
                    package,
                    object,
                    param_name,
                    role_hint: None,
                });
            }
        }
    }
    out
}

fn collect_base_material_textures(
    loaded: &LoadedPackage,
    mat_export: &ExportEntry,
    mat_props: &Props,
) -> Vec<TexCandidate> {
    let pkg = &loaded.package;
    let mut out = Vec::new();

    // 1. Direct Material input connections (`BaseColor.Expression`, `Normal.Expression`, ...)
    let input_roles = [
        ("BaseColor", TexRole::Diffuse),
        ("DiffuseColor", TexRole::Diffuse),
        ("Normal", TexRole::Normal),
        ("Roughness", TexRole::Roughness),
        ("Metallic", TexRole::Metallic),
        ("EmissiveColor", TexRole::Emissive),
        ("OpacityMask", TexRole::Mask),
        ("Opacity", TexRole::Mask),
    ];
    for (input_name, role) in input_roles {
        if let Some(expr_idx) = mat_props
            .get(input_name)
            .and_then(Prop::as_struct)
            .and_then(|s| s.get("Expression"))
            .and_then(Prop::as_object)
        {
            if let ObjectRef::Export(i) = ObjectRef::from_raw(expr_idx) {
                if let Some(e) = pkg.exports.get(i as usize) {
                    let c = export_class_name(pkg, e);
                    if let Ok(ep) = read_export_props(loaded, e, &c) {
                        if let Some(cand) = texture_from_expression(pkg, &ep, Some(role)) {
                            out.push(cand);
                        }
                    }
                }
            }
        }
    }

    // 2. CachedExpressionData (`Parameters.TextureValues`, `ReferencedTextures`)
    if let Some(cached) = mat_props
        .get("CachedExpressionData")
        .and_then(Prop::as_struct)
    {
        if let Some(params) = cached.get("Parameters").and_then(Prop::as_struct) {
            for item in params
                .get("TextureValues")
                .map(Prop::as_array)
                .unwrap_or(&[])
            {
                if let Some(obj) = item.as_object() {
                    if let Some((package, object)) =
                        resolve_object_package_path(pkg, ObjectRef::from_raw(obj))
                    {
                        if !package.is_empty() {
                            out.push(TexCandidate {
                                package,
                                object,
                                param_name: None,
                                role_hint: None,
                            });
                        }
                    }
                }
            }
        }
        for item in cached
            .get("ReferencedTextures")
            .map(Prop::as_array)
            .unwrap_or(&[])
        {
            if let Some(obj) = item.as_object() {
                if let Some((package, object)) =
                    resolve_object_package_path(pkg, ObjectRef::from_raw(obj))
                {
                    if !package.is_empty() {
                        out.push(TexCandidate {
                            package,
                            object,
                            param_name: None,
                            role_hint: None,
                        });
                    }
                }
            }
        }
    }

    // 3. Sibling expression exports (`MaterialExpressionTextureSample*`).
    let mat_idx = pkg
        .exports
        .iter()
        .position(|e| std::ptr::eq(e, mat_export))
        .map(|i| ObjectRef::Export(i as u32));
    for e in &pkg.exports {
        let c = export_class_name(pkg, e);
        if !c.starts_with("MaterialExpressionTextureSample")
            && !c.starts_with("MaterialExpressionTextureObject")
        {
            continue;
        }
        // If another material sits in the same package, only look at children of this material.
        if let Some(m_ref) = mat_idx {
            if !matches!(e.outer, ObjectRef::Null) && e.outer != m_ref {
                continue;
            }
        }
        if let Ok(ep) = read_export_props(loaded, e, &c) {
            if let Some(cand) = texture_from_expression(pkg, &ep, None) {
                out.push(cand);
            }
        }
    }

    // 4. Fallback: Texture2D imports listed directly in the material package.
    if out.is_empty() {
        for (idx, imp) in pkg.imports.iter().enumerate() {
            if imp.class_name == "Texture2D" {
                if let Some((package, object)) =
                    resolve_object_package_path(pkg, ObjectRef::Import(idx as u32))
                {
                    if !package.is_empty() {
                        out.push(TexCandidate {
                            package,
                            object,
                            param_name: None,
                            role_hint: None,
                        });
                    }
                }
            }
        }
    }

    out
}

fn texture_from_expression(
    pkg: &Package,
    props: &Props,
    role_hint: Option<TexRole>,
) -> Option<TexCandidate> {
    let obj = props.get("Texture").and_then(Prop::as_object)?;
    let (package, object) = resolve_object_package_path(pkg, ObjectRef::from_raw(obj))?;
    if package.is_empty() {
        return None;
    }
    let param_name = props
        .get("ParameterName")
        .and_then(Prop::as_str)
        .map(str::to_string);
    Some(TexCandidate {
        package,
        object,
        param_name,
        role_hint,
    })
}

fn apply_blend_and_two_sided(mat: &mut IrMaterial, props: &Props, is_base: bool) {
    if is_base {
        if let Some(bm) = props.get("BlendMode").and_then(parse_blend_mode) {
            mat.blend_mode = bm;
            mat.opacity_mask = bm == BlendMode::Masked;
        }
        if let Some(ts) = props.get("TwoSided").and_then(Prop::as_i64) {
            mat.two_sided = ts != 0;
        }
        if let Some(clip) = props.get("OpacityMaskClipValue").and_then(Prop::as_f64) {
            mat.alpha_cutoff = (clip as f32).clamp(0.0, 1.0);
        }
        if let Some(sm) = props.get("ShadingModel").and_then(parse_is_unlit) {
            mat.unlit = sm;
        }
    } else if let Some(bpo) = props.get("BasePropertyOverrides").and_then(Prop::as_struct) {
        let bpo_flag = |k: &str| bpo.get(k).and_then(Prop::as_i64).unwrap_or(0) != 0;
        if bpo_flag("bOverride_BlendMode") {
            if let Some(bm) = bpo.get("BlendMode").and_then(parse_blend_mode) {
                mat.blend_mode = bm;
                mat.opacity_mask = bm == BlendMode::Masked;
            }
        }
        if bpo_flag("bOverride_TwoSided") {
            if let Some(ts) = bpo.get("TwoSided").and_then(Prop::as_i64) {
                mat.two_sided = ts != 0;
            }
        }
        if bpo_flag("bOverride_OpacityMaskClipValue") {
            if let Some(clip) = bpo.get("OpacityMaskClipValue").and_then(Prop::as_f64) {
                mat.alpha_cutoff = (clip as f32).clamp(0.0, 1.0);
            }
        }
        if bpo_flag("bOverride_ShadingModel") {
            if let Some(sm) = bpo.get("ShadingModel").and_then(parse_is_unlit) {
                mat.unlit = sm;
            }
        }
    }
}

fn parse_is_unlit(prop: &Prop) -> Option<bool> {
    if let Some(s) = prop.as_str() {
        let u = s.to_ascii_uppercase();
        if u.contains("UNLIT") {
            return Some(true);
        }
        if u.contains("MSM_") {
            return Some(false);
        }
    }
    match prop.as_i64()? {
        // EMaterialShadingModel::MSM_Unlit = 0, MSM_DefaultLit = 1, ...
        0 => Some(true),
        _ => Some(false),
    }
}

fn parse_blend_mode(prop: &Prop) -> Option<BlendMode> {
    if let Some(s) = prop.as_str() {
        let u = s.to_ascii_uppercase();
        if u.contains("MASKED") || u.contains("ALPHAHOLDOUT") {
            return Some(BlendMode::Masked);
        }
        if u.contains("TRANSLUCENT") || u.contains("ALPHACOMPOSITE") {
            return Some(BlendMode::Translucent);
        }
        if u.contains("ADDITIVE") {
            return Some(BlendMode::Additive);
        }
        if u.contains("MODULATE") {
            return Some(BlendMode::Modulate);
        }
        if u.contains("OPAQUE") {
            return Some(BlendMode::Opaque);
        }
    }
    match prop.as_i64()? {
        0 => Some(BlendMode::Opaque),
        1 | 6 => Some(BlendMode::Masked),
        2 | 5 => Some(BlendMode::Translucent),
        3 => Some(BlendMode::Additive),
        4 => Some(BlendMode::Modulate),
        _ => None,
    }
}

fn apply_scalar_and_vector_params(mat: &mut IrMaterial, props: &Props) {
    for item in props
        .get("ScalarParameterValues")
        .map(Prop::as_array)
        .unwrap_or(&[])
    {
        let Some(s) = item.as_struct() else {
            continue;
        };
        let Some(name) = extract_param_name(s) else {
            continue;
        };
        let Some(val) = s.get("ParameterValue").and_then(Prop::as_f64) else {
            continue;
        };
        let key = name.to_ascii_lowercase();
        if key == "roughness" || key.contains("roughness") {
            mat.roughness = (val as f32).clamp(0.0, 1.0);
        } else if key == "metallic" || key == "metalness" {
            mat.metallic = (val as f32).clamp(0.0, 1.0);
        }
    }
    for item in props
        .get("VectorParameterValues")
        .map(Prop::as_array)
        .unwrap_or(&[])
    {
        let Some(s) = item.as_struct() else {
            continue;
        };
        let Some(name) = extract_param_name(s) else {
            continue;
        };
        let Some(color) = s.get("ParameterValue").and_then(extract_rgba) else {
            continue;
        };
        let key = name.to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "basecolor" | "base_color" | "base color" | "diffuse" | "albedo" | "tint" | "color"
        ) {
            mat.base_color_tint = [color[0], color[1], color[2], 1.0];
        } else if key.contains("emissive") {
            mat.emissive_color = color;
        }
    }
}

fn extract_rgba(prop: &Prop) -> Option<[f32; 4]> {
    match prop {
        Prop::Native(_, v) if v.len() >= 4 => {
            Some([v[0] as f32, v[1] as f32, v[2] as f32, v[3] as f32])
        }
        Prop::Struct(_, s) => {
            let f = |k: &str, d: f32| s.get(k).and_then(Prop::as_f64).map_or(d, |v| v as f32);
            Some([f("R", 1.0), f("G", 1.0), f("B", 1.0), f("A", 1.0)])
        }
        _ => None,
    }
}

fn assign_role(out: &mut ResolvedMaterial, cand: &TexCandidate, role: TexRole) {
    match role {
        TexRole::Diffuse => {
            if out.diffuse_package.is_none() {
                out.diffuse_package = Some(cand.package.clone());
                out.diffuse_object = Some(cand.object.clone());
            }
        }
        TexRole::Normal => {
            if out.normal_package.is_none() {
                out.normal_package = Some(cand.package.clone());
                out.normal_object = Some(cand.object.clone());
            }
        }
        TexRole::Roughness | TexRole::Metallic | TexRole::PackedOrm => {
            if out.roughness_package.is_none() {
                out.roughness_package = Some(cand.package.clone());
            }
        }
        TexRole::Emissive => {
            if out.emissive_package.is_none() {
                out.emissive_package = Some(cand.package.clone());
            }
        }
        TexRole::Mask => {
            if out.mask_package.is_none() {
                out.mask_package = Some(cand.package.clone());
            }
        }
        TexRole::Unknown => {}
    }
}

fn is_utility_texture(package: &str, object: &str) -> bool {
    let p = package.to_ascii_lowercase();
    let o = object.to_ascii_lowercase();
    p.starts_with("/engine/")
        || o.contains("noise")
        || o.contains("pattern")
        || o.contains("gradient")
        || o.contains("lut")
}

fn classify_texture_role(param_name: Option<&str>, tex_name: &str) -> TexRole {
    if let Some(p) = param_name {
        let pl = p.to_ascii_lowercase();
        let has_token = |tok: &str| pl.split(['_', ' ', '-']).any(|w| w == tok);
        if pl.contains("normal") || pl.contains("bump") || pl.contains("nrm") {
            return TexRole::Normal;
        }
        if pl.contains("diffuse")
            || pl.contains("basecolor")
            || pl.contains("base color")
            || pl.contains("base_color")
            || pl.contains("albedo")
            || pl == "color"
            || pl == "maintex"
        {
            return TexRole::Diffuse;
        }
        if has_token("orm") || has_token("mrao") || has_token("arm") {
            return TexRole::PackedOrm;
        }
        if pl.contains("rough") || pl.contains("spec") {
            return TexRole::Roughness;
        }
        if pl.contains("metal") {
            return TexRole::Metallic;
        }
        if pl.contains("emissive") || pl.contains("glow") {
            return TexRole::Emissive;
        }
        if pl.contains("opacity") || pl == "mask" {
            return TexRole::Mask;
        }
    }

    let tl = tex_name.to_ascii_lowercase();
    let trimmed = tl.trim_end_matches(|c: char| c.is_ascii_digit());
    let has_suffix = |suffixes: &[&str]| {
        suffixes
            .iter()
            .any(|s| tl.ends_with(s) || trimmed.ends_with(s) || tl.contains(&format!("{s}_")))
    };

    if has_suffix(&[
        "_n",
        "_nrm",
        "_normal",
        "_normals",
        "_norm",
        "_normalmap",
        "_ddn",
    ]) {
        return TexRole::Normal;
    }
    if has_suffix(&[
        "_d",
        "_bc",
        "_diff",
        "_diffuse",
        "_albedo",
        "_basecolor",
        "_c",
        "_col",
    ]) {
        return TexRole::Diffuse;
    }
    if has_suffix(&["_orm", "_mrao", "_arm", "_mrs", "_comp"]) {
        return TexRole::PackedOrm;
    }
    if has_suffix(&["_r", "_rough", "_roughness", "_s", "_spec", "_specular"]) {
        return TexRole::Roughness;
    }
    if has_suffix(&["_m", "_met", "_metal", "_metallic"]) {
        return TexRole::Metallic;
    }
    if has_suffix(&["_e", "_emissive", "_glow"]) {
        return TexRole::Emissive;
    }
    if has_suffix(&["_a", "_alpha", "_opacity", "_mask"]) {
        return TexRole::Mask;
    }
    TexRole::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{EngineGeneration, ImportEntry, PackageHeader, PACKAGE_FILE_TAG};

    #[test]
    fn classifies_parameter_and_suffix_texture_roles() {
        assert_eq!(
            classify_texture_role(Some("BaseColor"), "AnyTex"),
            TexRole::Diffuse
        );
        assert_eq!(
            classify_texture_role(Some("NormalMap"), "AnyTex"),
            TexRole::Normal
        );
        assert_eq!(
            classify_texture_role(None, "T_BioRifle_D"),
            TexRole::Diffuse
        );
        assert_eq!(classify_texture_role(None, "T_BioRifle_N"), TexRole::Normal);
        assert_eq!(
            classify_texture_role(None, "T_BioRifle_S"),
            TexRole::Roughness
        );
        assert_eq!(
            classify_texture_role(None, "T_WP_BioRifle_E"),
            TexRole::Emissive
        );
        assert_eq!(
            classify_texture_role(None, "T_WP_BioRifle_M2"),
            TexRole::Metallic
        );
        assert_eq!(
            classify_texture_role(None, "T_Wall_ORM"),
            TexRole::PackedOrm
        );
    }

    #[test]
    fn maps_blend_modes_and_overrides() {
        let mut mat = IrMaterial::new("Test");
        let props = Props(vec![
            ("BlendMode".into(), Prop::Name("BLEND_Masked".into())),
            ("TwoSided".into(), Prop::Bool(true)),
            ("OpacityMaskClipValue".into(), Prop::Float(0.25)),
            ("ShadingModel".into(), Prop::Name("MSM_Unlit".into())),
        ]);
        apply_blend_and_two_sided(&mut mat, &props, true);
        assert_eq!(mat.blend_mode, BlendMode::Masked);
        assert!(mat.opacity_mask);
        assert!(mat.two_sided);
        assert!((mat.alpha_cutoff - 0.25).abs() < 1e-6);
        assert!(mat.unlit);

        // Child override beats parent without changing child unless bOverride_* is set.
        let child_props = Props(vec![(
            "BasePropertyOverrides".into(),
            Prop::Struct(
                "MaterialInstanceBasePropertyOverrides".into(),
                Props(vec![
                    ("bOverride_BlendMode".into(), Prop::Bool(true)),
                    ("BlendMode".into(), Prop::Int(2)),
                    ("bOverride_OpacityMaskClipValue".into(), Prop::Bool(true)),
                    ("OpacityMaskClipValue".into(), Prop::Float(0.6)),
                    ("bOverride_ShadingModel".into(), Prop::Bool(true)),
                    ("ShadingModel".into(), Prop::Int(1)), // MSM_DefaultLit
                ]),
            ),
        )]);
        apply_blend_and_two_sided(&mut mat, &child_props, false);
        assert_eq!(mat.blend_mode, BlendMode::Translucent);
        assert!(!mat.opacity_mask);
        assert!((mat.alpha_cutoff - 0.6).abs() < 1e-6);
        assert!(!mat.unlit);
    }

    #[test]
    fn child_overrides_parent_when_applying_chain_and_cycle_terminates() {
        use crate::package::NameTableEntry;

        // Tagged property payload: `Parent = ObjectProperty(-2)` (Import(1)), then `None`.
        let mut prop_bytes = Vec::new();
        let write_fname = |buf: &mut Vec<u8>, idx: i32| {
            buf.extend_from_slice(&idx.to_le_bytes());
            buf.extend_from_slice(&0i32.to_le_bytes());
        };
        write_fname(&mut prop_bytes, 0); // Name: Parent
        write_fname(&mut prop_bytes, 1); // Type: ObjectProperty
        prop_bytes.extend_from_slice(&4i32.to_le_bytes()); // Size: 4
        prop_bytes.extend_from_slice(&0i32.to_le_bytes()); // ArrayIndex: 0
        prop_bytes.push(0u8); // HasPropertyGuid: 0
        prop_bytes.extend_from_slice(&(-2i32).to_le_bytes()); // Import(1)
        write_fname(&mut prop_bytes, 2); // None

        let names = vec![
            NameTableEntry {
                name: "Parent".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "ObjectProperty".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
        ];

        let header = PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation: EngineGeneration::Ue4,
            version: 513,
            licensee_version: 0,
            legacy_file_version: -7,
            file_version_ue4: 513,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: String::new(),
            package_flags: 0,
            name_count: names.len() as i32,
            name_offset: 0,
            export_count: 1,
            export_offset: 0,
            import_count: 2,
            import_offset: 0,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            unversioned: false,
            soft_object_path_count: 0,
        };
        let child_pkg = Package {
            header,
            names,
            imports: vec![
                ImportEntry {
                    class_package: "CoreUObject".into(),
                    class_name: "Package".into(),
                    outer: ObjectRef::Null,
                    object_name: "/Game/Mat/MI_Parent".into(),
                },
                ImportEntry {
                    class_package: "Engine".into(),
                    class_name: "MaterialInstanceConstant".into(),
                    outer: ObjectRef::Import(0),
                    object_name: "MI_Parent".into(),
                },
            ],
            exports: vec![ExportEntry {
                class: ObjectRef::Import(1),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "MI_Child".into(),
                flags: 0,
                serial_size: prop_bytes.len() as i64,
                serial_offset: 0,
            }],
            reverse_bytes: false,
            source_dir: None,
        };
        let mut parent_pkg = child_pkg.clone();
        parent_pkg.imports[0].object_name = "/Game/Mat/MI_Child".into();
        parent_pkg.imports[1].object_name = "MI_Child".into();
        parent_pkg.exports[0].object_name = "MI_Parent".into();

        assert_eq!(
            resolve_object_package_path(&child_pkg, ObjectRef::Import(1)),
            Some(("/Game/Mat/MI_Parent".into(), "MI_Parent".into()))
        );
        // Should follow Parent -> MI_Parent -> MI_Child once, hit cycle guard, and return cleanly.
        let loaded_child = LoadedPackage {
            path: "/Game/Mat/MI_Child".into(),
            package: child_pkg.clone(),
            data: prop_bytes.clone(),
            bulk: None,
            legacy_offset_delta: 0,
            zen: false,
        };
        let mut loads = 0usize;
        let resolved = read_material(&loaded_child, Some("MI_Child"), &mut |path| {
            loads += 1;
            if path == "/Game/Mat/MI_Parent" {
                Ok(LoadedPackage {
                    path: path.into(),
                    package: parent_pkg.clone(),
                    data: prop_bytes.clone(),
                    bulk: None,
                    legacy_offset_delta: 0,
                    zen: false,
                })
            } else {
                panic!("unexpected cycle reload of {path}");
            }
        })
        .unwrap();
        assert_eq!(loads, 1);
        assert_eq!(resolved.material.name, "MI_Child");
    }
}
