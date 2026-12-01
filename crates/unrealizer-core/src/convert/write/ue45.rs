//! UE4/UE5-style package writer.
//!
//! Serializes a `ConvertedPackage` into a re-parseable UE4/UE5 `.uasset`.
//! Texture exports are cooked `UTexture2D` objects (`PF_B8G8R8A8`, inline
//! bulk mips) that the existing UE4 reader can round-trip. Material exports
//! still write a placeholder payload. Editor-source `SourceArt` is not
//! written; a companion PNG is the import path for UnrealEd.

use super::{ConvertedPackage, ExportEntry};
use crate::binary::BinaryWriter;
use crate::convert::material::MaterialFidelity;
use crate::error::Result;
use crate::ir::material::IrMaterial;
use crate::ir::texture::IrTexture;
use crate::package::primitives::write_fstring_fixed;
use crate::package::PACKAGE_FILE_TAG;
use std::collections::HashMap;

/// Byte offset of the cooked-texture `SkipOffset` i64 inside the export
/// payload: FName None (8) + object GUID bool (4) + two strip flags (4) +
/// bCooked (4) + pixel-format FName (8).
const COOKED_TEXTURE_SKIP_FIELD: usize = 28;

/// Summary versions written: UE4.27 (`LegacyFileVersion` -7, ue4 522,
/// licensee 0). See `stages/01-foundation/references/ue4-ue5-package-layout.md`.
const LEGACY_FILE_VERSION: i32 = -7;
const LEGACY_UE3_VERSION: i32 = 864;
const FILE_VERSION_UE4: i32 = 522;
/// `PKG_Cooked | PKG_FilterEditorOnly`: payloads are cooked, so the
/// editor-only LocalizationId, PersistentGuid and import PackageName are absent.
const PACKAGE_FLAGS: u32 = 0x0000_0200 | 0x8000_0000;
const ENGINE_BRANCH: &str = "++UE4+Release-4.27";

/// Counts and offsets the summary records; everything else is constant.
#[derive(Default)]
struct Summary {
    total_header_size: i32,
    name_count: i32,
    name_offset: i32,
    export_count: i32,
    export_offset: i32,
    import_count: i32,
    import_offset: i32,
    depends_offset: i32,
    bulk_data_start_offset: i64,
}

// ---- Package summary writing ----

/// `FPackageFileSummary` for LegacyFileVersion -7 / ue4 522, cooked. The
/// length does not depend on `s`, so `write_package` writes it once with
/// zero offsets to reserve the space and rewrites it when offsets are known.
fn write_summary(w: &mut BinaryWriter, s: &Summary) {
    w.write_u32(PACKAGE_FILE_TAG);
    w.write_i32(LEGACY_FILE_VERSION);
    w.write_i32(LEGACY_UE3_VERSION);
    w.write_i32(FILE_VERSION_UE4);
    w.write_i32(0); // FileVersionLicenseeUE (no FileVersionUE5 for -7)
    w.write_i32(0); // CustomVersionCount
    w.write_i32(s.total_header_size);
    write_fstring_fixed(w, "None"); // PackageName
    w.write_u32(PACKAGE_FLAGS);
    w.write_i32(s.name_count);
    w.write_i32(s.name_offset);
    w.write_i32(0); // GatherableTextDataCount
    w.write_i32(0); // GatherableTextDataOffset
    w.write_i32(s.export_count);
    w.write_i32(s.export_offset);
    w.write_i32(s.import_count);
    w.write_i32(s.import_offset);
    w.write_i32(s.depends_offset);
    w.write_i32(0); // SoftPackageReferencesCount
    w.write_i32(0); // SoftPackageReferencesOffset
    w.write_i32(0); // SearchableNamesOffset
    w.write_i32(0); // ThumbnailTableOffset
    w.write_bytes(&[0u8; 16]); // Guid
    w.write_i32(1); // GenerationCount
    w.write_i32(s.export_count);
    w.write_i32(s.name_count);
    for _ in 0..2 {
        // SavedByEngineVersion, then CompatibleWithEngineVersion: 4.27.0
        w.write_u16(4);
        w.write_u16(27);
        w.write_u16(0);
        w.write_u32(0); // changelist
        write_fstring_fixed(w, ENGINE_BRANCH);
    }
    w.write_u32(0); // CompressionFlags
    w.write_i32(0); // CompressedChunkCount
    w.write_u32(0); // PackageSource
    w.write_i32(0); // AdditionalPackagesToCook count
    w.write_i32(0); // AssetRegistryDataOffset
    w.write_i64(s.bulk_data_start_offset);
    w.write_i32(0); // WorldTileInfoDataOffset
    w.write_i32(0); // ChunkIDs count
    w.write_i32(0); // PreloadDependencyCount
    w.write_i32(0); // PreloadDependencyOffset
}

fn write_fname(w: &mut BinaryWriter, index: i32) {
    w.write_i32(index);
    w.write_i32(0);
}

fn name_index(names: &[String], name: &str) -> i32 {
    names.iter().position(|n| n == name).unwrap_or(0) as i32
}

fn rgba8_to_bgra8(pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(pixels.len());
    for chunk in pixels.chunks_exact(4) {
        out.extend_from_slice(&[chunk[2], chunk[1], chunk[0], chunk[3]]);
    }
    out
}

// ---- FName-style hash (FNV-1a, folded to u16) for name table entries ----

fn fnv1a_u16(data: &[u8]) -> u16 {
    let mut h: u32 = 0x811c9dc5;
    for &b in data {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    ((h ^ (h >> 16)) & 0xFFFF) as u16
}

fn name_hashes(name: &str) -> (u16, u16) {
    let upper = name.to_uppercase();
    (fnv1a_u16(upper.as_bytes()), fnv1a_u16(name.as_bytes()))
}

// ---- Name table writing ----

fn write_name_table(w: &mut BinaryWriter, names: &[String]) {
    for name in names {
        write_fstring_fixed(w, name);
        let (ncp, cp) = name_hashes(name);
        w.write_u16(ncp);
        w.write_u16(cp);
    }
}

// ---- Export table entry writing (104 bytes) ----

/// Writes one ue4 522 `FObjectExport` with a zero `SerialOffset` and
/// returns that field's position for backpatching.
fn write_export_entry(
    w: &mut BinaryWriter,
    class_raw: i32,
    super_raw: i32,
    archetype_raw: i32,
    outer_raw: i32,
    object_name_idx: i32,
    flags: u64,
    serial_size: i64,
) -> u64 {
    w.write_i32(class_raw); // ClassIndex (ObjectRef-encoded)
    w.write_i32(super_raw); // SuperIndex (ObjectRef-encoded)
    w.write_i32(archetype_raw); // TemplateIndex (ObjectRef-encoded)
    w.write_i32(outer_raw); // OuterIndex (ObjectRef-encoded)
    w.write_i32(object_name_idx); // ObjectName (FName Index)
    w.write_i32(0); // ObjectName (FName Number)
    w.write_u32(flags as u32); // ObjectFlags
    w.write_i64(serial_size); // SerialSize
    let serial_offset_pos = w.position();
    w.write_i64(0); // SerialOffset (patched)
    w.write_i32(0); // bForcedExport
    w.write_i32(0); // bNotForClient
    w.write_i32(0); // bNotForServer
    w.write_bytes(&[0u8; 16]); // PackageGuid
    w.write_u32(0); // PackageFlags
    w.write_i32(0); // bNotAlwaysLoadedForEditorGame
    w.write_i32((outer_raw == 0) as i32); // bIsAsset: top-level exports
    w.write_i32(-1); // FirstExportDependency (none)
    w.write_i32(0); // SerializationBeforeSerializationDependencies
    w.write_i32(0); // CreateBeforeSerializationDependencies
    w.write_i32(0); // SerializationBeforeCreateDependencies
    w.write_i32(0); // CreateBeforeCreateDependencies
    serial_offset_pos
}

// ---- Import table entry writing (28 bytes: cooked, no PackageName) ----

fn write_import_entry(
    w: &mut BinaryWriter,
    class_pkg_idx: i32,
    class_name_idx: i32,
    outer_raw: i32,
    object_name_idx: i32,
) {
    w.write_i32(class_pkg_idx); // ClassPackage (FName Index)
    w.write_i32(0); // ClassPackage (FName Number)
    w.write_i32(class_name_idx); // ClassName (FName Index)
    w.write_i32(0); // ClassName (FName Number)
    w.write_i32(outer_raw); // Outer (ObjectRef-encoded)
    w.write_i32(object_name_idx); // ObjectName (FName Index)
    w.write_i32(0); // ObjectName (FName Number)
}

// ---- Payload generation ----

/// Cooked `UTexture2D` export bytes matching `assets::ue4::texture::read_texture`.
///
/// Layout: empty property list (`None`) → no object GUID → `UTexture` and
/// `UTexture2D` strip flags → `bCooked` → one
/// `PF_B8G8R8A8` platform-data entry with inline bulk mips → terminating
/// `None` pixel-format FName. `SkipOffset` is stored as a payload-relative
/// position and relocated to an absolute file offset in `write_package`.
fn serialize_cooked_texture2d(texture: &IrTexture, names: &[String]) -> Result<Vec<u8>> {
    let none_idx = name_index(names, "None");
    let pf_idx = name_index(names, "PF_B8G8R8A8");
    let mut w = BinaryWriter::new();
    write_fname(&mut w, none_idx);
    w.write_i32(0); // UObject: no object GUID
    w.write_u16(0); // UTexture FStripDataFlags
    w.write_u16(0); // UTexture2D FStripDataFlags
    w.write_i32(1);
    write_fname(&mut w, pf_idx);
    let skip_pos = w.position();
    w.write_i64(0);
    w.write_i32(texture.width.max(1) as i32);
    w.write_i32(texture.height.max(1) as i32);
    w.write_u32(1);
    write_fstring_fixed(&mut w, "PF_B8G8R8A8");
    w.write_i32(0);
    w.write_i32(texture.mips.len() as i32);
    for mip in &texture.mips {
        mip.validate()?;
        let bgra = rgba8_to_bgra8(&mip.pixels);
        w.write_i32(1);
        w.write_u32(0);
        w.write_i32(bgra.len() as i32);
        w.write_u32(bgra.len() as u32);
        w.write_i64(-1);
        w.write_bytes(&bgra);
        w.write_i32(mip.width as i32);
        w.write_i32(mip.height as i32);
        w.write_i32(1);
    }
    let skip_at = w.position();
    w.patch_bytes(skip_pos, &(skip_at as i64).to_le_bytes());
    write_fname(&mut w, none_idx);
    Ok(w.into_bytes())
}

fn relocate_cooked_texture_skip(payload: &mut [u8], serial_offset: i64) {
    if payload.len() < COOKED_TEXTURE_SKIP_FIELD + 8 {
        return;
    }
    let relative = i64::from_le_bytes(
        payload[COOKED_TEXTURE_SKIP_FIELD..COOKED_TEXTURE_SKIP_FIELD + 8]
            .try_into()
            .expect("skip field is 8 bytes"),
    );
    let absolute = serial_offset + relative;
    payload[COOKED_TEXTURE_SKIP_FIELD..COOKED_TEXTURE_SKIP_FIELD + 8]
        .copy_from_slice(&absolute.to_le_bytes());
}

fn make_texture_payload(texture: &IrTexture, names: &[String]) -> Result<Vec<u8>> {
    serialize_cooked_texture2d(texture, names)
}

fn make_material_payload(_material: &IrMaterial) -> Result<Vec<u8>> {
    // UMaterial serialization (material graph, expressions, samplers, etc.)
    // is complex; for v1 write a minimal placeholder so the structure is real.
    Ok(vec![0x00u8; 8])
}

// ---- Name list construction ----

/// Build the ordered name list that the written package's name table needs.
/// Always includes "None" (folder name, index 0), "CoreUObject" (engine
/// package, index 1), the engine class names and super class names referenced
/// by the exports, and the export object names.
fn build_name_list(exports: &[ExportEntry]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();

    let mut add = |name: &str| -> usize {
        if let Some(&idx) = seen.get(name) {
            return idx;
        }
        let idx = names.len();
        names.push(name.to_string());
        seen.insert(name.to_string(), idx);
        idx
    };

    // Folder name (conventionally "None", name index 0)
    add("None");
    // Engine package name (referenced by import entries' ClassPackage)
    add("CoreUObject");

    // Engine class names and super class names referenced by exports
    for export in exports {
        match export.class_name.as_str() {
            "Texture2D" => {
                add("Texture2D");
                add("Texture");
                add("PF_B8G8R8A8");
            }
            "Material" => {
                add("Material");
                add("MaterialInterface");
            }
            other => {
                add(other);
                add(other); // super is the class itself for unknown classes
            }
        }
    }

    // Export object names
    for export in exports {
        add(&export.object_name);
    }

    names
}

// ---- Import index computation ----

/// Compute the import entries needed for the engine classes referenced by
/// `exports`, and return (import_entries, class_name -> import_index).
fn compute_imports(names: &[String]) -> (Vec<(String, String)>, HashMap<String, i32>) {
    let mut needed_imports: Vec<(String, String)> = Vec::new();
    let mut class_to_import_idx: HashMap<String, i32> = HashMap::new();

    // Candidate engine class imports (package, class_name)
    let candidates = [
        ("CoreUObject", "Texture2D"),
        ("CoreUObject", "Texture"),
        ("CoreUObject", "Material"),
        ("CoreUObject", "MaterialInterface"),
    ];

    // Add imports for class names that appear in the name table
    for (pkg_name, class_name) in candidates.iter() {
        if names.contains(&class_name.to_string()) {
            let idx = needed_imports.len() as i32;
            needed_imports.push((pkg_name.to_string(), class_name.to_string()));
            class_to_import_idx.insert(class_name.to_string(), idx);
        }
    }

    // Also add super class imports if the super class name is in the name table
    // but wasn't added as a primary class (e.g., Texture for Texture2D exports)
    for (pkg_name, class_name) in candidates.iter() {
        let class_name_owned = class_name.to_string();
        if !class_to_import_idx.contains_key(&class_name_owned) && names.contains(&class_name_owned)
        {
            let idx = needed_imports.len() as i32;
            needed_imports.push((pkg_name.to_string(), class_name_owned.clone()));
            class_to_import_idx.insert(class_name_owned, idx);
        }
    }

    (needed_imports, class_to_import_idx)
}

// ---- Main writer ----

pub fn write_package(pkg: &ConvertedPackage) -> Result<Vec<u8>> {
    // An empty package takes the same path: its name list is just
    // "None"/"CoreUObject" and its import/export tables are empty.
    let names = build_name_list(&pkg.export_entries);
    let (needed_imports, class_to_import_idx) = compute_imports(&names);
    let name_to_idx: HashMap<String, i32> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.clone(), i as i32))
        .collect();

    // Compute payloads from export entries
    let mut payloads: Vec<Vec<u8>> = Vec::new();
    for entry in &pkg.export_entries {
        let payload = if !entry.serialized_bytes.is_empty() {
            entry.serialized_bytes.clone()
        } else {
            match entry.class_name.as_str() {
                "Texture2D" => make_texture_payload(&IrTexture::new(""), &names)
                    .unwrap_or_else(|_| vec![0u8; 4]),
                "Material" => make_material_payload(&IrMaterial::new(&entry.object_name))
                    .unwrap_or_else(|_| vec![0u8; 8]),
                _ => vec![0u8; 8],
            }
        };
        payloads.push(payload);
    }

    // Layout (as UE saves it): summary, names, imports, exports, depends
    // map, export payloads. Offsets are the measured writer positions; the
    // summary is reserved first and rewritten in place at the end.
    let mut summary = Summary {
        name_count: names.len() as i32,
        export_count: pkg.export_entries.len() as i32,
        import_count: needed_imports.len() as i32,
        ..Default::default()
    };
    let mut w = BinaryWriter::new();
    write_summary(&mut w, &summary);

    // Name table
    summary.name_offset = w.position() as i32;
    write_name_table(&mut w, &names);

    // Import table
    summary.import_offset = w.position() as i32;
    for (pkg_name, class_name) in &needed_imports {
        let class_pkg_idx = name_to_idx.get(pkg_name).copied().unwrap_or(1);
        let class_name_idx = name_to_idx.get(class_name).copied().unwrap_or(0);
        let outer_raw = 0;
        let object_name_idx = class_name_idx;
        write_import_entry(
            &mut w,
            class_pkg_idx,
            class_name_idx,
            outer_raw,
            object_name_idx,
        );
    }

    // Export table
    summary.export_offset = w.position() as i32;
    let mut serial_offset_positions: Vec<u64> = Vec::new();
    for (i, entry) in pkg.export_entries.iter().enumerate() {
        let class_name = &entry.class_name;
        let object_name = &entry.object_name;

        let class_import_idx = class_to_import_idx.get(class_name).copied().unwrap_or(0);
        let super_name = match class_name.as_str() {
            "Texture2D" => "Texture",
            "Material" => "MaterialInterface",
            other => other,
        };
        let super_import_idx = class_to_import_idx
            .get(super_name)
            .copied()
            .unwrap_or(class_import_idx);

        let class_raw = -(class_import_idx as i32) - 1;
        let super_raw = -(super_import_idx as i32) - 1;
        let archetype_raw = 0;
        let outer_raw = 0;
        let object_name_idx = name_to_idx.get(object_name).copied().unwrap_or(0);
        let flags: u64 = 0x40;
        let serial_size = payloads[i].len() as i64;

        serial_offset_positions.push(write_export_entry(
            &mut w,
            class_raw,
            super_raw,
            archetype_raw,
            outer_raw,
            object_name_idx,
            flags,
            serial_size,
        ));
    }

    // Depends map: one empty TArray<FPackageIndex> per export.
    summary.depends_offset = w.position() as i32;
    for _ in &pkg.export_entries {
        w.write_i32(0);
    }

    // Export payloads; the header ends where the first one begins.
    summary.total_header_size = w.position() as i32;
    for (i, mut data) in payloads.into_iter().enumerate() {
        let serial_offset = w.position() as i64;
        w.patch_bytes(serial_offset_positions[i], &serial_offset.to_le_bytes());
        if pkg.export_entries[i].class_name == "Texture2D" {
            relocate_cooked_texture_skip(&mut data, serial_offset);
        }
        w.write_bytes(&data);
    }

    summary.bulk_data_start_offset = w.position() as i64;
    let mut summary_bytes = BinaryWriter::new();
    write_summary(&mut summary_bytes, &summary);
    w.patch_bytes(0, &summary_bytes.into_bytes());

    Ok(w.into_bytes())
}

// ---- Materialize functions ----

pub fn materialize_material(
    source_path: impl Into<String>,
    material: &IrMaterial,
) -> Result<ConvertedPackage> {
    let source_path: String = source_path.into();
    let fidelity = MaterialFidelity::from(material);
    let mut pkg = ConvertedPackage::new("ue45", &source_path);
    pkg.note("UE4/UE5 material writer is a v1 target and is not implemented yet. See PROGRESS.md.");
    for n in &fidelity.notes {
        pkg.push_warning(n.clone());
    }
    pkg.name_map.push(material.name.clone());
    let payload = make_material_payload(material)?;
    pkg.add_export(ExportEntry {
        class_name: "Material".to_string(),
        object_name: material.name.clone(),
        path_name: format!("{}/{}", material.name, material.name),
        serialized_bytes: payload,
    });
    Ok(pkg)
}

pub fn materialize_texture(
    source_path: impl Into<String>,
    texture: &IrTexture,
) -> Result<ConvertedPackage> {
    let source_path: String = source_path.into();
    let mut pkg = ConvertedPackage::new("ue45", &source_path);
    pkg.note(
        "Cooked UE4 Texture2D (PF_B8G8R8A8, inline mips). Editor-source SourceArt is not written; import the companion PNG in UnrealEd if the editor must load this.",
    );
    pkg.add_export(ExportEntry {
        class_name: "Texture2D".to_string(),
        object_name: texture.name.clone(),
        path_name: format!("{}/{}", texture.name, texture.name),
        serialized_bytes: Vec::new(),
    });
    let names = build_name_list(&pkg.export_entries);
    pkg.name_map = names.clone();
    let payload = make_texture_payload(texture, &names)?;
    pkg.export_entries[0].serialized_bytes = payload;
    Ok(pkg)
}

// ---- Public write functions ----

pub fn write_material(
    source_path: impl Into<String>,
    material: &IrMaterial,
) -> Result<ConvertedPackage> {
    let mut pkg = materialize_material(source_path, material)?;
    let bytes = write_package(&pkg)?;
    pkg.set_body(bytes);
    Ok(pkg)
}

pub fn write_texture(
    source_path: impl Into<String>,
    texture: &IrTexture,
) -> Result<ConvertedPackage> {
    let mut pkg = materialize_texture(source_path, texture)?;
    let bytes = write_package(&pkg)?;
    pkg.set_body(bytes);
    Ok(pkg)
}

// ---- Tests ----

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::material::IrMaterial;
    use crate::ir::texture::IrTexture;

    #[test]
    fn write_package_produces_a_reparseable_header() {
        let m = IrMaterial::new("M");
        let pkg = materialize_material("src.uasset", &m).unwrap();
        let bytes = write_package(&pkg).unwrap();
        assert!(
            bytes.len() >= 64,
            "header + tables should be at least 64 bytes, got {}",
            bytes.len()
        );
        assert_eq!(&bytes[0..4], &PACKAGE_FILE_TAG.to_le_bytes());
    }

    #[test]
    fn name_table_is_written_for_a_material() {
        let m = IrMaterial::new("TestMat");
        let pkg = materialize_material("src.uasset", &m).unwrap();
        assert!(pkg.name_map.contains(&"TestMat".to_string()));
        let bytes = write_package(&pkg).unwrap();
        eprintln!("bytes len: {}", bytes.len());
        eprintln!("first 100 bytes: {:02x?}", &bytes[..bytes.len().min(100)]);
        let parsed = crate::package::Package::parse(&bytes).unwrap();
        // Name table: "None", "CoreUObject", "Material", "MaterialInterface", "TestMat" = 5 entries
        assert_eq!(parsed.header.name_count, 5);
    }

    #[test]
    fn export_table_is_written_for_a_material() {
        let m = IrMaterial::new("TestMat");
        let pkg = materialize_material("src.uasset", &m).unwrap();
        let bytes = write_package(&pkg).unwrap();
        let parsed = crate::package::Package::parse(&bytes).unwrap();
        assert_eq!(parsed.header.export_count, 1);
        assert_eq!(parsed.exports[0].object_name, "TestMat");
    }

    #[test]
    fn write_material_returns_a_package_with_a_body() {
        let m = IrMaterial::new("M");
        let pkg = write_material("src.uasset", &m).unwrap();
        assert_eq!(pkg.target, "ue45");
        assert!(!pkg.body_bytes.is_empty());
        assert!(pkg.fidelity_note.is_some());
        assert_eq!(pkg.errors.len(), 0);
    }

    #[test]
    fn write_texture_returns_a_package_with_a_body() {
        let t = IrTexture::new("T");
        let pkg = write_texture("src.utx", &t).unwrap();
        assert_eq!(pkg.target, "ue45");
        assert!(!pkg.body_bytes.is_empty());
        assert!(pkg.fidelity_note.is_some());
        assert_eq!(pkg.errors.len(), 0);
    }

    #[test]
    fn round_trip_material_package_parse_works() {
        let m = IrMaterial::new("RoundTripMat");
        let pkg = write_material("src.uasset", &m).unwrap();
        let bytes = pkg.body_bytes;
        let parsed = crate::package::Package::parse(&bytes).unwrap();
        assert_eq!(parsed.exports[0].object_name, "RoundTripMat");
        assert_eq!(
            parsed.exports[0].class,
            crate::package::ObjectRef::Import(0)
        );
    }

    #[test]
    fn round_trip_texture_package_parse_works() {
        let mut t = IrTexture::new("RoundTripTex");
        // Add a base mip so the texture payload is non-empty
        t.push_mip(crate::ir::texture::IrTextureMip::new(2, 2, vec![255u8; 16]).unwrap())
            .unwrap();
        let pkg = write_texture("src.utx", &t).unwrap();
        let bytes = pkg.body_bytes;
        let parsed = crate::package::Package::parse(&bytes).unwrap();
        assert_eq!(parsed.exports[0].object_name, "RoundTripTex");
        assert_eq!(
            parsed.exports[0].class,
            crate::package::ObjectRef::Import(0)
        );
        // Verify the payload is present (serial_size > 0)
        assert!(parsed.exports[0].serial_size > 0);
    }

    #[test]
    fn texture_package_uses_the_exact_ue427_cooked_layout() {
        let mut t = IrTexture::new("LayoutTex");
        t.push_mip(crate::ir::texture::IrTextureMip::new(2, 2, vec![7u8; 16]).unwrap())
            .unwrap();
        let bytes = write_texture("src.utx", &t).unwrap().body_bytes;

        let mut r = crate::binary::BinaryReader::new(&bytes);
        let header = crate::package::PackageHeader::parse(&mut r).unwrap();
        assert_eq!(
            r.position(),
            header.name_offset as u64,
            "summary ends at NameOffset"
        );
        assert_eq!(header.legacy_file_version, -7);
        assert_eq!(header.file_version_ue4, 522);
        assert_eq!(header.package_flags, PACKAGE_FLAGS);
        let depends = header.depends_offset.unwrap();
        assert_eq!(
            depends - header.export_offset,
            104 * header.export_count,
            "export table is 104 bytes per export"
        );
        assert_eq!(
            header.export_offset - header.import_offset,
            28 * header.import_count
        );

        let parsed = crate::package::Package::parse(&bytes).unwrap();
        assert_eq!(parsed.exports[0].object_name, "LayoutTex");
        assert_eq!(
            parsed.exports[0].serial_offset,
            header.total_header_size as i64
        );
        assert_eq!(
            parsed.exports[0].serial_offset + parsed.exports[0].serial_size,
            bytes.len() as i64
        );
        let read = crate::assets::read_texture(&bytes, &parsed, 0).unwrap();
        assert_eq!(read.base().unwrap().pixels, vec![7u8; 16]);
    }

    #[test]
    fn empty_package_summary_ends_at_name_offset() {
        let pkg = ConvertedPackage::new("ue45", "src.uasset");
        let bytes = write_package(&pkg).unwrap();
        let mut r = crate::binary::BinaryReader::new(&bytes);
        let header = crate::package::PackageHeader::parse(&mut r).unwrap();
        assert_eq!(r.position(), header.name_offset as u64);
        let parsed = crate::package::Package::parse(&bytes).unwrap();
        assert_eq!(parsed.names.len(), 2);
        assert!(parsed.exports.is_empty());
        assert_eq!(header.total_header_size as usize, bytes.len());
    }

    #[test]
    fn blend_mode_default_is_opaque() {
        let m = IrMaterial::new("X");
        assert_eq!(m.blend_mode, crate::convert::material::BlendMode::Opaque);
    }

    #[test]
    fn cooked_texture_round_trips_rgba8_mips_through_the_ue4_reader() {
        let pixels = vec![
            10u8, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 100, 110, 120, 255,
        ];
        let mut t = IrTexture::new("RoundTripTex");
        t.push_mip(crate::ir::texture::IrTextureMip::new(2, 2, pixels.clone()).unwrap())
            .unwrap();
        let pkg = write_texture("src.utx", &t).unwrap();
        let parsed = crate::package::Package::parse(&pkg.body_bytes).unwrap();
        let read = crate::assets::read_texture(&pkg.body_bytes, &parsed, 0).unwrap();
        assert_eq!(read.name, "RoundTripTex");
        assert_eq!(read.width, 2);
        assert_eq!(read.height, 2);
        assert_eq!(read.base().unwrap().pixels, pixels);
    }
}
