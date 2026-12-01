use lzxd::{Lzxd, WindowSize, MAX_CHUNK_SIZE};

use crate::error::{ParseError, Result};

/// Decompresses UE3 `COMPRESS_LZX` data (used by Xbox 360 cooked builds)
/// using the Microsoft LZXD algorithm.
///
/// Xbox 360 `XMemCompress` frames each compressed sub-chunk with a big-endian
/// header: normally a 2-byte `u16` compressed length assuming an uncompressed
/// size of `min(remaining, 32 KB)`, or a 5-byte header starting with `0xFF`
/// followed by big-endian `u16` uncompressed and `u16` compressed lengths.
pub fn decompress(data: &[u8], expected_size: usize, window_size: WindowSize) -> Result<Vec<u8>> {
    let mut lzxd = Lzxd::new(window_size);
    let mut out = Vec::with_capacity(expected_size.min(64 << 20));
    let mut pos = 0usize;

    while out.len() < expected_size {
        if pos + 2 > data.len() {
            return Err(ParseError::DecompressionFailed {
                offset: pos as u64,
                message: "lzx: truncated chunk-size prefix".into(),
            });
        }
        let remaining = expected_size - out.len();
        let (chunk_comp, chunk_uncomp) = if data[pos] == 0xFF {
            if pos + 5 > data.len() {
                return Err(ParseError::DecompressionFailed {
                    offset: pos as u64,
                    message: "lzx: truncated extended chunk header".into(),
                });
            }
            let uncomp = u16::from_be_bytes([data[pos + 1], data[pos + 2]]) as usize;
            let comp = u16::from_be_bytes([data[pos + 3], data[pos + 4]]) as usize;
            pos += 5;
            if uncomp == 0 || uncomp > MAX_CHUNK_SIZE {
                return Err(ParseError::DecompressionFailed {
                    offset: pos as u64,
                    message: format!("lzx: implausible extended uncompressed size {uncomp}"),
                });
            }
            (comp, uncomp)
        } else {
            let comp = u16::from_be_bytes([data[pos], data[pos + 1]]) as usize;
            pos += 2;
            (comp, remaining.min(MAX_CHUNK_SIZE))
        };
        if chunk_comp == 0 {
            return Err(ParseError::DecompressionFailed {
                offset: pos as u64,
                message: format!(
                    "lzx: unexpected zero-length chunk at {}/{} bytes",
                    out.len(),
                    expected_size
                ),
            });
        }
        if pos + chunk_comp > data.len() {
            return Err(ParseError::DecompressionFailed {
                offset: pos as u64,
                message: "lzx: chunk length exceeds remaining input".into(),
            });
        }
        let chunk = &data[pos..pos + chunk_comp];
        pos += chunk_comp;

        let output_len = chunk_uncomp.min(remaining).min(MAX_CHUNK_SIZE);
        let decoded = lzxd.decompress_next(chunk, output_len).map_err(|e| {
            ParseError::DecompressionFailed {
                offset: pos as u64,
                message: format!("lzx: {e}"),
            }
        })?;
        out.extend_from_slice(decoded);
    }

    out.truncate(expected_size);
    Ok(out)
}

pub fn default_window_size() -> WindowSize {
    WindowSize::KB128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_prefix_errors_without_panic() {
        let data = [0x01u8];
        assert!(decompress(&data, 100, default_window_size()).is_err());
    }

    #[test]
    fn truncated_extended_header_errors_without_panic() {
        let data = [0xFFu8, 0x80, 0x00, 0x00];
        assert!(decompress(&data, 100, default_window_size()).is_err());
    }

    #[test]
    fn chunk_length_past_end_errors_without_panic() {
        let data = [0x0F, 0xFF]; // claims 4095 bytes with none following
        assert!(decompress(&data, 100, default_window_size()).is_err());
    }
}
