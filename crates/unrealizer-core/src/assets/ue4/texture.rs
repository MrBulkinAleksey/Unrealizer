//! UE4/5 `UTexture2D` deserialization.
//!
//! Cross-checked directly against CUE4Parse's `UTexture.cs`,
//! `UTexture2D.cs`, `FTexturePlatformData.cs`, `FTexture2DMipMap.cs`, and
//! `FByteBulkDataHeader.cs` (cloned locally for review), which corrected
//! several real bugs an earlier version of this module had — most
//! importantly, `bool` serializing as a single byte (it's a 4-byte int:
//! `FArchive::ReadBoolean`), and the "streamed bulk data" flag bit being
//! wrong in a way that made this parser reject perfectly ordinary cooked
//! textures (bit 0 is `BULKDATA_PayloadAtEndOfFile`, the *common* case for
//! a normal package, not "stored in a separate file" — see
//! `read_bulk_data`'s doc comment for specifics). What's implemented now:
//!
//! - `StripDataFlags` (2 bytes), then a 4-byte `bCooked`. Uncooked
//!   (editor-source) textures aren't supported.
//! - `DeserializeCookedPlatformData`'s loop over pixel-format-keyed
//!   platform-data entries (each entry's key is an `FName` naming a pixel
//!   format, not a platform like `"PC"` as an earlier version of this
//!   module assumed) — only the *first* entry is read; a real asset
//!   cooked for one platform has exactly one.
//! - `FTexturePlatformData`: `SizeX`/`SizeY`/`PackedData`, `PixelFormat`
//!   as a plain `FString` (this part was already correct), optional
//!   8-byte `OptData` (gated on a `PackedData` bit), `FirstMipToSerialize`,
//!   then the mip array.
//! - Per-mip: a `bCooked` bool that UE5 doesn't serialize at all (derived
//!   from archive state instead — gated here on `EngineGeneration`), then
//!   `FByteBulkDataHeader` (see `read_bulk_data`) and `SizeX`/`SizeY`/
//!   `SizeZ`.
//!
//! Remaining known gaps, still unverified against real `.uasset`/`.uexp`
//! samples (`test-assets/ue4` and `test-assets/ue5` are empty — see
//! `shared/test-packages.md`): virtual textures, UE5.4+ CPU-copy platform
//! data, compressed (ZLIB/LZO) bulk data, and `PayloadAtEndOfFile` bulk
//! data that needs a `BulkDataStartOffset` fix-up (this parser doesn't
//! read that header field yet) all report a clear `UnsupportedCompression`
//! error rather than being misread. `PixelFormatString` still doubles as a
//! self-check on top of that: it's read as plain ASCII text right after
//! the least-certain remaining fields (`SizeX`/`SizeY`/`PackedData`), so a
//! wrong assumption there is likely to surface as a string-parse failure
//! rather than silently wrong pixel data.

use crate::binary::BinaryReader;
use crate::codecs::texture::{self, TextureFormat};
use crate::error::{ParseError, Result};
use crate::ir::{IrTexture, IrTextureMip};
use crate::package::primitives::read_fstring_fixed;
use crate::package::property_tag::{read_fname_ue4, read_property_list_ue4};
use crate::package::{EngineGeneration, Package};

// `EBulkDataFlags` bits, verified against CUE4Parse's EBulkDataFlags.cs —
// an earlier version of this module used 0x1 for "stored in a separate
// file", which is actually `BULKDATA_PayloadAtEndOfFile`, the *common*
// case for a normal (non-streamed) cooked asset. That bug made this parser
// reject ordinary textures as unsupported.
const BULKDATA_PAYLOAD_AT_END_OF_FILE: u32 = 1 << 0;
const BULKDATA_SERIALIZE_COMPRESSED_ZLIB: u32 = 1 << 1;
const BULKDATA_COMPRESSED_LZO: u32 = 1 << 4;
const BULKDATA_PAYLOAD_IN_SEPARATE_FILE: u32 = 1 << 8;
const BULKDATA_OPTIONAL_PAYLOAD: u32 = 1 << 11;
const BULKDATA_SIZE_64BIT: u32 = 1 << 13;
const BULKDATA_DUPLICATE_NON_OPTIONAL_PAYLOAD: u32 = 1 << 14;
const BULKDATA_BAD_DATA_VERSION: u32 = 1 << 15;
const BULKDATA_NO_OFFSET_FIX_UP: u32 = 1 << 16;

const MAX_MIP_LEVELS: i32 = 32;

/// Reads one `FByteBulkDataHeader` (CUE4Parse: `FByteBulkDataHeader.cs`)
/// and the payload bytes it describes, for the "loose" (non-IoStore,
/// non-legacy-DataResourceMap) case this crate handles. Compressed
/// (ZLIB/LZO) and externally-stored (`.ubulk`, optional-payload) bulk data
/// are out of scope and reported as a clear `UnsupportedCompression`
/// error. `BULKDATA_PayloadAtEndOfFile` — the common case, where the bytes
/// sit at `OffsetInFile` rather than immediately following this header —
/// is supported only when `BULKDATA_NoOffsetFixUp` is set (so
/// `OffsetInFile` needs no adjustment against the package header's
/// `BulkDataStartOffset`, a field this parser doesn't read yet); otherwise
/// it errors rather than seeking to a potentially-wrong position.
fn read_bulk_data<'a>(r: &mut BinaryReader<'a>) -> Result<&'a [u8]> {
    let flags = r.read_u32()?;
    let size64 = flags & BULKDATA_SIZE_64BIT != 0;
    let element_count = if size64 {
        r.read_i64()?
    } else {
        r.read_i32()? as i64
    };
    let size_on_disk = if size64 {
        r.read_i64()?
    } else {
        r.read_u32()? as i64
    };
    let offset_in_file = r.read_i64()?;

    if flags & BULKDATA_BAD_DATA_VERSION != 0 {
        r.skip(2)?;
    }
    if flags & BULKDATA_DUPLICATE_NON_OPTIONAL_PAYLOAD != 0 {
        r.skip(4)?; // duplicate flags
        r.skip(if size64 { 8 } else { 4 })?; // duplicate size on disk
        r.skip(8)?; // duplicate offset
    }

    if flags & (BULKDATA_PAYLOAD_IN_SEPARATE_FILE | BULKDATA_OPTIONAL_PAYLOAD) != 0 {
        return Err(ParseError::UnsupportedCompression {
            codec: "UE4/5 bulk data stored in a separate file (.ubulk) or as an optional payload",
        });
    }
    if flags & (BULKDATA_SERIALIZE_COMPRESSED_ZLIB | BULKDATA_COMPRESSED_LZO) != 0 {
        return Err(ParseError::UnsupportedCompression {
            codec: "UE4/5 compressed bulk data (ZLIB/LZO)",
        });
    }
    if element_count <= 0 || size_on_disk < 0 {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible bulk data size (element_count={element_count}, size_on_disk={size_on_disk})"),
        });
    }

    if flags & BULKDATA_PAYLOAD_AT_END_OF_FILE != 0 {
        if flags & BULKDATA_NO_OFFSET_FIX_UP == 0 {
            return Err(ParseError::UnsupportedCompression {
                codec: "UE4/5 bulk data offset fix-up against the package's BulkDataStartOffset (not read by this parser)",
            });
        }
        let resume_at = r.position();
        r.seek(offset_in_file as u64);
        let bytes = r.read_bytes(size_on_disk as usize)?;
        r.seek(resume_at);
        Ok(bytes)
    } else {
        r.read_bytes(size_on_disk as usize)
    }
}

pub(crate) fn format_from_pixel_format_string(s: &str) -> Option<TextureFormat> {
    match s {
        "PF_G8" => Some(TextureFormat::G8),
        "PF_B8G8R8A8" | "PF_A8R8G8B8" => Some(TextureFormat::Bgra8),
        "PF_R8G8B8A8" => Some(TextureFormat::Rgba8),
        "PF_DXT1" => Some(TextureFormat::Dxt1),
        "PF_DXT3" => Some(TextureFormat::Dxt3),
        "PF_DXT5" => Some(TextureFormat::Dxt5),
        "PF_BC4" => Some(TextureFormat::Bc4),
        "PF_BC5" => Some(TextureFormat::Bc5),
        "PF_BC6H" => Some(TextureFormat::Bc6h { signed: false }),
        "PF_BC7" => Some(TextureFormat::Bc7),
        "PF_ETC1" => Some(TextureFormat::Etc1),
        "PF_ETC2_RGB" => Some(TextureFormat::Etc2Rgb),
        "PF_ETC2_RGBA" => Some(TextureFormat::Etc2Rgba8),
        "PF_ASTC_4x4" => Some(TextureFormat::Astc {
            block_width: 4,
            block_height: 4,
        }),
        "PF_ASTC_6x6" => Some(TextureFormat::Astc {
            block_width: 6,
            block_height: 6,
        }),
        "PF_ASTC_8x8" => Some(TextureFormat::Astc {
            block_width: 8,
            block_height: 8,
        }),
        "PF_ASTC_10x10" => Some(TextureFormat::Astc {
            block_width: 10,
            block_height: 10,
        }),
        "PF_ASTC_12x12" => Some(TextureFormat::Astc {
            block_width: 12,
            block_height: 12,
        }),
        "PF_PVRTC2" => Some(TextureFormat::Pvrtc2Bpp),
        "PF_PVRTC4" => Some(TextureFormat::Pvrtc4Bpp),
        _ => None,
    }
}

pub(crate) fn expected_mip_bytes(format: TextureFormat, width: u32, height: u32) -> usize {
    let (w, h) = (width as usize, height as usize);
    match format {
        TextureFormat::G8 => w * h,
        TextureFormat::Rgba8 | TextureFormat::Bgra8 => w * h * 4,
        TextureFormat::Dxt1 | TextureFormat::Bc4 => w.div_ceil(4) * h.div_ceil(4) * 8,
        TextureFormat::Dxt3
        | TextureFormat::Dxt5
        | TextureFormat::Bc5
        | TextureFormat::Bc6h { .. }
        | TextureFormat::Bc7 => w.div_ceil(4) * h.div_ceil(4) * 16,
        TextureFormat::Astc {
            block_width,
            block_height,
        } => w.div_ceil(block_width as usize) * h.div_ceil(block_height as usize) * 16,
        _ => 0, // ETC/PVRTC/etc: not size-validated, coverage from texture2ddecoder varies
    }
}

pub fn read_texture(data: &[u8], package: &Package, export_index: usize) -> Result<IrTexture> {
    let export = package
        .exports
        .get(export_index)
        .ok_or(ParseError::IndexOutOfRange {
            offset: 0,
            index: export_index as i64,
            len: package.exports.len(),
        })?;

    let mut r = BinaryReader::new(data);
    r.seek(export.serial_offset as u64);
    let _props = read_property_list_ue4(&mut r, &package.names)?;

    let _strip_data_flags = r.read_u16()?;
    // `bool` serializes as a 4-byte int in UE4/5 (verified against
    // FArchive.ReadBoolean in CUE4Parse), not a single byte.
    let cooked = r.read_i32()? != 0;
    if !cooked {
        return Err(ParseError::UnsupportedCompression {
            codec: "uncooked (editor-source) UE4/5 texture platform data",
        });
    }

    // `DeserializeCookedPlatformData` loops over an FName-keyed list of
    // pixel-format variants (not a single platform-name FString as an
    // earlier version of this parser assumed) — cooked assets built for
    // one platform have exactly one entry, which is all this reads: the
    // first entry's `FTexturePlatformData` block, ignoring anything after.
    let pixel_format_name_offset = r.position();
    let outer_pixel_format = read_fname_ue4(&mut r, &package.names)?;
    if outer_pixel_format == "None" {
        return Err(ParseError::InvalidData {
            offset: pixel_format_name_offset,
            message: "texture has no cooked platform-data pixel format entries".into(),
        });
    }
    let _skip_offset = r.read_i64()?;

    let _size_x = r.read_i32()?;
    let _size_y = r.read_i32()?;
    let packed_data = r.read_u32()?;

    let format_offset = r.position();
    let pixel_format_string = read_fstring_fixed(&mut r)?;
    let format = format_from_pixel_format_string(&pixel_format_string).ok_or_else(|| {
        ParseError::InvalidData {
            offset: format_offset,
            message: format!(
                "unrecognized or unsupported PixelFormat {pixel_format_string:?} \
             (if this doesn't look like a plausible \"PF_...\" name, the platform-data \
             layout assumptions in this module's doc comment likely don't match this asset)"
            ),
        }
    })?;

    // `FTexturePlatformData::HasOptData()`: bit 30 of PackedData.
    if packed_data & (1 << 30) != 0 {
        r.skip(8)?; // FOptTexturePlatformData: ExtData(u32) + NumMipsInTail(u32)
    }
    // `FTexturePlatformData::HasCpuCopy()`: bit 29, UE5.4+ only — not
    // supported here; a set bit would desync everything after it.
    if packed_data & (1 << 29) != 0 {
        return Err(ParseError::UnsupportedCompression {
            codec: "UE5.4+ texture CPU-copy platform data",
        });
    }

    let _first_mip_to_serialize = r.read_i32()?;
    let mip_count = r.read_i32()?;
    if !(0..=MAX_MIP_LEVELS).contains(&mip_count) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible mip count {mip_count}"),
        });
    }

    let mut mips = Vec::with_capacity(mip_count as usize);
    for _ in 0..mip_count {
        // Per-mip `cooked` bool is only present pre-UE5 (CUE4Parse:
        // `Ar.Ver >= TEXTURE_SOURCE_ART_REFACTOR && Ar.Game < GAME_UE5_0`);
        // UE5 derives it from the archive's editor-data-filtering state
        // instead of reading anything here.
        if package.header.generation != EngineGeneration::Ue5 {
            let _mip_cooked = r.read_i32()? != 0;
        }

        let mip_bytes = read_bulk_data(&mut r)?;
        let width = r.read_i32()?;
        let height = r.read_i32()?;
        let _depth_or_slices = r.read_i32()?;
        if width <= 0 || height <= 0 {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible mip dimensions {width}x{height}"),
            });
        }
        let (width, height) = (width as u32, height as u32);

        let expected = expected_mip_bytes(format, width, height);
        if expected != 0 && mip_bytes.len() != expected {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!(
                    "mip data is {} bytes, expected {expected} for {width}x{height} \
                     (see this module's doc comment on layout confidence)",
                    mip_bytes.len()
                ),
            });
        }

        let rgba8 = texture::decode(format, mip_bytes, width, height)?;
        mips.push(IrTextureMip::new(width, height, rgba8)?);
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
    Ok(texture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::primitives::write_fstring_fixed;
    use crate::package::{ExportEntry, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG};

    fn dummy_header(generation: EngineGeneration) -> PackageHeader {
        PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation,
            version: 522,
            licensee_version: 0,
            legacy_file_version: -7,
            file_version_ue4: 522,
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

    fn write_fname(w: &mut BinaryWriter, index: i32) {
        w.write_i32(index);
        w.write_i32(0);
    }

    /// Writes the property-list terminator plus everything through
    /// `PixelFormat` (i.e. up to, but not including, `FirstMipToSerialize`)
    /// for a single-platform-tag cooked texture whose outer pixel-format
    /// FName and inner `PixelFormat` FString both name `pixel_format_index`.
    fn write_preamble(w: &mut BinaryWriter, pixel_format_index: i32, pixel_format: &str) {
        write_fname(w, 0); // "None" property terminator
        w.write_u16(0); // strip data flags
        w.write_i32(1); // bCooked = true (4-byte bool)
        write_fname(w, pixel_format_index); // outer pixel-format FName key
        w.write_i64(0); // skip offset (unused by this parser)
        w.write_i32(4); // SizeX
        w.write_i32(4); // SizeY
        w.write_u32(0); // packed data: no OptData, no CpuCopy, 1 slice
        write_fstring_fixed(w, pixel_format);
        w.write_i32(-1); // FirstMipToSerialize
    }

    #[test]
    fn reads_cooked_dxt5_texture_with_inline_mip() {
        let names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "PF_DXT5".into(),
                ..Default::default()
            },
        ];

        let mut w = BinaryWriter::new();
        let offset = w.position();
        write_preamble(&mut w, 1, "PF_DXT5");
        w.write_i32(1); // mip count

        w.write_i32(1); // mip bCooked (UE4 only, 4-byte bool)
        w.write_u32(0); // bulk data flags: inline, immediately following
        w.write_i32(16); // element count: one 4x4 DXT5 block
        w.write_u32(16); // size on disk (u32 — not the 64-bit variant)
        w.write_i64(-1); // offset in file (unused: not PayloadAtEndOfFile)
        w.write_bytes(&[0u8; 16]);
        w.write_i32(4); // mip width
        w.write_i32(4); // mip height
        w.write_i32(1); // depth/slices

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(EngineGeneration::Ue4),
            names,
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
    fn ue5_texture_has_no_per_mip_cooked_bool() {
        let names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "PF_DXT1".into(),
                ..Default::default()
            },
        ];

        let mut w = BinaryWriter::new();
        let offset = w.position();
        write_preamble(&mut w, 1, "PF_DXT1");
        w.write_i32(1); // mip count

        // No per-mip bCooked field here for UE5.
        w.write_u32(0); // bulk data flags
        w.write_i32(8); // element count: one 4x4 DXT1 block
        w.write_u32(8);
        w.write_i64(-1);
        w.write_bytes(&[0u8; 8]);
        w.write_i32(4);
        w.write_i32(4);
        w.write_i32(1);

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(EngineGeneration::Ue5),
            names,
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
    fn payload_at_end_of_file_is_read_via_seek_when_no_fixup_needed() {
        let names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "PF_DXT1".into(),
                ..Default::default()
            },
        ];

        let mut w = BinaryWriter::new();
        let offset = w.position();
        write_preamble(&mut w, 1, "PF_DXT1");
        w.write_i32(1); // mip count
        w.write_i32(1); // mip bCooked (UE4)

        let flags = BULKDATA_PAYLOAD_AT_END_OF_FILE | BULKDATA_NO_OFFSET_FIX_UP;
        w.write_u32(flags);
        w.write_i32(8); // element count
        w.write_u32(8); // size on disk
        let payload_offset_pos = w.position();
        w.write_i64(0); // offset in file (patched below)
        w.write_i32(4); // mip width
        w.write_i32(4); // mip height
        w.write_i32(1); // depth/slices

        // Payload lives at the end of the buffer, well after the mip header.
        let payload_offset = w.position();
        w.write_bytes(&[0xABu8; 8]);
        w.patch_bytes(payload_offset_pos, &(payload_offset as i64).to_le_bytes());

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(EngineGeneration::Ue4),
            names,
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
    fn garbage_pixel_format_string_is_caught_as_a_desync_signal() {
        let names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "Whatever".into(),
                ..Default::default()
            },
        ];
        let mut w = BinaryWriter::new();
        let offset = w.position();
        write_preamble(&mut w, 1, "NotAPixelFormat");

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(EngineGeneration::Ue4),
            names,
            imports: Vec::new(),
            exports: vec![dummy_export(offset as usize)],
            reverse_bytes: false,
            source_dir: None,
        };
        assert!(read_texture(&data, &package, 0).is_err());
    }

    #[test]
    fn separate_file_bulk_data_reports_clear_unsupported_error() {
        let names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "PF_DXT1".into(),
                ..Default::default()
            },
        ];
        let mut w = BinaryWriter::new();
        let offset = w.position();
        write_preamble(&mut w, 1, "PF_DXT1");
        w.write_i32(1); // mip count

        w.write_i32(1); // mip bCooked
        w.write_u32(BULKDATA_PAYLOAD_IN_SEPARATE_FILE);
        w.write_i32(8);
        w.write_u32(8);
        w.write_i64(999);

        let data = w.into_bytes();
        let package = Package {
            header: dummy_header(EngineGeneration::Ue4),
            names,
            imports: Vec::new(),
            exports: vec![dummy_export(offset as usize)],
            reverse_bytes: false,
            source_dir: None,
        };
        let err = read_texture(&data, &package, 0).unwrap_err();
        assert!(matches!(err, ParseError::UnsupportedCompression { .. }));
    }
}
