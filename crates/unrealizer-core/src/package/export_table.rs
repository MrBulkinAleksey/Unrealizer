//! Export table deserialization: objects defined (serialized) in this
//! package.

use crate::binary::{BinaryReader, Endianness};
use crate::error::Result;
use crate::package::compact_index::read_compact_index;
use crate::package::header::{
    EngineGeneration, PackageHeader, PKG_UNVERSIONED_PROPERTIES,
    VER_UE4_64BIT_EXPORTMAP_SERIALSIZES, VER_UE4_COOKED_ASSETS_IN_EDITOR_SUPPORT,
    VER_UE4_LOAD_FOR_EDITOR_GAME, VER_UE4_PRELOAD_DEPENDENCIES_IN_COOKED_EXPORTS,
    VER_UE4_TEMPLATE_INDEX_IN_COOKED_EXPORTS, VER_UE5_OPTIONAL_RESOURCES,
    VER_UE5_REMOVE_OBJECT_EXPORT_PACKAGE_GUID, VER_UE5_SCRIPT_SERIALIZATION_OFFSET,
    VER_UE5_TRACK_OBJECT_EXPORT_IS_INHERITED,
};
use crate::package::name_table::NameTableEntry;
use crate::package::object_ref::ObjectRef;

#[derive(Debug, Clone, PartialEq)]
pub struct ExportEntry {
    /// `Null` for an export that is itself a `UClass` definition.
    pub class: ObjectRef,
    pub super_field: ObjectRef,
    /// UE3/UE4/5 only; `Null` for UE1/2, which predate archetypes.
    pub archetype: ObjectRef,
    pub outer: ObjectRef,
    pub object_name: String,
    pub flags: u64,
    pub serial_size: i64,
    pub serial_offset: i64,
}

/// UEViewer: `ObjectFlags` widened from 32 to 64 bits at package version
/// 322 (same threshold as the name table — see `name_table.rs`).
const VERSION_64BIT_OBJECT_FLAGS: i32 = 322;

/// UE3 export entries gained an `ArchetypeIndex` field partway through the
/// engine's lifetime; conservatively treated as present for the whole UE3
/// range covered by `_config/format-versions.md` (241+).
const VERSION_HAS_ARCHETYPE: i32 = 241;

/// UEViewer: `TMap<FName,int> ComponentMap` dropped at package version 543
/// (and absent on big-endian UT3 Xbox 360 cooked v514 packages).
const VERSION_COMPONENT_MAP_REMOVED: i32 = 543;
const VERSION_EXPORT_FLAGS: i32 = 247;
const VERSION_NET_OBJECTS_AND_GUID: i32 = 322;
const VERSION_EXPORT_UNK6C: i32 = 475;

fn skip_ue3_export_tail(r: &mut BinaryReader, version: i32, licensee_version: i32) -> Result<()> {
    let is_ut3_xbox360 =
        version == 514 && licensee_version == 0 && r.endianness() == Endianness::Big;
    if version < VERSION_COMPONENT_MAP_REMOVED && !is_ut3_xbox360 {
        let count = r.read_i32()?;
        if !(0..=65_536).contains(&count) {
            return Err(crate::error::ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible UE3 ComponentMap count {count}"),
            });
        }
        r.skip((count as usize) * 12)?;
    }
    if version >= VERSION_EXPORT_FLAGS {
        r.skip(4)?;
    }
    if version >= VERSION_NET_OBJECTS_AND_GUID {
        let net_count = r.read_i32()?;
        if !(0..=1024).contains(&net_count) {
            return Err(crate::error::ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible UE3 NetObjectCount {net_count}"),
            });
        }
        r.skip(net_count as usize * 4)?;
        r.skip(16)?;
    }
    if version >= VERSION_EXPORT_UNK6C {
        r.skip(4)?;
    }
    Ok(())
}

pub fn read_export_table(
    r: &mut BinaryReader,
    header: &PackageHeader,
    names: &[NameTableEntry],
) -> Result<Vec<ExportEntry>> {
    r.seek(header.export_offset as u64);
    let count = header.export_count.max(0) as usize;
    let mut exports = Vec::with_capacity(count.min(1 << 20));

    match header.generation {
        EngineGeneration::Ue1 | EngineGeneration::Ue2 => {
            // UEViewer `FObjectExport::Serialize2`: ClassIndex/SuperIndex/
            // ObjectName/SerialSize/SerialOffset are compact indices, but
            // `PackageIndex` is a plain int32.
            //
            // UC2 (145-151): every one of those is a plain int32 (class and
            // super values fit in int16), and from 150 `PackageIndex` is int16.
            let int32 = header.uses_int32_indices();
            let int16_outer = header.uses_int16_package_index();
            let index = |r: &mut BinaryReader| -> Result<i32> {
                if int32 {
                    r.read_i32()
                } else {
                    read_compact_index(r)
                }
            };
            for _ in 0..count {
                let (class, super_field) = if int32 {
                    (r.read_i32()? as i16 as i32, r.read_i32()? as i16 as i32)
                } else {
                    (read_compact_index(r)?, read_compact_index(r)?)
                };
                let class = ObjectRef::from_raw(class);
                let super_field = ObjectRef::from_raw(super_field);
                let outer = ObjectRef::from_raw(if int16_outer {
                    r.read_i16()? as i32
                } else {
                    r.read_i32()?
                });
                let name_offset = r.position();
                let object_name = names
                    .get(index(r)?.max(0) as usize)
                    .map(|n| n.name.clone())
                    .ok_or_else(|| crate::error::ParseError::InvalidData {
                        offset: name_offset,
                        message: "export object name index out of range".into(),
                    })?;
                let flags = r.read_u32()? as u64;
                let serial_size = index(r)? as i64;
                let serial_offset = if serial_size != 0 {
                    index(r)? as i64
                } else {
                    0
                };

                exports.push(ExportEntry {
                    class,
                    super_field,
                    archetype: ObjectRef::Null,
                    outer,
                    object_name,
                    flags,
                    serial_size,
                    serial_offset,
                });
            }
        }
        EngineGeneration::Ue3 => {
            // UEViewer `FObjectExport::Serialize3`: int32 package indices and
            // FName (index+number), 64-bit flags from version 195, then a
            // version-gated tail (ComponentMap until 543, ExportFlags,
            // NetObjectCount+Guid, U3unk6C). Validated against UT3
            // `CH_Krall_Cine.upk` (version 512, 59 exports of 72 bytes).
            for _ in 0..count {
                let class = ObjectRef::from_raw(r.read_i32()?);
                let super_field = ObjectRef::from_raw(r.read_i32()?);
                let outer = ObjectRef::from_raw(r.read_i32()?);
                let name_offset = r.position();
                let name_idx = r.read_i32()?;
                let _name_number = r.read_i32()?;
                let object_name = names
                    .get(name_idx.max(0) as usize)
                    .map(|n| n.name.clone())
                    .ok_or_else(|| crate::error::ParseError::InvalidData {
                        offset: name_offset,
                        message: "export object name index out of range".into(),
                    })?;
                let archetype = if header.version >= VERSION_HAS_ARCHETYPE {
                    ObjectRef::from_raw(r.read_i32()?)
                } else {
                    ObjectRef::Null
                };
                let flags = if header.version >= VERSION_64BIT_OBJECT_FLAGS || header.version >= 195
                {
                    r.read_u64()?
                } else {
                    r.read_u32()? as u64
                };
                let serial_size = r.read_i32()? as i64;
                let serial_offset = if serial_size != 0 || header.version >= 249 {
                    r.read_i32()? as i64
                } else {
                    0
                };
                skip_ue3_export_tail(r, header.version, header.licensee_version)?;

                exports.push(ExportEntry {
                    class,
                    super_field,
                    archetype,
                    outer,
                    object_name,
                    flags,
                    serial_size,
                    serial_offset,
                });
            }
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
            // `FObjectExport` per `ue4-ue5-package-layout.md`: entries are
            // read back to back with their version-gated fields.
            let ue4 = header.file_version_ue4;
            let ue5 = header.file_version_ue5;
            for _ in 0..count {
                let class = ObjectRef::from_raw(r.read_i32()?);
                let super_field = ObjectRef::from_raw(r.read_i32()?);
                let archetype = if ue4 >= VER_UE4_TEMPLATE_INDEX_IN_COOKED_EXPORTS {
                    ObjectRef::from_raw(r.read_i32()?)
                } else {
                    ObjectRef::Null
                };
                let outer = ObjectRef::from_raw(r.read_i32()?);
                let name_offset = r.position();
                let name_idx = r.read_i32()?;
                let _name_number = r.read_i32()?;
                let flags = r.read_u32()? as u64;
                let (serial_size, serial_offset) = if ue4 >= VER_UE4_64BIT_EXPORTMAP_SERIALSIZES {
                    (r.read_i64()?, r.read_i64()?)
                } else {
                    (r.read_i32()? as i64, r.read_i32()? as i64)
                };
                r.skip(12)?; // bForcedExport, bNotForClient, bNotForServer
                if ue5 < VER_UE5_REMOVE_OBJECT_EXPORT_PACKAGE_GUID {
                    r.skip(16)?; // PackageGuid
                }
                if ue5 >= VER_UE5_TRACK_OBJECT_EXPORT_IS_INHERITED {
                    r.skip(4)?; // bIsInheritedInstance
                }
                r.skip(4)?; // PackageFlags
                if ue4 >= VER_UE4_LOAD_FOR_EDITOR_GAME {
                    r.skip(4)?; // bNotAlwaysLoadedForEditorGame
                }
                if ue4 >= VER_UE4_COOKED_ASSETS_IN_EDITOR_SUPPORT {
                    r.skip(4)?; // bIsAsset
                }
                if ue5 >= VER_UE5_OPTIONAL_RESOURCES {
                    r.skip(4)?; // bGeneratePublicHash
                }
                if ue4 >= VER_UE4_PRELOAD_DEPENDENCIES_IN_COOKED_EXPORTS {
                    r.skip(20)?; // FirstExportDependency + 4 dependency counts
                }
                // Only versioned-property packages carry these (CUE4Parse:
                // skipped when PKG_UnversionedProperties 0x2000 is set).
                if ue5 >= VER_UE5_SCRIPT_SERIALIZATION_OFFSET
                    && header.package_flags & PKG_UNVERSIONED_PROPERTIES == 0
                {
                    r.skip(16)?; // ScriptSerializationStart/EndOffset
                }

                let object_name = names
                    .get(name_idx.max(0) as usize)
                    .map(|n| n.name.clone())
                    .ok_or_else(|| crate::error::ParseError::InvalidData {
                        offset: name_offset,
                        message: "export object name index out of range".into(),
                    })?;

                exports.push(ExportEntry {
                    class,
                    super_field,
                    archetype,
                    outer,
                    object_name,
                    flags,
                    serial_size,
                    serial_offset,
                });
            }
        }
    }

    Ok(exports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::compact_index::write_compact_index;
    use crate::package::header::PACKAGE_FILE_TAG;

    fn names(strings: &[&str]) -> Vec<NameTableEntry> {
        strings
            .iter()
            .map(|s| NameTableEntry {
                name: (*s).to_string(),
                ..Default::default()
            })
            .collect()
    }

    fn header_ue1(export_offset: i32, export_count: i32) -> PackageHeader {
        PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation: EngineGeneration::Ue1,
            version: 68,
            licensee_version: 0,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: "None".into(),
            package_flags: 0,
            name_count: 0,
            name_offset: 0,
            export_count,
            export_offset,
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
            unversioned: false,
        }
    }

    #[test]
    fn reads_ue1_export_without_archetype_or_64bit_flags() {
        let ns = names(&["Texture2D", "MyTexture"]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, -1); // class -> import 0
        write_compact_index(&mut w, 0); // super -> null
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
        write_compact_index(&mut w, 1); // object_name -> "MyTexture"
        w.write_u32(0x40); // 32-bit flags
        write_compact_index(&mut w, 1024); // serial size
        write_compact_index(&mut w, 512); // serial offset
        let bytes = w.into_bytes();

        let header = header_ue1(0, 1);
        let mut r = BinaryReader::new(&bytes);
        let exports = read_export_table(&mut r, &header, &ns).unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].class, ObjectRef::Import(0));
        assert_eq!(exports[0].object_name, "MyTexture");
        assert_eq!(exports[0].archetype, ObjectRef::Null);
        assert_eq!(exports[0].serial_size, 1024);
        assert_eq!(exports[0].serial_offset, 512);
    }

    #[test]
    fn zero_serial_size_omits_serial_offset_field() {
        let ns = names(&["Foo"]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0); // class
        write_compact_index(&mut w, 0); // super
        w.write_i32(0); // outer (plain int32 PackageIndex)
        write_compact_index(&mut w, 0); // object_name
        w.write_u32(0);
        write_compact_index(&mut w, 0); // serial size == 0, no offset follows
        w.write_u8(0xFF); // sentinel proving we stopped reading here
        let bytes = w.into_bytes();

        let header = header_ue1(0, 1);
        let mut r = BinaryReader::new(&bytes);
        let exports = read_export_table(&mut r, &header, &ns).unwrap();
        assert_eq!(exports[0].serial_size, 0);
        assert_eq!(exports[0].serial_offset, 0);
        assert_eq!(r.read_u8().unwrap(), 0xFF);
    }

    #[test]
    fn truncated_export_table_errors_without_panic() {
        let bytes = [0u8; 2];
        let header = header_ue1(0, 3);
        let mut r = BinaryReader::new(&bytes);
        assert!(read_export_table(&mut r, &header, &[]).is_err());
    }

    #[test]
    fn ue3_handles_large_component_map_and_xbox360_v514_tail() {
        // Big-endian v514 (UT3 Xbox 360) has no ComponentMap -> 68-byte export entry.
        let ns = names(&["Core", "TestMesh"]);
        let mut hdr = header_ue1(0, 1);
        hdr.generation = EngineGeneration::Ue3;
        hdr.version = 514;
        hdr.licensee_version = 0;

        let mut be = Vec::new();
        let push_i32 = |buf: &mut Vec<u8>, v: i32| buf.extend_from_slice(&v.to_be_bytes());
        let push_u64 = |buf: &mut Vec<u8>, v: u64| buf.extend_from_slice(&v.to_be_bytes());
        push_i32(&mut be, -1); // class
        push_i32(&mut be, 0); // super
        push_i32(&mut be, 0); // outer
        push_i32(&mut be, 1); // name_idx ("TestMesh")
        push_i32(&mut be, 0); // name_number
        push_i32(&mut be, 0); // archetype
        push_u64(&mut be, 0); // flags
        push_i32(&mut be, 128); // serial_size
        push_i32(&mut be, 500); // serial_offset
        push_i32(&mut be, 0); // export_flags
        push_i32(&mut be, 0); // net_count
        be.extend_from_slice(&[0u8; 16]); // guid
        push_i32(&mut be, 0); // unk6c
        assert_eq!(be.len(), 68);

        let mut r = BinaryReader::with_endianness(&be, Endianness::Big);
        let exports = read_export_table(&mut r, &hdr, &ns).unwrap();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].object_name, "TestMesh");
        assert_eq!(exports[0].serial_offset, 500);
        assert_eq!(r.remaining(), 0);

        // Little-endian v512 (UT3 PC map) with ComponentMap count > 64 (e.g. 150).
        let mut hdr_pc = hdr.clone();
        hdr_pc.version = 512;
        let mut le = Vec::new();
        let push_le_i32 = |buf: &mut Vec<u8>, v: i32| buf.extend_from_slice(&v.to_le_bytes());
        let push_le_u64 = |buf: &mut Vec<u8>, v: u64| buf.extend_from_slice(&v.to_le_bytes());
        push_le_i32(&mut le, -1);
        push_le_i32(&mut le, 0);
        push_le_i32(&mut le, 0);
        push_le_i32(&mut le, 1);
        push_le_i32(&mut le, 0);
        push_le_i32(&mut le, 0);
        push_le_u64(&mut le, 0);
        push_le_i32(&mut le, 128);
        push_le_i32(&mut le, 500);
        push_le_i32(&mut le, 150); // ComponentMap count > 64
        le.extend(std::iter::repeat(0u8).take(150 * 12));
        push_le_i32(&mut le, 0); // export_flags
        push_le_i32(&mut le, 0); // net_count
        le.extend_from_slice(&[0u8; 16]);
        push_le_i32(&mut le, 0);

        let mut r_pc = BinaryReader::new(&le);
        let exports_pc = read_export_table(&mut r_pc, &hdr_pc, &ns).unwrap();
        assert_eq!(exports_pc.len(), 1);
        assert_eq!(r_pc.remaining(), 0);
    }
}
