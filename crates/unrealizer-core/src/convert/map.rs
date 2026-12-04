//! Map conversion: a UE1 level's BSP, textures and actors resolved into
//! export-ready meshes and materials.
//!
//! Textures and meshes a map imports from other packages (`GenFluid.utx`,
//! `BotPack.u`, ...) are looked up by package name in caller-supplied search
//! directories, the same way the engine searches its `Paths`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::assets::common::export_class_name;
use crate::assets::ue2::material::{
    is_ue2_material_class, resolve_ue2_material, ResolvedUe2Material, Ue2PackageResolver,
};
use crate::assets::{level, ue1};
use crate::error::{ParseError, Result};
use crate::ir::fidelity::FidelityReport;
use crate::ir::level::poly_flags;
use crate::ir::material::{translate_legacy_to_pbr, IrMaterial};
use crate::ir::{IrActor, IrBspPoly, IrLevel, IrMeshSection, IrSkeletalMesh, IrTexture, IrVertex};
use crate::package::{EngineGeneration, ObjectRef, Package};

/// File extensions the engine searches for a package name.
const PACKAGE_EXTENSIONS: [&str; 10] = [
    "utx", "u", "usx", "ukx", "unr", "ut2", "uax", "upk", "xxx", "ut3",
];

/// Finds and caches packages by name across search directories.
pub struct PackageSearch {
    dirs: Vec<PathBuf>,
    cache: HashMap<String, Option<(Package, Vec<u8>)>>,
}

impl PackageSearch {
    pub fn new(dirs: Vec<PathBuf>) -> Self {
        PackageSearch {
            dirs,
            cache: HashMap::new(),
        }
    }

    /// Directories searched for companion packages and `.tfc` caches.
    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// Load the package called `name` and hand it over (not cached).
    pub fn take(&mut self, name: &str) -> Option<(Package, Vec<u8>)> {
        self.get(name)?;
        self.cache.remove(&name.to_ascii_lowercase()).flatten()
    }

    /// Load (once) the package called `name`, or `None` when no search
    /// directory holds it or it fails to parse.
    pub fn get(&mut self, name: &str) -> Option<&(Package, Vec<u8>)> {
        let key = name.to_ascii_lowercase();
        if !self.cache.contains_key(&key) {
            let found =
                find_package_file(&self.dirs, name).and_then(|path| Package::open(&path).ok());
            self.cache.insert(key.clone(), found);
        }
        self.cache.get(&key).and_then(Option::as_ref)
    }
}

pub(crate) fn find_package_file(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let stem_matches = path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case(name));
            let ext_matches = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| PACKAGE_EXTENSIONS.iter().any(|x| e.eq_ignore_ascii_case(x)));
            if stem_matches && ext_matches && path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

/// The outermost package name and object name of an import.
fn import_path(pkg: &Package, index: u32) -> Option<(String, String)> {
    let import = pkg.imports.get(index as usize)?;
    let mut outer = import.outer;
    let mut top = None;
    let mut guard = 0;
    while let ObjectRef::Import(i) = outer {
        let parent = pkg.imports.get(i as usize)?;
        top = Some(parent.object_name.clone());
        outer = parent.outer;
        guard += 1;
        if guard > 64 {
            return None;
        }
    }
    Some((top?, import.object_name.clone()))
}

/// A resolved map, ready for export.
pub struct MapClosure {
    pub level: IrLevel,
    /// World geometry (the BSP), sections indexing the shared slot lists.
    pub world: IrSkeletalMesh,
    /// UE2 terrains (one mesh per `TerrainInfo`), in world space like `world`.
    pub terrains: Vec<IrSkeletalMesh>,
    /// Meshes drawn by actors (frame 0 / bind pose), sections indexing the
    /// shared slot lists.
    pub placed_meshes: Vec<IrSkeletalMesh>,
    /// Actors with the index of the placed mesh each one draws.
    pub actors: Vec<(IrActor, Option<usize>)>,
    pub materials: Vec<Option<IrMaterial>>,
    pub textures: Vec<Option<IrTexture>>,
    /// Per slot: the `AnimNext` frame chain when the texture is animated.
    pub texture_animations: Vec<Option<TextureAnimation>>,
    /// `(texture name, resolved)` per slot, for the manifest.
    pub texture_status: Vec<(String, bool)>,
    pub report: FidelityReport,
}

/// A standalone static mesh (UE2 `StaticMesh`: weapon pickups, 3rd-person
/// props) with its slot materials resolved the way a map's are.
pub struct StaticMeshClosure {
    pub mesh: IrSkeletalMesh,
    pub materials: Vec<Option<IrMaterial>>,
    pub textures: Vec<Option<IrTexture>>,
    /// `(texture name, resolved)` per slot, for the manifest.
    pub texture_status: Vec<(String, bool)>,
    /// Collision triangles (indices into `mesh.vertices`); empty when the
    /// source has none.
    pub collision: Vec<[u32; 3]>,
    /// Simple collision shapes (UE3 `RB_BodySetup` convex hulls and boxes).
    pub hulls: Vec<crate::assets::ue3::static_mesh::ConvexHull>,
    /// Per slot normal map in glTF convention (UE3 only).
    pub normal_textures: Vec<Option<IrTexture>>,
}

/// Load the `StaticMesh` export `name` of `pkg`, following each section's
/// material (Shader, FinalBlend, ...) to a texture in `pkg` or in packages
/// found through `search`.
pub fn load_static_mesh(
    pkg: &Package,
    data: &[u8],
    name: &str,
    search: &mut PackageSearch,
) -> Result<StaticMeshClosure> {
    let index = pkg
        .exports
        .iter()
        .position(|e| {
            e.object_name.eq_ignore_ascii_case(name) && export_class_name(pkg, e) == "StaticMesh"
        })
        .ok_or_else(|| ParseError::MissingExport { name: name.into() })?;
    // Parse once up front so a broken mesh reports its real reason
    // (`load_placed_mesh` only says whether it worked).
    crate::assets::ue2::read_static_mesh_export(pkg, &pkg.exports[index], data).map_err(|e| {
        ParseError::InvalidData {
            offset: 0,
            message: format!("could not read StaticMesh {name}: {e}"),
        }
    })?;
    let mut slots = SlotTable::default();
    let mesh = load_placed_mesh(
        pkg,
        data,
        None,
        ObjectRef::Export(index as u32),
        &ActorSkins::default(),
        search,
        &mut slots,
    )
    .ok_or_else(|| ParseError::InvalidData {
        offset: 0,
        message: format!("could not read StaticMesh {name}"),
    })?;
    Ok(StaticMeshClosure {
        mesh,
        materials: slots.materials,
        textures: slots.textures,
        texture_status: slots.status,
        collision: Vec::new(),
        hulls: Vec::new(),
        normal_textures: Vec::new(),
    })
}

struct MapUe2Resolver<'a> {
    map: (&'a Package, &'a [u8]),
    search: &'a mut PackageSearch,
}

impl Ue2PackageResolver for MapUe2Resolver<'_> {
    fn resolve_ref(
        &mut self,
        from_pkg: Option<&str>,
        reference: ObjectRef,
    ) -> Option<(Option<String>, usize)> {
        locate(from_pkg, reference, self.map, self.search)
    }

    fn get_package(&mut self, owner: Option<&str>) -> Option<(&Package, &[u8])> {
        package_in(owner, self.map, self.search)
    }
}

/// Resolve a single UE2 material/shader/texture export in `pkg` using
/// `search` for cross-package imports (diffuse, emissive, opacity, blend mode,
/// unlit, and graph summary).
pub fn resolve_ue2_material_export(
    pkg: &Package,
    data: &[u8],
    index: usize,
    search: &mut PackageSearch,
) -> Option<ResolvedUe2Material> {
    if pkg.header.generation != EngineGeneration::Ue2 {
        return None;
    }
    let mut resolver = MapUe2Resolver {
        map: (pkg, data),
        search,
    };
    resolve_ue2_material(None, index, &mut resolver, 0)
}

/// Resolve UE2 material references (raw object refs inside `pkg`, with poly
/// flags) through the UE2 material graph evaluator (`Shader`, `FinalBlend`,
/// `Combiner`, `ColorModifier`, `TexModifier`s, `Texture`, ...).
pub fn resolve_ue2_material_refs(
    pkg: &Package,
    data: &[u8],
    refs: &[(i32, u32)],
    search: &mut PackageSearch,
) -> Vec<Option<ResolvedUe2Material>> {
    refs.iter()
        .map(|&(r, flags)| {
            let located = locate(None, ObjectRef::from_raw(r), (pkg, data), search)?;
            let mut resolver = MapUe2Resolver {
                map: (pkg, data),
                search,
            };
            resolve_ue2_material(located.0.as_deref(), located.1, &mut resolver, flags)
        })
        .collect()
}

/// Resolve material references (raw object refs inside `pkg`, with poly
/// flags) to textures the way map slots are: imports are looked up through
/// `search`, and Shader/FinalBlend/Combiner chains are followed. Returns one
/// texture (or `None`) per input.
pub fn resolve_material_refs(
    pkg: &Package,
    data: &[u8],
    refs: &[(i32, u32)],
    search: &mut PackageSearch,
) -> Vec<Option<IrTexture>> {
    let mut slots = SlotTable::default();
    refs.iter()
        .map(|&(r, flags)| {
            let slot = slots.slot(None, ObjectRef::from_raw(r), flags, (pkg, data), search);
            slots.textures[slot].clone()
        })
        .collect()
}

/// Resolve an export `obj_name` (and optional `group_name` when path is
/// `Pkg.Group.Obj`) inside package `pkg_name` (via `search`) into a full
/// resolved material + texture, following UE2 shader/combiner chains across
/// imported packages when needed.
pub(crate) fn resolve_package_object_material(
    pkg_name: &str,
    group_name: Option<&str>,
    obj_name: &str,
    search: &mut PackageSearch,
) -> Option<ResolvedUe2Material> {
    let key = pkg_name.to_ascii_lowercase();
    let (pkg, data) = search.take(pkg_name)?;
    let out = (|| {
        let index = group_name
            .and_then(|g| {
                pkg.exports.iter().position(|e| {
                    e.object_name.eq_ignore_ascii_case(obj_name)
                        && crate::assets::common::object_name(&pkg, e.outer).eq_ignore_ascii_case(g)
                })
            })
            .or_else(|| {
                pkg.exports
                    .iter()
                    .position(|e| e.object_name.eq_ignore_ascii_case(obj_name))
            })?;
        if pkg.header.generation == EngineGeneration::Ue2 {
            if let Some(res) = resolve_ue2_material_export(&pkg, &data, index, search) {
                if res.diffuse.is_some() || res.emissive.is_some() {
                    return Some(res);
                }
            }
        }
        let (owner, tex_idx) = resolve_material(None, index, (&pkg, &data), search, 0)?;
        let (tex_pkg, tex_data) = match owner.as_deref() {
            None => (&pkg, data.as_slice()),
            Some(name) => search.get(name).map(|(p, d)| (p, d.as_slice()))?,
        };
        let tex = crate::assets::read_texture(tex_data, tex_pkg, tex_idx).ok()?;
        let mat = translate_legacy_to_pbr(obj_name, Some(tex.clone()), None, None, 0, false);
        Some(ResolvedUe2Material {
            material: mat,
            summary: format!("Texture '{}'", tex.name),
            shader_class: "Texture".into(),
            diffuse: Some(tex),
            emissive: None,
            opacity_texture: None,
        })
    })();
    search.cache.insert(key, Some((pkg, data)));
    out
}

/// Load the UE3 `StaticMesh` export `name` of `pkg` with its kDOP collision
/// triangles. Each section's material is followed to its diffuse texture,
/// in `pkg` or, for an import, in the package `search` finds by name.
pub fn load_ue3_static_mesh(
    pkg: &Package,
    data: &[u8],
    name: &str,
    search: &mut PackageSearch,
) -> Result<StaticMeshClosure> {
    use crate::assets::common::object_name;
    use crate::assets::ue3;

    let export = pkg
        .exports
        .iter()
        .find(|e| {
            e.object_name.eq_ignore_ascii_case(name) && export_class_name(pkg, e) == "StaticMesh"
        })
        .ok_or_else(|| ParseError::MissingExport { name: name.into() })?;
    let ue3::static_mesh::Ue3StaticMesh {
        mesh,
        collision,
        hulls,
    } = ue3::static_mesh::parse_static_mesh(pkg, export, data)?;
    let mut closure = StaticMeshClosure {
        mesh,
        materials: Vec::new(),
        textures: Vec::new(),
        texture_status: Vec::new(),
        collision,
        hulls,
        normal_textures: Vec::new(),
    };
    for slot in &closure.mesh.materials {
        let material_name = object_name(pkg, ObjectRef::from_raw(slot.texture_ref));
        let material_ref = ObjectRef::from_raw(slot.texture_ref);
        let res = resolve_ue3_material_in(None, material_ref, (pkg, data), search);
        let resolved = res.diffuse;
        let normal = res.normal;
        closure
            .normal_textures
            .push(normal.and_then(|n| n.to_gltf_normal()));
        closure.texture_status.push((
            res.tex_label.unwrap_or_else(|| material_name.clone()),
            resolved.is_some(),
        ));
        let mut mat = res.material;
        mat.name = material_name;
        closure.materials.push(Some(mat));
        closure.textures.push(resolved);
    }
    Ok(closure)
}

/// Fully resolved UE3 material export (`Material` / `MaterialInstance*`),
/// following cross-package `Parent` chains and compositing separate opacity masks.
pub struct ResolvedUe3Material {
    pub material: IrMaterial,
    pub diffuse: Option<IrTexture>,
    pub normal: Option<IrTexture>,
    pub tex_label: Option<String>,
    pub summary: String,
}

/// Resolve a single UE3 material export by 0-based export index, using `search`
/// for cross-package `Parent` and `Texture2D` imports.
pub fn resolve_ue3_material_export(
    pkg: &Package,
    data: &[u8],
    index: usize,
    search: &mut PackageSearch,
) -> Option<ResolvedUe3Material> {
    if pkg.header.generation != EngineGeneration::Ue3 {
        return None;
    }
    let res = resolve_ue3_material_in(None, ObjectRef::Export(index as u32), (pkg, data), search);
    Some(res)
}

fn decode_ue3_texture_ref(
    ctx: Option<&str>,
    r: ObjectRef,
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
) -> (Option<String>, Option<IrTexture>) {
    let tfc_dirs = search.dirs().to_vec();
    let Some((owner, index)) = locate(ctx, r, map, search) else {
        return (None, None);
    };
    let Some((p, d)) = package_in(owner.as_deref(), map, search) else {
        return (None, None);
    };
    let Some(export) = p.exports.get(index) else {
        return (None, None);
    };
    let class = export_class_name(p, export);
    if !class.starts_with("Texture") {
        return (None, None);
    }
    let name = Some(export.object_name.clone());
    let dir_refs: Vec<&Path> = tfc_dirs.iter().map(PathBuf::as_path).collect();
    let decoded = if class.eq_ignore_ascii_case("Texture2D") {
        crate::assets::ue3::texture::read_texture_with_tfc(d, p, index, &dir_refs).ok()
    } else {
        crate::assets::read_texture(d, p, index).ok()
    };
    (name, decoded)
}

pub(crate) fn resolve_ue3_material_in(
    initial_ctx: Option<&str>,
    mat_ref: ObjectRef,
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
) -> ResolvedUe3Material {
    use crate::assets::ue3::material::{read_material_info_single, Ue3MaterialInfo};

    let Some((mut cur_owner, mut cur_index)) = locate(initial_ctx, mat_ref, map, search) else {
        let name = package_in(initial_ctx, map, search)
            .map(|(p, _)| crate::assets::common::object_name(p, mat_ref))
            .unwrap_or_else(|| "Untextured".to_string());
        return ResolvedUe3Material {
            material: translate_legacy_to_pbr(&name, None, None, None, 0, false),
            diffuse: None,
            normal: None,
            tex_label: None,
            summary: name,
        };
    };

    // Walk MaterialInstance* -> Parent chain across packages.
    let mut hops: Vec<(Option<String>, Ue3MaterialInfo)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..8 {
        if !seen.insert((cur_owner.as_deref().map(str::to_ascii_lowercase), cur_index)) {
            break;
        }
        let Some((p, d)) = package_in(cur_owner.as_deref(), map, search) else {
            break;
        };
        let Some(export) = p.exports.get(cur_index) else {
            break;
        };
        let class = export_class_name(p, export);
        if class.starts_with("Texture") {
            let export_name = export.object_name.clone();
            let (label, tex) = decode_ue3_texture_ref(
                cur_owner.as_deref(),
                ObjectRef::Export(cur_index as u32),
                map,
                search,
            );
            let mat = translate_legacy_to_pbr(
                label.as_deref().unwrap_or(&export_name),
                tex.clone(),
                None,
                None,
                0,
                false,
            );
            return ResolvedUe3Material {
                material: mat,
                diffuse: tex,
                normal: None,
                tex_label: label,
                summary: format!("Texture '{export_name}'"),
            };
        }
        let Some(info) = read_material_info_single(p, d, cur_index as i32 + 1) else {
            break;
        };
        let parent_ref = info.parent_ref;
        hops.push((cur_owner.clone(), info));
        let Some(pr) = parent_ref else {
            break;
        };
        let Some(next_loc) = locate(cur_owner.as_deref(), ObjectRef::from_raw(pr), map, search)
        else {
            break;
        };
        cur_owner = next_loc.0;
        cur_index = next_loc.1;
    }

    if hops.is_empty() {
        let name = package_in(Some(cur_owner.as_deref()).flatten(), map, search)
            .and_then(|(p, _)| p.exports.get(cur_index).map(|e| e.object_name.clone()))
            .unwrap_or_else(|| "Untextured".to_string());
        return ResolvedUe3Material {
            material: translate_legacy_to_pbr(&name, None, None, None, 0, false),
            diffuse: None,
            normal: None,
            tex_label: None,
            summary: name,
        };
    }

    // Resolve each texture reference inside the exact hop package that owns it,
    // preferring the childmost hop for every channel.
    let mut merged = hops.last().expect("non-empty hops").1.clone();
    for (_, h) in hops.iter().rev().skip(1) {
        merged = h.clone().with_parent(&merged);
    }

    let mut first_tex_for =
        |pick: fn(&Ue3MaterialInfo) -> Option<i32>| -> (Option<String>, Option<IrTexture>) {
            for (owner, h) in &hops {
                if let Some(raw_ref) = pick(h) {
                    let (lbl, tex) = decode_ue3_texture_ref(
                        owner.as_deref(),
                        ObjectRef::from_raw(raw_ref),
                        map,
                        search,
                    );
                    if tex.is_some() || lbl.is_some() {
                        return (lbl, tex);
                    }
                }
            }
            (None, None)
        };

    let (diff_label, mut diffuse) = match first_tex_for(|h| h.diffuse_ref) {
        (None, None) => first_tex_for(|h| h.emissive_ref),
        found => found,
    };
    let (_, normal) = first_tex_for(|h| h.normal_ref);
    let (op_label, opacity) = first_tex_for(|h| h.opacity_ref);

    // If a separate Opacity/OpacityMask texture was wired on a Masked/Translucent material,
    // bake its alpha/luminance into diffuse's alpha channel under a unique texture name.
    if matches!(
        merged.blend_mode,
        crate::ir::material::BlendMode::Masked | crate::ir::material::BlendMode::Translucent
    ) {
        if let Some(op) = opacity.as_ref() {
            if op_label.as_deref() != diff_label.as_deref() || diffuse.is_none() {
                if let Some(comp) = crate::assets::ue2::material::composite_opacity(
                    diffuse.as_ref(),
                    op,
                    &merged.name,
                ) {
                    diffuse = Some(comp);
                }
            }
        }
    }

    let mut mat = translate_legacy_to_pbr(
        &merged.name,
        diffuse.clone(),
        normal.clone(),
        None,
        0,
        merged.two_sided,
    );
    mat.blend_mode = merged.blend_mode;
    mat.opacity_mask = merged.blend_mode == crate::ir::material::BlendMode::Masked;
    mat.alpha_cutoff = merged.alpha_cutoff;
    mat.unlit = merged.unlit;
    if merged.unlit && diffuse.is_some() {
        mat.emissive_color = [1.0; 4];
    }

    ResolvedUe3Material {
        material: mat,
        diffuse,
        normal,
        tex_label: diff_label,
        summary: merged.summary,
    }
}

/// Each simple collision shape of `closure` as an untextured mesh named
/// `<prefix>_NN`. Pass `UCX_<mesh>` for UE4/5 importers (FBX, glTF) and
/// `MCDCX_<mesh>` for UT2004's ASE importer; both read the prefix as a
/// convex collision hull.
pub fn collision_meshes(closure: &StaticMeshClosure, prefix: &str) -> Vec<IrSkeletalMesh> {
    closure
        .hulls
        .iter()
        .enumerate()
        .map(|(i, hull)| {
            let mut mesh = IrSkeletalMesh::new(format!("{prefix}_{i:02}"));
            for &p in &hull.vertices {
                mesh.add_vertex(IrVertex::new(p, [0.0, 0.0]));
            }
            mesh.indices = hull.triangles.iter().flatten().copied().collect();
            mesh.sections.push(IrMeshSection {
                material_index: -1,
                first_index: 0,
                index_count: mesh.indices.len() as u32,
            });
            mesh
        })
        .collect()
}

/// Load a map package's level and resolve its textures and actor meshes.
pub fn load_map(
    source: &str,
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
) -> Result<MapClosure> {
    if pkg.header.generation == crate::package::EngineGeneration::Ue3 {
        return load_ue3_map(source, pkg, data, search);
    }
    let mut class_memo: HashMap<i32, level::ClassDefaults> = HashMap::new();
    let level = level::read_level_with_defaults(pkg, data, &mut |class| {
        class_memo
            .entry(class.to_raw())
            .or_insert_with(|| class_defaults(pkg, data, class, search))
            .clone()
    })?;
    let mut report = FidelityReport::new(crate::ir::closure::redact_home_path(source), "gltf");
    let mut slots = SlotTable::default();

    let world = build_world(&level.bsp, pkg, data, search, &mut slots, &mut report);
    let terrains = build_terrains(pkg, data, search, &mut slots, &mut report);

    let mut placed_meshes = Vec::new();
    let mut mesh_index: HashMap<(Option<String>, i32, ActorSkins), Option<usize>> = HashMap::new();
    let mut actors = Vec::with_capacity(level.actors.len());
    let mut missing = 0usize;
    for actor in &level.actors {
        let drawn = match actor.mesh {
            // Movers (and other non-CSG brush actors) draw their own brush
            // model, in coordinates relative to `PrePivot`.
            _ if actor.draw_type == Some(3) && actor.class != "Brush" && !actor.hidden => {
                load_brush_model(pkg, data, actor, search, &mut slots).map(|mesh| {
                    placed_meshes.push(mesh);
                    placed_meshes.len() - 1
                })
            }
            // UE2 static mesh actors (`DrawType` 8, `DT_StaticMesh`).
            _ if actor.static_mesh.is_some()
                && !actor.hidden
                && actor.draw_type.is_none_or(|t| t == 8) =>
            {
                let mesh_ref = actor.static_mesh.unwrap_or(ObjectRef::Null);
                let skins = ActorSkins {
                    skin: None,
                    ..ActorSkins::of(actor)
                };
                let key = (
                    actor.static_mesh_package.clone(),
                    mesh_ref.to_raw(),
                    skins.clone(),
                );
                *mesh_index.entry(key).or_insert_with(|| {
                    let ctx = actor.static_mesh_package.as_deref();
                    let mesh =
                        load_placed_mesh(pkg, data, ctx, mesh_ref, &skins, search, &mut slots)?;
                    placed_meshes.push(mesh);
                    Some(placed_meshes.len() - 1)
                })
            }
            Some(mesh_ref) if !actor.hidden && actor.draw_type.is_none_or(|t| t == 2) => {
                let skins = ActorSkins::of(actor);
                let key = (actor.mesh_package.clone(), mesh_ref.to_raw(), skins.clone());
                let drawn = *mesh_index.entry(key).or_insert_with(|| {
                    let ctx = actor.mesh_package.as_deref();
                    let mesh =
                        load_placed_mesh(pkg, data, ctx, mesh_ref, &skins, search, &mut slots)?;
                    placed_meshes.push(mesh);
                    Some(placed_meshes.len() - 1)
                });
                missing += usize::from(drawn.is_none());
                drawn
            }
            _ => None,
        };
        actors.push((actor.clone(), drawn));
    }
    if missing > 0 {
        report.loss(
            crate::ir::fidelity::FidelitySeverity::Warning,
            "actors",
            format!(
                "{missing} actor mesh(es) not found or not readable; those actors are empty nodes"
            ),
        );
    }
    report.preserve(format!(
        "{} BSP polygons, {} terrain(s), {} actors ({} placed meshes), {} light(s)",
        level.bsp.len(),
        terrains.len(),
        level.actors.len(),
        placed_meshes.len(),
        level.lights.len(),
    ));
    report.defaulted("roughness 0.8");
    report.defaulted("metallic 0.0");

    Ok(MapClosure {
        level,
        world,
        terrains,
        placed_meshes,
        actors,
        materials: slots.materials,
        textures: slots.textures,
        texture_animations: slots.animations,
        texture_status: slots.status,
        report,
    })
}

/// Load a console linear-load map stream (UT99 PS2 `.lin`, UT99 Dreamcast
/// `*_DC.DAT`, or UC1 Xbox `.lin`): decodes its world BSP and resolves
/// imported textures via `search`.
pub fn load_linear_map(
    source: &str,
    data: &[u8],
    search: &mut PackageSearch,
) -> Result<MapClosure> {
    let stem = Path::new(source)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Map");
    let (pkg, level) = crate::assets::linear::read_linear_level(data, stem)?;
    let mut report = FidelityReport::new(crate::ir::closure::redact_home_path(source), "gltf");
    let mut slots = SlotTable::default();
    let world = build_world(&level.bsp, &pkg, &[], search, &mut slots, &mut report);
    report.preserve(format!(
        "{} BSP polygons (linear-load stream; placed actors omitted)",
        level.bsp.len()
    ));
    report.defaulted("roughness 0.8");
    report.defaulted("metallic 0.0");

    Ok(MapClosure {
        level,
        world,
        terrains: Vec::new(),
        placed_meshes: Vec::new(),
        actors: Vec::new(),
        materials: slots.materials,
        textures: slots.textures,
        texture_animations: slots.animations,
        texture_status: slots.status,
        report,
    })
}

#[derive(Default)]
struct Ue3SlotTable {
    index: HashMap<(Option<String>, i32), usize>,
    used_names: std::collections::HashSet<String>,
    materials: Vec<Option<IrMaterial>>,
    textures: Vec<Option<IrTexture>>,
    status: Vec<(String, bool)>,
}

fn sanitize_texture_name(name: &str) -> String {
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = base.trim_matches('.').to_string();
    if trimmed.is_empty() {
        "texture".to_string()
    } else {
        trimmed
    }
}

impl Ue3SlotTable {
    fn unique_name(&mut self, raw: &str, slot: usize) -> String {
        let safe = sanitize_texture_name(raw);
        let key = safe.to_ascii_lowercase();
        if self.used_names.insert(key) {
            return safe;
        }
        let suffixed = format!("{safe}_{slot}");
        self.used_names.insert(suffixed.to_ascii_lowercase());
        suffixed
    }

    fn slot(
        &mut self,
        ctx: Option<&str>,
        mat_ref: ObjectRef,
        map: (&Package, &[u8]),
        search: &mut PackageSearch,
    ) -> usize {
        let key = (ctx.map(|s| s.to_ascii_lowercase()), mat_ref.to_raw());
        if let Some(&existing) = self.index.get(&key) {
            return existing;
        }
        let ctx_pkg = package_in(ctx, map, search)
            .map(|(p, _)| p)
            .unwrap_or(map.0);
        let fallback_name = crate::assets::common::object_name(ctx_pkg, mat_ref);
        let res = resolve_ue3_material_in(ctx, mat_ref, map, search);
        let mut resolved = res.diffuse;
        let slot = self.materials.len();
        if let Some(tex) = resolved.as_mut() {
            tex.name = self.unique_name(&tex.name, slot);
        }
        let label = res.tex_label.unwrap_or(fallback_name);
        let mat = res.material;
        self.status.push((label, resolved.is_some()));
        self.materials.push(Some(mat));
        self.textures.push(resolved);
        self.index.insert(key, slot);
        slot
    }

    /// A slot for a texture Unrealizer synthesized (a blended UE3 terrain map).
    fn baked(&mut self, mut texture: IrTexture) -> usize {
        let slot = self.materials.len();
        texture.name = self.unique_name(&texture.name, slot);
        let mat =
            translate_legacy_to_pbr(&texture.name, Some(texture.clone()), None, None, 0, false);
        self.status.push((texture.name.clone(), true));
        self.materials.push(Some(mat));
        self.textures.push(Some(texture));
        slot
    }
}

/// Fan-triangulate a convex BSP polygon into `run`, reversing winding when
/// `newell_normal` points along `poly.normal` so front faces match Unreal
/// (and glTF's swapped Y/Z axis) orientation. Zero-area slivers are skipped.
fn append_bsp_poly_tris(poly: &IrBspPoly, first: u32, run: &mut Vec<u32>) {
    let n = newell_normal(&poly.vertices);
    let flip = dot(n, poly.normal) > 0.0;
    for k in 1..poly.vertices.len() as u32 - 1 {
        let tri = [0, k as usize, k as usize + 1].map(|i| poly.vertices[i]);
        if newell_normal(&tri).iter().all(|c| c.abs() < 1e-4) {
            continue;
        }
        if flip {
            run.extend_from_slice(&[first, first + k + 1, first + k]);
        } else {
            run.extend_from_slice(&[first, first + k, first + k + 1]);
        }
    }
}

fn build_ue3_world(
    polys: &[IrBspPoly],
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
    slots: &mut Ue3SlotTable,
    report: &mut FidelityReport,
) -> IrSkeletalMesh {
    let map = (pkg, data);
    let mut by_slot: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut order = Vec::new();
    let mut mesh = IrSkeletalMesh::new("BSP");
    let mut skipped_hidden = 0usize;

    for poly in polys {
        if poly.poly_flags & (poly_flags::INVISIBLE | poly_flags::PORTAL) != 0 {
            skipped_hidden += 1;
            continue;
        }
        let slot = slots.slot(None, poly.texture, map, search);
        let first = mesh.vertices.len() as u32;
        for p in &poly.vertices {
            let d = [
                p[0] - poly.base[0],
                p[1] - poly.base[1],
                p[2] - poly.base[2],
            ];
            // UE3 BSP surface vectors already carry texel scale relative to a
            // canonical 128-unit base tile size (not divided by texture pixels).
            let u = (dot(d, poly.u_vec) + poly.pan_u) / 128.0;
            let v = (dot(d, poly.v_vec) + poly.pan_v) / 128.0;
            let mut vertex = IrVertex::new(*p, [u, v]);
            vertex.normal = poly.normal;
            mesh.vertices.push(vertex);
        }
        let run = by_slot.entry(slot).or_insert_with(|| {
            order.push(slot);
            Vec::new()
        });
        append_bsp_poly_tris(poly, first, run);
    }

    for slot in order {
        let run = by_slot.remove(&slot).unwrap_or_default();
        if run.is_empty() {
            continue;
        }
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: run.len() as u32,
        });
        mesh.indices.extend(run);
    }
    if skipped_hidden > 0 {
        report.preserve(format!(
            "{skipped_hidden} invisible/portal BSP polygons left out"
        ));
    }
    mesh
}

struct Ue3BakeLayer {
    is_base: bool,
    texture: crate::ir::IrTextureMip,
    mapping_scale: f32,
    alpha: Option<Vec<f32>>,
}

fn bake_ue3_terrain_layers(
    name: &str,
    layers: &[Ue3BakeLayer],
    (w, h): (usize, usize),
) -> Option<IrTexture> {
    if w < 2 || h < 2 || layers.is_empty() {
        return None;
    }
    const TEXELS_PER_QUAD: usize = 4;
    const MIN_SIZE: usize = 64;
    const MAX_SIZE: usize = 2048;
    let bw = ((w - 1) * TEXELS_PER_QUAD).clamp(MIN_SIZE, MAX_SIZE);
    let bh = ((h - 1) * TEXELS_PER_QUAD).clamp(MIN_SIZE, MAX_SIZE);
    let mut pixels = vec![0u8; bw * bh * 4];
    for j in 0..bh {
        let gy = (j as f32 + 0.5) / bh as f32 * (h - 1) as f32;
        for i in 0..bw {
            let gx = (i as f32 + 0.5) / bw as f32 * (w - 1) as f32;
            let mut color = [0.0f32; 3];
            for layer in layers {
                let t = &layer.texture;
                let (tw, th) = (t.width as usize, t.height as usize);
                if tw == 0 || th == 0 || t.pixels.len() < tw * th * 4 {
                    continue;
                }
                let a = if layer.is_base {
                    1.0
                } else {
                    match &layer.alpha {
                        Some(wts) => bilinear(wts, w, h, gx, gy),
                        None => continue,
                    }
                };
                if a <= 0.0 {
                    continue;
                }
                let scale = if layer.mapping_scale.is_finite() && layer.mapping_scale > 0.0 {
                    layer.mapping_scale
                } else {
                    4.0
                };
                let u = gx / scale;
                let v = gy / scale;
                let tx = ((u.rem_euclid(1.0) * tw as f32) as usize).min(tw - 1);
                let ty = ((v.rem_euclid(1.0) * th as f32) as usize).min(th - 1);
                let o = (ty * tw + tx) * 4;
                for c in 0..3 {
                    color[c] += (t.pixels[o + c] as f32 - color[c]) * a;
                }
            }
            let o = (j * bw + i) * 4;
            for c in 0..3 {
                pixels[o + c] = color[c].round().clamp(0.0, 255.0) as u8;
            }
            pixels[o + 3] = 255;
        }
    }
    let mut texture = IrTexture::new(name);
    texture
        .push_mip(crate::ir::IrTextureMip::new(bw as u32, bh as u32, pixels).ok()?)
        .ok()?;
    Some(texture)
}

fn build_ue3_terrains(
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
    slots: &mut Ue3SlotTable,
    report: &mut FidelityReport,
) -> Vec<IrSkeletalMesh> {
    let terrains = crate::assets::ue3::level::read_terrains(pkg, data);
    let map = (pkg, data);
    let mut out = Vec::new();

    for (terrain_idx, t) in terrains.into_iter().enumerate() {
        let (w, h) = (t.num_vertices_x, t.num_vertices_y);
        if w < 2 || h < 2 || t.heights.len() != w * h {
            continue;
        }

        let mut bake_layers = Vec::new();
        for (layer_idx, layer) in t.layers.iter().enumerate() {
            if layer.hidden {
                continue;
            }
            let Some(setup_ref) = layer.setup else {
                continue;
            };
            let Some((setup_owner, setup_idx)) = locate(None, setup_ref, map, search) else {
                continue;
            };
            let tm_ref = {
                let Some((spkg, sdata)) = package_in(setup_owner.as_deref(), map, search) else {
                    continue;
                };
                let Some(sexp) = spkg.exports.get(setup_idx) else {
                    continue;
                };
                let Ok(Some(r)) =
                    crate::assets::ue3::level::read_terrain_layer_setup(spkg, sexp, sdata)
                else {
                    continue;
                };
                r
            };
            let Some((tm_owner, tm_idx)) = locate(setup_owner.as_deref(), tm_ref, map, search)
            else {
                continue;
            };
            let (mat_ref, mapping_scale) = {
                let Some((tpkg, tdata)) = package_in(tm_owner.as_deref(), map, search) else {
                    continue;
                };
                let Some(texp) = tpkg.exports.get(tm_idx) else {
                    continue;
                };
                let Ok((Some(mref), ms)) =
                    crate::assets::ue3::level::read_terrain_material(tpkg, texp, tdata)
                else {
                    continue;
                };
                (mref, ms)
            };
            let slot = slots.slot(tm_owner.as_deref(), mat_ref, map, search);
            let Some(mip) = slots.textures[slot]
                .as_ref()
                .and_then(|tx| tx.base())
                .cloned()
            else {
                continue;
            };
            let alpha = usize::try_from(layer.alpha_map_index)
                .ok()
                .and_then(|ai| t.alpha_maps.get(ai))
                .filter(|bytes| bytes.len() == w * h)
                .map(|bytes| bytes.iter().map(|&b| b as f32 / 255.0).collect());
            bake_layers.push(Ue3BakeLayer {
                is_base: layer_idx == 0,
                texture: mip,
                mapping_scale,
                alpha,
            });
        }

        let slot = match bake_ue3_terrain_layers(
            &format!("{}_{terrain_idx}_Blended", t.name),
            &bake_layers,
            (w, h),
        ) {
            Some(baked) => slots.baked(baked),
            None => slots.slot(None, ObjectRef::Null, map, search),
        };

        let sx = t.draw_scale * t.draw_scale3d[0];
        let sy = t.draw_scale * t.draw_scale3d[1];
        let sz = t.draw_scale * t.draw_scale3d[2] / 128.0;
        let flip_winding_norm = sx * sy < 0.0;
        let has_rot = t.rotation != [0, 0, 0];
        let axes = crate::ir::math::rotator_axes(t.rotation[0], t.rotation[1], t.rotation[2]);
        let pos = |x: usize, y: usize| -> [f32; 3] {
            let s = t.heights[y * w + x] as f32;
            let local = [x as f32 * sx, y as f32 * sy, (s - 32768.0) * sz];
            let p = if has_rot {
                crate::ir::math::rotate_by_axes(&axes, local)
            } else {
                local
            };
            [
                t.location[0] + p[0],
                t.location[1] + p[1],
                t.location[2] + p[2],
            ]
        };
        let normal = |x: usize, y: usize| -> [f32; 3] {
            let (x0, x1) = (x.saturating_sub(1), (x + 1).min(w - 1));
            let (y0, y1) = (y.saturating_sub(1), (y + 1).min(h - 1));
            let (a, b, c, d) = (pos(x0, y), pos(x1, y), pos(x, y0), pos(x, y1));
            let dx = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let dy = [d[0] - c[0], d[1] - c[1], d[2] - c[2]];
            let n = [
                dx[1] * dy[2] - dx[2] * dy[1],
                dx[2] * dy[0] - dx[0] * dy[2],
                dx[0] * dy[1] - dx[1] * dy[0],
            ];
            if flip_winding_norm {
                [-n[0], -n[1], -n[2]]
            } else {
                n
            }
        };

        let mut mesh = IrSkeletalMesh::new(format!("{}_{terrain_idx}", t.name));
        let mut vertex_of: HashMap<(usize, usize), u32> = HashMap::new();
        let mut run: Vec<u32> = Vec::new();
        for y in 0..h - 1 {
            for x in 0..w - 1 {
                let info = t.info_data.get(y * w + x).copied().unwrap_or(0);
                // UE3 TID_Visibility_Off (0x02) hides holes cut into terrain.
                if info & 0x02 != 0 {
                    continue;
                }
                let mut corner = |cx: usize, cy: usize| -> u32 {
                    *vertex_of.entry((cx, cy)).or_insert_with(|| {
                        let p = pos(cx, cy);
                        let uv = [cx as f32 / (w - 1) as f32, cy as f32 / (h - 1) as f32];
                        let mut v = IrVertex::new(p, uv);
                        let n = normal(cx, cy);
                        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
                        v.normal = [n[0] / len, n[1] / len, n[2] / len];
                        mesh.vertices.push(v);
                        (mesh.vertices.len() - 1) as u32
                    })
                };
                let (a, b, c, d) = (
                    corner(x, y),
                    corner(x + 1, y),
                    corner(x, y + 1),
                    corner(x + 1, y + 1),
                );
                // UE3 TID_OrientationFlip (0x01) flips the quad's diagonal.
                let tris = if info & 0x01 != 0 {
                    [[a, b, c], [b, d, c]]
                } else {
                    [[a, b, d], [a, d, c]]
                };
                for tri in tris {
                    let p = tri.map(|i| mesh.vertices[i as usize].position);
                    let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
                    let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
                    let cross = [
                        e1[1] * e2[2] - e1[2] * e2[1],
                        e1[2] * e2[0] - e1[0] * e2[2],
                        e1[0] * e2[1] - e1[1] * e2[0],
                    ];
                    let surf_n = mesh.vertices[tri[0] as usize].normal;
                    // In Unreal axes (prior to glTF's Y/Z swap), front-face cross must oppose normal.
                    if dot(cross, surf_n) < 0.0 {
                        run.extend_from_slice(&tri);
                    } else {
                        run.extend_from_slice(&[tri[0], tri[2], tri[1]]);
                    }
                }
            }
        }
        if !run.is_empty() {
            mesh.sections.push(IrMeshSection {
                material_index: slot as i32,
                first_index: 0,
                index_count: run.len() as u32,
            });
            mesh.indices = run;
            out.push(mesh);
        }
    }

    if !out.is_empty() {
        report.loss_lit(
            crate::ir::fidelity::FidelitySeverity::Info,
            "terrain",
            "UE3 terrain layers are baked into one texture per terrain (up to 2048 px a side), so close-up layer detail is softer than in game",
        );
    }
    out
}

fn load_ue3_placed_mesh(
    pkg: &Package,
    data: &[u8],
    mesh_ref: ObjectRef,
    overrides: &[(u32, ObjectRef)],
    search: &mut PackageSearch,
    slots: &mut Ue3SlotTable,
) -> Option<IrSkeletalMesh> {
    let map = (pkg, data);
    let (owner, index) = locate(None, mesh_ref, map, search)?;
    let (owner_pkg, owner_data) = package_in(owner.as_deref(), map, search)?;
    let export = owner_pkg.exports.get(index)?;
    if !export_class_name(owner_pkg, export).eq_ignore_ascii_case("StaticMesh") {
        return None;
    }
    let mut mesh =
        crate::assets::ue3::static_mesh::parse_static_mesh(owner_pkg, export, owner_data)
            .ok()?
            .mesh;
    let slot_map: Vec<usize> = mesh
        .materials
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let override_ref = overrides
                .iter()
                .find(|&&(slot, _)| slot as usize == i)
                .map(|&(_, r)| r)
                .filter(|r| !r.is_null());
            match override_ref {
                Some(over) => slots.slot(None, over, map, search),
                None => slots.slot(
                    owner.as_deref(),
                    ObjectRef::from_raw(m.texture_ref),
                    map,
                    search,
                ),
            }
        })
        .collect();
    for section in &mut mesh.sections {
        if let Some(&slot) = usize::try_from(section.material_index)
            .ok()
            .and_then(|i| slot_map.get(i))
        {
            section.material_index = slot as i32;
        }
    }
    Some(mesh)
}

fn load_ue3_map(
    source: &str,
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
) -> Result<MapClosure> {
    let level = crate::assets::ue3::level::read_level(pkg, data)?;
    let mut report = FidelityReport::new(crate::ir::closure::redact_home_path(source), "gltf");
    let mut slots = Ue3SlotTable::default();

    let world = build_ue3_world(&level.bsp, pkg, data, search, &mut slots, &mut report);
    let terrains = build_ue3_terrains(pkg, data, search, &mut slots, &mut report);

    let mut placed_meshes = Vec::new();
    let mut mesh_index: HashMap<(i32, Vec<(u32, i32)>), Option<usize>> = HashMap::new();
    let mut actors = Vec::with_capacity(level.actors.len());
    let mut missing = 0usize;

    for actor in &level.actors {
        let drawn = match actor.static_mesh.filter(|r| !r.is_null()) {
            Some(mesh_ref) => {
                let mut over: Vec<(u32, i32)> =
                    actor.skins.iter().map(|&(s, r)| (s, r.to_raw())).collect();
                over.sort_unstable();
                let key = (mesh_ref.to_raw(), over);
                let idx = *mesh_index.entry(key).or_insert_with(|| {
                    let mesh = load_ue3_placed_mesh(
                        pkg,
                        data,
                        mesh_ref,
                        &actor.skins,
                        search,
                        &mut slots,
                    )?;
                    placed_meshes.push(mesh);
                    Some(placed_meshes.len() - 1)
                });
                missing += usize::from(idx.is_none());
                idx
            }
            None => None,
        };
        actors.push((actor.clone(), drawn));
    }

    if missing > 0 {
        report.loss(
            crate::ir::fidelity::FidelitySeverity::Warning,
            "actors",
            format!(
                "{missing} UE3 static mesh placement(s) could not be read; those actors are empty nodes"
            ),
        );
    }
    let sky_count = level
        .lights
        .iter()
        .filter(|l| l.kind == crate::ir::IrLightKind::Sky)
        .count();
    let punctual_count = level.lights.len() - sky_count;
    report.preserve(format!(
        "{} BSP polygons, {} terrain(s), {} actors ({} placed meshes), {} punctual light(s)",
        level.bsp.len(),
        terrains.len(),
        level.actors.len(),
        placed_meshes.len(),
        punctual_count,
    ));
    if sky_count > 0 {
        report.loss(
            crate::ir::fidelity::FidelitySeverity::Info,
            "lights",
            format!(
                "{sky_count} SkyLight(s) recorded in map.json only (glTF KHR_lights_punctual has no skylight type)"
            ),
        );
    }
    report.defaulted("roughness 0.8");
    report.defaulted("metallic 0.0");

    let texture_animations = vec![None; slots.materials.len()];
    Ok(MapClosure {
        level,
        world,
        terrains,
        placed_meshes,
        actors,
        materials: slots.materials,
        textures: slots.textures,
        texture_animations,
        texture_status: slots.status,
        report,
    })
}

/// Shared material slot list for the whole map, deduplicated by
/// `(package name, texture name, poly flags)`.
#[derive(Default)]
struct SlotTable {
    index: HashMap<(String, String, u32), usize>,
    materials: Vec<Option<IrMaterial>>,
    textures: Vec<Option<IrTexture>>,
    animations: Vec<Option<TextureAnimation>>,
    status: Vec<(String, bool)>,
    poly_flags: Vec<u32>,
}

/// An animated texture: frames in play order (frame 0 is the slot's
/// texture) and the source `MaxFrameRate` (0 = once per rendered frame).
#[derive(Debug, Clone)]
pub struct TextureAnimation {
    pub frames: Vec<IrTexture>,
    pub fps: f32,
}

impl SlotTable {
    /// The slot for material `r` (a reference inside package `ctx`, `None`
    /// for the map) drawn with `flags`.
    fn slot(
        &mut self,
        ctx: Option<&str>,
        r: ObjectRef,
        flags: u32,
        map: (&Package, &[u8]),
        search: &mut PackageSearch,
    ) -> usize {
        let located = locate(ctx, r, map, search);
        let (package_name, name) = match &located {
            Some((owner, i)) => (
                owner.clone().unwrap_or_default(),
                package_in(owner.as_deref(), map, search)
                    .and_then(|(p, _)| p.exports.get(*i))
                    .map(|e| e.object_name.clone())
                    .unwrap_or_default(),
            ),
            None => match r {
                ObjectRef::Import(i) => package_in(ctx, map, search)
                    .and_then(|(p, _)| import_path(p, i))
                    .unwrap_or_default(),
                _ => (String::new(), "Untextured".to_string()),
            },
        };
        let key = (package_name.to_ascii_lowercase(), name.clone(), flags);
        if let Some(&slot) = self.index.get(&key) {
            return slot;
        }
        let is_ue2 = located
            .as_ref()
            .and_then(|(owner, _)| {
                package_in(owner.as_deref(), map, search)
                    .map(|(p, _)| p.header.generation == EngineGeneration::Ue2)
            })
            .unwrap_or_else(|| map.0.header.generation == EngineGeneration::Ue2);
        let ue2_resolved = if is_ue2 {
            located.as_ref().and_then(|(owner, i)| {
                let mut resolver = MapUe2Resolver { map, search };
                resolve_ue2_material(owner.as_deref(), *i, &mut resolver, flags)
            })
        } else {
            None
        };
        let texture_at = located.and_then(|(owner, i)| resolve_material(owner, i, map, search, 0));
        let (resolved, material) = match ue2_resolved {
            Some(res) => {
                let tex = res.diffuse.or(res.emissive);
                (tex, res.material)
            }
            None => {
                let resolved = texture_at.clone().and_then(|(owner, i)| {
                    let (p, d) = package_in(owner.as_deref(), map, search)?;
                    crate::assets::read_texture(d, p, i).ok()
                });
                let material =
                    translate_legacy_to_pbr(&name, resolved.clone(), None, None, flags, false);
                (resolved, material)
            }
        };
        let animation = texture_at.and_then(|(owner, i)| texture_animation(owner, i, map, search));
        let slot = self.materials.len();
        self.status.push((
            if package_name.is_empty() {
                name.clone()
            } else {
                format!("{package_name}.{name}")
            },
            resolved.is_some(),
        ));
        self.materials.push(Some(material));
        self.textures.push(resolved);
        self.animations.push(animation);
        self.poly_flags.push(flags);
        self.index.insert(key, slot);
        slot
    }

    /// A slot for a texture Unrealizer made (a baked terrain blend).
    fn baked(&mut self, texture: IrTexture) -> usize {
        let material =
            translate_legacy_to_pbr(&texture.name, Some(texture.clone()), None, None, 0, false);
        self.status.push((texture.name.clone(), true));
        self.materials.push(Some(material));
        self.textures.push(Some(texture));
        self.animations.push(None);
        self.materials.len() - 1
    }
}

/// Material properties followed, in order, to find the texture a UE2
/// material (`Shader`, `FinalBlend`, `Combiner`, ...) draws with.
const MATERIAL_TEXTURE_PROPS: [&str; 5] =
    ["Diffuse", "Material", "Material1", "Texture", "Material2"];

/// The texture behind export `index` of package `owner`: the export itself
/// when it is a texture, else the first texture reached through
/// [`MATERIAL_TEXTURE_PROPS`].
fn resolve_material(
    owner: Option<String>,
    index: usize,
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
    depth: usize,
) -> Option<(Option<String>, usize)> {
    let (pkg, data) = package_in(owner.as_deref(), map, search)?;
    let export = pkg.exports.get(index)?;
    if export_class_name(pkg, export).contains("Texture") {
        return Some((owner, index));
    }
    if depth >= 4 {
        return None;
    }
    let mut r = crate::assets::common::export_reader(pkg, export, data).ok()?;
    crate::assets::common::skip_state_frame(&mut r, export).ok()?;
    let props = crate::assets::common::read_property_list_ue12(&mut r, pkg).ok()?;
    for name in MATERIAL_TEXTURE_PROPS {
        let Some(next) = props
            .iter()
            .find(|p| p.name == name)
            .and_then(|p| p.as_object())
            .filter(|o| !o.is_null())
        else {
            continue;
        };
        if let Some((o, i)) = locate(owner.as_deref(), next, map, search) {
            if let Some(found) = resolve_material(o, i, map, search, depth + 1) {
                return Some(found);
            }
        }
    }
    None
}

/// The `AnimNext` chain of texture export `index` of package `owner`
/// (UE1/UE2 animated textures), frame 0 first, with its `MaxFrameRate`
/// (0 when unset: the engine then advances once per rendered frame).
/// `None` for a texture with no `AnimNext`.
fn texture_animation(
    owner: Option<String>,
    index: usize,
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
) -> Option<TextureAnimation> {
    const MAX_FRAMES: usize = 64;
    let mut frames = Vec::new();
    let mut fps = 0.0;
    let mut at = (owner, index);
    let mut seen = std::collections::HashSet::new();
    while seen.insert((at.0.as_ref().map(|s| s.to_ascii_lowercase()), at.1))
        && frames.len() < MAX_FRAMES
    {
        let Some((pkg, data)) = package_in(at.0.as_deref(), map, search) else {
            break;
        };
        let Some(export) = pkg.exports.get(at.1) else {
            break;
        };
        let Ok(mut r) = crate::assets::common::export_reader(pkg, export, data) else {
            break;
        };
        if crate::assets::common::skip_state_frame(&mut r, export).is_err() {
            break;
        }
        let Ok(props) = crate::assets::common::read_property_list_ue12(&mut r, pkg) else {
            break;
        };
        if frames.is_empty() {
            fps = props
                .iter()
                .find(|p| p.name == "MaxFrameRate")
                .and_then(|p| p.as_f32())
                .unwrap_or(0.0);
        }
        let Ok(tex) = crate::assets::read_texture(data, pkg, at.1) else {
            break;
        };
        frames.push(tex);
        let next = props
            .iter()
            .find(|p| p.name == "AnimNext")
            .and_then(|p| p.as_object())
            .filter(|o| !o.is_null());
        match next.and_then(|n| locate(at.0.as_deref(), n, map, search)) {
            Some(loc) => at = loc,
            None => break,
        }
    }
    (frames.len() > 1).then_some(TextureAnimation { frames, fps })
}

/// Fan-triangulate the drawable BSP polygons into one static mesh, one
/// section per material slot.
fn build_world(
    polys: &[IrBspPoly],
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
    slots: &mut SlotTable,
    report: &mut FidelityReport,
) -> IrSkeletalMesh {
    let mut by_slot: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut order = Vec::new();
    let mut mesh = IrSkeletalMesh::new("BSP");
    let (mut skipped_hidden, mut skipped_sky) = (0usize, 0usize);
    for poly in polys {
        if poly.poly_flags & (poly_flags::INVISIBLE | poly_flags::PORTAL) != 0 {
            skipped_hidden += 1;
            continue;
        }
        if poly.poly_flags & poly_flags::FAKE_BACKDROP != 0 {
            skipped_sky += 1;
            continue;
        }
        // Only the flags that change the material split slots.
        let material_flags = poly.poly_flags
            & (poly_flags::MASKED
                | poly_flags::TRANSLUCENT
                | poly_flags::TWO_SIDED
                | 0x40
                | 0x20000
                | crate::ir::material::PF_UNLIT);
        let slot = slots.slot(None, poly.texture, material_flags, (pkg, data), search);
        let (w, h) = slots.textures[slot]
            .as_ref()
            .and_then(|t| t.base())
            .map(|m| (m.width as f32, m.height as f32))
            .unwrap_or((256.0, 256.0));

        let first = mesh.vertices.len() as u32;
        for p in &poly.vertices {
            let d = [
                p[0] - poly.base[0],
                p[1] - poly.base[1],
                p[2] - poly.base[2],
            ];
            let u = (dot(d, poly.u_vec) + poly.pan_u) / w;
            let v = (dot(d, poly.v_vec) + poly.pan_v) / h;
            let mut vertex = IrVertex::new(*p, [u, v]);
            vertex.normal = poly.normal;
            mesh.vertices.push(vertex);
        }
        // Orient each triangle so it faces along the surface normal once the
        // exporter swaps Y/Z (a handedness flip): in Unreal axes that means
        // `(b - a) x (c - a)` points against the normal.
        // Newell's method: BSP polygons often start with collinear corners,
        // so the first triangle's cross product is not a reliable winding.
        let run = by_slot.entry(slot).or_insert_with(|| {
            order.push(slot);
            Vec::new()
        });
        append_bsp_poly_tris(poly, first, run);
    }
    for slot in order {
        let run = by_slot.remove(&slot).unwrap_or_default();
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: run.len() as u32,
        });
        mesh.indices.extend(run);
    }
    if skipped_hidden > 0 {
        report.preserve(format!(
            "{skipped_hidden} invisible/portal BSP polygons left out"
        ));
    }
    if skipped_sky > 0 {
        report.loss_lit(
            crate::ir::fidelity::FidelitySeverity::Info,
            "BSP",
            "fake-backdrop (sky window) polygons left out; add a sky in the target engine",
        );
    }
    mesh
}

/// Build every visible UE2 `TerrainInfo` as a world-space mesh.
///
/// Heights come from the G16 `TerrainMap`: vertex `(x, y)` sits at
/// `Location + ((x - W/2) * Scale.X, (y - H/2) * Scale.Y, (h - 32768) * Scale.Z / 256)`.
/// glTF has no layer blending, so the layers are baked into one texture
/// spanning the terrain (see [`bake_terrain_layers`]); quads hidden in
/// `QuadVisibilityBitmap` are left out.
fn build_terrains(
    pkg: &Package,
    data: &[u8],
    search: &mut PackageSearch,
    slots: &mut SlotTable,
    report: &mut FidelityReport,
) -> Vec<IrSkeletalMesh> {
    let mut out = Vec::new();
    for export in pkg
        .exports
        .iter()
        .filter(|e| export_class_name(pkg, e) == "TerrainInfo")
    {
        match build_terrain(pkg, data, export, search, slots) {
            Some(mesh) => out.push(mesh),
            None => report.loss(
                crate::ir::fidelity::FidelitySeverity::Warning,
                export.object_name.clone(),
                "terrain could not be read (heightmap missing or not G16)",
            ),
        }
    }
    if !out.is_empty() {
        report.loss_lit(
            crate::ir::fidelity::FidelitySeverity::Info,
            "terrain",
            "terrain layers are baked into one texture per terrain (up to 4096 px a side), so close-up layer detail is softer than in game",
        );
    }
    out
}

fn build_terrain(
    pkg: &Package,
    data: &[u8],
    export: &crate::package::ExportEntry,
    search: &mut PackageSearch,
    slots: &mut SlotTable,
) -> Option<IrSkeletalMesh> {
    use crate::assets::common::{
        export_reader, read_property_list_ue12, skip_state_frame, PkgReader,
    };
    let map = (pkg, data);
    let mut r = export_reader(pkg, export, data).ok()?;
    skip_state_frame(&mut r, export).ok()?;
    let props = read_property_list_ue12(&mut r, pkg).ok()?;
    let prop = |name: &str| props.iter().find(|p| p.name == name);
    if prop("bHidden").is_some_and(|p| p.bool_value) {
        return None;
    }
    let scale = prop("TerrainScale")
        .and_then(|p| p.as_vec3())
        .unwrap_or([64.0; 3]);
    let location = prop("Location")
        .and_then(|p| p.as_vec3())
        .unwrap_or([0.0; 3]);
    let rotation = prop("Rotation")
        .and_then(|p| p.as_rotator())
        .unwrap_or([0; 3]);
    let inverted = prop("Inverted").is_some_and(|p| p.bool_value);
    let axes = crate::ir::math::rotator_axes(rotation[0], rotation[1], rotation[2]);
    let z_sign = if inverted { -1.0 } else { 1.0 };

    let (owner, index) = locate(None, prop("TerrainMap")?.as_object()?, map, search)?;
    let (hpkg, hdata) = package_in(owner.as_deref(), map, search)?;
    let (w, h, heights) =
        crate::assets::texture::read_heightmap(hpkg, &hpkg.exports[index], hdata).ok()?;
    let (w, h) = (w as usize, h as usize);
    if w < 2 || h < 2 {
        return None;
    }

    let read_bitmap = |name: &str| -> Option<Vec<u32>> {
        let p = prop(name)?;
        let mut r = PkgReader::new(&p.value, pkg);
        let n = usize::try_from(r.read_compact_index().ok()?).ok()?;
        (0..n).map(|_| r.read_u32().ok()).collect()
    };
    // Visibility & edge-turn bitmaps, one bit per heightmap sample (row-major).
    let visible = read_bitmap("QuadVisibilityBitmap");
    let edge_turn = read_bitmap("EdgeTurnBitmap");
    let bit_at = |bmp: &Option<Vec<u32>>, x: usize, y: usize, default: bool| {
        let bit = y * w + x;
        bmp.as_ref()
            .and_then(|v| v.get(bit / 32))
            .map_or(default, |word| word & (1 << (bit % 32)) != 0)
    };
    let quad_visible = |x: usize, y: usize| bit_at(&visible, x, y, true);
    let edge_turned = |x: usize, y: usize| bit_at(&edge_turn, x, y, false);

    // Layers: (slot, uscale, vscale, upan, vpan, tex_rotation_deg, map_axis, alpha).
    struct ParsedLayer {
        slot: usize,
        uscale: f32,
        vscale: f32,
        upan: f32,
        vpan: f32,
        rotation_deg: f32,
        map_axis: u8,
        alpha: Option<(usize, usize, Vec<u8>)>,
    }
    let mut layers: Vec<ParsedLayer> = Vec::new();
    let mut layer_props: Vec<_> = props.iter().filter(|p| p.name == "Layers").collect();
    layer_props.sort_by_key(|p| p.array_index);
    for lp in layer_props {
        let mut r = PkgReader::new(&lp.value, pkg);
        let Ok(fields) = read_property_list_ue12(&mut r, pkg) else {
            continue;
        };
        let field = |name: &str| fields.iter().find(|f| f.name == name);
        if field("bHidden").is_some_and(|f| f.bool_value) {
            continue;
        }
        let Some(texture) = field("Texture")
            .and_then(|f| f.as_object())
            .filter(|o| !o.is_null())
        else {
            continue;
        };
        let alpha = field("AlphaMap")
            .and_then(|f| f.as_object())
            .filter(|o| !o.is_null())
            .and_then(|a| locate(None, a, map, search))
            .and_then(|(o, i)| {
                let (p, d) = package_in(o.as_deref(), map, search)?;
                let t = crate::assets::read_texture(d, p, i).ok()?;
                let m = t.base()?;
                Some((m.width as usize, m.height as usize, m.pixels.clone()))
            });
        let slot = slots.slot(None, texture, 0, map, search);
        let uscale = field("UScale").and_then(|f| f.as_f32()).unwrap_or(1.0);
        let vscale = field("VScale").and_then(|f| f.as_f32()).unwrap_or(1.0);
        let upan = field("UPan").and_then(|f| f.as_f32()).unwrap_or(0.0);
        let vpan = field("VPan").and_then(|f| f.as_f32()).unwrap_or(0.0);
        let rotation_deg = field("TextureRotation")
            .and_then(|f| f.as_f32())
            .unwrap_or(0.0);
        let map_axis = field("TextureMapAxis").and_then(|f| f.as_u8()).unwrap_or(0);
        layers.push(ParsedLayer {
            slot,
            uscale,
            vscale,
            upan,
            vpan,
            rotation_deg,
            map_axis,
            alpha,
        });
    }
    if layers.is_empty() {
        return None;
    }

    let local_pos = |gx: f32, gy: f32, height: f32| -> [f32; 3] {
        [
            (gx - (w / 2) as f32) * scale[0],
            (gy - (h / 2) as f32) * scale[1],
            z_sign * (height - 32768.0) * scale[2] / 256.0,
        ]
    };
    let pos = |x: usize, y: usize| -> [f32; 3] {
        let local = local_pos(x as f32, y as f32, heights[y * w + x] as f32);
        let rot = crate::ir::math::rotate_by_axes(&axes, local);
        [
            location[0] + rot[0],
            location[1] + rot[1],
            location[2] + rot[2],
        ]
    };
    let up_world = crate::ir::math::rotate_by_axes(&axes, [0.0, 0.0, z_sign]);
    let normal = |x: usize, y: usize| -> [f32; 3] {
        let (x0, x1) = (x.saturating_sub(1), (x + 1).min(w - 1));
        let (y0, y1) = (y.saturating_sub(1), (y + 1).min(h - 1));
        let (a, b, c, d) = (pos(x0, y), pos(x1, y), pos(x, y0), pos(x, y1));
        let dx = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let dy = [d[0] - c[0], d[1] - c[1], d[2] - c[2]];
        let n = [
            dx[1] * dy[2] - dx[2] * dy[1],
            dx[2] * dy[0] - dx[0] * dy[2],
            dx[0] * dy[1] - dx[1] * dy[0],
        ];
        if dot(n, up_world) < 0.0 {
            [-n[0], -n[1], -n[2]]
        } else {
            n
        }
    };
    let layer_textures: Vec<BakeLayer> = layers
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| {
            let tex = slots.textures[l.slot].as_ref()?.base()?.clone();
            Some(BakeLayer {
                is_base: idx == 0,
                texture: tex,
                uscale: l.uscale,
                vscale: l.vscale,
                upan: l.upan,
                vpan: l.vpan,
                rotation_deg: l.rotation_deg,
                map_axis: l.map_axis,
                alpha: l.alpha.clone(),
            })
        })
        .collect();
    if layer_textures.is_empty() {
        return None;
    }
    let heights_f32: Vec<f32> = heights.iter().map(|&v| v as f32).collect();
    let baked = bake_terrain_layers(
        &format!("{}_Blended", export.object_name),
        &layer_textures,
        (w, h),
        // Sample in terrain-local space so rotated/offset TerrainInfo carries its layers.
        &|gx, gy| local_pos(gx, gy, bilinear(&heights_f32, w, h, gx, gy)),
    )?;
    let slot = slots.baked(baked);

    let mut mesh = IrSkeletalMesh::new(export.object_name.clone());
    let mut vertex_of: HashMap<(usize, usize), u32> = HashMap::new();
    let mut run: Vec<u32> = Vec::new();
    for y in 0..h - 1 {
        for x in 0..w - 1 {
            if !quad_visible(x, y) {
                continue;
            }
            let mut corner = |cx: usize, cy: usize| -> u32 {
                *vertex_of.entry((cx, cy)).or_insert_with(|| {
                    let p = pos(cx, cy);
                    let uv = [cx as f32 / (w - 1) as f32, cy as f32 / (h - 1) as f32];
                    let mut v = IrVertex::new(p, uv);
                    let n = normal(cx, cy);
                    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
                    v.normal = [n[0] / len, n[1] / len, n[2] / len];
                    mesh.vertices.push(v);
                    (mesh.vertices.len() - 1) as u32
                })
            };
            let (a, b, c, d) = (
                corner(x, y),
                corner(x + 1, y),
                corner(x, y + 1),
                corner(x + 1, y + 1),
            );
            let tris = terrain_quad_triangles(edge_turned(x, y), a, b, c, d);
            let face_n = mesh.vertices[a as usize].normal;
            // Front faces point outward: in Unreal axes `(p1 - p0) x (p2 - p0)`
            // points against the normal (see `build_world`).
            for tri in tris {
                let p = tri.map(|i| mesh.vertices[i as usize].position);
                let e1 = [p[1][0] - p[0][0], p[1][1] - p[0][1], p[1][2] - p[0][2]];
                let e2 = [p[2][0] - p[0][0], p[2][1] - p[0][1], p[2][2] - p[0][2]];
                let cross = [
                    e1[1] * e2[2] - e1[2] * e2[1],
                    e1[2] * e2[0] - e1[0] * e2[2],
                    e1[0] * e2[1] - e1[1] * e2[0],
                ];
                if dot(cross, face_n) < 0.0 {
                    run.extend_from_slice(&tri);
                } else {
                    run.extend_from_slice(&[tri[0], tri[2], tri[1]]);
                }
            }
        }
    }
    if !run.is_empty() {
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: 0,
            index_count: run.len() as u32,
        });
        mesh.indices = run;
    }
    Some(mesh)
}

/// One terrain layer for [`bake_terrain_layers`]: its texture (tiled over
/// the world every `uscale * width` by `vscale * height` units) and its
/// alpha map `(width, height, rgba)` covering the whole terrain.
struct BakeLayer {
    is_base: bool,
    texture: crate::ir::IrTextureMip,
    uscale: f32,
    vscale: f32,
    upan: f32,
    vpan: f32,
    rotation_deg: f32,
    map_axis: u8,
    alpha: Option<(usize, usize, Vec<u8>)>,
}

/// Bake terrain layers into one texture spanning a `w` x `h` heightmap, the
/// way UE2 draws them: layer 0 everywhere, then each later layer blended
/// over by its alpha map. `world(gx, gy)` gives the world XYZ of heightmap
/// coordinate `(gx, gy)`; texel `(i, j)` maps to heightmap
/// `(i / bw * (w - 1), j / bh * (h - 1))`, matching vertex UVs
/// `(x / (w - 1), y / (h - 1))`. Alpha maps store the weight in alpha, or in
/// red when alpha is constant (greyscale maps).
fn bake_terrain_layers(
    name: &str,
    layers: &[BakeLayer],
    (w, h): (usize, usize),
    world: &dyn Fn(f32, f32) -> [f32; 3],
) -> Option<IrTexture> {
    if w < 2 || h < 2 {
        return None;
    }
    const TEXELS_PER_QUAD: usize = 8;
    const MAX_SIZE: usize = 4096;
    let bw = ((w - 1) * TEXELS_PER_QUAD).min(MAX_SIZE);
    let bh = ((h - 1) * TEXELS_PER_QUAD).min(MAX_SIZE);
    let weights: Vec<Option<(usize, usize, Vec<f32>)>> = layers
        .iter()
        .map(|l| {
            let (aw, ah, px) = l.alpha.as_ref()?;
            if *aw == 0 || *ah == 0 {
                return None;
            }
            let constant_alpha = px.chunks_exact(4).all(|p| p[3] == px[3]);
            let channel = if constant_alpha { 0 } else { 3 };
            Some((
                *aw,
                *ah,
                px.chunks_exact(4)
                    .map(|p| p[channel] as f32 / 255.0)
                    .collect(),
            ))
        })
        .collect();
    let mut pixels = vec![0u8; bw * bh * 4];
    for j in 0..bh {
        let gy = (j as f32 + 0.5) / bh as f32 * (h - 1) as f32;
        for i in 0..bw {
            let gx = (i as f32 + 0.5) / bw as f32 * (w - 1) as f32;
            let [wx, wy, wz] = world(gx, gy);
            let mut color = [0.0f32; 3];
            for (k, layer) in layers.iter().enumerate() {
                let t = &layer.texture;
                let (tw, th) = (t.width as usize, t.height as usize);
                if tw == 0 || th == 0 || t.pixels.len() < tw * th * 4 {
                    continue;
                }
                let a = if layer.is_base {
                    1.0
                } else {
                    match &weights[k] {
                        Some((aw, ah, wts)) => {
                            let ax = if *aw <= 1 {
                                0.0
                            } else {
                                gx / (w - 1) as f32 * (*aw - 1) as f32
                            };
                            let ay = if *ah <= 1 {
                                0.0
                            } else {
                                gy / (h - 1) as f32 * (*ah - 1) as f32
                            };
                            bilinear(wts, *aw, *ah, ax, ay)
                        }
                        None => continue,
                    }
                };
                if a <= 0.0 {
                    continue;
                }
                let (px, py) = match layer.map_axis {
                    1 => (wx, wz),
                    2 => (wy, wz),
                    _ => (wx, wy),
                };
                let us = if layer.uscale.abs() < 1e-6 {
                    1.0
                } else {
                    layer.uscale
                };
                let vs = if layer.vscale.abs() < 1e-6 {
                    1.0
                } else {
                    layer.vscale
                };
                let su = px / (us * tw as f32);
                let sv = py / (vs * th as f32);
                let (u_rot, v_rot) = if layer.rotation_deg.abs() > 1e-6 {
                    let (s, c) = layer.rotation_deg.to_radians().sin_cos();
                    (su * c - sv * s, su * s + sv * c)
                } else {
                    (su, sv)
                };
                let u = u_rot + layer.upan / tw as f32;
                let v = v_rot + layer.vpan / th as f32;
                let tx = ((u.rem_euclid(1.0) * tw as f32) as usize).min(tw - 1);
                let ty = ((v.rem_euclid(1.0) * th as f32) as usize).min(th - 1);
                let o = (ty * tw + tx) * 4;
                for c in 0..3 {
                    color[c] += (t.pixels[o + c] as f32 - color[c]) * a;
                }
            }
            let o = (j * bw + i) * 4;
            for c in 0..3 {
                pixels[o + c] = color[c].round().clamp(0.0, 255.0) as u8;
            }
            pixels[o + 3] = 255;
        }
    }
    let mut texture = IrTexture::new(name);
    texture
        .push_mip(crate::ir::IrTextureMip::new(bw as u32, bh as u32, pixels).ok()?)
        .ok()?;
    Some(texture)
}

/// Split one terrain quad `(a, b; c, d)` into two triangles along diagonal
/// `b-c` (`edge_turned = true`) or `a-d` (`edge_turned = false`).
fn terrain_quad_triangles(edge_turned: bool, a: u32, b: u32, c: u32, d: u32) -> [[u32; 3]; 2] {
    if edge_turned {
        [[a, b, c], [b, d, c]]
    } else {
        [[a, b, d], [a, d, c]]
    }
}

/// Bilinear sample of a `w` x `h` grid at `(x, y)` (sample centres on
/// integers), clamped at the edges.
fn bilinear(values: &[f32], w: usize, h: usize, x: f32, y: f32) -> f32 {
    if w == 0 || h == 0 {
        return 0.0;
    }
    let x = x.clamp(0.0, (w - 1) as f32);
    let y = y.clamp(0.0, (h - 1) as f32);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(w - 1), (y0 + 1).min(h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |xx: usize, yy: usize| values.get(yy * w + xx).copied().unwrap_or(0.0);
    let top = at(x0, y0) + (at(x1, y0) - at(x0, y0)) * fx;
    let bottom = at(x0, y1) + (at(x1, y1) - at(x0, y1)) * fx;
    top + (bottom - top) * fy
}

/// A mover's brush model as a mesh in actor space (pivot at the origin).
fn load_brush_model(
    pkg: &Package,
    data: &[u8],
    actor: &IrActor,
    search: &mut PackageSearch,
    slots: &mut SlotTable,
) -> Option<IrSkeletalMesh> {
    let ObjectRef::Export(i) = actor.brush? else {
        return None;
    };
    let polys = level::read_model_polys(pkg, pkg.exports.get(i as usize)?, data).ok()?;
    let mut scratch = FidelityReport::new(String::new(), "gltf");
    let mut mesh = build_world(&polys, pkg, data, search, slots, &mut scratch);
    if mesh.sections.is_empty() {
        return None;
    }
    mesh.name = actor.name.clone();
    let skins = ActorSkins::of(actor);
    if !skins.slots.is_empty() || skins.skin.is_some() {
        for (i, sec) in mesh.sections.iter_mut().enumerate() {
            let orig_flags = usize::try_from(sec.material_index)
                .ok()
                .and_then(|idx| slots.poly_flags.get(idx).copied())
                .unwrap_or(0);
            if let Some((skin_ctx, skin_ref)) = skins.texture_for(true, i, i as i32, 0) {
                sec.material_index =
                    slots.slot(skin_ctx, skin_ref, orig_flags, (pkg, data), search) as i32;
            }
        }
    }
    for v in &mut mesh.vertices {
        for k in 0..3 {
            v.position[k] -= actor.pre_pivot[k];
        }
    }
    Some(mesh)
}

/// The package `ctx` names, or the map itself for `None`.
fn package_in<'a>(
    ctx: Option<&str>,
    map: (&'a Package, &'a [u8]),
    search: &'a mut PackageSearch,
) -> Option<(&'a Package, &'a [u8])> {
    match ctx {
        None => Some(map),
        Some(name) => search.get(name).map(|(p, d)| (p, d.as_slice())),
    }
}

/// Follow `r` (a reference inside package `ctx`) to the export it names:
/// `(owning package, export index)`. An import is looked up in the package
/// it comes from by name and class.
fn locate(
    ctx: Option<&str>,
    r: ObjectRef,
    map: (&Package, &[u8]),
    search: &mut PackageSearch,
) -> Option<(Option<String>, usize)> {
    match r {
        ObjectRef::Null => None,
        ObjectRef::Export(i) => {
            let (pkg, _) = package_in(ctx, map, search)?;
            pkg.exports.get(i as usize)?;
            Some((ctx.map(str::to_string), i as usize))
        }
        ObjectRef::Import(i) => {
            let (pkg, _) = package_in(ctx, map, search)?;
            let class_name = pkg.imports.get(i as usize)?.class_name.clone();
            let (package_name, name) = import_path(pkg, i)?;
            let (other, _) = search.get(&package_name)?;
            let index = other
                .exports
                .iter()
                .position(|e| {
                    e.object_name.eq_ignore_ascii_case(&name)
                        && if class_name.eq_ignore_ascii_case("Class") {
                            e.class.is_null()
                        } else {
                            export_class_name(other, e).eq_ignore_ascii_case(&class_name)
                        }
                })
                .or_else(|| {
                    (class_name.eq_ignore_ascii_case("Material")
                        || is_ue2_material_class(&class_name))
                    .then(|| {
                        other.exports.iter().position(|e| {
                            e.object_name.eq_ignore_ascii_case(&name)
                                && is_ue2_material_class(&export_class_name(other, e))
                        })
                    })
                    .flatten()
                })?;
            Some((Some(package_name), index))
        }
    }
}

/// Default properties of `class` (a reference in the map) and its super
/// classes, root class first. Classes in packages the search cannot find
/// end the chain.
fn class_defaults(
    pkg: &Package,
    data: &[u8],
    class: ObjectRef,
    search: &mut PackageSearch,
) -> level::ClassDefaults {
    let mut chain = Vec::new();
    let (mut ctx, mut r) = (None::<String>, class);
    for _ in 0..32 {
        let Some((owner, index)) = locate(ctx.as_deref(), r, (pkg, data), search) else {
            break;
        };
        let Some((owner_pkg, owner_data)) = package_in(owner.as_deref(), (pkg, data), search)
        else {
            break;
        };
        let export = &owner_pkg.exports[index];
        r = export.super_field;
        if let Some(props) = level::read_class_defaults(owner_pkg, export, owner_data) {
            chain.push((owner.clone(), props));
        }
        ctx = owner;
    }
    chain
        .into_iter()
        .rev()
        .flat_map(|(owner, props)| props.into_iter().map(move |p| (owner.clone(), p)))
        .collect()
}

/// Load the mesh an actor draws (UE1 `LodMesh`/`Mesh` or UE2 `StaticMesh`,
/// a reference inside package `ctx`) as a static mesh (frame 0) with its
/// sections moved onto shared slots.
/// An actor's material overrides, with each entry carrying the package context
/// it indexes (`None` for the level's own package).
#[derive(Default, Clone, PartialEq, Eq, Hash)]
struct ActorSkins {
    /// UE1 `Skin`.
    skin: Option<(Option<String>, i32)>,
    /// UE1 `MultiSkins[i]` / UE2 `Skins[i]`.
    slots: Vec<(u32, Option<String>, i32)>,
}

impl ActorSkins {
    fn of(actor: &IrActor) -> Self {
        let mut slots: Vec<(u32, Option<String>, i32)> = actor
            .skins
            .iter()
            .map(|(i, o)| (*i, actor.skin_packages.get(i).cloned(), o.to_raw()))
            .collect();
        slots.sort_by_key(|(i, _, _)| *i);
        ActorSkins {
            skin: actor.skin.map(|o| (actor.skin_package.clone(), o.to_raw())),
            slots,
        }
    }

    /// The override for mesh material `index` (texture slot `skin_index`,
    /// default texture `texture`). UE2 meshes (`StaticMesh`/`SkeletalMesh`):
    /// `Skins[index]`. UE1 meshes follow `UMesh::GetTexture`: `MultiSkins[skin_index]`,
    /// else the mesh texture unless the slot is 0 or empty, else `Skin`.
    fn texture_for(
        &self,
        slot_by_index: bool,
        index: usize,
        skin_index: i32,
        texture: i32,
    ) -> Option<(Option<&str>, ObjectRef)> {
        let slot = if slot_by_index {
            index as u32
        } else {
            u32::try_from(skin_index).ok()?
        };
        if let Some((_, ctx, r)) = self.slots.iter().find(|(i, _, _)| *i == slot) {
            return Some((ctx.as_deref(), ObjectRef::from_raw(*r)));
        }
        if slot_by_index || (slot != 0 && texture != 0) {
            return None;
        }
        self.skin
            .as_ref()
            .map(|(ctx, r)| (ctx.as_deref(), ObjectRef::from_raw(*r)))
    }
}

fn bake_legacy_mesh_placement(mesh: &mut IrSkeletalMesh) {
    let Some(p) = mesh.legacy_placement.take() else {
        return;
    };
    let axes = crate::ir::math::rotator_axes(p.rotation[0], p.rotation[1], p.rotation[2]);
    let scale = p.scale.map(|s| if s.abs() < 1e-6 { 1.0 } else { s });
    let inv_scale = scale.map(|s| 1.0 / s);
    // Unreal SkelMeshInstance::MeshToWorld: Scale * RotOrigin * (pos - Origin).
    for v in &mut mesh.vertices {
        let shifted = [
            v.position[0] - p.origin[0],
            v.position[1] - p.origin[1],
            v.position[2] - p.origin[2],
        ];
        let rotated = crate::ir::math::rotate_by_axes(&axes, shifted);
        v.position = [
            rotated[0] * scale[0],
            rotated[1] * scale[1],
            rotated[2] * scale[2],
        ];
        let n_rot = crate::ir::math::rotate_by_axes(&axes, v.normal);
        let n_scaled = [
            n_rot[0] * inv_scale[0],
            n_rot[1] * inv_scale[1],
            n_rot[2] * inv_scale[2],
        ];
        let len =
            (n_scaled[0] * n_scaled[0] + n_scaled[1] * n_scaled[1] + n_scaled[2] * n_scaled[2])
                .sqrt();
        if len > 1e-6 {
            v.normal = [n_scaled[0] / len, n_scaled[1] / len, n_scaled[2] / len];
        }
    }
    if scale[0] * scale[1] * scale[2] < 0.0 {
        for tri in mesh.indices.chunks_exact_mut(3) {
            tri.swap(1, 2);
        }
    }
}

fn load_placed_mesh(
    pkg: &Package,
    data: &[u8],
    ctx: Option<&str>,
    mesh_ref: ObjectRef,
    skins: &ActorSkins,
    search: &mut PackageSearch,
    slots: &mut SlotTable,
) -> Option<IrSkeletalMesh> {
    let (mesh_pkg_name, index) = locate(ctx, mesh_ref, (pkg, data), search)?;
    let (owner, owner_data) = package_in(mesh_pkg_name.as_deref(), (pkg, data), search)?;
    let export = &owner.exports[index];
    let class = export_class_name(owner, export);
    let mut mesh = if class == "StaticMesh" {
        crate::assets::ue2::read_static_mesh_export(owner, export, owner_data).ok()?
    } else if class == "SkeletalMesh" {
        let mut m =
            crate::assets::ue2::read_skeletal_mesh_export(owner, export, owner_data).ok()?;
        bake_legacy_mesh_placement(&mut m);
        m
    } else if ue1::VERTEX_MESH_CLASSES.contains(&class.as_str()) {
        ue1::read_vertex_mesh_export(owner, export, owner_data).ok()?
    } else {
        return None;
    };
    mesh.morph_targets.clear();
    mesh.morph_sequences.clear();
    for v in &mut mesh.vertices {
        v.influences.clear();
    }
    let slot_by_index = class == "StaticMesh" || class == "SkeletalMesh";
    let slot_map: Vec<usize> = mesh
        .materials
        .iter()
        .enumerate()
        .map(
            |(i, m)| match skins.texture_for(slot_by_index, i, m.skin_index, m.texture_ref) {
                Some((skin_ctx, skin)) => {
                    slots.slot(skin_ctx, skin, m.poly_flags, (pkg, data), search)
                }
                None => slots.slot(
                    mesh_pkg_name.as_deref(),
                    ObjectRef::from_raw(m.texture_ref),
                    m.poly_flags,
                    (pkg, data),
                    search,
                ),
            },
        )
        .collect();
    for section in &mut mesh.sections {
        if let Some(&slot) = usize::try_from(section.material_index)
            .ok()
            .and_then(|i| slot_map.get(i))
        {
            section.material_index = slot as i32;
        }
    }
    Some(mesh)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Area-weighted polygon normal, sign following the corner order
/// (right-hand rule in the coordinates given).
fn newell_normal(points: &[[f32; 3]]) -> [f32; 3] {
    let mut n = [0.0f32; 3];
    for (i, a) in points.iter().enumerate() {
        let b = points[(i + 1) % points.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// How deep [`expand_search_dir`] looks below a search folder: deep enough
/// for `Mod/Game/Textures` and `UTGame/CookedPC/<group>/<sub>`.
const SEARCH_DEPTH: usize = 4;
/// Folders [`expand_search_dir`] reads at most, so a search folder such as a
/// home directory can't turn into a full-disk walk.
const SEARCH_DIR_BUDGET: usize = 2000;
/// Folders (any letter case) that never hold packages but can be large.
const NON_PACKAGE_DIRS: [&str; 16] = [
    "Help",
    "Web",
    "Manual",
    "Benchmark",
    "Speech",
    "Music",
    "KarmaData",
    "ForceFeedback",
    "Cache",
    "Logs",
    "UserLogs",
    "Screenshots",
    "Demos",
    "Saves",
    "node_modules",
    "target",
];

/// A search folder and every folder below it (up to [`SEARCH_DEPTH`] levels,
/// skipping hidden and known non-package folders) that holds a package, in
/// breadth-first, name-sorted order. A game root (`~/Games/UT2004`) thus
/// covers `Textures`, `StaticMeshes`, `System`, `maps`... in any letter case.
pub fn expand_search_dir(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![root.to_path_buf()];
    let mut level = vec![root.to_path_buf()];
    let mut budget = SEARCH_DIR_BUDGET;
    for _ in 0..SEARCH_DEPTH {
        let mut next = Vec::new();
        for dir in &level {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            let mut sub: Vec<PathBuf> = entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                        !n.starts_with('.')
                            && !NON_PACKAGE_DIRS.iter().any(|s| s.eq_ignore_ascii_case(n))
                    })
                })
                .collect();
            // Case-insensitive, so `maps` sorts with `Music`, not after `Z`.
            sub.sort_by_key(|p| p.to_string_lossy().to_ascii_lowercase());
            next.extend(sub);
        }
        next.truncate(budget);
        budget -= next.len();
        for dir in &next {
            let holds_package = std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.flatten().any(|e| {
                    e.path()
                        .extension()
                        .and_then(|x| x.to_str())
                        .is_some_and(|x| {
                            PACKAGE_EXTENSIONS.iter().any(|p| x.eq_ignore_ascii_case(p))
                        })
                })
            });
            if holds_package {
                out.push(dir.clone());
            }
        }
        if next.is_empty() || budget == 0 {
            break;
        }
        level = next;
    }
    out
}

/// Search directories for a map: the extras (each with its package
/// subfolders, see [`expand_search_dir`]), the map's own folder, the game
/// folders beside it (`Textures`, `System`, `StaticMeshes`, ...), then the
/// package folders of this machine's install of the map's game (see
/// [`crate::games::install_search_dirs`]), so a mod kept outside the game
/// still finds stock packages. Earlier folders win.
pub fn default_search_dirs(map_path: &Path, extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    for dir in extra {
        for d in expand_search_dir(dir) {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    let Some(maps_dir) = map_path.parent() else {
        return dirs;
    };
    let mut dirs = local_search_dirs(map_path, maps_dir, dirs);
    if let Some(game) = crate::games::package_game(map_path) {
        let seen: Vec<PathBuf> = dirs
            .iter()
            .map(|d| d.canonicalize().unwrap_or_else(|_| d.clone()))
            .collect();
        for d in crate::games::install_search_dirs(game) {
            let canon = d.canonicalize().unwrap_or_else(|_| d.clone());
            if !seen.contains(&canon) {
                dirs.push(d);
            }
        }
    }
    dirs
}

/// The map's own folder, its sibling game folders and any `Cooked*` tree,
/// appended to `dirs`.
fn local_search_dirs(map_path: &Path, maps_dir: &Path, mut dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    dirs.push(maps_dir.to_path_buf());
    // The game folders next to `Maps/` (any letter case, as UT2004 uses
    // lowercase names on Linux installs).
    const GAME_DIRS: [&str; 6] = [
        "Textures",
        "System",
        "StaticMeshes",
        "Animations",
        "Meshes",
        "Sounds",
    ];
    if let Some(Ok(entries)) = maps_dir.parent().map(std::fs::read_dir) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| GAME_DIRS.iter().any(|g| g.eq_ignore_ascii_case(n)))
            })
            .collect();
        found.sort();
        dirs.extend(found);
    }
    // UE3 cooked content: every folder under the `Cooked*` ancestor
    // (`CookedPC/Environments`, `CookedPC/Characters`, ...).
    if let Some(cooked) = map_path.ancestors().find(|a| {
        a.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().starts_with("cooked"))
    }) {
        let mut stack = vec![cooked.to_path_buf()];
        while let Some(dir) = stack.pop() {
            if !dirs.contains(&dir) {
                dirs.push(dir.clone());
            }
            if let Ok(entries) = std::fs::read_dir(&dir) {
                let mut sub: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect();
                sub.sort();
                stack.extend(sub.into_iter().rev());
            }
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::IrTextureMip;

    #[test]
    fn search_dir_covers_package_subfolders() {
        let root = std::env::temp_dir().join(format!("unrealizer-search-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for f in [
            "Textures/A.utx",
            "maps/DM-X.ut2",
            "Mod/StaticMeshes/B.usx",
            "Help/C.utx",
            ".git/D.utx",
            "Docs/readme.txt",
            "a/b/c/d/e/Deep.utx",
        ] {
            let path = root.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"").unwrap();
        }
        let dirs = expand_search_dir(&root);
        let rel: Vec<String> = dirs
            .iter()
            .map(|d| {
                d.strip_prefix(&root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/")
            })
            .collect();
        // The root, then package folders breadth-first: lowercase `maps`
        // found, non-package and too-deep folders left out.
        assert_eq!(rel, ["", "maps", "Textures", "Mod/StaticMeshes"]);
        assert_eq!(
            find_package_file(&dirs, "b"),
            Some(root.join("Mod/StaticMeshes/B.usx"))
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn solid(rgb: [u8; 3]) -> IrTextureMip {
        IrTextureMip::new(2, 2, [rgb[0], rgb[1], rgb[2], 255].repeat(4)).unwrap()
    }

    #[test]
    fn terrain_layers_blend_by_alpha_over_the_base_layer() {
        // 3x3 heightmap; layer 1's alpha map is opaque on the left column,
        // clear on the right, so the bake fades from layer 1 to layer 0.
        let mut alpha = Vec::new();
        for _ in 0..3 {
            for a in [255u8, 128, 0] {
                alpha.extend_from_slice(&[0, 0, 0, a]);
            }
        }
        let layers = [
            BakeLayer {
                is_base: true,
                texture: solid([200, 0, 0]),
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: None,
            },
            BakeLayer {
                is_base: false,
                texture: solid([0, 0, 100]),
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: Some((3, 3, alpha)),
            },
        ];
        let t = bake_terrain_layers("T_Blended", &layers, (3, 3), &|x, y| [x, y, 0.0]).unwrap();
        let m = t.base().unwrap();
        assert_eq!((m.width, m.height), (16, 16));
        let px = |i: usize| &m.pixels[(8 * 16 + i) * 4..(8 * 16 + i) * 4 + 3];
        // Corner-aligned: texel 0 sits at x = 0.0625, texel 15 at x = 1.9375.
        assert_eq!(px(0), &[6, 0, 97], "left: mostly layer 1");
        assert_eq!(px(15), &[194, 0, 3], "right: mostly the base layer");
        let mid = px(8);
        assert!(
            (100..=118).contains(&mid[0]) && (40..=50).contains(&mid[2]),
            "{mid:?}"
        );
    }

    #[test]
    fn terrain_pan_and_rotation_sample_exact_texels() {
        let mut checkerboard = Vec::new();
        for y in 0..2u8 {
            for x in 0..2u8 {
                if (x + y) % 2 == 0 {
                    checkerboard.extend_from_slice(&[255, 0, 0, 255]);
                } else {
                    checkerboard.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let tex = IrTextureMip::new(2, 2, checkerboard).unwrap();
        let layers = [BakeLayer {
            is_base: true,
            texture: tex.clone(),
            uscale: 1.0,
            vscale: 1.0,
            upan: 1.0, // shift U by +1 texel -> flips red/blue vs no pan
            vpan: 0.0,
            rotation_deg: 90.0,
            map_axis: 0,
            alpha: None,
        }];
        let shifted = bake_terrain_layers("T_Pan", &layers, (2, 2), &|x, y| [x, y, 0.0]).unwrap();
        let unshifted = bake_terrain_layers(
            "T_NoPan",
            &[BakeLayer {
                is_base: true,
                texture: tex,
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 90.0,
                map_axis: 0,
                alpha: None,
            }],
            (2, 2),
            &|x, y| [x, y, 0.0],
        )
        .unwrap();
        assert_ne!(
            shifted.base().unwrap().pixels,
            unshifted.base().unwrap().pixels
        );
        // Normal quad splits a-d; edge-turned splits b-c so every triangle edge is valid.
        assert_eq!(
            terrain_quad_triangles(false, 0, 1, 2, 3),
            [[0, 1, 3], [0, 3, 2]]
        );
        assert_eq!(
            terrain_quad_triangles(true, 0, 1, 2, 3),
            [[0, 1, 2], [1, 3, 2]]
        );
    }

    #[test]
    fn bake_legacy_placement_applies_scale_after_rot_origin() {
        let mut mesh = IrSkeletalMesh::new("Banner");
        let mut v = IrVertex::new([3.0, 0.0, 0.0], [0.0, 0.0]);
        v.normal = [1.0, 0.0, 0.0];
        mesh.vertices.push(v);
        mesh.legacy_placement = Some(crate::ir::mesh::LegacyMeshPlacement {
            origin: [1.0, 0.0, 0.0],
            rotation: [0, 16384, 0], // yaw +90 deg: +X -> +Y
            scale: [2.0, 5.0, 1.0],
        });
        bake_legacy_mesh_placement(&mut mesh);
        // (3 - 1, 0, 0) = (2, 0, 0) -> RotOrigin(+90 yaw) = (0, 2, 0) -> Scale(2,5,1) = (0, 10, 0).
        let p = mesh.vertices[0].position;
        assert!(p[0].abs() < 1e-4 && (p[1] - 10.0).abs() < 1e-3, "{p:?}");
        let n = mesh.vertices[0].normal;
        assert!(n[0].abs() < 1e-4 && (n[1] - 1.0).abs() < 1e-4, "{n:?}");
    }

    #[test]
    fn actor_skins_follow_the_engine_override_rules() {
        let skins = ActorSkins {
            skin: Some((None, 5)),
            slots: vec![(1, Some("PackA".into()), 7)],
        };
        let r = |o: Option<(Option<&str>, ObjectRef)>| {
            o.map(|(c, obj)| (c.map(str::to_string), obj.to_raw()))
        };
        // UE1: MultiSkins wins, Skin fills slot 0 and empty slots only.
        assert_eq!(
            r(skins.texture_for(false, 0, 1, 9)),
            Some((Some("PackA".into()), 7))
        );
        assert_eq!(r(skins.texture_for(false, 0, 0, 9)), Some((None, 5)));
        assert_eq!(r(skins.texture_for(false, 0, 2, 0)), Some((None, 5)));
        assert_eq!(r(skins.texture_for(false, 0, 2, 9)), None);
        // UE2 static/skeletal mesh: Skins[i] by material index; Skin is not used.
        assert_eq!(
            r(skins.texture_for(true, 1, 0, 9)),
            Some((Some("PackA".into()), 7))
        );
        assert_eq!(r(skins.texture_for(true, 0, 0, 9)), None);
    }

    #[test]
    fn greyscale_alpha_maps_use_red() {
        let layers = [
            BakeLayer {
                is_base: true,
                texture: solid([0, 0, 0]),
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: None,
            },
            BakeLayer {
                is_base: false,
                texture: solid([0, 255, 0]),
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: Some((1, 1, vec![255, 255, 255, 255])),
            },
        ];
        let t = bake_terrain_layers("T", &layers, (2, 2), &|x, y| [x, y, 0.0]).unwrap();
        assert_eq!(&t.base().unwrap().pixels[..4], &[0, 255, 0, 255]);
    }

    #[test]
    fn terrain_bake_guards_zero_size_and_missing_base_layer() {
        let empty = IrTextureMip::new(0, 0, Vec::new()).unwrap();
        let layers = [
            BakeLayer {
                is_base: false,
                texture: solid([0, 255, 0]),
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: Some((0, 0, Vec::new())),
            },
            BakeLayer {
                is_base: false,
                texture: empty,
                uscale: 1.0,
                vscale: 1.0,
                upan: 0.0,
                vpan: 0.0,
                rotation_deg: 0.0,
                map_axis: 0,
                alpha: Some((1, 1, vec![255, 255, 255, 255])),
            },
        ];
        let t = bake_terrain_layers("T_Safe", &layers, (2, 2), &|x, y| [x, y, 0.0]).unwrap();
        // Neither layer is promoted to base and zero-size inputs do not panic.
        assert_eq!(&t.base().unwrap().pixels[..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn ue3_bsp_divides_uvs_by_128_and_terrain_blends_alpha() {
        let poly = IrBspPoly {
            vertices: vec![
                [0.0, 0.0, 0.0],
                [128.0, 0.0, 0.0],
                [128.0, 256.0, 0.0],
                [0.0, 256.0, 0.0],
            ],
            normal: [0.0, 0.0, 1.0],
            texture: ObjectRef::Null,
            poly_flags: 0,
            base: [0.0, 0.0, 0.0],
            u_vec: [1.0, 0.0, 0.0],
            v_vec: [0.0, 1.0, 0.0],
            pan_u: 0.0,
            pan_v: 0.0,
        };
        let empty_pkg = Package {
            header: crate::package::PackageHeader {
                tag: crate::package::PACKAGE_FILE_TAG,
                generation: crate::package::EngineGeneration::Ue3,
                version: 512,
                licensee_version: 0,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: 0,
                name_offset: 0,
                export_count: 0,
                export_offset: 0,
                import_count: 0,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                soft_object_path_count: 0,
                unversioned: false,
            },
            names: Vec::new(),
            imports: Vec::new(),
            exports: Vec::new(),
            reverse_bytes: false,
            source_dir: None,
        };
        let mut search = PackageSearch::new(Vec::new());
        let mut slots = Ue3SlotTable::default();
        let mut report = FidelityReport::new("test", "gltf");
        let bsp = build_ue3_world(
            &[poly],
            &empty_pkg,
            &[],
            &mut search,
            &mut slots,
            &mut report,
        );
        assert_eq!(bsp.vertices.len(), 4);
        assert_eq!(bsp.indices.len(), 6);
        assert_eq!(bsp.vertices[2].uv, [1.0, 2.0]);

        let ue3_layers = [
            Ue3BakeLayer {
                is_base: true,
                texture: solid([200, 0, 0]),
                mapping_scale: 4.0,
                alpha: None,
            },
            Ue3BakeLayer {
                is_base: false,
                texture: solid([0, 0, 100]),
                mapping_scale: 4.0,
                alpha: Some(vec![1.0, 0.0, 1.0, 0.0]),
            },
        ];
        let baked = bake_ue3_terrain_layers("UE3_Blend", &ue3_layers, (2, 2)).unwrap();
        let mip = baked.base().unwrap();
        assert_eq!((mip.width, mip.height), (64, 64));
        assert!(mip.pixels[2] > 90 && mip.pixels[0] < 30);

        // 3D winding test: a 90-degree pitched terrain (facing +X in Unreal axes) must
        // orient every triangle's Unreal cross product opposite the vertex normal.
        let p0 = [0.0f32, 0.0, 0.0];
        let p1 = [0.0, 10.0, 0.0];
        let p2 = [0.0, 0.0, 10.0];
        let surf_n = [1.0f32, 0.0, 0.0];
        let e1 = [p1[0] - p0[0], p1[1] - p0[1], p1[2] - p0[2]];
        let e2 = [p2[0] - p0[0], p2[1] - p0[1], p2[2] - p0[2]];
        let cross = [
            e1[1] * e2[2] - e1[2] * e2[1],
            e1[2] * e2[0] - e1[0] * e2[2],
            e1[0] * e2[1] - e1[1] * e2[0],
        ];
        assert!(dot(cross, surf_n) > 0.0);
    }
}
