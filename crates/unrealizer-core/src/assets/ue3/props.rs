//! UE3 script property (`FPropertyTag`) reading.
//!
//! UE3 objects serialize their UnrealScript-defined fields as a self-describing
//! property-tag list *before* any native fields (UEViewer `UObject::Serialize`).
//! This module reads tags and either skips or materializes their values. Field
//! order follows the UE3 `FPropertyTag` layout:
//!
//! ```text
//! Name        FName   (index int32, + int32 extra index for ArVer >= 343)
//! Type        FName   ("IntProperty", "BoolProperty", "ArrayProperty", ...)
//! Size        int32   (serialized size of the payload that follows)
//! ArrayIndex  int32   (static-array element index)
//! StructName  FName   (StructProperty only)
//! BoolValue   int32 (ArVer < 673) or byte (>= 673)   (BoolProperty only)
//! EnumName    FName   (ByteProperty only, ArVer >= 633)
//! ```
//!
//! A `BoolProperty` carries its value in the tag and has no payload. Every
//! other tag (static-array elements included) is followed by exactly `Size`
//! payload bytes. A dynamic array (`ArrayProperty`) payload is an `int32`
//! element count followed by the elements; `Size` covers both (UEViewer
//! `FPropertyTag` / `UObject::Serialize`).

use crate::assets::common::{read_fname_text, PkgReader};
use crate::error::{ParseError, Result};
use crate::package::Package;

/// A parsed property tag (without its payload).
#[derive(Debug, Clone)]
pub struct PropTag {
    pub name: String,
    pub type_name: String,
    pub size: i32,
    #[allow(dead_code)]
    pub array_index: i32,
    /// BoolProperty value (stored in the tag itself).
    pub bool_value: bool,
    /// Struct type name (StructProperty only). Informational; struct payloads
    /// are skipped by byte size.
    #[allow(dead_code)]
    pub struct_name: Option<String>,
}

impl PropTag {
    pub fn is_type(&self, t: &str) -> bool {
        self.type_name.eq_ignore_ascii_case(t)
    }
}

/// Read the next property tag, or `None` at the "None" terminator.
pub fn read_tag(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Option<PropTag>> {
    let name = read_fname_text(r, pkg)?;
    if name.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let type_name = read_fname_text(r, pkg)?;
    let size = r.read_i32()?;
    let array_index = r.read_i32()?;
    let mut struct_name = None;
    let mut bool_value = false;
    if type_name.eq_ignore_ascii_case("StructProperty") {
        struct_name = Some(read_fname_text(r, pkg)?);
    } else if type_name.eq_ignore_ascii_case("BoolProperty") {
        bool_value = if r.version < 673 {
            r.read_i32()? != 0
        } else {
            r.read_u8()? != 0
        };
    } else if type_name.eq_ignore_ascii_case("ByteProperty") && r.version >= 633 {
        let _enum_name = read_fname_text(r, pkg)?;
    }
    Ok(Some(PropTag {
        name,
        type_name,
        size,
        array_index,
        bool_value,
        struct_name,
    }))
}

/// Read and discard the value for a tag, leaving the reader after it.
pub fn skip_value(r: &mut PkgReader<'_>, tag: &PropTag) -> Result<()> {
    if tag.is_type("BoolProperty") {
        return Ok(());
    }
    if tag.size < 0 {
        return Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!("negative size {} for property {}", tag.size, tag.name),
        });
    }
    r.skip(tag.size as u64)
}

/// Skip `UObject::Serialize`'s `NetIndex` (int32, ArVer >= 322) that precedes
/// the property list of every UE3 export.
pub fn skip_net_index(r: &mut PkgReader<'_>) -> Result<()> {
    if r.version >= 322 {
        r.read_i32()?;
    }
    Ok(())
}

/// Read a `NameProperty` value as text.
pub fn read_fname_value(r: &mut PkgReader<'_>, pkg: &Package, tag: &PropTag) -> Result<String> {
    if !tag.is_type("NameProperty") {
        return Err(bad_type(tag, "NameProperty"));
    }
    let text = read_fname_text(r, pkg)?;
    Ok(text)
}

/// Read a `FloatProperty` value.
pub fn read_f32_value(r: &mut PkgReader<'_>, tag: &PropTag) -> Result<f32> {
    if !tag.is_type("FloatProperty") {
        return Err(bad_type(tag, "FloatProperty"));
    }
    Ok(r.read_f32()?)
}

/// Read an `IntProperty` value.
pub fn read_i32_value(r: &mut PkgReader<'_>, tag: &PropTag) -> Result<i32> {
    if !tag.is_type("IntProperty") {
        return Err(bad_type(tag, "IntProperty"));
    }
    Ok(r.read_i32()?)
}

/// A `BoolProperty` value is stored in the tag itself.
pub fn read_bool_value(tag: &PropTag) -> Result<bool> {
    if !tag.is_type("BoolProperty") {
        return Err(bad_type(tag, "BoolProperty"));
    }
    Ok(tag.bool_value)
}

/// Read a `ByteProperty` enum. Uncooked packages store an `FName` (Size == 8);
/// cooked packages store a one-byte enum index (Size == 1). Returns either the
/// enum entry name or the decimal index as a string.
pub fn read_enum_value(r: &mut PkgReader<'_>, pkg: &Package, tag: &PropTag) -> Result<String> {
    if !tag.is_type("ByteProperty") {
        return Err(bad_type(tag, "ByteProperty"));
    }
    if tag.size == 8 {
        read_fname_text(r, pkg)
    } else if tag.size == 1 {
        Ok(r.read_u8()?.to_string())
    } else {
        Err(ParseError::InvalidData {
            offset: r.pos(),
            message: format!(
                "unexpected ByteProperty size {} for property {}",
                tag.size, tag.name
            ),
        })
    }
}

/// Read a `TArray<FName>` property.
pub fn read_fname_array(
    r: &mut PkgReader<'_>,
    pkg: &Package,
    tag: &PropTag,
) -> Result<Vec<String>> {
    if !tag.is_type("ArrayProperty") {
        return Err(bad_type(tag, "ArrayProperty"));
    }
    let count = r.read_i32()?;
    let count = ensure_count(count)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_fname_text(r, pkg)?);
    }
    Ok(out)
}

/// Read a `TArray<int>` property.
pub fn read_i32_array(r: &mut PkgReader<'_>, tag: &PropTag) -> Result<Vec<i32>> {
    if !tag.is_type("ArrayProperty") {
        return Err(bad_type(tag, "ArrayProperty"));
    }
    let count = r.read_i32()?;
    let count = ensure_count(count)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_i32()?);
    }
    Ok(out)
}

/// Read a `TArray<UObject*>` property (package indices).
pub fn read_obj_array(r: &mut PkgReader<'_>, tag: &PropTag) -> Result<Vec<i32>> {
    if !tag.is_type("ArrayProperty") {
        return Err(bad_type(tag, "ArrayProperty"));
    }
    let count = r.read_i32()?;
    let count = ensure_count(count)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(r.read_i32()?);
    }
    Ok(out)
}

/// Read a `TArray<byte>` (raw byte array, e.g. `CompressedByteStream`).
pub fn read_u8_array(r: &mut PkgReader<'_>) -> Result<Vec<u8>> {
    let count = r.read_i32()?;
    let count = ensure_count(count)?;
    Ok(r.read_bytes(count)?.to_vec())
}

fn ensure_count(count: i32) -> Result<usize> {
    if count < 0 || count > 100_000_000 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("implausible property array count {count}"),
        });
    }
    Ok(count as usize)
}

fn bad_type(tag: &PropTag, expected: &str) -> ParseError {
    ParseError::InvalidData {
        offset: 0,
        message: format!(
            "property {} has type {}, expected {expected}",
            tag.name, tag.type_name
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{EngineGeneration, NameTableEntry, PackageHeader};

    /// UE3 (version >= 343) FName: int32 index + int32 extra index.
    fn fname(b: &mut Vec<u8>, index: i32) {
        b.extend_from_slice(&index.to_le_bytes());
        b.extend_from_slice(&0i32.to_le_bytes());
    }

    fn write_tag(b: &mut Vec<u8>, name: i32, type_name: i32, size: i32, array_index: i32) {
        fname(b, name);
        fname(b, type_name);
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(&array_index.to_le_bytes());
    }

    fn pkg() -> Package {
        let names = [
            "None",
            "SomeByte",
            "ByteProperty",
            "EnumA",
            "SomeInt",
            "IntProperty",
            "SomeArray",
            "ArrayProperty",
        ]
        .iter()
        .map(|n| NameTableEntry {
            name: (*n).to_string(),
            ..Default::default()
        })
        .collect();

        Package {
            header: PackageHeader {
                tag: 0,
                generation: EngineGeneration::Ue3,
                version: 500,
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
            names,
            imports: Vec::new(),
            exports: Vec::new(),
            reverse_bytes: false,
            source_dir: None,
        }
    }

    #[test]
    fn read_tag_parses_byte_property_header() {
        let mut bytes = Vec::new();
        write_tag(&mut bytes, 1, 2, 8, 0); // "SomeByte" / "ByteProperty", size 8
        let package = pkg();
        let mut r = PkgReader::new(&bytes, &package);
        let tag = read_tag(&mut r, &package).unwrap().unwrap();
        assert!(tag.is_type("ByteProperty"));
        assert_eq!(tag.size, 8);
        assert_eq!(tag.array_index, 0);
    }

    #[test]
    fn read_enum_value_decodes_cooked_single_byte() {
        let mut bytes = Vec::new();
        write_tag(&mut bytes, 1, 2, 1, 0);
        bytes.push(7);
        let package = pkg();
        let mut r = PkgReader::new(&bytes, &package);
        let tag = read_tag(&mut r, &package).unwrap().unwrap();
        assert_eq!(read_enum_value(&mut r, &package, &tag).unwrap(), "7");
    }

    #[test]
    fn read_enum_value_decodes_uncooked_fname() {
        let mut bytes = Vec::new();
        write_tag(&mut bytes, 1, 2, 8, 0);
        fname(&mut bytes, 3); // "EnumA"
        let package = pkg();
        let mut r = PkgReader::new(&bytes, &package);
        let tag = read_tag(&mut r, &package).unwrap().unwrap();
        assert_eq!(read_enum_value(&mut r, &package, &tag).unwrap(), "EnumA");
    }

    #[test]
    fn skip_value_skips_scalar_payload() {
        let mut bytes = Vec::new();
        write_tag(&mut bytes, 4, 5, 4, 0); // "SomeInt" / "IntProperty", size 4
        bytes.extend_from_slice(&123i32.to_le_bytes());
        bytes.push(0xAB); // sentinel after the payload
        let package = pkg();
        let mut r = PkgReader::new(&bytes, &package);
        let tag = read_tag(&mut r, &package).unwrap().unwrap();
        skip_value(&mut r, &tag).unwrap();
        assert_eq!(r.read_u8().unwrap(), 0xAB);
    }

    #[test]
    fn skip_value_skips_array_payload() {
        let mut bytes = Vec::new();
        write_tag(&mut bytes, 6, 7, 16, 0); // "SomeArray" / "ArrayProperty", count + 3 x 4 bytes
        bytes.extend_from_slice(&3i32.to_le_bytes()); // count
        bytes.extend_from_slice(&[0u8; 12]); // 3 * 4 payload bytes
        bytes.push(0xCD); // sentinel
        let package = pkg();
        let mut r = PkgReader::new(&bytes, &package);
        let tag = read_tag(&mut r, &package).unwrap().unwrap();
        skip_value(&mut r, &tag).unwrap();
        assert_eq!(r.read_u8().unwrap(), 0xCD);
    }
}
