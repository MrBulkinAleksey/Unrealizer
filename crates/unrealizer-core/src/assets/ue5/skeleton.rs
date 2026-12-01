//! UE5 `USkeleton` export payload: lossless read and write.
//!
//! Layout verified byte for byte on the real UE 5.7 editor save
//! `test-assets/ue5/female_common_Skeleton.uasset` (ue5 1018): decoding its
//! export and encoding the result again gives the original 10336 bytes.
//! Cross-checked against UE `USkeleton::Serialize` / `FReferenceSkeleton` and
//! CUE4Parse `USkeleton.cs`. In order:
//!
//! 1. `u8` class serialization-control flags (ue5 >= 1011,
//!    PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION). Only 0 is
//!    supported.
//! 2. Tagged properties in the UE 5.4+ complete-type-name format
//!    (ue5 >= 1012): `BoneTree` (TArray<FBoneNode>, one per bone, each a
//!    tagged struct holding `TranslationRetargetingMode`) and optionally
//!    `PreviewSkeletalMesh` (a soft object path index), then `None`.
//! 3. `bool32 bHasGuid` (UObject tail; must be false).
//! 4. `FReferenceSkeleton`: `TArray<FMeshBoneInfo>` (FName, i32 parent,
//!    FString ExportName in editor packages), `TArray<FTransform>` (rotation
//!    xyzw, translation, scale; f64 from ue5 >= 1004 LARGE_WORLD_COORDINATES,
//!    else f32), `TMap<FName, i32>` name to index.
//! 5. `TMap AnimRetargetSources` (only an empty map is supported), `FGuid`.
//! 6. A short trailer (10 zero bytes in the 5.7 sample: strip flags, the
//!    marker-name array and the smart-name data that later engine versions
//!    drop). It is kept verbatim because its split is not pinned down yet.

use crate::binary::{BinaryReader, BinaryWriter};
use crate::error::{ParseError, Result};
use crate::ir::skeleton::{IrBone, IrSkeleton};
use crate::package::PackageHeader;

/// `PKG_FilterEditorOnly`: set on cooked packages.
const PKG_FILTER_EDITOR_ONLY: u32 = 0x8000_0000;
use crate::package::primitives::{read_fstring_fixed, write_fstring_fixed, FGuid};
use crate::package::{ObjectRef, Package};

/// UE5 object version that adds the class serialization-control byte.
pub(crate) const VER_UE5_PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION: i32 = 1011;
/// UE5 object version of the complete-type-name property tag format.
pub(crate) const VER_UE5_PROPERTY_TAG_COMPLETE_TYPE_NAME: i32 = 1012;
/// UE5 object version that makes FTransform/FVector/FQuat doubles.
pub(crate) const VER_UE5_LARGE_WORLD_COORDINATES: i32 = 1004;

const RETARGET_ENUM: &str = "EBoneTranslationRetargetingMode";
const ENGINE_PACKAGE: &str = "/Script/Engine";

/// An `FName` as stored: name-table string plus instance number (0 = none).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FNameValue {
    pub name: String,
    pub number: i32,
}

impl FNameValue {
    pub fn plain(name: &str) -> Self {
        Self {
            name: name.to_string(),
            number: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ue5Bone {
    pub name: FNameValue,
    pub parent: i32,
    /// Editor packages only.
    pub export_name: Option<String>,
    /// `EBoneTranslationRetargetingMode::*` value from the bone tree.
    pub retargeting_mode: String,
    /// Rotation x, y, z, w; translation x, y, z; scale x, y, z.
    pub pose: [f64; 10],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ue5Skeleton {
    pub bones: Vec<Ue5Bone>,
    /// Index into the package's soft object path list, when set.
    pub preview_mesh: Option<i32>,
    pub guid: FGuid,
    pub trailer: Vec<u8>,
}

/// Which layout a Skeleton payload uses, from the package summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkeletonLayout {
    pub file_version_ue5: i32,
    pub editor: bool,
}

impl SkeletonLayout {
    pub fn from_header(header: &PackageHeader) -> Self {
        Self {
            file_version_ue5: header.file_version_ue5,
            editor: header.package_flags & PKG_FILTER_EDITOR_ONLY == 0,
        }
    }

    fn check(&self) -> Result<()> {
        if self.file_version_ue5 < VER_UE5_PROPERTY_TAG_COMPLETE_TYPE_NAME {
            return Err(ParseError::Unsupported(format!(
                "Skeleton payloads before ue5 {VER_UE5_PROPERTY_TAG_COMPLETE_TYPE_NAME} \
                 (classic property tags) are not supported; got {}",
                self.file_version_ue5
            )));
        }
        Ok(())
    }
}

fn invalid(r: &BinaryReader, message: impl Into<String>) -> ParseError {
    ParseError::InvalidData {
        offset: r.position(),
        message: message.into(),
    }
}

fn read_fname(r: &mut BinaryReader, names: &[String]) -> Result<FNameValue> {
    let offset = r.position();
    let index = r.read_i32()?;
    let number = r.read_i32()?;
    let name = names
        .get(usize::try_from(index).unwrap_or(usize::MAX))
        .cloned()
        .ok_or(ParseError::IndexOutOfRange {
            offset,
            index: index as i64,
            len: names.len(),
        })?;
    Ok(FNameValue { name, number })
}

fn read_count(r: &mut BinaryReader, min_entry: usize) -> Result<usize> {
    let count = r.read_i32()?;
    let count =
        usize::try_from(count).map_err(|_| invalid(r, format!("negative count {count}")))?;
    if count.saturating_mul(min_entry) > r.remaining() {
        return Err(invalid(r, format!("count {count} exceeds remaining data")));
    }
    Ok(count)
}

/// One node of an `FPropertyTypeName`: a name and its type parameters,
/// serialized depth first as `FName` + `i32` parameter count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyTypeName {
    pub name: String,
    pub params: Vec<PropertyTypeName>,
}

impl PropertyTypeName {
    fn new(name: &str, params: Vec<PropertyTypeName>) -> Self {
        Self {
            name: name.to_string(),
            params,
        }
    }

    fn read(r: &mut BinaryReader, names: &[String], depth: u32) -> Result<Self> {
        if depth > 16 {
            return Err(invalid(r, "property type name nested too deeply"));
        }
        let name = read_fname(r, names)?.name;
        let count = read_count(r, 12)?;
        let mut params = Vec::with_capacity(count);
        for _ in 0..count {
            params.push(Self::read(r, names, depth + 1)?);
        }
        Ok(Self { name, params })
    }

    fn write(&self, w: &mut BinaryWriter, names: &[String]) -> Result<()> {
        write_fname(w, names, &FNameValue::plain(&self.name))?;
        w.write_i32(self.params.len() as i32);
        for param in &self.params {
            param.write(w, names)?;
        }
        Ok(())
    }
}

/// A UE 5.4+ property tag header (complete type name format). Only the
/// flags this module meets in real data are accepted: none, or
/// `HasArrayIndex` / `HasPropertyGuid` / `BoolTrue`.
struct TagHeader {
    name: String,
    type_name: PropertyTypeName,
    size: usize,
}

const TAG_HAS_ARRAY_INDEX: u8 = 0x01;
const TAG_HAS_PROPERTY_GUID: u8 = 0x02;
const TAG_BOOL_TRUE: u8 = 0x10;

/// Reads one tag header; `None` at the terminating `None` property.
fn read_tag(r: &mut BinaryReader, names: &[String]) -> Result<Option<TagHeader>> {
    let name = read_fname(r, names)?.name;
    if name == "None" {
        return Ok(None);
    }
    let type_name = PropertyTypeName::read(r, names, 0)?;
    let size = r.read_i32()?;
    let size =
        usize::try_from(size).map_err(|_| invalid(r, format!("negative tag size {size}")))?;
    let flags = r.read_u8()?;
    if flags & !(TAG_HAS_ARRAY_INDEX | TAG_HAS_PROPERTY_GUID | TAG_BOOL_TRUE) != 0 {
        return Err(ParseError::Unsupported(format!(
            "property tag flags 0x{flags:02X} on {name} (extensions / binary serialize)"
        )));
    }
    if flags & TAG_HAS_ARRAY_INDEX != 0 {
        let index = r.read_i32()?;
        if index != 0 {
            return Err(invalid(
                r,
                format!("{name}: array index {index} not supported"),
            ));
        }
    }
    if flags & TAG_HAS_PROPERTY_GUID != 0 {
        r.skip(16)?;
    }
    if size > r.remaining() {
        return Err(invalid(r, format!("{name}: tag size {size} exceeds data")));
    }
    Ok(Some(TagHeader {
        name,
        type_name,
        size,
    }))
}

fn write_fname(w: &mut BinaryWriter, names: &[String], value: &FNameValue) -> Result<()> {
    let index =
        names
            .iter()
            .position(|n| n == &value.name)
            .ok_or_else(|| ParseError::MissingExport {
                name: format!("name {:?} (not in name table)", value.name),
            })?;
    w.write_i32(index as i32);
    w.write_i32(value.number);
    Ok(())
}

fn write_tag(
    w: &mut BinaryWriter,
    names: &[String],
    name: &str,
    type_name: &PropertyTypeName,
    value: &[u8],
) -> Result<()> {
    write_fname(w, names, &FNameValue::plain(name))?;
    type_name.write(w, names)?;
    w.write_i32(value.len() as i32);
    w.write_u8(0);
    w.write_bytes(value);
    Ok(())
}

fn bone_tree_type() -> PropertyTypeName {
    PropertyTypeName::new(
        "ArrayProperty",
        vec![PropertyTypeName::new(
            "StructProperty",
            vec![PropertyTypeName::new(
                "BoneNode",
                vec![PropertyTypeName::new(ENGINE_PACKAGE, vec![])],
            )],
        )],
    )
}

fn retarget_type() -> PropertyTypeName {
    PropertyTypeName::new(
        "ByteProperty",
        vec![PropertyTypeName::new(
            RETARGET_ENUM,
            vec![PropertyTypeName::new(ENGINE_PACKAGE, vec![])],
        )],
    )
}

fn preview_type() -> PropertyTypeName {
    PropertyTypeName::new("SoftObjectProperty", vec![])
}

fn read_bone_tree(r: &mut BinaryReader, names: &[String]) -> Result<Vec<String>> {
    let count = read_count(r, 8)?;
    let mut modes = Vec::with_capacity(count);
    for i in 0..count {
        let mut mode = None;
        while let Some(tag) = read_tag(r, names)? {
            if tag.name != "TranslationRetargetingMode" || tag.type_name != retarget_type() {
                return Err(invalid(
                    r,
                    format!("BoneTree[{i}]: unexpected field {}", tag.name),
                ));
            }
            if tag.size != 8 {
                return Err(invalid(
                    r,
                    format!("BoneTree[{i}]: enum value size {}", tag.size),
                ));
            }
            mode = Some(read_fname(r, names)?.name);
        }
        modes.push(mode.ok_or_else(|| invalid(r, format!("BoneTree[{i}]: no retargeting mode")))?);
    }
    Ok(modes)
}

/// Decodes a Skeleton export payload (`bytes` is exactly the export's
/// serialized data).
pub fn decode_skeleton(
    bytes: &[u8],
    names: &[String],
    layout: SkeletonLayout,
) -> Result<Ue5Skeleton> {
    layout.check()?;
    let mut r = BinaryReader::new(bytes);
    if layout.file_version_ue5 >= VER_UE5_PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION {
        let control = r.read_u8()?;
        if control != 0 {
            return Err(ParseError::Unsupported(format!(
                "class serialization control flags 0x{control:02X}"
            )));
        }
    }

    let mut modes = None;
    let mut preview_mesh = None;
    while let Some(tag) = read_tag(&mut r, names)? {
        let start = r.position() as usize;
        match tag.name.as_str() {
            "BoneTree" if tag.type_name == bone_tree_type() => {
                modes = Some(read_bone_tree(&mut r, names)?);
            }
            "PreviewSkeletalMesh" if tag.type_name == preview_type() && tag.size == 4 => {
                preview_mesh = Some(r.read_i32()?);
            }
            other => {
                return Err(ParseError::Unsupported(format!(
                    "Skeleton property {other} is not supported yet"
                )))
            }
        }
        if r.position() as usize != start + tag.size {
            return Err(invalid(
                &r,
                format!("{} did not fill its tag size {}", tag.name, tag.size),
            ));
        }
    }
    let modes = modes.unwrap_or_default();

    if r.read_bool32()? {
        return Err(ParseError::Unsupported(
            "Skeleton with an object GUID".into(),
        ));
    }

    let bone_count = read_count(&mut r, 12)?;
    let mut infos = Vec::with_capacity(bone_count);
    for _ in 0..bone_count {
        let name = read_fname(&mut r, names)?;
        let parent = r.read_i32()?;
        let export_name = if layout.editor {
            Some(read_fstring_fixed(&mut r)?)
        } else {
            None
        };
        infos.push((name, parent, export_name));
    }

    let lwc = layout.file_version_ue5 >= VER_UE5_LARGE_WORLD_COORDINATES;
    let pose_count = read_count(&mut r, if lwc { 80 } else { 40 })?;
    if pose_count != bone_count {
        return Err(invalid(
            &r,
            format!("{pose_count} poses for {bone_count} bones"),
        ));
    }
    let mut poses = Vec::with_capacity(pose_count);
    for _ in 0..pose_count {
        let mut pose = [0.0f64; 10];
        for v in &mut pose {
            *v = if lwc {
                r.read_f64()?
            } else {
                r.read_f32()? as f64
            };
        }
        poses.push(pose);
    }

    let map_count = read_count(&mut r, 12)?;
    for i in 0..map_count {
        let name = read_fname(&mut r, names)?;
        let index = r.read_i32()?;
        let expected = infos.get(index.max(0) as usize).map(|b| &b.0);
        if usize::try_from(index).ok() != Some(i) || expected != Some(&name) {
            return Err(invalid(
                &r,
                format!("name map entry {i} ({}) is not bone {i}", name.name),
            ));
        }
    }
    if map_count != bone_count {
        return Err(invalid(
            &r,
            format!("name map has {map_count} of {bone_count} bones"),
        ));
    }

    let retarget_sources = r.read_i32()?;
    if retarget_sources != 0 {
        return Err(ParseError::Unsupported(format!(
            "{retarget_sources} AnimRetargetSources (only none supported)"
        )));
    }
    let guid = FGuid::read(&mut r)?;
    let trailer = r.read_bytes(r.remaining())?.to_vec();

    if !modes.is_empty() && modes.len() != bone_count {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("BoneTree has {} of {bone_count} bones", modes.len()),
        });
    }
    let bones = infos
        .into_iter()
        .zip(poses)
        .enumerate()
        .map(|(i, ((name, parent, export_name), pose))| Ue5Bone {
            name,
            parent,
            export_name,
            retargeting_mode: modes.get(i).cloned().unwrap_or_else(default_mode),
            pose,
        })
        .collect();
    Ok(Ue5Skeleton {
        bones,
        preview_mesh,
        guid,
        trailer,
    })
}

fn default_mode() -> String {
    format!("{RETARGET_ENUM}::Animation")
}

/// Reads the named Skeleton export (or the first `Skeleton` export) of a
/// parsed UE5 package.
pub fn read_skeleton(data: &[u8], package: &Package, name: Option<&str>) -> Result<Ue5Skeleton> {
    let export = package
        .exports
        .iter()
        .find(|e| match name {
            Some(n) => e.object_name == n,
            None => matches!(e.class, ObjectRef::Import(i)
                if package.imports.get(i as usize).map(|imp| imp.object_name.as_str()) == Some("Skeleton")),
        })
        .ok_or_else(|| ParseError::MissingExport {
            name: name.unwrap_or("Skeleton").to_string(),
        })?;
    let start = usize::try_from(export.serial_offset).unwrap_or(usize::MAX);
    let end = start.saturating_add(usize::try_from(export.serial_size).unwrap_or(usize::MAX));
    let bytes = data.get(start..end).ok_or(ParseError::InvalidData {
        offset: export.serial_offset.max(0) as u64,
        message: "Skeleton export lies outside the file".into(),
    })?;
    let names: Vec<String> = package.names.iter().map(|n| n.name.clone()).collect();
    decode_skeleton(bytes, &names, SkeletonLayout::from_header(&package.header))
}

impl Ue5Skeleton {
    /// Every name-table string `encode` needs, in first-use order.
    pub fn required_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |s: &str| {
            if !out.iter().any(|n| n == s) {
                out.push(s.to_string());
            }
        };
        for s in [
            "None",
            "BoneTree",
            "ArrayProperty",
            "StructProperty",
            "BoneNode",
            ENGINE_PACKAGE,
        ] {
            add(s);
        }
        if !self.bones.is_empty() {
            for s in ["TranslationRetargetingMode", "ByteProperty", RETARGET_ENUM] {
                add(s);
            }
        }
        if self.preview_mesh.is_some() {
            add("PreviewSkeletalMesh");
            add("SoftObjectProperty");
        }
        for bone in &self.bones {
            add(&bone.retargeting_mode);
            add(&bone.name.name);
        }
        out
    }

    /// Encodes the export payload. `names` must hold every string from
    /// `required_names`.
    pub fn encode(&self, names: &[String], layout: SkeletonLayout) -> Result<Vec<u8>> {
        layout.check()?;
        let mut w = BinaryWriter::new();
        if layout.file_version_ue5 >= VER_UE5_PROPERTY_TAG_EXTENSION_AND_OVERRIDABLE_SERIALIZATION {
            w.write_u8(0);
        }

        let mut tree = BinaryWriter::new();
        tree.write_i32(self.bones.len() as i32);
        for bone in &self.bones {
            let mut value = BinaryWriter::new();
            write_fname(
                &mut value,
                names,
                &FNameValue::plain(&bone.retargeting_mode),
            )?;
            write_tag(
                &mut tree,
                names,
                "TranslationRetargetingMode",
                &retarget_type(),
                value.as_slice(),
            )?;
            write_fname(&mut tree, names, &FNameValue::plain("None"))?;
        }
        write_tag(
            &mut w,
            names,
            "BoneTree",
            &bone_tree_type(),
            tree.as_slice(),
        )?;
        if let Some(index) = self.preview_mesh {
            write_tag(
                &mut w,
                names,
                "PreviewSkeletalMesh",
                &preview_type(),
                &index.to_le_bytes(),
            )?;
        }
        write_fname(&mut w, names, &FNameValue::plain("None"))?;

        w.write_bool32(false);
        w.write_i32(self.bones.len() as i32);
        for bone in &self.bones {
            write_fname(&mut w, names, &bone.name)?;
            w.write_i32(bone.parent);
            if layout.editor {
                let export_name = bone
                    .export_name
                    .clone()
                    .unwrap_or_else(|| bone.name.name.clone());
                write_fstring_fixed(&mut w, &export_name);
            }
        }
        let lwc = layout.file_version_ue5 >= VER_UE5_LARGE_WORLD_COORDINATES;
        w.write_i32(self.bones.len() as i32);
        for bone in &self.bones {
            for &v in &bone.pose {
                if lwc {
                    w.write_f64(v);
                } else {
                    w.write_f32(v as f32);
                }
            }
        }
        w.write_i32(self.bones.len() as i32);
        for (i, bone) in self.bones.iter().enumerate() {
            write_fname(&mut w, names, &bone.name)?;
            w.write_i32(i as i32);
        }
        w.write_i32(0); // AnimRetargetSources
        self.guid.write(&mut w);
        w.write_bytes(&self.trailer);
        Ok(w.into_bytes())
    }

    /// Builds a Skeleton from IR bones (all bones `Animation` retargeting,
    /// export name = bone name, no preview mesh). `trailer` defaults to the
    /// 10 zero bytes a UE 5.7 editor save carries.
    pub fn from_ir(skeleton: &IrSkeleton, guid: FGuid) -> Self {
        let bones = skeleton
            .bones
            .iter()
            .map(|b| Ue5Bone {
                name: FNameValue::plain(&b.name),
                parent: b.parent,
                export_name: Some(b.name.clone()),
                retargeting_mode: default_mode(),
                pose: [
                    b.bind_rotation[0] as f64,
                    b.bind_rotation[1] as f64,
                    b.bind_rotation[2] as f64,
                    b.bind_rotation[3] as f64,
                    b.bind_translation[0] as f64,
                    b.bind_translation[1] as f64,
                    b.bind_translation[2] as f64,
                    b.bind_scale[0] as f64,
                    b.bind_scale[1] as f64,
                    b.bind_scale[2] as f64,
                ],
            })
            .collect();
        Self {
            bones,
            preview_mesh: None,
            guid,
            trailer: vec![0; 10],
        }
    }

    /// The bones as IR (f64 narrowed to f32; FName numbers dropped).
    pub fn to_ir(&self) -> IrSkeleton {
        let mut ir = IrSkeleton::new();
        for b in &self.bones {
            let p = b.pose;
            ir.add_bone(IrBone {
                name: b.name.name.clone(),
                parent: b.parent,
                bind_rotation: [p[0] as f32, p[1] as f32, p[2] as f32, p[3] as f32],
                bind_translation: [p[4] as f32, p[5] as f32, p[6] as f32],
                bind_scale: [p[7] as f32, p[8] as f32, p[9] as f32],
            });
        }
        ir
    }
}
