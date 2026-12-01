//! UE4/UE5 archive codecs, selected by the method name a `.pak` footer or a
//! `.utoc` header lists ("Zlib", "Gzip", "Oodle", "Zstd", "LZ4").
//!
//! Every codec is pure Rust: `flate2` (zlib/gzip), `oozextract` (Oodle
//! Kraken/Mermaid/Selkie/Leviathan, so no `oo2core` DLL is needed),
//! `ruzstd` and `lz4_flex`.

use crate::error::{ParseError, Result};
use std::io::Read;

/// Decompresses one archive block to exactly `out_len` bytes.
pub fn decompress_named(method: &str, data: &[u8], out_len: usize) -> Result<Vec<u8>> {
    const MAX_DECOMPRESSED_BLOCK: usize = 64 * 1024 * 1024;
    let fail = |message: String| ParseError::DecompressionFailed { offset: 0, message };
    if out_len > MAX_DECOMPRESSED_BLOCK {
        return Err(fail(format!(
            "decompressed block size {out_len} exceeds limit ({MAX_DECOMPRESSED_BLOCK})"
        )));
    }
    let mut out = vec![0u8; out_len];
    match method.to_ascii_lowercase().as_str() {
        "" | "none" => {
            let n = out_len.min(data.len());
            out[..n].copy_from_slice(&data[..n]);
        }
        "zlib" => flate2::read::ZlibDecoder::new(data)
            .read_exact(&mut out)
            .map_err(|e| fail(format!("zlib: {e}")))?,
        "gzip" => flate2::read::GzDecoder::new(data)
            .read_exact(&mut out)
            .map_err(|e| fail(format!("gzip: {e}")))?,
        "oodle" => {
            let n = oozextract::Extractor::new()
                .read_from_slice(data, &mut out)
                .map_err(|e| fail(format!("oodle: {e}")))?;
            if n != out_len {
                return Err(fail(format!("oodle: produced {n} of {out_len} bytes")));
            }
        }
        "zstd" => {
            let mut d = ruzstd::decoding::StreamingDecoder::new(data)
                .map_err(|e| fail(format!("zstd: {e}")))?;
            d.read_exact(&mut out)
                .map_err(|e| fail(format!("zstd: {e}")))?;
        }
        "lz4" => {
            let n = lz4_flex::block::decompress_into(data, &mut out)
                .map_err(|e| fail(format!("lz4: {e}")))?;
            if n != out_len {
                return Err(fail(format!("lz4: produced {n} of {out_len} bytes")));
            }
        }
        other => {
            return Err(ParseError::Unsupported(format!(
                "compression method `{other}`"
            )))
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn zlib_round_trip() {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b"unrealizer unrealizer unrealizer").unwrap();
        let packed = e.finish().unwrap();
        assert_eq!(
            decompress_named("Zlib", &packed, 32).unwrap(),
            b"unrealizer unrealizer unrealizer"
        );
    }

    #[test]
    fn lz4_round_trip() {
        let packed = lz4_flex::block::compress(b"abcabcabcabcabc");
        assert_eq!(
            decompress_named("LZ4", &packed, 15).unwrap(),
            b"abcabcabcabcabc"
        );
    }

    #[test]
    fn unknown_method_is_an_error() {
        assert!(decompress_named("Bink", b"x", 1).is_err());
    }

    #[test]
    fn rejects_oversized_decompression_output() {
        assert!(decompress_named("Zlib", b"", 128 * 1024 * 1024).is_err());
    }
}
