//! Sega Dreamcast PowerVR (`PVRT` / `GBIX`) texture decoder.
//!
//! UT99 Dreamcast stores its mipmaps in `.utx` packages and standalone `.pvr`
//! files with a 16-byte `PVRT` header (`"PVRT"`, u32 data size, u8 pixel format,
//! u8 data format, u16 reserved, u16 width, u16 height) optionally preceded by a
//! `"GBIX"` global index chunk.

use crate::error::{ParseError, Result};

const MAX_DIM: u32 = 4096;

/// Pixel formats encoded in 16-bit words (`PVRT` byte 8).
const PIXEL_ARGB1555: u8 = 0x00;
const PIXEL_RGB565: u8 = 0x01;
const PIXEL_ARGB4444: u8 = 0x02;

/// Memory layouts (`PVRT` byte 9).
const DATA_TWIDDLED: u8 = 0x01;
const DATA_TWIDDLED_MIPS: u8 = 0x02;
const DATA_VQ: u8 = 0x03;
const DATA_VQ_MIPS: u8 = 0x04;
const DATA_SMALL_VQ: u8 = 0x10;
const DATA_SMALL_VQ_MIPS: u8 = 0x11;
const DATA_RECTANGLE: u8 = 0x09;

/// Returns `true` when `data` begins with a Dreamcast `PVRT` or `GBIX`+`PVRT` header.
pub fn is_pvr(data: &[u8]) -> bool {
    pvrt_offset(data).is_some()
}

/// Decode a Dreamcast `PVRT` (optionally prefixed with `GBIX`) image to `(width, height, rgba8)`.
pub fn decode_pvr(data: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    let base = pvrt_offset(data).ok_or_else(|| ParseError::InvalidData {
        offset: 0,
        message: "expected Dreamcast PVRT or GBIX+PVRT header".into(),
    })?;
    let hdr = data.get(base..base + 16).ok_or(ParseError::UnexpectedEof {
        offset: base as u64,
        needed: 16,
        available: data.len().saturating_sub(base),
    })?;

    let data_size = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
    let pixel_fmt = hdr[8];
    let data_fmt = hdr[9];
    let width = u16::from_le_bytes([hdr[12], hdr[13]]) as u32;
    let height = u16::from_le_bytes([hdr[14], hdr[15]]) as u32;
    if width == 0 || height == 0 || width > MAX_DIM || height > MAX_DIM {
        return Err(ParseError::InvalidData {
            offset: (base + 12) as u64,
            message: format!("invalid PVRT dimensions {width}x{height}"),
        });
    }

    let raw_payload = &data[base + 16..];
    // Respect PVRT `data_size` (which includes 8 bytes of header after itself)
    // so trailing disc/file padding does not corrupt mip-end offsets.
    let payload = if let Some(declared) = data_size.checked_sub(8) {
        if declared > 0 && declared <= raw_payload.len() {
            &raw_payload[..declared]
        } else {
            raw_payload
        }
    } else {
        raw_payload
    };
    let w = width as usize;
    let h = height as usize;

    let rgba = match data_fmt {
        DATA_RECTANGLE => decode_twiddled_or_linear(payload, w, h, pixel_fmt, false, base + 16)?,
        DATA_TWIDDLED => decode_twiddled_or_linear(payload, w, h, pixel_fmt, true, base + 16)?,
        DATA_TWIDDLED_MIPS => {
            let need = w * h * 2;
            let start = payload
                .len()
                .checked_sub(need)
                .ok_or(ParseError::UnexpectedEof {
                    offset: (base + 16) as u64,
                    needed: need,
                    available: payload.len(),
                })?;
            decode_twiddled_or_linear(&payload[start..], w, h, pixel_fmt, true, base + 16 + start)?
        }
        DATA_VQ => decode_vq(payload, w, h, pixel_fmt, false, 256, base + 16)?,
        DATA_VQ_MIPS => decode_vq(payload, w, h, pixel_fmt, true, 256, base + 16)?,
        // Small VQ: a shorter codebook sized by the texture width (PuyoTools).
        DATA_SMALL_VQ => {
            let entries = match w {
                ..=16 => 16,
                ..=32 => 32,
                ..=64 => 128,
                _ => 256,
            };
            decode_vq(payload, w, h, pixel_fmt, false, entries, base + 16)?
        }
        DATA_SMALL_VQ_MIPS => {
            let entries = match w {
                ..=16 => 16,
                ..=32 => 64,
                _ => 256,
            };
            decode_vq(payload, w, h, pixel_fmt, true, entries, base + 16)?
        }
        other => {
            return Err(ParseError::Unsupported(format!(
                "Dreamcast PVRT data format 0x{other:02X} is not supported"
            )));
        }
    };

    Ok((width, height, rgba))
}

fn pvrt_offset(data: &[u8]) -> Option<usize> {
    if data.len() >= 16 && &data[..4] == b"PVRT" {
        return Some(0);
    }
    if data.len() >= 24 && &data[..4] == b"GBIX" {
        let gbix_len = u32::from_le_bytes(data[4..8].try_into().ok()?) as usize;
        let pvrt = 8usize.checked_add(gbix_len)?;
        let pvrt_tag_end = pvrt.checked_add(4)?;
        let pvrt_hdr_end = pvrt.checked_add(16)?;
        if data.get(pvrt..pvrt_tag_end) == Some(b"PVRT") && pvrt_hdr_end <= data.len() {
            return Some(pvrt);
        }
    }
    None
}

fn decode_pixel(word: u16, pixel_fmt: u8, offset: u64) -> Result<[u8; 4]> {
    let scale5 = |v: u16| -> u8 { ((v * 255) / 31) as u8 };
    let scale6 = |v: u16| -> u8 { ((v * 255) / 63) as u8 };
    match pixel_fmt {
        PIXEL_ARGB1555 => {
            let a = if word & 0x8000 != 0 { 255 } else { 0 };
            let r = scale5((word >> 10) & 0x1F);
            let g = scale5((word >> 5) & 0x1F);
            let b = scale5(word & 0x1F);
            Ok([r, g, b, a])
        }
        PIXEL_RGB565 => {
            let r = scale5((word >> 11) & 0x1F);
            let g = scale6((word >> 5) & 0x3F);
            let b = scale5(word & 0x1F);
            Ok([r, g, b, 255])
        }
        PIXEL_ARGB4444 => {
            let a = (((word >> 12) & 0xF) * 17) as u8;
            let r = (((word >> 8) & 0xF) * 17) as u8;
            let g = (((word >> 4) & 0xF) * 17) as u8;
            let b = ((word & 0xF) * 17) as u8;
            Ok([r, g, b, a])
        }
        other => Err(ParseError::Unsupported(format!(
            "Dreamcast PVRT pixel format 0x{other:02X} at offset {offset} is not supported"
        ))),
    }
}

/// Morton-code index used by Sega PowerVR textures (`y` in even bits, `x` in odd bits).
/// Rectangular textures tile square `min(w, h)` blocks in row-major order.
fn twiddle_index(x: usize, y: usize, w: usize, h: usize) -> usize {
    let m = w.min(h).max(1);
    let tile_x = x / m;
    let tile_y = y / m;
    let tiles_per_row = (w / m).max(1);
    let lx = x % m;
    let ly = y % m;
    let mut code = 0usize;
    let mut bit = 0usize;
    let mut span = m;
    while span > 1 {
        let bx = (lx >> bit) & 1;
        let by = (ly >> bit) & 1;
        code |= (by << (bit * 2)) | (bx << (bit * 2 + 1));
        bit += 1;
        span >>= 1;
    }
    (tile_y * tiles_per_row + tile_x) * m * m + code
}

fn decode_twiddled_or_linear(
    payload: &[u8],
    w: usize,
    h: usize,
    pixel_fmt: u8,
    twiddled: bool,
    offset: usize,
) -> Result<Vec<u8>> {
    if twiddled && (!w.min(h).is_power_of_two() || w % w.min(h) != 0 || h % w.min(h) != 0) {
        return Err(ParseError::InvalidData {
            offset: offset as u64,
            message: format!("twiddled PVRT dimensions {w}x{h} must tile square powers of two"),
        });
    }
    let need = w * h * 2;
    if payload.len() < need {
        return Err(ParseError::UnexpectedEof {
            offset: offset as u64,
            needed: need,
            available: payload.len(),
        });
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let src = if twiddled {
                twiddle_index(x, y, w, h)
            } else {
                y * w + x
            };
            let word = u16::from_le_bytes([payload[src * 2], payload[src * 2 + 1]]);
            let rgba = decode_pixel(word, pixel_fmt, offset as u64)?;
            let dst = (y * w + x) * 4;
            out[dst..dst + 4].copy_from_slice(&rgba);
        }
    }
    Ok(out)
}

fn decode_vq(
    payload: &[u8],
    w: usize,
    h: usize,
    pixel_fmt: u8,
    has_mipmaps: bool,
    codebook_entries: usize,
    offset: usize,
) -> Result<Vec<u8>> {
    if w < 2 || h < 2 || !w.is_multiple_of(2) || !h.is_multiple_of(2) {
        return Err(ParseError::InvalidData {
            offset: offset as u64,
            message: format!("VQ PVRT dimensions {w}x{h} must be even and >= 2"),
        });
    }
    let bw = w / 2;
    let bh = h / 2;
    if !bw.min(bh).is_power_of_two() || bw % bw.min(bh) != 0 || bh % bw.min(bh) != 0 {
        return Err(ParseError::InvalidData {
            offset: offset as u64,
            message: format!("VQ PVRT block grid {bw}x{bh} must tile square powers of two"),
        });
    }

    let codebook_bytes = codebook_entries * 4 * 2;
    let index_bytes = bw * bh;
    let min_bytes = codebook_bytes + index_bytes;
    if payload.len() < min_bytes {
        return Err(ParseError::UnexpectedEof {
            offset: offset as u64,
            needed: min_bytes,
            available: payload.len(),
        });
    }

    let mut codebook = [[[0u8; 4]; 4]; 256];
    for (entry_idx, quad) in codebook.iter_mut().take(codebook_entries).enumerate() {
        for (k, px) in quad.iter_mut().enumerate() {
            let p = (entry_idx * 4 + k) * 2;
            let word = u16::from_le_bytes([payload[p], payload[p + 1]]);
            *px = decode_pixel(word, pixel_fmt, offset as u64)?;
        }
    }

    // Mipmapped VQ stores small mip index tables before the top level.
    let indices = if has_mipmaps {
        &payload[payload.len() - index_bytes..]
    } else {
        &payload[codebook_bytes..codebook_bytes + index_bytes]
    };

    let mut out = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let code = indices[twiddle_index(bx, by, bw, bh)] as usize;
            let quad = codebook[code];
            // 2x2 texels in the codebook follow Morton order: (0,0), (0,1), (1,0), (1,1).
            let coords = [
                (bx * 2, by * 2, quad[0]),
                (bx * 2, by * 2 + 1, quad[1]),
                (bx * 2 + 1, by * 2, quad[2]),
                (bx * 2 + 1, by * 2 + 1, quad[3]),
            ];
            for (px, py, rgba) in coords {
                let dst = (py * w + px) * 4;
                out[dst..dst + 4].copy_from_slice(&rgba);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pvr_header(pixel_fmt: u8, data_fmt: u8, w: u16, h: u16, payload_len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + payload_len);
        out.extend_from_slice(b"PVRT");
        out.extend_from_slice(&(8 + payload_len as u32).to_le_bytes());
        out.push(pixel_fmt);
        out.push(data_fmt);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
        out
    }

    #[test]
    fn decodes_gbix_and_twiddled_argb1555() {
        // 2x2 twiddled: index 0=(0,0), 1=(0,1), 2=(1,0), 3=(1,1)
        let mut pvr = Vec::new();
        pvr.extend_from_slice(b"GBIX");
        pvr.extend_from_slice(&4u32.to_le_bytes());
        pvr.extend_from_slice(&42u32.to_le_bytes());
        pvr.extend_from_slice(&pvr_header(PIXEL_ARGB1555, DATA_TWIDDLED, 2, 2, 8));
        // Red, Green, Blue, Transparent black
        for word in [0xFC00u16, 0x83E0, 0x801F, 0x0000] {
            pvr.extend_from_slice(&word.to_le_bytes());
        }
        assert!(is_pvr(&pvr));
        let (w, h, rgba) = decode_pvr(&pvr).unwrap();
        assert_eq!((w, h), (2, 2));
        // Row 0: (0,0)=Red, (1,0)=Blue
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[4..8], &[0, 0, 255, 255]);
        // Row 1: (0,1)=Green, (1,1)=Transparent
        assert_eq!(&rgba[8..12], &[0, 255, 0, 255]);
        assert_eq!(&rgba[12..16], &[0, 0, 0, 0]);
    }

    #[test]
    fn decodes_vq_rgb565_and_argb4444_rectangle() {
        let mut pvr = pvr_header(PIXEL_RGB565, DATA_VQ, 4, 4, 2048 + 4);
        // Entry 1: solid green (0x07E0) in top-left, white (0xFFFF) elsewhere
        let mut codebook = vec![0u8; 2048];
        codebook[8..10].copy_from_slice(&0x07E0u16.to_le_bytes());
        for slot in [10, 12, 14] {
            codebook[slot..slot + 2].copy_from_slice(&0xFFFFu16.to_le_bytes());
        }
        pvr.extend_from_slice(&codebook);
        // 2x2 block grid: block (1,0) at twiddle index 2 uses entry 1
        pvr.extend_from_slice(&[0, 0, 1, 0]);
        let (w, h, rgba) = decode_pvr(&pvr).unwrap();
        assert_eq!((w, h), (4, 4));
        // Pixel (2, 0) is top-left of block (1,0)
        assert_eq!(&rgba[2 * 4..2 * 4 + 4], &[0, 255, 0, 255]);
        // Pixel (3, 0) is top-right of block (1,0)
        assert_eq!(&rgba[3 * 4..3 * 4 + 4], &[255, 255, 255, 255]);

        // Rectangle ARGB4444 2x1
        let mut rect = pvr_header(PIXEL_ARGB4444, DATA_RECTANGLE, 2, 1, 4);
        rect.extend_from_slice(&0xF842u16.to_le_bytes());
        rect.extend_from_slice(&0x0123u16.to_le_bytes());
        let (_, _, rgba_rect) = decode_pvr(&rect).unwrap();
        assert_eq!(&rgba_rect[0..4], &[0x88, 0x44, 0x22, 0xFF]);
        assert_eq!(&rgba_rect[4..8], &[0x11, 0x22, 0x33, 0x00]);
    }

    #[test]
    fn decodes_small_vq_with_mipmaps() {
        // 4x4 small VQ with mips: a 16-entry codebook (128 bytes), the 1x1
        // mip's index byte, then the 2x2 top-level index table.
        let mut pvr = pvr_header(PIXEL_RGB565, DATA_SMALL_VQ_MIPS, 4, 4, 128 + 1 + 4);
        let mut codebook = vec![0u8; 128];
        for slot in [8, 10, 12, 14] {
            codebook[slot..slot + 2].copy_from_slice(&0xF800u16.to_le_bytes()); // entry 1: red
        }
        pvr.extend_from_slice(&codebook);
        pvr.push(0); // 1x1 mip
        pvr.extend_from_slice(&[1, 0, 0, 0]); // block (0,0) uses entry 1
        let (w, h, rgba) = decode_pvr(&pvr).unwrap();
        assert_eq!((w, h), (4, 4));
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        assert_eq!(&rgba[2 * 4..2 * 4 + 4], &[0, 0, 0, 255]);
    }

    #[test]
    fn rejects_truncated_or_unknown_format() {
        let bad_fmt = pvr_header(PIXEL_ARGB1555, 0x7F, 8, 8, 128);
        assert!(decode_pvr(&bad_fmt).is_err());
        let trunc = pvr_header(PIXEL_RGB565, DATA_TWIDDLED, 8, 8, 4);
        assert!(decode_pvr(&trunc).is_err());
    }
}
