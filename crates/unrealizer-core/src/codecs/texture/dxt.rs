//! DXT (S3 Texture Compression) decoders: DXT1/BC1, DXT3/BC2, DXT5/BC3.
//! These are the block-compressed formats Unreal Engine 1-3 stored textures
//! in (`TEXF_DXT1`/`DXT3`/`DXT5`). All three decode to tightly-packed RGBA8.
//!
//! Layout per 4x4 block (little-endian):
//! - DXT1: 8 bytes  — two RGB565 colors + 16 2-bit indices
//! - DXT3: 16 bytes — 16 4-bit alphas + an 8-byte DXT1 color block
//! - DXT5: 16 bytes — two alpha bytes + 16 3-bit alpha indices + an 8-byte
//!   DXT1 color block (the color block is always decoded in opaque mode)

use crate::error::{ParseError, Result};

/// Decode a DXT1/BC1 payload (`width * height / 16 * 8` bytes) to RGBA8.
///
/// Standard BC1: `color0 > color1` selects the opaque 4-color mode; the
/// equality case selects the 3-color + transparent-black mode.
pub fn decode_dxt1(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    decode_blocks(data, width, height, 8, |block, x, y| {
        let (c0, c1) = (read_u16(block, 0), read_u16(block, 2));
        let palette = bc1_palette(c0, c1);

        let index = (block[4 + ((y * 4 + x) >> 2)] >> (((y * 4 + x) & 3) * 2)) & 0x3;
        let color = palette[index as usize];
        [color[0], color[1], color[2], color[3]]
    })
}

/// Decode a DXT3/BC2 payload (`width * height / 16 * 16` bytes) to RGBA8.
/// The color block always uses opaque 4-color BC1; alpha is explicit 4-bit.
pub fn decode_dxt3(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    decode_blocks(data, width, height, 16, |block, x, y| {
        let alpha_nibble = (block[(y * 4 + x) >> 1] >> (((y * 4 + x) & 1) * 4)) & 0xF;
        let alpha = alpha_nibble * 17;

        let (c0, c1) = (read_u16(block, 8), read_u16(block, 10));
        let palette = bc1_palette_opaque(c0, c1);
        let index = (block[12 + ((y * 4 + x) >> 2)] >> (((y * 4 + x) & 3) * 2)) & 0x3;
        let color = palette[index as usize];
        [color[0], color[1], color[2], alpha]
    })
}

/// Decode a DXT5/BC3 payload (`width * height / 16 * 16` bytes) to RGBA8.
/// Alpha uses the 8-value interpolated scheme; the color block is opaque BC1.
pub fn decode_dxt5(data: &[u8], width: usize, height: usize) -> Result<Vec<u8>> {
    decode_blocks(data, width, height, 16, |block, x, y| {
        let a0 = block[0];
        let a1 = block[1];
        let index = alpha_index(block, y * 4 + x);
        let alpha = bc3_alpha(a0, a1, index);

        let (c0, c1) = (read_u16(block, 8), read_u16(block, 10));
        let palette = bc1_palette_opaque(c0, c1);
        let index = (block[12 + ((y * 4 + x) >> 2)] >> (((y * 4 + x) & 3) * 2)) & 0x3;
        let color = palette[index as usize];
        [color[0], color[1], color[2], alpha]
    })
}

/// Shared block loop: `block_size` bytes per 4x4 block, `sample` produces the
/// RGBA8 color for a pixel within its block. Rows past the true image height
/// and columns past the true image width are skipped so the payload may be
/// block-aligned up.
fn decode_blocks(
    data: &[u8],
    width: usize,
    height: usize,
    block_size: usize,
    sample: impl Fn(&[u8], usize, usize) -> [u8; 4],
) -> Result<Vec<u8>> {
    let block_w = width.div_ceil(4);
    let block_h = height.div_ceil(4);
    let total_blocks = block_w
        .checked_mul(block_h)
        .ok_or(ParseError::InvalidData {
            offset: 0,
            message: "texture dimensions overflow".into(),
        })?;
    let needed = total_blocks
        .checked_mul(block_size)
        .ok_or(ParseError::InvalidData {
            offset: 0,
            message: "texture dimensions overflow".into(),
        })?;

    if data.len() < needed {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "DXT data has {} bytes, need {needed} for {width}x{height}",
                data.len()
            ),
        });
    }

    let mut rgba = vec![0u8; width * height * 4];
    for by in 0..block_h {
        for bx in 0..block_w {
            let block = &data[(by * block_w + bx) * block_size..];
            for y in 0..4 {
                let py = by * 4 + y;
                if py >= height {
                    break;
                }
                for x in 0..4 {
                    let px = bx * 4 + x;
                    if px >= width {
                        break;
                    }
                    let color = sample(block, x, y);
                    let dst = (py * width + px) * 4;
                    rgba[dst..dst + 4].copy_from_slice(&color);
                }
            }
        }
    }
    Ok(rgba)
}

/// BC1 palette for the color block of DXT3/DXT5: always the 4-color opaque
/// interpolation, never transparent black, regardless of `c0 <= c1`.
fn bc1_palette_opaque(c0: u16, c1: u16) -> [[u8; 4]; 4] {
    let [r0, g0, b0] = expand_rgb565(c0);
    let [r1, g1, b1] = expand_rgb565(c1);
    let mix = |a: u8, b: u8| ((2 * a as u16 + b as u16) / 3) as u8;
    [
        [r0, g0, b0, 255],
        [r1, g1, b1, 255],
        [mix(r0, r1), mix(g0, g1), mix(b0, b1), 255],
        [mix(r1, r0), mix(g1, g0), mix(b1, b0), 255],
    ]
}

/// The four BC1 block colors as RGBA. `c0 <= c1` selects the 3-color +
/// transparent-black mode.
fn bc1_palette(c0: u16, c1: u16) -> [[u8; 4]; 4] {
    let [r0, g0, b0] = expand_rgb565(c0);
    let [r1, g1, b1] = expand_rgb565(c1);
    if c0 > c1 {
        [
            [r0, g0, b0, 255],
            [r1, g1, b1, 255],
            [
                ((2 * r0 as u16 + r1 as u16) / 3) as u8,
                ((2 * g0 as u16 + g1 as u16) / 3) as u8,
                ((2 * b0 as u16 + b1 as u16) / 3) as u8,
                255,
            ],
            [
                ((r0 as u16 + 2 * r1 as u16) / 3) as u8,
                ((g0 as u16 + 2 * g1 as u16) / 3) as u8,
                ((b0 as u16 + 2 * b1 as u16) / 3) as u8,
                255,
            ],
        ]
    } else {
        [
            [r0, g0, b0, 255],
            [r1, g1, b1, 255],
            [
                ((r0 as u16 + r1 as u16) / 2) as u8,
                ((g0 as u16 + g1 as u16) / 2) as u8,
                ((b0 as u16 + b1 as u16) / 2) as u8,
                255,
            ],
            [0, 0, 0, 0],
        ]
    }
}

/// Extract the 3-bit alpha index for pixel `p` (0-15) from a BC3 block's
/// 48-bit index bitstream (6 bytes, little-endian bit order).
fn alpha_index(block: &[u8], p: usize) -> u8 {
    let bit = p * 3;
    let shift = bit % 8;
    let lo = block[2 + bit / 8];
    let hi = *block.get(2 + bit / 8 + 1).unwrap_or(&0);
    let value = if shift == 0 {
        lo // all 3 bits sit in the low byte
    } else {
        (lo >> shift) | (hi << (8 - shift))
    };
    value & 0x7
}

/// Map a BC3 alpha index (0-7) through the interpolated alpha ramp.
fn bc3_alpha(a0: u8, a1: u8, index: u8) -> u8 {
    let k = (index as u16).wrapping_sub(1);
    match index {
        0 => a0,
        1 => a1,
        // a0 > a1: six interpolated values (indices 2..=7), divisor 7.
        2..=7 if a0 > a1 => (((7 - k) * a0 as u16 + k * a1 as u16) / 7) as u8,
        // a0 <= a1: four interpolated values (2..=5), divisor 5; 6 = 0, 7 = 255.
        2..=5 => (((5 - k) * a0 as u16 + k * a1 as u16) / 5) as u8,
        6 => 0,
        _ => 255,
    }
}

fn read_u16(b: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([b[offset], b[offset + 1]])
}

/// Expand a 5-6-5 RGB color to 8 bits per channel.
fn expand_rgb565(c: u16) -> [u8; 3] {
    let r = ((c >> 11) & 0x1F) as u8;
    let g = ((c >> 5) & 0x3F) as u8;
    let b = (c & 0x1F) as u8;
    [
        (r << 3) | (r >> 2),
        (g << 2) | (g >> 4),
        (b << 3) | (b >> 2),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One opaque DXT1 block: color0 > color1, all 16 pixels use index 0,
    /// so every pixel is exactly the expanded color0.
    fn opaque_block(c0: u16, c1: u16) -> Vec<u8> {
        let mut block = Vec::new();
        block.extend_from_slice(&c0.to_le_bytes());
        block.extend_from_slice(&c1.to_le_bytes());
        block.extend_from_slice(&[0u8; 4]); // all indices 0
        block
    }

    #[test]
    fn dxt1_opaque_block_fills_pixels() {
        // color0 = pure red 5-6-5.
        let block = opaque_block(0xF800, 0x07E0);
        let rgba = decode_dxt1(&block, 4, 4).unwrap();
        assert_eq!(rgba.len(), 4 * 4 * 4);
        assert_eq!(&rgba[..4], &[255, 0, 0, 255]);
        // Every pixel identical.
        assert!(rgba.chunks_exact(4).all(|px| px == [255, 0, 0, 255]));
    }

    #[test]
    fn dxt1_3color_mode_has_transparent_black() {
        // c0 == c1 selects 3-color + transparent-black mode; index 3 is
        // transparent. Every pixel uses index 3.
        let mut block = opaque_block(0x0000, 0x0000); // black, black
        block[4..8].fill(0xFF); // all 16 indices 3
        let rgba = decode_dxt1(&block, 4, 4).unwrap();
        // Indices 0-2 map to opaque black, index 3 to transparent black.
        assert!(rgba.chunks_exact(4).all(|px| px == [0, 0, 0, 0]));
        assert_eq!(rgba.len(), 4 * 4 * 4);
    }

    #[test]
    fn dxt3_explicit_alpha() {
        // Opaque color block (red), alpha nibble 0xF for every pixel.
        let mut block = vec![0xFFu8; 8]; // all alphas 15
        block.extend_from_slice(&0xF800u16.to_le_bytes());
        block.extend_from_slice(&0x07E0u16.to_le_bytes());
        block.extend_from_slice(&[0u8; 4]);
        let rgba = decode_dxt3(&block, 4, 4).unwrap();
        assert_eq!(&rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn dxt5_interpolated_alpha() {
        // a0=0, a1=255 (a0 <= a1): 4 interpolated steps + 0 + 255.
        // All pixels use alpha index 7 -> 255.
        let mut block = vec![0u8; 16];
        block[0] = 0;
        block[1] = 255;
        // Set every 3-bit alpha index to 7: bits all 1 across the 48-bit field.
        block[2..8].fill(0xFF);
        // Opaque red color block.
        block[8..10].copy_from_slice(&0xF800u16.to_le_bytes());
        block[10..12].copy_from_slice(&0x07E0u16.to_le_bytes());
        let rgba = decode_dxt5(&block, 4, 4).unwrap();
        assert_eq!(&rgba[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn bc3_alpha_eight_value_mode() {
        // a0 > a1: indices 2..=7 interpolate with divisor 7.
        assert_eq!(bc3_alpha(255, 0, 0), 255);
        assert_eq!(bc3_alpha(255, 0, 1), 0);
        assert_eq!(bc3_alpha(255, 0, 6), 72); // k=5: (2*255)/7
        assert_eq!(bc3_alpha(255, 0, 7), 36); // k=6: (1*255)/7
    }

    #[test]
    fn bc3_alpha_six_value_mode() {
        // a0 <= a1: 6 -> 0, 7 -> 255.
        assert_eq!(bc3_alpha(10, 200, 6), 0);
        assert_eq!(bc3_alpha(10, 200, 7), 255);
        assert_eq!(bc3_alpha(0, 255, 2), 51); // k=1: 255/5
    }

    fn color_block_c0_le_c1(alpha_bytes: [u8; 8]) -> Vec<u8> {
        let mut block = alpha_bytes.to_vec();
        block.extend_from_slice(&0x0000u16.to_le_bytes()); // c0 = black
        block.extend_from_slice(&0xFFFFu16.to_le_bytes()); // c1 = white (c0 <= c1)
        block.extend_from_slice(&[0xFF; 4]); // all color indices 3
        block
    }

    #[test]
    fn dxt3_index3_with_c0_le_c1_is_opaque() {
        let rgba = decode_dxt3(&color_block_c0_le_c1([0xFF; 8]), 4, 4).unwrap();
        // index 3 = (c0 + 2*c1)/3 = 170, alpha stays explicit (255), not 0.
        assert_eq!(&rgba[..4], &[170, 170, 170, 255]);
    }

    #[test]
    fn dxt5_index3_with_c0_le_c1_is_opaque() {
        let mut alpha = [0u8; 8];
        alpha[0] = 255; // a0
        alpha[1] = 0; // a1; indices all 0 -> a0
        let rgba = decode_dxt5(&color_block_c0_le_c1(alpha), 4, 4).unwrap();
        assert_eq!(&rgba[..4], &[170, 170, 170, 255]);
    }

    #[test]
    fn truncated_data_errors() {
        assert!(decode_dxt1(&[0u8; 7], 4, 4).is_err());
        assert!(decode_dxt3(&[0u8; 15], 4, 4).is_err());
        assert!(decode_dxt5(&[0u8; 15], 4, 4).is_err());
    }

    #[test]
    fn non_multiple_of_four_dimensions_crop() {
        // A single 4x4 block decoded as a 3x2 image crops to 3x2 pixels.
        let block = opaque_block(0xF800, 0x07E0);
        let rgba = decode_dxt1(&block, 3, 2).unwrap();
        assert_eq!(rgba.len(), 3 * 2 * 4);
        assert!(rgba.chunks_exact(4).all(|px| px == [255, 0, 0, 255]));
    }
}
