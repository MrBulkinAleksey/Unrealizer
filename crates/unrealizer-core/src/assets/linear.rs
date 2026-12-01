//! Console linear-load streams (`.lin` for UT99 PS2 / Unreal Championship 1,
//! and Dreamcast `*_DC.DAT`): a package's serialized header/tables followed by
//! object bodies recorded in the order the console engine loaded them.
//!
//! Because load-order recordings interleave lazy dependency package headers and
//! preloaded class objects inline into the byte stream, saved export `serial_offset`
//! values point into the virtual PC package rather than the `.lin`/`.dat` file.
//! This module reads package 0's tables sequentially (`Package::parse_sequential`)
//! and recovers the world `UModel` BSP stream (including inline-injection resync
//! inside `Surfs` for mid-stream `Fire.WetTexture` / dependency loads).

use std::borrow::Cow;
use std::io::Read;
use std::path::Path;

use flate2::read::ZlibDecoder;

use crate::assets::common::export_class_name;
use crate::assets::level::{assemble_bsp_polys, BspNode, BspSurf};
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::IrLevel;
use crate::package::compact_index::read_compact_index;
use crate::package::{EngineGeneration, ObjectRef, Package, PACKAGE_FILE_TAG};

/// Upper bound on total decompressed bytes for a UC1 chunked-zlib `.lin` (128 MiB).
const MAX_LINEAR_DECOMPRESSED: usize = 128 << 20;
/// Maximum single UC1 raw chunk size accepted during detection (128 KiB).
const MAX_UC1_RAW_CHUNK: u32 = 0x20_000;
/// Maximum scan window inside a stream to locate Package 0's `PACKAGE_FILE_TAG`.
const MAX_PKG0_SCAN: usize = 65_536;
/// Maximum `PACKAGE_FILE_TAG` candidates probed during Package 0 discovery.
const MAX_PKG0_PROBES: usize = 16;
/// Initial decompression prefix used by fast `inspect_linear` scans (512 KiB).
const INSPECT_DECOMPRESS_PREFIX: usize = 512 * 1024;
/// Maximum UModel header candidates tested per linear stream.
const MAX_MODEL_CANDIDATES: usize = 256;
/// Maximum inline-injection resyncs allowed within one candidate `UModel`.
const MAX_RESYNCS_PER_MODEL: usize = 64;
/// Maximum bytes scanned past an inline preload injection inside `FBspSurf`s.
const MAX_INLINE_SKIP: usize = 300_000;

/// Metadata summary returned by [`inspect_linear`] for CLI `scan` and detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinearSummary {
    pub generation: EngineGeneration,
    pub version: i32,
    pub licensee_version: i32,
    pub compressed: bool,
    pub has_level: bool,
    pub level_name: Option<String>,
    pub export_count: usize,
}

fn bad(offset: usize, message: impl Into<String>) -> ParseError {
    ParseError::InvalidData {
        offset: offset as u64,
        message: message.into(),
    }
}

/// True when `raw` starts with a UC1 chunked zlib frame:
/// `[u32 raw_size][u32 comp_size][zlib 0x78 ...]`.
pub fn is_uc1_chunked_zlib(raw: &[u8]) -> bool {
    if raw.len() < 10 {
        return false;
    }
    let raw_size = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    let comp_size = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
    if !(1..=MAX_UC1_RAW_CHUNK).contains(&raw_size) || comp_size < 2 || 8 + comp_size > raw.len() {
        return false;
    }
    raw[8] == 0x78 && (u16::from_be_bytes([raw[8], raw[9]]) % 31) == 0
}

/// Decompresses a UC1 chunked zlib `.lin` stream, or returns `raw` borrowed when
/// the stream is already uncompressed (UT99 PS2 `.lin`, Dreamcast `*_DC.DAT`).
pub fn decompress_linear(raw: &[u8]) -> Result<Cow<'_, [u8]>> {
    decompress_linear_limit(raw, MAX_LINEAR_DECOMPRESSED, false)
}

fn decompress_linear_limit(
    raw: &[u8],
    max_out: usize,
    stop_at_limit: bool,
) -> Result<Cow<'_, [u8]>> {
    if !is_uc1_chunked_zlib(raw) {
        return Ok(Cow::Borrowed(raw));
    }

    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        if !out.is_empty() && raw[pos..].iter().all(|&b| b == 0) {
            break;
        }
        if pos + 8 > raw.len() {
            return Err(bad(pos, "truncated UC1 linear chunk header"));
        }
        let raw_size = u32::from_le_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]);
        let comp_size =
            u32::from_le_bytes([raw[pos + 4], raw[pos + 5], raw[pos + 6], raw[pos + 7]]) as usize;
        pos += 8;
        if !(1..=MAX_UC1_RAW_CHUNK).contains(&raw_size)
            || comp_size == 0
            || pos + comp_size > raw.len()
        {
            return Err(bad(
                pos.saturating_sub(8),
                format!("invalid UC1 chunk sizes ({raw_size}, {comp_size})"),
            ));
        }
        let next_total = out
            .len()
            .checked_add(raw_size as usize)
            .ok_or_else(|| bad(pos, "UC1 decompressed size overflow"))?;
        if next_total > max_out {
            if stop_at_limit && !out.is_empty() {
                break;
            }
            return Err(bad(
                pos,
                format!("UC1 linear stream exceeds {max_out} byte limit"),
            ));
        }

        let chunk = &raw[pos..pos + comp_size];
        let mut decoder = ZlibDecoder::new(chunk).take((raw_size as u64) + 1);
        let before = out.len();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| bad(pos, format!("UC1 zlib chunk decompression failed: {e}")))?;
        let produced = out.len() - before;
        if produced != raw_size as usize {
            return Err(bad(
                pos,
                format!("UC1 zlib chunk size mismatch: got {produced}, declared {raw_size}"),
            ));
        }
        pos += comp_size;
        if stop_at_limit && out.len() >= max_out {
            break;
        }
    }

    Ok(Cow::Owned(out))
}

/// Locates and sequentially parses Package 0 inside an already-decompressed
/// linear-load stream. Returns `(package, stream_offset_after_pkg0_tables)`.
pub fn parse_linear_package0(stream: &[u8]) -> Result<(Package, usize)> {
    let tag_bytes = PACKAGE_FILE_TAG.to_le_bytes();
    let scan_end = stream.len().min(MAX_PKG0_SCAN);
    for off in stream[..scan_end]
        .windows(4)
        .enumerate()
        .filter_map(|(i, w)| (w == tag_bytes).then_some(i))
        .take(MAX_PKG0_PROBES)
    {
        let Ok((pkg, consumed)) = Package::parse_sequential(&stream[off..]) else {
            continue;
        };
        if matches!(
            pkg.header.generation,
            EngineGeneration::Ue1 | EngineGeneration::Ue2
        ) && !pkg.names.is_empty()
            && !pkg.exports.is_empty()
            && pkg.names.iter().any(|n| n.name == "None")
        {
            return Ok((pkg, off + consumed));
        }
    }
    Err(bad(
        0,
        "no valid UE1/UE2 sequential package header found in linear-load stream",
    ))
}

/// Inspects raw bytes of a linear-load stream without running the full BSP scan.
pub fn inspect_linear(data: &[u8]) -> Result<LinearSummary> {
    let compressed = is_uc1_chunked_zlib(data);
    let prefix = decompress_linear_limit(data, INSPECT_DECOMPRESS_PREFIX, true)?;
    let (pkg, _) = match parse_linear_package0(&prefix) {
        Ok(res) => res,
        Err(_) if compressed && prefix.len() >= INSPECT_DECOMPRESS_PREFIX => {
            let full = decompress_linear(data)?;
            return summarize_pkg(&parse_linear_package0(&full)?.0, compressed);
        }
        Err(e) => return Err(e),
    };
    summarize_pkg(&pkg, compressed)
}

fn summarize_pkg(pkg: &Package, compressed: bool) -> Result<LinearSummary> {
    let level_export = pkg
        .exports
        .iter()
        .find(|e| export_class_name(pkg, e).eq_ignore_ascii_case("Level"));
    Ok(LinearSummary {
        generation: pkg.header.generation,
        version: pkg.header.version,
        licensee_version: pkg.header.licensee_version,
        compressed,
        has_level: level_export.is_some(),
        level_name: level_export.map(|e| e.object_name.clone()),
        export_count: pkg.exports.len(),
    })
}

/// Fast check used by `convert_map::is_map` for `.lin` and `.dat` files.
pub fn has_linear_level(path: &Path) -> bool {
    let Ok(raw) = std::fs::read(path) else {
        return false;
    };
    inspect_linear(&raw).is_ok_and(|s| s.has_level)
}

/// Reads the world BSP `UModel` from a linear-load stream (UT99 PS2 `.lin`,
/// UT99 Dreamcast `*_DC.DAT`, or UC1 Xbox `.lin`).
pub fn read_linear_level(data: &[u8], fallback_name: &str) -> Result<(Package, IrLevel)> {
    let stream = decompress_linear(data)?;
    let (pkg, body_start) = parse_linear_package0(&stream)?;

    let none_idx = pkg
        .names
        .iter()
        .position(|n| n.name == "None")
        .ok_or_else(|| bad(0, "Package 0 name table missing `None`"))?;
    let level_name = pkg
        .exports
        .iter()
        .find(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Level"))
        .map(|e| e.object_name.clone())
        .unwrap_or_else(|| fallback_name.to_string());

    let none_bytes = encode_compact_index(none_idx as i32);
    let mut needle = Vec::with_capacity(none_bytes.len() + 41);
    needle.extend_from_slice(&none_bytes);
    needle.resize(none_bytes.len() + 41, 0);

    let mut pos = body_start;
    let mut candidates = 0usize;
    while let Some(rel) = find_next(stream.get(pos..).unwrap_or(&[]), &needle) {
        let match_at = pos + rel;
        let model_off = match_at + none_bytes.len();
        // Inside zero padding (43+ NUL bytes), nv == 0 triggers zero-run skip without burning budget.
        let zero_nv = model_off + 41 < stream.len() && stream[model_off + 41] == 0;
        if zero_nv {
            let skip_zeros = stream[match_at + needle.len()..]
                .iter()
                .take_while(|&&b| b == 0)
                .count();
            // Advance to the start of the final `needle.len()` zeros (or +1 when skip_zeros == 0).
            pos = (match_at + skip_zeros).max(match_at + 1);
            continue;
        }
        candidates += 1;
        if candidates > MAX_MODEL_CANDIDATES {
            break;
        }
        if let Some(bsp) = try_parse_umodel(&stream, model_off, &pkg) {
            return Ok((
                pkg,
                IrLevel {
                    name: level_name,
                    bsp,
                    ..Default::default()
                },
            ));
        }
        pos = match_at + 1;
    }

    Err(bad(
        body_start,
        "could not locate world UModel BSP data in linear-load stream",
    ))
}

fn find_next(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    let mut i = 0;
    while i <= limit {
        let rel = haystack[i..=limit].iter().position(|&b| b == first)?;
        let pos = i + rel;
        if &haystack[pos..pos + needle.len()] == needle {
            return Some(pos);
        }
        i = pos + 1;
    }
    None
}

fn encode_compact_index(val: i32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut v = val.unsigned_abs();
    let mut b0 = (v & 0x3F) as u8;
    if val < 0 {
        b0 |= 0x80;
    }
    v >>= 6;
    if v != 0 {
        b0 |= 0x40;
    }
    out.push(b0);
    while v != 0 {
        let mut c = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            c |= 0x80;
        }
        out.push(c);
    }
    out
}

struct ClassTables {
    imp_cls: Vec<String>,
    exp_cls: Vec<String>,
}

impl ClassTables {
    fn from_package(pkg: &Package) -> Self {
        let imp_cls = pkg.imports.iter().map(|i| i.class_name.clone()).collect();
        let exp_cls = pkg
            .exports
            .iter()
            .map(|e| export_class_name(pkg, e))
            .collect();
        Self { imp_cls, exp_cls }
    }

    fn is_tex_ref(&self, raw: i32) -> bool {
        if raw == 0 {
            return true;
        }
        let name = if raw < 0 {
            raw.unsigned_abs()
                .checked_sub(1)
                .and_then(|i| self.imp_cls.get(i as usize))
                .map(String::as_str)
        } else {
            raw.checked_sub(1)
                .and_then(|i| self.exp_cls.get(i as usize))
                .map(String::as_str)
        };
        let Some(cls) = name else {
            return false;
        };
        let low = cls.to_ascii_lowercase();
        low.starts_with("tex")
            || low.contains("texture")
            || low.contains("material")
            || low.contains("shader")
            || low.contains("combiner")
            || low.contains("finalblend")
            || low.contains("cubemap")
            || low.contains("modifier")
            || low.contains("fadecolor")
            || low.contains("constantcolor")
    }

    fn is_brush_ref(&self, raw: i32) -> bool {
        if raw == 0 {
            return true;
        }
        if raw < 0 {
            return false;
        }
        let Some(cls) = usize::try_from(raw - 1)
            .ok()
            .and_then(|i| self.exp_cls.get(i))
        else {
            return false;
        };
        let low = cls.to_ascii_lowercase();
        low.contains("brush") || low.contains("mover") || low.contains("volume")
    }
}

fn read_vec3_array(r: &mut BinaryReader<'_>, max_count: usize) -> Option<Vec<[f32; 3]>> {
    let count = read_compact_index(r).ok()?;
    if count < 0 || (count as usize) > max_count {
        return None;
    }
    let n = count as usize;
    let byte_len = n.checked_mul(12)?;
    if r.remaining() < byte_len {
        return None;
    }
    let mut out = Vec::with_capacity(n.min(65_536));
    for _ in 0..n {
        let x = r.read_f32().ok()?;
        let y = r.read_f32().ok()?;
        let z = r.read_f32().ok()?;
        if !x.is_finite() || !y.is_finite() || !z.is_finite() {
            return None;
        }
        out.push([x, y, z]);
    }
    Some(out)
}

fn try_read_surf_tail(
    r: &mut BinaryReader<'_>,
    tex_raw: i32,
    ue2: bool,
    np: i32,
    nv: i32,
    classes: &ClassTables,
) -> Option<BspSurf> {
    let poly_flags = r.read_u32().ok()?;
    if poly_flags == u32::MAX || (poly_flags & 0xF000_0000) != 0 {
        return None;
    }
    let p_base = read_compact_index(r).ok()?;
    let v_normal = read_compact_index(r).ok()?;
    let v_texture_u = read_compact_index(r).ok()?;
    let v_texture_v = read_compact_index(r).ok()?;
    if !(0 <= p_base && p_base < np && 0 <= v_normal && v_normal < nv)
        || !(0 <= v_texture_u && v_texture_u < nv && 0 <= v_texture_v && v_texture_v < nv)
    {
        return None;
    }
    let (pan_u, pan_v, actor) = if ue2 {
        let _i_brush_poly = read_compact_index(r).ok()?;
        let actor = read_compact_index(r).ok()?;
        r.skip(16 + 4).ok()?; // Plane + LightMapScale
        (0, 0, actor)
    } else {
        let lm = read_compact_index(r).ok()?;
        let bp = read_compact_index(r).ok()?;
        if !(-1..200_000).contains(&lm) || !(-1..200_000).contains(&bp) {
            return None;
        }
        let pu = r.read_i16().ok()?;
        let pv = r.read_i16().ok()?;
        let actor = read_compact_index(r).ok()?;
        (pu, pv, actor)
    };
    if !classes.is_brush_ref(actor) {
        return None;
    }
    Some(BspSurf {
        texture: ObjectRef::from_raw(tex_raw),
        poly_flags,
        p_base,
        v_normal,
        v_texture_u,
        v_texture_v,
        pan_u,
        pan_v,
    })
}

fn verify_surf_resume(
    stream: &[u8],
    pos_after_tail: usize,
    rem_surfs: usize,
    ue2: bool,
    np: i32,
    nv: i32,
    min_nvt: i32,
    classes: &ClassTables,
) -> bool {
    let mut r = BinaryReader::new(stream);
    r.seek(pos_after_tail as u64);

    let look = rem_surfs.min(6);
    for _ in 0..look {
        let Ok(tex) = read_compact_index(&mut r) else {
            return false;
        };
        if !classes.is_tex_ref(tex) {
            return false;
        }
        if try_read_surf_tail(&mut r, tex, ue2, np, nv, classes).is_none() {
            return false;
        }
    }

    // If fewer than 6 surfaces remained (e.g. injection on the very last surface
    // in dom-osiris.lin), confirm the Verts table immediately follows.
    if rem_surfs < 6 {
        let Ok(nvt) = read_compact_index(&mut r) else {
            return false;
        };
        let min_req = min_nvt.max(10);
        if !(min_req..=1_000_000).contains(&nvt) {
            return false;
        }
        for _ in 0..nvt.min(32) {
            let Ok(pv) = read_compact_index(&mut r) else {
                return false;
            };
            if !(0 <= pv && pv < np) || read_compact_index(&mut r).is_err() {
                return false;
            }
        }
    }
    true
}

fn try_parse_umodel(
    stream: &[u8],
    model_off: usize,
    pkg: &Package,
) -> Option<Vec<crate::ir::IrBspPoly>> {
    let mut r = BinaryReader::new(stream);
    r.seek(model_off as u64);
    r.skip(41).ok()?; // FBox (25) + FSphere (16)

    let vectors = read_vec3_array(&mut r, 200_000)?;
    if vectors.len() < 5 {
        return None;
    }
    let points = read_vec3_array(&mut r, 500_000)?;
    if points.len() < 10 {
        return None;
    }
    let nv = vectors.len() as i32;
    let np = points.len() as i32;

    let node_count = read_compact_index(&mut r).ok()?;
    if !(10..=200_000).contains(&node_count) {
        return None;
    }
    let ue2 = pkg.header.generation == EngineGeneration::Ue2;
    let min_node_bytes = if ue2 { 61 } else { 33 };
    if r.remaining() < (node_count as usize).saturating_mul(min_node_bytes) {
        return None;
    }

    let mut nodes = Vec::with_capacity((node_count as usize).min(65_536));
    for _ in 0..node_count {
        r.skip(25).ok()?; // FPlane + ZoneMask + NodeFlags
        let i_vert_pool = read_compact_index(&mut r).ok()?;
        let i_surf = read_compact_index(&mut r).ok()?;
        for _ in 0..5 {
            read_compact_index(&mut r).ok()?;
        }
        if ue2 {
            r.skip(16).ok()?; // ExclusiveSphereBound
        }
        r.skip(2).ok()?; // iZone[2]
        let num_vertices = r.read_u8().ok()?;
        r.skip(8).ok()?; // iLeaf[2]
        if ue2 {
            r.skip(12).ok()?; // iSection, iFirstVertex, iLightMap
        }
        nodes.push(BspNode {
            i_vert_pool,
            i_surf,
            num_vertices,
        });
    }

    let min_nvt = nodes
        .iter()
        .filter(|n| n.num_vertices >= 3)
        .filter_map(|n| n.i_vert_pool.checked_add(n.num_vertices as i32))
        .max()
        .unwrap_or(0);

    let surf_count = read_compact_index(&mut r).ok()?;
    if !(1..=200_000).contains(&surf_count) {
        return None;
    }
    let ns = surf_count as usize;
    let classes = ClassTables::from_package(pkg);
    let mut surfs = Vec::with_capacity(ns.min(65_536));
    let mut resyncs = 0usize;

    for si in 0..ns {
        let tex_raw = read_compact_index(&mut r).ok()?;
        let p_after_tex = r.position() as usize;
        let rem_surfs = ns - si - 1;
        if classes.is_tex_ref(tex_raw) {
            if let Some(surf) = try_read_surf_tail(&mut r, tex_raw, ue2, np, nv, &classes) {
                surfs.push(surf);
                continue;
            }
        }

        resyncs += 1;
        if resyncs > MAX_RESYNCS_PER_MODEL {
            return None;
        }

        // Resync past inline dependency headers / preloaded object bodies.
        let mut recovered = None;
        let limit = (p_after_tex + MAX_INLINE_SKIP).min(stream.len());
        for k in (p_after_tex + 1)..limit {
            let mut probe = BinaryReader::new(stream);
            probe.seek(k as u64);
            let Some(surf) = try_read_surf_tail(&mut probe, tex_raw, ue2, np, nv, &classes) else {
                continue;
            };
            let after = probe.position() as usize;
            if verify_surf_resume(stream, after, rem_surfs, ue2, np, nv, min_nvt, &classes) {
                recovered = Some((surf, after));
                break;
            }
        }
        let (surf, after) = recovered?;
        surfs.push(surf);
        r.seek(after as u64);
    }

    let vert_count = read_compact_index(&mut r).ok()?;
    if !(10..=1_000_000).contains(&vert_count) {
        return None;
    }
    let nvt = vert_count as usize;
    let mut vert_points = Vec::with_capacity(nvt.min(65_536));
    for _ in 0..nvt {
        vert_points.push(read_compact_index(&mut r).ok()?);
        read_compact_index(&mut r).ok()?; // iSide
    }

    let mut good_polys = 0usize;
    for node in &nodes {
        if node.num_vertices < 3 {
            continue;
        }
        let Ok(si) = usize::try_from(node.i_surf) else {
            return None;
        };
        if si >= surfs.len() {
            return None;
        }
        let Ok(vp) = usize::try_from(node.i_vert_pool) else {
            return None;
        };
        let Some(end) = vp.checked_add(node.num_vertices as usize) else {
            return None;
        };
        if end > vert_points.len() {
            return None;
        }
        if !vert_points[vp..end]
            .iter()
            .all(|&pt| usize::try_from(pt).is_ok_and(|i| i < points.len()))
        {
            return None;
        }
        good_polys += 1;
    }
    if good_polys < 5 {
        return None;
    }

    assemble_bsp_polys(&vectors, &points, &nodes, &surfs, &vert_points).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn push_ci(out: &mut Vec<u8>, v: i32) {
        out.extend_from_slice(&encode_compact_index(v));
    }

    fn build_seq_package(version: i32, licensee: i32, uc1: bool, has_level: bool) -> Vec<u8> {
        let mut names = vec!["None", "Engine", "Level", "Texture"];
        if has_level {
            names.push("MyLevel");
        }
        let mut out = Vec::new();
        out.extend_from_slice(&PACKAGE_FILE_TAG.to_le_bytes());
        out.extend_from_slice(&(version as u16).to_le_bytes());
        out.extend_from_slice(&(licensee as u16).to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes()); // package_flags
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // dummy PC name_offset
        out.extend_from_slice(&(if has_level { 1u32 } else { 0u32 }).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // dummy PC export_offset
        out.extend_from_slice(&2u32.to_le_bytes()); // import_count
        out.extend_from_slice(&0u32.to_le_bytes()); // dummy PC import_offset
        out.extend_from_slice(&[0u8; 16]); // guid
        out.extend_from_slice(&1i32.to_le_bytes()); // generations count
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&(names.len() as i32).to_le_bytes());

        // Name table
        for n in &names {
            if uc1 {
                out.extend_from_slice(&(n.len() as u16).to_le_bytes());
                out.extend_from_slice(n.as_bytes());
                out.push(0);
            } else {
                push_ci(&mut out, (n.len() + 1) as i32);
                out.extend_from_slice(n.as_bytes());
                out.push(0);
            }
            out.extend_from_slice(&0u32.to_le_bytes());
        }

        // Imports: [-1]=Engine.Level class, [-2]=Engine.Texture tex
        for (cls_idx, obj_idx) in [(1, 2), (3, 3)] {
            push_ci(&mut out, 1); // Core / Engine package name index
            push_ci(&mut out, cls_idx);
            out.extend_from_slice(&0i32.to_le_bytes());
            push_ci(&mut out, obj_idx);
        }

        // Export [0]: MyLevel (class = import[-1])
        if has_level {
            push_ci(&mut out, -1); // class = import 0 (Level)
            push_ci(&mut out, 0); // super
            out.extend_from_slice(&0i32.to_le_bytes()); // outer
            push_ci(&mut out, 4); // MyLevel
            out.extend_from_slice(&0u32.to_le_bytes()); // object_flags
            push_ci(&mut out, 0); // serial_size
        }

        out
    }

    fn append_test_umodel(out: &mut Vec<u8>, ue2: bool, mid_inject: bool, last_inject: bool) {
        // None property terminator + 41 zero bytes (FBox + FSphere)
        out.push(0);
        out.extend_from_slice(&[0u8; 41]);

        // Vectors (5 vectors: indices 0..5)
        push_ci(out, 5);
        for v in [
            [0.0f32, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
            [0.0, -1.0, 0.0],
        ] {
            for f in v {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Points (10 points: 0..4 quad + padding up to 10)
        push_ci(out, 10);
        let pts = [
            [0.0f32, 0.0, 0.0],
            [128.0, 0.0, 0.0],
            [128.0, 128.0, 0.0],
            [0.0, 128.0, 0.0],
            [0.0, 0.0, 64.0],
            [64.0, 0.0, 64.0],
            [64.0, 64.0, 64.0],
            [0.0, 64.0, 64.0],
            [10.0, 10.0, 10.0],
            [20.0, 20.0, 20.0],
        ];
        for p in pts {
            for f in p {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Nodes: 10 nodes (first 5 drawable quads referencing surfs 0..3, remaining 5 leaf markers)
        push_ci(out, 10);
        for i in 0..10i32 {
            out.extend_from_slice(&[0u8; 25]); // FPlane + ZoneMask + NodeFlags
            let (vp, sf, nv) = if i < 5 {
                (i * 4, i % 3, 4u8)
            } else {
                (0, 0, 0u8)
            };
            push_ci(out, vp);
            push_ci(out, sf);
            for _ in 0..5 {
                push_ci(out, -1);
            }
            if ue2 {
                out.extend_from_slice(&[0u8; 16]);
            }
            out.extend_from_slice(&[0u8; 2]); // iZone[2]
            out.push(nv);
            out.extend_from_slice(&[0u8; 8]); // iLeaf[2]
            if ue2 {
                out.extend_from_slice(&[0u8; 12]);
            }
        }

        // Surfs: 3 surfs (surf 1 tests mid-injection, surf 2 tests last-surf injection)
        push_ci(out, 3);
        for si in 0..3usize {
            push_ci(out, -2); // Engine.Texture
            if (si == 1 && mid_inject) || (si == 2 && last_inject) {
                // Simulate inline WetTexture / Fire.u preload header bytes after tex ref!
                out.extend_from_slice(&0x2625_0002u32.to_le_bytes());
                out.extend_from_slice(&[0xFF; 16]);
                out.extend_from_slice(b"INJECTED_FIRE_PACKAGE_DATA_PAD");
            }
            out.extend_from_slice(&0u32.to_le_bytes()); // PolyFlags
            push_ci(out, 0); // pBase
            push_ci(out, 0); // vNormal
            push_ci(out, 1); // vTextureU
            push_ci(out, 2); // vTextureV
            if ue2 {
                push_ci(out, 0); // iBrushPoly
                push_ci(out, 0); // Actor
                out.extend_from_slice(&[0u8; 16]);
                out.extend_from_slice(&1.0f32.to_le_bytes());
            } else {
                push_ci(out, -1); // iLightMap
                push_ci(out, 0); // iBrushPoly
                out.extend_from_slice(&0i16.to_le_bytes()); // pan_u
                out.extend_from_slice(&0i16.to_le_bytes()); // pan_v
                push_ci(out, 0); // Actor
            }
        }

        // Verts: 20 entries (5 * 4)
        push_ci(out, 20);
        for k in 0..20i32 {
            push_ci(out, k % 4);
            push_ci(out, -1);
        }
    }

    fn compress_uc1_chunks(stream: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in stream.chunks(0x4000) {
            let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
            enc.write_all(chunk).unwrap();
            let comp = enc.finish().unwrap();
            out.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            out.extend_from_slice(&(comp.len() as u32).to_le_bytes());
            out.extend_from_slice(&comp);
        }
        out
    }

    #[test]
    fn decompresses_uc1_chunked_zlib_and_rejects_truncation() {
        let payload = vec![0x42u8; 20_000];
        let framed = compress_uc1_chunks(&payload);
        assert!(is_uc1_chunked_zlib(&framed));
        let decoded = decompress_linear(&framed).unwrap();
        assert_eq!(decoded.as_ref(), payload.as_slice());

        let truncated = &framed[..framed.len() - 5];
        assert!(decompress_linear(truncated).is_err());

        // Non-UC1 data passes through borrowed.
        let ps2 = b"\xe0\xfc\x11\x16hello";
        assert!(!is_uc1_chunked_zlib(ps2));
        assert_eq!(decompress_linear(ps2).unwrap().as_ref(), ps2);
    }

    #[test]
    fn parses_ue1_linear_bsp_with_mid_and_last_surf_inline_injections() {
        for (mid_inject, last_inject) in [(true, false), (false, true)] {
            let mut stream = vec![
                0xE0, 0xFC, 0x11, 0x16, 0x09, b'D', b'M', b'-', b'T', b'e', b's', b't', 0,
            ];
            stream.extend_from_slice(&build_seq_package(69, 0, false, true));
            stream.extend_from_slice(&[0xAA; 64]); // ULevel / other bodies
            append_test_umodel(&mut stream, false, mid_inject, last_inject);

            let summary = inspect_linear(&stream).unwrap();
            assert_eq!(summary.generation, EngineGeneration::Ue1);
            assert!(summary.has_level);
            assert!(!summary.compressed);

            let (_pkg, level) = read_linear_level(&stream, "DM-Test").unwrap();
            assert_eq!(level.name, "MyLevel");
            assert_eq!(level.bsp.len(), 5);
            assert_eq!(level.bsp[0].vertices.len(), 4);
        }
    }

    #[test]
    fn parses_ue2_uc1_linear_bsp() {
        let mut stream = vec![0u8; 32];
        stream.extend_from_slice(&build_seq_package(119, 30, true, true));
        stream.extend_from_slice(&[0x55; 32]);
        append_test_umodel(&mut stream, true, false, false);
        let compressed = compress_uc1_chunks(&stream);

        let summary = inspect_linear(&compressed).unwrap();
        assert_eq!(summary.generation, EngineGeneration::Ue2);
        assert!(summary.compressed);
        assert!(summary.has_level);

        let (_pkg, level) = read_linear_level(&compressed, "DM-Gael").unwrap();
        assert_eq!(level.bsp.len(), 5);
    }

    #[test]
    fn handles_zero_padded_uc1_trailer_short_chunk_and_extreme_refs() {
        let payload = vec![0x37u8; 512];
        let mut padded = compress_uc1_chunks(&payload);
        padded.extend_from_slice(&[0u8; 32]);
        assert_eq!(
            decompress_linear(&padded).unwrap().as_ref(),
            payload.as_slice()
        );

        // Short chunk (header claims more bytes than zlib stream yields) errors cleanly.
        let mut mismatched = compress_uc1_chunks(&payload);
        mismatched[0..4].copy_from_slice(&(1024u32).to_le_bytes());
        assert!(decompress_linear(&mismatched).is_err());

        // Zip bomb / declared raw_size mismatch rejects without huge allocation.
        let mut bomb = vec![0u8; 10];
        bomb[0..4].copy_from_slice(&(MAX_UC1_RAW_CHUNK + 1).to_le_bytes());
        bomb[4..8].copy_from_slice(&2u32.to_le_bytes());
        bomb[8..10].copy_from_slice(&[0x78, 0x9c]);
        assert!(!is_uc1_chunked_zlib(&bomb));

        // ClassTables handles i32::MIN safely without signed negation overflow.
        let classes = ClassTables {
            imp_cls: vec!["Texture".into()],
            exp_cls: vec!["Brush".into()],
        };
        assert!(!classes.is_tex_ref(i32::MIN));
        assert!(classes.is_tex_ref(-1));

        // Large zero-padded stream skips zero runs cleanly before finding UModel.
        let mut stream = build_seq_package(69, 0, false, true);
        stream.extend_from_slice(&vec![0u8; 2000]);
        append_test_umodel(&mut stream, false, false, false);
        let (_pkg, level) = read_linear_level(&stream, "ZeroPadded").unwrap();
        assert_eq!(level.bsp.len(), 5);
    }
}
