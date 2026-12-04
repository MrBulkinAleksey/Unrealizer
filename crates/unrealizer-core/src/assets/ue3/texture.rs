//! UE3 `UTexture2D` deserialization.
//!
//! Like UE1/2, the property loop runs first (`package::property_tag`),
//! then `UTexture2D::Serialize` appends a custom tail: a compact-index
//! counted `Mips` array of `FTexture2DMipMap { Data: FByteBulkData, SizeX:
//! i32, SizeY: i32 }`.
//!
//! Supports both inline bulk data and external `.tfc` (Texture File Cache)
//! streamed mips referenced by `TextureFileCacheName`. When a `.tfc` file
//! cannot be found next to the package or in caller-supplied search dirs,
//! streamed top mips are skipped so inline lower mips still decode cleanly.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::binary::{BinaryReader, Endianness};
use crate::codecs::texture::{self, TextureFormat};
use crate::compression::{self, CompressionCodec};
use crate::error::{ParseError, Result};
use crate::ir::{IrTexture, IrTextureMip};
use crate::package::property_tag::PropertyTag;
use crate::package::{NameTableEntry, ObjectRef, Package};

/// `BULKDATA_StoreInSeparateFile`: the payload lives in a separate texture
/// file cache (`.tfc`), not inline in this archive.
const BULKDATA_STORE_IN_SEPARATE_FILE: u32 = 0x1;
const BULKDATA_COMPRESSED_ZLIB: u32 = 0x02;
const BULKDATA_COMPRESSED_LZO: u32 = 0x10;
/// `BULKDATA_Unused`: no payload (e.g. a mip the cooker dropped).
const BULKDATA_UNUSED: u32 = 0x20;
const BULKDATA_COMPRESSED_LZX: u32 = 0x80;

const MAX_MIP_LEVELS: i32 = 32;
/// Maximum byte size allowed for a single streamed `.tfc` mip payload (64 MiB).
const MAX_TFC_MIP_BYTES: usize = 64 << 20;

/// UE3 `EPixelFormat` ordinals. See the module doc comment for confidence
/// level; unmapped values (HDR float formats, render-target-only formats,
/// signed normal-map formats) return `None`.
fn format_from_ordinal(ordinal: u8) -> Option<TextureFormat> {
    match ordinal {
        2 => Some(TextureFormat::Bgra8), // PF_A8R8G8B8
        3 => Some(TextureFormat::G8),    // PF_G8
        5 => Some(TextureFormat::Dxt1),
        6 => Some(TextureFormat::Dxt3),
        7 => Some(TextureFormat::Dxt5),
        24 => Some(TextureFormat::Bc5), // PF_BC5
        _ => None,
    }
}

fn format_from_name(name: &str) -> Option<TextureFormat> {
    match name {
        "PF_A8R8G8B8" | "PF_B8G8R8A8" => Some(TextureFormat::Bgra8),
        "PF_G8" => Some(TextureFormat::G8),
        "PF_DXT1" => Some(TextureFormat::Dxt1),
        "PF_DXT3" => Some(TextureFormat::Dxt3),
        "PF_DXT5" => Some(TextureFormat::Dxt5),
        "PF_BC5" => Some(TextureFormat::Bc5),
        _ => None,
    }
}

fn resolve_format(props: &[PropertyTag]) -> Result<TextureFormat> {
    let tag = props
        .iter()
        .find(|t| t.name == "Format")
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: "Texture2D has no Format property".into(),
        })?;
    // When the ByteProperty payload holds an 8-byte FName, `read_cooked_property_list`
    // has already resolved the enum name from the package name table.
    if let Some(name) = tag.enum_name.as_deref() {
        if let Some(fmt) = format_from_name(name) {
            return Ok(fmt);
        }
    }
    let ordinal = tag.as_byte().ok_or_else(|| ParseError::InvalidData {
        offset: 0,
        message: "Format property has no value byte".into(),
    })?;
    format_from_ordinal(ordinal).ok_or(ParseError::UnsupportedCompression {
        codec: "UE3 EPixelFormat (HDR float / render-target / V8U8 formats aren't decoded)",
    })
}

fn read_fname(r: &mut BinaryReader, names: &[NameTableEntry]) -> Result<String> {
    let offset = r.position();
    let index = r.read_i32()?;
    let _number = r.read_i32()?;
    names
        .get(index.max(0) as usize)
        .map(|n| n.name.clone())
        .ok_or(ParseError::IndexOutOfRange {
            offset,
            index: index as i64,
            len: names.len(),
        })
}

/// Cooked UE3 property list: i32 FNames, i32 size/array index, no compact index.
fn read_cooked_property_list(
    r: &mut BinaryReader,
    names: &[NameTableEntry],
    version: i32,
) -> Result<Vec<PropertyTag>> {
    let mut tags = Vec::new();
    loop {
        let name = read_fname(r, names)?;
        if name == "None" {
            break;
        }
        let prop_type = read_fname(r, names)?;
        let size = r.read_i32()?;
        let array_index = r.read_i32()?;
        let mut enum_name = None;
        // FPropertyTag tail: BoolValue (int32 below ArVer 673, then byte),
        // EnumName for ByteProperty from ArVer 633.
        if prop_type == "ByteProperty" && version >= 633 {
            let _enum = read_fname(r, names)?;
        }
        let (value, bool_value) = if prop_type == "BoolProperty" {
            let v = if version < 673 {
                r.read_i32()? != 0
            } else {
                r.read_u8()? != 0
            };
            (Vec::new(), v)
        } else if prop_type == "StructProperty" {
            let _struct = read_fname(r, names)?;
            (r.read_bytes(size.max(0) as usize)?.to_vec(), false)
        } else {
            let bytes = r.read_bytes(size.max(0) as usize)?.to_vec();
            if prop_type == "ByteProperty" && bytes.len() == 8 {
                let raw: [u8; 4] = bytes[..4].try_into().unwrap();
                let idx = match r.endianness() {
                    Endianness::Little => i32::from_le_bytes(raw),
                    Endianness::Big => i32::from_be_bytes(raw),
                };
                enum_name = names.get(idx.max(0) as usize).map(|n| n.name.clone());
            }
            (bytes, false)
        };
        tags.push(PropertyTag {
            name,
            prop_type,
            struct_name: None,
            enum_name,
            array_index,
            value,
            bool_value,
        });
    }
    Ok(tags)
}

enum BulkPayload {
    Unused,
    Inline(Vec<u8>),
    External {
        flags: u32,
        element_count: i32,
        size_on_disk: i32,
        offset_in_file: i32,
    },
}

fn decompress_bulk(
    raw: &[u8],
    flags: u32,
    element_count: usize,
    endianness: Endianness,
) -> Result<Vec<u8>> {
    if flags & BULKDATA_COMPRESSED_LZO != 0 {
        return compression::decompress_ue3_chunk(
            raw,
            element_count,
            CompressionCodec::Lzo,
            endianness,
        );
    }
    if flags & BULKDATA_COMPRESSED_ZLIB != 0 {
        return compression::decompress_ue3_chunk(
            raw,
            element_count,
            CompressionCodec::Zlib,
            endianness,
        );
    }
    if flags & BULKDATA_COMPRESSED_LZX != 0 {
        return compression::decompress_ue3_chunk(
            raw,
            element_count,
            CompressionCodec::Lzx,
            endianness,
        );
    }
    Ok(raw.to_vec())
}

fn read_bulk_entry(r: &mut BinaryReader) -> Result<BulkPayload> {
    let flags = r.read_u32()?;
    let element_count = r.read_i32()?;
    let size_on_disk = r.read_i32()?;
    let offset_in_file = r.read_i32()?;
    if flags & BULKDATA_UNUSED != 0 {
        return Ok(BulkPayload::Unused);
    }
    if flags & BULKDATA_STORE_IN_SEPARATE_FILE != 0 {
        return Ok(BulkPayload::External {
            flags,
            element_count,
            size_on_disk,
            offset_in_file,
        });
    }
    if element_count <= 0 {
        return Ok(BulkPayload::Inline(Vec::new()));
    }
    let on_disk = if size_on_disk > 0 {
        size_on_disk as usize
    } else {
        element_count as usize
    };
    let count = element_count as usize;
    if on_disk > MAX_TFC_MIP_BYTES || count > MAX_TFC_MIP_BYTES {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("inline bulk mip exceeds 64 MiB cap ({on_disk} / {count})"),
        });
    }
    let raw = r.read_bytes(on_disk)?.to_vec();
    decompress_bulk(&raw, flags, count, r.endianness()).map(BulkPayload::Inline)
}

/// Read an inline `FByteBulkData`: `None` when the payload is unused or
/// lives in a `.tfc` texture file cache.
pub(crate) fn read_bulk_payload(r: &mut BinaryReader) -> Result<Option<Vec<u8>>> {
    match read_bulk_entry(r)? {
        BulkPayload::Inline(bytes) => Ok(Some(bytes)),
        BulkPayload::Unused | BulkPayload::External { .. } => Ok(None),
    }
}

fn resolve_tfc_name(
    props: &[PropertyTag],
    names: &[NameTableEntry],
    endianness: Endianness,
) -> Option<String> {
    let tag = props
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case("TextureFileCacheName"))?;
    let raw: [u8; 4] = tag.value.get(..4)?.try_into().ok()?;
    let idx = match endianness {
        Endianness::Little => i32::from_le_bytes(raw),
        Endianness::Big => i32::from_be_bytes(raw),
    };
    let name = names.get(usize::try_from(idx).ok()?)?.name.as_str();
    (!name.is_empty() && !name.eq_ignore_ascii_case("None")).then(|| name.to_string())
}

fn find_tfc_file(dirs: &[&Path], tfc_name: &str) -> Option<PathBuf> {
    let base = if tfc_name.len() >= 4 && tfc_name[tfc_name.len() - 4..].eq_ignore_ascii_case(".tfc")
    {
        &tfc_name[..tfc_name.len() - 4]
    } else {
        tfc_name
    };
    let target = format!("{base}.tfc");
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(&target))
            {
                return Some(path);
            }
        }
    }
    None
}

fn read_external_mip(
    tfc_path: &Path,
    flags: u32,
    element_count: i32,
    size_on_disk: i32,
    offset_in_file: i32,
    endianness: Endianness,
) -> Result<Vec<u8>> {
    if offset_in_file < 0 || size_on_disk <= 0 || element_count <= 0 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "invalid TFC bulk header (offset={offset_in_file}, disk={size_on_disk}, count={element_count})"
            ),
        });
    }
    let on_disk = size_on_disk as usize;
    let count = element_count as usize;
    if on_disk > MAX_TFC_MIP_BYTES || count > MAX_TFC_MIP_BYTES {
        return Err(ParseError::InvalidData {
            offset: offset_in_file as u64,
            message: format!("TFC mip payload exceeds 64 MiB cap ({on_disk} / {count})"),
        });
    }
    let mut file = File::open(tfc_path).map_err(|e| ParseError::InvalidData {
        offset: offset_in_file as u64,
        message: format!("failed to open {}: {e}", tfc_path.display()),
    })?;
    let file_len = file
        .metadata()
        .map_err(|e| ParseError::InvalidData {
            offset: offset_in_file as u64,
            message: format!("failed to stat {}: {e}", tfc_path.display()),
        })?
        .len();
    let start = offset_in_file as u64;
    let end = start.checked_add(on_disk as u64);
    if end.is_none_or(|e| e > file_len) {
        return Err(ParseError::InvalidData {
            offset: start,
            message: format!(
                "TFC mip range {start}..+{on_disk} past end of {} ({file_len} bytes)",
                tfc_path.display()
            ),
        });
    }
    file.seek(SeekFrom::Start(start))
        .map_err(|e| ParseError::InvalidData {
            offset: start,
            message: format!("failed to seek {}: {e}", tfc_path.display()),
        })?;
    let mut raw = vec![0u8; on_disk];
    file.read_exact(&mut raw)
        .map_err(|e| ParseError::InvalidData {
            offset: start,
            message: format!("failed to read {}: {e}", tfc_path.display()),
        })?;
    decompress_bulk(&raw, flags, count, endianness)
}

fn expected_mip_bytes(format: TextureFormat, width: u32, height: u32) -> usize {
    let (w, h) = (width as usize, height as usize);
    match format {
        TextureFormat::G8 => w * h,
        TextureFormat::Bgra8 => w * h * 4,
        TextureFormat::Dxt1 | TextureFormat::Bc4 => w.div_ceil(4) * h.div_ceil(4) * 8,
        TextureFormat::Dxt3 | TextureFormat::Dxt5 | TextureFormat::Bc5 => {
            w.div_ceil(4) * h.div_ceil(4) * 16
        }
        _ => 0,
    }
}

/// UE3 2D sampler addressing. Missing properties keep the wrapping default.
pub(crate) fn address_modes(
    data: &[u8],
    package: &Package,
    index: usize,
) -> Option<[&'static str; 2]> {
    use super::props;
    use crate::assets::common::export_reader;

    let mut reader = export_reader(package, package.exports.get(index)?, data).ok()?;
    props::skip_net_index(&mut reader).ok()?;
    let mut modes = ["wrap"; 2];
    while let Some(tag) = props::read_tag(&mut reader, package).ok()? {
        let axis = match tag.name.as_str() {
            "AddressX" => 0,
            "AddressY" => 1,
            _ => {
                props::skip_value(&mut reader, &tag).ok()?;
                continue;
            }
        };
        modes[axis] = match props::read_enum_value(&mut reader, package, &tag)
            .ok()?
            .as_str()
        {
            "TA_Clamp" | "1" => "clamp",
            "TA_Mirror" | "2" => "mirror",
            _ => "wrap",
        };
    }
    Some(modes)
}

/// A texture's signed RGB unpacking, independent of the material input using it.
pub(crate) fn has_signed_rgb(data: &[u8], package: &Package, index: usize) -> Option<bool> {
    use super::props;
    use crate::assets::common::export_reader;

    let mut reader = export_reader(package, package.exports.get(index)?, data).ok()?;
    props::skip_net_index(&mut reader).ok()?;
    let mut signed = false;
    while let Some(tag) = props::read_tag(&mut reader, package).ok()? {
        match tag.name.as_str() {
            "CompressionSettings" if tag.is_type("ByteProperty") => {
                signed |= props::read_enum_value(&mut reader, package, &tag)
                    .ok()?
                    .starts_with("TC_Normalmap");
            }
            "UnpackMin" if tag.is_type("FloatProperty") && tag.size == 4 && tag.array_index < 3 => {
                signed |= reader.read_f32().ok()? < 0.0;
            }
            _ => props::skip_value(&mut reader, &tag).ok()?,
        }
    }
    Some(signed)
}

/// UE3 cube faces in DDS/Direct3D axis order.
pub(crate) fn cube_faces(data: &[u8], package: &Package, index: usize) -> Option<[ObjectRef; 6]> {
    use super::props;
    use crate::assets::common::{export_class_name, export_reader};

    let export = package.exports.get(index)?;
    if export_class_name(package, export) != "TextureCube" {
        return None;
    }
    let names = [
        "FacePosX", "FaceNegX", "FacePosY", "FaceNegY", "FacePosZ", "FaceNegZ",
    ];
    let mut faces = [ObjectRef::Null; 6];
    let mut reader = export_reader(package, export, data).ok()?;
    props::skip_net_index(&mut reader).ok()?;
    while let Some(tag) = props::read_tag(&mut reader, package).ok()? {
        if let Some(face) = names.iter().position(|name| tag.name == *name) {
            if tag.is_type("ObjectProperty") && tag.size == 4 {
                faces[face] = ObjectRef::from_raw(reader.read_i32().ok()?);
                continue;
            }
        }
        props::skip_value(&mut reader, &tag).ok()?;
    }
    faces.iter().all(|face| !face.is_null()).then_some(faces)
}

pub fn read_texture(data: &[u8], package: &Package, export_index: usize) -> Result<IrTexture> {
    read_texture_with_tfc(data, package, export_index, &[])
}

pub fn read_texture_with_tfc(
    data: &[u8],
    package: &Package,
    export_index: usize,
    extra_tfc_dirs: &[&Path],
) -> Result<IrTexture> {
    read_texture_with_mip_status(data, package, export_index, extra_tfc_dirs)
        .map(|(texture, _)| texture)
}

/// Read a texture and report whether any mip above its decoded base was unavailable.
pub(crate) fn read_texture_with_mip_status(
    data: &[u8],
    package: &Package,
    export_index: usize,
    extra_tfc_dirs: &[&Path],
) -> Result<(IrTexture, bool)> {
    let export = package
        .exports
        .get(export_index)
        .ok_or(ParseError::IndexOutOfRange {
            offset: 0,
            index: export_index as i64,
            len: package.exports.len(),
        })?;

    let endianness = if package.reverse_bytes {
        Endianness::Big
    } else {
        Endianness::Little
    };
    let mut r = BinaryReader::with_endianness(data, endianness);
    r.seek(export.serial_offset as u64);
    if package.header.version >= 322 {
        let _net_index = r.read_i32()?;
    }
    let props = read_cooked_property_list(&mut r, &package.names, package.header.version)?;
    let format = resolve_format(&props)?;
    let _source_art = read_bulk_payload(&mut r)?;

    let mut tfc_dirs: Vec<&Path> = extra_tfc_dirs.to_vec();
    if let Some(dir) = package.source_dir.as_deref() {
        tfc_dirs.push(dir);
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            tfc_dirs.push(parent);
        }
    }
    let tfc_name = resolve_tfc_name(&props, &package.names, endianness);
    let tfc_path = tfc_name
        .as_deref()
        .and_then(|name| find_tfc_file(&tfc_dirs, name));

    let mip_count = r.read_i32()?;
    if !(0..=MAX_MIP_LEVELS).contains(&mip_count) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible mip count {mip_count}"),
        });
    }

    // Cooked packages may keep only the lower mips inline while top mips live
    // in a companion `.tfc`; stream external mips from `.tfc` when found,
    // otherwise fall back cleanly to the remaining inline mips.
    let mut mips = Vec::with_capacity(mip_count as usize);
    let mut external = false;
    let mut missing_top_mips = false;
    let is_xbox360 = package.is_ut3_xbox360();
    for mip_index in 0..mip_count {
        let payload_entry = read_bulk_entry(&mut r)?;
        let width = r.read_i32()?;
        let height = r.read_i32()?;
        let mip_bytes = match payload_entry {
            BulkPayload::Unused => {
                external = true;
                continue;
            }
            BulkPayload::Inline(bytes) if !bytes.is_empty() => bytes,
            BulkPayload::Inline(_) => {
                external = true;
                continue;
            }
            BulkPayload::External {
                flags,
                element_count,
                size_on_disk,
                offset_in_file,
            } => {
                let Some(path) = tfc_path.as_deref() else {
                    tracing::warn!(
                        texture = %export.object_name,
                        mip = mip_index,
                        tfc = tfc_name.as_deref().unwrap_or("<none>"),
                        "UE3 .tfc file not found; falling back to inline lower mips"
                    );
                    external = true;
                    continue;
                };
                match read_external_mip(
                    path,
                    flags,
                    element_count,
                    size_on_disk,
                    offset_in_file,
                    endianness,
                ) {
                    Ok(bytes) if !bytes.is_empty() => bytes,
                    Ok(_) => {
                        external = true;
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(
                            texture = %export.object_name,
                            mip = mip_index,
                            error = %e,
                            "UE3 .tfc streamed mip failed; falling back to inline lower mips"
                        );
                        external = true;
                        continue;
                    }
                }
            }
        };
        if width <= 0 || height <= 0 {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible mip dimensions {width}x{height}"),
            });
        }
        let (width, height) = (width as u32, height as u32);
        // Once a mip has started the packed tail (a side of 16 texels or
        // less), the smaller mips after it share that tile at other offsets.
        if is_xbox360
            && mips
                .last()
                .is_some_and(|m: &IrTextureMip| m.width <= 16 || m.height <= 16)
        {
            break;
        }
        let mip_bytes = if is_xbox360 {
            match texture::xbox360::untile_xbox360(format, &mip_bytes, width, height) {
                Ok(untiled) => untiled,
                // Small tail mips (<= 16px) can share a packed mip tail.
                Err(ParseError::InvalidData { .. })
                    if !mips.is_empty() && (width <= 16 || height <= 16) =>
                {
                    break
                }
                Err(e) => return Err(e),
            }
        } else {
            mip_bytes
        };

        let expected = expected_mip_bytes(format, width, height);
        if mip_bytes.len() != expected {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!(
                    "mip data is {} bytes, expected {expected} for {width}x{height} \
                     (the assumed UE3 bulk-data layout may not match this package — see the module doc comment)",
                    mip_bytes.len()
                ),
            });
        }

        let rgba8 = texture::decode(format, &mip_bytes, width, height)?;
        missing_top_mips |= mips.is_empty() && external;
        mips.push(IrTextureMip::new(width, height, rgba8)?);
    }

    if mips.is_empty() && external {
        return Err(ParseError::UnsupportedCompression {
            codec: "UE3 streamed bulk data (texture file cache / .tfc)",
        });
    }
    if mips.is_empty() {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: "texture has no mip levels".into(),
        });
    }

    let mut texture = IrTexture::new(export.object_name.clone());
    for mip in mips {
        texture.push_mip(mip)?;
    }
    Ok((texture, missing_top_mips))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::{
        EngineGeneration, ExportEntry, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG,
    };

    fn write_fname(w: &mut BinaryWriter, index: i32) {
        w.write_i32(index);
        w.write_i32(0);
    }

    fn names(strings: &[&str]) -> Vec<NameTableEntry> {
        strings
            .iter()
            .map(|s| NameTableEntry {
                name: (*s).to_string(),
                ..Default::default()
            })
            .collect()
    }

    fn dummy_header() -> PackageHeader {
        PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation: EngineGeneration::Ue3,
            version: 500,
            licensee_version: 0,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: "None".into(),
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
        }
    }

    fn dummy_export(offset: usize) -> ExportEntry {
        ExportEntry {
            class: ObjectRef::Null,
            super_field: ObjectRef::Null,
            archetype: ObjectRef::Null,
            outer: ObjectRef::Null,
            object_name: "Tex0".into(),
            flags: 0,
            serial_size: 0,
            serial_offset: offset as i64,
        }
    }

    #[test]
    fn reads_dxt5_texture_with_inline_bulk_data() {
        // 0=None 1=Format 2=ByteProperty 3=PF_DXT5
        let ns = names(&["None", "Format", "ByteProperty", "PF_DXT5"]);

        let mut w = BinaryWriter::new();
        let offset = w.position();
        w.write_i32(0); // NetIndex
        write_fname(&mut w, 1); // Format
        write_fname(&mut w, 2); // ByteProperty
        w.write_i32(8);
        w.write_i32(0);
        write_fname(&mut w, 3); // PF_DXT5 value
        write_fname(&mut w, 0); // None
                                // empty SourceArt bulk
        w.write_u32(0);
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);

        w.write_i32(1); // mip count
        w.write_u32(0); // bulk data flags (inline)
        w.write_i32(16); // element count: one 4x4 DXT5 block = 16 bytes
        w.write_i32(16); // size on disk
        w.write_i32(-1); // offset
        w.write_bytes(&[0u8; 16]);
        w.write_i32(4);
        w.write_i32(4);

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(),
            names: ns,
            imports: Vec::new(),
            exports: vec![dummy_export(offset as usize)],
            reverse_bytes: false,
            source_dir: None,
        };

        let texture = read_texture(&data, &package, 0).unwrap();
        assert_eq!(texture.width, 4);
        assert_eq!(texture.height, 4);
    }

    #[test]
    fn streamed_bulk_data_reports_clear_unsupported_error() {
        let ns = names(&["None", "Format", "ByteProperty", "PF_DXT1"]);
        let mut w = BinaryWriter::new();
        let offset = w.position();
        w.write_i32(0);
        write_fname(&mut w, 1);
        write_fname(&mut w, 2);
        w.write_i32(8);
        w.write_i32(0);
        write_fname(&mut w, 3);
        write_fname(&mut w, 0);
        w.write_u32(0);
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);

        w.write_i32(1); // mip count
        w.write_u32(BULKDATA_STORE_IN_SEPARATE_FILE);
        w.write_i32(8);
        w.write_i32(8);
        w.write_i32(1234); // offset into the .tfc, not this file
        w.write_i32(4); // SizeX
        w.write_i32(4); // SizeY

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(),
            names: ns,
            imports: Vec::new(),
            exports: vec![dummy_export(offset as usize)],
            reverse_bytes: false,
            source_dir: None,
        };

        let err = read_texture(&data, &package, 0).unwrap_err();
        assert!(matches!(err, ParseError::UnsupportedCompression { .. }));
    }

    #[test]
    fn reads_external_tfc_mip_case_insensitively_ahead_of_inline_mips() {
        use flate2::{write::ZlibEncoder, Compression};
        use std::io::Write;

        // 0=None 1=Format 2=ByteProperty 3=PF_DXT1 4=TextureFileCacheName 5=NameProperty 6=CharTextures
        let ns = names(&[
            "None",
            "Format",
            "ByteProperty",
            "PF_DXT1",
            "TextureFileCacheName",
            "NameProperty",
            "CharTextures",
        ]);
        let mut w = BinaryWriter::with_endianness(Endianness::Big);
        let offset = w.position();
        w.write_i32(0); // NetIndex
        write_fname(&mut w, 1); // Format
        write_fname(&mut w, 2); // ByteProperty
        w.write_i32(8);
        w.write_i32(0);
        write_fname(&mut w, 3); // PF_DXT1
        write_fname(&mut w, 4); // TextureFileCacheName
        write_fname(&mut w, 5); // NameProperty
        w.write_i32(8);
        w.write_i32(0);
        write_fname(&mut w, 6); // CharTextures
        write_fname(&mut w, 0); // None

        // Empty SourceArt bulk
        w.write_u32(0);
        w.write_i32(0);
        w.write_i32(0);
        w.write_i32(0);

        // Prepare external 8x8 DXT1 mip (32 bytes = four 4x4 blocks), Zlib-compressed inside CHARTEXTURES.TFC.
        let top_mip_raw = vec![0u8; 32];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(&top_mip_raw).unwrap();
        let compressed = enc.finish().unwrap();

        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let tmp_dir =
            std::env::temp_dir().join(format!("unrealizer_tfc_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let tmp = TempDir(tmp_dir);
        let tfc_offset = 64u32;
        let mut tfc_bytes = vec![0xAAu8; tfc_offset as usize];
        tfc_bytes.extend_from_slice(&compressed);
        std::fs::write(tmp.0.join("CHARTEXTURES.TFC"), &tfc_bytes).unwrap();

        w.write_i32(2); // mip count: 1 external + 1 inline
                        // Mip 0: external Zlib-compressed 8x8
        w.write_u32(BULKDATA_STORE_IN_SEPARATE_FILE | BULKDATA_COMPRESSED_ZLIB);
        w.write_i32(top_mip_raw.len() as i32);
        w.write_i32(compressed.len() as i32);
        w.write_i32(tfc_offset as i32);
        w.write_i32(8);
        w.write_i32(8);
        // Mip 1: inline uncompressed 4x4 (8 bytes)
        w.write_u32(0);
        w.write_i32(8);
        w.write_i32(8);
        w.write_i32(-1);
        w.write_bytes(&[0u8; 8]);
        w.write_i32(4);
        w.write_i32(4);

        let data = w.into_bytes();
        let mut header = dummy_header();
        header.version = 512; // PS3 big-endian (RSX linear DXT, no Xbox untile)
        let package = Package {
            header,
            names: ns.clone(),
            imports: Vec::new(),
            exports: vec![dummy_export(offset as usize)],
            reverse_bytes: true,
            source_dir: Some(tmp.0.clone()),
        };

        let (tex, missing_top_mips) =
            read_texture_with_mip_status(&data, &package, 0, &[]).unwrap();
        assert_eq!((tex.width, tex.height), (8, 8));
        assert_eq!(tex.mips.len(), 2);
        assert!(!missing_top_mips);

        // When `.tfc` is absent (nor in parent folder), gracefully fall back to the 4x4 inline lower mip.
        let missing_dir = tmp.0.join("nested").join("absent");
        let fallback_pkg = Package {
            source_dir: Some(missing_dir),
            ..package
        };
        let (fallback_tex, missing_top_mips) =
            read_texture_with_mip_status(&data, &fallback_pkg, 0, &[]).unwrap();
        assert_eq!((fallback_tex.width, fallback_tex.height), (4, 4));
        assert_eq!(fallback_tex.mips.len(), 1);
        assert!(missing_top_mips);
    }
}
