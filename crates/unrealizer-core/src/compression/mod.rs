//! UE3 chunk decompression: zlib, LZO1X, and LZX (`ECompressionFlags`).
//!
//! Zlib, LZO1X, and LZX (`COMPRESS_ZLIB`, `COMPRESS_LZO`, `COMPRESS_LZX`) have
//! all been validated against real UT3 packages (PC, PS3, and Xbox 360).

mod flags;
mod lzo;
mod lzx;
pub mod named;
pub mod uz2;
mod zlib;

pub use flags::CompressionCodec;
pub use named::decompress_named;

use crate::binary::{BinaryReader, Endianness};
use crate::error::{ParseError, Result};
use crate::package::PACKAGE_FILE_TAG;

/// Maximum decompressed size permitted for a single UE3 compressed chunk (256 MiB).
const MAX_UE3_CHUNK_UNCOMPRESSED: usize = 256 << 20;

/// Decompresses a UE3 `FCompressedChunkHeader` block stream (`tag`, `block_size`,
/// summed sizes, `(compressed, uncompressed)` size pairs per block, then the
/// compressed sub-blocks back to back) in the caller's byte order. Falls back
/// to a raw single-stream decompress if `tag != PACKAGE_FILE_TAG`.
pub fn decompress_ue3_chunk(
    data: &[u8],
    expected: usize,
    codec: CompressionCodec,
    endianness: Endianness,
) -> Result<Vec<u8>> {
    let mut r = BinaryReader::with_endianness(data, endianness);
    let tag = r.read_u32()?;
    if tag != PACKAGE_FILE_TAG {
        return decompress(codec, data, expected);
    }
    let block_size_i32 = r.read_i32()?;
    if block_size_i32 <= 0 || block_size_i32 > (16 << 20) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible UE3 chunk block_size {block_size_i32}"),
        });
    }
    let block_size = block_size_i32 as usize;
    let sum_c = r.read_i32()?;
    let sum_u_i32 = r.read_i32()?;
    if sum_c < 0 || sum_u_i32 < 0 || (sum_u_i32 as usize) > MAX_UE3_CHUNK_UNCOMPRESSED {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible UE3 chunk summary sizes ({sum_c} / {sum_u_i32})"),
        });
    }
    let sum_u = sum_u_i32 as usize;
    let blocks = sum_u.div_ceil(block_size).max(1);
    if r.remaining() < blocks.saturating_mul(8) {
        return Err(ParseError::UnexpectedEof {
            offset: r.position(),
            needed: blocks.saturating_mul(8),
            available: r.remaining(),
        });
    }
    let mut sizes = Vec::with_capacity(blocks);
    let mut running_u = 0usize;
    for _ in 0..blocks {
        let c = r.read_i32()?;
        let u = r.read_i32()?;
        if c < 0 || u < 0 || (u as usize) > MAX_UE3_CHUNK_UNCOMPRESSED {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible UE3 sub-block size ({c} / {u})"),
            });
        }
        running_u = running_u
            .checked_add(u as usize)
            .filter(|&tot| tot <= sum_u)
            .ok_or(ParseError::InvalidData {
                offset: r.position(),
                message: format!("UE3 sub-block uncompressed sizes exceed summary {sum_u}"),
            })?;
        sizes.push((c as usize, u as usize));
    }
    let mut out = Vec::with_capacity(sum_u.min(16 << 20));
    for (c, u) in sizes {
        let payload = r.read_bytes(c)?;
        out.extend(decompress(codec, payload, u)?);
    }
    if out.len() != sum_u {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("UE3 chunk decoded {} bytes, expected {sum_u}", out.len()),
        });
    }
    Ok(out)
}

/// Decompresses one block of data using the codec selected by UE3
/// `ECompressionFlags` bits. `expected_size` is the known decompressed
/// size (from the package's compressed-chunk table).
pub fn decompress(codec: CompressionCodec, data: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    match codec {
        CompressionCodec::None => Ok(data[..expected_size.min(data.len())].to_vec()),
        CompressionCodec::Zlib => zlib::decompress(data, expected_size),
        CompressionCodec::Lzo => lzo::decompress(data, expected_size),
        CompressionCodec::Lzx => lzx::decompress(data, expected_size, lzx::default_window_size()),
    }
}

pub fn decompress_flags(flags: u32, data: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    let codec = CompressionCodec::from_flags(flags);
    if codec == CompressionCodec::None && flags != 0 {
        return Err(ParseError::UnsupportedCompression {
            codec: "unknown (non-zero flags, no recognized codec bit)",
        });
    }
    decompress(codec, data, expected_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_codec_truncates_to_expected_size() {
        let data = b"hello world".to_vec();
        let out = decompress(CompressionCodec::None, &data, 5).unwrap();
        assert_eq!(out, b"hello");
    }
}
