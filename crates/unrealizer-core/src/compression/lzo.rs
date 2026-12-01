use crate::error::{ParseError, Result};

const MAX_LZO_UNCOMPRESSED: usize = 256 << 20;

/// Decompresses a raw LZO1X block (the `lzo1x_1`/`lzo1x_999` family used by
/// UE3's `COMPRESS_LZO`). `expected_size` is the exact decompressed size —
/// UE3 always knows it up front from the chunk table.
pub fn decompress(data: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    if expected_size > MAX_LZO_UNCOMPRESSED {
        return Err(ParseError::DecompressionFailed {
            offset: 0,
            message: format!(
                "lzo1x expected size {expected_size} exceeds limit ({MAX_LZO_UNCOMPRESSED})"
            ),
        });
    }
    let mut out = vec![0u8; expected_size];
    let n = lzo::decompress_into(data, &mut out).map_err(|e| ParseError::DecompressionFailed {
        offset: 0,
        message: format!("lzo1x: {e}"),
    })?;
    out.truncate(n);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // "hello, lzo world!" compressed with liblzo2's lzo1x_1 (from the `lzo`
    // crate's own doc example) — an independently-produced test vector, not
    // one we generated ourselves.
    const HELLO_COMPRESSED: &[u8] = &[
        34, 104, 101, 108, 108, 111, 44, 32, 108, 122, 111, 32, 119, 111, 114, 108, 100, 33, 17, 0,
        0,
    ];

    #[test]
    fn decompresses_known_vector() {
        let out = decompress(HELLO_COMPRESSED, 17).unwrap();
        assert_eq!(out, b"hello, lzo world!");
    }

    #[test]
    fn corrupt_block_errors_without_panic() {
        let garbage = [0xFFu8; 8];
        assert!(decompress(&garbage, 64).is_err());
    }
}
