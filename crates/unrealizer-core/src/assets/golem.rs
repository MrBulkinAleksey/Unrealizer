//! Unreal II: The Awakening Golem (`.gem` / `LGEM`) skeletal mesh and animation reader.
//!
//! Golem files begin with a 128-byte `LGEM` header pointing into a Latin-1
//! string table, object table, import table, fixup value pool, and property
//! table. All shipped Unreal II meshes use the skeletal `GemBlueprint` →
//! `GemModel` (`GemVertices`, `GemTriangles`, `GemBonePoints`,
//! `GemBoneHierarchy`, `GemTexUVFrames`, `GemMaterials`) pipeline, with keyframe
//! tracks stored in `GemBoneFrames`.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use crate::error::{ParseError, Result};
use crate::ir::{
    IrAnimSequence, IrBone, IrBoneTrack, IrCharacter, IrInfluence, IrMeshMaterial, IrMeshSection,
    IrSkeletalMesh, IrSkeleton, IrVertex,
};

const LGEM_MAGIC: &[u8; 4] = b"LGEM";
const HEADER_SIZE: usize = 128;
const OBJECT_RECORD_SIZE: usize = 64;
const IMPORT_RECORD_SIZE: usize = 16;
const PROP_RECORD_SIZE: usize = 16;
const BONE_RECORD_SIZE: usize = 88;
const TRIANGLES_HEADER_SIZE: usize = 80;
const MATERIAL_RECORD_SIZE: usize = 32;
const MATERIAL_LEVEL_SIZE: usize = 320;
const FRAME_INFO_SIZE: usize = 16;

const PROP_INT: u16 = 1;
const PROP_FLOAT: u16 = 2;
const PROP_STRING: u16 = 3;
const PROP_OBJ_REF: u16 = 4;

/// A parsed `LGEM` container borrowing the raw `.gem` bytes.
#[derive(Debug, Clone)]
pub struct GolemFile<'a> {
    raw: &'a [u8],
    pub version: u32,
    pub file_size: u32,
    pub strings: Vec<String>,
    pub imports: Vec<GolemImport>,
    pub values: Vec<u32>,
    pub props: Vec<GolemProp>,
    pub objects: Vec<GolemObject>,
}

/// An external reference in the `LGEM` import table (e.g. shared `GemScripts`
/// or `GemBoneHierarchy`).
#[derive(Debug, Clone)]
pub struct GolemImport {
    pub name: String,
    pub class_name: String,
}

/// A typed property entry attached to an object in an `LGEM` file.
#[derive(Debug, Clone, Copy)]
pub struct GolemProp {
    pub name_idx: u32,
    pub val_u32: u32,
    pub val_type: u16,
    pub array_index: u16,
    pub extra: u32,
}

/// Resolved object reference stored inside a property of type `4`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GolemRef {
    Null,
    Object(usize),
    Import(usize),
}

/// An object record in the `LGEM` object table.
#[derive(Debug, Clone)]
pub struct GolemObject {
    pub index: usize,
    pub name: String,
    pub class_name: String,
    pub flags: [u32; 2],
    pub data_range: Range<usize>,
    pub val_range: Range<usize>,
    pub prop_range: Range<usize>,
}

/// Lightweight inspection summary for `unrealizer scan`.
#[derive(Debug, Clone)]
pub struct GolemSummary {
    pub version: u32,
    pub blueprints: Vec<String>,
    pub models: Vec<String>,
    pub animations: Vec<String>,
    pub bone_count: usize,
    pub imported_scripts: Vec<String>,
}

/// Material metadata extracted from `GemMaterials` and `GemBlueprint.Material`.
#[derive(Debug, Clone)]
pub struct GolemMaterialSlot {
    pub slot_name: String,
    pub texture_name: Option<String>,
    pub material_path: Option<String>,
    pub two_sided: bool,
}

/// Static mesh attached to a skeleton bone node by a `GemBlueprint`
/// (`AttachStaticMesh[i]` + `AttachStaticMeshNode[i]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GolemStaticMeshAttachment {
    pub static_mesh_path: String,
    pub node_name: String,
}

/// Character IR plus Golem material/import metadata for closure resolution.
#[derive(Debug, Clone)]
pub struct GolemCharacterData {
    pub character: IrCharacter,
    pub material_slots: Vec<GolemMaterialSlot>,
    pub imported_scripts: Vec<String>,
    pub imported_hierarchy: Option<String>,
    pub skeleton_warning: Option<String>,
    pub static_mesh_attachments: Vec<GolemStaticMeshAttachment>,
    pub bone_bind_world_pos: Vec<[f32; 3]>,
}

#[inline]
fn eof(offset: usize, needed: usize, available: usize) -> ParseError {
    ParseError::UnexpectedEof {
        offset: offset as u64,
        needed,
        available,
    }
}

fn read_u16_le(data: &[u8], off: usize) -> Result<u16> {
    let slice = data
        .get(off..off + 2)
        .ok_or_else(|| eof(off, 2, data.len().saturating_sub(off)))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(data: &[u8], off: usize) -> Result<u32> {
    let slice = data
        .get(off..off + 4)
        .ok_or_else(|| eof(off, 4, data.len().saturating_sub(off)))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(data: &[u8], off: usize) -> Result<i32> {
    Ok(read_u32_le(data, off)? as i32)
}

fn read_f32_le(data: &[u8], off: usize) -> Result<f32> {
    Ok(f32::from_bits(read_u32_le(data, off)?))
}

fn checked_span(offset: u32, byte_len: usize, total: usize) -> Result<Range<usize>> {
    let start = offset as usize;
    let end = start
        .checked_add(byte_len)
        .ok_or_else(|| eof(start, byte_len, total.saturating_sub(start)))?;
    if end > total {
        return Err(eof(start, byte_len, total.saturating_sub(start)));
    }
    Ok(start..end)
}

fn checked_table_span(
    offset: u32,
    count: u32,
    stride: usize,
    total: usize,
) -> Result<(usize, usize)> {
    let byte_len = (count as usize)
        .checked_mul(stride)
        .ok_or_else(|| eof(offset as usize, usize::MAX, total))?;
    let range = checked_span(offset, byte_len, total)?;
    Ok((range.start, count as usize))
}

impl<'a> GolemFile<'a> {
    /// Parse an `LGEM` byte buffer, validating every table offset and span.
    pub fn parse(raw: &'a [u8]) -> Result<Self> {
        if raw.len() < HEADER_SIZE {
            return Err(eof(0, HEADER_SIZE, raw.len()));
        }
        if &raw[0..4] != LGEM_MAGIC {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: format!(
                    "expected LGEM header, got `{}`",
                    String::from_utf8_lossy(&raw[0..4])
                ),
            });
        }

        let mut hdr = [0u32; 32];
        for (i, slot) in hdr.iter_mut().enumerate() {
            *slot = read_u32_le(raw, i * 4)?;
        }

        let version = hdr[1];
        let file_size = hdr[2];
        let string_bytes = hdr[3] as usize;
        let string_count = hdr[4] as usize;
        let string_offset = hdr[5];
        let obj_count = hdr[6];
        let obj_offset = hdr[7];
        let imp_count = hdr[8];
        let imp_offset = hdr[9];
        let val_count = hdr[10];
        let val_offset = hdr[11];
        let prop_count = hdr[12];
        let prop_offset = hdr[13];

        let str_range = checked_span(string_offset, string_bytes, raw.len())?;
        let strings: Vec<String> = raw[str_range]
            .split(|&b| b == 0)
            .take(string_count)
            .map(|slice| slice.iter().map(|&b| b as char).collect())
            .collect();

        let (val_start, val_len) = checked_table_span(val_offset, val_count, 4, raw.len())?;
        let mut values = Vec::with_capacity(val_len);
        for i in 0..val_len {
            values.push(read_u32_le(raw, val_start + i * 4)?);
        }

        let (prop_start, prop_len) =
            checked_table_span(prop_offset, prop_count, PROP_RECORD_SIZE, raw.len())?;
        let mut props = Vec::with_capacity(prop_len);
        for i in 0..prop_len {
            let base = prop_start + i * PROP_RECORD_SIZE;
            let name_idx = read_u32_le(raw, base)?;
            let val_u32 = read_u32_le(raw, base + 4)?;
            let type_and_idx = read_u32_le(raw, base + 8)?;
            let extra = read_u32_le(raw, base + 12)?;
            props.push(GolemProp {
                name_idx,
                val_u32,
                val_type: (type_and_idx & 0xffff) as u16,
                array_index: (type_and_idx >> 16) as u16,
                extra,
            });
        }

        let (imp_start, imp_len) =
            checked_table_span(imp_offset, imp_count, IMPORT_RECORD_SIZE, raw.len())?;
        let mut imports = Vec::with_capacity(imp_len);
        for i in 0..imp_len {
            let base = imp_start + i * IMPORT_RECORD_SIZE;
            let name_idx = read_u32_le(raw, base)?;
            let class_idx = read_u32_le(raw, base + 4)?;
            imports.push(GolemImport {
                name: str_from(&strings, name_idx).to_string(),
                class_name: str_from(&strings, class_idx).to_string(),
            });
        }

        let (obj_start, obj_len) =
            checked_table_span(obj_offset, obj_count, OBJECT_RECORD_SIZE, raw.len())?;
        let mut objects = Vec::with_capacity(obj_len);
        for i in 0..obj_len {
            let base = obj_start + i * OBJECT_RECORD_SIZE;
            let name_idx = read_u32_le(raw, base)?;
            let class_idx = read_u32_le(raw, base + 4)?;
            let flag0 = read_u32_le(raw, base + 8)?;
            let flag1 = read_u32_le(raw, base + 12)?;
            let data_size = read_u32_le(raw, base + 16)?;
            let data_offset = read_u32_le(raw, base + 20)?;
            let obj_val_count = read_u32_le(raw, base + 24)?;
            let obj_val_start = read_u32_le(raw, base + 28)?;
            let obj_prop_count = read_u32_le(raw, base + 32)?;
            let obj_prop_start = read_u32_le(raw, base + 36)?;

            let data_range = checked_span(data_offset, data_size as usize, raw.len())?;
            let val_range = checked_span(obj_val_start, obj_val_count as usize, values.len())?;
            let prop_range = checked_span(obj_prop_start, obj_prop_count as usize, props.len())?;

            objects.push(GolemObject {
                index: i,
                name: str_from(&strings, name_idx).to_string(),
                class_name: str_from(&strings, class_idx).to_string(),
                flags: [flag0, flag1],
                data_range,
                val_range,
                prop_range,
            });
        }

        Ok(Self {
            raw,
            version,
            file_size,
            strings,
            imports,
            values,
            props,
            objects,
        })
    }

    /// Borrow a string by index, falling back to `""` on out-of-range indices.
    pub fn str_at(&self, idx: u32) -> &str {
        str_from(&self.strings, idx)
    }

    /// Borrow an object's payload slice.
    pub fn data(&self, obj: &GolemObject) -> &'a [u8] {
        &self.raw[obj.data_range.clone()]
    }

    /// Iterate all properties attached to `obj`.
    pub fn obj_props(&self, obj: &GolemObject) -> impl Iterator<Item = (&str, &GolemProp)> {
        self.props[obj.prop_range.clone()]
            .iter()
            .map(|p| (self.str_at(p.name_idx), p))
    }

    pub fn prop_u32(&self, obj: &GolemObject, name: &str) -> Option<u32> {
        self.obj_props(obj)
            .find(|(k, p)| *k == name && p.val_type == PROP_INT)
            .map(|(_, p)| p.val_u32)
    }

    pub fn prop_f32(&self, obj: &GolemObject, name: &str) -> Option<f32> {
        self.obj_props(obj)
            .find(|(k, p)| *k == name && p.val_type == PROP_FLOAT)
            .map(|(_, p)| f32::from_bits(p.val_u32))
    }

    pub fn prop_str(&self, obj: &GolemObject, name: &str) -> Option<&str> {
        self.obj_props(obj)
            .find(|(k, p)| *k == name && p.val_type == PROP_STRING)
            .map(|(_, p)| self.str_at(p.val_u32))
    }

    pub fn prop_strings(&self, obj: &GolemObject, name: &str) -> Vec<&str> {
        let mut entries: Vec<(u16, &str)> = self
            .obj_props(obj)
            .filter(|(k, p)| *k == name && p.val_type == PROP_STRING)
            .map(|(_, p)| (p.array_index, self.str_at(p.val_u32)))
            .collect();
        entries.sort_by_key(|(idx, _)| *idx);
        entries.into_iter().map(|(_, s)| s).collect()
    }

    pub fn resolve_ref(&self, raw_ref: i32) -> GolemRef {
        if raw_ref > 0 {
            let idx = (raw_ref - 1) as usize;
            if idx < self.objects.len() {
                return GolemRef::Object(idx);
            }
        } else if raw_ref < 0 {
            // Subtract 1 before negating to avoid i32::MIN negation overflow.
            if let Some(idx) = raw_ref
                .checked_neg()
                .and_then(|v| v.checked_sub(1))
                .map(|v| v as usize)
            {
                if idx < self.imports.len() {
                    return GolemRef::Import(idx);
                }
            }
        }
        GolemRef::Null
    }

    pub fn prop_ref(&self, obj: &GolemObject, name: &str) -> Option<GolemRef> {
        self.obj_props(obj)
            .find(|(k, p)| *k == name && p.val_type == PROP_OBJ_REF)
            .map(|(_, p)| self.resolve_ref(p.val_u32 as i32))
    }

    pub fn prop_obj(&self, obj: &GolemObject, name: &str) -> Option<&GolemObject> {
        match self.prop_ref(obj, name)? {
            GolemRef::Object(i) => self.objects.get(i),
            _ => None,
        }
    }

    /// Names of imported objects with `class_name` (e.g. `"GemScripts"`).
    pub fn imported_by_class(&self, class_name: &str) -> Vec<String> {
        self.imports
            .iter()
            .filter(|imp| imp.class_name == class_name)
            .map(|imp| imp.name.clone())
            .collect()
    }
}

fn str_from(strings: &[String], idx: u32) -> &str {
    strings.get(idx as usize).map(String::as_str).unwrap_or("")
}

/// Inspect a `.gem` buffer for `unrealizer scan`.
pub fn inspect_golem(raw: &[u8]) -> Result<GolemSummary> {
    let file = GolemFile::parse(raw)?;

    let mut primary_bps = Vec::new();
    let mut secondary_bps = Vec::new();
    for obj in &file.objects {
        if obj.class_name == "GemBlueprint" && file.prop_obj(obj, "Model").is_some() {
            if is_secondary_blueprint(&obj.name) {
                secondary_bps.push(obj.name.clone());
            } else {
                primary_bps.push(obj.name.clone());
            }
        }
    }
    primary_bps.extend(secondary_bps);

    let models = file
        .objects
        .iter()
        .filter(|o| o.class_name == "GemModel")
        .map(|o| o.name.clone())
        .collect();

    let animations = file
        .objects
        .iter()
        .filter(|o| o.class_name == "GemBoneFrames")
        .map(|o| o.name.clone())
        .collect();

    let bone_count = file
        .objects
        .iter()
        .find(|o| o.class_name == "GemBoneHierarchy")
        .map(|bh| file.data(bh).len() / BONE_RECORD_SIZE)
        .unwrap_or(0);

    let imported_scripts = file.imported_by_class("GemScripts");

    Ok(GolemSummary {
        version: file.version,
        blueprints: primary_bps,
        models,
        animations,
        bone_count,
        imported_scripts,
    })
}

fn is_secondary_blueprint(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low.starts_with('z') || low.ends_with("common")
}

/// Read a named blueprint or model (or default primary blueprint) into canonical
/// IR plus Golem material slot metadata.
///
/// Animations and imported `GemBoneHierarchy` are taken from `file` first, then
/// from `extra_files` (for characters whose animations live in companion files
/// like `ArmorAnims.gem`).
pub fn read_golem_character(
    file: &GolemFile<'_>,
    asset_name: Option<&str>,
    extra_files: &[&GolemFile<'_>],
) -> Result<GolemCharacterData> {
    let (chosen_name, blueprint, model) = select_target(file, asset_name)?;
    let common_bp = blueprint.and_then(|bp| file.prop_obj(bp, "CommonBlueprint"));

    let (verts_file, verts_obj) = require_child_obj(file, extra_files, model, "Vertices")?;
    let (tris_file, tris_obj) = require_child_obj(file, extra_files, model, "Triangles")?;
    let (bp_file, bp_obj) = require_child_obj(file, extra_files, model, "BonePoints")?;
    let uv_child = resolve_child_obj(file, extra_files, model, "TexUVFrames");
    let mat_child = resolve_child_obj(file, extra_files, model, "Materials");

    let (points, weights, normals, bone_count_hint, hier_ref) = read_bone_points(bp_file, bp_obj)?;
    let (hierarchy, raw_bind_poses, imported_hierarchy, skeleton_warning) =
        resolve_hierarchy(bp_file, file, extra_files, hier_ref, bone_count_hint)?;
    let bone_bind_world_pos = compute_bind_world_positions(&hierarchy, &raw_bind_poses);
    let static_mesh_attachments = read_static_mesh_attachments(file, blueprint, common_bp);

    let uvs = match uv_child {
        Some((uf, uo)) => read_uvs(uf, uo)?,
        None => Vec::new(),
    };
    let gem_verts = read_vertices(verts_file, verts_obj)?;
    let (tris, max_mat_idx) = read_triangles(tris_file, tris_obj)?;

    // Build IR vertices (swapping Golem Y/Z into Unreal Z-up IR so glTF's
    // transform_position converts back to Golem Y-up RH).
    let mut vertices = Vec::with_capacity(gem_verts.len());
    for gv in &gem_verts {
        let Some(pt) = points.get(gv.point_idx as usize) else {
            return Err(ParseError::IndexOutOfRange {
                offset: verts_obj.data_range.start as u64,
                index: gv.point_idx as i64,
                len: points.len(),
            });
        };
        let nrm = normals
            .get(gv.normal_idx as usize)
            .copied()
            .unwrap_or([0.0, 1.0, 0.0]);
        let uv = uvs.get(gv.uv_idx as usize).copied().unwrap_or([0.0, 0.0]);

        let mut influences = Vec::new();
        let ws = pt.weight_start as usize;
        let wc = pt.weight_count as usize;
        if let Some(end) = ws.checked_add(wc) {
            if let Some(slice) = weights.get(ws..end) {
                for &(bone, weight) in slice {
                    if weight.is_finite()
                        && weight > 0.0
                        && (bone as usize) < hierarchy.bone_count()
                    {
                        influences.push(IrInfluence { bone, weight });
                    }
                }
            }
        }
        influences.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        influences.truncate(8);
        let weight_sum: f32 = influences.iter().map(|i| i.weight).sum();
        if weight_sum > 0.0 {
            for inf in &mut influences {
                inf.weight /= weight_sum;
            }
        }

        vertices.push(IrVertex {
            position: g2u_vec3(finite_vec3(pt.pos, [0.0, 0.0, 0.0])),
            normal: g2u_vec3(finite_vec3(nrm, [0.0, 1.0, 0.0])),
            tangent: None,
            uv: [
                if uv[0].is_finite() { uv[0] } else { 0.0 },
                if uv[1].is_finite() { uv[1] } else { 0.0 },
            ],
            influences,
        });
    }

    // Material slots.
    let bp_material_paths = blueprint
        .map(|bp| file.prop_strings(bp, "Material"))
        .filter(|v| !v.is_empty())
        .or_else(|| common_bp.map(|cbp| file.prop_strings(cbp, "Material")))
        .unwrap_or_default();

    let mut material_slots = match mat_child {
        Some((mf, mo)) => read_materials(mf, mo, &bp_material_paths)?,
        None => Vec::new(),
    };
    let needed_slots = max_mat_idx
        .map(|m| (m as usize + 1).min(256))
        .unwrap_or(0)
        .max(material_slots.len())
        .max(1);
    while material_slots.len() < needed_slots {
        let idx = material_slots.len();
        material_slots.push(GolemMaterialSlot {
            slot_name: format!("Slot{idx}"),
            texture_name: None,
            material_path: bp_material_paths.get(idx).map(|s| (*s).to_string()),
            two_sided: false,
        });
    }

    // Group triangles into sections by material slot (preserving material order).
    let mut by_mat: BTreeMap<u16, Vec<u32>> = BTreeMap::new();
    for tri in tris {
        for &vi in &tri.verts {
            if (vi as usize) >= vertices.len() {
                return Err(ParseError::IndexOutOfRange {
                    offset: tris_obj.data_range.start as u64,
                    index: vi as i64,
                    len: vertices.len(),
                });
            }
        }
        let bucket = by_mat.entry(tri.mat_idx).or_default();
        bucket.push(tri.verts[0] as u32);
        bucket.push(tri.verts[1] as u32);
        bucket.push(tri.verts[2] as u32);
    }

    let mut indices = Vec::new();
    let mut sections = Vec::with_capacity(by_mat.len());
    for (mat_idx, bucket) in by_mat {
        let first_index = indices.len() as u32;
        let index_count = bucket.len() as u32;
        indices.extend_from_slice(&bucket);
        sections.push(IrMeshSection {
            material_index: mat_idx as i32,
            first_index,
            index_count,
        });
    }

    let mesh_materials: Vec<IrMeshMaterial> = material_slots
        .iter()
        .enumerate()
        .map(|(i, s)| IrMeshMaterial {
            poly_flags: if s.two_sided { 0x0100 } else { 0 },
            texture_ref: 0,
            skin_index: i as i32,
        })
        .collect();

    let mut mesh = IrSkeletalMesh::new(chosen_name.clone());
    mesh.skeleton = hierarchy.clone();
    mesh.vertices = vertices;
    mesh.indices = indices;
    mesh.sections = sections;
    mesh.materials = mesh_materials;

    let mut character = IrCharacter::new(chosen_name);
    character.skeleton = hierarchy;
    character.mesh = mesh;

    let bone_map: HashMap<String, usize> = character
        .skeleton
        .bones
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.to_ascii_lowercase(), i))
        .collect();

    // Decode animations from the primary file, or fall back to companion files.
    let mut animations = collect_animations(file, &bone_map, &raw_bind_poses)?;
    if animations.is_empty() {
        for extra in extra_files {
            animations.extend(collect_animations(extra, &bone_map, &raw_bind_poses)?);
        }
    }
    character.animations = animations;

    let mut imported_scripts = file.imported_by_class("GemScripts");
    if let Some(cbp) = common_bp {
        if let Some(GolemRef::Import(i)) = file.prop_ref(cbp, "Scripts") {
            if let Some(imp) = file.imports.get(i) {
                if !imported_scripts.contains(&imp.name) {
                    imported_scripts.insert(0, imp.name.clone());
                }
            }
        }
    }

    Ok(GolemCharacterData {
        character,
        material_slots,
        imported_scripts,
        imported_hierarchy,
        skeleton_warning,
        static_mesh_attachments,
        bone_bind_world_pos,
    })
}

fn indexed_string_props<'a>(
    file: &'a GolemFile<'a>,
    obj: &GolemObject,
    name: &str,
) -> BTreeMap<u16, &'a str> {
    let mut map = BTreeMap::new();
    for (k, p) in file.obj_props(obj) {
        if k == name && p.val_type == PROP_STRING {
            map.insert(p.array_index, file.str_at(p.val_u32));
        }
    }
    map
}

fn read_static_mesh_attachments(
    file: &GolemFile<'_>,
    blueprint: Option<&GolemObject>,
    common_bp: Option<&GolemObject>,
) -> Vec<GolemStaticMeshAttachment> {
    let Some(bp) = blueprint else {
        return Vec::new();
    };
    let mut meshes = indexed_string_props(file, bp, "AttachStaticMesh");
    let mut nodes = indexed_string_props(file, bp, "AttachStaticMeshNode");
    if meshes.is_empty() {
        if let Some(cbp) = common_bp {
            meshes = indexed_string_props(file, cbp, "AttachStaticMesh");
            nodes = indexed_string_props(file, cbp, "AttachStaticMeshNode");
        }
    }
    meshes
        .into_iter()
        .filter_map(|(idx, mesh_path)| {
            let node = nodes.get(&idx).copied().unwrap_or("").trim();
            let mesh_path = mesh_path.trim();
            (!mesh_path.is_empty() && !node.is_empty()).then(|| GolemStaticMeshAttachment {
                static_mesh_path: mesh_path.to_string(),
                node_name: node.to_string(),
            })
        })
        .collect()
}

fn compute_bind_world_positions(skel: &IrSkeleton, raw: &[RawBindBone]) -> Vec<[f32; 3]> {
    fn resolve(
        i: usize,
        skel: &IrSkeleton,
        raw: &[RawBindBone],
        cache: &mut [Option<([f32; 3], [f32; 4])>],
        visiting: &mut [bool],
    ) -> ([f32; 3], [f32; 4]) {
        if let Some(v) = cache[i] {
            return v;
        }
        let pose = raw.get(i).copied().unwrap_or(RawBindBone {
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
        });
        let parent = skel
            .bones
            .get(i)
            .map(|b| b.parent)
            .filter(|&p| p >= 0 && (p as usize) < raw.len() && !visiting[p as usize]);
        let res = if let Some(p) = parent {
            visiting[i] = true;
            let (pt, pr) = resolve(p as usize, skel, raw, cache, visiting);
            visiting[i] = false;
            let rt = quat_rotate(pr, pose.translation);
            (
                [pt[0] + rt[0], pt[1] + rt[1], pt[2] + rt[2]],
                quat_normalize(quat_mul(pr, pose.rotation)),
            )
        } else {
            (pose.translation, quat_normalize(pose.rotation))
        };
        cache[i] = Some(res);
        res
    }

    let n = raw.len();
    let mut cache = vec![None; n];
    let mut visiting = vec![false; n];
    (0..n)
        .map(|i| g2u_vec3(resolve(i, skel, raw, &mut cache, &mut visiting).0))
        .collect()
}

fn select_target<'a>(
    file: &'a GolemFile<'a>,
    asset_name: Option<&str>,
) -> Result<(String, Option<&'a GolemObject>, &'a GolemObject)> {
    if let Some(name) = asset_name {
        if let Some(bp) = file
            .objects
            .iter()
            .filter(|o| o.class_name == "GemBlueprint" && o.name.eq_ignore_ascii_case(name))
            .find_map(|bp| file.prop_obj(bp, "Model").map(|m| (bp, m)))
        {
            return Ok((bp.0.name.clone(), Some(bp.0), bp.1));
        }
        if let Some(model) = file
            .objects
            .iter()
            .find(|o| o.class_name == "GemModel" && o.name.eq_ignore_ascii_case(name))
        {
            return Ok((model.name.clone(), None, model));
        }
        return Err(ParseError::MissingExport { name: name.into() });
    }

    let bp = file
        .objects
        .iter()
        .filter(|o| o.class_name == "GemBlueprint" && !is_secondary_blueprint(&o.name))
        .find_map(|o| file.prop_obj(o, "Model").map(|m| (o, m)))
        .or_else(|| {
            file.objects
                .iter()
                .filter(|o| o.class_name == "GemBlueprint")
                .find_map(|o| file.prop_obj(o, "Model").map(|m| (o, m)))
        });
    if let Some((bp, model)) = bp {
        return Ok((bp.name.clone(), Some(bp), model));
    }

    if let Some(model) = file.objects.iter().find(|o| o.class_name == "GemModel") {
        return Ok((model.name.clone(), None, model));
    }

    Err(ParseError::MissingExport {
        name: "GemBlueprint/GemModel".into(),
    })
}

fn resolve_child_obj<'a>(
    file: &'a GolemFile<'a>,
    extra_files: &[&'a GolemFile<'a>],
    parent: &GolemObject,
    prop_name: &str,
) -> Option<(&'a GolemFile<'a>, &'a GolemObject)> {
    match file.prop_ref(parent, prop_name)? {
        GolemRef::Object(idx) => file.objects.get(idx).map(|o| (file, o)),
        GolemRef::Import(idx) => {
            let imp = file.imports.get(idx)?;
            for &extra in extra_files {
                if let Some(o) = extra.objects.iter().find(|o| {
                    o.name.eq_ignore_ascii_case(&imp.name)
                        && o.class_name.eq_ignore_ascii_case(&imp.class_name)
                }) {
                    return Some((extra, o));
                }
            }
            None
        }
        GolemRef::Null => None,
    }
}

fn require_child_obj<'a>(
    file: &'a GolemFile<'a>,
    extra_files: &[&'a GolemFile<'a>],
    parent: &GolemObject,
    prop_name: &str,
) -> Result<(&'a GolemFile<'a>, &'a GolemObject)> {
    resolve_child_obj(file, extra_files, parent, prop_name).ok_or_else(|| ParseError::InvalidData {
        offset: parent.data_range.start as u64,
        message: format!("{} is missing `{prop_name}` object reference", parent.name),
    })
}

struct GemPoint {
    pos: [f32; 3],
    weight_count: u16,
    weight_start: u16,
}

type BonePointsData = (
    Vec<GemPoint>,
    Vec<(u32, f32)>,
    Vec<[f32; 3]>,
    usize,
    GolemRef,
);

fn read_bone_points(file: &GolemFile<'_>, obj: &GolemObject) -> Result<BonePointsData> {
    let data = file.data(obj);
    let bc = file.prop_u32(obj, "BoneCount").unwrap_or(0) as usize;
    let pc = file.prop_u32(obj, "PointCount").unwrap_or(0) as usize;
    let wc = file.prop_u32(obj, "WeightCount").unwrap_or(0) as usize;
    let nc = file.prop_u32(obj, "NormalCount").unwrap_or(0) as usize;
    let hier_ref = file
        .prop_ref(obj, "BoneHierarchy")
        .unwrap_or(GolemRef::Null);

    let pts_off = bc
        .checked_mul(4)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    let wts_off = pts_off
        .checked_add(
            pc.checked_mul(16)
                .ok_or_else(|| eof(pts_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(pts_off, usize::MAX, data.len()))?;
    let nrm_off = wts_off
        .checked_add(
            wc.checked_mul(8)
                .ok_or_else(|| eof(wts_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(wts_off, usize::MAX, data.len()))?;
    let end_off = nrm_off
        .checked_add(
            nc.checked_mul(16)
                .ok_or_else(|| eof(nrm_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(nrm_off, usize::MAX, data.len()))?;
    if end_off > data.len() {
        return Err(eof(0, end_off, data.len()));
    }

    let mut points = Vec::with_capacity(pc);
    for i in 0..pc {
        let base = pts_off + i * 16;
        points.push(GemPoint {
            pos: [
                read_f32_le(data, base)?,
                read_f32_le(data, base + 4)?,
                read_f32_le(data, base + 8)?,
            ],
            weight_count: read_u16_le(data, base + 12)?,
            weight_start: read_u16_le(data, base + 14)?,
        });
    }

    let mut weights = Vec::with_capacity(wc);
    for i in 0..wc {
        let base = wts_off + i * 8;
        let bone = read_u32_le(data, base)?;
        let weight = read_f32_le(data, base + 4)?;
        weights.push((bone, weight));
    }

    let mut normals = Vec::with_capacity(nc);
    for i in 0..nc {
        let base = nrm_off + i * 16;
        normals.push([
            read_f32_le(data, base)?,
            read_f32_le(data, base + 4)?,
            read_f32_le(data, base + 8)?,
        ]);
    }

    Ok((points, weights, normals, bc, hier_ref))
}

#[derive(Clone, Copy)]
struct GemVert {
    point_idx: u16,
    normal_idx: u16,
    uv_idx: u16,
}

fn read_vertices(file: &GolemFile<'_>, obj: &GolemObject) -> Result<Vec<GemVert>> {
    let data = file.data(obj);
    // GemVertices stores VertexCount * 8 bytes (point, normal, uv, color u16s)
    // followed by a trailing VertexCount * 2 bytes table (total stride 10).
    let vc = file
        .prop_u32(obj, "VertexCount")
        .map(|v| v as usize)
        .unwrap_or(data.len() / 10);
    let needed = vc
        .checked_mul(8)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    if needed > data.len() {
        return Err(eof(0, needed, data.len()));
    }
    let mut out = Vec::with_capacity(vc);
    for i in 0..vc {
        let base = i * 8;
        out.push(GemVert {
            point_idx: read_u16_le(data, base)?,
            normal_idx: read_u16_le(data, base + 2)?,
            uv_idx: read_u16_le(data, base + 4)?,
        });
    }
    Ok(out)
}

fn read_uvs(file: &GolemFile<'_>, obj: &GolemObject) -> Result<Vec<[f32; 2]>> {
    let data = file.data(obj);
    let uv_count = file
        .prop_u32(obj, "TexUVCount")
        .map(|v| v as usize)
        .unwrap_or(data.len() / 8);
    let needed = uv_count
        .checked_mul(8)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    if needed > data.len() {
        return Err(eof(0, needed, data.len()));
    }
    let mut out = Vec::with_capacity(uv_count);
    for i in 0..uv_count {
        let base = i * 8;
        out.push([read_f32_le(data, base)?, read_f32_le(data, base + 4)?]);
    }
    Ok(out)
}

struct GemTri {
    mat_idx: u16,
    verts: [u16; 3],
}

fn read_triangles(file: &GolemFile<'_>, obj: &GolemObject) -> Result<(Vec<GemTri>, Option<u16>)> {
    let data = file.data(obj);
    if data.len() < TRIANGLES_HEADER_SIZE {
        return Err(eof(0, TRIANGLES_HEADER_SIZE, data.len()));
    }
    let tri_count = read_u32_le(data, 0)? as usize;
    let needed = TRIANGLES_HEADER_SIZE
        .checked_add(
            tri_count
                .checked_mul(8)
                .ok_or_else(|| eof(TRIANGLES_HEADER_SIZE, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(TRIANGLES_HEADER_SIZE, usize::MAX, data.len()))?;
    if needed > data.len() {
        return Err(eof(0, needed, data.len()));
    }

    let mut tris = Vec::with_capacity(tri_count);
    let mut max_mat: Option<u16> = None;
    for i in 0..tri_count {
        let base = TRIANGLES_HEADER_SIZE + i * 8;
        let mat_idx = read_u16_le(data, base)?;
        let v0 = read_u16_le(data, base + 2)?;
        let v1 = read_u16_le(data, base + 4)?;
        let v2 = read_u16_le(data, base + 6)?;
        max_mat = Some(max_mat.map_or(mat_idx, |m| m.max(mat_idx)));
        tris.push(GemTri {
            mat_idx,
            verts: [v0, v1, v2],
        });
    }
    Ok((tris, max_mat))
}

#[derive(Clone, Copy)]
struct RawBindBone {
    translation: [f32; 3],
    rotation: [f32; 4],
}

type ResolvedHierarchy = (IrSkeleton, Vec<RawBindBone>, Option<String>, Option<String>);

fn resolve_hierarchy<'a>(
    bp_file: &'a GolemFile<'a>,
    primary_file: &'a GolemFile<'a>,
    extra_files: &[&'a GolemFile<'a>],
    hier_ref: GolemRef,
    bone_count_hint: usize,
) -> Result<ResolvedHierarchy> {
    match hier_ref {
        GolemRef::Object(idx) => {
            if let Some(bh) = bp_file.objects.get(idx) {
                if bh.class_name == "GemBoneHierarchy" {
                    let (skel, raw) = read_bone_hierarchy(bp_file, bh)?;
                    return Ok((skel, raw, None, None));
                }
            }
        }
        GolemRef::Import(idx) => {
            if let Some(imp) = bp_file.imports.get(idx) {
                let imp_name = &imp.name;
                for &cand in std::iter::once(&primary_file).chain(extra_files.iter()) {
                    if let Some(bh) = cand.objects.iter().find(|o| {
                        o.class_name == "GemBoneHierarchy" && o.name.eq_ignore_ascii_case(imp_name)
                    }) {
                        let (skel, raw) = read_bone_hierarchy(cand, bh)?;
                        return Ok((skel, raw, Some(imp_name.clone()), None));
                    }
                }
                if let Some(bh) = primary_file
                    .objects
                    .iter()
                    .find(|o| o.class_name == "GemBoneHierarchy")
                {
                    let (skel, raw) = read_bone_hierarchy(primary_file, bh)?;
                    return Ok((
                        skel,
                        raw,
                        Some(imp_name.clone()),
                        Some(format!(
                            "imported hierarchy `{imp_name}` not found; fell back to local hierarchy `{}`",
                            bh.name
                        )),
                    ));
                }
                let n = bone_count_hint.max(1);
                return Ok((
                    synthetic_skeleton(n),
                    vec![
                        RawBindBone {
                            translation: [0.0, 0.0, 0.0],
                            rotation: [0.0, 0.0, 0.0, 1.0],
                        };
                        n
                    ],
                    Some(imp_name.clone()),
                    Some(format!(
                        "imported hierarchy `{imp_name}` not found; generated synthetic {n}-bone skeleton"
                    )),
                ));
            }
        }
        GolemRef::Null => {}
    }

    for &cand in [bp_file, primary_file].iter().chain(extra_files.iter()) {
        if let Some(bh) = cand
            .objects
            .iter()
            .find(|o| o.class_name == "GemBoneHierarchy")
        {
            let (skel, raw) = read_bone_hierarchy(cand, bh)?;
            return Ok((skel, raw, None, None));
        }
    }

    let count = bone_count_hint.max(1);
    Ok((
        synthetic_skeleton(count),
        vec![
            RawBindBone {
                translation: [0.0, 0.0, 0.0],
                rotation: [0.0, 0.0, 0.0, 1.0],
            };
            count
        ],
        None,
        Some(format!(
            "missing GemBoneHierarchy; generated synthetic {count}-bone skeleton"
        )),
    ))
}

fn synthetic_skeleton(count: usize) -> IrSkeleton {
    let mut skel = IrSkeleton::new();
    let n = count.max(1);
    for i in 0..n {
        skel.add_bone(IrBone::new(format!("Bone{i}"), if i == 0 { -1 } else { 0 }));
    }
    skel
}

fn read_bone_hierarchy(
    file: &GolemFile<'_>,
    obj: &GolemObject,
) -> Result<(IrSkeleton, Vec<RawBindBone>)> {
    let data = file.data(obj);
    let count = file
        .prop_u32(obj, "BoneCount")
        .map(|v| v as usize)
        .unwrap_or(data.len() / BONE_RECORD_SIZE);
    let needed = count
        .checked_mul(BONE_RECORD_SIZE)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    if needed > data.len() {
        return Err(eof(0, needed, data.len()));
    }

    let mut skel = IrSkeleton::new();
    let mut raw_poses = Vec::with_capacity(count);
    for i in 0..count {
        let base = i * BONE_RECORD_SIZE;
        let name_idx = read_u32_le(data, base)?;
        let raw_parent = read_i32_le(data, base + 4)?;
        let parent = if raw_parent < 0 || raw_parent as usize >= count || raw_parent == i as i32 {
            -1
        } else {
            raw_parent
        };
        let t = finite_vec3(
            [
                read_f32_le(data, base + 8)?,
                read_f32_le(data, base + 12)?,
                read_f32_le(data, base + 16)?,
            ],
            [0.0, 0.0, 0.0],
        );
        let q = quat_normalize([
            read_f32_le(data, base + 20)?,
            read_f32_le(data, base + 24)?,
            read_f32_le(data, base + 28)?,
            read_f32_le(data, base + 32)?,
        ]);
        let s = finite_vec3(
            [
                read_f32_le(data, base + 36)?,
                read_f32_le(data, base + 40)?,
                read_f32_le(data, base + 44)?,
            ],
            [1.0, 1.0, 1.0],
        );
        let mut bone = IrBone::new(file.str_at(name_idx), parent);
        bone.bind_translation = g2u_vec3(t);
        bone.bind_rotation = g2u_quat(q, i == 0);
        bone.bind_scale = [s[0], s[2], s[1]];
        skel.add_bone(bone);
        raw_poses.push(RawBindBone {
            translation: t,
            rotation: q,
        });
    }
    Ok((skel, raw_poses))
}

fn read_materials(
    file: &GolemFile<'_>,
    obj: &GolemObject,
    bp_material_paths: &[&str],
) -> Result<Vec<GolemMaterialSlot>> {
    let data = file.data(obj);
    let mc = file.prop_u32(obj, "MaterialCount").unwrap_or(0) as usize;
    let lc = file.prop_u32(obj, "LevelCount").unwrap_or(0) as usize;
    let levels_off = mc
        .checked_mul(MATERIAL_RECORD_SIZE)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    let total = levels_off
        .checked_add(
            lc.checked_mul(MATERIAL_LEVEL_SIZE)
                .ok_or_else(|| eof(levels_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(levels_off, usize::MAX, data.len()))?;
    if total > data.len() {
        return Err(eof(0, total, data.len()));
    }

    let mut slots = Vec::with_capacity(mc);
    for i in 0..mc {
        let base = i * MATERIAL_RECORD_SIZE;
        let name_idx = read_u32_le(data, base)?;
        let flags = read_u32_le(data, base + 8)?;
        let lvl_start = (flags >> 16) as usize;
        let lvl_count = ((flags >> 8) & 0xff) as usize;

        let slot_name = file.str_at(name_idx).to_string();
        let two_sided = slot_name.to_ascii_lowercase().contains("twosided");

        let texture_name = if lvl_count > 0 && lvl_start < lc {
            let lvl_base = levels_off + lvl_start * MATERIAL_LEVEL_SIZE;
            let tex_idx = read_u32_le(data, lvl_base + 17 * 4)?;
            let candidate = file.str_at(tex_idx);
            if candidate.is_empty() || candidate == "0" {
                None
            } else {
                Some(candidate.to_string())
            }
        } else {
            None
        };

        let material_path = bp_material_paths
            .get(i)
            .copied()
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        slots.push(GolemMaterialSlot {
            slot_name,
            texture_name,
            material_path,
            two_sided,
        });
    }
    Ok(slots)
}

fn collect_animations(
    file: &GolemFile<'_>,
    bone_map: &HashMap<String, usize>,
    bind_poses: &[RawBindBone],
) -> Result<Vec<IrAnimSequence>> {
    let mut seqs = Vec::new();
    for obj in &file.objects {
        if obj.class_name != "GemBoneFrames" {
            continue;
        }
        if let Some(seq) = read_bone_frames(file, obj, bone_map, bind_poses)? {
            seqs.push(seq);
        }
    }
    Ok(seqs)
}

fn read_bone_frames(
    file: &GolemFile<'_>,
    obj: &GolemObject,
    bone_map: &HashMap<String, usize>,
    bind_poses: &[RawBindBone],
) -> Result<Option<IrAnimSequence>> {
    let data = file.data(obj);
    let ub = file.prop_u32(obj, "UsedBoneCount").unwrap_or(0) as usize;
    let fc = file.prop_u32(obj, "FrameCount").unwrap_or(0) as usize;
    let tc = file.prop_u32(obj, "TranslateCount").unwrap_or(0) as usize;
    let rc = file.prop_u32(obj, "RotateCount").unwrap_or(0) as usize;
    let sc = file.prop_u32(obj, "ScaleCount").unwrap_or(0) as usize;
    let rate = file
        .prop_f32(obj, "PlayRate")
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(30.0);

    if ub == 0 || fc == 0 {
        return Ok(None);
    }
    const MAX_ANIM_FRAMES: usize = 100_000;
    if fc > MAX_ANIM_FRAMES {
        return Err(ParseError::InvalidData {
            offset: obj.data_range.start as u64,
            message: format!(
                "animation `{}` frame count {fc} exceeds limit ({MAX_ANIM_FRAMES})",
                obj.name
            ),
        });
    }

    let mbytes = ub.div_ceil(8);
    let t_mask_off = ub
        .checked_mul(4)
        .ok_or_else(|| eof(0, usize::MAX, data.len()))?;
    let mask_span = fc
        .checked_mul(mbytes)
        .ok_or_else(|| eof(t_mask_off, usize::MAX, data.len()))?;
    let r_mask_off = t_mask_off
        .checked_add(mask_span)
        .ok_or_else(|| eof(t_mask_off, usize::MAX, data.len()))?;
    let s_mask_off = r_mask_off
        .checked_add(mask_span)
        .ok_or_else(|| eof(r_mask_off, usize::MAX, data.len()))?;
    let info_off = s_mask_off
        .checked_add(mask_span)
        .ok_or_else(|| eof(s_mask_off, usize::MAX, data.len()))?;
    let t_data_off = info_off
        .checked_add(
            fc.checked_mul(FRAME_INFO_SIZE)
                .ok_or_else(|| eof(info_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(info_off, usize::MAX, data.len()))?;
    let r_data_off = t_data_off
        .checked_add(
            tc.checked_mul(12)
                .ok_or_else(|| eof(t_data_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(t_data_off, usize::MAX, data.len()))?;
    let s_data_off = r_data_off
        .checked_add(
            rc.checked_mul(5)
                .ok_or_else(|| eof(r_data_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(r_data_off, usize::MAX, data.len()))?;
    let end_off = s_data_off
        .checked_add(
            sc.checked_mul(12)
                .ok_or_else(|| eof(s_data_off, usize::MAX, data.len()))?,
        )
        .ok_or_else(|| eof(s_data_off, usize::MAX, data.len()))?;

    if end_off > data.len() {
        return Err(eof(0, end_off, data.len()));
    }

    // info_off..t_data_off holds FrameCount * 16 bytes of per-frame random-access seek
    // counts/offsets (n_t, n_r, n_s, pad, t_start, r_start, s_start), not timestamps.
    // UsedBoneCount entries hold string-table indices naming target skeleton bones.
    let mut used_bones: Vec<Option<usize>> = Vec::with_capacity(ub);
    let mut matched_exact = 0usize;
    let mut root_renamed = false;
    for bi in 0..ub {
        let str_idx = read_u32_le(data, bi * 4)?;
        let bname = file.str_at(str_idx);
        if let Some(&idx) = bone_map.get(&bname.to_ascii_lowercase()) {
            matched_exact += 1;
            used_bones.push(Some(idx));
        } else if bi == 0 && !bind_poses.is_empty() {
            root_renamed = true;
            used_bones.push(Some(0));
        } else {
            used_bones.push(None);
        }
    }
    if matched_exact == 0 || matched_exact * 2 < ub || (root_renamed && matched_exact + 1 < ub) {
        return Ok(None);
    }

    let t_mask = &data[t_mask_off..r_mask_off];
    let r_mask = &data[r_mask_off..s_mask_off];

    let mut t_keys: Vec<Vec<(usize, [f32; 3])>> = vec![Vec::new(); ub];
    let mut r_keys: Vec<Vec<(usize, [f32; 4])>> = vec![Vec::new(); ub];
    let mut t_idx = 0usize;
    let mut r_idx = 0usize;

    for f in 0..fc {
        let row = f * mbytes;
        for bi in 0..ub {
            let bit = 1u8 << (bi & 7);
            let byte = bi >> 3;
            let bone_opt = used_bones[bi];

            if t_mask[row + byte] & bit != 0 {
                if t_idx >= tc {
                    return Err(ParseError::IndexOutOfRange {
                        offset: t_data_off as u64,
                        index: t_idx as i64,
                        len: tc,
                    });
                }
                let base = t_data_off + t_idx * 12;
                let delta = finite_vec3(
                    [
                        read_f32_le(data, base)?,
                        read_f32_le(data, base + 4)?,
                        read_f32_le(data, base + 8)?,
                    ],
                    [0.0, 0.0, 0.0],
                );
                t_idx += 1;
                if let Some(bone_idx) = bone_opt {
                    let bind = bind_poses[bone_idx];
                    let rotated = quat_rotate(bind.rotation, delta);
                    t_keys[bi].push((
                        f,
                        [
                            bind.translation[0] + rotated[0],
                            bind.translation[1] + rotated[1],
                            bind.translation[2] + rotated[2],
                        ],
                    ));
                }
            }

            if r_mask[row + byte] & bit != 0 {
                if r_idx >= rc {
                    return Err(ParseError::IndexOutOfRange {
                        offset: r_data_off as u64,
                        index: r_idx as i64,
                        len: rc,
                    });
                }
                let base = r_data_off + r_idx * 5;
                let slice = data
                    .get(base..base + 5)
                    .ok_or_else(|| eof(base, 5, data.len().saturating_sub(base)))?;
                let raw5 = [slice[0], slice[1], slice[2], slice[3], slice[4]];
                r_idx += 1;
                if let Some(bone_idx) = bone_opt {
                    let bind = bind_poses[bone_idx];
                    let q_delta = decode_rot5(raw5);
                    let q_pose = quat_normalize(quat_mul(bind.rotation, q_delta));
                    r_keys[bi].push((f, q_pose));
                }
            }
        }
    }

    let mut tracks = Vec::new();
    let mut times: Option<Vec<f32>> = None;
    for bi in 0..ub {
        let Some(bone_idx) = used_bones[bi] else {
            continue;
        };
        if t_keys[bi].is_empty() && r_keys[bi].is_empty() {
            continue;
        }
        let shared_times = times.get_or_insert_with(|| (0..fc).map(|f| f as f32 / rate).collect());
        let mut track = IrBoneTrack::new(bone_idx);
        track.times = shared_times.clone();
        if !r_keys[bi].is_empty() {
            track.rotations = sample_rotations(&r_keys[bi], fc)
                .into_iter()
                .map(|q| g2u_quat(q, bone_idx == 0))
                .collect();
        }
        if !t_keys[bi].is_empty() {
            track.translations = sample_translations(&t_keys[bi], fc)
                .into_iter()
                .map(g2u_vec3)
                .collect();
        }
        tracks.push(track);
    }

    let mut seq = IrAnimSequence::new(obj.name.clone());
    seq.rate = rate;
    seq.num_frames = fc as i32;
    seq.tracks = tracks;
    Ok(Some(seq))
}

/// Decode a Golem 5-byte delta rotation key (`[axis_oct_24 | angle_16]`).
///
/// The low 24 bits hold 3 axis sign bits (`23: X`, `22: Y`, `21: Z`) and a
/// 21-bit quantized octahedral L1 projection (`M = 2047`) of the unit rotation
/// axis; the high 16 bits hold the unsigned rotation angle in
/// `[0, 2*pi)` scaled by `65536`.
pub fn decode_rot5(b: [u8; 5]) -> [f32; 4] {
    const MAX_AXIS_Q: u32 = 2047;
    let v24 = (b[0] as u32) | ((b[1] as u32) << 8) | ((b[2] as u32) << 16);
    let ang16 = u16::from_le_bytes([b[3], b[4]]);

    let a = (v24 >> 11) & 0x3ff;
    let b_val = v24 & 0x7ff;
    let (ix, iy) = if a + b_val > MAX_AXIS_Q {
        (MAX_AXIS_Q + 1 - a, MAX_AXIS_Q - b_val)
    } else {
        (a, b_val)
    };
    let iz = (MAX_AXIS_Q as i32 - ix as i32 - iy as i32).max(0) as f32;

    let mut x = ix as f32;
    let mut y = iy as f32;
    let mut z = iz;
    if (v24 >> 23) & 1 != 0 {
        x = -x;
    }
    if (v24 >> 22) & 1 != 0 {
        y = -y;
    }
    if (v24 >> 21) & 1 != 0 {
        z = -z;
    }

    let len = (x * x + y * y + z * z).sqrt();
    if len > 1e-8 {
        x /= len;
        y /= len;
        z /= len;
    } else {
        x = 1.0;
        y = 0.0;
        z = 0.0;
    }

    let half = (ang16 as f32) * (std::f32::consts::PI / 65536.0);
    let (s, c) = half.sin_cos();
    [x * s, y * s, z * s, c]
}

fn sample_rotations(keys: &[(usize, [f32; 4])], frame_count: usize) -> Vec<[f32; 4]> {
    let mut out = Vec::with_capacity(frame_count);
    let mut k = 0usize;
    for f in 0..frame_count {
        while k + 1 < keys.len() && keys[k + 1].0 <= f {
            k += 1;
        }
        if f <= keys[0].0 {
            out.push(keys[0].1);
        } else if k + 1 >= keys.len() {
            out.push(keys[k].1);
        } else {
            let (f0, q0) = keys[k];
            let (f1, q1) = keys[k + 1];
            let t = if f1 > f0 {
                (f - f0) as f32 / (f1 - f0) as f32
            } else {
                0.0
            };
            out.push(quat_slerp(q0, q1, t));
        }
    }
    out
}

fn sample_translations(keys: &[(usize, [f32; 3])], frame_count: usize) -> Vec<[f32; 3]> {
    let mut out = Vec::with_capacity(frame_count);
    let mut k = 0usize;
    for f in 0..frame_count {
        while k + 1 < keys.len() && keys[k + 1].0 <= f {
            k += 1;
        }
        if f <= keys[0].0 {
            out.push(keys[0].1);
        } else if k + 1 >= keys.len() {
            out.push(keys[k].1);
        } else {
            let (f0, p0) = keys[k];
            let (f1, p1) = keys[k + 1];
            let t = if f1 > f0 {
                (f - f0) as f32 / (f1 - f0) as f32
            } else {
                0.0
            };
            out.push([
                p0[0] + (p1[0] - p0[0]) * t,
                p0[1] + (p1[1] - p0[1]) * t,
                p0[2] + (p1[2] - p0[2]) * t,
            ]);
        }
    }
    out
}

/// Swap Y/Z from Golem's right-handed Y-up space into `IrCharacter`'s
/// Unreal Z-up convention so `export::gltf` emits upright Y-up RH glTF.
#[inline]
fn g2u_vec3(v: [f32; 3]) -> [f32; 3] {
    [v[0], v[2], v[1]]
}

#[inline]
fn finite_vec3(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    [
        if v[0].is_finite() { v[0] } else { fallback[0] },
        if v[1].is_finite() { v[1] } else { fallback[1] },
        if v[2].is_finite() { v[2] } else { fallback[2] },
    ]
}

#[inline]
fn g2u_quat(q: [f32; 4], is_root: bool) -> [f32; 4] {
    if is_root {
        [-q[0], -q[2], -q[1], q[3]]
    } else {
        [q[0], q[2], q[1], q[3]]
    }
}

#[inline]
fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn quat_normalize(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 1e-8 {
        [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn quat_rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let qc = [-q[0], -q[1], -q[2], q[3]];
    let r = quat_mul(quat_mul(q, [v[0], v[1], v[2], 0.0]), qc);
    [r[0], r[1], r[2]]
}

fn quat_slerp(a: [f32; 4], mut b: [f32; 4], t: f32) -> [f32; 4] {
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        b = [-b[0], -b[1], -b[2], -b[3]];
        dot = -dot;
    }
    if dot > 0.9995 {
        return quat_normalize([
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
            a[3] + (b[3] - a[3]) * t,
        ]);
    }
    let theta0 = dot.clamp(-1.0, 1.0).acos();
    let theta = theta0 * t;
    let sin0 = theta0.sin();
    let s1 = theta.sin() / sin0;
    let s0 = theta.cos() - dot * s1;
    quat_normalize([
        a[0] * s0 + b[0] * s1,
        a[1] * s0 + b[1] * s1,
        a[2] * s0 + b[2] * s1,
        a[3] * s0 + b[3] * s1,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::gltf::export_character;

    #[test]
    fn decode_rot5_identity_and_known_octants() {
        let id = decode_rot5([0xff, 0x0f, 0x00, 0x00, 0x00]);
        assert!((id[3] - 1.0).abs() < 1e-6);
        assert!(id[0].abs() < 1e-6 && id[1].abs() < 1e-6 && id[2].abs() < 1e-6);

        let q = decode_rot5([0x37, 0x5c, 0x31, 0x6d, 0x31]);
        let norm = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
        assert!((q[3] - (0x316du16 as f32 * std::f32::consts::PI / 65536.0).cos()).abs() < 1e-5);

        // Folded triangle case (a + b > 2047): a=938, b=1361 (a+b=2299) -> signs = 0b010 (+X, -Y, +Z).
        let v24: u32 = (0b010 << 21) | (938 << 11) | 1361;
        let b = [
            (v24 & 0xff) as u8,
            ((v24 >> 8) & 0xff) as u8,
            ((v24 >> 16) & 0xff) as u8,
            0x00,
            0x40,
        ];
        let qf = decode_rot5(b);
        let inv_sin = 1.0 / std::f32::consts::FRAC_1_SQRT_2;
        let ax = [qf[0] * inv_sin, qf[1] * inv_sin, qf[2] * inv_sin];
        assert!(ax[0] > 0.8 && ax[1] < -0.5 && ax[2] > 0.15);
    }

    struct LgemBuilder {
        strings: Vec<String>,
        values: Vec<u32>,
        props: Vec<[u32; 4]>,
        objects: Vec<(u32, u32, Vec<u8>, u32, u32, u32, u32)>,
    }

    impl LgemBuilder {
        fn new() -> Self {
            Self {
                strings: vec![String::new()],
                values: Vec::new(),
                props: Vec::new(),
                objects: Vec::new(),
            }
        }

        fn intern(&mut self, s: &str) -> u32 {
            if let Some(i) = self.strings.iter().position(|x| x == s) {
                return i as u32;
            }
            self.strings.push(s.to_string());
            (self.strings.len() - 1) as u32
        }

        fn add_obj(
            &mut self,
            name: &str,
            class_name: &str,
            data: Vec<u8>,
            prop_defs: Vec<(&str, u32, u16, u16)>,
        ) -> u32 {
            let name_idx = self.intern(name);
            let class_idx = self.intern(class_name);
            let prop_start = self.props.len() as u32;
            let prop_count = prop_defs.len() as u32;
            for (pn, val_u32, vt, ai) in prop_defs {
                let pni = self.intern(pn);
                self.props
                    .push([pni, val_u32, (vt as u32) | ((ai as u32) << 16), 0]);
            }
            let val_start = self.values.len() as u32;
            self.objects.push((
                name_idx, class_idx, data, 0, val_start, prop_count, prop_start,
            ));
            self.objects.len() as u32
        }

        fn build(self) -> Vec<u8> {
            let mut str_bytes = Vec::new();
            for s in &self.strings {
                str_bytes.extend_from_slice(s.as_bytes());
                str_bytes.push(0);
            }
            let str_off = HEADER_SIZE as u32;
            let val_off = str_off + str_bytes.len() as u32;
            let prop_off = val_off + (self.values.len() * 4) as u32;
            let imp_off = prop_off + (self.props.len() * PROP_RECORD_SIZE) as u32;
            let obj_off = imp_off;
            let mut data_off = obj_off + (self.objects.len() * OBJECT_RECORD_SIZE) as u32;

            let mut out = vec![0u8; HEADER_SIZE];
            out.extend_from_slice(&str_bytes);
            for v in &self.values {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for p in &self.props {
                for w in p {
                    out.extend_from_slice(&w.to_le_bytes());
                }
            }
            for obj in &self.objects {
                let mut rec = [0u32; 16];
                rec[0] = obj.0;
                rec[1] = obj.1;
                rec[4] = obj.2.len() as u32;
                rec[5] = data_off;
                rec[6] = obj.3;
                rec[7] = obj.4;
                rec[8] = obj.5;
                rec[9] = obj.6;
                data_off += obj.2.len() as u32;
                for w in rec {
                    out.extend_from_slice(&w.to_le_bytes());
                }
            }
            for obj in &self.objects {
                out.extend_from_slice(&obj.2);
            }

            let file_size = out.len() as u32;
            out[0..4].copy_from_slice(LGEM_MAGIC);
            let hdr_fields = [
                (1, 1u32),
                (2, file_size),
                (3, str_bytes.len() as u32),
                (4, self.strings.len() as u32),
                (5, str_off),
                (6, self.objects.len() as u32),
                (7, obj_off),
                (8, 0),
                (9, imp_off),
                (10, self.values.len() as u32),
                (11, val_off),
                (12, self.props.len() as u32),
                (13, prop_off),
            ];
            for (idx, val) in hdr_fields {
                out[idx * 4..idx * 4 + 4].copy_from_slice(&val.to_le_bytes());
            }
            out
        }
    }

    #[test]
    fn synthetic_lgem_round_trip_to_gltf() {
        let mut b = LgemBuilder::new();
        let root_n = b.intern("RootBone");
        let child_n = b.intern("ChildBone");

        let mut hier = vec![0u8; 2 * BONE_RECORD_SIZE];
        hier[0..4].copy_from_slice(&root_n.to_le_bytes());
        hier[4..8].copy_from_slice(&(-1i32).to_le_bytes());
        hier[32..36].copy_from_slice(&1.0f32.to_le_bytes());
        hier[88..92].copy_from_slice(&child_n.to_le_bytes());
        hier[92..96].copy_from_slice(&0i32.to_le_bytes());
        hier[100..104].copy_from_slice(&10.0f32.to_le_bytes());
        hier[120..124].copy_from_slice(&1.0f32.to_le_bytes());
        let hier_ref = b.add_obj(
            "TestHier",
            "GemBoneHierarchy",
            hier,
            vec![("BoneCount", 2, PROP_INT, 0)],
        );

        let mut bp = Vec::new();
        bp.extend_from_slice(&0u32.to_le_bytes());
        bp.extend_from_slice(&1u32.to_le_bytes());
        let pts = [
            ([0.0f32, 0.0, 0.0], 1u16, 0u16),
            ([10.0f32, 0.0, 0.0], 1, 1),
            ([0.0f32, 20.0, 0.0], 1, 2),
        ];
        for (p, wc, ws) in pts {
            for f in p {
                bp.extend_from_slice(&f.to_le_bytes());
            }
            bp.extend_from_slice(&wc.to_le_bytes());
            bp.extend_from_slice(&ws.to_le_bytes());
        }
        for (bi, w) in [(0u32, 1.0f32), (0, 1.0), (1, 1.0)] {
            bp.extend_from_slice(&bi.to_le_bytes());
            bp.extend_from_slice(&w.to_le_bytes());
        }
        for _ in 0..3 {
            for f in [0.0f32, 0.0, 1.0] {
                bp.extend_from_slice(&f.to_le_bytes());
            }
            bp.extend_from_slice(&0u32.to_le_bytes());
        }
        let bp_ref = b.add_obj(
            "TestBonePoints",
            "GemBonePoints",
            bp,
            vec![
                ("BoneCount", 2, PROP_INT, 0),
                ("PointCount", 3, PROP_INT, 0),
                ("WeightCount", 3, PROP_INT, 0),
                ("NormalCount", 3, PROP_INT, 0),
                ("BoneHierarchy", hier_ref, PROP_OBJ_REF, 0),
            ],
        );

        let mut verts = Vec::new();
        for i in 0..3u16 {
            for v in [i, i, i, 0] {
                verts.extend_from_slice(&v.to_le_bytes());
            }
        }
        verts.extend_from_slice(&[0u8; 6]);
        let verts_ref = b.add_obj(
            "TestVerts",
            "GemVertices",
            verts,
            vec![("VertexCount", 3, PROP_INT, 0)],
        );

        let mut uvs = Vec::new();
        for (u, v) in [(0.0f32, 0.0f32), (1.0, 0.0), (0.0, 1.0)] {
            uvs.extend_from_slice(&u.to_le_bytes());
            uvs.extend_from_slice(&v.to_le_bytes());
        }
        let uvs_ref = b.add_obj(
            "TestUVs",
            "GemTexUVFrames",
            uvs,
            vec![("TexUVCount", 3, PROP_INT, 0)],
        );

        let mut tris = vec![0u8; TRIANGLES_HEADER_SIZE];
        tris[0..4].copy_from_slice(&1u32.to_le_bytes());
        tris[8..12].copy_from_slice(&3u32.to_le_bytes());
        tris[24..28].copy_from_slice(&1u32.to_le_bytes());
        for v in [0u16, 0, 1, 2] {
            tris.extend_from_slice(&v.to_le_bytes());
        }
        let tris_ref = b.add_obj("TestTris", "GemTriangles", tris, vec![]);

        let mat_name_idx = b.intern("skin00");
        let tex_name_idx = b.intern("TestDiffTex");
        let mut mats = vec![0u8; MATERIAL_RECORD_SIZE + MATERIAL_LEVEL_SIZE];
        mats[0..4].copy_from_slice(&mat_name_idx.to_le_bytes());
        mats[8..12].copy_from_slice(&0x0100u32.to_le_bytes());
        mats[MATERIAL_RECORD_SIZE + 17 * 4..MATERIAL_RECORD_SIZE + 18 * 4]
            .copy_from_slice(&tex_name_idx.to_le_bytes());
        let mats_ref = b.add_obj(
            "TestMats",
            "GemMaterials",
            mats,
            vec![
                ("MaterialCount", 1, PROP_INT, 0),
                ("LevelCount", 1, PROP_INT, 0),
            ],
        );

        let model_ref = b.add_obj(
            "HeroModel",
            "GemModel",
            vec![],
            vec![
                ("Vertices", verts_ref, PROP_OBJ_REF, 0),
                ("Triangles", tris_ref, PROP_OBJ_REF, 0),
                ("BonePoints", bp_ref, PROP_OBJ_REF, 0),
                ("TexUVFrames", uvs_ref, PROP_OBJ_REF, 0),
                ("Materials", mats_ref, PROP_OBJ_REF, 0),
            ],
        );
        let bp_mat_idx = b.intern("MattT.Char.TestMat");
        b.add_obj(
            "Hero",
            "GemBlueprint",
            vec![],
            vec![
                ("Model", model_ref, PROP_OBJ_REF, 0),
                ("Material", bp_mat_idx, PROP_STRING, 0),
            ],
        );

        let mut bf = Vec::new();
        bf.extend_from_slice(&child_n.to_le_bytes()); // string index of "ChildBone"
        bf.extend_from_slice(&[0b1, 0b0]);
        bf.extend_from_slice(&[0b0, 0b1]);
        bf.extend_from_slice(&[0b0, 0b0]);
        bf.extend_from_slice(&[0u8; 2 * FRAME_INFO_SIZE]);
        for f in [1.0f32, 2.0, 3.0] {
            bf.extend_from_slice(&f.to_le_bytes());
        }
        bf.extend_from_slice(&[0xff, 0x0f, 0x00, 0x00, 0x40]);
        b.add_obj(
            "WaveAnim",
            "GemBoneFrames",
            bf,
            vec![
                ("PlayRate", 30.0f32.to_bits(), PROP_FLOAT, 0),
                ("UsedBoneCount", 1, PROP_INT, 0),
                ("FrameCount", 2, PROP_INT, 0),
                ("TranslateCount", 1, PROP_INT, 0),
                ("RotateCount", 1, PROP_INT, 0),
                ("ScaleCount", 0, PROP_INT, 0),
            ],
        );

        let raw = b.build();
        let summary = inspect_golem(&raw).expect("inspect synthetic LGEM");
        assert_eq!(summary.blueprints, vec!["Hero"]);
        assert_eq!(summary.animations, vec!["WaveAnim"]);
        assert_eq!(summary.bone_count, 2);

        let parsed = GolemFile::parse(&raw).expect("parse synthetic LGEM");
        let data = read_golem_character(&parsed, None, &[]).expect("read synthetic character");
        assert_eq!(data.character.name, "Hero");
        assert_eq!(data.character.mesh.vertices.len(), 3);
        assert_eq!(data.character.mesh.indices.len(), 3);
        assert_eq!(data.character.skeleton.bone_count(), 2);
        assert_eq!(data.character.animations.len(), 1);
        assert_eq!(data.character.animations[0].tracks.len(), 1);
        assert_eq!(
            data.material_slots[0].texture_name.as_deref(),
            Some("TestDiffTex")
        );
        assert_eq!(
            data.material_slots[0].material_path.as_deref(),
            Some("MattT.Char.TestMat")
        );

        let doc = export_character(&data.character, "hero.bin").expect("export glTF");
        let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
        assert_eq!(json["animations"].as_array().unwrap().len(), 1);
        assert_eq!(json["skins"].as_array().unwrap().len(), 1);
        assert!(json["accessors"][0]["min"].is_array());
        assert!(json["accessors"][0]["max"].is_array());
        assert!(data.static_mesh_attachments.is_empty());
        assert_eq!(data.bone_bind_world_pos.len(), 2);
        assert_eq!(data.bone_bind_world_pos[1], [0.0, 0.0, 10.0]);
    }

    #[test]
    fn reads_static_mesh_attachments_and_bind_world_pos() {
        let mut b = LgemBuilder::new();
        let mut hb = Vec::new();
        // Root bone at (10, 0, 0) rotated 90 deg around Z; child at local (0, 5, 0)
        // => world in Golem space = (10 - 5, 0, 0) = (5, 0, 0), g2u -> (5, 0, 0)
        // Simpler: root rotated 90 deg around Y (q = [0, sin(45), 0, cos(45)]):
        // local (0, 0, 10) -> (10, 0, 0)
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let append_bone = |buf: &mut Vec<u8>, name: u32, parent: i32, t: [f32; 3], q: [f32; 4]| {
            buf.extend_from_slice(&name.to_le_bytes());
            buf.extend_from_slice(&parent.to_le_bytes());
            for v in t {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            for v in q {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            for v in [1.0f32, 1.0, 1.0] {
                buf.extend_from_slice(&v.to_le_bytes());
            }
            buf.extend_from_slice(&vec![0u8; BONE_RECORD_SIZE - 48]);
        };
        let rn = b.intern("Root");
        let cn = b.intern("Gun");
        append_bone(&mut hb, rn, -1, [1.0, 2.0, 3.0], [0.0, s, 0.0, s]);
        append_bone(&mut hb, cn, 0, [0.0, 0.0, 10.0], [0.0, 0.0, 0.0, 1.0]);
        let hier = b.add_obj(
            "H",
            "GemBoneHierarchy",
            hb,
            vec![("BoneCount", 2, PROP_INT, 0)],
        );
        let mesh_s = b.intern("MalekythM.Weapons.AR_Gun");
        let node_s = b.intern("Gun");
        let _bp_idx = b.add_obj(
            "Wep",
            "GemBlueprint",
            Vec::new(),
            vec![
                ("AttachStaticMesh", mesh_s, PROP_STRING, 2),
                ("AttachStaticMeshNode", node_s, PROP_STRING, 2),
            ],
        );
        let raw_file = b.build();
        let gf = GolemFile::parse(&raw_file).unwrap();

        let mut skel = IrSkeleton::new();
        skel.add_bone(IrBone::new("Root", -1));
        skel.add_bone(IrBone::new("Gun", 0));
        let (_, raw) = read_bone_hierarchy(&gf, &gf.objects[0]).unwrap();
        let world = compute_bind_world_positions(&skel, &raw);
        assert!((world[1][0] - 11.0).abs() < 1e-4);
        assert!((world[1][1] - 3.0).abs() < 1e-4);
        assert!((world[1][2] - 2.0).abs() < 1e-4);
        let _ = hier;

        let bp = gf.objects.iter().find(|o| o.name == "Wep");
        let atts = read_static_mesh_attachments(&gf, bp, None);
        assert_eq!(atts.len(), 1);
        assert_eq!(atts[0].static_mesh_path, "MalekythM.Weapons.AR_Gun");
        assert_eq!(atts[0].node_name, "Gun");
    }

    #[test]
    fn rejects_invalid_or_truncated_lgem_and_i32_min_ref() {
        assert!(GolemFile::parse(b"NOT_LGEM").is_err());
        assert!(GolemFile::parse(&[b'L', b'G', b'E', b'M']).is_err());
        let mut huge_hdr = vec![0u8; HEADER_SIZE];
        huge_hdr[0..4].copy_from_slice(LGEM_MAGIC);
        huge_hdr[12..16].copy_from_slice(&0xffff_fff0u32.to_le_bytes());
        huge_hdr[20..24].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        assert!(GolemFile::parse(&huge_hdr).is_err());

        let raw = LgemBuilder::new().build();
        let gf = GolemFile::parse(&raw).unwrap();
        assert_eq!(gf.resolve_ref(i32::MIN), GolemRef::Null);
        assert_eq!(gf.resolve_ref(0), GolemRef::Null);
    }
}
