use std::io::Read;

use flate2::read::ZlibDecoder;

use crate::error::{ParseError, Result};

/// Decompresses a raw zlib stream. `expected_size` bounds the output so a
/// corrupt/hostile stream can't be used to exhaust memory.
pub fn decompress(data: &[u8], expected_size: usize) -> Result<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(data);
    let mut out = Vec::with_capacity(expected_size.min(64 << 20));
    decoder
        .by_ref()
        .take(expected_size as u64)
        .read_to_end(&mut out)
        .map_err(|e| ParseError::DecompressionFailed {
            offset: 0,
            message: format!("zlib: {e}"),
        })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn round_trips_through_flate2() {
        let original = b"the quick brown fox jumps over the lazy dog".repeat(20);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(&original).unwrap();
        let compressed = encoder.finish().unwrap();

        let decompressed = decompress(&compressed, original.len()).unwrap();
        assert_eq!(decompressed, original);
    }

    #[test]
    fn corrupt_stream_errors_without_panic() {
        let garbage = [0xFFu8; 32];
        assert!(decompress(&garbage, 1024).is_err());
    }
}
