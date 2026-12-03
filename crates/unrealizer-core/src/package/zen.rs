//! UE5 zen packages: the `.uasset` form stored in IoStore containers.
//!
//! A zen package has no legacy summary, name table or import table.
//! Instead (CUE4Parse `IoPackage.cs`, `FZenPackageSummary.cs`; retoc
//! `zen.rs`):
//!
//! - `FZenPackageSummary`, optional versioning info, a name batch, an
//!   optional bulk-data map, imported export hashes, an import map of
//!   64-bit `FPackageObjectIndex` values, a 72-byte-per-entry export map and
//!   export bundle entries.
//! - Imports of engine classes (`StaticMesh`, `Texture2D`, ...) are hashes
//!   into the global `ScriptObjects` table in `global.utoc`; pass it as
//!   [`ScriptObjects`] to get readable class names.
//! - Export data follows the header. From UE 5.3 each export sits at
//!   `HeaderSize + CookedSerialOffset`; before that exports are packed in
//!   export-bundle order.
//!
//! [`parse_zen`] converts all of this into the crate's ordinary [`Package`]
//! so every UE4/5 asset reader works on zen packages unchanged:
//! `serial_offset` is an offset into the zen bytes.

use super::header::{EngineGeneration, PackageHeader, PKG_UNVERSIONED_PROPERTIES};
use super::{ExportEntry, ImportEntry, NameTableEntry, ObjectRef, Package};
use crate::archive::source::Cursor;
use crate::error::{ParseError, Result};
use std::collections::HashMap;

/// `FNameHash` algorithm id written in every name batch.
const NAME_HASH_ALGORITHM: u64 = 0xC164_0000;
const EXPORT_ENTRY_SIZE: usize = 72;
const NULL_INDEX: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IndexKind {
    Export(u32),
    Script(u64),
    Package(u64),
    Null,
}

fn index_kind(v: u64) -> IndexKind {
    if v == NULL_INDEX {
        return IndexKind::Null;
    }
    match v >> 62 {
        0 => IndexKind::Export(v as u32),
        1 => IndexKind::Script(v),
        2 => IndexKind::Package(v),
        _ => IndexKind::Null,
    }
}

/// Reads an `FNameBatch` (UE5 `LoadNameBatch`).
pub(crate) fn read_name_batch(c: &mut Cursor) -> Result<Vec<String>> {
    let count = c.u32()? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let _string_bytes = c.u32()?;
    let algorithm = c.u64()?;
    if algorithm != NAME_HASH_ALGORITHM {
        return Err(ParseError::InvalidData {
            offset: c.pos as u64,
            message: format!("name batch hash algorithm 0x{algorithm:X}, expected 0xC1640000"),
        });
    }
    if count > (c.data.len() - c.pos) / 10 {
        return Err(ParseError::InvalidData {
            offset: c.pos as u64,
            message: format!("name batch count {count} is too large"),
        });
    }
    c.bytes(count * 8)?; // hashes
    let headers = c.bytes(count * 2)?;
    let mut names = Vec::with_capacity(count);
    for h in headers.chunks_exact(2) {
        let utf16 = h[0] & 0x80 != 0;
        let len = (((h[0] & 0x7F) as usize) << 8) | h[1] as usize;
        if utf16 {
            let b = c.bytes(len * 2)?;
            let units: Vec<u16> = b
                .chunks_exact(2)
                .map(|x| u16::from_le_bytes([x[0], x[1]]))
                .collect();
            names.push(String::from_utf16_lossy(&units));
        } else {
            names.push(String::from_utf8_lossy(c.bytes(len)?).into_owned());
        }
    }
    Ok(names)
}

fn mapped_name(names: &[String], index: u32, number: u32) -> String {
    let base = names
        .get((index & 0x3FFF_FFFF) as usize)
        .map(String::as_str)
        .unwrap_or("None");
    if number == 0 {
        base.to_string()
    } else {
        format!("{base}_{}", number - 1)
    }
}

/// The global script-object table (`global.utoc`, chunk type
/// `ScriptObjects`): names every engine class a zen package can import.
#[derive(Debug, Default, Clone)]
pub struct ScriptObjects {
    /// Global index -> (object name, outer global index).
    objects: HashMap<u64, (String, u64)>,
}

impl ScriptObjects {
    pub fn parse(chunk: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(chunk);
        let names = read_name_batch(&mut c)?;
        let count = c.count(32)?;
        let mut objects = HashMap::with_capacity(count);
        for _ in 0..count {
            let name_index = c.u32()?;
            let number = c.u32()?;
            let global = c.u64()?;
            let outer = c.u64()?;
            let _cdo_class = c.u64()?;
            objects.insert(global, (mapped_name(&names, name_index, number), outer));
        }
        Ok(Self { objects })
    }

    pub fn len(&self) -> usize {
        self.objects.len()
    }

    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    fn name(&self, index: u64) -> Option<(&str, u64)> {
        self.objects.get(&index).map(|(n, o)| (n.as_str(), *o))
    }
}

/// Resolves `IndexKind::Package` Zen imports using container-header dependency
/// IDs, package mount paths, and target package `PublicExportHash -> ExportName` maps.
pub struct ZenImportResolver<'a> {
    pub imported_package_ids: &'a [u64],
    pub package_paths: &'a HashMap<u64, String>,
    pub resolve_export: &'a dyn Fn(u64, u64) -> Option<String>,
}

/// A parsed zen package plus what is needed to read its export data.
#[derive(Debug, Clone)]
pub struct ZenPackage {
    pub package: Package,
    /// The package path, e.g. `/Game/Characters/Mannequin/SK_Mannequin`.
    pub name: String,
    /// Add to a zen data offset to get the offset the same byte would have
    /// in the legacy `.uasset`+`.uexp` (for bulk data that records absolute
    /// offsets).
    pub legacy_offset_delta: i64,
    /// True when the package carries no versioning info (cooked games): its
    /// properties are unversioned and need a `.usmap` to decode.
    pub unversioned: bool,
    /// Public export hashes (`PublicExportHash`) matching `package.exports` 1:1.
    pub public_export_hashes: Vec<u64>,
}

struct Summary {
    has_versioning: bool,
    header_size: u32,
    name: (u32, u32),
    flags: u32,
    cooked_header_size: u32,
    imported_public_export_hashes: usize,
    import_map: usize,
    export_map: usize,
    export_bundle_entries: usize,
    /// UE5.0-5.2: `GraphDataOffset`. UE5.3+: the three dependency offsets.
    extra: Vec<u32>,
}

/// True when this looks like a zen package rather than a legacy `.uasset`.
pub fn is_zen_package(data: &[u8]) -> bool {
    data.len() >= 64 && data[..4] != super::PACKAGE_FILE_TAG.to_le_bytes()
}

pub fn parse_zen(data: &[u8], script: Option<&ScriptObjects>) -> Result<ZenPackage> {
    parse_zen_with_resolver(data, script, None)
}

pub fn parse_zen_with_resolver(
    data: &[u8],
    script: Option<&ScriptObjects>,
    resolver: Option<&ZenImportResolver<'_>>,
) -> Result<ZenPackage> {
    // UE5.3+ has three ints after ExportBundleEntriesOffset, 5.0-5.2 one.
    // Pick the layout whose offsets are ordered inside the header and whose
    // name batch decodes.
    let mut last_err = None;
    for extra in [3usize, 1] {
        match try_parse(data, script, resolver, extra) {
            Ok(z) => return Ok(z),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap())
}

fn read_summary(c: &mut Cursor, extra: usize) -> Result<Summary> {
    let has_versioning = c.u32()? != 0;
    let header_size = c.u32()?;
    let name = (c.u32()?, c.u32()?);
    let flags = c.u32()?;
    let cooked_header_size = c.u32()?;
    let imported_public_export_hashes = c.i32()?;
    let import_map = c.i32()?;
    let export_map = c.i32()?;
    let export_bundle_entries = c.i32()?;
    let mut ex = Vec::with_capacity(extra);
    for _ in 0..extra {
        ex.push(c.u32()?);
    }
    let bad = |m: &str| ParseError::InvalidData {
        offset: 0,
        message: format!("not a zen package: {m}"),
    };
    let hs = header_size as i64;
    if !(0 < imported_public_export_hashes
        && imported_public_export_hashes <= import_map
        && import_map <= export_map
        && export_map <= export_bundle_entries)
        || export_bundle_entries as i64 > hs
        || hs as usize > c.data.len()
    {
        return Err(bad("summary offsets out of order"));
    }
    if (import_map - imported_public_export_hashes) % 8 != 0 {
        return Err(bad("imported public export hashes size"));
    }
    if (export_map - import_map) % 8 != 0 {
        return Err(bad("import map size"));
    }
    let mut prev = export_bundle_entries as u32;
    for &v in &ex {
        if v < prev || v as i64 > hs {
            return Err(bad("dependency offsets out of order"));
        }
        prev = v;
    }
    Ok(Summary {
        has_versioning,
        header_size,
        name,
        flags,
        cooked_header_size,
        imported_public_export_hashes: imported_public_export_hashes as usize,
        import_map: import_map as usize,
        export_map: export_map as usize,
        export_bundle_entries: export_bundle_entries as usize,
        extra: ex,
    })
}

fn try_parse(
    data: &[u8],
    script: Option<&ScriptObjects>,
    resolver: Option<&ZenImportResolver<'_>>,
    extra: usize,
) -> Result<ZenPackage> {
    let mut c = Cursor::new(data);
    let s = read_summary(&mut c, extra)?;
    let mut file_version_ue4 = 0;
    let mut file_version_ue5 = 0;
    let mut licensee = 0;
    if s.has_versioning {
        let _zen_version = c.u32()?;
        file_version_ue4 = c.i32()?;
        file_version_ue5 = c.i32()?;
        licensee = c.i32()?;
        let n = c.count(20)?;
        c.bytes(n * 20)?;
    }
    // UE5.5+ (VERSE_CELLS) adds two cell-map offsets before the names. The
    // name batch always starts with a count then the hash algorithm id, so
    // try both positions.
    let start = c.pos;
    let names = match read_name_batch(&mut c) {
        Ok(n) => n,
        Err(_) => {
            c.pos = start + 8;
            read_name_batch(&mut c)?
        }
    };
    let pkg_name = mapped_name(&names, s.name.0, s.name.1);

    let imported_hash_count = (s.import_map - s.imported_public_export_hashes) / 8;
    let mut hc = Cursor::new(data);
    hc.pos = s.imported_public_export_hashes;
    let imported_public_export_hashes: Vec<u64> = (0..imported_hash_count)
        .map(|_| hc.u64())
        .collect::<Result<_>>()?;

    let mut graph_pkg_ids = Vec::new();
    if s.extra.len() == 1 {
        let g_off = s.extra[0] as usize;
        if g_off + 4 <= s.header_size as usize {
            let mut gc = Cursor::new(data);
            gc.pos = g_off;
            if let Ok(pkg_count) = gc.u32() {
                for _ in 0..pkg_count.min(16_384) {
                    let Ok(pid) = gc.u64() else { break };
                    let Ok(arcs) = gc.u32() else { break };
                    graph_pkg_ids.push(pid);
                    if gc.bytes((arcs as usize).saturating_mul(8)).is_err() {
                        break;
                    }
                }
            }
        }
    }

    let import_count = (s.export_map - s.import_map) / 8;
    let mut ic = Cursor::new(data);
    ic.pos = s.import_map;
    let raw_imports: Vec<u64> = (0..import_count).map(|_| ic.u64()).collect::<Result<_>>()?;
    let export_count = (s.export_bundle_entries - s.export_map) / EXPORT_ENTRY_SIZE;

    struct RawExport {
        offset: u64,
        size: u64,
        name: String,
        outer: u64,
        class: u64,
        super_: u64,
        template: u64,
        public_hash: u64,
        flags: u32,
    }
    let mut raw_exports = Vec::with_capacity(export_count);
    for i in 0..export_count {
        let mut e = Cursor::new(data);
        e.pos = s.export_map + i * EXPORT_ENTRY_SIZE;
        let offset = e.u64()?;
        let size = e.u64()?;
        let (ni, nn) = (e.u32()?, e.u32()?);
        let outer = e.u64()?;
        let class = e.u64()?;
        let super_ = e.u64()?;
        let template = e.u64()?;
        let public_hash = e.u64()?;
        let flags = e.u32()?;
        raw_exports.push(RawExport {
            offset,
            size,
            name: mapped_name(&names, ni, nn),
            outer,
            class,
            super_,
            template,
            public_hash,
            flags,
        });
    }

    // Where each export's bytes are inside `data`.
    let header = s.header_size as u64;
    let ue53 = s.extra.len() == 3;
    let mut positions = vec![0u64; export_count];
    if ue53 {
        for (i, e) in raw_exports.iter().enumerate() {
            positions[i] = header
                .checked_add(e.offset)
                .ok_or_else(|| ParseError::InvalidData {
                    offset: s.export_map as u64,
                    message: format!("zen export `{}` offset overflow", e.name),
                })?;
        }
    } else {
        // Export bundle entries: (local export index, command), serialize
        // commands appear in data order.
        let mut b = Cursor::new(data);
        b.pos = s.export_bundle_entries;
        let mut at = header;
        let end = s.extra.first().copied().unwrap_or(s.header_size) as usize;
        while b.pos + 8 <= end {
            let idx = b.u32()? as usize;
            let cmd = b.u32()?;
            if cmd == 1 {
                if let Some(e) = raw_exports.get(idx) {
                    positions[idx] = at;
                    at = at
                        .checked_add(e.size)
                        .ok_or_else(|| ParseError::InvalidData {
                            offset: s.export_bundle_entries as u64,
                            message: format!("zen export `{}` size overflow", e.name),
                        })?;
                }
            }
        }
    }
    for (i, e) in raw_exports.iter().enumerate() {
        if positions[i].saturating_add(e.size) > data.len() as u64 {
            return Err(ParseError::InvalidData {
                offset: s.export_map as u64,
                message: format!(
                    "zen export `{}` data {}+{} is past the end ({} bytes)",
                    e.name,
                    positions[i],
                    e.size,
                    data.len()
                ),
            });
        }
    }

    // Build a legacy-style import table from every import referenced as a
    // class/outer/super/template, plus the raw import map.
    let imported_pkg_ids = resolver
        .filter(|r| !r.imported_package_ids.is_empty())
        .map(|r| r.imported_package_ids)
        .unwrap_or(&graph_pkg_ids);
    let mut imports: Vec<ImportEntry> = Vec::new();
    let mut import_of: HashMap<u64, u32> = HashMap::new();
    let mut pkg_import_of: HashMap<u64, u32> = HashMap::new();
    #[allow(clippy::too_many_arguments)]
    fn import_ref(
        v: u64,
        script: Option<&ScriptObjects>,
        imported_hashes: &[u64],
        imported_pkg_ids: &[u64],
        resolver: Option<&ZenImportResolver<'_>>,
        pkg_import_of: &mut HashMap<u64, u32>,
        imports: &mut Vec<ImportEntry>,
        import_of: &mut HashMap<u64, u32>,
        depth: u32,
    ) -> ObjectRef {
        match index_kind(v) {
            IndexKind::Null => ObjectRef::Null,
            IndexKind::Export(i) => ObjectRef::Export(i),
            IndexKind::Script(_) => {
                if let Some(&i) = import_of.get(&v) {
                    return ObjectRef::Import(i);
                }
                let (name, outer) = match script.and_then(|s| s.name(v)) {
                    Some((n, o)) => (n.to_string(), o),
                    None => (format!("ScriptObject_{v:016X}"), NULL_INDEX),
                };
                let outer_ref = if depth < 8 && outer != NULL_INDEX {
                    import_ref(
                        outer,
                        script,
                        imported_hashes,
                        imported_pkg_ids,
                        resolver,
                        pkg_import_of,
                        imports,
                        import_of,
                        depth + 1,
                    )
                } else {
                    ObjectRef::Null
                };
                let class_name = if name.starts_with("/Script/") {
                    "Package".to_string()
                } else if name.starts_with("Default__") {
                    "Object".to_string()
                } else {
                    "Class".to_string()
                };
                let i = imports.len() as u32;
                imports.push(ImportEntry {
                    class_package: "/Script/CoreUObject".into(),
                    class_name,
                    outer: outer_ref,
                    object_name: name,
                });
                import_of.insert(v, i);
                ObjectRef::Import(i)
            }
            IndexKind::Package(v) => {
                if let Some(&i) = import_of.get(&v) {
                    return ObjectRef::Import(i);
                }
                let pkg_idx = ((v >> 32) & 0x3FFF_FFFF) as usize;
                let hash_idx = (v & 0xFFFF_FFFF) as usize;
                let pkg_id = imported_pkg_ids.get(pkg_idx).copied();
                let pub_hash = imported_hashes.get(hash_idx).copied();
                let mut outer_ref = ObjectRef::Null;
                let mut object_name = format!("Import_{v:016X}");
                let mut class_name = "Class".to_string();
                if let (Some(pid), Some(res)) = (pkg_id, resolver) {
                    if let Some(pkg_path) = res.package_paths.get(&pid) {
                        let pkg_imp = *pkg_import_of.entry(pid).or_insert_with(|| {
                            let idx = imports.len() as u32;
                            imports.push(ImportEntry {
                                class_package: "/Script/CoreUObject".into(),
                                class_name: "Package".into(),
                                outer: ObjectRef::Null,
                                object_name: pkg_path.clone(),
                            });
                            idx
                        });
                        outer_ref = ObjectRef::Import(pkg_imp);
                        class_name = "Object".into();
                        if let Some(ph) = pub_hash {
                            object_name = (res.resolve_export)(pid, ph)
                                .unwrap_or_else(|| format!("Export_{ph:016X}"));
                        }
                    }
                }
                let i = imports.len() as u32;
                imports.push(ImportEntry {
                    class_package: "/Script/CoreUObject".into(),
                    class_name,
                    outer: outer_ref,
                    object_name,
                });
                import_of.insert(v, i);
                ObjectRef::Import(i)
            }
        }
    }
    for &v in &raw_imports {
        import_ref(
            v,
            script,
            &imported_public_export_hashes,
            imported_pkg_ids,
            resolver,
            &mut pkg_import_of,
            &mut imports,
            &mut import_of,
            0,
        );
    }
    let public_export_hashes: Vec<u64> = raw_exports.iter().map(|e| e.public_hash).collect();
    let exports: Vec<ExportEntry> = raw_exports
        .iter()
        .enumerate()
        .map(|(i, e)| ExportEntry {
            class: import_ref(
                e.class,
                script,
                &imported_public_export_hashes,
                imported_pkg_ids,
                resolver,
                &mut pkg_import_of,
                &mut imports,
                &mut import_of,
                0,
            ),
            super_field: import_ref(
                e.super_,
                script,
                &imported_public_export_hashes,
                imported_pkg_ids,
                resolver,
                &mut pkg_import_of,
                &mut imports,
                &mut import_of,
                0,
            ),
            archetype: import_ref(
                e.template,
                script,
                &imported_public_export_hashes,
                imported_pkg_ids,
                resolver,
                &mut pkg_import_of,
                &mut imports,
                &mut import_of,
                0,
            ),
            outer: import_ref(
                e.outer,
                script,
                &imported_public_export_hashes,
                imported_pkg_ids,
                resolver,
                &mut pkg_import_of,
                &mut imports,
                &mut import_of,
                0,
            ),
            object_name: e.name.clone(),
            flags: e.flags as u64,
            serial_size: e.size as i64,
            serial_offset: positions[i] as i64,
        })
        .collect();

    let unversioned = !s.has_versioning;
    if unversioned {
        // Zen packages are UE5 (UE4.26/4.27 IoStore uses another summary).
        let v = super::ue_version::default_version()
            .filter(|v| v.major >= 5)
            .unwrap_or(if ue53 {
                super::ue_version::ue(5, 3)
            } else {
                super::ue_version::ue(5, 1)
            });
        file_version_ue4 = v.file_version_ue4();
        file_version_ue5 = v.file_version_ue5();
    }
    let mut flags = s.flags;
    if unversioned {
        flags |= PKG_UNVERSIONED_PROPERTIES;
    }
    let header = PackageHeader {
        tag: super::PACKAGE_FILE_TAG,
        generation: EngineGeneration::Ue5,
        version: if file_version_ue5 != 0 {
            file_version_ue5
        } else {
            file_version_ue4
        },
        licensee_version: licensee,
        legacy_file_version: -8,
        file_version_ue4,
        file_version_ue5,
        total_header_size: s.header_size as i32,
        custom_versions: Vec::new(),
        folder_name: pkg_name.clone(),
        package_flags: flags,
        name_count: names.len() as i32,
        name_offset: 0,
        export_count: exports.len() as i32,
        export_offset: s.export_map as i32,
        import_count: imports.len() as i32,
        import_offset: s.import_map as i32,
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
    let names = names
        .into_iter()
        .map(|name| NameTableEntry {
            name,
            flags: 0,
            non_case_preserving_hash: 0,
            case_preserving_hash: 0,
        })
        .collect();
    Ok(ZenPackage {
        package: Package {
            header,
            names,
            imports,
            exports,
            reverse_bytes: false,
            source_dir: None,
        },
        name: pkg_name,
        legacy_offset_delta: s.cooked_header_size as i64 - s.header_size as i64,
        unversioned,
        public_export_hashes,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Builds a minimal UE5.3-layout zen package with one export of class
    /// `/Script/Engine.StaticMesh`, plus the matching script-object table.
    pub fn sample() -> (Vec<u8>, Vec<u8>) {
        fn batch(names: &[&str]) -> Vec<u8> {
            let mut b = Vec::new();
            b.extend((names.len() as u32).to_le_bytes());
            let bytes: usize = names.iter().map(|n| n.len()).sum();
            b.extend((bytes as u32).to_le_bytes());
            b.extend(NAME_HASH_ALGORITHM.to_le_bytes());
            for _ in names {
                b.extend(0u64.to_le_bytes());
            }
            for n in names {
                b.extend((n.len() as u16).to_be_bytes());
            }
            for n in names {
                b.extend(n.as_bytes());
            }
            b
        }
        let class_index: u64 = (1 << 62) | 0x1234;
        let engine_index: u64 = (1 << 62) | 0x99;
        let mut script = batch(&["/Script/Engine", "StaticMesh"]);
        script.extend(2u32.to_le_bytes());
        for (name, global, outer) in [
            (0u32, engine_index, NULL_INDEX),
            (1, class_index, engine_index),
        ] {
            script.extend(name.to_le_bytes());
            script.extend(0u32.to_le_bytes());
            script.extend(global.to_le_bytes());
            script.extend(outer.to_le_bytes());
            script.extend(NULL_INDEX.to_le_bytes());
        }

        let names = batch(&["/Game/Meshes/SM_Box", "SM_Box"]);
        let summary_len = 4 * 13;
        let import_map = summary_len + names.len();
        let export_map = import_map + 8;
        let bundles = export_map + EXPORT_ENTRY_SIZE;
        let header_size = bundles + 16;
        let payload = b"MESHDATA";
        let mut d = Vec::new();
        for v in [
            0u32,
            header_size as u32,
            0,
            0,
            0,
            header_size as u32,
            import_map as u32,
            import_map as u32,
            export_map as u32,
            bundles as u32,
            header_size as u32,
            header_size as u32,
            header_size as u32,
        ] {
            d.extend(v.to_le_bytes());
        }
        d.extend(&names);
        d.extend(class_index.to_le_bytes());
        // export entry
        d.extend(0u64.to_le_bytes());
        d.extend((payload.len() as u64).to_le_bytes());
        d.extend(1u32.to_le_bytes());
        d.extend(0u32.to_le_bytes());
        d.extend(NULL_INDEX.to_le_bytes()); // outer
        d.extend(class_index.to_le_bytes());
        d.extend(NULL_INDEX.to_le_bytes());
        d.extend(NULL_INDEX.to_le_bytes());
        d.extend(0u64.to_le_bytes());
        d.extend(0u32.to_le_bytes());
        d.resize(bundles, 0);
        d.extend([0u8; 16]);
        assert_eq!(d.len(), header_size);
        d.extend(payload);
        (d, script)
    }

    #[test]
    fn parses_ue53_zen_package_and_resolves_engine_class() {
        let (data, script) = sample();
        let script = ScriptObjects::parse(&script).unwrap();
        let z = parse_zen(&data, Some(&script)).unwrap();
        assert_eq!(z.name, "/Game/Meshes/SM_Box");
        assert!(z.unversioned);
        let e = &z.package.exports[0];
        assert_eq!(e.object_name, "SM_Box");
        assert_eq!(
            crate::assets::common::export_class_name(&z.package, e),
            "StaticMesh"
        );
        let s = e.serial_offset as usize;
        assert_eq!(&data[s..s + e.serial_size as usize], b"MESHDATA");
    }

    #[test]
    fn legacy_uasset_is_not_zen() {
        let mut d = super::super::PACKAGE_FILE_TAG.to_le_bytes().to_vec();
        d.resize(100, 0);
        assert!(!is_zen_package(&d));
        assert!(parse_zen(&[0u8; 100], None).is_err());
    }

    #[test]
    fn resolves_zen_package_import_refs_via_resolver() {
        // Build via sample() and patch in 1 ImportedPublicExportHash + 1 PackageImport.
        let (mut d, script) = sample();
        let script = ScriptObjects::parse(&script).unwrap();
        let pkg_id: u64 = 0xDEAD_BEEF_CAFE_0001;
        let pub_hash: u64 = 0x1122_3344_5566_7788;
        let pkg_import_ref: u64 = (2u64 << 62) | 0; // PackageIndex = 0, HashIndex = 0

        // Insert 8-byte ImportedPublicExportHash before ImportMap + replace raw_imports[0] (8 bytes) with pkg_import_ref.
        let old_import_map = u32::from_le_bytes(d[28..32].try_into().unwrap()) as usize;
        d.splice(old_import_map..old_import_map, pub_hash.to_le_bytes());
        d[old_import_map + 8..old_import_map + 16].copy_from_slice(&pkg_import_ref.to_le_bytes());
        for off in [4, 20, 28, 32, 36, 40, 44, 48] {
            let cur = u32::from_le_bytes(d[off..off + 4].try_into().unwrap());
            d[off..off + 4].copy_from_slice(&(cur + 8).to_le_bytes());
        }
        let export_map = u32::from_le_bytes(d[32..36].try_into().unwrap()) as usize;
        d[export_map + 56..export_map + 64].copy_from_slice(&0x9988u64.to_le_bytes());

        let package_paths = HashMap::from([(pkg_id, "/Game/Meshes/SM_Prop".to_string())]);
        let resolve =
            |pid: u64, ph: u64| (pid == pkg_id && ph == pub_hash).then(|| "SM_Prop".to_string());
        let resolver = ZenImportResolver {
            imported_package_ids: &[pkg_id],
            package_paths: &package_paths,
            resolve_export: &resolve,
        };
        let z = parse_zen_with_resolver(&d, Some(&script), Some(&resolver)).unwrap();
        assert_eq!(z.public_export_hashes, vec![0x9988]);
        assert_eq!(z.package.imports.len(), 4);
        assert_eq!(z.package.imports[0].object_name, "/Game/Meshes/SM_Prop");
        assert_eq!(z.package.imports[0].class_name, "Package");
        assert_eq!(z.package.imports[1].object_name, "SM_Prop");
        assert_eq!(z.package.imports[1].outer, ObjectRef::Import(0));
    }
}
