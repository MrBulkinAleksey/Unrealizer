//! Plain-language diagnosis for package files, aimed at community/mod
//! content: what a package holds, and when it can't be read, why, in words a
//! modder can act on (with the parser's technical error kept alongside).

use std::path::Path;

use serde::Serialize;

use crate::assets::common::export_class_name;
use crate::binary::BinaryReader;
use crate::error::ParseError;
use crate::package::{EngineGeneration, ObjectRef, Package, PackageHeader, PACKAGE_FILE_TAG};

/// File extensions that hold (or wrap) Unreal packages, lower case.
pub const PACKAGE_EXTENSIONS: &[&str] = &[
    // UE1/UE2: code, textures, sounds, music, static meshes, characters, maps
    "u", "utx", "uax", "umx", "usx", "ukx", "unr", "ut2", "un2", "uvx", "upx",
    // Redirect-server compressed packages
    "uz", "uz2", // UE3
    "upk", "udk", "ut3", "xxx", // UE4/UE5
    "uasset", "umap", // Mod installer archives (reported, not converted)
    "umod", "ut2mod", "ut4mod",
];

/// Whether `path` has one of [`PACKAGE_EXTENSIONS`].
pub fn is_package_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .is_some_and(|e| PACKAGE_EXTENSIONS.contains(&e.as_str()))
}

/// Why a file couldn't be read, for people rather than parsers.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Problem {
    /// One or two sentences on what is wrong.
    pub summary: String,
    /// What the user can do about it, when there is something.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// The underlying parser error, for bug reports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub technical: Option<String>,
}

impl Problem {
    fn new(summary: impl Into<String>, hint: Option<&str>, technical: Option<String>) -> Self {
        Problem {
            summary: summary.into(),
            hint: hint.map(str::to_string),
            technical,
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.summary)?;
        if let Some(hint) = &self.hint {
            write!(f, "\n  What to do: {hint}")?;
        }
        if let Some(technical) = &self.technical {
            write!(f, "\n  Details: {technical}")?;
        }
        Ok(())
    }
}

/// What Unrealizer can turn an export into, by its class name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportKind {
    Map,
    /// Skeletal mesh (UE2/UE3 characters and weapons).
    SkeletalMesh,
    /// UE1 vertex-animated mesh (`LodMesh` / `Mesh`).
    VertexMesh,
    StaticMesh,
    Texture,
    /// UE1/UE2 `FractalTexture` family, generated while the game runs.
    ProceduralTexture,
    Sound,
    Music,
    /// UnrealScript class.
    Class,
    Other,
}

impl ExportKind {
    pub fn of_class(class: &str) -> Self {
        match class {
            "Level" => Self::Map,
            "SkeletalMesh" => Self::SkeletalMesh,
            "LodMesh" | "Mesh" => Self::VertexMesh,
            "StaticMesh" => Self::StaticMesh,
            "Texture" | "Texture2D" | "TextureCube" | "Cubemap" => Self::Texture,
            "FractalTexture" | "FireTexture" | "WaterTexture" | "WaveTexture" | "WetTexture"
            | "IceTexture" => Self::ProceduralTexture,
            "Sound" | "SoundNodeWave" | "SoundWave" => Self::Sound,
            "Music" => Self::Music,
            "Class" => Self::Class,
            _ => Self::Other,
        }
    }
}

/// `(export index, kind)` for every export.
pub fn export_kinds(pkg: &Package) -> Vec<(usize, ExportKind)> {
    pkg.exports
        .iter()
        .enumerate()
        .map(|(i, e)| {
            // A UClass export has no class reference (UEViewer: a null
            // ClassIndex means `Class`), so its class name reads `<none>`.
            if e.class == ObjectRef::Null && !e.object_name.eq_ignore_ascii_case("None") {
                (i, ExportKind::Class)
            } else {
                (i, ExportKind::of_class(&export_class_name(pkg, e)))
            }
        })
        .collect()
}

/// Export names in a package, grouped by what Unrealizer can convert them to.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct PackageContents {
    pub maps: Vec<String>,
    /// Skeletal meshes (UE2/UE3 characters and weapons).
    pub skeletal_meshes: Vec<String>,
    /// UE1 vertex-animated meshes (`LodMesh` / `Mesh`).
    pub vertex_meshes: Vec<String>,
    pub static_meshes: Vec<String>,
    pub textures: Vec<String>,
    pub sounds: Vec<String>,
    pub music: Vec<String>,
    /// Fire/water/wave/ice textures generated at run time.
    pub procedural_textures: usize,
    /// UnrealScript classes (code packages).
    pub classes: usize,
    /// Everything else (materials, animations, actors, ...).
    pub other: usize,
}

impl PackageContents {
    pub fn of(pkg: &Package) -> Self {
        let mut c = PackageContents::default();
        for (i, kind) in export_kinds(pkg) {
            let name = pkg.exports[i].object_name.clone();
            match kind {
                ExportKind::Map => c.maps.push(name),
                ExportKind::SkeletalMesh => c.skeletal_meshes.push(name),
                ExportKind::VertexMesh => c.vertex_meshes.push(name),
                ExportKind::StaticMesh => c.static_meshes.push(name),
                ExportKind::Texture => c.textures.push(name),
                ExportKind::ProceduralTexture => c.procedural_textures += 1,
                ExportKind::Sound => c.sounds.push(name),
                ExportKind::Music => c.music.push(name),
                ExportKind::Class => c.classes += 1,
                ExportKind::Other => c.other += 1,
            }
        }
        c
    }

    /// Short human description, e.g. "1 map, 12 textures".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        let mut add = |n: usize, one: &str, many: &str| {
            if n > 0 {
                parts.push(format!("{n} {}", if n == 1 { one } else { many }));
            }
        };
        add(self.maps.len(), "map", "maps");
        add(
            self.skeletal_meshes.len(),
            "skeletal mesh",
            "skeletal meshes",
        );
        add(self.vertex_meshes.len(), "vertex mesh", "vertex meshes");
        add(self.static_meshes.len(), "static mesh", "static meshes");
        add(self.textures.len(), "texture", "textures");
        add(self.sounds.len(), "sound", "sounds");
        add(self.music.len(), "music track", "music tracks");
        add(
            self.procedural_textures,
            "procedural texture",
            "procedural textures",
        );
        add(self.classes, "script class", "script classes");
        if parts.is_empty() {
            "nothing convertible".to_string()
        } else {
            parts.join(", ")
        }
    }
}

/// Names of the packages this one imports from (top-level `Package`
/// imports), e.g. `Engine`, `Core`, or another mod's `MyModTextures`.
pub fn dependencies(pkg: &Package) -> Vec<String> {
    let mut deps: Vec<String> = pkg
        .imports
        .iter()
        .filter(|i| i.outer == ObjectRef::Null && i.class_name.eq_ignore_ascii_case("Package"))
        .map(|i| i.object_name.clone())
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case("None"))
        .collect();
    deps.sort_by_key(|d| d.to_ascii_lowercase());
    deps.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    deps
}

/// Read and parse a package, turning any failure into a [`Problem`].
pub fn open_package(path: &Path) -> Result<(Package, Vec<u8>), Problem> {
    let data = read_bytes(path)?;
    match Package::parse(&data) {
        Ok(pkg) => Ok((pkg, data)),
        Err(err) => Err(explain(path, &data, &err)),
    }
}

/// [`Package::read_bytes`] with read/decompression failures explained.
pub fn read_bytes(path: &Path) -> Result<Vec<u8>, Problem> {
    Package::read_bytes(path).map_err(|e| {
        let technical = Some(e.to_string());
        if e.kind() == std::io::ErrorKind::NotFound {
            Problem::new("The file doesn't exist.", Some("Check the path."), technical)
        } else if e.kind() == std::io::ErrorKind::PermissionDenied {
            Problem::new(
                "Unrealizer isn't allowed to read this file.",
                Some("Check the file's permissions."),
                technical,
            )
        } else if crate::compression::uz2::is_uz2_path(path) {
            Problem::new(
                "This .uz2 redirect file is damaged: its compressed data doesn't unpack.",
                Some("Download it again, or use the uncompressed package from the mod's own download."),
                technical,
            )
        } else {
            Problem::new("The file couldn't be read from disk.", None, technical)
        }
    })
}

/// Explain why `data` (the bytes of `path`) failed to parse with `err`.
pub fn explain(path: &Path, data: &[u8], err: &ParseError) -> Problem {
    let technical = Some(err.to_string());
    if data.is_empty() {
        return Problem::new(
            "The file is empty (0 bytes).",
            Some("Download or copy it again."),
            technical,
        );
    }
    if !has_package_tag(data) {
        let (summary, hint) = explain_foreign(path, data);
        return Problem::new(summary, hint, technical);
    }

    let Ok(header) = PackageHeader::parse(&mut BinaryReader::new(data)) else {
        return if matches!(err, ParseError::UnexpectedEof { .. }) {
            Problem::new(
                "The file is cut off before the end of its header, so it's incomplete.",
                Some("Download or copy it again."),
                technical,
            )
        } else {
            Problem::new(
                "This looks like an Unreal package, but its header is damaged or uses a layout Unrealizer doesn't know.",
                Some(REPORT_HINT),
                technical,
            )
        };
    };
    let ident = identify(&header);

    if let Some(missing) = missing_bytes(&header, data.len()) {
        return Problem::new(
            format!(
                "This {ident} is incomplete: it should be at least {missing} bytes longer than it is."
            ),
            Some("Download or copy it again; a partial download or a failed unzip usually causes this."),
            technical,
        );
    }

    match err {
        ParseError::UnsupportedVersion { version, .. } => Problem::new(
            format!("This {ident} uses file version {version}, which Unrealizer doesn't support yet."),
            Some(REPORT_HINT),
            technical,
        ),
        ParseError::UnsupportedCompression { codec } => Problem::new(
            format!("This {ident} is compressed with {codec}, which Unrealizer can't unpack yet."),
            Some(REPORT_HINT),
            technical,
        ),
        ParseError::DecompressionFailed { .. } => Problem::new(
            format!("This {ident} is compressed, and its compressed data is damaged."),
            Some("Download or copy it again."),
            technical,
        ),
        _ if header.licensee_version != 0 => Problem::new(
            format!(
                "This {ident} uses a game-specific variant of the package format (licensee {}) whose tables Unrealizer can't read yet.",
                header.licensee_version
            ),
            Some(REPORT_HINT),
            technical,
        ),
        _ => Problem::new(
            format!(
                "Unrealizer read the header of this {ident}, but its name/object tables are damaged or use a layout it doesn't know."
            ),
            Some(REPORT_HINT),
            technical,
        ),
    }
}

const REPORT_HINT: &str =
    "Open an issue on the Unrealizer repository with the game name and this report; the first few KB of the file help.";

fn has_package_tag(data: &[u8]) -> bool {
    data.get(0..4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .is_some_and(|t| t == PACKAGE_FILE_TAG || t.swap_bytes() == PACKAGE_FILE_TAG)
}

/// "UE2 package (version 128, licensee 29)".
fn identify(h: &PackageHeader) -> String {
    let version = match h.generation {
        EngineGeneration::Ue4 | EngineGeneration::Ue5 if h.file_version_ue5 != 0 => {
            format!("UE5 version {}", h.file_version_ue5)
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
            format!("UE4 version {}", h.file_version_ue4)
        }
        _ => format!("version {}", h.version),
    };
    if h.licensee_version != 0 {
        format!(
            "{} package ({version}, licensee {})",
            h.generation, h.licensee_version
        )
    } else {
        format!("{} package ({version})", h.generation)
    }
}

/// How many bytes past the end of the file the header's tables reach, when
/// it claims more than is there. Compressed UE3 packages are skipped: their
/// table offsets point into the decompressed stream.
fn missing_bytes(h: &PackageHeader, len: usize) -> Option<u64> {
    if !h.compressed_chunks.is_empty() || h.compression_flags.is_some_and(|f| f != 0) {
        return None;
    }
    let ends = [
        h.name_offset,
        h.import_offset,
        h.export_offset,
        h.total_header_size,
    ];
    let furthest = ends.iter().map(|&e| e.max(0) as u64).max()?;
    (furthest > len as u64).then(|| furthest - len as u64)
}

/// Name a file that isn't an Unreal package, when its first bytes say what it is.
fn explain_foreign(path: &Path, data: &[u8]) -> (String, Option<&'static str>) {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let at = |offset: usize, magic: &[u8]| data.get(offset..offset + magic.len()) == Some(magic);
    let first_i32 = data
        .get(0..4)
        .map(|b| i32::from_le_bytes(b.try_into().unwrap()));
    let umod_trailer = data.len() >= 20
        && u32::from_le_bytes(data[data.len() - 20..data.len() - 16].try_into().unwrap())
            == 0x9FE3_C5A3;

    let (summary, hint): (&str, Option<&'static str>) = if umod_trailer {
        (
            "This is a UMOD installer archive, not a package. The packages are inside it.",
            Some("Extract it first with `unrealizer unpack <file> -o <dir>`, then convert the extracted folder."),
        )
    } else if ext == "uz" && matches!(first_i32, Some(1234 | 5678)) {
        (
            "This is a UT99-style .uz redirect file (a compressed package). Unrealizer can't unpack .uz files yet.",
            Some("Unpack it with the game's `ucc decompress <file>`, then convert the result."),
        )
    } else if at(0, b"PK\x03\x04") {
        (
            "This is a ZIP archive, not a package.",
            Some("Unzip it first, then convert the extracted folder."),
        )
    } else if at(0, b"RIFF") && at(8, b"WAVE") {
        (
            "This is a plain WAV sound file, not a package, so it needs no converting.",
            None,
        )
    } else if at(0, b"OggS") {
        (
            "This is a plain Ogg audio file, not a package, so it needs no converting.",
            None,
        )
    } else if at(0, b"IMPM") || at(0, b"Extended Module:") || at(44, b"SCRM") {
        (
            "This is a plain tracker music module (IT/XM/S3M), not a package; most music players open it as is.",
            None,
        )
    } else if at(0, b"LGEM") {
        (
            "This is an Unreal II Golem model (.gem), not a package, so it has no package tables to show.",
            Some("Run `unrealizer scan <file>` to see what it holds, or `unrealizer convert <file> --to gltf` to convert it."),
        )
    } else if at(0, b"<?xml") || at(0, b"\xEF\xBB\xBF<?xml") {
        (
            "This is an XML text file (for example Karma physics data), not an Unreal package.",
            None,
        )
    } else if looks_like_text(data) {
        (
            "This is a text file (config, localization or script source), not an Unreal package.",
            None,
        )
    } else {
        (
            "This file doesn't start with the Unreal package signature, so it isn't an Unreal package, or it's encrypted or damaged.",
            Some("If the game ships it inside an archive or encrypts it, extract or decrypt it with the game's own tools first."),
        )
    };
    (summary.to_string(), hint)
}

fn looks_like_text(data: &[u8]) -> bool {
    let sample = &data[..data.len().min(512)];
    let text = sample
        .iter()
        .filter(|&&b| b == b'\n' || b == b'\r' || b == b'\t' || (0x20..0x7F).contains(&b))
        .count();
    text * 100 >= sample.len() * 95
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::build_minimal_ue1_package;

    fn explain_bytes(name: &str, data: &[u8]) -> Problem {
        let err = Package::parse(data).expect_err("should fail to parse");
        explain(Path::new(name), data, &err)
    }

    #[test]
    fn names_common_non_package_files() {
        let mut wav = b"RIFF\x24\0\0\0WAVEfmt ".to_vec();
        wav.resize(64, 0);
        assert!(explain_bytes("a.uax", &wav).summary.contains("WAV"));
        assert!(explain_bytes("a.ka", b"<?xml version=\"1.0\"?><KARMA>")
            .summary
            .contains("XML"));
        assert!(explain_bytes("a.int", b"[Public]\nObject=(Name=Foo)\n")
            .summary
            .contains("text file"));
        let mut zip = b"PK\x03\x04".to_vec();
        zip.resize(64, 0);
        assert!(explain_bytes("a.utx", &zip).summary.contains("ZIP"));
        // A Golem model is supported, just not by the package commands.
        let mut gem = b"LGEM".to_vec();
        gem.resize(128, 0);
        let p = explain_bytes("Aida.gem", &gem);
        assert!(p.summary.contains("Golem"), "{}", p.summary);
        assert!(p.hint.unwrap().contains("unrealizer scan"));
    }

    #[test]
    fn class_exports_count_as_classes() {
        let mut pkg = Package::parse(&build_minimal_ue1_package()).unwrap();
        let mut class = pkg.exports[0].clone();
        class.class = ObjectRef::Null;
        class.object_name = "AoMonsterAI".into();
        pkg.exports.push(class);
        assert_eq!(PackageContents::of(&pkg).classes, 1);
    }

    #[test]
    fn recognises_umod_and_uz() {
        let mut umod = vec![0u8; 64];
        let n = umod.len();
        umod[n - 20..n - 16].copy_from_slice(&0x9FE3_C5A3u32.to_le_bytes());
        assert!(explain_bytes("Mod.umod", &umod).summary.contains("UMOD"));

        let mut uz = 1234i32.to_le_bytes().to_vec();
        uz.resize(64, 7);
        assert!(explain_bytes("Foo.utx.uz", &uz).summary.contains(".uz"));
    }

    #[test]
    fn empty_and_truncated_packages() {
        let empty = explain(
            Path::new("a.utx"),
            &[],
            &ParseError::Unsupported("x".into()),
        );
        assert!(empty.summary.contains("empty"));

        let full = build_minimal_ue1_package();
        let cut = &full[..full.len() / 2];
        let p = explain_bytes("a.u", cut);
        assert!(
            p.summary.contains("incomplete") || p.summary.contains("cut off"),
            "{p}"
        );
        assert!(p.technical.is_some());
    }

    #[test]
    fn licensee_table_failure_is_called_a_variant() {
        let mut data = build_minimal_ue1_package();
        data[6..8].copy_from_slice(&7u16.to_le_bytes()); // licensee 7
                                                         // Corrupt the name table so the tables fail but the header doesn't.
        let h = PackageHeader::parse(&mut BinaryReader::new(&data)).unwrap();
        let at = h.name_offset as usize;
        for b in &mut data[at..at + 5] {
            *b = 0xFF;
        }
        let p = explain_bytes("Mod.u", &data);
        assert!(p.summary.contains("licensee 7"), "{p}");
    }

    #[test]
    fn classifies_contents_and_dependencies() {
        let data = build_minimal_ue1_package();
        let pkg = Package::parse(&data).unwrap();
        let c = PackageContents::of(&pkg);
        assert_eq!(
            c.textures.len() + c.procedural_textures + c.other + c.classes,
            pkg.exports.len()
        );
        let _ = dependencies(&pkg);
        assert!(!c.describe().is_empty());
    }

    #[test]
    fn uz2_files_open_like_packages() {
        let dir = std::env::temp_dir().join(format!("unrealizer-uz2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Mini.u.uz2");
        let original = build_minimal_ue1_package();
        std::fs::write(&path, crate::compression::uz2::compress(&original)).unwrap();
        let (pkg, data) = open_package(&path).unwrap();
        assert_eq!(data, original);
        assert!(!pkg.exports.is_empty() || pkg.header.export_count == 0);

        std::fs::write(&path, b"\x10\0\0\0\x10\0\0\0garbage-garbage!").unwrap();
        let p = open_package(&path).unwrap_err();
        assert!(p.summary.contains(".uz2"), "{p}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
