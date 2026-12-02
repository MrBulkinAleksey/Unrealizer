//! `FPackageFileSummary` parsing: the fixed/semi-fixed header block at the
//! start of every package, gated by engine generation.
//!
//! Field layout is derived from the public, widely-reproduced Unreal package
//! format documentation and from UEViewer (UE1-3) / CUE4Parse (UE4-5) — see
//! `_config/prior-art.md`. The UE1-3 layout has been stable for two decades
//! and is implemented with high confidence. The UE4/5 summary is read field
//! by field with the exact version gates listed in
//! `stages/01-foundation/references/ue4-ue5-package-layout.md`, verified
//! against the real UE 5.7 editor samples in `test-assets/ue5/` (the summary
//! ends exactly at `NameOffset`). No parse path here panics: counts are
//! bounded and a corrupt summary produces a clean `ParseError`.

use crate::binary::{BinaryReader, Endianness};
use crate::error::{ParseError, Result};
use crate::package::primitives::{read_fstring_fixed, FGuid};

/// Magic value at the start of every package file, in both classic and
/// UE4/5 formats. A file whose first four bytes byte-swap to this value is
/// a big-endian (console-cooked) UE3 package.
pub const PACKAGE_FILE_TAG: u32 = 0x9E2A_83C1;

/// UE1 (`60..=99`), UE2 (`100..=240`) and UE3 (`241..`) boundaries follow
/// `_config/format-versions.md`. UE4/5 are detected separately via a
/// negative `LegacyFileVersion` rather than a positive package version.
const UE2_VERSION_START: i32 = 100;
const UE3_VERSION_START: i32 = 241;

/// UEViewer: `DependsOffset` was added at package version 415.
const VERSION_ADDED_DEPENDS_OFFSET: i32 = 415;
/// UEViewer `UnPackage3.cpp`: `HeadersSize` at version 249, `PackageGroup` at 269.
const VERSION_ADDED_HEADERS_SIZE: i32 = 249;
const VERSION_ADDED_PACKAGE_GROUP: i32 = 269;

/// `PKG_FilterEditorOnly`: set on cooked packages. When clear, the package is
/// an editor save and carries the editor-only summary/import fields.
pub(crate) const PKG_FILTER_EDITOR_ONLY: u32 = 0x8000_0000;
/// `PKG_UnversionedProperties`: exports omit the script-serialization offsets.
pub(crate) const PKG_UNVERSIONED_PROPERTIES: u32 = 0x2000;
/// `PKG_StoreCompressed`: UE3 package body chunks are compressed on disk and
/// listed in `compressed_chunks`.
pub(crate) const PKG_STORE_COMPRESSED: u32 = 0x0200_0000;

// UE4/UE5 object-version gates (`ue4-ue5-package-layout.md`, "Version gates").
pub(crate) const VER_UE4_NAME_HASHES_SERIALIZED: i32 = 504;
pub(crate) const VER_UE4_ENGINE_VERSION_OBJECT: i32 = 336;
pub(crate) const VER_UE4_LOAD_FOR_EDITOR_GAME: i32 = 365;
pub(crate) const VER_UE4_ADD_STRING_ASSET_REFERENCES_MAP: i32 = 384;
pub(crate) const VER_UE4_PACKAGE_SUMMARY_HAS_COMPATIBLE_ENGINE_VERSION: i32 = 444;
pub(crate) const VER_UE4_SERIALIZE_TEXT_IN_PACKAGES: i32 = 459;
pub(crate) const VER_UE4_COOKED_ASSETS_IN_EDITOR_SUPPORT: i32 = 485;
pub(crate) const VER_UE4_PRELOAD_DEPENDENCIES_IN_COOKED_EXPORTS: i32 = 507;
pub(crate) const VER_UE4_TEMPLATE_INDEX_IN_COOKED_EXPORTS: i32 = 508;
pub(crate) const VER_UE4_ADDED_SEARCHABLE_NAMES: i32 = 510;
pub(crate) const VER_UE4_64BIT_EXPORTMAP_SERIALSIZES: i32 = 511;
pub(crate) const VER_UE4_ADDED_PACKAGE_SUMMARY_LOCALIZATION_ID: i32 = 516;
pub(crate) const VER_UE4_ADDED_PACKAGE_OWNER: i32 = 518;
pub(crate) const VER_UE4_NON_OUTER_PACKAGE_IMPORT: i32 = 520;
pub(crate) const VER_UE5_NAMES_REFERENCED_FROM_EXPORT_DATA: i32 = 1001;
pub(crate) const VER_UE5_PAYLOAD_TOC: i32 = 1002;
pub(crate) const VER_UE5_OPTIONAL_RESOURCES: i32 = 1003;
pub(crate) const VER_UE5_REMOVE_OBJECT_EXPORT_PACKAGE_GUID: i32 = 1005;
pub(crate) const VER_UE5_TRACK_OBJECT_EXPORT_IS_INHERITED: i32 = 1006;
pub(crate) const VER_UE5_ADD_SOFTOBJECTPATH_LIST: i32 = 1008;
pub(crate) const VER_UE5_DATA_RESOURCES: i32 = 1009;
pub(crate) const VER_UE5_SCRIPT_SERIALIZATION_OFFSET: i32 = 1010;
pub(crate) const VER_UE5_METADATA_SERIALIZATION_OFFSET: i32 = 1014;
pub(crate) const VER_UE5_VERSE_CELLS: i32 = 1015;
pub(crate) const VER_UE5_PACKAGE_SAVED_HASH: i32 = 1016;
pub(crate) const VER_UE5_IMPORT_TYPE_HIERARCHIES: i32 = 1018;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineGeneration {
    Ue1,
    Ue2,
    Ue3,
    Ue4,
    Ue5,
}

impl std::fmt::Display for EngineGeneration {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            EngineGeneration::Ue1 => "UE1",
            EngineGeneration::Ue2 => "UE2",
            EngineGeneration::Ue3 => "UE3",
            EngineGeneration::Ue4 => "UE4",
            EngineGeneration::Ue5 => "UE5",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PackageGeneration {
    pub export_count: i32,
    pub name_count: i32,
    pub net_object_count: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CompressedChunk {
    pub uncompressed_offset: i32,
    pub uncompressed_size: i32,
    pub compressed_offset: i32,
    pub compressed_size: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomVersion {
    pub key: FGuid,
    pub version: i32,
}

#[derive(Debug, Clone)]
pub struct PackageHeader {
    pub tag: u32,
    pub generation: EngineGeneration,
    /// UE1-3: package version. UE4/5: `FileVersionUE4` (or the UE5 file
    /// version once `FileVersionUE5 != 0`).
    pub version: i32,
    pub licensee_version: i32,
    /// 0 for UE1-3. Negative for UE4/5 (`LegacyFileVersion`).
    pub legacy_file_version: i32,
    /// UE4/5 `FileVersionUE4`; 0 for UE1-3.
    pub file_version_ue4: i32,
    /// UE5 `FileVersionUE5`; 0 for UE1-4.
    pub file_version_ue5: i32,
    /// UE4/5 `TotalHeaderSize` (summary + tables); 0 for UE1-3.
    pub total_header_size: i32,
    pub custom_versions: Vec<CustomVersion>,
    pub folder_name: String,
    pub package_flags: u32,
    pub name_count: i32,
    pub name_offset: i32,
    pub export_count: i32,
    pub export_offset: i32,
    pub import_count: i32,
    pub import_offset: i32,
    pub depends_offset: Option<i32>,
    pub guid: Option<FGuid>,
    pub generations: Vec<PackageGeneration>,
    pub engine_version: Option<i32>,
    pub cooker_version: Option<i32>,
    pub compression_flags: Option<u32>,
    pub compressed_chunks: Vec<CompressedChunk>,
    /// UE4/5 `BulkDataStartOffset`: inline bulk payload offsets
    /// (`BULKDATA_PayloadAtEndOfFile`) are relative to this. 0 for UE1-3.
    pub bulk_data_start_offset: i64,
    /// UE4/5 package saved without engine versions (cooked `-unversioned`);
    /// the versions above then come from `ue_version::default_version`.
    pub unversioned: bool,
    /// UE5.1+ `SoftObjectPathsCount`: when non-zero, soft object
    /// properties are indices into the package's soft path list.
    pub soft_object_path_count: i32,
}

/// Byte offsets of the three summary fields patched when decompressing a
/// `PKG_StoreCompressed` UE3 package back into a flat uncompressed buffer.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HeaderPatchOffsets {
    pub package_flags_offset: usize,
    pub compression_flags_offset: Option<usize>,
    pub compressed_chunk_count_offset: Option<usize>,
}

impl PackageHeader {
    /// Engine release for version-dependent asset layouts (UE4/5 only).
    pub fn ue_version(&self) -> super::ue_version::UeVersion {
        if self.unversioned {
            if let Some(v) = super::ue_version::default_version() {
                return v;
            }
        }
        super::ue_version::UeVersion::from_file_versions(
            self.file_version_ue4,
            self.file_version_ue5,
        )
    }
}

impl PackageHeader {
    /// Unreal Championship 2 (Xbox, package versions 145-151, licensee 0/1)
    /// dropped the compact index: table counts, FName indices and FString
    /// lengths are plain int32 (UEViewer `GameUsesFCompactIndex`, GAME_UE2X).
    pub fn uses_int32_indices(&self) -> bool {
        self.generation == EngineGeneration::Ue2
            && (145..=151).contains(&self.version)
            && self.licensee_version <= 1
    }

    /// Unreal Championship 2 (UE2X, package versions 135-151, licensee 0/1).
    /// Early UC2 builds (e.g. v140) still use compact indices in package tables
    /// (`uses_int32_indices` begins at v145), but already write the UE2X
    /// StaticMesh quantization header (>= 135 / >= 137) and strip indices.
    pub fn is_uc2(&self) -> bool {
        self.generation == EngineGeneration::Ue2
            && (135..=151).contains(&self.version)
            && self.licensee_version <= 1
    }

    /// UC2 from version 150 stores the import/export `PackageIndex` as int16.
    pub fn uses_int16_package_index(&self) -> bool {
        self.uses_int32_indices() && self.version >= 150
    }

    /// Unreal Championship (Xbox, version 119, licensee 28/30) writes names as
    /// `u16 length + chars + NUL` instead of an FString.
    pub fn uses_uc1_names(&self) -> bool {
        self.generation == EngineGeneration::Ue2
            && self.version == 119
            && matches!(self.licensee_version, 28 | 30)
    }

    /// Unreal II: The Awakening (version 110, licensee 2481 or 2609).
    pub fn is_unreal2(&self) -> bool {
        self.generation == EngineGeneration::Ue2
            && self.version == 110
            && matches!(self.licensee_version, 2481 | 2609)
    }

    pub fn parse(r: &mut BinaryReader) -> Result<Self> {
        Self::parse_inner(r, None)
    }

    pub(crate) fn parse_with_offsets(r: &mut BinaryReader) -> Result<(Self, HeaderPatchOffsets)> {
        let mut offsets = HeaderPatchOffsets::default();
        let header = Self::parse_inner(r, Some(&mut offsets))?;
        Ok((header, offsets))
    }

    fn parse_inner(r: &mut BinaryReader, patch: Option<&mut HeaderPatchOffsets>) -> Result<Self> {
        let tag_offset = r.position();
        let raw_tag = r.read_u32()?;
        let tag = if raw_tag == PACKAGE_FILE_TAG {
            raw_tag
        } else if raw_tag.swap_bytes() == PACKAGE_FILE_TAG {
            r.set_endianness(match r.endianness() {
                Endianness::Little => Endianness::Big,
                Endianness::Big => Endianness::Little,
            });
            PACKAGE_FILE_TAG
        } else {
            return Err(ParseError::InvalidData {
                offset: tag_offset,
                message: format!(
                    "bad package tag 0x{raw_tag:08X}, expected 0x{PACKAGE_FILE_TAG:08X}"
                ),
            });
        };

        let probe_bytes: [u8; 4] = r.peek_bytes(4)?.try_into().unwrap();
        let probe = match r.endianness() {
            Endianness::Little => i32::from_le_bytes(probe_bytes),
            Endianness::Big => i32::from_be_bytes(probe_bytes),
        };

        if probe < 0 {
            Self::parse_ue4_5(r, tag)
        } else {
            let ver_word = r.read_u32()?;
            let version = (ver_word & 0xFFFF) as i32;
            let licensee_version = ((ver_word >> 16) & 0xFFFF) as i32;
            if version >= UE3_VERSION_START {
                Self::parse_ue3(r, tag, version, licensee_version, patch)
            } else {
                Self::parse_ue1_2(r, tag, version, licensee_version)
            }
        }
    }

    /// UE1/UE2 `FPackageFileSummary::Serialize2` (UEViewer `UnPackage2.cpp`).
    ///
    /// After the shared version word the order is: `PackageFlags`, the three
    /// table count/offset pairs, then either `HeritageCount`/`HeritageOffset`
    /// (package version < 68) or a `Guid` + generation list (version >= 68).
    /// UE1/UE2 generations are two fields (`ExportCount`, `NameCount`); the
    /// UE3-only `NetObjectCount` is not present. There is **no**
    /// `FolderName`/`PackageGroup` string in the UE1/UE2 header.
    fn parse_ue1_2(
        r: &mut BinaryReader,
        tag: u32,
        version: i32,
        licensee_version: i32,
    ) -> Result<Self> {
        let generation = if version >= UE2_VERSION_START {
            EngineGeneration::Ue2
        } else {
            EngineGeneration::Ue1
        };

        let package_flags = r.read_u32()?;
        let name_count = r.read_i32()?;
        let name_offset = r.read_i32()?;
        let export_count = r.read_i32()?;
        let export_offset = r.read_i32()?;
        let import_count = r.read_i32()?;
        let import_offset = r.read_i32()?;

        let mut header = PackageHeader {
            tag,
            generation,
            version,
            licensee_version,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: String::new(),
            package_flags,
            name_count,
            name_offset,
            export_count,
            export_offset,
            import_count,
            import_offset,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            soft_object_path_count: 0,
            unversioned: false,
        };

        if version < 68 {
            // Pre-68 "generations" code: an unused heritage TMap count/offset
            // pair, with a single implicit generation mirroring the export and
            // name counts (UEViewer reconstructs exactly this).
            let _heritage_count = r.read_i32()?;
            let _heritage_offset = r.read_i32()?;
            header.generations.push(PackageGeneration {
                export_count,
                name_count,
                net_object_count: 0,
            });
        } else {
            header.guid = Some(FGuid::read(r)?);
            let generation_count = r.read_i32()?;
            if !(0..=1024).contains(&generation_count) {
                return Err(ParseError::InvalidData {
                    offset: r.position(),
                    message: format!("implausible generation count {generation_count}"),
                });
            }
            for _ in 0..generation_count {
                header.generations.push(PackageGeneration {
                    export_count: r.read_i32()?,
                    name_count: r.read_i32()?,
                    net_object_count: 0,
                });
            }
        }

        Ok(header)
    }

    /// UE3 `FPackageFileSummary::Serialize3` (UEViewer `UnPackage3.cpp`).
    ///
    /// Generic (non-licensee) layout, validated against UT3
    /// `CH_Krall_Cine.upk` (version 512): `HeadersSize`, `PackageGroup` as a
    /// plain i32 `FString`, then flags and the six table count/offset ints.
    /// Licensee-specific branches are not implemented; unknown tail fields
    /// after the table offsets are best-effort via `parse_ue1_3_tail`.
    fn parse_ue3(
        r: &mut BinaryReader,
        tag: u32,
        version: i32,
        licensee_version: i32,
        mut patch: Option<&mut HeaderPatchOffsets>,
    ) -> Result<Self> {
        if version >= VERSION_ADDED_HEADERS_SIZE {
            let _headers_size = r.read_i32()?;
        }
        let folder_name = if version >= VERSION_ADDED_PACKAGE_GROUP {
            read_fstring_fixed(r)?
        } else {
            String::new()
        };
        if let Some(p) = patch.as_deref_mut() {
            p.package_flags_offset = r.position() as usize;
        }
        let package_flags = r.read_u32()?;
        let name_count = r.read_i32()?;
        let name_offset = r.read_i32()?;
        let export_count = r.read_i32()?;
        let export_offset = r.read_i32()?;
        let import_count = r.read_i32()?;
        let import_offset = r.read_i32()?;

        let mut header = PackageHeader {
            tag,
            generation: EngineGeneration::Ue3,
            version,
            licensee_version,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name,
            package_flags,
            name_count,
            name_offset,
            export_count,
            export_offset,
            import_count,
            import_offset,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            soft_object_path_count: 0,
            unversioned: false,
        };

        // Everything below is optional/tail data not required to locate the
        // name/import/export tables. Parse it best-effort: if a licensee's
        // package diverges from the generic layout here, stop rather than
        // return an error, since the fields we actually need are already
        // captured above.
        let _ = Self::parse_ue1_3_tail(r, &mut header, true, version, patch);

        Ok(header)
    }

    fn parse_ue1_3_tail(
        r: &mut BinaryReader,
        header: &mut PackageHeader,
        is_ue3: bool,
        version: i32,
        mut patch: Option<&mut HeaderPatchOffsets>,
    ) -> Result<()> {
        if is_ue3 && version >= VERSION_ADDED_DEPENDS_OFFSET {
            header.depends_offset = Some(r.read_i32()?);
        }

        header.guid = Some(FGuid::read(r)?);

        let generation_count = r.read_i32()?;
        if !(0..=1024).contains(&generation_count) {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible generation count {generation_count}"),
            });
        }
        for _ in 0..generation_count {
            header.generations.push(PackageGeneration {
                export_count: r.read_i32()?,
                name_count: r.read_i32()?,
                net_object_count: r.read_i32()?,
            });
        }

        if is_ue3 {
            header.engine_version = Some(r.read_i32()?);
            header.cooker_version = Some(r.read_i32()?);

            if let Some(p) = patch.as_deref_mut() {
                p.compression_flags_offset = Some(r.position() as usize);
            }
            header.compression_flags = Some(r.read_u32()?);
            if let Some(p) = patch.as_deref_mut() {
                p.compressed_chunk_count_offset = Some(r.position() as usize);
            }
            let chunk_count = r.read_i32()?;
            if !(0..=4096).contains(&chunk_count) {
                return Err(ParseError::InvalidData {
                    offset: r.position(),
                    message: format!("implausible compressed chunk count {chunk_count}"),
                });
            }
            for _ in 0..chunk_count {
                header.compressed_chunks.push(CompressedChunk {
                    uncompressed_offset: r.read_i32()?,
                    uncompressed_size: r.read_i32()?,
                    compressed_offset: r.read_i32()?,
                    compressed_size: r.read_i32()?,
                });
            }
        }

        Ok(())
    }

    fn parse_ue4_5(r: &mut BinaryReader, tag: u32) -> Result<Self> {
        let legacy_file_version = r.read_i32()?;

        // Historical holdover from the shared UE3/UE4 summary struct: every
        // known LegacyFileVersion except -4 is followed by an (unused here)
        // UE3-style version int before the real UE4 version fields.
        if legacy_file_version != -4 {
            let _legacy_ue3_version = r.read_i32()?;
        }

        let mut unversioned = false;
        let mut file_version_ue4 = r.read_i32()?;
        // `FileVersionUE5` was inserted here (between FileVersionUE4 and
        // FileVersionLicenseeUE) at legacy_file_version <= -8. Cross-checked
        // against CUE4Parse's FPackageFileSummary.cs — this field was
        // entirely missing in an earlier version of this parser, silently
        // shifting every field after it by 4 bytes for real UE5 packages.
        let mut file_version_ue5 = if legacy_file_version <= -8 {
            r.read_i32()?
        } else {
            0
        };
        let file_version_licensee_ue4 = r.read_i32()?;
        // Unversioned packages (cooked with `-unversioned`) store 0 here and
        // need the engine version from outside the file. Every gate below
        // would read false and silently take the pre-4.0 layout.
        if file_version_ue4 == 0 && file_version_ue5 == 0 {
            let Some(v) = super::ue_version::default_version() else {
                return Err(ParseError::InvalidData {
                    offset: r.position(),
                    message: "unversioned UE4/UE5 package (cooked without version info): \
                              pass the game's engine version, e.g. --ue 4.18 or --ue 5.1"
                        .into(),
                });
            };
            file_version_ue4 = v.file_version_ue4();
            file_version_ue5 = v.file_version_ue5();
            unversioned = true;
        }

        // UE5.4+ moved TotalHeaderSize ahead of the custom versions, behind
        // a 20-byte FIoHash SavedHash that replaces the package Guid.
        let mut total_header_size = 0;
        if file_version_ue5 >= VER_UE5_PACKAGE_SAVED_HASH {
            r.skip(20)?;
            total_header_size = r.read_i32()?;
        }

        // Custom versions have three historical on-disk formats, selected
        // by legacy_file_version (CUE4Parse:
        // FCustomVersionContainer.DetermineSerializationFormat). Modern
        // content (legacy <= -6, essentially all real UE4.20+/UE5 assets)
        // uses "Optimized": a straight FGuid+i32 array, matching what's
        // implemented here with higher confidence than the other two.
        let mut custom_versions = Vec::new();
        let custom_version_count = if legacy_file_version <= -2 {
            let count = r.read_i32()?;
            if !(0..=4096).contains(&count) {
                return Err(ParseError::InvalidData {
                    offset: r.position(),
                    message: format!("implausible custom version count {count}"),
                });
            }
            count
        } else {
            0
        };
        for _ in 0..custom_version_count {
            match legacy_file_version {
                -2 => {
                    // "Enums" format: a bare uint tag, not a real FGuid.
                    let tag = r.read_u32()?;
                    custom_versions.push(CustomVersion {
                        key: FGuid {
                            a: 0,
                            b: 0,
                            c: 0,
                            d: tag,
                        },
                        version: r.read_i32()?,
                    });
                }
                -5..=-3 => {
                    // "Guids" format: FGuid + i32 + a friendly-name FString.
                    let key = FGuid::read(r)?;
                    let version = r.read_i32()?;
                    let _friendly_name = read_fstring_fixed(r)?;
                    custom_versions.push(CustomVersion { key, version });
                }
                _ => {
                    // "Optimized" format (legacy <= -6): FGuid + i32.
                    custom_versions.push(CustomVersion {
                        key: FGuid::read(r)?,
                        version: r.read_i32()?,
                    });
                }
            }
        }

        let generation = if legacy_file_version <= -8 && file_version_ue5 != 0 {
            EngineGeneration::Ue5
        } else {
            EngineGeneration::Ue4
        };
        let version = if file_version_ue5 != 0 {
            file_version_ue5
        } else {
            file_version_ue4
        };

        if file_version_ue5 < VER_UE5_PACKAGE_SAVED_HASH {
            total_header_size = r.read_i32()?;
        }
        let folder_name = read_fstring_fixed(r)?;
        let package_flags = r.read_u32()?;
        let name_count = r.read_i32()?;
        let name_offset = r.read_i32()?;

        let mut header = PackageHeader {
            tag,
            generation,
            version,
            licensee_version: file_version_licensee_ue4,
            legacy_file_version,
            file_version_ue4,
            file_version_ue5,
            total_header_size,
            custom_versions,
            folder_name,
            package_flags,
            name_count,
            name_offset,
            export_count: 0,
            export_offset: 0,
            import_count: 0,
            import_offset: 0,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            soft_object_path_count: 0,
            unversioned,
        };

        Self::parse_ue4_5_tail(r, &mut header)?;

        Ok(header)
    }

    /// The summary after `NameOffset`, through `DataResourceOffset`, in the
    /// exact order and with the exact gates of `ue4-ue5-package-layout.md`.
    /// Unlike the UE1-3 tail, `export_offset`/`import_offset` live inside
    /// this section, so failures here are surfaced instead of swallowed.
    fn parse_ue4_5_tail(r: &mut BinaryReader, header: &mut PackageHeader) -> Result<()> {
        let ue4 = header.file_version_ue4;
        let ue5 = header.file_version_ue5;
        let editor = header.package_flags & PKG_FILTER_EDITOR_ONLY == 0;

        if ue5 >= VER_UE5_ADD_SOFTOBJECTPATH_LIST {
            header.soft_object_path_count = r.read_i32()?;
            r.skip(4)?; // SoftObjectPathsOffset
        }
        if editor && ue4 >= VER_UE4_ADDED_PACKAGE_SUMMARY_LOCALIZATION_ID {
            let _localization_id = read_fstring_fixed(r)?;
        }
        if ue4 >= VER_UE4_SERIALIZE_TEXT_IN_PACKAGES {
            r.skip(8)?; // GatherableTextDataCount, GatherableTextDataOffset
        }

        header.export_count = r.read_i32()?;
        header.export_offset = r.read_i32()?;
        header.import_count = r.read_i32()?;
        header.import_offset = r.read_i32()?;
        if ue5 >= VER_UE5_VERSE_CELLS {
            r.skip(16)?; // CellExport count/offset, CellImport count/offset
        }
        if ue5 >= VER_UE5_METADATA_SERIALIZATION_OFFSET {
            r.skip(4)?; // MetaDataOffset
        }
        header.depends_offset = Some(r.read_i32()?);
        if ue4 >= VER_UE4_ADD_STRING_ASSET_REFERENCES_MAP {
            r.skip(8)?; // SoftPackageReferencesCount, SoftPackageReferencesOffset
        }
        if ue4 >= VER_UE4_ADDED_SEARCHABLE_NAMES {
            r.skip(4)?; // SearchableNamesOffset
        }
        r.skip(4)?; // ThumbnailTableOffset
        if ue5 >= VER_UE5_IMPORT_TYPE_HIERARCHIES {
            r.skip(8)?; // ImportTypeHierarchiesCount, ImportTypeHierarchiesOffset
        }
        if ue5 < VER_UE5_PACKAGE_SAVED_HASH {
            header.guid = Some(FGuid::read(r)?);
        }
        if editor && ue4 >= VER_UE4_ADDED_PACKAGE_OWNER {
            let _persistent_guid = FGuid::read(r)?;
        }

        let generation_count = read_bounded_count(r, 1024, "generation")?;
        for _ in 0..generation_count {
            header.generations.push(PackageGeneration {
                export_count: r.read_i32()?,
                name_count: r.read_i32()?,
                net_object_count: 0,
            });
        }

        if ue4 >= VER_UE4_ENGINE_VERSION_OBJECT {
            skip_engine_version(r)?; // SavedByEngineVersion
        } else {
            r.skip(4)?; // EngineChangelist
        }
        if ue4 >= VER_UE4_PACKAGE_SUMMARY_HAS_COMPATIBLE_ENGINE_VERSION {
            skip_engine_version(r)?; // CompatibleWithEngineVersion
        }

        header.compression_flags = Some(r.read_u32()?);
        let chunk_count = read_bounded_count(r, 4096, "compressed chunk")?;
        for _ in 0..chunk_count {
            header.compressed_chunks.push(CompressedChunk {
                uncompressed_offset: r.read_i32()?,
                uncompressed_size: r.read_i32()?,
                compressed_offset: r.read_i32()?,
                compressed_size: r.read_i32()?,
            });
        }

        r.skip(4)?; // PackageSource
        let additional_packages = read_bounded_count(r, 4096, "additional packages to cook")?;
        for _ in 0..additional_packages {
            let _package = read_fstring_fixed(r)?;
        }
        if header.legacy_file_version > -7 {
            r.skip(4)?; // NumTextureAllocations (CUE4Parse; dropped at -7)
        }
        r.skip(4)?; // AssetRegistryDataOffset
        header.bulk_data_start_offset = r.read_i64()?;
        r.skip(4)?; // WorldTileInfoDataOffset
        let chunk_ids = read_bounded_count(r, 4096, "chunk id")?;
        r.skip(chunk_ids * 4)?;
        if ue4 >= VER_UE4_PRELOAD_DEPENDENCIES_IN_COOKED_EXPORTS {
            r.skip(8)?; // PreloadDependencyCount, PreloadDependencyOffset
        }
        if ue5 >= VER_UE5_NAMES_REFERENCED_FROM_EXPORT_DATA {
            r.skip(4)?; // NamesReferencedFromExportDataCount
        }
        if ue5 >= VER_UE5_PAYLOAD_TOC {
            r.skip(8)?; // PayloadTocOffset
        }
        if ue5 >= VER_UE5_DATA_RESOURCES {
            r.skip(4)?; // DataResourceOffset
        }

        Ok(())
    }
}

/// Reads an i32 array count and rejects anything outside `0..=max`.
fn read_bounded_count(r: &mut BinaryReader, max: i32, what: &str) -> Result<usize> {
    let count = r.read_i32()?;
    if !(0..=max).contains(&count) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible {what} count {count}"),
        });
    }
    Ok(count as usize)
}

/// `FEngineVersion`: u16 major, minor, patch, u32 changelist, FString branch.
fn skip_engine_version(r: &mut BinaryReader) -> Result<()> {
    r.skip(10)?;
    let _branch = read_fstring_fixed(r)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::fixtures::{write_ue4_5_summary, Ue45Summary};

    /// Writes a minimal UE1/UE2 header (version >= 68): tag, version word,
    /// package flags, three count/offset pairs, then a GUID + empty generation
    /// list. Offsets are placeholders (nothing in these tests seeks to them).
    fn write_ue1_2_header(
        w: &mut BinaryWriter,
        version: u16,
        licensee: u16,
        name_count: i32,
        export_count: i32,
        import_count: i32,
    ) {
        w.write_u32(PACKAGE_FILE_TAG);
        w.write_u16(version);
        w.write_u16(licensee);
        w.write_u32(0); // package flags
        w.write_i32(name_count);
        w.write_i32(200); // name offset (placeholder)
        w.write_i32(export_count);
        w.write_i32(300); // export offset (placeholder)
        w.write_i32(import_count);
        w.write_i32(400); // import offset (placeholder)
        w.write_u32(0); // guid
        w.write_u32(0);
        w.write_u32(0);
        w.write_u32(0);
        w.write_i32(0); // generation count
    }

    /// Writes a generic UE3 header: HeadersSize, PackageGroup FString, flags,
    /// table counts, then the UE3 tail fields.
    fn write_ue3_header(
        w: &mut BinaryWriter,
        version: u16,
        licensee: u16,
        name_count: i32,
        export_count: i32,
        import_count: i32,
    ) {
        w.write_u32(PACKAGE_FILE_TAG);
        w.write_u16(version);
        w.write_u16(licensee);
        w.write_i32(0); // HeadersSize
        write_fstring_fixed_test(w, "None");
        w.write_u32(0); // package flags
        w.write_i32(name_count);
        w.write_i32(200); // name offset (placeholder)
        w.write_i32(export_count);
        w.write_i32(300); // export offset (placeholder)
        w.write_i32(import_count);
        w.write_i32(400); // import offset (placeholder)
        w.write_i32(0); // depends offset
        w.write_u32(0); // guid
        w.write_u32(0);
        w.write_u32(0);
        w.write_u32(0);
        w.write_i32(0); // generation count
        w.write_i32(0); // engine version
        w.write_i32(0); // cooker version
        w.write_u32(0); // compression flags
        w.write_i32(0); // chunk count
    }

    #[test]
    fn parses_ue1_header_and_classifies_generation() {
        let mut w = BinaryWriter::new();
        write_ue1_2_header(&mut w, 68, 0, 10, 5, 3);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let header = PackageHeader::parse(&mut r).unwrap();
        assert_eq!(header.generation, EngineGeneration::Ue1);
        assert_eq!(header.name_count, 10);
        assert_eq!(header.export_count, 5);
        assert_eq!(header.import_count, 3);
        assert_eq!(header.folder_name, ""); // UE1/UE2 headers carry no folder name
    }

    #[test]
    fn parses_ue1_pre68_header_with_heritage_tail() {
        let mut w = BinaryWriter::new();
        w.write_u32(PACKAGE_FILE_TAG);
        w.write_u16(61);
        w.write_u16(0);
        w.write_u32(0); // package flags
        w.write_i32(7);
        w.write_i32(200);
        w.write_i32(2);
        w.write_i32(300);
        w.write_i32(1);
        w.write_i32(400);
        w.write_i32(1); // heritage count (skipped)
        w.write_i32(44); // heritage offset (skipped)
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let header = PackageHeader::parse(&mut r).unwrap();
        assert_eq!(header.generation, EngineGeneration::Ue1);
        assert_eq!(header.guid, None);
        assert_eq!(header.generations.len(), 1);
        assert_eq!(header.generations[0].export_count, 2);
        assert_eq!(header.generations[0].name_count, 7);
    }

    #[test]
    fn parses_ue2_header_and_classifies_generation() {
        let mut w = BinaryWriter::new();
        write_ue1_2_header(&mut w, 126, 0, 20, 8, 4);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let header = PackageHeader::parse(&mut r).unwrap();
        assert_eq!(header.generation, EngineGeneration::Ue2);
        assert_eq!(header.folder_name, "");
    }

    #[test]
    fn parses_ue3_header_and_classifies_generation() {
        let mut w = BinaryWriter::new();
        write_ue3_header(&mut w, 500, 0, 30, 12, 6);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let header = PackageHeader::parse(&mut r).unwrap();
        assert_eq!(header.generation, EngineGeneration::Ue3);
    }

    /// Writes a full UE4/UE5 summary with the fixture writer and parses it,
    /// asserting the parser consumed exactly the summary bytes.
    fn parse_ue4_5_summary(s: &Ue45Summary) -> PackageHeader {
        let mut w = BinaryWriter::new();
        write_ue4_5_summary(&mut w, s);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let header = PackageHeader::parse(&mut r).unwrap();
        assert_eq!(r.position(), bytes.len() as u64, "summary fully consumed");
        header
    }

    #[test]
    fn parses_ue4_header_via_negative_legacy_version() {
        let header = parse_ue4_5_summary(&Ue45Summary {
            legacy_file_version: -7,
            file_version_ue4: 522,
            name_count: 7,
            name_offset: 200,
            export_count: 4,
            export_offset: 300,
            import_count: 2,
            import_offset: 400,
            depends_offset: 500,
            ..Default::default()
        });
        assert_eq!(header.generation, EngineGeneration::Ue4);
        assert_eq!(header.file_version_ue4, 522);
        assert_eq!(header.file_version_ue5, 0);
        assert_eq!(header.name_count, 7);
        assert_eq!(header.export_offset, 300);
        assert_eq!(header.import_offset, 400);
        assert_eq!(header.depends_offset, Some(500));
        assert!(header.guid.is_some());
        assert_eq!(header.generations.len(), 1);
    }

    #[test]
    fn parses_ue5_header_with_file_version_ue5_field() {
        // legacy_file_version <= -8 inserts a FileVersionUE5 field between
        // FileVersionUE4 and FileVersionLicenseeUE4 (verified against
        // CUE4Parse's FPackageFileSummary.cs) — this regression-tests the
        // fix for that field being missing entirely.
        let header = parse_ue4_5_summary(&Ue45Summary {
            legacy_file_version: -8,
            file_version_ue4: 522,
            file_version_ue5: 1012,
            custom_version_count: 1,
            name_count: 5,
            name_offset: 100,
            export_count: 2,
            export_offset: 200,
            import_count: 1,
            import_offset: 250,
            ..Default::default()
        });
        assert_eq!(header.generation, EngineGeneration::Ue5);
        assert_eq!(header.version, 1012);
        assert_eq!(header.custom_versions.len(), 1);
        assert_eq!(header.export_offset, 200);
        assert_eq!(header.import_offset, 250);
    }

    #[test]
    fn parses_ue5_saved_hash_summary_with_total_header_size_first() {
        // ue5 >= 1016: SavedHash + TotalHeaderSize come before the custom
        // versions and the package Guid is gone (UE 5.7 sample layout).
        let header = parse_ue4_5_summary(&Ue45Summary {
            legacy_file_version: -9,
            file_version_ue4: 522,
            file_version_ue5: 1018,
            custom_version_count: 4,
            total_header_size: 3022,
            name_count: 75,
            name_offset: 478,
            export_count: 1,
            export_offset: 2519,
            import_count: 2,
            import_offset: 2439,
            depends_offset: 2631,
            ..Default::default()
        });
        assert_eq!(header.generation, EngineGeneration::Ue5);
        assert_eq!(header.legacy_file_version, -9);
        assert_eq!(header.version, 1018);
        assert_eq!(header.total_header_size, 3022);
        assert_eq!(header.custom_versions.len(), 4);
        assert_eq!(header.custom_versions[3].version, 3);
        assert_eq!(header.name_offset, 478);
        assert_eq!(header.export_offset, 2519);
        assert_eq!(header.import_offset, 2439);
        assert_eq!(header.depends_offset, Some(2631));
        assert_eq!(header.guid, None);
        assert_eq!(header.generations[0].name_count, 75);
    }

    fn write_fstring_fixed_test(w: &mut BinaryWriter, s: &str) {
        crate::package::primitives::write_fstring_fixed(w, s);
    }

    #[test]
    fn truncated_header_returns_error_not_panic() {
        let data = [0u8; 3];
        let mut r = BinaryReader::new(&data);
        assert!(PackageHeader::parse(&mut r).is_err());
    }

    #[test]
    fn bad_tag_is_rejected() {
        let mut w = BinaryWriter::new();
        w.write_u32(0xDEAD_BEEF);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert!(PackageHeader::parse(&mut r).is_err());
    }

    #[test]
    fn parses_big_endian_ue3_console_headers() {
        for (ver, expected_ver, comp_flag) in [(512u32, 512, 1u32), (514u32, 514, 4u32)] {
            let mut bytes = Vec::new();
            let push_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_be_bytes());
            let push_i32 = |buf: &mut Vec<u8>, v: i32| buf.extend_from_slice(&v.to_be_bytes());
            push_u32(&mut bytes, PACKAGE_FILE_TAG);
            push_u32(&mut bytes, ver); // licensee=0, version=512 or 514
            push_i32(&mut bytes, 105); // total_header_size
            push_i32(&mut bytes, 0); // empty folder_name
            let pkg_flags_off = bytes.len();
            push_u32(&mut bytes, PKG_STORE_COMPRESSED | 0x0008_0000);
            push_i32(&mut bytes, 10); // name_count
            push_i32(&mut bytes, 105); // name_offset
            push_i32(&mut bytes, 1); // export_count
            push_i32(&mut bytes, 200); // export_offset
            push_i32(&mut bytes, 1); // import_count
            push_i32(&mut bytes, 180); // import_offset
            push_i32(&mut bytes, 180); // depends_offset
            bytes.extend_from_slice(&[0u8; 16]); // guid
            push_i32(&mut bytes, 1); // generation_count
            push_i32(&mut bytes, 1);
            push_i32(&mut bytes, 10);
            push_i32(&mut bytes, 0);
            push_i32(&mut bytes, 3518); // engine_version
            push_i32(&mut bytes, 57); // cooker_version
            let comp_flags_off = bytes.len();
            push_u32(&mut bytes, comp_flag);
            let chunk_cnt_off = bytes.len();
            push_i32(&mut bytes, 1); // chunk_count
            push_i32(&mut bytes, 105); // uncomp_off
            push_i32(&mut bytes, 50); // uncomp_size
            push_i32(&mut bytes, 121); // comp_off
            push_i32(&mut bytes, 20); // comp_size

            let mut r = BinaryReader::new(&bytes);
            let (h, offsets) = PackageHeader::parse_with_offsets(&mut r).unwrap();
            assert_eq!(r.endianness(), Endianness::Big);
            assert_eq!(h.generation, EngineGeneration::Ue3);
            assert_eq!(h.version, expected_ver);
            assert_eq!(h.licensee_version, 0);
            assert_eq!(h.compression_flags, Some(comp_flag));
            assert_eq!(h.compressed_chunks.len(), 1);
            assert_eq!(offsets.package_flags_offset, pkg_flags_off);
            assert_eq!(offsets.compression_flags_offset, Some(comp_flags_off));
            assert_eq!(offsets.compressed_chunk_count_offset, Some(chunk_cnt_off));
        }
    }

    #[test]
    fn uc2_v140_uses_uc2_layout_with_compact_indices() {
        let mut h = PackageHeader {
            tag: 0x9E2A_83C1,
            generation: EngineGeneration::Ue2,
            version: 140,
            licensee_version: 0,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: String::new(),
            package_flags: 1,
            name_count: 0,
            name_offset: 0,
            export_count: 0,
            export_offset: 0,
            import_count: 0,
            import_offset: 0,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            unversioned: false,
            soft_object_path_count: 0,
        };
        assert!(h.is_uc2());
        assert!(!h.uses_int32_indices());
        h.version = 151;
        assert!(h.is_uc2());
        assert!(h.uses_int32_indices());
        h.version = 134;
        assert!(!h.is_uc2());
        h.version = 152;
        assert!(!h.is_uc2());
        h.version = 140;
        h.licensee_version = 2;
        assert!(!h.is_uc2());
        h.licensee_version = 0;
        h.generation = EngineGeneration::Ue1;
        assert!(!h.is_uc2());
        h.generation = EngineGeneration::Ue3;
        assert!(!h.is_uc2());
        h.generation = EngineGeneration::Ue2;
        h.version = 126; // UT2004
        assert!(!h.is_uc2());
    }
}
