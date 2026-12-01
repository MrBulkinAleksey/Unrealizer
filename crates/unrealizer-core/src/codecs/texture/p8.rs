//! P8: Unreal's 8-bit paletted texture format (UE1/UE2). Each pixel is a
//! single byte indexing a 256-entry RGBA palette.

use color_quant::NeuQuant;

use crate::error::{ParseError, Result};

/// Decode a P8 image to tightly-packed RGBA8. `indices` must contain at
/// least `width * height` bytes; trailing bytes (mip padding) are ignored.
pub fn decode_p8(
    indices: &[u8],
    palette: &[[u8; 4]],
    width: usize,
    height: usize,
) -> Result<Vec<u8>> {
    let pixel_count = width.checked_mul(height).ok_or(ParseError::InvalidData {
        offset: 0,
        message: "texture dimensions overflow".into(),
    })?;

    if indices.len() < pixel_count {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "P8 data has {} bytes, need {pixel_count} for {width}x{height}",
                indices.len()
            ),
        });
    }

    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for &index in indices.iter().take(pixel_count) {
        let color = palette
            .get(index as usize)
            .copied()
            .unwrap_or([0, 0, 0, 255]);
        rgba.extend_from_slice(&color);
    }
    Ok(rgba)
}

/// Quantizes RGBA8 pixels to a 256-color palette (median-cut-style, via
/// `color_quant`'s NeuQuant algorithm — see `shared/conversion-rules.md`
/// "Any to P8"), returning `(indices, palette)`. Used when a target format
/// needs a P8 texture the source didn't provide.
pub fn encode_p8(rgba8: &[u8], width: u32, height: u32) -> Result<(Vec<u8>, [[u8; 4]; 256])> {
    let expected = width as usize * height as usize * 4;
    if rgba8.len() != expected {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "expected {expected} RGBA8 bytes for {width}x{height}, got {}",
                rgba8.len()
            ),
        });
    }

    let quant = NeuQuant::new(10, 256, rgba8);
    let palette_rgba = quant.color_map_rgba();

    let mut palette = [[0u8, 0, 0, 255]; 256];
    for (slot, chunk) in palette.iter_mut().zip(palette_rgba.chunks_exact(4)) {
        slot.copy_from_slice(chunk);
    }

    let mut indices = Vec::with_capacity(width as usize * height as usize);
    for pixel in rgba8.chunks_exact(4) {
        indices.push(quant.index_of(pixel) as u8);
    }

    Ok((indices, palette))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_indices_through_palette() {
        let palette = [[10, 20, 30, 40], [255, 0, 0, 255]];
        let indices = [0u8, 1, 0];
        let rgba = decode_p8(&indices, &palette, 3, 1).unwrap();
        assert_eq!(rgba, vec![10, 20, 30, 40, 255, 0, 0, 255, 10, 20, 30, 40]);
    }

    #[test]
    fn out_of_range_index_falls_back_to_black() {
        let rgba = decode_p8(&[5], &[[1, 2, 3, 4]], 1, 1).unwrap();
        assert_eq!(rgba, vec![0, 0, 0, 255]);
    }

    #[test]
    fn truncated_data_errors() {
        assert!(decode_p8(&[0, 1], &[[0, 0, 0, 0]], 4, 1).is_err());
    }

    #[test]
    fn encode_separates_two_very_different_colors() {
        // NeuQuant is a stochastic quantizer that needs a reasonable sample
        // count to converge; a 32x32 two-color image gives it enough to
        // work with; a handful of pixels does not (it converges to a
        // blended average instead of two distinct clusters).
        let width = 32;
        let height = 32;
        let mut rgba = Vec::new();
        for _ in 0..(width * height / 2) {
            rgba.extend_from_slice(&[255, 0, 0, 255]);
        }
        for _ in 0..(width * height / 2) {
            rgba.extend_from_slice(&[0, 255, 0, 255]);
        }
        let (indices, palette) = encode_p8(&rgba, width, height).unwrap();
        let decoded = decode_p8(&indices, &palette, width as usize, height as usize).unwrap();

        // Every decoded pixel should land close to one of the two original
        // colors, not somewhere in between.
        for chunk in decoded.chunks_exact(4) {
            let near_red = chunk[0] > 200 && chunk[1] < 55;
            let near_green = chunk[1] > 200 && chunk[0] < 55;
            assert!(
                near_red || near_green,
                "unexpected quantized color: {chunk:?}"
            );
        }
    }

    #[test]
    fn encode_rejects_mismatched_buffer_length() {
        assert!(encode_p8(&[0u8; 3], 2, 2).is_err());
    }
}
