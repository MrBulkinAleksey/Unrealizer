//! Archive readers: UE4/UE5 `.pak` (v1-v11) and IoStore `.utoc`/`.ucas`,
//! plus UMOD installers.

pub mod aes_key;
pub mod iostore;
pub mod pak;
pub mod source;
pub mod umod;

pub use aes_key::AesKey;
pub use iostore::{ChunkId, IoEntry, IoStore};
pub use pak::{PakEntry, PakFile};
pub mod vfs;
pub use vfs::{GameFiles, LoadedPackage};

/// Strip legitimate leading `../`, `./`, and `/` prefixes from an Unreal
/// archive mount point (e.g. `../../../Game/Content/`).
pub(crate) fn clean_mount_prefix(mount: &str) -> String {
    let normalized = mount.replace('\\', "/");
    let mut s = normalized.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("../") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s.to_string()
}

/// Sanitize an archive-relative path so it cannot escape an output directory
/// or create unsafe filenames on Linux or Windows.
pub fn sanitize_archive_path(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut parts = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        if seg.bytes().any(|b| b < 0x20)
            || seg.contains([':', '*', '?', '"', '<', '>', '|'])
            || seg.ends_with('.')
            || seg.ends_with(' ')
        {
            return None;
        }
        let stem = seg.split('.').next().unwrap_or(seg).trim_end_matches(' ');
        if is_windows_reserved_name(stem) {
            return None;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn is_windows_reserved_name(stem: &str) -> bool {
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_archive_path_blocks_traversal_and_drives() {
        assert_eq!(sanitize_archive_path("../../evil"), None);
        assert_eq!(sanitize_archive_path("/../../evil"), None);
        assert_eq!(sanitize_archive_path("a/../../evil"), None);
        assert_eq!(sanitize_archive_path(r"C:\evil"), None);
        assert_eq!(sanitize_archive_path(r"a\..\..\evil"), None);
        assert_eq!(sanitize_archive_path("a/b:stream"), None);
        assert_eq!(sanitize_archive_path("a/b*c"), None);
        assert_eq!(sanitize_archive_path("a?"), None);
        assert_eq!(sanitize_archive_path("a\"b"), None);
        assert_eq!(sanitize_archive_path("a<b"), None);
        assert_eq!(sanitize_archive_path("a>b"), None);
        assert_eq!(sanitize_archive_path("a|b"), None);
        assert_eq!(sanitize_archive_path("a\x01b"), None);
        assert_eq!(sanitize_archive_path("CON"), None);
        assert_eq!(sanitize_archive_path("CON .txt"), None);
        assert_eq!(sanitize_archive_path("PRN"), None);
        assert_eq!(sanitize_archive_path("nul"), None);
        assert_eq!(sanitize_archive_path("dir/aux.txt"), None);
        assert_eq!(sanitize_archive_path("COM1.log"), None);
        assert_eq!(sanitize_archive_path("lpt9"), None);
        assert_eq!(sanitize_archive_path("dir/foo."), None);
        assert_eq!(sanitize_archive_path("dir/bar "), None);
        assert_eq!(
            sanitize_archive_path(r"/Game\Content//Meshes/./Foo.uasset"),
            Some("Game/Content/Meshes/Foo.uasset".into())
        );
    }
}
