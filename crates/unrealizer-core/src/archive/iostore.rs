//! UE4.26+/UE5 IoStore containers: a `.utoc` table of contents plus one or
//! more `.ucas` data partitions (`Name.ucas`, `Name_s1.ucas`, ...).
//!
//! Layout follows CUE4Parse (`FIoStoreTocResource.cs`, `IoStoreReader.cs`)
//! and retoc (`iostore.rs`):
//!
//! - 144-byte `FIoStoreTocHeader`, then chunk ids (12 bytes each), chunk
//!   offset/lengths (5+5 big-endian bytes), perfect-hash seeds, compression
//!   blocks (5-byte offset, 3-byte compressed size, 3-byte size, 1-byte
//!   method), method names, optional signatures, directory index.
//! - A chunk's offset/length live in one uncompressed address space cut
//!   into `CompressionBlockSize` blocks; each block names where its bytes
//!   sit in the `.ucas` partitions.
//! - The directory index names files (`/Game/...uasset`) and maps each to a
//!   chunk. Package chunks are zen packages (`asset::zen`), not legacy
//!   `.uasset` files.
//! - Encrypted containers use AES-256-ECB per block (the AES-CTR method of
//!   newer engines is reported as unsupported).

use super::aes_key::{align16, key_required, AesKey};
use super::source::{Cursor, FileSource, ReadAt};
use crate::compression::decompress_named;
use crate::error::{ParseError, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const TOC_MAGIC: &[u8; 16] = b"-==--==--==--==-";
const HEADER_SIZE: usize = 144;

// `EIoStoreTocVersion`
const VER_DIRECTORY_INDEX: u8 = 2;
const VER_PARTITION_SIZE: u8 = 3;
const VER_PERFECT_HASH: u8 = 4;
const VER_PERFECT_HASH_WITH_OVERFLOW: u8 = 5;
const VER_CONTAINER_ENCRYPTION_METHOD: u8 = 10;

// `EIoContainerFlags`
const FLAG_ENCRYPTED: u8 = 1 << 1;
const FLAG_SIGNED: u8 = 1 << 2;
const FLAG_INDEXED: u8 = 1 << 3;

/// `EIoChunkType5` (UE5). UE4.26/4.27 used a different numbering for the
/// same idea; `IoStore::engine` reports which one a container uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ChunkId {
    pub id: u64,
    pub index: u16,
    pub kind: u8,
}

impl ChunkId {
    pub const EXPORT_BUNDLE_DATA: u8 = 1;
    pub const BULK_DATA: u8 = 2;
    pub const OPTIONAL_BULK_DATA: u8 = 3;
    pub const MEMORY_MAPPED_BULK_DATA: u8 = 4;
    pub const SCRIPT_OBJECTS: u8 = 5;
    pub const CONTAINER_HEADER: u8 = 6;

    fn parse(b: &[u8]) -> Self {
        Self {
            id: u64::from_le_bytes(b[0..8].try_into().unwrap()),
            // Stored network order (big-endian).
            index: u16::from_be_bytes([b[8], b[9]]),
            kind: b[11],
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Block {
    offset: u64,
    compressed: u32,
    size: u32,
    method: u8,
}

#[derive(Debug, Clone)]
pub struct IoEntry {
    /// Path with the mount point applied, `../../../` stripped, e.g.
    /// `Lyra/Content/Characters/Heroes/Mannequin/Meshes/SK_Mannequin.uasset`.
    pub name: String,
    pub chunk: ChunkId,
    pub size: u64,
}

pub struct IoStore {
    pub path: PathBuf,
    pub version: u8,
    pub encrypted: bool,
    pub mount_point: String,
    pub compression_block_size: u32,
    pub chunks: Vec<(ChunkId, u64, u64)>,
    /// Named files from the directory index, sorted by name.
    pub entries: Vec<IoEntry>,
    blocks: Vec<Block>,
    methods: Vec<String>,
    partition_size: u64,
    partitions: Vec<Arc<dyn ReadAt>>,
    by_chunk: HashMap<ChunkId, usize>,
    key: Option<AesKey>,
}

impl std::fmt::Debug for IoStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IoStore")
            .field("path", &self.path)
            .field("version", &self.version)
            .field("chunks", &self.chunks.len())
            .field("entries", &self.entries.len())
            .finish()
    }
}

fn be40(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |acc, &x| (acc << 8) | x as u64)
}

#[derive(Debug, Clone, Default)]
pub struct ContainerHeader {
    pub imported_packages: HashMap<u64, Vec<u64>>,
}

const CONTAINER_HEADER_SIGNATURE: u32 = 0x496F_436E;

/// Parse an `FIoContainerHeader` (`ChunkId::CONTAINER_HEADER`) chunk to recover
/// `PackageId -> ImportedPackages` dependency lists (CUE4Parse `FIoContainerHeader.cs`).
pub fn parse_container_header(data: &[u8]) -> Option<ContainerHeader> {
    let mut c = Cursor::new(data);
    let sig = c.u32().ok()?;
    if sig != CONTAINER_HEADER_SIGNATURE {
        return None;
    }
    let version = c.i32().ok()?;
    if !(0..=16).contains(&version) {
        return None;
    }
    let _container_id = c.u64().ok()?;
    let mut imported_packages = HashMap::new();
    if version < 2 {
        // Initial (v0) & LocalizedPackages (v1) serialize a u32 PackageCount before PackageIds.
        let _pkg_count = c.u32().ok()?;
        read_pkg_ids_and_entries(&mut c, data, version, &mut imported_packages)?;
    } else {
        read_pkg_ids_and_entries(&mut c, data, version, &mut imported_packages)?;
        if c.pos + 12 <= data.len() {
            let _ = read_pkg_ids_and_entries(&mut c, data, version, &mut imported_packages);
        }
    }
    Some(ContainerHeader { imported_packages })
}

fn read_pkg_ids_and_entries(
    c: &mut Cursor<'_>,
    data: &[u8],
    version: i32,
    out: &mut HashMap<u64, Vec<u64>>,
) -> Option<()> {
    let id_count = c.count(8).ok()?;
    let mut pkg_ids = Vec::with_capacity(id_count);
    for _ in 0..id_count {
        pkg_ids.push(c.u64().ok()?);
    }
    let store_entries_size = c.i32().ok()?;
    if store_entries_size < 0 {
        return None;
    }
    let entries_start = c.pos;
    let entries_end = entries_start.checked_add(store_entries_size as usize)?;
    if entries_end > data.len() {
        return None;
    }
    for pkg_id in pkg_ids {
        if version < 3 {
            // ExportCount (i32) + ExportBundleCount (i32)
            c.bytes(8).ok()?;
        }
        // FFilePackageStoreEntry::ImportedPackages (`TArrayView<FPackageId>`)
        let view_pos = c.pos;
        let num = c.i32().ok()?;
        let rel_off = c.i32().ok()?;
        // ShaderMapHashes (`TArrayView`)
        c.bytes(8).ok()?;
        if num > 0 {
            let count = usize::try_from(num).ok()?;
            let abs = isize::try_from(view_pos)
                .ok()?
                .checked_add(rel_off as isize)?;
            let start = usize::try_from(abs).ok()?;
            let byte_len = count.checked_mul(8)?;
            let slice = data.get(start..start.checked_add(byte_len)?)?;
            let mut deps = Vec::with_capacity(count);
            for chunk in slice.chunks_exact(8) {
                deps.push(u64::from_le_bytes(chunk.try_into().unwrap()));
            }
            out.insert(pkg_id, deps);
        } else {
            out.entry(pkg_id).or_default();
        }
    }
    c.pos = entries_end;
    Some(())
}

impl IoStore {
    /// Opens `Name.utoc` and its `Name.ucas` / `Name_sN.ucas` partitions.
    pub fn open(utoc: &Path, key: Option<AesKey>) -> Result<Self> {
        let toc = std::fs::read(utoc)?;
        let mut partitions: Vec<Arc<dyn ReadAt>> = Vec::new();
        let ucas = utoc.with_extension("ucas");
        if ucas.is_file() {
            partitions.push(Arc::new(FileSource::open(&ucas)?));
            let stem = utoc.file_stem().unwrap_or_default().to_string_lossy();
            for i in 1.. {
                let p = utoc.with_file_name(format!("{stem}_s{i}.ucas"));
                if !p.is_file() {
                    break;
                }
                partitions.push(Arc::new(FileSource::open(&p)?));
            }
        }
        Self::from_parts(utoc.to_path_buf(), &toc, partitions, key)
    }

    pub fn from_parts(
        path: PathBuf,
        toc: &[u8],
        partitions: Vec<Arc<dyn ReadAt>>,
        key: Option<AesKey>,
    ) -> Result<Self> {
        if toc.len() < HEADER_SIZE || &toc[..16] != TOC_MAGIC {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "not a .utoc (missing -==--==--==--==- magic)".into(),
            });
        }
        let mut h = Cursor::new(toc);
        h.bytes(16)?;
        let version = h.u8()?;
        h.bytes(3)?;
        let header_size = h.u32()? as usize;
        let entry_count = h.u32()? as usize;
        let block_count = h.u32()? as usize;
        let block_entry_size = h.u32()?;
        let method_count = h.u32()? as usize;
        let method_len = h.u32()? as usize;
        let compression_block_size = h.u32()?;
        let directory_index_size = h.u32()? as usize;
        let mut partition_count = h.u32()?;
        h.u64()?; // container id
        h.bytes(16)?; // encryption key guid
        let flags = h.u8()?;
        let encryption_method = h.u8()?;
        h.u16()?;
        let perfect_hash_seeds = h.u32()? as usize;
        let mut partition_size = h.u64()?;
        let chunks_without_perfect_hash = h.u32()? as usize;
        if version < VER_PARTITION_SIZE {
            partition_count = 1;
            partition_size = u64::MAX;
        }
        if partition_size == 0 {
            partition_size = u64::MAX;
        }
        if version >= VER_CONTAINER_ENCRYPTION_METHOD && encryption_method & 2 != 0 {
            return Err(ParseError::Unsupported(
                "IoStore AES-CTR encryption (UE 5.6+ containers) is not supported yet".into(),
            ));
        }
        if block_entry_size != 12 {
            return Err(ParseError::InvalidData {
                offset: 36,
                message: format!(
                    "utoc compression block entry size {block_entry_size}, expected 12"
                ),
            });
        }
        let need = entry_count
            .saturating_mul(22)
            .saturating_add(block_count.saturating_mul(12));
        if need > toc.len() {
            return Err(ParseError::InvalidData {
                offset: 24,
                message: format!(
                    "utoc claims {entry_count} chunks and {block_count} blocks; file is too small"
                ),
            });
        }
        let mut c = Cursor::new(toc);
        c.pos = header_size.max(HEADER_SIZE);
        let ids: Vec<ChunkId> = (0..entry_count)
            .map(|_| c.bytes(12).map(ChunkId::parse))
            .collect::<Result<_>>()?;
        let mut chunks = Vec::with_capacity(entry_count);
        for id in &ids {
            let b = c.bytes(10)?;
            chunks.push((*id, be40(&b[0..5]), be40(&b[5..10])));
        }
        let (seeds, overflow) = if version >= VER_PERFECT_HASH_WITH_OVERFLOW {
            (perfect_hash_seeds, chunks_without_perfect_hash)
        } else if version >= VER_PERFECT_HASH {
            (perfect_hash_seeds, 0)
        } else {
            (0, 0)
        };
        c.bytes(seeds * 4)?;
        c.bytes(overflow * 4)?;
        let mut blocks = Vec::with_capacity(block_count);
        for _ in 0..block_count {
            let b = c.bytes(12)?;
            let off_size = u64::from_le_bytes(b[0..8].try_into().unwrap());
            let size_method = u32::from_le_bytes(b[8..12].try_into().unwrap());
            blocks.push(Block {
                offset: off_size & ((1 << 40) - 1),
                compressed: ((off_size >> 40) & 0xFF_FFFF) as u32,
                size: size_method & 0xFF_FFFF,
                method: (size_method >> 24) as u8,
            });
        }
        let mut methods = vec![String::new()];
        for _ in 0..method_count {
            let raw = c.bytes(method_len)?;
            let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
            methods.push(String::from_utf8_lossy(&raw[..end]).into_owned());
        }
        if flags & FLAG_SIGNED != 0 {
            let hash_size = c.u32()? as usize;
            c.bytes(hash_size * 2 + 20 * block_count)?;
        }
        let encrypted = flags & FLAG_ENCRYPTED != 0;
        let mut by_chunk = HashMap::with_capacity(chunks.len());
        for (i, (id, _, _)) in chunks.iter().enumerate() {
            by_chunk.insert(*id, i);
        }
        let mut store = Self {
            path,
            version,
            encrypted,
            mount_point: String::new(),
            compression_block_size,
            chunks,
            entries: Vec::new(),
            blocks,
            methods,
            partition_size,
            partitions,
            by_chunk,
            key,
        };
        let _ = partition_count;
        if version >= VER_DIRECTORY_INDEX && flags & FLAG_INDEXED != 0 && directory_index_size > 0 {
            let mut index = c.bytes(directory_index_size)?.to_vec();
            if encrypted {
                let k = store
                    .key
                    .as_ref()
                    .ok_or_else(|| key_required("this .utoc directory index"))?;
                let n = index.len() - index.len() % 16;
                k.decrypt(&mut index[..n]);
            }
            store.read_directory_index(&index)?;
        }
        Ok(store)
    }

    fn read_directory_index(&mut self, index: &[u8]) -> Result<()> {
        let mut c = Cursor::new(index);
        let mount = c.fstring().map_err(|_| ParseError::InvalidData {
            offset: 0,
            message: if self.encrypted {
                "utoc directory index did not decrypt: wrong AES key".into()
            } else {
                "utoc directory index mount point is unreadable".into()
            },
        })?;
        let dir_count = c.count(16)?;
        let mut dirs = Vec::with_capacity(dir_count);
        for _ in 0..dir_count {
            dirs.push([c.u32()?, c.u32()?, c.u32()?, c.u32()?]);
        }
        let file_count = c.count(12)?;
        let mut files = Vec::with_capacity(file_count);
        for _ in 0..file_count {
            files.push([c.u32()?, c.u32()?, c.u32()?]);
        }
        let string_count = c.count(4)?;
        let mut strings = Vec::with_capacity(string_count);
        for _ in 0..string_count {
            strings.push(c.fstring()?);
        }
        let mount = super::clean_mount_prefix(&mount);
        let mount = if mount.is_empty() || mount.ends_with('/') {
            mount
        } else {
            format!("{mount}/")
        };
        self.mount_point = mount.clone();
        const NONE: u32 = u32::MAX;
        let name = |i: u32| strings.get(i as usize).map(String::as_str).unwrap_or("");
        // Iterative walk: (directory index, path so far).
        let mut stack = vec![(0u32, mount)];
        let mut guard = 0usize;
        while let Some((d, prefix)) = stack.pop() {
            let Some(dir) = dirs.get(d as usize) else {
                continue;
            };
            guard += 1;
            if guard > dirs.len() + 1 {
                break; // cycle in a corrupt index
            }
            let mut f = dir[3];
            let mut steps = 0;
            while f != NONE && steps <= files.len() {
                let Some(file) = files.get(f as usize) else {
                    break;
                };
                let toc_index = file[2] as usize;
                if let Some(&(chunk, _, size)) = self.chunks.get(toc_index) {
                    if let Some(safe) =
                        super::sanitize_archive_path(&format!("{prefix}{}", name(file[0])))
                    {
                        self.entries.push(IoEntry {
                            name: safe,
                            chunk,
                            size,
                        });
                    }
                }
                f = file[1];
                steps += 1;
            }
            let mut child = dir[1];
            let mut steps = 0;
            while child != NONE && steps <= dirs.len() {
                let Some(cd) = dirs.get(child as usize) else {
                    break;
                };
                stack.push((child, format!("{prefix}{}/", name(cd[0]))));
                child = cd[2];
                steps += 1;
            }
        }
        self.entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(())
    }

    pub fn find(&self, name: &str) -> Option<&IoEntry> {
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
    }

    pub fn has_chunk(&self, id: &ChunkId) -> bool {
        self.by_chunk.contains_key(id)
    }

    /// Reads one whole chunk (decrypting and decompressing its blocks).
    pub fn read_chunk(&self, id: &ChunkId) -> Result<Vec<u8>> {
        let &i = self.by_chunk.get(id).ok_or_else(|| {
            ParseError::Unsupported(format!(
                "chunk {:016x}:{}:{} is not in {}",
                id.id,
                id.index,
                id.kind,
                self.path.display()
            ))
        })?;
        let (_, offset, length) = self.chunks[i];
        self.read_range(offset, length)
    }

    pub fn read(&self, name: &str) -> Result<Vec<u8>> {
        let e = self
            .find(name)
            .ok_or_else(|| ParseError::Unsupported(format!("utoc has no entry {name}")))?;
        self.read_chunk(&e.chunk)
    }

    /// Reads and parses this container's `CONTAINER_HEADER` chunk when present.
    pub fn container_header(&self) -> Option<ContainerHeader> {
        let id = self
            .chunks
            .iter()
            .map(|(id, _, _)| *id)
            .find(|id| id.kind == ChunkId::CONTAINER_HEADER)?;
        let bytes = self.read_chunk(&id).ok()?;
        parse_container_header(&bytes)
    }

    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>> {
        const MAX_IO_ALLOC: usize = 64 * 1024 * 1024;
        let bs = self.compression_block_size.max(1) as u64;
        if length == 0 {
            return Ok(Vec::new());
        }
        let end = offset
            .checked_add(length - 1)
            .ok_or_else(|| ParseError::InvalidData {
                offset,
                message: "iostore read range overflow".into(),
            })?;
        let mut out = Vec::with_capacity((length as usize).min(MAX_IO_ALLOC));
        let first = (offset / bs) as usize;
        let last = (end / bs) as usize;
        let mut skip = (offset % bs) as usize;
        for bi in first..=last {
            let b = *self.blocks.get(bi).ok_or(ParseError::IndexOutOfRange {
                offset,
                index: bi as i64,
                len: self.blocks.len(),
            })?;
            let raw_len = if self.encrypted {
                align16(b.compressed as u64).ok_or_else(|| ParseError::InvalidData {
                    offset: b.offset,
                    message: "iostore compressed block size overflow".into(),
                })?
            } else {
                b.compressed as u64
            };
            let part = (b.offset / self.partition_size) as usize;
            let part_off = b.offset % self.partition_size;
            let src = self.partitions.get(part).ok_or_else(|| {
                ParseError::Unsupported(format!(
                    "{} needs .ucas partition {part}, which is missing",
                    self.path.display()
                ))
            })?;
            let mut raw = src.read_at(part_off, raw_len as usize)?;
            if self.encrypted {
                let k = self
                    .key
                    .as_ref()
                    .ok_or_else(|| key_required(&self.path.display().to_string()))?;
                k.decrypt(&mut raw);
            }
            raw.truncate(b.compressed as usize);
            let method = self.methods.get(b.method as usize).map(String::as_str);
            let data = match method {
                Some("") | None if b.method == 0 => raw,
                Some(m) => decompress_named(m, &raw, b.size as usize)?,
                None => {
                    return Err(ParseError::InvalidData {
                        offset: b.offset,
                        message: format!("block uses unknown compression slot {}", b.method),
                    })
                }
            };
            let available = data.len().saturating_sub(skip);
            let want = (length as usize).saturating_sub(out.len()).min(available);
            if want > 0 {
                out.extend_from_slice(&data[skip..skip + want]);
            }
            skip = 0;
        }
        if (out.len() as u64) < length {
            return Err(ParseError::UnexpectedEof {
                offset,
                needed: length as usize,
                available: out.len(),
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_utoc() {
        assert!(IoStore::from_parts("x.utoc".into(), &[0u8; 200], vec![], None).is_err());
    }

    #[test]
    fn decodes_big_endian_40_bit_offsets() {
        assert_eq!(be40(&[0, 0, 0, 1, 0]), 256);
        assert_eq!(be40(&[1, 0, 0, 0, 0]), 1 << 32);
    }

    #[test]
    fn parses_v0_and_v3_container_headers() {
        for version in [0i32, 3] {
            let mut d = Vec::new();
            d.extend(CONTAINER_HEADER_SIGNATURE.to_le_bytes());
            d.extend(version.to_le_bytes());
            d.extend(0xAABB_u64.to_le_bytes()); // ContainerId
            if version < 2 {
                d.extend(1u32.to_le_bytes()); // PackageCount (v0/v1 only)
            }
            d.extend(1i32.to_le_bytes()); // 1 PackageId
            d.extend(0x1111_2222_3333_4444_u64.to_le_bytes());

            let entry_size = if version < 3 { 24 } else { 16 };
            let deps_payload_size = 16usize; // 2 imported u64 package ids
            let store_entries_size = (entry_size + deps_payload_size) as i32;
            d.extend(store_entries_size.to_le_bytes());
            if version < 3 {
                d.extend(0i32.to_le_bytes()); // ExportCount
                d.extend(0i32.to_le_bytes()); // ExportBundleCount
            }
            // CArrayView { num = 2, offset_from_here = 16 (skips this 8B view + 8B shader view) }
            d.extend(2i32.to_le_bytes());
            d.extend(16i32.to_le_bytes());
            d.extend(0u64.to_le_bytes()); // ShaderMapHashes empty CArrayView
            d.extend(0xAAAA_u64.to_le_bytes());
            d.extend(0xBBBB_u64.to_le_bytes());

            let hdr = parse_container_header(&d).expect("valid header");
            assert_eq!(
                hdr.imported_packages.get(&0x1111_2222_3333_4444),
                Some(&vec![0xAAAA_u64, 0xBBBB_u64])
            );
        }
        assert!(parse_container_header(&[0u8; 32]).is_none());
    }
}
