//! One view over a cooked UE4/UE5 game's archives: every `.pak` and
//! `.utoc` under a `Content/Paks` folder (or the files given), mounted
//! together so assets can be found by path and loaded as packages.
//!
//! Later archives win when two contain the same path, which matches how
//! patch paks (`*_P.pak`) override the base game.

use super::aes_key::AesKey;
use super::iostore::{ChunkId, IoStore};
use super::pak::PakFile;
use crate::error::{ParseError, Result};
use crate::package::zen::{
    is_zen_package, parse_zen, parse_zen_with_resolver, ScriptObjects, ZenImportResolver,
};
use crate::package::Package;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

enum Archive {
    Pak(PakFile),
    Io(IoStore),
}

#[derive(Debug, Clone)]
pub struct VfsEntry {
    pub path: String,
    pub size: u64,
    archive: usize,
}

/// A package loaded from the archives, ready for the asset readers.
pub struct LoadedPackage {
    pub path: String,
    pub package: Package,
    /// Bytes the package's `serial_offset`s index into.
    pub data: Vec<u8>,
    /// `.ubulk` bytes when the package has a companion bulk file.
    pub bulk: Option<Vec<u8>>,
    /// Zen packages only: see [`crate::package::zen::ZenPackage`].
    pub legacy_offset_delta: i64,
    pub zen: bool,
}

impl LoadedPackage {
    /// Loads a package from disk: `.uasset`/`.umap` (+ `.uexp`, `.ubulk`
    /// beside it), or a zen package extracted from an IoStore container
    /// (class names then need the game's `global.utoc`: use [`GameFiles`]).
    pub fn open(path: &Path) -> Result<Self> {
        let bulk = std::fs::read(path.with_extension("ubulk"))
            .or_else(|_| std::fs::read(path.with_extension("uptnl")))
            .ok();
        let head = std::fs::read(path)?;
        if is_zen_package(&head) {
            let z = parse_zen(&head, None)?;
            return Ok(Self {
                path: path.display().to_string(),
                package: z.package,
                data: head,
                bulk,
                legacy_offset_delta: z.legacy_offset_delta,
                zen: true,
            });
        }
        let (package, data) = Package::open(path)?;
        Ok(Self {
            path: path.display().to_string(),
            package,
            data,
            bulk,
            legacy_offset_delta: 0,
            zen: false,
        })
    }
}

pub struct GameFiles {
    archives: Vec<(PathBuf, Archive)>,
    /// Lower-cased path -> entry.
    entries: BTreeMap<String, VfsEntry>,
    pub script_objects: Option<ScriptObjects>,
    /// PackageId -> Unreal mount path (e.g. `/Game/Meshes/SM_Box`).
    package_paths_by_id: HashMap<u64, String>,
    /// PackageId -> imported PackageIds (from IoStore `CONTAINER_HEADER`).
    package_imports_by_id: HashMap<u64, Vec<u64>>,
    /// PackageId -> `(archive_idx, ChunkId)` for fast on-demand Zen header reads.
    io_chunks_by_pkg: HashMap<u64, (usize, ChunkId)>,
    /// Cached `PackageId -> (PublicExportHash -> ExportName)` table.
    zen_export_names_cache: Mutex<HashMap<u64, HashMap<u64, String>>>,
    /// Archives that could not be opened, with the reason.
    pub skipped: Vec<(PathBuf, String)>,
}

fn find_archives(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    items.sort();
    for p in items {
        if p.is_dir() {
            find_archives(&p, out, depth + 1);
        } else if is_archive(&p) {
            out.push(p);
        }
    }
}

pub fn is_archive(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("pak") | Some("utoc")
    )
}

impl GameFiles {
    /// Mounts every `.pak`/`.utoc` in `inputs` (files or folders, searched
    /// recursively). Archives that fail to open are listed in `skipped`.
    pub fn open(inputs: &[PathBuf], key: Option<AesKey>) -> Result<Self> {
        let mut files = Vec::new();
        for i in inputs {
            if i.is_dir() {
                find_archives(i, &mut files, 0);
            } else {
                files.push(i.clone());
            }
        }
        // Base archives first, patches (`_P`) last so they override, using
        // natural numeric ordering on patch indices (_1_P < _2_P < _10_P).
        files.sort_by_key(|p| archive_sort_key(p));
        let mut vfs = Self {
            archives: Vec::new(),
            entries: BTreeMap::new(),
            script_objects: None,
            package_paths_by_id: HashMap::new(),
            package_imports_by_id: HashMap::new(),
            io_chunks_by_pkg: HashMap::new(),
            zen_export_names_cache: Mutex::new(HashMap::new()),
            skipped: Vec::new(),
        };
        for f in files {
            let is_utoc = f
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("utoc"));
            let opened = if is_utoc {
                IoStore::open(&f, key.clone()).map(Archive::Io)
            } else {
                PakFile::open(&f, key.clone()).map(Archive::Pak)
            };
            match opened {
                Ok(a) => vfs.mount(f, a),
                Err(e) => vfs.skipped.push((f, e.to_string())),
            }
        }
        if vfs.archives.is_empty() {
            let why = vfs
                .skipped
                .first()
                .map(|(p, e)| format!(" ({}: {e})", p.display()))
                .unwrap_or_default();
            return Err(ParseError::Unsupported(format!(
                "no readable .pak or .utoc archives found{why}"
            )));
        }
        Ok(vfs)
    }

    fn mount(&mut self, path: PathBuf, a: Archive) {
        let idx = self.archives.len();
        let mut add = |p: &str, size: u64| {
            self.entries.insert(
                p.to_ascii_lowercase(),
                VfsEntry {
                    path: p.to_string(),
                    size,
                    archive: idx,
                },
            );
        };
        match &a {
            Archive::Pak(p) => p.entries.iter().for_each(|e| add(&e.name, e.size)),
            Archive::Io(s) => {
                for e in &s.entries {
                    add(&e.name, e.size);
                    if e.chunk.kind == ChunkId::EXPORT_BUNDLE_DATA {
                        let mount_pkg = vfs_path_to_game_package(&e.name);
                        self.package_paths_by_id.insert(e.chunk.id, mount_pkg);
                        self.io_chunks_by_pkg.insert(e.chunk.id, (idx, e.chunk));
                    }
                }
                if let Some(hdr) = s.container_header() {
                    for (pid, deps) in hdr.imported_packages {
                        if !deps.is_empty() {
                            self.package_imports_by_id.insert(pid, deps);
                        } else {
                            self.package_imports_by_id.entry(pid).or_default();
                        }
                    }
                }
                let global = ChunkId {
                    id: 0,
                    index: 0,
                    kind: ChunkId::SCRIPT_OBJECTS,
                };
                if self.script_objects.is_none() && s.has_chunk(&global) {
                    if let Ok(so) = s.read_chunk(&global).and_then(|c| ScriptObjects::parse(&c)) {
                        self.script_objects = Some(so);
                    }
                }
            }
        }
        self.archives.push((path, a));
    }

    pub fn archive_count(&self) -> usize {
        self.archives.len()
    }

    pub fn archive_paths(&self) -> impl Iterator<Item = &Path> {
        self.archives.iter().map(|(p, _)| p.as_path())
    }

    pub fn entries(&self) -> impl Iterator<Item = &VfsEntry> {
        self.entries.values()
    }

    /// Finds a file by exact path, case-insensitively, or by `/Game/...`,
    /// `/Engine/...`, or plugin mount paths, or by unique path suffix.
    pub fn find(&self, path: &str) -> Option<&VfsEntry> {
        let p = path
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if p.is_empty() {
            return None;
        }
        if let Some(e) = self.entries.get(&p) {
            return Some(e);
        }
        let is_game = p.starts_with("game/");
        let candidates = virtual_mount_candidates(&p);
        for cand in &candidates {
            if let Some(e) = self.entries.get(cand) {
                return Some(e);
            }
        }
        for cand in &candidates {
            let tail = format!("/{cand}");
            if let Some((_, e)) = self
                .entries
                .iter()
                .find(|(k, _)| k.ends_with(&tail) && !(is_game && k.starts_with("engine/")))
            {
                return Some(e);
            }
        }
        let tail = format!("/{p}");
        self.entries
            .iter()
            .find(|(k, _)| k.ends_with(&tail))
            .map(|(_, e)| e)
    }

    /// True if the mounted archives appear to be Unreal Tournament 4 (`UnrealTournament/Content/...`).
    pub fn detect_ut4(&self) -> bool {
        self.entries
            .keys()
            .any(|k| k.starts_with("unrealtournament/content/"))
    }

    pub fn read(&self, path: &str) -> Result<Vec<u8>> {
        let e = self
            .find(path)
            .ok_or_else(|| ParseError::Unsupported(format!("no file {path} in the archives")))?;
        match &self.archives[e.archive].1 {
            Archive::Pak(p) => p.read(&e.path),
            Archive::Io(s) => s.read(&e.path),
        }
    }

    /// Every `.uasset` / `.umap` path, in sorted order.
    pub fn packages(&self) -> Vec<&str> {
        self.entries
            .values()
            .filter(|e| {
                let l = e.path.to_ascii_lowercase();
                l.ends_with(".uasset") || l.ends_with(".umap")
            })
            .map(|e| e.path.as_str())
            .collect()
    }

    /// Loads `.uasset`/`.umap` (+ `.uexp`, `.ubulk`) or a zen package.
    pub fn load_package(&self, path: &str) -> Result<LoadedPackage> {
        let mut p = path.to_string();
        if !p.to_ascii_lowercase().ends_with(".uasset")
            && !p.to_ascii_lowercase().ends_with(".umap")
        {
            if self.find(&format!("{p}.uasset")).is_some() {
                p.push_str(".uasset");
            } else {
                p.push_str(".umap");
            }
        }
        let entry = self
            .find(&p)
            .ok_or_else(|| ParseError::Unsupported(format!("no package {path} in the archives")))?
            .clone();
        let stem = &entry.path[..entry.path.rfind('.').unwrap_or(entry.path.len())];
        let bulk = self
            .read(&format!("{stem}.ubulk"))
            .or_else(|_| self.read(&format!("{stem}.uptnl")))
            .ok();
        let mut data = self.read(&entry.path)?;
        if is_zen_package(&data) {
            let pkg_id = match &self.archives[entry.archive].1 {
                Archive::Io(s) => s.find(&entry.path).map(|e| e.chunk.id),
                _ => None,
            };
            let imported_ids = pkg_id
                .and_then(|id| self.package_imports_by_id.get(&id))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let resolve_export =
                |target_pid: u64, pub_hash: u64| self.resolve_zen_export_name(target_pid, pub_hash);
            let resolver = ZenImportResolver {
                imported_package_ids: imported_ids,
                package_paths: &self.package_paths_by_id,
                resolve_export: &resolve_export,
            };
            let z = parse_zen_with_resolver(&data, self.script_objects.as_ref(), Some(&resolver))?;
            return Ok(LoadedPackage {
                path: entry.path,
                package: z.package,
                data,
                bulk,
                legacy_offset_delta: z.legacy_offset_delta,
                zen: true,
            });
        }
        if let Ok(uexp) = self.read(&format!("{stem}.uexp")) {
            data.extend_from_slice(&uexp);
        }
        let package = Package::parse(&data)?;
        Ok(LoadedPackage {
            path: entry.path,
            package,
            data,
            bulk,
            legacy_offset_delta: 0,
            zen: false,
        })
    }

    fn resolve_zen_export_name(&self, pkg_id: u64, pub_hash: u64) -> Option<String> {
        {
            let cache = self
                .zen_export_names_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(map) = cache.get(&pkg_id) {
                return map.get(&pub_hash).cloned();
            }
        }
        let mut map = HashMap::new();
        if let Some(&(arch_idx, chunk)) = self.io_chunks_by_pkg.get(&pkg_id) {
            if let Some((_, Archive::Io(store))) = self.archives.get(arch_idx) {
                if let Ok(bytes) = store.read_chunk(&chunk) {
                    if let Ok(z) = parse_zen(&bytes, self.script_objects.as_ref()) {
                        for (hash, export) in
                            z.public_export_hashes.into_iter().zip(&z.package.exports)
                        {
                            if hash != 0 {
                                map.insert(hash, export.object_name.clone());
                            }
                        }
                    }
                }
            }
        }
        let found = map.get(&pub_hash).cloned();
        let mut cache = self
            .zen_export_names_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.insert(pkg_id, map);
        found
    }

    /// World Partition `__ExternalActors__` / `_Generated_` `.uasset` cell
    /// paths for `map_path` (capped at 4096 files).
    pub fn external_actor_packages(&self, map_path: &str) -> Vec<&str> {
        const MAX_WP_PACKAGES: usize = 4096;
        let Some(prefix) = crate::assets::ue45::level::external_actor_prefix_for_map(map_path)
        else {
            return Vec::new();
        };
        let norm = prefix.trim_start_matches('/').to_ascii_lowercase();
        let mut prefixes = vec![norm.clone()];
        let gen_prefix = map_path
            .replace('\\', "/")
            .trim_start_matches('/')
            .to_ascii_lowercase();
        if let Some(stem) = gen_prefix.strip_suffix(".umap") {
            prefixes.push(format!("{stem}/_generated_/"));
        }
        let mut candidates = prefixes.clone();
        for p in &prefixes {
            candidates.extend(virtual_mount_candidates(p));
        }
        self.entries
            .values()
            .filter(|e| {
                let low = e.path.to_ascii_lowercase();
                low.ends_with(".uasset")
                    && candidates
                        .iter()
                        .any(|c| low.starts_with(c.as_str()) || low.contains(&format!("/{c}")))
            })
            .take(MAX_WP_PACKAGES)
            .map(|e| e.path.as_str())
            .collect()
    }
}

fn vfs_path_to_game_package(path: &str) -> String {
    let clean = path.replace('\\', "/");
    let stem = clean.rsplit_once('.').map_or(clean.as_str(), |(s, _)| s);
    let low = stem.to_ascii_lowercase();
    if let Some(pos) = low.find("/plugins/") {
        if let Some(c_pos) = low[pos..].find("/content/") {
            let plugin_part = &stem[pos + 9..pos + c_pos];
            let plugin_name = plugin_part.rsplit('/').next().unwrap_or(plugin_part);
            let rel = &stem[pos + c_pos + 9..];
            return format!("/{plugin_name}/{rel}");
        }
    }
    if let Some(pos) = low.find("/content/") {
        let prefix = &low[..pos];
        let rel = &stem[pos + 9..];
        if prefix == "engine" || prefix.ends_with("/engine") {
            return format!("/Engine/{rel}");
        }
        return format!("/Game/{rel}");
    }
    if low.starts_with("content/") {
        return format!("/Game/{}", &stem[8..]);
    }
    if stem.starts_with('/') {
        stem.to_string()
    } else {
        format!("/{stem}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NatSeg {
    Text(String),
    Num(u64),
}

fn natural_key(s: &str) -> Vec<NatSeg> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut digits = false;
    for c in s.chars() {
        let is_d = c.is_ascii_digit();
        if !buf.is_empty() && is_d != digits {
            if digits {
                out.push(NatSeg::Num(buf.parse().unwrap_or(u64::MAX)));
            } else {
                out.push(NatSeg::Text(std::mem::take(&mut buf)));
            }
            buf.clear();
        }
        digits = is_d;
        buf.push(c);
    }
    if !buf.is_empty() {
        if digits {
            out.push(NatSeg::Num(buf.parse().unwrap_or(u64::MAX)));
        } else {
            out.push(NatSeg::Text(buf));
        }
    }
    out
}

fn archive_sort_key(p: &Path) -> (bool, Vec<NatSeg>, PathBuf) {
    let stem = p
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    (stem.ends_with("_p"), natural_key(&stem), p.to_path_buf())
}

fn virtual_mount_candidates(p: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(rest) = p.strip_prefix("game/") {
        out.push(format!("content/{rest}"));
    } else if let Some(rest) = p.strip_prefix("engine/") {
        out.push(format!("engine/content/{rest}"));
        out.push(format!("engine/{rest}"));
    } else if let Some((mount, rest)) = p.split_once('/') {
        if !matches!(mount, "content" | "plugins") {
            out.push(format!("{mount}/content/{rest}"));
            out.push(format!("plugins/{mount}/content/{rest}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_vfs(paths: &[&str]) -> GameFiles {
        let mut entries = BTreeMap::new();
        for &p in paths {
            entries.insert(
                p.to_ascii_lowercase(),
                VfsEntry {
                    path: p.to_string(),
                    size: 16,
                    archive: 0,
                },
            );
        }
        GameFiles {
            archives: Vec::new(),
            entries,
            script_objects: None,
            package_paths_by_id: HashMap::new(),
            package_imports_by_id: HashMap::new(),
            io_chunks_by_pkg: HashMap::new(),
            zen_export_names_cache: Mutex::new(HashMap::new()),
            skipped: Vec::new(),
        }
    }

    #[test]
    fn finds_world_partition_external_actors() {
        let vfs = test_vfs(&[
            "MyGame/Content/Maps/OpenWorld.umap",
            "MyGame/Content/__ExternalActors__/Maps/OpenWorld/0/AB/12345.uasset",
            "MyGame/Content/__ExternalActors__/Maps/OtherMap/0/00/99999.uasset",
            "MyGame/Content/__ExternalActors__/Maps/OpenWorld/0/AB/12345.uexp",
        ]);
        let found = vfs.external_actor_packages("/Game/Maps/OpenWorld.umap");
        assert_eq!(
            found,
            vec!["MyGame/Content/__ExternalActors__/Maps/OpenWorld/0/AB/12345.uasset"]
        );
    }

    #[test]
    fn resolves_game_engine_and_plugin_mount_paths() {
        let vfs = test_vfs(&[
            "UnrealTournament/Content/RestrictedAssets/Crate.uasset",
            "Engine/Content/EngineMaterials/DefaultMaterial.uasset",
            "UnrealTournament/Plugins/SamplePlugin/Content/Props/Chair.uasset",
        ]);
        assert_eq!(
            vfs.find("/Game/RestrictedAssets/Crate.uasset")
                .map(|e| e.path.as_str()),
            Some("UnrealTournament/Content/RestrictedAssets/Crate.uasset")
        );
        assert_eq!(
            vfs.find("/Engine/EngineMaterials/DefaultMaterial.uasset")
                .map(|e| e.path.as_str()),
            Some("Engine/Content/EngineMaterials/DefaultMaterial.uasset")
        );
        assert_eq!(
            vfs.find("/SamplePlugin/Props/Chair.uasset")
                .map(|e| e.path.as_str()),
            Some("UnrealTournament/Plugins/SamplePlugin/Content/Props/Chair.uasset")
        );
        assert!(vfs.detect_ut4());
    }

    #[test]
    fn natural_patch_sort_orders_numeric_patches_after_base() {
        let mut paks = vec![
            PathBuf::from("pakchunk0_10_P.pak"),
            PathBuf::from("pakchunk0_2_P.pak"),
            PathBuf::from("pakchunk0_1_P.pak"),
            PathBuf::from("pakchunk0.pak"),
        ];
        paks.sort_by_key(|p| archive_sort_key(p));
        let names: Vec<_> = paks
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "pakchunk0.pak",
                "pakchunk0_1_P.pak",
                "pakchunk0_2_P.pak",
                "pakchunk0_10_P.pak",
            ]
        );
    }

    #[test]
    fn mounts_a_folder_of_paks_and_reads_by_suffix() {
        let Some(dir) =
            crate::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue4/pak/packs")
        else {
            eprintln!("skipping: test-assets/ue4/pak/packs not present");
            return;
        };
        let key = AesKey::parse("lNJbw660IOC+kU7cnVQ1oeqrXyhk4J6UAZrCBbcnp94=").unwrap();
        let vfs = GameFiles::open(&[dir], Some(key)).unwrap();
        assert!(vfs.archive_count() >= 40);
        assert!(vfs.skipped.is_empty(), "{:?}", vfs.skipped);
        assert_eq!(vfs.read("directory/nested.txt").unwrap().is_empty(), false);
    }
}
