//! `.usmap` type mappings (the community format written by Dumper-7,
//! UE4SS and FModel). Cooked UE5 games save properties *unversioned*: no
//! names or types on disk, just "property #12 of this class is present".
//! A `.usmap` dumped from the running game supplies the class layouts.
//!
//! Format per CUE4Parse `UsmapParser.cs` / `UsmapProperties.cs`.

use crate::archive::source::Cursor;
use crate::compression::decompress_named;
use crate::error::{ParseError, Result};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

const MAGIC: u16 = 0x30C4;

#[derive(Debug, Clone, PartialEq)]
pub enum PropType {
    Simple(String),
    Struct(String),
    Enum { inner: Box<PropType>, name: String },
    Array(Box<PropType>),
    Set(Box<PropType>),
    Optional(Box<PropType>),
    Map(Box<PropType>, Box<PropType>),
}

impl PropType {
    pub fn name(&self) -> &str {
        match self {
            PropType::Simple(s) => s,
            PropType::Struct(_) => "StructProperty",
            PropType::Enum { .. } => "EnumProperty",
            PropType::Array(_) => "ArrayProperty",
            PropType::Set(_) => "SetProperty",
            PropType::Optional(_) => "OptionalProperty",
            PropType::Map(..) => "MapProperty",
        }
    }
}

#[derive(Debug, Clone)]
pub struct PropInfo {
    pub name: String,
    pub ty: PropType,
    /// Position inside a fixed-size C array (`float Foo[3]`).
    pub array_index: usize,
}

#[derive(Debug, Clone)]
pub struct StructSchema {
    pub name: String,
    pub super_name: Option<String>,
    /// Number of property slots this struct adds (its own, not supers').
    pub property_count: usize,
    /// Slot -> property, for this struct's own slots.
    pub properties: HashMap<usize, PropInfo>,
}

#[derive(Debug, Default)]
pub struct Usmap {
    pub structs: HashMap<String, StructSchema>,
    pub enums: HashMap<String, Vec<(i64, String)>>,
}

const TYPE_NAMES: [&str; 37] = [
    "ByteProperty",
    "BoolProperty",
    "IntProperty",
    "FloatProperty",
    "ObjectProperty",
    "NameProperty",
    "DelegateProperty",
    "DoubleProperty",
    "ArrayProperty",
    "StructProperty",
    "StrProperty",
    "TextProperty",
    "InterfaceProperty",
    "MulticastDelegateProperty",
    "WeakObjectProperty",
    "LazyObjectProperty",
    "AssetObjectProperty",
    "SoftObjectProperty",
    "UInt64Property",
    "UInt32Property",
    "UInt16Property",
    "Int64Property",
    "Int16Property",
    "Int8Property",
    "MapProperty",
    "SetProperty",
    "EnumProperty",
    "FieldPathProperty",
    "OptionalProperty",
    "Utf8StrProperty",
    "AnsiStrProperty",
    "ClassProperty",
    "MulticastInlineDelegateProperty",
    "SoftClassProperty",
    "VerseStringProperty",
    "VerseDynamicProperty",
    "VerseFunctionProperty",
];

impl Usmap {
    pub fn open(path: &Path) -> Result<Self> {
        Self::parse(&std::fs::read(path)?)
    }

    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut c = Cursor::new(data);
        if c.u16()? != MAGIC {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "not a .usmap (bad magic)".into(),
            });
        }
        let version = c.u8()?;
        if version > 5 {
            return Err(ParseError::Unsupported(format!("usmap version {version}")));
        }
        if version >= 1 && c.u32()? != 0 {
            if version >= 5 {
                // FEngineVersion: u16 major, minor, patch, u32 changelist, FString branch
                c.bytes(10)?;
                c.fstring()?;
            }
            c.bytes(8)?; // package file versions
            let n = c.count(20)?;
            c.bytes(n * 20)?;
            c.u32()?; // net CL
        }
        const MAX_USMAP_UNCOMPRESSED: usize = 64 * 1024 * 1024;
        let method = c.u8()?;
        let comp = c.u32()? as usize;
        let size = c.u32()? as usize;
        if size > MAX_USMAP_UNCOMPRESSED {
            return Err(ParseError::InvalidData {
                offset: c.pos as u64,
                message: format!("usmap uncompressed size {size} exceeds limit"),
            });
        }
        let raw = c.bytes(comp)?;
        let body = match method {
            0 => raw.to_vec(),
            1 => decompress_named("Oodle", raw, size)?,
            2 => {
                let mut out = Vec::with_capacity(size.min(1024 * 1024));
                brotli_decompressor::Decompressor::new(raw, 4096)
                    .take((MAX_USMAP_UNCOMPRESSED + 1) as u64)
                    .read_to_end(&mut out)
                    .map_err(|e| ParseError::DecompressionFailed {
                        offset: 0,
                        message: format!("usmap brotli: {e}"),
                    })?;
                if out.len() > MAX_USMAP_UNCOMPRESSED {
                    return Err(ParseError::InvalidData {
                        offset: c.pos as u64,
                        message: "usmap brotli stream exceeds size limit".into(),
                    });
                }
                out
            }
            3 => decompress_named("Zstd", raw, size)?,
            m => return Err(ParseError::Unsupported(format!("usmap compression {m}"))),
        };
        Self::parse_body(&body, version)
    }

    fn parse_body(body: &[u8], version: u8) -> Result<Self> {
        let mut c = Cursor::new(body);
        let name_count = c.count(1)?;
        let mut names = Vec::with_capacity(name_count);
        for _ in 0..name_count {
            let len = if version >= 2 {
                c.u16()? as usize
            } else {
                c.u8()? as usize
            };
            names.push(String::from_utf8_lossy(c.bytes(len)?).into_owned());
        }
        let name = |c: &mut Cursor| -> Result<Option<String>> {
            let i = c.i32()?;
            if i < 0 {
                return Ok(None);
            }
            names
                .get(i as usize)
                .cloned()
                .map(Some)
                .ok_or(ParseError::IndexOutOfRange {
                    offset: c.pos as u64,
                    index: i as i64,
                    len: names.len(),
                })
        };
        let mut out = Usmap::default();
        let enum_count = c.u32()?;
        for _ in 0..enum_count {
            let en = name(&mut c)?.unwrap_or_default();
            let n = if version >= 3 {
                c.u16()? as usize
            } else {
                c.u8()? as usize
            };
            let mut vals = Vec::with_capacity(n);
            for j in 0..n {
                if version >= 4 {
                    let v = c.u64()? as i64;
                    vals.push((v, name(&mut c)?.unwrap_or_default()));
                } else {
                    vals.push((j as i64, name(&mut c)?.unwrap_or_default()));
                }
            }
            out.enums.entry(en).or_insert(vals);
        }
        fn prop_type(
            c: &mut Cursor,
            name: &dyn Fn(&mut Cursor) -> Result<Option<String>>,
            depth: usize,
        ) -> Result<PropType> {
            const MAX_DEPTH: usize = 64;
            if depth >= MAX_DEPTH {
                return Err(ParseError::InvalidData {
                    offset: c.pos as u64,
                    message: "usmap property type nesting exceeds limit".into(),
                });
            }
            let t = c.u8()?;
            Ok(match t {
                26 => {
                    let inner = prop_type(c, name, depth + 1)?;
                    PropType::Enum {
                        inner: Box::new(inner),
                        name: name(c)?.unwrap_or_default(),
                    }
                }
                9 => PropType::Struct(name(c)?.unwrap_or_default()),
                8 => PropType::Array(Box::new(prop_type(c, name, depth + 1)?)),
                25 => PropType::Set(Box::new(prop_type(c, name, depth + 1)?)),
                28 => PropType::Optional(Box::new(prop_type(c, name, depth + 1)?)),
                24 => {
                    let k = prop_type(c, name, depth + 1)?;
                    let v = prop_type(c, name, depth + 1)?;
                    PropType::Map(Box::new(k), Box::new(v))
                }
                t => PropType::Simple(
                    TYPE_NAMES
                        .get(t as usize)
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("UnknownProperty{t}")),
                ),
            })
        }
        let struct_count = c.u32()?;
        for _ in 0..struct_count {
            let sname = name(&mut c)?.unwrap_or_default();
            let super_name = name(&mut c)?;
            let property_count = c.u16()? as usize;
            let serializable = c.u16()? as usize;
            let mut properties = HashMap::new();
            for _ in 0..serializable {
                let index = c.u16()? as usize;
                let dim = c.u8()? as usize;
                let pname = name(&mut c)?.unwrap_or_default();
                let ty = prop_type(&mut c, &name, 0)?;
                for j in 0..dim.max(1) {
                    properties.insert(
                        index + j,
                        PropInfo {
                            name: pname.clone(),
                            ty: ty.clone(),
                            array_index: j,
                        },
                    );
                }
            }
            out.structs.insert(
                sname.clone(),
                StructSchema {
                    name: sname,
                    super_name,
                    property_count,
                    properties,
                },
            );
        }
        Ok(out)
    }

    /// The struct and its supers, base class first.
    pub fn chain(&self, name: &str) -> Vec<&StructSchema> {
        let mut chain = Vec::new();
        let mut cur = self.structs.get(name);
        while let Some(s) = cur {
            if chain.len() > 64 {
                break;
            }
            chain.push(s);
            cur = s.super_name.as_deref().and_then(|n| self.structs.get(n));
        }
        chain.reverse();
        chain
    }

    /// Property at flat unversioned slot `index` of `name`: the struct's
    /// own slots first, then its super's (CUE4Parse `Struct.TryGetValue`).
    pub fn property_at(&self, name: &str, index: usize) -> Option<&PropInfo> {
        let mut base = 0;
        for s in self.chain(name).into_iter().rev() {
            if index < base + s.property_count {
                return s.properties.get(&(index - base));
            }
            base += s.property_count;
        }
        None
    }

    pub fn enum_name(&self, enum_name: &str, value: i64) -> Option<&str> {
        self.enums
            .get(enum_name)?
            .iter()
            .find(|(v, _)| *v == value)
            .map(|(_, n)| n.as_str())
    }
}

static DEFAULT_PATH: Mutex<Option<PathBuf>> = Mutex::new(None);
static LOADED: OnceLock<Mutex<HashMap<PathBuf, Arc<Usmap>>>> = OnceLock::new();

/// Sets the `.usmap` used for unversioned packages (`--usmap`).
pub fn set_default_path(p: PathBuf) {
    *DEFAULT_PATH.lock().unwrap_or_else(|e| e.into_inner()) = Some(p);
}

/// Clears the `.usmap` path override (e.g. from GUI settings).
pub fn clear_default_path() {
    *DEFAULT_PATH.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Returns the `.usmap` path configured via `--usmap` / GUI (if any).
pub fn default_path() -> Option<PathBuf> {
    DEFAULT_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(|| std::env::var_os("UNREALIZER_USMAP").map(PathBuf::from))
}

/// The `.usmap` from `--usmap` / `UNREALIZER_USMAP`, loaded once.
pub fn default_mappings() -> Option<Result<Arc<Usmap>>> {
    let path = DEFAULT_PATH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(|| std::env::var_os("UNREALIZER_USMAP").map(PathBuf::from))?;
    let cache = LOADED.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(m) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&path) {
        return Some(Ok(m.clone()));
    }
    let loaded = Usmap::open(&path).map(Arc::new);
    if let Ok(m) = &loaded {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(path, m.clone());
    }
    Some(loaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_real_usmap_if_present() {
        let Some(p) = crate::test_support::test_asset(
            env!("CARGO_MANIFEST_DIR"),
            "ue5/cooked/Clay/Clay.usmap",
        ) else {
            eprintln!("skipping: Clay.usmap not present");
            return;
        };
        if !p.is_file() {
            return;
        }
        let m = Usmap::open(&p).unwrap();
        assert!(m.structs.contains_key("StaticMesh"));
        assert!(m.structs.contains_key("Object") || m.chain("StaticMesh").len() > 1);
    }
}
