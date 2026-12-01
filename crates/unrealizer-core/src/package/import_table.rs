//! Import table deserialization: references to objects defined in other
//! packages.

use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::package::compact_index::read_compact_index;
use crate::package::header::{
    EngineGeneration, PackageHeader, PKG_FILTER_EDITOR_ONLY, VER_UE4_NON_OUTER_PACKAGE_IMPORT,
    VER_UE5_OPTIONAL_RESOURCES,
};
use crate::package::name_table::NameTableEntry;
use crate::package::object_ref::ObjectRef;

#[derive(Debug, Clone, PartialEq)]
pub struct ImportEntry {
    pub class_package: String,
    pub class_name: String,
    pub outer: ObjectRef,
    pub object_name: String,
}

fn resolve_name(names: &[NameTableEntry], index: i32, offset: u64) -> Result<String> {
    names
        .get(index.max(0) as usize)
        .map(|n| n.name.clone())
        .ok_or(ParseError::IndexOutOfRange {
            offset,
            index: index as i64,
            len: names.len(),
        })
}

pub fn read_import_table(
    r: &mut BinaryReader,
    header: &PackageHeader,
    names: &[NameTableEntry],
) -> Result<Vec<ImportEntry>> {
    r.seek(header.import_offset as u64);
    let count = header.import_count.max(0) as usize;
    let mut imports = Vec::with_capacity(count.min(1 << 20));

    match header.generation {
        EngineGeneration::Ue1 | EngineGeneration::Ue2 => {
            // UEViewer `FObjectImport::Serialize`: ClassPackage/ClassName/
            // ObjectName are compact-index FNames, but `PackageIndex` is a
            // plain int32.
            // UC2 (145-151) uses int32 FName indices and, from 150, an
            // int16 PackageIndex.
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
                let offset = r.position();
                let class_package = resolve_name(names, index(r)?, offset)?;
                let class_name = resolve_name(names, index(r)?, offset)?;
                let outer = ObjectRef::from_raw(if int16_outer {
                    r.read_i16()? as i32
                } else {
                    r.read_i32()?
                });
                let object_name = resolve_name(names, index(r)?, offset)?;
                imports.push(ImportEntry {
                    class_package,
                    class_name,
                    outer,
                    object_name,
                });
            }
        }
        EngineGeneration::Ue3 => {
            for _ in 0..count {
                let offset = r.position();
                let class_package_idx = r.read_i32()?;
                let _class_package_number = r.read_i32()?;
                let class_name_idx = r.read_i32()?;
                let _class_name_number = r.read_i32()?;
                let outer = ObjectRef::from_raw(r.read_i32()?);
                let object_name_idx = r.read_i32()?;
                let _object_name_number = r.read_i32()?;
                imports.push(ImportEntry {
                    class_package: resolve_name(names, class_package_idx, offset)?,
                    class_name: resolve_name(names, class_name_idx, offset)?,
                    outer,
                    object_name: resolve_name(names, object_name_idx, offset)?,
                });
            }
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
            // `FObjectImport` per `ue4-ue5-package-layout.md`: entries are
            // read back to back with their version-gated trailing fields.
            let editor = header.package_flags & PKG_FILTER_EDITOR_ONLY == 0;
            for _ in 0..count {
                let offset = r.position();
                let class_package_idx = r.read_i32()?;
                let _class_package_number = r.read_i32()?;
                let class_name_idx = r.read_i32()?;
                let _class_name_number = r.read_i32()?;
                let outer = ObjectRef::from_raw(r.read_i32()?);
                let object_name_idx = r.read_i32()?;
                let _object_name_number = r.read_i32()?;
                if editor && header.file_version_ue4 >= VER_UE4_NON_OUTER_PACKAGE_IMPORT {
                    r.skip(8)?; // PackageName FName
                }
                if header.file_version_ue5 >= VER_UE5_OPTIONAL_RESOURCES {
                    r.skip(4)?; // bImportOptional
                }

                imports.push(ImportEntry {
                    class_package: resolve_name(names, class_package_idx, offset)?,
                    class_name: resolve_name(names, class_name_idx, offset)?,
                    outer,
                    object_name: resolve_name(names, object_name_idx, offset)?,
                });
            }
        }
    }

    Ok(imports)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::header::PACKAGE_FILE_TAG;

    fn header_ue1(import_offset: i32, import_count: i32) -> PackageHeader {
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
            export_count: 0,
            export_offset: 0,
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
        }
    }

    fn names(strings: &[&str]) -> Vec<NameTableEntry> {
        strings
            .iter()
            .map(|s| NameTableEntry {
                name: (*s).to_string(),
                ..Default::default()
            })
            .collect()
    }

    #[test]
    fn reads_ue1_import_entries() {
        use crate::package::compact_index::write_compact_index;
        let ns = names(&["Core", "Class", "Package", "Texture"]);

        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0); // class_package -> "Core"
        write_compact_index(&mut w, 1); // class_name -> "Class"
        w.write_i32(0); // outer -> null (plain int32 PackageIndex)
        write_compact_index(&mut w, 3); // object_name -> "Texture"
        let bytes = w.into_bytes();

        let header = header_ue1(0, 1);
        let mut r = BinaryReader::new(&bytes);
        let imports = read_import_table(&mut r, &header, &ns).unwrap();
        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].class_package, "Core");
        assert_eq!(imports[0].class_name, "Class");
        assert_eq!(imports[0].object_name, "Texture");
        assert_eq!(imports[0].outer, ObjectRef::Null);
    }

    #[test]
    fn out_of_range_name_index_errors_without_panic() {
        use crate::package::compact_index::write_compact_index;
        let ns = names(&["Core"]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 99); // out of range
        write_compact_index(&mut w, 0);
        w.write_i32(0); // outer (plain int32 PackageIndex)
        write_compact_index(&mut w, 0);
        let bytes = w.into_bytes();

        let header = header_ue1(0, 1);
        let mut r = BinaryReader::new(&bytes);
        assert!(read_import_table(&mut r, &header, &ns).is_err());
    }

    fn header_ue5(import_count: i32, package_flags: u32) -> PackageHeader {
        PackageHeader {
            generation: EngineGeneration::Ue5,
            file_version_ue4: 522,
            file_version_ue5: 1018,
            package_flags,
            import_offset: 0,
            import_count,
            ..header_ue1(0, 0)
        }
    }

    /// Two back-to-back `FObjectImport`s, optionally with the editor-only
    /// PackageName FName, each followed by a 4-byte `bImportOptional`.
    fn ue5_imports(with_package_name: bool) -> Vec<u8> {
        let mut w = BinaryWriter::new();
        for _ in 0..2 {
            w.write_i32(0); // class_package -> "/Script/CoreUObject"
            w.write_i32(0);
            w.write_i32(1); // class_name -> "Class"
            w.write_i32(0);
            w.write_i32(0); // outer -> null
            w.write_i32(2); // object_name -> "Texture2D"
            w.write_i32(0);
            if with_package_name {
                w.write_i32(0); // PackageName
                w.write_i32(0);
            }
            w.write_i32(1); // bImportOptional
        }
        w.write_u8(0xFF); // sentinel proving the reader stopped at the table end
        w.into_bytes()
    }

    #[test]
    fn reads_ue5_editor_import_entries_back_to_back() {
        let ns = names(&["/Script/CoreUObject", "Class", "Texture2D"]);
        let bytes = ue5_imports(true);
        let header = header_ue5(2, 0);
        let mut r = BinaryReader::new(&bytes);
        let imports = read_import_table(&mut r, &header, &ns).unwrap();
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[1].class_name, "Class");
        assert_eq!(imports[1].object_name, "Texture2D");
        assert_eq!(r.position(), 80);
        assert_eq!(r.read_u8().unwrap(), 0xFF);
    }

    #[test]
    fn cooked_ue5_imports_omit_package_name() {
        let ns = names(&["/Script/CoreUObject", "Class", "Texture2D"]);
        let bytes = ue5_imports(false);
        let header = header_ue5(2, PKG_FILTER_EDITOR_ONLY);
        let mut r = BinaryReader::new(&bytes);
        let imports = read_import_table(&mut r, &header, &ns).unwrap();
        assert_eq!(imports[1].object_name, "Texture2D");
        assert_eq!(r.position(), 64);
        assert_eq!(r.read_u8().unwrap(), 0xFF);
    }
}
