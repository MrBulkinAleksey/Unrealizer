//! Block-compressed codec dispatch. Decode wraps `texture2ddecoder` (BC6H,
//! BC7, ETC1/2, EAC, ASTC, PVRTC — decode-only) and `texpresso` (BC1-5,
//! decode and encode). Both are real, independently-maintained crates
//! rather than hand-rolled decoders, since these formats (particularly
//! ASTC and PVRTC) are intricate enough that a hand-rolled implementation
//! without real test vectors would be a substantial correctness risk.
//!
//! Every function here validates buffer sizes against `width`/`height`
//! before indexing into third-party decoder internals, since `texpresso`'s
//! `decompress`/`compress` slice math isn't itself bounds-checked against
//! malformed input — the validation here is what keeps a corrupt package's
//! declared dimensions from turning into a panic instead of a `ParseError`.

use texpresso::Format as TexpressoFormat;

use crate::error::{ParseError, Result};

use super::format::TextureFormat;

/// Upper bound on texture dimensions accepted anywhere in this module,
/// guarding against a corrupt/hostile width or height causing an
/// out-of-memory allocation or a `usize` overflow computing buffer sizes.
/// Far beyond anything a real GPU texture (even 8K cubemaps) would use.
const MAX_DIMENSION: u32 = 16384;

fn check_dimensions(width: u32, height: u32) -> Result<()> {
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("implausible texture dimensions {width}x{height}"),
        });
    }
    Ok(())
}

/// Unpacks `texture2ddecoder`'s `u32` pixels (byte order `[B,G,R,A]`, per
/// its `color()` helper) into a flat RGBA8 buffer.
fn unpack_bgra_u32(pixels: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len() * 4);
    for &p in pixels {
        let [b, g, r, a] = p.to_le_bytes();
        out.extend_from_slice(&[r, g, b, a]);
    }
    out
}

fn texture2ddecoder_err(e: &'static str) -> ParseError {
    ParseError::DecompressionFailed {
        offset: 0,
        message: e.to_string(),
    }
}

pub fn decode(format: TextureFormat, data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    check_dimensions(width, height)?;
    let (w, h) = (width as usize, height as usize);

    match format {
        TextureFormat::Dxt1 => decode_texpresso(TexpressoFormat::Bc1, data, w, h),
        TextureFormat::Dxt3 => decode_texpresso(TexpressoFormat::Bc2, data, w, h),
        TextureFormat::Dxt5 => decode_texpresso(TexpressoFormat::Bc3, data, w, h),
        TextureFormat::Bc4 => decode_texpresso(TexpressoFormat::Bc4, data, w, h),
        TextureFormat::Bc5 => decode_texpresso(TexpressoFormat::Bc5, data, w, h),

        TextureFormat::Bc6h { signed } => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_bc6(data, w, h, &mut px, signed)
                .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Bc7 => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_bc7(data, w, h, &mut px).map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Etc1 => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_etc1(data, w, h, &mut px).map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Etc2Rgb => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_etc2_rgb(data, w, h, &mut px).map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Etc2Rgba1 => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_etc2_rgba1(data, w, h, &mut px)
                .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Etc2Rgba8 => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_etc2_rgba8(data, w, h, &mut px)
                .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Astc {
            block_width,
            block_height,
        } => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_astc(
                data,
                w,
                h,
                block_width as usize,
                block_height as usize,
                &mut px,
            )
            .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Pvrtc2Bpp => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_pvrtc(data, w, h, &mut px, true)
                .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }
        TextureFormat::Pvrtc4Bpp => {
            let mut px = vec![0u32; w * h];
            texture2ddecoder::decode_pvrtc(data, w, h, &mut px, false)
                .map_err(texture2ddecoder_err)?;
            Ok(unpack_bgra_u32(&px))
        }

        TextureFormat::P8
        | TextureFormat::G8
        | TextureFormat::Rgb8
        | TextureFormat::Rgba8
        | TextureFormat::Bgra8 => Err(ParseError::UnsupportedCompression {
            codec: "not a block format; use codecs::texture::decode instead",
        }),
    }
}

fn decode_texpresso(
    format: TexpressoFormat,
    data: &[u8],
    width: usize,
    height: usize,
) -> Result<Vec<u8>> {
    let needed = format.compressed_size(width, height);
    if data.len() < needed {
        return Err(ParseError::UnexpectedEof {
            offset: 0,
            needed,
            available: data.len(),
        });
    }
    let mut out = vec![0u8; width * height * 4];
    format.decompress(data, width, height, &mut out);
    Ok(out)
}

/// Encodes RGBA8 pixels to a block-compressed format. Only BC1-5 (DXT1/3/5,
/// BC4/5) are supported — BC6H/BC7 and the mobile formats (ETC/ASTC/PVRTC)
/// have no pure-Rust encoder available and are intentionally out of scope
/// here (see the module doc comment on `mod.rs`).
pub fn encode(format: TextureFormat, rgba8: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    check_dimensions(width, height)?;
    let (w, h) = (width as usize, height as usize);
    let expected = w * h * 4;
    if rgba8.len() != expected {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "expected {expected} RGBA8 bytes for {w}x{h}, got {}",
                rgba8.len()
            ),
        });
    }

    let tex_format = match format {
        TextureFormat::Dxt1 => TexpressoFormat::Bc1,
        TextureFormat::Dxt3 => TexpressoFormat::Bc2,
        TextureFormat::Dxt5 => TexpressoFormat::Bc3,
        TextureFormat::Bc4 => TexpressoFormat::Bc4,
        TextureFormat::Bc5 => TexpressoFormat::Bc5,
        other => {
            return Err(ParseError::UnsupportedCompression {
                codec: match other {
                    TextureFormat::Bc6h { .. } => "BC6H encode",
                    TextureFormat::Bc7 => "BC7 encode",
                    TextureFormat::Etc1
                    | TextureFormat::Etc2Rgb
                    | TextureFormat::Etc2Rgba1
                    | TextureFormat::Etc2Rgba8 => "ETC encode",
                    TextureFormat::Astc { .. } => "ASTC encode",
                    TextureFormat::Pvrtc2Bpp | TextureFormat::Pvrtc4Bpp => "PVRTC encode",
                    _ => "encode",
                },
            })
        }
    };

    let mut out = vec![0u8; tex_format.compressed_size(w, h)];
    tex_format.compress(rgba8, w, h, texpresso::Params::default(), &mut out);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_rgba(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut v = Vec::with_capacity(width as usize * height as usize * 4);
        for _ in 0..(width * height) {
            v.extend_from_slice(&color);
        }
        v
    }

    #[test]
    fn dxt1_round_trips_a_solid_color_block() {
        let rgba = solid_rgba(4, 4, [200, 100, 50, 255]);
        let encoded = encode(TextureFormat::Dxt1, &rgba, 4, 4).unwrap();
        let decoded = decode(TextureFormat::Dxt1, &encoded, 4, 4).unwrap();
        // BC1 is lossy even on solid colors due to 5/6/5 quantization, but
        // should be very close.
        for chunk in decoded.chunks_exact(4) {
            assert!((chunk[0] as i32 - 200).abs() <= 8);
            assert!((chunk[1] as i32 - 100).abs() <= 4);
            assert!((chunk[2] as i32 - 50).abs() <= 8);
            assert_eq!(chunk[3], 255);
        }
    }

    #[test]
    fn dxt5_preserves_alpha_gradient_reasonably() {
        let mut rgba = Vec::new();
        for a in [
            0u8, 64, 128, 192, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255,
        ] {
            rgba.extend_from_slice(&[255, 255, 255, a]);
        }
        let encoded = encode(TextureFormat::Dxt5, &rgba, 4, 4).unwrap();
        let decoded = decode(TextureFormat::Dxt5, &encoded, 4, 4).unwrap();
        assert!((decoded[3] as i32).abs() <= 16);
        assert!((decoded[4 * 4 + 3] as i32 - 255).abs() <= 8);
    }

    #[test]
    fn truncated_compressed_data_errors_without_panic() {
        let short = [0u8; 2];
        assert!(decode(TextureFormat::Dxt1, &short, 64, 64).is_err());
    }

    #[test]
    fn implausible_dimensions_are_rejected() {
        assert!(decode(TextureFormat::Dxt1, &[0u8; 8], 0, 4).is_err());
        assert!(decode(TextureFormat::Dxt1, &[0u8; 8], 1_000_000, 4).is_err());
    }

    #[test]
    fn unsupported_encode_target_reports_clear_error() {
        let rgba = solid_rgba(4, 4, [1, 2, 3, 4]);
        assert!(encode(TextureFormat::Bc7, &rgba, 4, 4).is_err());
    }
}
