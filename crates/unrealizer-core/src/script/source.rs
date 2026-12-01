//! Getting UnrealScript source: the `ScriptText` text buffers that UE1/UE2
//! (and uncooked UE3) script packages carry, and plain `.uc` files on disk.
//!
//! This is what `ucc batchexport <Pkg>.u class uc` reads: the compiler keeps
//! each class's original source in a `TextBuffer` export named `ScriptText`
//! whose outer is the class. Shipped UE3 games (UT3) cook it out, so for
//! those we report that the source is stripped rather than guessing.
//! Decompiling bytecode back to source is not attempted here.

use std::path::{Path, PathBuf};

use crate::assets::common::object_name;
use crate::binary::BinaryReader;
use crate::package::compact_index::read_compact_index;
use crate::package::EngineGeneration;
use crate::package::ObjectRef;
use crate::package::Package;

use super::Dialect;

/// One class's source text, wherever it came from.
#[derive(Debug, Clone)]
pub struct ClassSource {
    /// Class name (`Weapon`, `xMutator`...).
    pub class: String,
    /// Package the class lives in (`Engine`, `XWeapons`...).
    pub package: String,
    pub dialect: Dialect,
    pub text: String,
    /// The `.uc` file, or the `.u` package the text was read from.
    pub origin: PathBuf,
    /// True when the text came out of a compiled package (read-only).
    pub from_package: bool,
}

/// What a script package holds, for the class browser.
#[derive(Debug, Clone)]
pub struct PackageScripts {
    pub package: String,
    pub dialect: Dialect,
    pub sources: Vec<ClassSource>,
    /// Class exports that carry no source text (cooked/stripped).
    pub stripped_classes: Vec<String>,
}

/// Read every class's `ScriptText` from a compiled script package (`.u`).
pub fn read_package_scripts(path: &Path) -> std::io::Result<PackageScripts> {
    let (pkg, data) = Package::open(path).map_err(|e| {
        std::io::Error::other(format!(
            "{}: {e}. Shipped UE3 script packages are compressed and cooked without source.",
            path.display()
        ))
    })?;
    let package = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dialect = Dialect::from_generation(pkg.header.generation);
    if !pkg.header.compressed_chunks.is_empty() {
        return Err(std::io::Error::other(format!(
            "{} is a compressed cooked package; its script source was stripped when the game shipped",
            path.display()
        )));
    }

    let mut sources = Vec::new();
    let mut classes_with_text = std::collections::HashSet::new();
    for export in &pkg.exports {
        if !export.object_name.eq_ignore_ascii_case("ScriptText") {
            continue;
        }
        if !object_name(&pkg, export.class).eq_ignore_ascii_case("TextBuffer") {
            continue;
        }
        let ObjectRef::Export(owner) = export.outer else {
            continue;
        };
        let Some(owner_export) = pkg.exports.get(owner as usize) else {
            continue;
        };
        // Only class-level buffers (a class export has a null class ref);
        // some games also keep a buffer per function.
        if owner_export.class != ObjectRef::Null {
            continue;
        }
        let start = export.serial_offset.max(0) as usize;
        let end = start.saturating_add(export.serial_size.max(0) as usize);
        let Some(bytes) = data.get(start..end) else {
            continue;
        };
        if let Some(text) = text_buffer_text(bytes, pkg.header.generation) {
            classes_with_text.insert(owner_export.object_name.to_ascii_lowercase());
            sources.push(ClassSource {
                class: owner_export.object_name.clone(),
                package: package.clone(),
                dialect,
                text: normalize_newlines(&text),
                origin: path.to_path_buf(),
                from_package: true,
            });
        }
    }
    let mut stripped_classes: Vec<String> = pkg
        .exports
        .iter()
        .filter(|e| e.class == ObjectRef::Null && !e.object_name.eq_ignore_ascii_case("None"))
        .filter(|e| !classes_with_text.contains(&e.object_name.to_ascii_lowercase()))
        .map(|e| e.object_name.clone())
        .collect();
    stripped_classes.sort_unstable_by_key(|s| s.to_ascii_lowercase());
    sources.sort_unstable_by_key(|s| s.class.to_ascii_lowercase());
    Ok(PackageScripts {
        package,
        dialect,
        sources,
        stripped_classes,
    })
}

/// The `Text` FString of a serialized `UTextBuffer`.
///
/// The buffer is `[object header][properties]Pos Top Text`, and the header
/// differs across versions (UE3 adds a net index, some licensees add more).
/// `Text` is always the last field and runs to the end of the export, so
/// instead of modelling every header we look for the string length prefix
/// that ends exactly at the export end, after at least `Pos` and `Top`.
fn text_buffer_text(bytes: &[u8], generation: EngineGeneration) -> Option<String> {
    let compact = matches!(generation, EngineGeneration::Ue1 | EngineGeneration::Ue2);
    let search = bytes.len().min(96);
    for at in 8..search {
        let mut r = BinaryReader::new(&bytes[at..]);
        let count = if compact {
            read_compact_index(&mut r).ok()?
        } else {
            match r.read_i32() {
                Ok(c) => c,
                Err(_) => continue,
            }
        };
        let body = &bytes[at + r.position() as usize..];
        if count > 1 && body.len() == count as usize && body[body.len() - 1] == 0 {
            // ANSI: decode as Latin-1, which is what the games wrote.
            return Some(body[..body.len() - 1].iter().map(|&b| b as char).collect());
        }
        if count < -1 && body.len() == (-(count as i64) as usize) * 2 {
            let units: Vec<u16> = body
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            return Some(String::from_utf16_lossy(&units[..units.len() - 1]));
        }
    }
    None
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Read a `.uc` file. Non-UTF-8 bytes are taken as Latin-1, like the games.
pub fn read_uc_file(path: &Path, dialect: Dialect) -> std::io::Result<ClassSource> {
    let bytes = std::fs::read(path)?;
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    };
    let class = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    // <Package>/Classes/<Class>.uc
    let package = path
        .parent()
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
        })
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Scripts".to_string());
    Ok(ClassSource {
        class,
        package,
        dialect,
        text: normalize_newlines(text.trim_start_matches('\u{feff}')),
        origin: path.to_path_buf(),
        from_package: false,
    })
}

/// Find `.uc` files under a folder (a game root, a mod, or one `Classes/`).
pub fn find_uc_files(root: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 4 {
                    stack.push((path, depth + 1));
                }
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("uc"))
            {
                out.push(path);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}
