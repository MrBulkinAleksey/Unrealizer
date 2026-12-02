//! Serialized source rectangles for UE3 Texture2DComposite exports.

use crate::assets::common::PkgReader;
use crate::package::{ObjectRef, Package};

use super::{material, props};

pub(crate) struct Recipe {
    pub regions: Vec<Region>,
    pub max_size: u32,
    pub srgb: Option<bool>,
}

pub(crate) struct Region {
    pub source: ObjectRef,
    pub offset: [u32; 2],
    pub size: [u32; 2],
}

pub(crate) fn read_recipe(pkg: &Package, data: &[u8], index: usize) -> Option<Recipe> {
    let export = material::export_bytes(pkg, data, i32::try_from(index).ok()?.checked_add(1)?)?;
    let mut reader = PkgReader::new(export, pkg);
    props::skip_net_index(&mut reader).ok()?;
    let tags = material::tagged(pkg, export.get(reader.pos() as usize..)?)?;
    let mut recipe = Recipe {
        regions: Vec::new(),
        max_size: 0,
        srgb: None,
    };
    for (tag, payload) in tags {
        let mut reader = PkgReader::new(payload, pkg);
        match tag.name.as_str() {
            "MaxTextureSize" if tag.is_type("IntProperty") => {
                recipe.max_size = u32::try_from(reader.read_i32().ok()?).ok()?;
            }
            "SRGB" if tag.is_type("BoolProperty") => recipe.srgb = Some(tag.bool_value),
            "SourceRegions" if tag.is_type("ArrayProperty") => {
                let count = usize::try_from(reader.read_i32().ok()?).ok()?;
                let mut entries = payload.get(reader.pos() as usize..)?;
                // Every tagged array element has at least a None terminator.
                if count > entries.len() / 4 {
                    return None;
                }
                for _ in 0..count {
                    let (fields, len) = material::tagged_len(pkg, entries)?;
                    entries = entries.get(len..)?;
                    let mut region = Region {
                        source: ObjectRef::Null,
                        offset: [0; 2],
                        size: [0; 2],
                    };
                    for (field, value) in fields {
                        let mut reader = PkgReader::new(value, pkg);
                        match field.name.as_str() {
                            "Texture2D" if field.is_type("ObjectProperty") => {
                                region.source = ObjectRef::from_raw(reader.read_i32().ok()?);
                            }
                            "OffsetX" if field.is_type("IntProperty") => {
                                region.offset[0] = coordinate(&mut reader)?;
                            }
                            "OffsetY" if field.is_type("IntProperty") => {
                                region.offset[1] = coordinate(&mut reader)?;
                            }
                            "SizeX" if field.is_type("IntProperty") => {
                                region.size[0] = coordinate(&mut reader)?;
                            }
                            "SizeY" if field.is_type("IntProperty") => {
                                region.size[1] = coordinate(&mut reader)?;
                            }
                            _ => {}
                        }
                    }
                    if !region.source.is_null() && !region.size.contains(&0) {
                        recipe.regions.push(region);
                    }
                }
                if !entries.is_empty() {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(recipe)
}

fn coordinate(reader: &mut PkgReader<'_>) -> Option<u32> {
    u32::try_from(reader.read_i32().ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::fixtures::minimal_ue3_package;
    use crate::package::NameTableEntry;

    #[test]
    fn reads_tagged_source_regions_and_size_clamp() {
        let mut pkg = Package::parse(&minimal_ue3_package(512, "Texture2DComposite", "Atlas"))
            .expect("fixture package");
        for name in [
            "SourceRegions",
            "ArrayProperty",
            "Texture2D",
            "ObjectProperty",
            "OffsetX",
            "SizeX",
            "SizeY",
            "MaxTextureSize",
            "IntProperty",
        ] {
            pkg.names.push(NameTableEntry {
                name: name.into(),
                ..Default::default()
            });
        }
        let fname = |writer: &mut BinaryWriter, name: &str| {
            writer.write_i32(
                pkg.names
                    .iter()
                    .position(|entry| entry.name == name)
                    .unwrap() as i32,
            );
            writer.write_i32(0);
        };
        let tag = |writer: &mut BinaryWriter, name, kind, size| {
            fname(writer, name);
            fname(writer, kind);
            writer.write_i32(size);
            writer.write_i32(0);
        };
        let mut array = BinaryWriter::new();
        array.write_i32(1);
        for (name, kind, value) in [
            ("Texture2D", "ObjectProperty", -2),
            ("OffsetX", "IntProperty", 32),
            ("SizeX", "IntProperty", 64),
            ("SizeY", "IntProperty", 128),
        ] {
            tag(&mut array, name, kind, 4);
            array.write_i32(value);
        }
        fname(&mut array, "None");
        let array = array.into_bytes();
        let mut export = BinaryWriter::new();
        export.write_i32(0); // NetIndex
        tag(
            &mut export,
            "SourceRegions",
            "ArrayProperty",
            array.len() as i32,
        );
        export.write_bytes(&array);
        tag(&mut export, "MaxTextureSize", "IntProperty", 4);
        export.write_i32(256);
        fname(&mut export, "None");
        let export = export.into_bytes();
        pkg.exports[0].serial_offset = 0;
        pkg.exports[0].serial_size = export.len() as i64;

        let recipe = read_recipe(&pkg, &export, 0).unwrap();
        assert_eq!(recipe.max_size, 256);
        assert_eq!(recipe.regions.len(), 1);
        assert_eq!(recipe.regions[0].source, ObjectRef::Import(1));
        assert_eq!(recipe.regions[0].offset, [32, 0]);
        assert_eq!(recipe.regions[0].size, [64, 128]);
    }
}
