//! Xbox 360 (Xenon) GPU texture untiling and byte-order conversion.
//!
//! Cooked Xbox 360 UE3 textures store each mip tiled in XDK macro/micro
//! blocks padded up to GPU alignment boundaries (`128x128` for DXT blocks,
//! `32x32` for 32-bit, `64x64` for 8-bit `G8`) with big-endian 16-bit/32-bit
//! pixel elements. Unswizzling follows UEViewer's `UntileCompressedXbox360Texture`
//! (`XGAddress2DTiledOffset`).

use super::TextureFormat;
use crate::error::{ParseError, Result};

struct TileLayout {
    block_x: usize,
    block_y: usize,
    bytes_per_block: usize,
    align_x: usize,
    align_y: usize,
    swap_bytes: usize, // 0, 2, or 4
}

fn layout_for(format: TextureFormat) -> Option<TileLayout> {
    Some(match format {
        TextureFormat::G8 => TileLayout {
            block_x: 1,
            block_y: 1,
            bytes_per_block: 1,
            align_x: 64,
            align_y: 64,
            swap_bytes: 0,
        },
        TextureFormat::Bgra8 | TextureFormat::Rgba8 => TileLayout {
            block_x: 1,
            block_y: 1,
            bytes_per_block: 4,
            align_x: 32,
            align_y: 32,
            swap_bytes: 4,
        },
        TextureFormat::Dxt1 | TextureFormat::Bc4 => TileLayout {
            block_x: 4,
            block_y: 4,
            bytes_per_block: 8,
            align_x: 128,
            align_y: 128,
            swap_bytes: 2,
        },
        TextureFormat::Dxt3 | TextureFormat::Dxt5 | TextureFormat::Bc5 => TileLayout {
            block_x: 4,
            block_y: 4,
            bytes_per_block: 16,
            align_x: 128,
            align_y: 128,
            swap_bytes: 2,
        },
        _ => return None,
    })
}

fn align_up(value: usize, align: usize) -> usize {
    value.div_ceil(align) * align
}

/// Computes the tiled linear block index corresponding to block `(x, y)` inside
/// an Xbox 360 2D tiled surface of width `width_blocks` blocks (`log_bpb =
/// bytes_per_block.trailing_zeros()`). Matches XDK `XGAddress2DTiledOffset`.
pub fn get_tiled_offset(x: usize, y: usize, width_blocks: usize, log_bpb: u32) -> usize {
    let aligned_w = (width_blocks + 31) & !31;
    let macro_off = ((x >> 5) + (y >> 5) * (aligned_w >> 5)) << (log_bpb + 7);
    let micro_off = ((x & 7) + ((y & 0xE) << 2)) << log_bpb;
    let offset = macro_off + ((micro_off & !0xF) << 1) + (micro_off & 0xF) + ((y & 1) << 4);
    (((offset & !0x1FF) << 3)
        + ((y & 16) << 7)
        + ((offset & 0x1C0) << 2)
        + (((((y & 8) >> 2) + (x >> 3)) & 3) << 6)
        + (offset & 0x3F))
        >> log_bpb
}

/// Untiles and byte-swaps one Xbox 360 cooked texture mip back into tightly
/// packed linear PC block/pixel order ready for `codecs::texture::decode`.
pub fn untile_xbox360(
    format: TextureFormat,
    src: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("invalid Xbox 360 texture dimensions {width}x{height}"),
        });
    }
    let info = layout_for(format).ok_or(ParseError::UnsupportedCompression {
        codec: "unsupported Xbox 360 texture pixel format",
    })?;

    let w = width as usize;
    let h = height as usize;
    let aligned_w = align_up(w, info.align_x);
    let aligned_h = align_up(h, info.align_y);

    let tiled_bw = aligned_w / info.block_x;
    let tiled_bh = aligned_h / info.block_y;
    let orig_bw = w.div_ceil(info.block_x);
    let orig_bh = h.div_ceil(info.block_y);
    let bpb = info.bytes_per_block;
    let num_tiled_blocks = tiled_bw * tiled_bh;
    let needed = num_tiled_blocks * bpb;
    if src.len() < needed {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "Xbox 360 mip {width}x{height} ({} bytes) is smaller than aligned tile {aligned_w}x{aligned_h} ({needed} bytes)",
                src.len()
            ),
        });
    }

    let sx_off = if tiled_bw >= orig_bw * 2 && w == 16 {
        orig_bw
    } else {
        0
    };
    let sy_off = if tiled_bh >= orig_bh * 2 && h == 16 {
        orig_bh
    } else {
        0
    };

    let log_bpb = bpb.trailing_zeros();
    let mut dst = vec![0u8; orig_bw * orig_bh * bpb];

    for dy in 0..orig_bh {
        for dx in 0..orig_bw {
            let swz = get_tiled_offset(dx + sx_off, dy + sy_off, tiled_bw, log_bpb);
            if swz >= num_tiled_blocks {
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: format!(
                        "Xbox 360 tiled offset {swz} out of range ({num_tiled_blocks})"
                    ),
                });
            }
            let src_start = swz * bpb;
            let dst_start = (dy * orig_bw + dx) * bpb;
            dst[dst_start..dst_start + bpb].copy_from_slice(&src[src_start..src_start + bpb]);
        }
    }

    match info.swap_bytes {
        2 => {
            for pair in dst.chunks_exact_mut(2) {
                pair.swap(0, 1);
            }
        }
        4 => {
            for word in dst.chunks_exact_mut(4) {
                word.reverse();
            }
        }
        _ => {}
    }

    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_offset_matches_known_xdk_addresses() {
        // 128x128 DXT1 surface -> 32 blocks wide, 8 bytes/block (log_bpb = 3).
        assert_eq!(get_tiled_offset(0, 0, 32, 3), 0);
        assert_eq!(get_tiled_offset(1, 0, 32, 3), 1);
        assert_eq!(get_tiled_offset(0, 1, 32, 3), 2);
        assert_eq!(get_tiled_offset(0, 2, 32, 3), 64);
        assert_eq!(get_tiled_offset(8, 0, 32, 3), 8);
        assert_eq!(get_tiled_offset(0, 0, 32, 4), 0);
    }

    #[test]
    fn round_trips_tiled_128x128_dxt1_and_32x32_bgra8() {
        // 128x128 DXT1 -> 32x32 blocks of 8 bytes = 8192 bytes.
        let mut linear_dxt = vec![0u8; 32 * 32 * 8];
        for (idx, block) in linear_dxt.chunks_exact_mut(8).enumerate() {
            for (j, b) in block.iter_mut().enumerate() {
                *b = ((idx * 7 + j) & 0xFF) as u8;
            }
        }
        let mut tiled_dxt = vec![0u8; linear_dxt.len()];
        for dy in 0..32 {
            for dx in 0..32 {
                let swz = get_tiled_offset(dx, dy, 32, 3);
                let src = &linear_dxt[(dy * 32 + dx) * 8..(dy * 32 + dx + 1) * 8];
                let dst = &mut tiled_dxt[swz * 8..(swz + 1) * 8];
                dst.copy_from_slice(src);
                for pair in dst.chunks_exact_mut(2) {
                    pair.swap(0, 1);
                }
            }
        }
        let out = untile_xbox360(TextureFormat::Dxt1, &tiled_dxt, 128, 128).unwrap();
        assert_eq!(out, linear_dxt);

        // 32x32 BGRA8 -> 32x32 blocks of 4 bytes = 4096 bytes.
        let mut linear_bgra = vec![0u8; 32 * 32 * 4];
        for (idx, px) in linear_bgra.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&(idx as u32).to_le_bytes());
        }
        let mut tiled_bgra = vec![0u8; linear_bgra.len()];
        for dy in 0..32 {
            for dx in 0..32 {
                let swz = get_tiled_offset(dx, dy, 32, 2);
                let src = &linear_bgra[(dy * 32 + dx) * 4..(dy * 32 + dx + 1) * 4];
                let dst = &mut tiled_bgra[swz * 4..(swz + 1) * 4];
                dst.copy_from_slice(src);
                dst.reverse();
            }
        }
        let out_bgra = untile_xbox360(TextureFormat::Bgra8, &tiled_bgra, 32, 32).unwrap();
        assert_eq!(out_bgra, linear_bgra);
    }

    #[test]
    fn rejects_undersized_and_unsupported_inputs() {
        assert!(untile_xbox360(TextureFormat::Dxt1, &[0u8; 64], 64, 64).is_err());
        assert!(untile_xbox360(TextureFormat::P8, &[0u8; 4096], 32, 32).is_err());
        assert!(untile_xbox360(TextureFormat::Dxt1, &[0u8; 8192], 0, 64).is_err());
    }
}
