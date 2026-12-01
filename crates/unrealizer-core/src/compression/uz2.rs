//! UT2004 `.uz2` redirect files: a package compressed for download servers.
//!
//! The file is a run of chunks, each `[i32 compressed_size][i32
//! uncompressed_size][zlib stream]`, written by `ucc compress`. Chunks hold
//! at most 32 KiB of package data; concatenating them gives the original
//! package (`Foo.utx.uz2` -> `Foo.utx`).

use crate::error::{ParseError, Result};

/// Largest chunk we accept. `ucc` writes 32 KiB chunks; the slack keeps
/// third-party compressors working without letting a bad size allocate
/// unbounded memory.
const MAX_CHUNK: usize = 1 << 20;
/// Maximum total decompressed output size for one `.uz2` stream (512 MiB).
const MAX_UZ2_TOTAL: usize = 512 << 20;

/// Whether `path` names a `.uz2` file.
pub fn is_uz2_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("uz2"))
}

/// Decompress a whole `.uz2` file into the original package bytes.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len().saturating_mul(3).min(64 << 20));
    let mut pos = 0usize;
    while pos < data.len() {
        let header = data.get(pos..pos + 8).ok_or(ParseError::UnexpectedEof {
            offset: pos as u64,
            needed: 8,
            available: data.len() - pos,
        })?;
        let compressed = i32::from_le_bytes(header[0..4].try_into().unwrap());
        let uncompressed = i32::from_le_bytes(header[4..8].try_into().unwrap());
        if compressed <= 0
            || uncompressed <= 0
            || compressed as usize > MAX_CHUNK
            || uncompressed as usize > MAX_CHUNK
        {
            return Err(ParseError::InvalidData {
                offset: pos as u64,
                message: format!(
                    "uz2 chunk sizes out of range (compressed {compressed}, uncompressed {uncompressed})"
                ),
            });
        }
        let start = pos + 8;
        let end = start + compressed as usize;
        let chunk = data.get(start..end).ok_or(ParseError::UnexpectedEof {
            offset: start as u64,
            needed: compressed as usize,
            available: data.len() - start,
        })?;
        let block = super::decompress(super::CompressionCodec::Zlib, chunk, uncompressed as usize)
            .map_err(|e| ParseError::DecompressionFailed {
                offset: start as u64,
                message: format!("uz2 chunk: {e}"),
            })?;
        if block.len() != uncompressed as usize {
            return Err(ParseError::DecompressionFailed {
                offset: start as u64,
                message: format!(
                    "uz2 chunk decompressed to {} bytes, header says {uncompressed}",
                    block.len()
                ),
            });
        }
        let next_total =
            out.len()
                .checked_add(block.len())
                .ok_or_else(|| ParseError::DecompressionFailed {
                    offset: start as u64,
                    message: "uz2 total decompressed size overflow".into(),
                })?;
        if next_total > MAX_UZ2_TOTAL {
            return Err(ParseError::DecompressionFailed {
                offset: start as u64,
                message: format!(
                    "uz2 decompressed size ({next_total}) exceeds limit ({MAX_UZ2_TOTAL})"
                ),
            });
        }
        out.extend_from_slice(&block);
        pos = end;
    }
    Ok(out)
}

/// Build a `.uz2` stream from package bytes (tests and fixtures).
pub fn compress(data: &[u8]) -> Vec<u8> {
    use flate2::write::ZlibEncoder;
    use std::io::Write;

    let mut out = Vec::new();
    for chunk in data.chunks(32 * 1024) {
        let mut encoder = ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(chunk).unwrap();
        let compressed = encoder.finish().unwrap();
        out.extend_from_slice(&(compressed.len() as i32).to_le_bytes());
        out.extend_from_slice(&(chunk.len() as i32).to_le_bytes());
        out.extend_from_slice(&compressed);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_multiple_chunks() {
        let original: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        let packed = compress(&original);
        assert_eq!(decompress(&packed).unwrap(), original);
    }

    #[test]
    fn rejects_truncated_chunk() {
        let mut packed = compress(b"hello unreal");
        packed.truncate(packed.len() - 2);
        assert!(decompress(&packed).is_err());
    }

    #[test]
    fn rejects_absurd_sizes() {
        let mut bad = Vec::new();
        bad.extend_from_slice(&i32::MAX.to_le_bytes());
        bad.extend_from_slice(&16i32.to_le_bytes());
        assert!(decompress(&bad).is_err());
    }
}
