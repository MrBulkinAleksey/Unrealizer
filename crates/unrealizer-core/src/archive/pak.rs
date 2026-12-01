//! UE4/UE5 `.pak` archives, versions 1 to 11.
//!
//! Layout follows UnrealPak as documented by CUE4Parse (`PakFileReader.cs`)
//! and repak (`pak.rs`, `entry.rs`, `footer.rs`); verified against the
//! UnrealPak-built samples in `test-assets/ue4/pak/` (v5, v7, v8a, v8b, v9,
//! v11; plain, compressed, encrypted and encrypted-index variants).
//!
//! - The footer sits at the end of the file and its size depends on the
//!   version, so each known size is tried until the magic lines up.
//! - v10+ indexes are split: a "full directory index" names every file and
//!   points into a packed blob of bit-encoded entries.
//! - Encrypted data and indexes are AES-256-ECB with the game's key.
//! - Compressed entries are split into blocks; each block names its codec
//!   by footer slot (v8+) or by legacy flag (v3-v7).

use super::aes_key::{align16, key_required, AesKey};
use super::source::{Cursor, FileSource, ReadAt};
use crate::compression::decompress_named;
use crate::error::{ParseError, Result};
use std::path::Path;
use std::sync::Arc;

pub const PAK_MAGIC: u32 = 0x5A6F_12E1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PakVersion {
    V1 = 1,
    V2,
    V3,
    V4,
    V5,
    V6,
    V7,
    V8A,
    V8B,
    V9,
    V10,
    V11,
}

impl PakVersion {
    /// The number written in the footer.
    pub fn major(self) -> u32 {
        match self {
            PakVersion::V8A | PakVersion::V8B => 8,
            PakVersion::V9 => 9,
            PakVersion::V10 => 10,
            PakVersion::V11 => 11,
            v => v as u32,
        }
    }

    fn footer_size(self) -> u64 {
        let mut size = 4 + 4 + 8 + 8 + 20;
        if self.major() >= 7 {
            size += 16; // encryption key guid
        }
        if self.major() >= 4 {
            size += 1; // index encrypted
        }
        if self.major() == 9 {
            size += 1; // frozen index
        }
        if self >= PakVersion::V8A {
            size += 32 * 4;
        }
        if self >= PakVersion::V8B {
            size += 32;
        }
        size
    }

    const NEWEST_FIRST: [PakVersion; 12] = [
        PakVersion::V11,
        PakVersion::V10,
        PakVersion::V9,
        PakVersion::V8B,
        PakVersion::V8A,
        PakVersion::V7,
        PakVersion::V6,
        PakVersion::V5,
        PakVersion::V4,
        PakVersion::V3,
        PakVersion::V2,
        PakVersion::V1,
    ];
}

impl std::fmt::Display for PakVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PakVersion::V8A => f.write_str("8a"),
            PakVersion::V8B => f.write_str("8b"),
            v => write!(f, "{}", v.major()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    start: u64,
    end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakEntry {
    /// Path with the mount point applied and any leading `../../../` removed,
    /// e.g. `UnrealTournament/Content/Characters/Foo.uasset`.
    pub name: String,
    /// Offset of the entry's in-data header.
    pub offset: u64,
    pub size: u64,
    pub compressed_size: u64,
    /// Codec name (`Zlib`, `Oodle`, ...) or `None` when stored.
    pub compression: Option<String>,
    pub encrypted: bool,
    blocks: Vec<Block>,
    compression_block_size: u32,
    /// Size of the copy of this entry's header in front of its data.
    header_size: u64,
}

pub struct PakFile {
    pub version: PakVersion,
    pub mount_point: String,
    pub index_encrypted: bool,
    pub entries: Vec<PakEntry>,
    source: Arc<dyn ReadAt>,
    key: Option<AesKey>,
}

impl std::fmt::Debug for PakFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PakFile")
            .field("version", &self.version)
            .field("mount_point", &self.mount_point)
            .field("entries", &self.entries.len())
            .finish()
    }
}

struct Footer {
    version: PakVersion,
    index_encrypted: bool,
    index_offset: u64,
    index_size: u64,
    methods: Vec<String>,
}

fn read_footer(src: &dyn ReadAt) -> Result<Footer> {
    let len = src.size();
    for version in PakVersion::NEWEST_FIRST {
        let size = version.footer_size();
        if size > len {
            continue;
        }
        let raw = src.read_at(len - size, size as usize)?;
        let mut c = Cursor::new(&raw);
        if version.major() >= 7 {
            c.bytes(16)?;
        }
        let index_encrypted = version.major() >= 4 && c.u8()? != 0;
        if c.u32()? != PAK_MAGIC {
            continue;
        }
        let major = c.u32()?;
        if major != version.major() {
            // The magic lined up for this footer size but the stored version
            // disagrees: v8a and v8b differ only by footer size, so trust the
            // stored number only when it belongs to the same footer layout.
            continue;
        }
        let index_offset = c.u64()?;
        let index_size = c.u64()?;
        c.bytes(20)?; // index SHA-1
        if version.major() == 9 {
            c.u8()?; // frozen index
        }
        let mut methods = Vec::new();
        let slots = match version {
            v if v < PakVersion::V8A => 0,
            PakVersion::V8A => 4,
            _ => 5,
        };
        for _ in 0..slots {
            let name = c.bytes(32)?;
            let end = name.iter().position(|&b| b == 0).unwrap_or(32);
            methods.push(String::from_utf8_lossy(&name[..end]).into_owned());
        }
        if index_offset.checked_add(index_size).is_none_or(|e| e > len) {
            return Err(ParseError::InvalidData {
                offset: len - size,
                message: format!("pak v{version} index {index_offset}+{index_size} is past EOF"),
            });
        }
        return Ok(Footer {
            version,
            index_encrypted,
            index_offset,
            index_size,
            methods,
        });
    }
    Err(ParseError::InvalidData {
        offset: len,
        message: "not a .pak archive (no footer magic 0x5A6F12E1)".into(),
    })
}

/// v3-v7 store compression as `ECompressionFlags` instead of a footer slot.
fn legacy_method(flags: u32) -> Option<String> {
    match flags {
        0 => None,
        f if f & 0x01 != 0 => Some("Zlib".into()),
        f if f & 0x02 != 0 => Some("Gzip".into()),
        f if f & 0x04 != 0 => Some("Oodle".into()),
        _ => Some(format!("flags 0x{flags:X}")),
    }
}

fn method_for_slot(footer: &Footer, raw: u32) -> Option<String> {
    if footer.version.major() < 8 {
        return legacy_method(raw);
    }
    if raw == 0 {
        return None;
    }
    Some(
        footer
            .methods
            .get(raw as usize - 1)
            .filter(|m| !m.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("slot {raw}")),
    )
}

/// Serialized size of an `FPakEntry` header (the copy in front of the data).
fn entry_header_size(version: PakVersion, compressed: bool, blocks: usize) -> u64 {
    let mut size = 8 + 8 + 8;
    size += if version == PakVersion::V8A { 1 } else { 4 };
    if version.major() == 1 {
        size += 8; // timestamp
    }
    size += 20; // hash
    if version.major() >= 3 {
        if compressed {
            size += 4 + 16 * blocks as u64;
        }
        size += 1 + 4; // flags, block size
    }
    size
}

/// Legacy (pre-v10, and v10+ "non-encoded") `FPakEntry`.
fn read_entry(c: &mut Cursor, footer: &Footer, name: String) -> Result<PakEntry> {
    let v = footer.version;
    let offset = c.u64()?;
    let compressed_size = c.u64()?;
    let size = c.u64()?;
    let raw_method = if v == PakVersion::V8A {
        c.u8()? as u32
    } else {
        c.u32()?
    };
    if v.major() == 1 {
        c.u64()?; // timestamp
    }
    c.bytes(20)?;
    let compression = method_for_slot(footer, raw_method);
    let mut blocks = Vec::new();
    let mut flags = 0;
    let mut compression_block_size = 0;
    if v.major() >= 3 {
        if raw_method != 0 {
            let n = c.count(16)?;
            for _ in 0..n {
                blocks.push(Block {
                    start: c.u64()?,
                    end: c.u64()?,
                });
            }
        }
        flags = c.u8()?;
        compression_block_size = c.u32()?;
    }
    if v.major() < 5 {
        // Block offsets are absolute before v5; store them relative.
        for b in &mut blocks {
            b.start = b.start.saturating_sub(offset);
            b.end = b.end.saturating_sub(offset);
        }
    }
    Ok(PakEntry {
        name,
        offset,
        size,
        compressed_size,
        compression: compression.clone(),
        encrypted: flags & 1 != 0,
        header_size: entry_header_size(v, raw_method != 0, blocks.len()),
        blocks,
        compression_block_size,
    })
}

/// v10+ bit-packed entry (`FPakEntry::DecodePakEntry`).
fn read_encoded_entry(c: &mut Cursor, footer: &Footer, name: String) -> Result<PakEntry> {
    let bits = c.u32()?;
    let raw_method = (bits >> 23) & 0x3f;
    let encrypted = bits & (1 << 22) != 0;
    let block_count = ((bits >> 6) & 0xffff) as usize;
    let mut compression_block_size = bits & 0x3f;
    if compression_block_size == 0x3f {
        compression_block_size = c.u32()?;
    } else {
        compression_block_size <<= 11;
    }
    let mut var = |bit: u32| -> Result<u64> {
        Ok(if bits & (1 << bit) != 0 {
            c.u32()? as u64
        } else {
            c.u64()?
        })
    };
    let offset = var(31)?;
    let size = var(30)?;
    let compressed_size = if raw_method == 0 { size } else { var(29)? };
    let header_size = entry_header_size(footer.version, raw_method != 0, block_count);
    let mut blocks = Vec::with_capacity(block_count.min(1 << 16));
    if block_count == 1 && !encrypted {
        blocks.push(Block {
            start: header_size,
            end: header_size + compressed_size,
        });
    } else if block_count > 0 {
        let mut at = header_size;
        for _ in 0..block_count {
            let len = c.u32()? as u64;
            let end = at.checked_add(len).ok_or_else(|| ParseError::InvalidData {
                offset,
                message: "pak block end overflow".into(),
            })?;
            blocks.push(Block { start: at, end });
            let step = if encrypted {
                align16(len).ok_or_else(|| ParseError::InvalidData {
                    offset,
                    message: "pak block size overflow".into(),
                })?
            } else {
                len
            };
            at = at
                .checked_add(step)
                .ok_or_else(|| ParseError::InvalidData {
                    offset,
                    message: "pak block offset overflow".into(),
                })?;
        }
    }
    Ok(PakEntry {
        name,
        offset,
        size,
        compressed_size,
        compression: method_for_slot(footer, raw_method),
        encrypted,
        blocks,
        compression_block_size,
        header_size,
    })
}

fn clean_path(mount: &str, rel: &str) -> Result<String> {
    let mount = super::clean_mount_prefix(mount);
    let combined = if mount.is_empty() {
        rel.to_string()
    } else {
        format!("{mount}/{rel}")
    };
    super::sanitize_archive_path(&combined).ok_or_else(|| ParseError::InvalidData {
        offset: 0,
        message: format!("unsafe pak entry path `{combined}`"),
    })
}

impl PakFile {
    pub fn open(path: &Path, key: Option<AesKey>) -> Result<Self> {
        Self::from_source(Arc::new(FileSource::open(path)?), key)
    }

    pub fn from_bytes(data: Vec<u8>, key: Option<AesKey>) -> Result<Self> {
        Self::from_source(Arc::new(data), key)
    }

    pub fn from_source(source: Arc<dyn ReadAt>, key: Option<AesKey>) -> Result<Self> {
        let footer = read_footer(source.as_ref())?;
        let mut index = source.read_at(footer.index_offset, footer.index_size as usize)?;
        let decrypt = |buf: &mut Vec<u8>| -> Result<()> {
            let k = key
                .as_ref()
                .ok_or_else(|| key_required("this .pak index"))?;
            let len = buf.len() - buf.len() % 16;
            k.decrypt(&mut buf[..len]);
            Ok(())
        };
        if footer.index_encrypted {
            decrypt(&mut index)?;
        }
        let mut c = Cursor::new(&index);
        let mount_point = c.fstring().map_err(|_| {
            if footer.index_encrypted {
                ParseError::InvalidData {
                    offset: footer.index_offset,
                    message: "pak index did not decrypt: wrong AES key".into(),
                }
            } else {
                ParseError::InvalidData {
                    offset: footer.index_offset,
                    message: "pak index mount point is unreadable".into(),
                }
            }
        })?;
        let count = c.u32()? as usize;
        let mut entries = Vec::new();
        if footer.version.major() >= 10 {
            c.u64()?; // path hash seed
            if c.u32()? != 0 {
                c.u64()?;
                c.u64()?;
                c.bytes(20)?; // path hash index: not needed when the FDI exists
            }
            if c.u32()? == 0 {
                return Err(ParseError::Unsupported(
                    "pak has no full directory index (file names were stripped)".into(),
                ));
            }
            let fdi_offset = c.u64()?;
            let fdi_size = c.u64()?;
            c.bytes(20)?;
            let encoded_size = c.count(1)?;
            let encoded = c.bytes(encoded_size)?.to_vec();
            let plain_count = c.count(8)?;
            let mut plain = Vec::with_capacity(plain_count);
            for _ in 0..plain_count {
                plain.push(read_entry(&mut c, &footer, String::new())?);
            }
            let mut fdi = source.read_at(fdi_offset, fdi_size as usize)?;
            if footer.index_encrypted {
                decrypt(&mut fdi)?;
            }
            let mut d = Cursor::new(&fdi);
            let dirs = d.count(5)?;
            for _ in 0..dirs {
                let dir = d.fstring()?;
                let files = d.count(8)?;
                for _ in 0..files {
                    let file = d.fstring()?;
                    let at = d.i32()?;
                    if at == i32::MIN {
                        continue; // deleted
                    }
                    let name = clean_path(&mount_point, &format!("{dir}{file}"))?;
                    let entry = if at >= 0 {
                        let mut e = Cursor::new(&encoded);
                        e.pos = at as usize;
                        read_encoded_entry(&mut e, &footer, name)?
                    } else {
                        let i = (-(at as i64) - 1) as usize;
                        let mut p = plain.get(i).cloned().ok_or(ParseError::IndexOutOfRange {
                            offset: fdi_offset,
                            index: i as i64,
                            len: plain.len(),
                        })?;
                        p.name = name;
                        p
                    };
                    entries.push(entry);
                }
            }
        } else {
            for _ in 0..count.min(index.len()) {
                let name = c.fstring()?;
                let name = clean_path(&mount_point, &name)?;
                entries.push(read_entry(&mut c, &footer, name)?);
            }
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self {
            version: footer.version,
            mount_point,
            index_encrypted: footer.index_encrypted,
            entries,
            source,
            key,
        })
    }

    pub fn find(&self, name: &str) -> Option<&PakEntry> {
        let name = name.replace('\\', "/");
        let name = name.trim_start_matches('/');
        self.entries
            .binary_search_by(|e| e.name.as_str().cmp(name))
            .ok()
            .map(|i| &self.entries[i])
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|e| e.name.eq_ignore_ascii_case(name))
            })
            .or_else(|| {
                let tail = format!("/{}", name.to_ascii_lowercase());
                self.entries
                    .iter()
                    .find(|e| e.name.to_ascii_lowercase().ends_with(&tail))
            })
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let e = self
            .find(name)
            .ok_or_else(|| ParseError::Unsupported(format!("pak has no entry {name}")))?;
        self.read_entry(e)
    }

    pub fn read_entry(&self, e: &PakEntry) -> Result<Vec<u8>> {
        let data_start =
            e.offset
                .checked_add(e.header_size)
                .ok_or_else(|| ParseError::InvalidData {
                    offset: e.offset,
                    message: format!("`{}` data offset overflow", e.name),
                })?;
        let stored = if e.encrypted {
            align16(e.compressed_size).ok_or_else(|| ParseError::InvalidData {
                offset: e.offset,
                message: format!("`{}` encrypted size overflow", e.name),
            })?
        } else {
            e.compressed_size
        };
        let mut data = self.source.read_at(data_start, stored as usize)?;
        if e.encrypted {
            let k = self
                .key
                .as_ref()
                .ok_or_else(|| key_required(&format!("`{}`", e.name)))?;
            k.decrypt(&mut data);
        }
        let Some(method) = &e.compression else {
            data.truncate(e.size as usize);
            return Ok(data);
        };
        const MAX_PAK_ALLOC: usize = 64 * 1024 * 1024;
        let mut out = Vec::with_capacity((e.size as usize).min(MAX_PAK_ALLOC));
        let block_size = if e.blocks.len() == 1 {
            e.size as usize
        } else {
            e.compression_block_size as usize
        };
        for b in &e.blocks {
            let start =
                b.start
                    .checked_sub(e.header_size)
                    .ok_or_else(|| ParseError::InvalidData {
                        offset: e.offset,
                        message: format!("`{}` block starts inside its header", e.name),
                    })? as usize;
            let end = b
                .end
                .checked_sub(e.header_size)
                .ok_or_else(|| ParseError::InvalidData {
                    offset: e.offset,
                    message: format!("`{}` block ends inside its header", e.name),
                })? as usize;
            let chunk = data.get(start..end).ok_or(ParseError::UnexpectedEof {
                offset: data_start.saturating_add(start as u64),
                needed: end.saturating_sub(start),
                available: data.len().saturating_sub(start),
            })?;
            let want = block_size.min((e.size as usize).saturating_sub(out.len()));
            out.extend(decompress_named(method, chunk, want)?);
        }
        if out.len() != e.size as usize {
            return Err(ParseError::DecompressionFailed {
                offset: e.offset,
                message: format!("`{}`: got {} of {} bytes", e.name, out.len(), e.size),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn samples() -> Option<PathBuf> {
        crate::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue4/pak")
    }

    const KEY: &str = "lNJbw660IOC+kU7cnVQ1oeqrXyhk4J6UAZrCBbcnp94=";

    #[test]
    fn reads_every_unrealpak_sample() {
        let Some(dir) = samples() else {
            eprintln!("skipping: test-assets/ue4/pak not present");
            return;
        };
        let key = AesKey::parse(KEY).unwrap();
        let txt = std::fs::read(dir.join("pack/root/test.txt")).unwrap();
        let png = std::fs::read(dir.join("pack/root/test.png")).unwrap();
        let zeros = std::fs::read(dir.join("pack/root/zeros.bin")).unwrap();
        let mut n = 0;
        for f in std::fs::read_dir(dir.join("packs")).unwrap() {
            let path = f.unwrap().path();
            let pak = PakFile::open(&path, Some(key.clone()))
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(pak.entries.len(), 4, "{}", path.display());
            assert_eq!(pak.read("test.txt").unwrap(), txt, "{}", path.display());
            assert_eq!(pak.read("test.png").unwrap(), png, "{}", path.display());
            assert_eq!(pak.read("zeros.bin").unwrap(), zeros, "{}", path.display());
            assert!(pak.read("directory/nested.txt").is_ok());
            n += 1;
        }
        assert!(n >= 40);
    }

    #[test]
    fn encrypted_index_without_key_asks_for_one() {
        let Some(dir) = samples() else {
            return;
        };
        let path = dir.join("packs/pack_v11_encryptindex.pak");
        if !path.is_file() {
            return;
        }
        let err = PakFile::open(&path, None).unwrap_err().to_string();
        assert!(err.contains("--aes-key"), "{err}");
    }

    #[test]
    fn rejects_non_pak() {
        assert!(PakFile::from_bytes(vec![0u8; 300], None).is_err());
    }
}
