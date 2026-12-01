//! Generic UE1-3 property serialization: the self-describing `name + type +
//! size + value` records (glossary: "Property Tag") that make up the
//! editable fields of every `UObject`, terminated by a property named
//! `None`.
//!
//! `UObject::Serialize` always runs this property loop first; classes with
//! custom binary tails (e.g. `UTexture`'s `Mips` array) append their own
//! data immediately after the terminating `None`. Reaching that tail
//! correctly requires getting through this loop first, even for properties
//! nobody cares about — so every property is read generically here and
//! skipped by its declared byte size unless a caller asks for it by name.
//!
//! One layout is used for UE1, UE2, and UE3 alike, modeled on UE3's
//! `FPropertyTag` (the better-documented, more explicit encoding — see
//! `_config/prior-art.md`). UE1/UE2 are reported in some community
//! documentation to instead use a packed single-byte type/size encoding;
//! this implementation could not be verified against real UE1/UE2 package
//! samples (none exist in `test-assets/` — see `shared/test-packages.md`),
//! so the simpler, explicit-field encoding is used uniformly as a
//! best-effort assumption. This is the primary thing to validate first
//! once real UE1/UE2 `.u`/`.utx` samples are available: a wrong encoding
//! here would misread every property in those packages, though it fails
//! safely (a `ParseError`, not a panic or silent corruption of unrelated
//! data) rather than desyncing anything outside the property list itself.

use crate::binary::BinaryReader;
use crate::error::Result;
use crate::package::compact_index::read_compact_index;
use crate::package::name_table::{resolve_name, NameTableEntry};
use crate::package::primitives::FGuid;

#[derive(Debug, Clone, PartialEq)]
pub struct PropertyTag {
    pub name: String,
    pub prop_type: String,
    /// Present only when `prop_type == "StructProperty"`.
    pub struct_name: Option<String>,
    /// Present only when `prop_type == "ByteProperty"`: the enum type name,
    /// or `"None"` for a plain (non-enum) byte.
    pub enum_name: Option<String>,
    pub array_index: i32,
    /// Raw value bytes. Empty for `BoolProperty`, whose value is carried in
    /// `bool_value` instead (it has no separate byte payload on disk).
    pub value: Vec<u8>,
    pub bool_value: bool,
}

impl PropertyTag {
    pub fn as_i32(&self) -> Option<i32> {
        Some(i32::from_le_bytes(self.value.get(..4)?.try_into().ok()?))
    }

    pub fn as_byte(&self) -> Option<u8> {
        self.value.first().copied()
    }
}

/// Reads properties until the terminating `None`, skipping each value by
/// its declared size. Returns the properties in on-disk order.
pub fn read_property_list(
    r: &mut BinaryReader,
    names: &[NameTableEntry],
) -> Result<Vec<PropertyTag>> {
    let mut tags = Vec::new();
    loop {
        let name_offset = r.position();
        let name = resolve_name(names, read_compact_index(r)?, name_offset)?;
        if name == "None" {
            break;
        }

        let type_offset = r.position();
        let prop_type = resolve_name(names, read_compact_index(r)?, type_offset)?;

        let struct_name = if prop_type == "StructProperty" {
            let offset = r.position();
            Some(resolve_name(names, read_compact_index(r)?, offset)?)
        } else {
            None
        };

        let size = read_compact_index(r)?;
        let array_index = read_compact_index(r)?;

        let enum_name = if prop_type == "ByteProperty" {
            let offset = r.position();
            Some(resolve_name(names, read_compact_index(r)?, offset)?)
        } else {
            None
        };

        let (value, bool_value) = if prop_type == "BoolProperty" {
            (Vec::new(), r.read_u8()? != 0)
        } else {
            (r.read_bytes(size.max(0) as usize)?.to_vec(), false)
        };

        tags.push(PropertyTag {
            name,
            prop_type,
            struct_name,
            enum_name,
            array_index,
            value,
            bool_value,
        });
    }
    Ok(tags)
}

pub(crate) fn read_fname_ue4(r: &mut BinaryReader, names: &[NameTableEntry]) -> Result<String> {
    let offset = r.position();
    let index = r.read_i32()?;
    let _number = r.read_i32()?;
    resolve_name(names, index, offset)
}

/// UE4/5 property tag reading, for the "classic" tag format used by
/// essentially all real-world UE4 and UE4-era-UE5 content (a distinct,
/// much newer format — `EPropertyTagFlags`-based, gated behind the UE5
/// engine-version threshold `PROPERTY_TAG_COMPLETE_TYPE_NAME` — replaced
/// this in very recent UE5 releases and isn't implemented here).
///
/// Cross-checked directly against CUE4Parse's `FPropertyTag.cs` and
/// `FPropertyTagData.cs` (cloned locally for review), which caught two real
/// bugs in an earlier version of this function: the struct/enum/array
/// "tag data" extras are read *after* `Size`/`ArrayIndex`, not before, and
/// every tag — not just ones that opt in — carries a `HasPropertyGuid` flag
/// byte here (with a further 16-byte `FGuid` when it's set) that this
/// function was previously skipping entirely, desyncing every property
/// after the first one with any tag data at all.
///
/// The handful of version gates real UE4/5 applies to these fields
/// (`STRUCT_GUID_IN_PROPERTY_TAG`, `BYTEPROP_SERIALIZE_ENUM`,
/// `ARRAY_PROPERTY_INNER_TAGS`, `PROPERTY_TAG_SET_MAP_SUPPORT`,
/// `PROPERTY_GUID_IN_PROPERTY_TAG`) are all old/stable UE3-or-early-UE4
/// thresholds satisfied by any realistic modern asset, so they're treated
/// as unconditionally true here rather than tracked numerically — the one
/// simplification left in this function, and a far smaller one than what
/// it replaced. `FName`s are `i32` index + `i32` number pairs (not compact
/// indices, unlike UE1-3), and `Size`/`ArrayIndex` are plain `i32`.
pub fn read_property_list_ue4(
    r: &mut BinaryReader,
    names: &[NameTableEntry],
) -> Result<Vec<PropertyTag>> {
    let mut tags = Vec::new();
    loop {
        let name = read_fname_ue4(r, names)?;
        if name == "None" {
            break;
        }

        let prop_type = read_fname_ue4(r, names)?;
        let size = r.read_i32()?;
        let array_index = r.read_i32()?;

        let mut struct_name = None;
        let mut enum_name = None;
        let mut bool_value = false;
        match prop_type.as_str() {
            "StructProperty" => {
                struct_name = Some(read_fname_ue4(r, names)?);
                let _struct_guid = FGuid::read(r)?;
            }
            "BoolProperty" => {
                bool_value = r.read_u8()? != 0;
            }
            "ByteProperty" | "EnumProperty" => {
                enum_name = Some(read_fname_ue4(r, names)?);
            }
            "ArrayProperty" | "SetProperty" => {
                let _inner_type = read_fname_ue4(r, names)?;
            }
            "MapProperty" => {
                let _key_type = read_fname_ue4(r, names)?;
                let _value_type = read_fname_ue4(r, names)?;
            }
            "OptionalProperty" => {
                let _inner_type = read_fname_ue4(r, names)?;
            }
            _ => {}
        }

        let has_property_guid = r.read_u8()? != 0;
        if has_property_guid {
            let _property_guid = FGuid::read(r)?;
        }

        let value = if prop_type == "BoolProperty" {
            Vec::new()
        } else {
            r.read_bytes(size.max(0) as usize)?.to_vec()
        };

        tags.push(PropertyTag {
            name,
            prop_type,
            struct_name,
            enum_name,
            array_index,
            value,
            bool_value,
        });
    }
    Ok(tags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::binary::BinaryWriter;
    use crate::package::compact_index::write_compact_index;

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
    fn reads_int_bool_and_byte_enum_properties_then_stops_at_none() {
        // Names: 0=SizeX 1=IntProperty 2=bAlpha 3=BoolProperty 4=Format
        // 5=ByteProperty 6=ETextureFormat 7=None
        let ns = names(&[
            "SizeX",
            "IntProperty",
            "bAlpha",
            "BoolProperty",
            "Format",
            "ByteProperty",
            "ETextureFormat",
            "None",
        ]);

        let mut w = BinaryWriter::new();
        // SizeX: IntProperty, size=4, array_index=0, value=256
        write_compact_index(&mut w, 0);
        write_compact_index(&mut w, 1);
        write_compact_index(&mut w, 4);
        write_compact_index(&mut w, 0);
        w.write_i32(256);
        // bAlpha: BoolProperty, no size field is read as bytes, value=1
        write_compact_index(&mut w, 2);
        write_compact_index(&mut w, 3);
        write_compact_index(&mut w, 0); // size (unused for bool, but still present on disk)
        write_compact_index(&mut w, 0);
        w.write_u8(1);
        // Format: ByteProperty, enum ETextureFormat, size=1, value=3 (TEXF_DXT1)
        write_compact_index(&mut w, 4);
        write_compact_index(&mut w, 5);
        write_compact_index(&mut w, 1);
        write_compact_index(&mut w, 0);
        write_compact_index(&mut w, 6); // enum name index
        w.write_u8(3);
        // terminator
        write_compact_index(&mut w, 7);

        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let tags = read_property_list(&mut r, &ns).unwrap();

        assert_eq!(tags.len(), 3);
        assert_eq!(tags[0].name, "SizeX");
        assert_eq!(tags[0].as_i32(), Some(256));
        assert_eq!(tags[1].name, "bAlpha");
        assert!(tags[1].bool_value);
        assert_eq!(tags[2].name, "Format");
        assert_eq!(tags[2].enum_name.as_deref(), Some("ETextureFormat"));
        assert_eq!(tags[2].as_byte(), Some(3));

        // Cursor lands exactly after the terminator, nothing left unread.
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn empty_property_list_is_just_the_terminator() {
        let ns = names(&["None"]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0);
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert!(read_property_list(&mut r, &ns).unwrap().is_empty());
    }

    #[test]
    fn unknown_property_is_skipped_by_declared_size() {
        // A StructProperty ("Foo") we don't understand, sized 12 bytes
        // (e.g. a Vector we don't care about), followed by a real property
        // we do want — proves skip-by-size keeps the cursor in sync.
        let ns = names(&[
            "Location",
            "StructProperty",
            "Vector",
            "SizeX",
            "IntProperty",
            "None",
        ]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0); // Location
        write_compact_index(&mut w, 1); // StructProperty
        write_compact_index(&mut w, 2); // Vector
        write_compact_index(&mut w, 12); // size
        write_compact_index(&mut w, 0); // array index
        w.write_bytes(&[0xAAu8; 12]); // opaque struct bytes, never interpreted
        write_compact_index(&mut w, 3); // SizeX
        write_compact_index(&mut w, 4); // IntProperty
        write_compact_index(&mut w, 4); // size
        write_compact_index(&mut w, 0);
        w.write_i32(64);
        write_compact_index(&mut w, 5); // None

        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let tags = read_property_list(&mut r, &ns).unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].struct_name.as_deref(), Some("Vector"));
        assert_eq!(tags[1].as_i32(), Some(64));
    }

    #[test]
    fn truncated_property_list_errors_without_panic() {
        let ns = names(&["SizeX", "IntProperty"]);
        let mut w = BinaryWriter::new();
        write_compact_index(&mut w, 0);
        write_compact_index(&mut w, 1);
        write_compact_index(&mut w, 4);
        write_compact_index(&mut w, 0);
        w.write_u8(1); // only 1 of 4 declared value bytes present
        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        assert!(read_property_list(&mut r, &ns).is_err());
    }

    #[test]
    fn ue4_property_list_reads_fname_pairs_and_stops_at_none() {
        // 0=SizeX 1=IntProperty 2=None
        let ns = names(&["SizeX", "IntProperty", "None"]);
        let mut w = BinaryWriter::new();
        w.write_i32(0); // "SizeX" index
        w.write_i32(0); // number
        w.write_i32(1); // "IntProperty" index
        w.write_i32(0);
        w.write_i32(4); // size
        w.write_i32(0); // array index
        w.write_u8(0); // HasPropertyGuid = false
        w.write_i32(256);
        w.write_i32(2); // "None" index
        w.write_i32(0);

        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let tags = read_property_list_ue4(&mut r, &ns).unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].name, "SizeX");
        assert_eq!(tags[0].as_i32(), Some(256));
        assert_eq!(r.remaining(), 0);
    }

    #[test]
    fn ue4_property_list_reads_struct_with_guid_and_property_guid() {
        // 0=Location 1=StructProperty 2=Vector 3=Format 4=ByteProperty
        // 5=ETextureFormat 6=None
        let ns = names(&[
            "Location",
            "StructProperty",
            "Vector",
            "Format",
            "ByteProperty",
            "ETextureFormat",
            "None",
        ]);
        let mut w = BinaryWriter::new();

        // Location: StructProperty<Vector>, 12 bytes, no property guid.
        w.write_i32(0);
        w.write_i32(0); // "Location"
        w.write_i32(1);
        w.write_i32(0); // "StructProperty"
        w.write_i32(12); // size
        w.write_i32(0); // array index
        w.write_i32(2);
        w.write_i32(0); // struct name "Vector"
        FGuid::default().write(&mut w); // struct guid (16 bytes, all-zero)
        w.write_u8(0); // HasPropertyGuid = false
        w.write_bytes(&[0xAAu8; 12]); // opaque value, never interpreted

        // Format: ByteProperty<ETextureFormat>, 1 byte, WITH a property guid.
        w.write_i32(3);
        w.write_i32(0); // "Format"
        w.write_i32(4);
        w.write_i32(0); // "ByteProperty"
        w.write_i32(1); // size
        w.write_i32(0); // array index
        w.write_i32(5);
        w.write_i32(0); // enum name "ETextureFormat"
        w.write_u8(1); // HasPropertyGuid = true
        FGuid {
            a: 1,
            b: 2,
            c: 3,
            d: 4,
        }
        .write(&mut w);
        w.write_u8(7); // value byte

        w.write_i32(6);
        w.write_i32(0); // "None"

        let bytes = w.into_bytes();
        let mut r = BinaryReader::new(&bytes);
        let tags = read_property_list_ue4(&mut r, &ns).unwrap();
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].struct_name.as_deref(), Some("Vector"));
        assert_eq!(tags[1].enum_name.as_deref(), Some("ETextureFormat"));
        assert_eq!(tags[1].as_byte(), Some(7));
        assert_eq!(r.remaining(), 0);
    }
}
