//! Cross-format conversion helpers operating on IR types.

pub mod character;
pub mod map;
pub mod material;
pub mod provenance;
pub mod texture;
mod ut3_composite;
pub mod validate;
pub mod write;

pub use crate::convert::validate::validate_closure;
use crate::convert::write::ue45::{write_material, write_texture};
use crate::convert::write::ConvertedPackage;
use crate::error::{ParseError, Result};

/// Convert a material to the requested target engine/format.
pub fn convert_material(
    source: &std::path::Path,
    material: &crate::ir::material::IrMaterial,
    target: &str,
) -> Result<crate::ConvertedPackage> {
    let source_s = source.display().to_string();
    match target {
        "ue45" => write_material(&source_s, material),
        _ => Err(ParseError::NotImplemented {
            offset: 0,
            message: format!("material conversion target `{target}` is not implemented yet"),
        }),
    }
}

/// Convert a texture to the requested target engine/format.
pub fn convert_texture(
    source: &std::path::Path,
    texture: &crate::ir::texture::IrTexture,
    target: &str,
) -> Result<ConvertedPackage> {
    let source_s = source.display().to_string();
    match target {
        "ue45" => write_texture(&source_s, texture),
        _ => Err(ParseError::NotImplemented {
            offset: 0,
            message: format!("texture conversion target `{target}` is not implemented yet"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use crate::convert::provenance::Provenance;
    use crate::package::{build_minimal_ue1_package, Package};

    /// Regression: a convert attempt on a real parsed package must attach
    /// provenance — it must not collapse to `{None}` just because the convert
    /// path hasn't finished implementing every target yet.
    ///
    /// The `build_minimal_ue1_package` helper builds a UE1 package with one
    /// export named "MyThing". We read its provenance via
    /// `Provenance::from_package` and assert the fields that are knowable from
    /// the source package are populated.
    #[test]
    fn convert_provenance_is_attached_for_a_real_source_package() {
        let raw = build_minimal_ue1_package();
        let pkg = Package::parse(&raw).unwrap();
        let routed_name = pkg.exports.first().map(|e| e.object_name.as_str()).unwrap();

        let prov = Provenance::from_package("source.uasset", &pkg, routed_name);
        assert_eq!(prov.source, "source.uasset");
        // Engine is knowable from the parsed header.
        assert_eq!(prov.engine.as_deref(), Some("UE1"));
        // Class is knowable from the first export's class reference.
        assert!(prov.class.is_some());
        // Resolution must not be the placeholder sentinel.
        assert_ne!(prov.resolution, "placeholder");
    }

    /// When `from_package` is handed a package whose first export points at an
    /// import (a common UE1/UE2 texture pattern where the class is an imported
    /// `Texture` / `Texture2D`), the class field must still resolve to a string
    /// rather than silently returning `None`.
    #[test]
    fn convert_provenance_resolves_imported_class() {
        let raw = build_minimal_ue1_package();
        let pkg = Package::parse(&raw).unwrap();
        // In `build_minimal_ue1_package`, the first export's class is
        // `ObjectRef::Import(0)` pointing at the "Core" import.
        let routed_name = pkg.exports.first().map(|e| e.object_name.as_str()).unwrap();
        let prov = Provenance::from_package("source.uasset", &pkg, routed_name);
        assert_eq!(prov.class.as_deref(), Some("Core"));
    }

    /// A package that does not contain the routed name still yields a
    /// provenance record with the machine-readable fields it *can* extract
    /// (engine, source path), even though `class` is `None` because the export
    /// was not found.
    #[test]
    fn convert_provenance_produces_partial_record_when_export_is_missing() {
        let raw = build_minimal_ue1_package();
        let pkg = Package::parse(&raw).unwrap();
        let prov = Provenance::from_package("source.uasset", &pkg, "NoSuchExport");
        assert_eq!(prov.source, "source.uasset");
        assert_eq!(prov.engine.as_deref(), Some("UE1"));
        assert!(prov.class.is_none());
        assert_ne!(prov.resolution, "placeholder");
    }

    /// `Provenance::placeholder` is the fallback the convert path can return
    /// when it can't even open the source package. It must be distinguishable
    /// from a real provenance record so the CLI can report "unable to extract
    /// provenance" rather than silently emitting an empty object.
    #[test]
    fn convert_provenance_placeholder_is_distinguishable_from_real() {
        let prov = Provenance::placeholder("source.uasset");
        assert_eq!(prov.source, "source.uasset");
        assert!(prov.engine.is_none());
        assert!(prov.class.is_none());
        assert!(prov.source_format.is_none());
        assert_eq!(prov.resolution, "placeholder");
    }
}
