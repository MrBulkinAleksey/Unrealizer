//! Texture codecs. Each codec decodes a source payload to tightly-packed
//! RGBA8; encoders are added as target-format serialization needs them.
//!
//! Two entry points coexist here:
//! - `resolve_format` + `decode_texture_data` — the UE1/UE2 path, keyed by
//!   the raw `Format` property byte (validated against real UT99 assets).
//! - `decode(TextureFormat, ..)` — the UE3/UE4/UE5 path, keyed by the
//!   `TextureFormat` enum (UE3 `EPixelFormat` ordinals / UE4+ pixel-format
//!   strings). Uncompressed formats are handled here; block-compressed
//!   formats (BC1-7, ETC, ASTC, PVRTC) go to `block`.

pub mod block;
pub mod dxt;
pub mod format;
pub mod p8;
pub mod pvr;
pub mod xbox360;

pub use format::TextureFormat;

use crate::error::{ParseError, Result};
use crate::package::EngineGeneration;
use dxt::{decode_dxt1, decode_dxt3, decode_dxt5};
pub use p8::decode_p8;

/// Unreal `ETextureFormat` ids (UEViewer `UnMaterial2.h`). UE1 shares this
/// layout for codes 0-5; UE1's only difference is that codes 6 and 7 are
/// DXT3/DXT5 where UE2 has NODATA/DXT3 (see `resolve_format`).
pub const TEXF_P8: u8 = 0;
pub const TEXF_RGBA7: u8 = 1; // UE1 script name TEXF_RGB32; rare
pub const TEXF_RGB16: u8 = 2; // UE1 script name TEXF_RGB64; rare
pub const TEXF_DXT1: u8 = 3;
pub const TEXF_RGB8: u8 = 4;
pub const TEXF_RGBA8: u8 = 5;
pub const TEXF_NODATA: u8 = 6; // UE2 only: no pixel data
pub const TEXF_DXT3: u8 = 7;
pub const TEXF_DXT5: u8 = 8;
pub const TEXF_L8: u8 = 9; // 8-bit grayscale
pub const TEXF_G16: u8 = 10; // 16-bit grayscale (UE2 height/gradient maps)
                             // UC2 `ETextureFormat` (`Engine/Inc/UnRenderResource.h:334-340`). Note that
                             // generic UE2/Tribes assigns codes 12-14 differently (`CxV8U8`, `DXT5N`, `3DC`),
                             // so `resolve_format_for_package` only accepts these on `is_uc2()` headers.
pub const TEXF_V8U8: u8 = 12; // 16-bit signed dU/dV bump map
pub const TEXF_L6V5U5: u8 = 13; // 16-bit signed dU/dV + 6-bit luminance bump map
pub const TEXF_V16U16: u8 = 14; // 32-bit signed dU/dV bump map
pub const TEXF_A8: u8 = 15; // 8-bit alpha channel
pub const TEXF_R5G6B5: u8 = 16; // 16-bit RGB565

/// The canonical format ids `decode_texture_data` can decode.
const DECODABLE: [u8; 13] = [
    TEXF_P8,
    TEXF_RGB8,
    TEXF_RGBA8,
    TEXF_DXT1,
    TEXF_DXT3,
    TEXF_DXT5,
    TEXF_L8,
    TEXF_G16,
    TEXF_V8U8,
    TEXF_L6V5U5,
    TEXF_V16U16,
    TEXF_A8,
    TEXF_R5G6B5,
];

/// Resolve a raw `Format` byte using full package header context so UC2
/// engine-specific codes (12-16) resolve safely without colliding with
/// generic UE2/Tribes format numbers.
pub fn resolve_format_for_package(header: &crate::package::PackageHeader, raw: u8) -> Result<u8> {
    if header.is_uc2()
        && matches!(
            raw,
            TEXF_V8U8 | TEXF_L6V5U5 | TEXF_V16U16 | TEXF_A8 | TEXF_R5G6B5
        )
    {
        return Ok(raw);
    }
    resolve_format(header.generation, raw)
}

/// Resolve a raw `Format` property byte to a canonical codec id, mapping
/// UE1's divergent codes 4-7 onto the shared layout (UEViewer
/// `UTexture::GetTexturePixelFormat`: UE1 is RGB8=4, RGBA8=5, DXT3=6,
/// DXT5=7; UE2 is RGB8=4, RGBA8=5, NODATA=6, DXT3=7, DXT5=8, L8=9, G16=10).
pub fn resolve_format(generation: EngineGeneration, raw: u8) -> Result<u8> {
    let canonical = match (generation, raw) {
        // UE1-only slot assignments.
        (EngineGeneration::Ue1, 6) => TEXF_DXT3,
        (EngineGeneration::Ue1, 7) => TEXF_DXT5,
        // Everything else shares the UE2 numbering.
        (
            _,
            TEXF_P8 | TEXF_RGB8 | TEXF_RGBA8 | TEXF_DXT1 | TEXF_DXT3 | TEXF_DXT5 | TEXF_L8
            | TEXF_G16,
        ) => raw,
        (_, other) => {
            return Err(ParseError::Unsupported(format!(
                "texture format {other} for {generation} is not implemented"
            )))
        }
    };
    if !DECODABLE.contains(&canonical) {
        return Err(ParseError::Unsupported(format!(
            "texture format {raw} for {generation} ({canonical}) has no decoder yet"
        )));
    }
    Ok(canonical)
}

/// Decode one texture payload of canonical Unreal format `format` to
/// tightly-packed RGBA8. `palette` is required for `TEXF_P8` and ignored
/// otherwise. Callers resolve engine-specific raw format bytes first via
/// [`resolve_format_for_package`] (or [`resolve_format`]).
pub fn decode_texture_data(
    format: u8,
    data: &[u8],
    width: usize,
    height: usize,
    palette: Option<&[[u8; 4]]>,
) -> Result<Vec<u8>> {
    match format {
        TEXF_P8 => {
            let palette = palette.ok_or_else(|| ParseError::InvalidData {
                offset: 0,
                message: "P8 texture has no palette".into(),
            })?;
            decode_p8(data, palette, width, height)
        }
        // Raw 24/32-bit RGB(A).
        TEXF_RGB8 => decode_rgb8(data, width, height),
        TEXF_RGBA8 => decode_rgba8(data, width, height),
        // Block-compressed.
        TEXF_DXT1 => decode_dxt1(data, width, height),
        TEXF_DXT3 => decode_dxt3(data, width, height),
        TEXF_DXT5 => decode_dxt5(data, width, height),
        // Grayscale & alpha.
        TEXF_L8 => decode_l8(data, width, height),
        TEXF_G16 => decode_g16(data, width, height),
        TEXF_A8 => decode_a8(data, width, height),
        // Bump maps & 16-bit RGB (UC2).
        TEXF_V8U8 => decode_v8u8(data, width, height),
        TEXF_L6V5U5 => decode_l6v5u5(data, width, height),
        TEXF_V16U16 => decode_v16u16(data, width, height),
        TEXF_R5G6B5 => decode_r5g6b5(data, width, height),
        other => Err(ParseError::Unsupported(format!(
            "texture format {other} has no decoder"
        ))),
    }
}

/// Decode any non-paletted format to RGBA8 (UE3/UE4/UE5 path). For P8,
/// call `p8::decode_p8` directly — it needs a palette this signature has
/// no room for.
pub fn decode(format: TextureFormat, data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    match format {
        TextureFormat::G8 => decode_g8(data, width, height),
        TextureFormat::Rgb8 => decode_rgb8(data, width as usize, height as usize),
        TextureFormat::Rgba8 => decode_uncompressed(data, width, height, [0, 1, 2, 3]),
        TextureFormat::Bgra8 => decode_uncompressed(data, width, height, [2, 1, 0, 3]),
        TextureFormat::P8 => Err(ParseError::InvalidData {
            offset: 0,
            message: "P8 needs a palette; call codecs::texture::p8::decode_p8 directly".into(),
        }),
        _ => block::decode(format, data, width, height),
    }
}

fn decode_g8(data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let expected = width as usize * height as usize;
    if data.len() != expected {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("G8 data has {} bytes, expected {expected}", data.len()),
        });
    }
    let mut out = Vec::with_capacity(expected * 4);
    for &g in data {
        out.extend_from_slice(&[g, g, g, 255]);
    }
    Ok(out)
}

/// `channel_order` maps output `[R,G,B,A]` to the byte index each channel
/// reads from in the source pixel (e.g. BGRA8: `R` reads source byte 2).
fn decode_uncompressed(
    data: &[u8],
    width: u32,
    height: u32,
    channel_order: [usize; 4],
) -> Result<Vec<u8>> {
    let expected = width as usize * height as usize * 4;
    if data.len() != expected {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("texture data has {} bytes, expected {expected}", data.len()),
        });
    }
    let mut out = vec![0u8; expected];
    for (src, dst) in data.chunks_exact(4).zip(out.chunks_exact_mut(4)) {
        for (i, &ch) in channel_order.iter().enumerate() {
            dst[i] = src[ch];
        }
    }
    Ok(out)
}

/// Expand tightly-packed 24-bit RGB to RGBA8.
fn decode_rgb8(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let pixel_count = width.checked_mul(height).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "texture dimensions overflow".into(),
    })?;
    let needed = pixel_count.checked_mul(3).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "texture dimensions overflow".into(),
    })?;
    if data.len() < needed {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "RGB8 data has {} bytes, need {needed} for {width}x{height}",
                data.len()
            ),
        });
    }
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in data[..needed].chunks_exact(3) {
        rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
    }
    Ok(rgba)
}

/// Copy tightly-packed 32-bit RGBA (validating the length).
fn decode_rgba8(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let needed = width
        .checked_mul(height)
        .and_then(|n| n.checked_mul(4))
        .ok_or(ParseError::InvalidData {
            offset: 0,
            message: "texture dimensions overflow".into(),
        })?;
    if data.len() < needed {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "RGBA8 data has {} bytes, need {needed} for {width}x{height}",
                data.len()
            ),
        });
    }
    Ok(data[..needed].to_vec())
}

/// Expand 8-bit grayscale to RGBA8 (each byte becomes a gray RGB with alpha).
fn decode_l8(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let pixel_count = width.checked_mul(height).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "texture dimensions overflow".into(),
    })?;
    if data.len() < pixel_count {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "L8 data has {} bytes, need {pixel_count} for {width}x{height}",
                data.len()
            ),
        });
    }
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for &v in data.iter().take(pixel_count) {
        rgba.extend_from_slice(&[v, v, v, 255]);
    }
    Ok(rgba)
}

/// Expand 16-bit little-endian grayscale (`TEXF_G16`) to RGBA8 by taking the high byte.
fn decode_g16(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 2, data.len(), "G16")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for pair in data[..needed].chunks_exact(2) {
        let g = (u16::from_le_bytes([pair[0], pair[1]]) >> 8) as u8;
        rgba.extend_from_slice(&[g, g, g, 255]);
    }
    Ok(rgba)
}

fn checked_byte_len(
    width: usize,
    height: usize,
    bpp: usize,
    actual: usize,
    label: &str,
) -> Result<(usize, usize)> {
    let pixel_count = width.checked_mul(height).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "texture dimensions overflow".into(),
    })?;
    let needed = pixel_count
        .checked_mul(bpp)
        .ok_or(ParseError::InvalidData {
            offset: 0,
            message: "texture dimensions overflow".into(),
        })?;
    if actual < needed {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("{label} data has {actual} bytes, need {needed} for {width}x{height}"),
        });
    }
    Ok((pixel_count, needed))
}

/// Expand 8-bit alpha (`TEXF_A8`) to white RGBA8 carrying the alpha channel.
fn decode_a8(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 1, data.len(), "A8")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for &a in &data[..needed] {
        rgba.extend_from_slice(&[255, 255, 255, a]);
    }
    Ok(rgba)
}

/// Expand 16-bit signed bump offsets (`TEXF_V8U8`) to RGBA8 (`B=255`, `A=255`).
fn decode_v8u8(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 2, data.len(), "V8U8")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in data[..needed].chunks_exact(2) {
        let u = ((px[0] as i8) as i16 + 128) as u8;
        let v = ((px[1] as i8) as i16 + 128) as u8;
        rgba.extend_from_slice(&[u, v, 255, 255]);
    }
    Ok(rgba)
}

/// Expand 16-bit signed bump + 6-bit luminance (`TEXF_L6V5U5`) to RGBA8.
fn decode_l6v5u5(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 2, data.len(), "L6V5U5")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for pair in data[..needed].chunks_exact(2) {
        let w = u16::from_le_bytes([pair[0], pair[1]]);
        let u5 = ((w as i16) << 11) >> 11;
        let v5 = (((w >> 5) as i16) << 11) >> 11;
        let l6 = ((w >> 10) & 0x3F) as u32;
        let r = (u5 as i32 * 8 + 128).clamp(0, 255) as u8;
        let g = (v5 as i32 * 8 + 128).clamp(0, 255) as u8;
        let b = (l6 * 255 / 63) as u8;
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    Ok(rgba)
}

/// Expand 32-bit signed bump offsets (`TEXF_V16U16`) to RGBA8 (`B=255`, `A=255`).
fn decode_v16u16(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 4, data.len(), "V16U16")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for quad in data[..needed].chunks_exact(4) {
        let u = i16::from_le_bytes([quad[0], quad[1]]);
        let v = i16::from_le_bytes([quad[2], quad[3]]);
        let r = ((u >> 8) + 128) as u8;
        let g = ((v >> 8) + 128) as u8;
        rgba.extend_from_slice(&[r, g, 255, 255]);
    }
    Ok(rgba)
}

/// Expand 16-bit RGB565 (`TEXF_R5G6B5`) to RGBA8.
fn decode_r5g6b5(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    let (pixel_count, needed) = checked_byte_len(width, height, 2, data.len(), "R5G6B5")?;
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for pair in data[..needed].chunks_exact(2) {
        let w = u16::from_le_bytes([pair[0], pair[1]]);
        let r = (((w >> 11) & 0x1F) as u32 * 255 / 31) as u8;
        let g = (((w >> 5) & 0x3F) as u32 * 255 / 63) as u8;
        let b = ((w & 0x1F) as u32 * 255 / 31) as u8;
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ue1_format_codes_map_to_canonical() {
        assert_eq!(resolve_format(EngineGeneration::Ue1, 0).unwrap(), TEXF_P8);
        assert_eq!(resolve_format(EngineGeneration::Ue1, 3).unwrap(), TEXF_DXT1);
        assert_eq!(resolve_format(EngineGeneration::Ue1, 4).unwrap(), TEXF_RGB8);
        assert_eq!(
            resolve_format(EngineGeneration::Ue1, 5).unwrap(),
            TEXF_RGBA8
        );
        // UE1 diverges from UE2 here: 6=DXT3, 7=DXT5.
        assert_eq!(resolve_format(EngineGeneration::Ue1, 6).unwrap(), TEXF_DXT3);
        assert_eq!(resolve_format(EngineGeneration::Ue1, 7).unwrap(), TEXF_DXT5);
    }

    #[test]
    fn ue2_format_codes_are_shared() {
        assert_eq!(resolve_format(EngineGeneration::Ue2, 0).unwrap(), TEXF_P8);
        assert_eq!(resolve_format(EngineGeneration::Ue2, 3).unwrap(), TEXF_DXT1);
        assert_eq!(resolve_format(EngineGeneration::Ue2, 4).unwrap(), TEXF_RGB8);
        assert_eq!(
            resolve_format(EngineGeneration::Ue2, 5).unwrap(),
            TEXF_RGBA8
        );
        assert_eq!(resolve_format(EngineGeneration::Ue2, 7).unwrap(), TEXF_DXT3);
        assert_eq!(resolve_format(EngineGeneration::Ue2, 8).unwrap(), TEXF_DXT5);
        assert_eq!(resolve_format(EngineGeneration::Ue2, 9).unwrap(), TEXF_L8);
        assert_eq!(resolve_format(EngineGeneration::Ue2, 10).unwrap(), TEXF_G16);
    }

    #[test]
    fn unknown_formats_error() {
        assert!(resolve_format(EngineGeneration::Ue1, 1).is_err()); // RGBA7
        assert!(resolve_format(EngineGeneration::Ue2, 6).is_err()); // NODATA
        assert!(resolve_format(EngineGeneration::Ue2, 99).is_err());
    }

    #[test]
    fn l8_expands_to_gray() {
        let rgba = decode_l8(&[0, 128, 255], 3, 1).unwrap();
        assert_eq!(
            rgba,
            vec![0, 0, 0, 255, 128, 128, 128, 255, 255, 255, 255, 255]
        );
        assert!(decode_l8(&[0], 2, 1).is_err());
    }

    #[test]
    fn decodes_g16_to_grayscale_rgba() {
        let mut bytes = Vec::new();
        for v in [0x0000u16, 0x80ffu16, 0xffffu16] {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let rgba = decode_texture_data(TEXF_G16, &bytes, 3, 1, None).unwrap();
        assert_eq!(
            rgba,
            vec![0, 0, 0, 255, 128, 128, 128, 255, 255, 255, 255, 255]
        );
        assert!(decode_texture_data(TEXF_G16, &[0, 0, 0], 2, 1, None).is_err());
    }

    fn header_with(
        generation: EngineGeneration,
        version: i32,
        licensee_version: i32,
    ) -> crate::package::PackageHeader {
        crate::package::PackageHeader {
            tag: 0x9E2A_83C1,
            generation,
            version,
            licensee_version,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: String::new(),
            package_flags: 1,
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
            unversioned: false,
            soft_object_path_count: 0,
        }
    }

    #[test]
    fn uc2_texture_formats_require_uc2_header() {
        let uc2 = header_with(EngineGeneration::Ue2, 151, 0);
        let ut2004 = header_with(EngineGeneration::Ue2, 126, 0);
        for raw in [TEXF_V8U8, TEXF_L6V5U5, TEXF_V16U16, TEXF_A8, TEXF_R5G6B5] {
            assert_eq!(resolve_format_for_package(&uc2, raw).unwrap(), raw);
            assert!(resolve_format_for_package(&ut2004, raw).is_err());
        }
    }

    #[test]
    fn decodes_uc2_alpha_and_bump_formats() {
        assert_eq!(
            decode_texture_data(TEXF_A8, &[0, 200], 2, 1, None).unwrap(),
            vec![255, 255, 255, 0, 255, 255, 255, 200]
        );
        // L6V5U5: 0xFC00 = luminance 63, v=0, u=0 -> [128, 128, 255, 255];
        // 0x03FF = luminance 0, v=-1, u=-1 -> [120, 120, 0, 255].
        assert_eq!(
            decode_texture_data(TEXF_L6V5U5, &0xfc00u16.to_le_bytes(), 1, 1, None).unwrap(),
            vec![128, 128, 255, 255]
        );
        assert_eq!(
            decode_texture_data(TEXF_L6V5U5, &0x03ffu16.to_le_bytes(), 1, 1, None).unwrap(),
            vec![120, 120, 0, 255]
        );
        // V8U8: signed bounds [-128, 127] -> [0, 255].
        assert_eq!(
            decode_texture_data(TEXF_V8U8, &[0x80, 0x7f], 1, 1, None).unwrap(),
            vec![0, 255, 255, 255]
        );
        // V16U16: 0, 0 -> [128, 128, 255, 255].
        assert_eq!(
            decode_texture_data(TEXF_V16U16, &[0, 0, 0, 0], 1, 1, None).unwrap(),
            vec![128, 128, 255, 255]
        );
        // R5G6B5: pure green (0x07E0) -> [0, 255, 0, 255].
        assert_eq!(
            decode_texture_data(TEXF_R5G6B5, &0x07e0u16.to_le_bytes(), 1, 1, None).unwrap(),
            vec![0, 255, 0, 255]
        );
        assert!(decode_texture_data(TEXF_L6V5U5, &[0], 1, 1, None).is_err());
        assert!(decode_texture_data(TEXF_A8, &[], 1, 1, None).is_err());
    }
}
