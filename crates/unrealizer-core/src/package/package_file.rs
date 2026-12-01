//! Top-level `Package`: header + name/import/export tables tied together.

use std::path::{Path, PathBuf};

use crate::binary::{BinaryReader, Endianness};
use crate::compression::{self, CompressionCodec};
use crate::error::{ParseError, Result};
use crate::package::export_table::{read_export_table, ExportEntry};
use crate::package::header::{
    CompressedChunk, EngineGeneration, PackageHeader, PKG_STORE_COMPRESSED,
};
use crate::package::import_table::{read_import_table, ImportEntry};
use crate::package::name_table::{read_name_table, NameTableEntry};

/// Upper bound on total decompressed size for a `PKG_StoreCompressed` UE3 package (512 MiB).
const MAX_DECOMPRESSED_PACKAGE_SIZE: usize = 512 << 20;

#[derive(Debug, Clone)]
pub struct Package {
    pub header: PackageHeader,
    pub names: Vec<NameTableEntry>,
    pub imports: Vec<ImportEntry>,
    pub exports: Vec<ExportEntry>,
    /// True when the package tag was byte-swapped, i.e. a big-endian
    /// (console-cooked) UE3 package.
    pub reverse_bytes: bool,
    /// Directory containing the on-disk package (populated by [`Package::open`]),
    /// used to locate companion UE3 `.tfc` texture caches.
    pub source_dir: Option<PathBuf>,
}

impl Package {
    /// Parses a package from an already-flat in-memory byte buffer.
    ///
    /// For UE4/5 packages split into `.uasset` + `.uexp`, pass the two
    /// files concatenated. For UE3 packages stored with `PKG_StoreCompressed`,
    /// prefer [`Package::open`] / [`Package::read_bytes`] (or call
    /// [`Package::decompress_if_compressed`] first).
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = BinaryReader::new(data);
        let header = PackageHeader::parse(&mut r)?;
        let names = read_name_table(&mut r, &header)?;
        let imports = read_import_table(&mut r, &header, &names)?;
        let exports = read_export_table(&mut r, &header, &names)?;
        let reverse_bytes = r.endianness() == Endianness::Big;

        Ok(Package {
            header,
            names,
            imports,
            exports,
            reverse_bytes,
            source_dir: None,
        })
    }

    /// Parses a package whose name, import, and export tables immediately
    /// follow the summary header in sequence (ignoring the header's saved PC
    /// file offsets), as stored inside console `.lin` and `.dat` linear-load
    /// streams. Returns `(package, bytes_consumed)`.
    pub fn parse_sequential(data: &[u8]) -> Result<(Self, usize)> {
        let mut r = BinaryReader::new(data);
        let mut header = PackageHeader::parse(&mut r)?;
        header.name_offset = i32::try_from(r.position()).map_err(|_| ParseError::InvalidData {
            offset: r.position(),
            message: "sequential name_offset overflows i32".into(),
        })?;
        let names = read_name_table(&mut r, &header)?;
        header.import_offset =
            i32::try_from(r.position()).map_err(|_| ParseError::InvalidData {
                offset: r.position(),
                message: "sequential import_offset overflows i32".into(),
            })?;
        let imports = read_import_table(&mut r, &header, &names)?;
        header.export_offset =
            i32::try_from(r.position()).map_err(|_| ParseError::InvalidData {
                offset: r.position(),
                message: "sequential export_offset overflows i32".into(),
            })?;
        let exports = read_export_table(&mut r, &header, &names)?;
        let reverse_bytes = r.endianness() == Endianness::Big;
        let consumed = r.position() as usize;

        Ok((
            Package {
                header,
                names,
                imports,
                exports,
                reverse_bytes,
                source_dir: None,
            },
            consumed,
        ))
    }

    /// Opens a package from disk: [`Package::read_bytes`] then
    /// [`Package::parse`].
    pub fn open(path: &Path) -> std::io::Result<(Self, Vec<u8>)> {
        let data = Self::read_bytes(path)?;
        let mut package = Self::parse(&data).map_err(std::io::Error::other)?;
        package.source_dir = path.parent().map(|p| {
            if p.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                p.to_path_buf()
            }
        });
        Ok((package, data))
    }

    /// True when this package is cooked for UT3 Xbox 360 (`v514`,
    /// `licensee_version == 0`, big-endian).
    pub fn is_ut3_xbox360(&self) -> bool {
        self.reverse_bytes && self.header.version == 514 && self.header.licensee_version == 0
    }

    /// Reads a package's bytes from disk. If `path` has a UE4/5-style
    /// companion `.uexp` file (same stem, `.uexp` extension) sitting next to
    /// it, the two are concatenated, matching the format's own offset
    /// convention. A UT2004 `.uz2` redirect file is decompressed first, so it
    /// opens like the package it holds.
    pub fn read_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
        let mut data = std::fs::read(path)?;
        if crate::compression::uz2::is_uz2_path(path) {
            data = crate::compression::uz2::decompress(&data).map_err(std::io::Error::other)?;
        }

        let uexp_path = path.with_extension("uexp");
        if uexp_path != path && uexp_path.is_file() {
            let uexp = std::fs::read(&uexp_path)?;
            data.extend_from_slice(&uexp);
        }
        Self::decompress_if_compressed(data).map_err(std::io::Error::other)
    }

    /// Reconstructs a flat, uncompressed UE3 package buffer when `data` is
    /// stored with `PKG_StoreCompressed` and non-empty `compressed_chunks`.
    /// Uncompressed or non-UE3 packages are returned unchanged without copying.
    pub fn decompress_if_compressed(data: Vec<u8>) -> Result<Vec<u8>> {
        let mut r = BinaryReader::new(&data);
        let Ok((header, patch)) = PackageHeader::parse_with_offsets(&mut r) else {
            return Ok(data);
        };
        let endianness = r.endianness();
        if header.generation != EngineGeneration::Ue3
            || (header.package_flags & PKG_STORE_COMPRESSED == 0)
            || header.compressed_chunks.is_empty()
        {
            return Ok(data);
        }

        let comp_flags = header.compression_flags.unwrap_or(0);
        let codec = CompressionCodec::from_flags(comp_flags);
        if codec == CompressionCodec::None && comp_flags != 0 {
            return Err(ParseError::UnsupportedCompression {
                codec: "unknown UE3 compression flag",
            });
        }

        let mut max_end = 0usize;
        let mut prefix_end = data.len();
        for chunk in &header.compressed_chunks {
            if chunk.uncompressed_offset < 0
                || chunk.uncompressed_size < 0
                || chunk.compressed_offset < 0
                || chunk.compressed_size < 0
            {
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: "negative offset or size in UE3 compressed chunk table".into(),
                });
            }
            let uo = chunk.uncompressed_offset as usize;
            let us = chunk.uncompressed_size as usize;
            let end = uo.checked_add(us).ok_or(ParseError::InvalidData {
                offset: 0,
                message: "UE3 compressed chunk uncompressed range overflows".into(),
            })?;
            max_end = max_end.max(end);
            prefix_end = prefix_end.min(uo);
        }
        if max_end > MAX_DECOMPRESSED_PACKAGE_SIZE {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: format!("UE3 decompressed package size {max_end} exceeds 512 MiB cap"),
            });
        }

        let mut out = vec![0u8; max_end];
        let copy_len = prefix_end.min(data.len()).min(out.len());
        out[..copy_len].copy_from_slice(&data[..copy_len]);

        for chunk in &header.compressed_chunks {
            let co = chunk.compressed_offset as usize;
            let cs = chunk.compressed_size as usize;
            let ce = co.checked_add(cs).ok_or(ParseError::InvalidData {
                offset: co as u64,
                message: "UE3 compressed chunk range overflows".into(),
            })?;
            let compressed = data.get(co..ce).ok_or(ParseError::UnexpectedEof {
                offset: co as u64,
                needed: cs,
                available: data.len().saturating_sub(co),
            })?;
            let us = chunk.uncompressed_size as usize;
            let decoded = compression::decompress_ue3_chunk(compressed, us, codec, endianness)?;
            if decoded.len() != us {
                return Err(ParseError::InvalidData {
                    offset: co as u64,
                    message: format!(
                        "UE3 compressed chunk decoded to {} bytes, header expected {us}",
                        decoded.len()
                    ),
                });
            }
            let uo = chunk.uncompressed_offset as usize;
            out[uo..uo + us].copy_from_slice(&decoded);
        }

        // Patch the header flags after all chunks have been written so a
        // chunk covering the prefix region cannot overwrite them.
        let write_u32 = |buf: &mut [u8], off: usize, val: u32| {
            if off + 4 <= buf.len() {
                let bytes = match endianness {
                    Endianness::Little => val.to_le_bytes(),
                    Endianness::Big => val.to_be_bytes(),
                };
                buf[off..off + 4].copy_from_slice(&bytes);
            }
        };
        write_u32(
            &mut out,
            patch.package_flags_offset,
            header.package_flags & !PKG_STORE_COMPRESSED,
        );
        if let Some(off) = patch.compression_flags_offset {
            write_u32(&mut out, off, 0);
        }
        if let Some(off) = patch.compressed_chunk_count_offset {
            write_u32(&mut out, off, 0);
        }

        Ok(out)
    }

    /// Find an export entry by object name (case-insensitive).
    pub fn export_by_name(&self, name: &str) -> Option<&ExportEntry> {
        self.exports
            .iter()
            .find(|e| e.object_name.eq_ignore_ascii_case(name))
    }

    /// Read a texture export by name, dispatching to the per-engine reader.
    ///
    /// This is the public entry point the convert path uses. It resolves the
    /// export by name, then calls the generation-aware `assets::read_texture`
    /// with the raw package bytes.
    pub fn texture_by_name(&self, name: &str, raw: &[u8]) -> Result<crate::ir::texture::IrTexture> {
        let idx = self
            .exports
            .iter()
            .position(|e| e.object_name.eq_ignore_ascii_case(name))
            .ok_or_else(|| crate::error::ParseError::MissingExport { name: name.into() })?;
        crate::assets::read_texture(raw, self, idx)
    }

    /// Read a material export by name.
    ///
    /// Not implemented yet: material readers for UE1-UE5 do not exist in this
    /// commit. Once they do, this becomes the public entry point the convert
    /// path uses.
    pub fn material_by_name(
        &self,
        _name: &str,
        _raw: &[u8],
    ) -> Result<crate::ir::material::IrMaterial> {
        Err(crate::error::ParseError::NotImplemented {
            offset: 0,
            message: "material reading is not implemented yet".into(),
        })
    }

    /// Decompresses one entry from the package's UE3 compressed-chunk
    /// table against the raw file bytes it was read from. See the codec
    /// notes in `compression/mod.rs`, particularly for LZX.
    pub fn decompress_chunk(&self, chunk: &CompressedChunk, file_data: &[u8]) -> Result<Vec<u8>> {
        let codec = CompressionCodec::from_flags(self.header.compression_flags.unwrap_or(0));
        let start =
            usize::try_from(chunk.compressed_offset).map_err(|_| ParseError::InvalidData {
                offset: 0,
                message: format!(
                    "negative compressed chunk offset {}",
                    chunk.compressed_offset
                ),
            })?;
        let size = usize::try_from(chunk.compressed_size).map_err(|_| ParseError::InvalidData {
            offset: start as u64,
            message: format!("negative compressed chunk size {}", chunk.compressed_size),
        })?;
        let end = start.checked_add(size).ok_or(ParseError::InvalidData {
            offset: start as u64,
            message: "compressed chunk range overflows".into(),
        })?;
        let bytes = file_data.get(start..end).ok_or(ParseError::UnexpectedEof {
            offset: start as u64,
            needed: size,
            available: file_data.len().saturating_sub(start),
        })?;
        compression::decompress(codec, bytes, chunk.uncompressed_size.max(0) as usize)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::compact_index::write_compact_index;
    use crate::package::header::PACKAGE_FILE_TAG;
    use crate::package::primitives::write_fstring_compact;

    pub fn build_minimal_ue1_package() -> Vec<u8> {
        // Header (UE1 v68: no folder name; GUID + generation count tail)
        let mut w = BinaryWriter::new();
        w.write_u32(PACKAGE_FILE_TAG);
        w.write_u16(68); // version -> UE1
        w.write_u16(0); // licensee
        w.write_u32(0); // package flags
        w.write_i32(2); // name count
        let name_offset_pos = w.position();
        w.write_i32(0); // name offset (patched)
        w.write_i32(1); // export count
        let export_offset_pos = w.position();
        w.write_i32(0); // export offset (patched)
        w.write_i32(1); // import count
        let import_offset_pos = w.position();
        w.write_i32(0); // import offset (patched)

        // v>=68 tail: GUID + generation count (0).
        w.write_u32(0);
        w.write_u32(0);
        w.write_u32(0);
        w.write_u32(0);
        w.write_i32(0);

        let name_offset = w.position();
        write_fstring_compact(&mut w, "Core");
        w.write_u32(0);
        write_fstring_compact(&mut w, "MyThing");
        w.write_u32(0);

        let import_offset = w.position();
        write_compact_index(&mut w, 0); // class_package -> "Core"
        write_compact_index(&mut w, 0); // class_name -> "Core"
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
        write_compact_index(&mut w, 0); // object_name -> "Core"

        let export_offset = w.position();
        write_compact_index(&mut w, -1); // class -> import 0
        write_compact_index(&mut w, 0); // super
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
        write_compact_index(&mut w, 1); // object_name -> "MyThing"
        w.write_u32(0); // flags
        write_compact_index(&mut w, 0); // serial size

        w.patch_bytes(name_offset_pos, &(name_offset as i32).to_le_bytes());
        w.patch_bytes(export_offset_pos, &(export_offset as i32).to_le_bytes());
        w.patch_bytes(import_offset_pos, &(import_offset as i32).to_le_bytes());

        w.into_bytes()
    }

    #[test]
    fn parses_end_to_end_ue1_package() {
        let bytes = build_minimal_ue1_package();
        let package = Package::parse(&bytes).unwrap();
        assert_eq!(package.names.len(), 2);
        assert_eq!(package.imports.len(), 1);
        assert_eq!(package.exports.len(), 1);
        assert_eq!(package.exports[0].object_name, "MyThing");
        assert_eq!(package.imports[0].object_name, "Core");
    }

    #[test]
    fn truncated_package_returns_error_not_panic() {
        let mut bytes = build_minimal_ue1_package();
        bytes.truncate(bytes.len() / 2);
        assert!(Package::parse(&bytes).is_err());
    }

    #[test]
    fn decompress_if_compressed_round_trips_le_and_be_ue3_packages() {
        use crate::package::header::PACKAGE_FILE_TAG;
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        for big_endian in [false, true] {
            let enc_u32 = |v: u32| -> [u8; 4] {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let enc_i32 = |v: i32| -> [u8; 4] {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };
            let enc_u64 = |v: u64| -> [u8; 8] {
                if big_endian {
                    v.to_be_bytes()
                } else {
                    v.to_le_bytes()
                }
            };

            // Build an uncompressed UE3 body starting at NameOffset: 1 name ("Core", u64 flags = 0).
            let mut body = Vec::new();
            body.extend_from_slice(&enc_i32(5)); // "Core\0" FString length
            body.extend_from_slice(b"Core\0");
            body.extend_from_slice(&enc_u64(0)); // 64-bit name flags

            let mut zw = ZlibEncoder::new(Vec::new(), Compression::fast());
            zw.write_all(&body).unwrap();
            let zbytes = zw.finish().unwrap();

            // Wrap in FCompressedChunkHeader
            let mut chunk_blob = Vec::new();
            chunk_blob.extend_from_slice(&enc_u32(PACKAGE_FILE_TAG));
            chunk_blob.extend_from_slice(&enc_i32(65536));
            chunk_blob.extend_from_slice(&enc_i32(zbytes.len() as i32));
            chunk_blob.extend_from_slice(&enc_i32(body.len() as i32));
            chunk_blob.extend_from_slice(&enc_i32(zbytes.len() as i32));
            chunk_blob.extend_from_slice(&enc_i32(body.len() as i32));
            chunk_blob.extend_from_slice(&zbytes);

            let mut hdr = Vec::new();
            hdr.extend_from_slice(&enc_u32(PACKAGE_FILE_TAG));
            hdr.extend_from_slice(&enc_u32(512)); // ver=512, lic=0
            let tot_pos = hdr.len();
            hdr.extend_from_slice(&enc_i32(0)); // total_header_size placeholder
            hdr.extend_from_slice(&enc_i32(0)); // folder_name ""
            hdr.extend_from_slice(&enc_u32(PKG_STORE_COMPRESSED | 0x0008_0000));
            hdr.extend_from_slice(&enc_i32(1)); // name_count
            let name_off_pos = hdr.len();
            hdr.extend_from_slice(&enc_i32(0)); // name_offset
            hdr.extend_from_slice(&enc_i32(0)); // export_count
            let exp_off_pos = hdr.len();
            hdr.extend_from_slice(&enc_i32(0)); // export_offset
            hdr.extend_from_slice(&enc_i32(0)); // import_count
            let imp_off_pos = hdr.len();
            hdr.extend_from_slice(&enc_i32(0)); // import_offset
            let dep_off_pos = hdr.len();
            hdr.extend_from_slice(&enc_i32(0)); // depends_offset
            hdr.extend_from_slice(&[0u8; 16]); // guid
            hdr.extend_from_slice(&enc_i32(1)); // generation_count
            hdr.extend_from_slice(&enc_i32(0));
            hdr.extend_from_slice(&enc_i32(1));
            hdr.extend_from_slice(&enc_i32(0));
            hdr.extend_from_slice(&enc_i32(3518));
            hdr.extend_from_slice(&enc_i32(57));
            hdr.extend_from_slice(&enc_u32(1)); // COMPRESS_ZLIB
            hdr.extend_from_slice(&enc_i32(1)); // chunk_count
            let prefix_len = hdr.len() + 16;
            hdr.extend_from_slice(&enc_i32(prefix_len as i32)); // uncompressed_offset
            hdr.extend_from_slice(&enc_i32(body.len() as i32)); // uncompressed_size
            hdr.extend_from_slice(&enc_i32(prefix_len as i32)); // compressed_offset
            hdr.extend_from_slice(&enc_i32(chunk_blob.len() as i32)); // compressed_size

            let end_off = (prefix_len + body.len()) as i32;
            hdr[tot_pos..tot_pos + 4].copy_from_slice(&enc_i32(prefix_len as i32));
            hdr[name_off_pos..name_off_pos + 4].copy_from_slice(&enc_i32(prefix_len as i32));
            hdr[exp_off_pos..exp_off_pos + 4].copy_from_slice(&enc_i32(end_off));
            hdr[imp_off_pos..imp_off_pos + 4].copy_from_slice(&enc_i32(end_off));
            hdr[dep_off_pos..dep_off_pos + 4].copy_from_slice(&enc_i32(end_off));
            hdr.extend_from_slice(&chunk_blob);

            let uncompressed = Package::decompress_if_compressed(hdr).unwrap();
            let parsed = Package::parse(&uncompressed).unwrap();
            assert_eq!(parsed.reverse_bytes, big_endian);
            assert_eq!(parsed.header.version, 512);
            assert_eq!(parsed.names.len(), 1);
            assert_eq!(parsed.names[0].name, "Core");
            assert_eq!(parsed.header.compressed_chunks.len(), 0);
        }
    }
}
