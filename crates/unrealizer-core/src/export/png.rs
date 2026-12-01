//! PNG export: encode a decoded `IrTexture`'s base mip as an 8-bit RGBA PNG,
//! and decode PNGs back for round-trip verification.

use std::io::Cursor;

use crate::error::{ParseError, Result};
use crate::ir::IrTexture;

/// Encode the base (mip 0) level of a texture as an 8-bit RGBA PNG.
pub fn encode_texture_png(texture: &IrTexture) -> Result<Vec<u8>> {
    let mip = texture.base().ok_or_else(|| ParseError::InvalidData {
        offset: 0,
        message: "texture has no mip levels".into(),
    })?;

    let mut out = Vec::with_capacity((mip.pixels.len() / 2).max(1024));
    {
        let mut encoder = png::Encoder::new(&mut out, mip.width, mip.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| ParseError::Unsupported(format!("PNG header: {e}")))?;
        writer
            .write_image_data(&mip.pixels)
            .map_err(|e| ParseError::Unsupported(format!("PNG data: {e}")))?;
        writer
            .finish()
            .map_err(|e| ParseError::Unsupported(format!("PNG finish: {e}")))?;
    }
    Ok(out)
}

/// Decode an 8-bit RGBA PNG into `(width, height, rgba_pixels)`. Non-RGBA or
/// non-8-bit images are rejected rather than silently converted.
pub fn decode_png_rgba(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder
        .read_info()
        .map_err(|e| ParseError::Unsupported(format!("PNG info: {e}")))?;

    let mut buf = vec![0u8; reader.output_buffer_size()];
    let out = reader
        .next_frame(&mut buf)
        .map_err(|e| ParseError::Unsupported(format!("PNG frame: {e}")))?;

    if out.color_type != png::ColorType::Rgba || out.bit_depth != png::BitDepth::Eight {
        return Err(ParseError::Unsupported(format!(
            "expected 8-bit RGBA PNG, got {:?}/{:?}",
            out.color_type, out.bit_depth
        )));
    }

    let pixels = buf[..out.buffer_size()].to_vec();
    Ok((out.width, out.height, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{IrTexture, IrTextureMip};

    #[test]
    fn rgba_texture_round_trips_through_png() {
        let mut texture = IrTexture::new("Test");
        texture
            .push_mip(IrTextureMip {
                width: 2,
                height: 1,
                pixels: vec![255, 0, 0, 255, 0, 255, 0, 128],
            })
            .unwrap();

        let bytes = encode_texture_png(&texture).unwrap();
        // PNG signature.
        assert_eq!(
            &bytes[..8],
            &[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]
        );

        let (width, height, pixels) = decode_png_rgba(&bytes).unwrap();
        assert_eq!((width, height), (2, 1));
        assert_eq!(pixels, texture.base().unwrap().pixels);
    }

    #[test]
    fn empty_texture_errors() {
        let texture = IrTexture::new("Empty");
        assert!(encode_texture_png(&texture).is_err());
    }
}
