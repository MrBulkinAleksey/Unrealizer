//! UE1/UE2 `UTexture` deserialization (UEViewer `UnTexture2.cpp`
//! `UTexture::Serialize`, OldUnreal `UnTex.h` `FMipmap`).
//!
//! Both generations serialize a texture export as a script-property tag list
//! followed by the native mip array; the only structural difference is that
//! UE1 may append a compressed-mipmap array when the `bHasComp` property is
//! set, and the two generations assign the `Format` property byte differently
//! for codes 6-7 (handled by `codecs::texture::resolve_format`).
//!
//! `Format` and `Palette` live in the tag list (the palette is an object
//! reference to a sibling `UPalette` export); the pixel data is the native
//! `TArray<FMipmap>` that follows. P8, raw RGB(A), L8, and DXT1/3/5 are
//! decoded to RGBA8.

use crate::assets::common::{
    ensure_count, export_class_name, export_reader, read_fname_text, read_lazy_count,
    skip_property_list, PkgReader,
};
use crate::codecs::texture::{
    decode_texture_data, pvr, resolve_format_for_package, TEXF_DXT1, TEXF_P8, TEXF_RGB8, TEXF_RGBA8,
};
use crate::error::{ParseError, Result};
use crate::ir::{IrTexture, IrTextureMip};
use crate::package::{EngineGeneration, ExportEntry, ObjectRef, Package};

// UE1/UE2 `EPropType` ids (`info & 0xF`), mirrored from `common::skip_property_list`.
const PROP_BYTE: u8 = 1;
const PROP_INT: u8 = 2;
const PROP_BOOL: u8 = 3;
const PROP_FLOAT: u8 = 4;
const PROP_OBJECT: u8 = 5;
const PROP_NAME: u8 = 6;
const PROP_STRING: u8 = 7;
const PROP_CLASS: u8 = 8;
const PROP_ARRAY: u8 = 9;
const PROP_STRUCT: u8 = 10;
const PROP_VECTOR: u8 = 11;
const PROP_ROTATOR: u8 = 12;
const PROP_STR: u8 = 13;
const PROP_MAP: u8 = 14;
const PROP_FIXED_ARRAY: u8 = 15;

/// Properties this reader cares about on a UE1/UE2 texture export.
#[derive(Default)]
struct TextureProps {
    format: Option<u8>,
    palette: Option<ObjectRef>,
    b_has_comp: bool,
    b_masked: bool,
    b_alpha_texture: bool,
    b_two_sided: bool,
}

/// Find the first export whose class name matches (exact, case-insensitive).
fn find_export<'a>(pkg: &'a Package, class: &str) -> Result<&'a ExportEntry> {
    pkg.exports
        .iter()
        .find(|e| export_class_name(pkg, e).eq_ignore_ascii_case(class))
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: format!("no {class} export found in package"),
        })
}

/// Read a complete UE1/UE2 texture closure from a package: the first
/// `UTexture` export plus its referenced `UPalette` when the format is
/// paletted. `data` is the raw package byte stream the export offsets index
/// into.
pub fn read_texture(pkg: &Package, data: &[u8]) -> Result<IrTexture> {
    let export = find_export(pkg, "Texture")?;
    read_texture_export(pkg, export, data)
}

/// Error message for a texture whose mips are all saved with no bytes: there
/// is nothing to convert (the asset sweep counts it as skipped, not failed).
pub const EMPTY_TEXTURE: &str =
    "texture saved empty: its mips hold no pixel data (nothing to convert)";

/// Read every exportable `UTexture` in the package, in export order.
/// Placeholder textures with zero pixel data (`TEXF_NODATA` or no non-empty
/// mips) are skipped while real decode errors propagate.
pub fn read_all_textures(pkg: &Package, data: &[u8]) -> Result<Vec<IrTexture>> {
    let mut out = Vec::new();
    for e in pkg
        .exports
        .iter()
        .filter(|e| export_class_name(pkg, e).eq_ignore_ascii_case("Texture"))
    {
        match read_texture_export(pkg, e, data) {
            Ok(tex) => out.push(tex),
            Err(ParseError::InvalidData { message, .. })
                if message == "texture has no mip levels" || message == EMPTY_TEXTURE => {}
            Err(ParseError::Unsupported(message))
                if message.starts_with("texture format 6 for UE2") => {}
            Err(err) => return Err(err),
        }
    }
    Ok(out)
}

/// The raw `Format` property byte of a texture export, defaulting to
/// `TEXF_P8` when the tag is absent (the engine's default). Note this is the
/// on-disk code: UE1 codes 6/7 mean DXT3/DXT5 where UE2 means NODATA/DXT3.
pub fn texture_format(pkg: &Package, export: &ExportEntry, data: &[u8]) -> Result<u8> {
    let mut r = export_reader(pkg, export, data)?;
    Ok(read_texture_props(&mut r, pkg)?.format.unwrap_or(TEXF_P8))
}

/// Read a UE2 terrain heightmap (`TEXF_G16`, 16-bit unsigned heights): the
/// base mip's width, height and samples, row by row. An 8-bit (`TEXF_P8`)
/// heightmap, as UT2003-era maps save, gives `256 * index` per sample like
/// `ATerrainInfo::GetHeightmap` (the palette is not used).
pub fn read_heightmap(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<(u32, u32, Vec<u16>)> {
    let mut r = export_reader(pkg, export, data)?;
    let _props = read_texture_props(&mut r, pkg)?;
    let _mip_count = ensure_count(r.read_array_count()?, "mipmaps")?;
    let data_len = ensure_count(read_lazy_count(&mut r)?, "mip data")?;
    let bytes = r.read_bytes(data_len)?.to_vec();
    let width = r.read_i32()?;
    let height = r.read_i32()?;
    let (w, h) = (width.max(0) as u32, height.max(0) as u32);
    if bytes.len() == (w * h) as usize
        && read_texture_props(&mut export_reader(pkg, export, data)?, pkg)?
            .format
            .unwrap_or(TEXF_P8)
            == TEXF_P8
    {
        return Ok((w, h, bytes.iter().map(|&b| u16::from(b) << 8).collect()));
    }
    if bytes.len() != (w * h * 2) as usize {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "heightmap {}x{} has {} bytes, expected 16-bit samples",
                w,
                h,
                bytes.len()
            ),
        });
    }
    let samples = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Ok((w, h, samples))
}

/// Read one `UTexture` export and its closure into an `IrTexture`.
pub fn read_texture_export(pkg: &Package, export: &ExportEntry, data: &[u8]) -> Result<IrTexture> {
    let mut r = export_reader(pkg, export, data)?;

    let props = read_texture_props(&mut r, pkg)?;

    // Native `TArray<FMipmap>`, each: TLazyArray<byte> data, then
    // USize/VSize (i32) and UBits/VBits (byte). Read every mip's raw bytes
    // first (without decoding) so the format can be inferred from the base
    // mip's byte count when the `Format` property is absent.
    // Unreal II writes one extra byte (a copy of `TextureType`) between the
    // property list and the mip array.
    if pkg.header.is_unreal2() {
        r.read_u8()?;
    }
    let mip_count = ensure_count(r.read_array_count()?, "mipmaps")?;
    let mut raw_mips: Vec<(Vec<u8>, u32, u32)> = Vec::with_capacity(mip_count);
    for _ in 0..mip_count {
        let data_len = ensure_count(read_lazy_count(&mut r)?, "mip data")?;
        let indices = r.read_bytes(data_len)?.to_vec();
        let width = r.read_i32()?;
        let height = r.read_i32()?;
        let _ubits = r.read_u8()?;
        let _vbits = r.read_u8()?;

        let width = u32::try_from(width).map_err(|_| ParseError::InvalidData {
            offset: 0,
            message: format!("negative mip width {width}"),
        })?;
        let height = u32::try_from(height).map_err(|_| ParseError::InvalidData {
            offset: 0,
            message: format!("negative mip height {height}"),
        })?;
        raw_mips.push((indices, width, height));
    }

    // Some packages ship the top mips with no data (UC1 Xbox textures,
    // UT2004 DemoPlayerSkins); like UEViewer, start at the first mip that
    // has bytes.
    let first_full = raw_mips
        .iter()
        .position(|(bytes, _, _)| !bytes.is_empty())
        .unwrap_or(0);
    // No mips, or every mip saved with zero bytes (Unreal II `U2.u` sprite
    // frames, a UT2004 `X_jm-prefabs` brick): the package holds no pixels for
    // this texture at all.
    if raw_mips.iter().all(|(bytes, _, _)| bytes.is_empty()) {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: EMPTY_TEXTURE.into(),
        });
    }
    let mut texture = IrTexture::new(export.object_name.clone());
    // UE2 ignores surface PolyFlags and uses these texture properties
    // (UEViewer `UnTexture2.cpp`); UE1 uses PolyFlags, so leave them false.
    if pkg.header.generation == EngineGeneration::Ue2 {
        texture.masked = props.b_masked;
        texture.alpha_texture = props.b_alpha_texture;
        texture.two_sided = props.b_two_sided;
    }
    if pkg.header.generation == EngineGeneration::Ue1
        && pkg.header.version == 69
        && raw_mips
            .get(first_full)
            .is_some_and(|(bytes, _, _)| pvr::is_pvr(bytes))
    {
        for (mip_idx, (bytes, _, _)) in raw_mips.into_iter().skip(first_full).enumerate() {
            if bytes.is_empty() {
                continue;
            }
            match pvr::decode_pvr(&bytes) {
                Ok((width, height, pixels)) => {
                    texture.push_mip(IrTextureMip {
                        width,
                        height,
                        pixels,
                    })?;
                }
                Err(e) if mip_idx == 0 => return Err(e),
                // Smaller tail mips (< 2x2 VQ) are optional once mip 0 decodes.
                Err(_) => break,
            }
        }
    } else {
        // Resolve the pixel format. When the `Format` property is absent — common
        // in real UE2/UC2 packages, where the editor omits it and the data size is
        // the only reliable signal — infer it from the base mip's byte count.
        let raw_format = match props.format {
            Some(f) => f,
            None => {
                let (base_len, base_w, base_h) = raw_mips
                    .get(first_full)
                    .filter(|(l, _, _)| !l.is_empty())
                    .map(|(l, w, h)| (l.len(), *w, *h))
                    .ok_or(ParseError::InvalidData {
                        offset: 0,
                        message: "texture has no mip levels".into(),
                    })?;
                infer_format(base_len, base_w, base_h).ok_or_else(|| ParseError::InvalidData {
                    offset: 0,
                    message: format!(
                        "texture has no Format property and its {base_len}-byte base mip \
                         ({base_w}x{base_h}) doesn't unambiguously match a known pixel format"
                    ),
                })?
            }
        };
        let format = resolve_format_for_package(&pkg.header, raw_format)?;

        let mut palette = match props.palette {
            Some(ObjectRef::Export(index)) => Some(read_palette_export(pkg, data, index)?),
            Some(ObjectRef::Import(_)) | Some(ObjectRef::Null) | None => None,
        };
        if let Some(pal) = palette.as_mut() {
            fix_palette_alpha(
                pal,
                props.b_masked && pkg.header.generation == EngineGeneration::Ue2,
            );
        }
        // P8 without a palette: the engine substitutes a default grayscale ramp
        // at load time (UC2 `UTexture::PostLoad`), so mirror that rather than
        // failing — a palette-less P8 texture renders as grayscale in-game.
        let palette = if format == TEXF_P8 && palette.is_none() {
            Some(grayscale_palette())
        } else {
            palette
        };

        for (indices, width, height) in raw_mips.into_iter().skip(first_full) {
            // Trailing tiny mips (e.g. 2x1 or 1x1 on DXT textures) are sometimes
            // stored empty in UT2004 packages; skip them rather than failing.
            if indices.is_empty() {
                continue;
            }
            let pixels = decode_texture_data(
                format,
                &indices,
                width as usize,
                height as usize,
                palette.as_deref(),
            )?;
            texture.push_mip(IrTextureMip {
                width,
                height,
                pixels,
            })?;
        }
        if texture.mips.is_empty() {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "texture has no mip levels".into(),
            });
        }
    }

    // UE1-only compressed mipmap copy: after the readable mips, a second
    // `TArray<FMipmap>` is serialized when the `bHasComp` property is set
    // (UEViewer `UTexture::Serialize`). The payloads are the same layout, so
    // skip them structurally to keep the reader aligned.
    if props.b_has_comp && pkg.header.generation == EngineGeneration::Ue1 {
        let comp_count = ensure_count(r.read_array_count()?, "compressed mipmaps")?;
        for _ in 0..comp_count {
            let data_len = ensure_count(read_lazy_count(&mut r)?, "compressed mip data")?;
            r.read_bytes(data_len)?;
            r.skip(8 + 2)?; // USize, VSize, UBits, VBits
        }
    }

    if texture
        .base()
        .map(|m| m.width == 0 || m.height == 0)
        .unwrap_or(true)
    {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: "texture has no non-empty base mip".into(),
        });
    }

    Ok(texture)
}

/// Parse the script-property tag list, capturing `Format` (byte), `Palette`
/// (object reference) and `bHasComp` (bool) and skipping everything else with
/// the correct per-type payload width.
fn read_texture_props(r: &mut PkgReader<'_>, pkg: &Package) -> Result<TextureProps> {
    let mut props = TextureProps::default();

    loop {
        let name = r.read_tag_name(pkg)?;
        if name.eq_ignore_ascii_case("none") {
            return Ok(props);
        }

        let info = r.read_u8()?;
        let type_id = info & 0x0F;
        let is_array = info & 0x80 != 0;

        // Struct properties carry their struct type FName *before* the size
        // field (UEViewer `FPropertyTag::operator<<`).
        if type_id == PROP_STRUCT {
            let _struct_name = read_fname_text(r, pkg)?;
        }
        let data_size = read_data_size(r, info)?;

        if type_id != PROP_BOOL && is_array {
            skip_array_index(r)?;
        }

        match (type_id, name.as_str()) {
            (PROP_BYTE, "Format") => props.format = Some(r.read_u8()?),
            (PROP_OBJECT, "Palette") => {
                props.palette = Some(ObjectRef::from_raw(r.read_compact_index()?))
            }
            // UE1/UE2 store a bool's value in the tag's array flag
            // (UEViewer `FPropertyTag`: `BoolValue = IsArray`).
            (PROP_BOOL, "bHasComp") => props.b_has_comp = is_array,
            (PROP_BOOL, "bMasked") => props.b_masked = is_array,
            (PROP_BOOL, "bAlphaTexture") => props.b_alpha_texture = is_array,
            (PROP_BOOL, "bTwoSided") => props.b_two_sided = is_array,
            _ => skip_property_value(r, type_id, data_size)?,
        }
    }
}

/// Decode the tag's `DataSize` from info bits 4-6 (UEViewer `FPropertyTag`).
fn read_data_size(r: &mut PkgReader<'_>, info: u8) -> Result<i32> {
    Ok(match (info >> 4) & 0x07 {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 12,
        4 => 16,
        5 => r.read_u8()? as i32,
        6 => r.read_u16()? as i32,
        7 => r.read_i32()?,
        _ => unreachable!(),
    })
}

/// Skip a property tag's variable-length array index (UEViewer `FPropertyTag`).
fn skip_array_index(r: &mut PkgReader<'_>) -> Result<()> {
    let b = r.read_u8()?;
    if b >= 128 {
        let _b2 = r.read_u8()?;
        if b & 0x40 != 0 {
            r.read_u8()?;
            r.read_u8()?;
        }
    }
    Ok(())
}

/// Skip one property value payload, keyed by its type id. `data_size` is the
/// tag-declared size and is only trusted for fixed-size (struct/fixed-array)
/// payloads; variable-size types are read by their own encoding.
fn skip_property_value(r: &mut PkgReader<'_>, type_id: u8, data_size: i32) -> Result<()> {
    match type_id {
        PROP_BYTE => r.skip(1),
        PROP_INT | PROP_FLOAT => r.skip(4),
        PROP_BOOL => Ok(()),
        PROP_OBJECT | PROP_CLASS => {
            r.read_compact_index()?;
            Ok(())
        }
        PROP_NAME => {
            r.read_fname_index()?;
            Ok(())
        }
        PROP_STRING | PROP_STR => {
            r.read_fstring()?;
            Ok(())
        }
        PROP_STRUCT | PROP_FIXED_ARRAY => r.skip(data_size as u64),
        PROP_VECTOR | PROP_ROTATOR => r.skip(12),
        PROP_ARRAY | PROP_MAP => Err(ParseError::Unsupported(format!(
            "UE1/UE2 texture property type {type_id}"
        ))),
        _ => r.skip(data_size as u64),
    }
}

/// Infer a canonical format id from the base mip's byte count when the
/// `Format` property is absent (real UE1/UE2/UC2 packages omit it; the data
/// size is the only reliable signal). Returns `None` when the size matches
/// no known format. `w*h` bytes is ambiguous between P8/L8 and DXT3/DXT5,
/// but P8 is the engine's default `Format` (and UEViewer's fallback), and a
/// palette-less P8 renders identically to L8 via the grayscale substitute —
/// so P8 is the safe choice. `w*h/2` bytes is DXT1 when block-aligned.
fn infer_format(data_len: usize, width: u32, height: u32) -> Option<u8> {
    let pixels = width as usize * height as usize;
    let block_aligned = width.is_multiple_of(4) && height.is_multiple_of(4);
    match data_len {
        l if l == pixels * 4 => Some(TEXF_RGBA8),
        l if l == pixels * 3 => Some(TEXF_RGB8),
        l if l == pixels => Some(TEXF_P8),
        l if l == pixels / 2 && block_aligned => Some(TEXF_DXT1),
        _ => None,
    }
}

/// UnrealEd quirk: a palette whose entries all have alpha 0 is really opaque.
/// For masked UE2 textures, palette index 0 is then the transparent color.
fn fix_palette_alpha(palette: &mut [[u8; 4]], masked_ue2: bool) {
    if !palette.is_empty() && palette.iter().all(|c| c[3] == 0) {
        for c in palette.iter_mut() {
            c[3] = 255;
        }
    }
    if masked_ue2 {
        if let Some(c) = palette.first_mut() {
            c[3] = 0;
        }
    }
}

/// The default 256-entry grayscale ramp the engine substitutes for a
/// palette-less P8 texture at load time (UC2 `UTexture::PostLoad`).
fn grayscale_palette() -> Vec<[u8; 4]> {
    (0..=255).map(|i| [i, i, i, 255]).collect()
}

/// Read the referenced `UPalette` export's RGBA colors, always returning 256
/// entries. Real packages can store fewer: UT99 build 222 `UMenu.u` and
/// `UWindow.u` ship menu textures whose palettes hold 4-5 colors and that the
/// game loads fine. Missing entries are padded with zeroed `FColor`s (black,
/// alpha 0) so the usual P8 alpha rules in [`fix_palette_alpha`] apply to
/// them like any stored entry.
fn read_palette_export(pkg: &Package, data: &[u8], export_index: u32) -> Result<Vec<[u8; 4]>> {
    let export = pkg
        .exports
        .get(export_index as usize)
        .ok_or_else(|| ParseError::InvalidData {
            offset: 0,
            message: format!("palette export index {export_index} out of range"),
        })?;

    let mut r = export_reader(pkg, export, data)?;
    skip_property_list(&mut r, pkg)?; // UPalette has no script properties

    let count = ensure_count(r.read_array_count()?, "palette colors")?;
    if !(1..=256).contains(&count) {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("UE1 palette has {count} colors, expected 1-256"),
        });
    }

    let mut palette = Vec::with_capacity(256);
    for _ in 0..count {
        let color = r.read_fcolor()?;
        palette.push([color.r, color.g, color.b, color.a]);
    }
    palette.resize(256, [0, 0, 0, 0]);
    Ok(palette)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn infer_format_from_mip_size() {
        // 4 bytes/pixel -> RGBA8 (real UC2 portraits, no Format property).
        assert_eq!(infer_format(256 * 512 * 4, 256, 512), Some(TEXF_RGBA8));
        // 3 bytes/pixel -> RGB8.
        assert_eq!(infer_format(64 * 64 * 3, 64, 64), Some(TEXF_RGB8));
        // 1 byte/pixel -> P8 (engine default; ambiguous with DXT3/5 but P8
        // is the engine/UEViewer fallback and grayscale-substitutes when
        // palette-less).
        assert_eq!(infer_format(256 * 256, 256, 256), Some(TEXF_P8));
        // 0.5 bytes/pixel, block-aligned -> DXT1.
        assert_eq!(infer_format(128 * 128 / 2, 128, 128), Some(TEXF_DXT1));
        // 0.5 bytes/pixel on a non-block-aligned size can't be DXT1.
        assert_eq!(infer_format(10 * 10 / 2, 10, 10), None);
        // Sizes matching no known format stay unresolved.
        assert_eq!(infer_format(256 * 256 * 2, 256, 256), None);
    }

    #[test]
    fn palette_alpha_quirk_and_masked_index_zero() {
        let mut all_zero = vec![[1, 2, 3, 0]; 256];
        fix_palette_alpha(&mut all_zero, false);
        assert!(all_zero.iter().all(|c| c[3] == 255));
        let mut masked = vec![[1, 2, 3, 0]; 256];
        fix_palette_alpha(&mut masked, true);
        assert_eq!(masked[0][3], 0);
        assert_eq!(masked[1][3], 255);
        let mut mixed = vec![[1, 2, 3, 255]; 256];
        mixed[5][3] = 0;
        fix_palette_alpha(&mut mixed, false);
        assert_eq!(mixed[5][3], 0);
    }

    #[test]
    fn grayscale_palette_is_a_full_ramp() {
        let pal = grayscale_palette();
        assert_eq!(pal.len(), 256);
        assert_eq!(pal[0], [0, 0, 0, 255]);
        assert_eq!(pal[128], [128, 128, 128, 255]);
        assert_eq!(pal[255], [255, 255, 255, 255]);
    }

    fn build_ue2_texture_pkg(
        exports_spec: &[(&str, Vec<(u32, u32, Vec<u8>)>, u8)],
    ) -> (Package, Vec<u8>) {
        use crate::binary::BinaryWriter;
        use crate::package::{
            ExportEntry, ImportEntry, NameTableEntry, ObjectRef, PackageHeader, PACKAGE_FILE_TAG,
        };

        let mut names = vec![
            NameTableEntry {
                name: "None".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "Format".into(),
                ..Default::default()
            },
            NameTableEntry {
                name: "Texture".into(),
                ..Default::default()
            },
        ];
        let mut exports = Vec::new();
        let mut w = BinaryWriter::new();

        for (i, (obj_name, mips, fmt)) in exports_spec.iter().enumerate() {
            let off = w.position() as i64;
            // Format ByteProperty (name idx 1, info: Byte=1 | Size1=0 => 0x01)
            w.write_u8(1); // compact index "Format"
            w.write_u8(0x01); // ByteProperty, 1 byte
            w.write_u8(*fmt);
            w.write_u8(0); // "None" terminator

            // Mip count (compact index, fits in 1 byte < 64)
            w.write_u8(mips.len() as u8);
            for (width, height, bytes) in mips {
                // Lazy count (file_offset + compact count)
                w.write_i32((w.position() as i32) + 4 + 1 + bytes.len() as i32);
                w.write_u8(bytes.len() as u8);
                w.write_bytes(bytes);
                w.write_i32(*width as i32);
                w.write_i32(*height as i32);
                w.write_u8(width.trailing_zeros() as u8);
                w.write_u8(height.trailing_zeros() as u8);
            }
            let size = (w.position() as i64) - off;
            let _ = names.len();
            exports.push(ExportEntry {
                class: ObjectRef::Import(0),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: (*obj_name).into(),
                flags: 0,
                serial_size: size,
                serial_offset: off,
            });
            names.push(NameTableEntry {
                name: format!("tex_{i}"),
                ..Default::default()
            });
        }

        let pkg = Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue2,
                version: 128,
                licensee_version: 29,
                legacy_file_version: 0,
                file_version_ue4: 0,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: names.len() as i32,
                name_offset: 0,
                export_count: exports.len() as i32,
                export_offset: 0,
                import_count: 1,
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
            },
            names,
            imports: vec![ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: "Texture".into(),
            }],
            exports,
            reverse_bytes: false,
            source_dir: None,
        };
        (pkg, w.into_bytes())
    }

    /// A UE1 package whose exports are `UPalette`s with the given colors.
    fn build_ue1_palette_pkg(palettes: &[Vec<[u8; 4]>]) -> (Package, Vec<u8>) {
        use crate::binary::BinaryWriter;
        use crate::package::compact_index::write_compact_index;
        use crate::package::{ExportEntry, ObjectRef};

        let (mut pkg, _) = build_ue2_texture_pkg(&[]);
        pkg.header.generation = EngineGeneration::Ue1;
        pkg.header.version = 69;
        let mut w = BinaryWriter::new();
        for (i, colors) in palettes.iter().enumerate() {
            let off = w.position() as i64;
            w.write_u8(0); // "None": UPalette has no script properties
            write_compact_index(&mut w, colors.len() as i32);
            for c in colors {
                w.write_bytes(c);
            }
            pkg.exports.push(ExportEntry {
                class: ObjectRef::Import(0),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: format!("Pal{i}"),
                flags: 0,
                serial_size: w.position() as i64 - off,
                serial_offset: off,
            });
        }
        (pkg, w.into_bytes())
    }

    #[test]
    fn short_ue1_palette_is_padded_to_256_black_entries() {
        // UT99 build 222 UMenu/UWindow menu textures store 4-5 colors.
        let short = vec![
            [10, 20, 30, 0],
            [40, 50, 60, 0],
            [70, 80, 90, 0],
            [100, 110, 120, 0],
            [130, 140, 150, 0],
        ];
        let (pkg, data) = build_ue1_palette_pkg(&[short.clone(), vec![[1, 2, 3, 4]; 256]]);

        let mut pal = read_palette_export(&pkg, &data, 0).unwrap();
        assert_eq!(pal.len(), 256);
        assert_eq!(&pal[..5], &short[..]);
        assert!(pal[5..].iter().all(|c| *c == [0, 0, 0, 0]));
        // Stored entries all have alpha 0, so the opaque quirk covers padding too.
        fix_palette_alpha(&mut pal, false);
        assert_eq!(pal[4], [130, 140, 150, 255]);
        assert_eq!(pal[200], [0, 0, 0, 255]);

        // Full palettes read unchanged.
        assert_eq!(
            read_palette_export(&pkg, &data, 1).unwrap(),
            vec![[1, 2, 3, 4]; 256]
        );
    }

    #[test]
    fn empty_or_oversized_ue1_palette_is_rejected() {
        let (pkg, data) = build_ue1_palette_pkg(&[vec![], vec![[0; 4]; 257]]);
        assert!(read_palette_export(&pkg, &data, 0).is_err());
        assert!(read_palette_export(&pkg, &data, 1).is_err());
    }

    #[test]
    fn heightmap_reads_g16_and_p8_like_the_engine() {
        let (pkg, data) = build_ue2_texture_pkg(&[
            (
                "G16",
                vec![(2, 1, vec![0x34, 0x12, 0xFF, 0xFF])],
                crate::codecs::texture::TEXF_G16,
            ),
            ("P8", vec![(2, 2, vec![0, 1, 0x80, 0xFF])], TEXF_P8),
        ]);
        let g16 = read_heightmap(&pkg, &pkg.exports[0], &data).unwrap();
        assert_eq!(g16, (2, 1, vec![0x1234, 0xFFFF]));
        // ATerrainInfo::GetHeightmap: P8 height = 256 * palette index.
        let p8 = read_heightmap(&pkg, &pkg.exports[1], &data).unwrap();
        assert_eq!(p8, (2, 2, vec![0, 0x100, 0x8000, 0xFF00]));
    }

    #[test]
    fn skips_empty_trailing_dxt_mip_and_empty_placeholder_textures() {
        let valid_dxt1_2x2 = vec![0xFFu8; 8];
        let (pkg, data) = build_ue2_texture_pkg(&[
            (
                "ValidWithEmptyTail",
                vec![(2, 2, valid_dxt1_2x2), (1, 1, vec![])],
                TEXF_DXT1,
            ),
            ("EmptyPlaceholder", vec![(1, 1, vec![])], TEXF_DXT1),
        ]);

        let first = read_texture_export(&pkg, &pkg.exports[0], &data).unwrap();
        assert_eq!(first.mips.len(), 1);
        assert_eq!(first.mips[0].width, 2);

        let all = read_all_textures(&pkg, &data).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "ValidWithEmptyTail");
    }
}
