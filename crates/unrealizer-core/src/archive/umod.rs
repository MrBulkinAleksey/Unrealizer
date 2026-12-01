//! UMOD containers: UT99 bonus packs (`.umod`), UT2004 mods (`.ut4mod`),
//! and the console `.umd` files (UT99 PS2, Unreal Championship's
//! `System/XBoxGame.umd`, which holds every UC1 character package).
//!
//! Layout (the UC1 and UT99 port projects, `scripts/unumd.py` /
//! `umod_extract.py`): the last 20 bytes are `u32 magic 0x9FE3C5A3,
//! u32 dir_offset, u32 file_size, u32 version, u32 crc`. At `dir_offset` is a
//! compact-index count, then per file a compact-index length + name (with
//! NUL), `u32 offset, u32 size, u32 flags`. Files are stored whole.

use std::path::{Component, Path, PathBuf};

use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::package::compact_index::read_compact_index;

pub const UMOD_MAGIC: u32 = 0x9FE3_C5A3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UmodEntry {
    /// Path as stored, with `\` separators (`System\Manifest.ini`).
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub flags: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Umod {
    pub version: u32,
    pub entries: Vec<UmodEntry>,
}

pub fn is_umod(data: &[u8]) -> bool {
    data.len() >= 20
        && u32::from_le_bytes(data[data.len() - 20..data.len() - 16].try_into().unwrap())
            == UMOD_MAGIC
}

pub fn read_umod(data: &[u8]) -> Result<Umod> {
    let bad = |offset: u64, message: String| ParseError::InvalidData { offset, message };
    if !is_umod(data) {
        return Err(bad(
            0,
            "not a UMOD container (no 0x9FE3C5A3 trailer)".into(),
        ));
    }
    let t = data.len() - 20;
    let word = |i: usize| u32::from_le_bytes(data[t + i * 4..t + i * 4 + 4].try_into().unwrap());
    let (dir_offset, file_size, version) = (word(1), word(2), word(3));
    if file_size as usize != data.len() || dir_offset as usize >= t {
        return Err(bad(
            t as u64,
            format!(
                "UMOD trailer says size {file_size} and directory at {dir_offset}, file is {} bytes",
                data.len()
            ),
        ));
    }
    let mut r = BinaryReader::new(data);
    r.seek(dir_offset as u64);
    let count = read_compact_index(&mut r)?;
    if !(0..=100_000).contains(&count) {
        return Err(bad(
            dir_offset as u64,
            format!("implausible file count {count}"),
        ));
    }
    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let at = r.position();
        let len = read_compact_index(&mut r)?;
        if !(1..=1024).contains(&len) {
            return Err(bad(at, format!("implausible name length {len}")));
        }
        let raw = r.read_bytes(len as usize)?;
        let name = String::from_utf8_lossy(raw)
            .trim_end_matches('\0')
            .to_string();
        let offset = r.read_u32()?;
        let size = r.read_u32()?;
        let flags = r.read_u32()?;
        if offset as u64 + size as u64 > dir_offset as u64 {
            return Err(bad(at, format!("{name} lies outside the data area")));
        }
        entries.push(UmodEntry {
            name,
            offset,
            size,
            flags,
        });
    }
    Ok(Umod { version, entries })
}

/// The relative path an entry unpacks to, or `None` when its name would
/// escape the output folder (absolute, drive letter or `..`).
pub fn safe_relative_path(name: &str) -> Option<PathBuf> {
    let rel = PathBuf::from(name.replace('\\', "/"));
    if name.contains(':') || name.starts_with(['/', '\\']) {
        return None;
    }
    rel.components()
        .all(|c| matches!(c, Component::Normal(_)))
        .then_some(rel)
}

/// Write every entry under `out_dir`. Refuses unsafe names and never
/// overwrites an existing file. Returns the written paths.
pub fn extract_all(data: &[u8], umod: &Umod, out_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    use std::io::Write;
    let mut written = Vec::new();
    let mut folders: std::collections::HashMap<String, PathBuf> = std::collections::HashMap::new();
    for e in &umod.entries {
        let rel = safe_relative_path(&e.name).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("refusing unsafe path in container: {}", e.name),
            )
        })?;
        // Containers mix `System\` and `system\`; on a case-sensitive file
        // system that would split one game folder in two. Keep the first
        // spelling of every folder.
        let mut folder = PathBuf::new();
        if let Some(parent) = rel.parent() {
            for part in parent.components() {
                let next = folder.join(part);
                let key = next.to_string_lossy().to_ascii_lowercase();
                folder = folders.entry(key).or_insert(next).clone();
            }
        }
        let dst = out_dir
            .join(folder)
            .join(rel.file_name().unwrap_or_default());
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = &data[e.offset as usize..(e.offset + e.size) as usize];
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dst)?
            .write_all(bytes)?;
        written.push(dst);
    }
    Ok(written)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A UMOD holding `files` (names use `\`), as the real containers do.
    pub(crate) fn build_umod(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        dir.push(files.len() as u8); // compact index < 64
        for (name, bytes) in files {
            let offset = out.len() as u32;
            out.extend_from_slice(bytes);
            let mut n = name.as_bytes().to_vec();
            n.push(0);
            dir.push(n.len() as u8);
            dir.extend_from_slice(&n);
            dir.extend_from_slice(&offset.to_le_bytes());
            dir.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            dir.extend_from_slice(&3u32.to_le_bytes());
        }
        let dir_offset = out.len() as u32;
        out.extend_from_slice(&dir);
        let size = out.len() as u32 + 20;
        for w in [UMOD_MAGIC, dir_offset, size, 1, 0] {
            out.extend_from_slice(&w.to_le_bytes());
        }
        out
    }

    #[test]
    fn reads_and_extracts() {
        let data = build_umod(&[
            ("System\\Manifest.ini", b"[Setup]"),
            ("Textures\\Skins.utx", b"\xC1\x83\x2A\x9E"),
            ("system\\Extra.int", b"x"),
        ]);
        let umod = read_umod(&data).unwrap();
        assert_eq!(umod.entries.len(), 3);
        assert_eq!(umod.entries[1].name, "Textures\\Skins.utx");
        let dir = std::env::temp_dir().join(format!("umod-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let written = extract_all(&data, &umod, &dir).unwrap();
        assert_eq!(std::fs::read(&written[0]).unwrap(), b"[Setup]");
        assert!(written[1].ends_with("Textures/Skins.utx"));
        // `system\` lands in the `System` folder created first.
        assert_eq!(written[2], dir.join("System/Extra.int"));
        // Never overwrites.
        assert!(extract_all(&data, &umod, &dir).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rejects_escaping_names_and_bad_trailers() {
        assert!(safe_relative_path("..\\evil.u").is_none());
        assert!(safe_relative_path("C:\\x.u").is_none());
        assert!(safe_relative_path("\\x.u").is_none());
        assert_eq!(
            safe_relative_path("Maps\\DM-X.unr").unwrap(),
            PathBuf::from("Maps/DM-X.unr")
        );
        let mut data = build_umod(&[("a", b"x")]);
        let n = data.len();
        data[n - 12] ^= 1; // corrupt file_size
        assert!(read_umod(&data).is_err());
        assert!(read_umod(b"short").is_err());
    }
}
