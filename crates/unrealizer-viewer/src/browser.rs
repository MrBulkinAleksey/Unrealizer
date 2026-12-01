//! Content Browser file tree: folders → packages → meshes inside them,
//! like the sources panel of the Unreal editor's Content Browser.
//!
//! Folders and packages are read lazily the first time they are expanded,
//! so pointing it at a full game install stays fast.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};

use crate::loaders::{self, PackageEntry, PackageListing};
use crate::theme;

const INDENT: f32 = 14.0;

struct DirEntry {
    path: PathBuf,
    name: String,
    is_dir: bool,
}

/// What the tree asks the app to do after a frame.
pub enum TreeEvent {
    Load(PathBuf, Option<PackageEntry>),
    Error(String),
}

/// The current selection and in-flight load, for highlighting rows.
#[derive(Clone, Copy, Default)]
pub struct TreeHighlight<'a> {
    pub path: Option<&'a Path>,
    pub object: Option<&'a PackageEntry>,
    pub loading: Option<&'a Path>,
}

enum Action {
    Toggle(PathBuf),
    ToggleRoot(usize),
    SetRoot(PathBuf),
    Load(PathBuf, Option<PackageEntry>),
}

struct Root {
    label: String,
    path: PathBuf,
    open: bool,
}

#[derive(Default)]
pub struct ContentTree {
    roots: Vec<Root>,
    /// Folder rows the user expanded (game-install roots are tracked on `Root`).
    open: HashSet<PathBuf>,
    dirs: HashMap<PathBuf, Result<Vec<DirEntry>, String>>,
    listings: HashMap<PathBuf, Result<PackageListing, String>>,
    pub filter: String,
    pub path_edit: String,
}

impl ContentTree {
    /// A tree rooted at `folder`, with any detected game installs below it.
    pub fn new(folder: PathBuf) -> Self {
        let mut tree = ContentTree::default();
        tree.set_root(folder);
        for (label, path) in detect_game_installs() {
            tree.roots.push(Root {
                label,
                path,
                open: false,
            });
        }
        tree
    }

    /// The main (first) root folder.
    pub fn root(&self) -> Option<&Path> {
        self.roots.first().map(|r| r.path.as_path())
    }

    /// Point the main root at `folder` (path bar, ⬆, drag and drop).
    pub fn set_root(&mut self, folder: PathBuf) {
        self.path_edit = folder.display().to_string();
        self.dirs.remove(&folder); // re-read on navigation
        let root = Root {
            label: folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| folder.display().to_string()),
            path: folder,
            open: true,
        };
        match self.roots.first_mut() {
            Some(first) => *first = root,
            None => self.roots.push(root),
        }
    }

    /// Expand the folders leading to `path` so a file opened from outside
    /// the tree (command line, drag and drop) is visible in it.
    pub fn reveal(&mut self, path: &Path) {
        let Some(root) = self.root().map(Path::to_path_buf) else {
            return;
        };
        let mut dir = path.parent();
        while let Some(d) = dir {
            if d == root || !d.starts_with(&root) {
                break;
            }
            self.open.insert(d.to_path_buf());
            dir = d.parent();
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, hl: TreeHighlight<'_>) -> Vec<TreeEvent> {
        let mut actions = Vec::new();
        let filter = self.filter.to_ascii_lowercase();
        for (i, root) in self.roots.iter().enumerate() {
            let main = i == 0;
            if i == 1 {
                ui.add_space(6.0);
                ui.label(
                    RichText::new("GAME INSTALLS")
                        .size(10.5)
                        .color(theme::TEXT_DIM),
                );
            }
            let icon = if main { "🗁" } else { "🎮" };
            let r = row(ui, 0, Some(root.open), icon, &root.label, false, None);
            if r.toggled || r.clicked {
                actions.push(Action::ToggleRoot(i));
            }
            if !main {
                r.response.context_menu(|ui| {
                    if ui.button("Browse from here").clicked() {
                        actions.push(Action::SetRoot(root.path.clone()));
                    }
                });
                r.response.on_hover_text(root.path.display().to_string());
            }
            if root.open {
                self.folder_children(ui, &root.path, 1, &filter, hl, &mut actions);
            }
        }

        let mut events = Vec::new();
        for action in actions {
            match action {
                Action::ToggleRoot(i) => {
                    let root = &mut self.roots[i];
                    root.open = !root.open;
                    let path = root.path.clone();
                    self.ensure_dir(&path, &mut events);
                }
                Action::Toggle(path) => {
                    if !self.open.remove(&path) {
                        self.open.insert(path.clone());
                        if path.is_dir() {
                            self.ensure_dir(&path, &mut events);
                        } else {
                            self.ensure_listing(&path, &mut events);
                        }
                    }
                }
                Action::SetRoot(path) => self.set_root(path),
                Action::Load(path, obj) => events.push(TreeEvent::Load(path, obj)),
            }
        }
        // Roots opened programmatically (startup, set_root) and expanded
        // folders whose listing is missing get read here.
        let pending: Vec<PathBuf> = self
            .roots
            .iter()
            .filter(|r| r.open)
            .map(|r| r.path.clone())
            .chain(self.open.iter().filter(|p| p.is_dir()).cloned())
            .collect();
        for p in pending {
            self.ensure_dir(&p, &mut events);
        }
        events
    }

    fn ensure_dir(&mut self, path: &Path, events: &mut Vec<TreeEvent>) {
        if self.dirs.contains_key(path) {
            return;
        }
        let read = read_folder(path).map_err(|e| e.to_string());
        if let Err(e) = &read {
            events.push(TreeEvent::Error(format!("{}: {e}", path.display())));
        }
        self.dirs.insert(path.to_path_buf(), read);
    }

    fn ensure_listing(&mut self, path: &Path, events: &mut Vec<TreeEvent>) {
        if self.listings.contains_key(path) {
            return;
        }
        let listing = loaders::list_package(path).map_err(|e| format!("{e:#}"));
        if let Err(e) = &listing {
            events.push(TreeEvent::Error(format!("{}: {e}", file_label(path))));
        }
        self.listings.insert(path.to_path_buf(), listing);
    }

    fn folder_children(
        &self,
        ui: &mut egui::Ui,
        folder: &Path,
        depth: usize,
        filter: &str,
        hl: TreeHighlight<'_>,
        actions: &mut Vec<Action>,
    ) {
        let entries = match self.dirs.get(folder) {
            Some(Ok(entries)) => entries,
            Some(Err(e)) => {
                dim(ui, depth, e, theme::ERROR);
                return;
            }
            None => return,
        };
        if entries.is_empty() {
            dim(ui, depth, "No Unreal assets here", theme::TEXT_DIM);
        }
        for entry in entries {
            if entry.is_dir {
                let open = self.open.contains(&entry.path);
                let r = row(
                    ui,
                    depth,
                    Some(open),
                    if open { "🗁" } else { "🗀" },
                    &entry.name,
                    false,
                    None,
                );
                if r.toggled || r.clicked {
                    actions.push(Action::Toggle(entry.path.clone()));
                }
                r.response.context_menu(|ui| {
                    if ui.button("Browse from here").clicked() {
                        actions.push(Action::SetRoot(entry.path.clone()));
                    }
                });
                if open {
                    self.folder_children(ui, &entry.path, depth + 1, filter, hl, actions);
                }
                continue;
            }
            if !filter.is_empty() && !entry.name.to_ascii_lowercase().contains(filter) {
                continue;
            }
            self.file_row(ui, entry, depth, hl, actions);
        }
    }

    fn file_row(
        &self,
        ui: &mut egui::Ui,
        entry: &DirEntry,
        depth: usize,
        hl: TreeHighlight<'_>,
        actions: &mut Vec<Action>,
    ) {
        let is_package = !matches!(extension(&entry.path).as_str(), "gltf" | "glb" | "3d");
        let open = is_package.then(|| self.open.contains(&entry.path));
        let selected = hl.path == Some(entry.path.as_path()) && hl.object.is_none();
        let icon = if hl.loading == Some(entry.path.as_path()) {
            "⏳"
        } else if is_package {
            "📦"
        } else {
            "📄"
        };
        let family = loaders::guess_family(&entry.path);
        let r = row(ui, depth, open, icon, &entry.name, selected, Some(family));
        if r.toggled {
            actions.push(Action::Toggle(entry.path.clone()));
        }
        if r.clicked {
            actions.push(Action::Load(entry.path.clone(), None));
        }
        if open != Some(true) {
            return;
        }
        match self.listings.get(&entry.path) {
            Some(Ok(listing)) => {
                dim(
                    ui,
                    depth + 1,
                    &format!("{} · {} exports", listing.generation, listing.export_count),
                    theme::TEXT_DIM,
                );
                if listing.viewable.is_empty() {
                    dim(ui, depth + 1, "No mesh exports", theme::TEXT_DIM);
                }
                for obj in &listing.viewable {
                    let sel = hl.path == Some(entry.path.as_path()) && hl.object == Some(obj);
                    let icon = if obj.class.eq_ignore_ascii_case("StaticMesh") {
                        "◼"
                    } else {
                        "🏃"
                    };
                    let r = row(ui, depth + 1, None, icon, &obj.name, sel, None);
                    if r.clicked {
                        actions.push(Action::Load(entry.path.clone(), Some(obj.clone())));
                    }
                    r.response.on_hover_text(&obj.class);
                }
            }
            Some(Err(e)) => dim(ui, depth + 1, e, theme::ERROR),
            None => {}
        }
    }
}

struct RowResponse {
    response: egui::Response,
    toggled: bool,
    clicked: bool,
}

/// One tree row: indent, optional expand arrow, icon + label, optional badge.
fn row(
    ui: &mut egui::Ui,
    depth: usize,
    open: Option<bool>,
    icon: &str,
    label: &str,
    selected: bool,
    badge: Option<&str>,
) -> RowResponse {
    let mut toggled = false;
    let inner = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.add_space(depth as f32 * INDENT);
        match open {
            Some(open) => {
                let arrow = if open { "⏷" } else { "⏵" };
                let b = egui::Button::new(RichText::new(arrow).size(10.0).color(theme::TEXT_DIM))
                    .frame(false)
                    .min_size(egui::vec2(16.0, 16.0));
                toggled = ui.add(b).clicked();
            }
            None => ui.add_space(16.0),
        }
        let r = ui.selectable_label(selected, format!("{icon} {label}"));
        if let Some(family) = badge {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                theme::badge(ui, family, theme::family_color(family));
            });
        }
        r
    });
    let response = inner.inner;
    RowResponse {
        clicked: response.clicked(),
        toggled,
        response,
    }
}

fn dim(ui: &mut egui::Ui, depth: usize, text: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * INDENT + 18.0);
        ui.label(RichText::new(text).size(11.0).color(color));
    });
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn read_folder(folder: &Path) -> std::io::Result<Vec<DirEntry>> {
    let mut entries: Vec<DirEntry> = std::fs::read_dir(folder)?
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let is_dir = path.is_dir();
            let ext = extension(&path);
            // Show only the *_d.3d half of UE1 vertex-mesh pairs.
            let browsable = loaders::BROWSABLE_EXTENSIONS.contains(&ext.as_str())
                && !(ext == "3d" && name.to_ascii_lowercase().ends_with("_a.3d"));
            (is_dir || browsable).then_some(DirEntry { path, name, is_dir })
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });
    Ok(entries)
}

/// Unreal games in the usual Steam library and retail install locations.
fn detect_game_installs() -> Vec<(String, PathBuf)> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let mut libraries: Vec<PathBuf> = Vec::new();
    if let Some(home) = &home {
        for rel in [
            ".steam/steam/steamapps/common",
            ".local/share/Steam/steamapps/common",
            ".var/app/com.valvesoftware.Steam/data/Steam/steamapps/common",
            "Library/Application Support/Steam/steamapps/common",
        ] {
            libraries.push(home.join(rel));
        }
    }
    libraries.push(PathBuf::from(
        r"C:\Program Files (x86)\Steam\steamapps\common",
    ));
    libraries.push(PathBuf::from(r"C:\Program Files\Steam\steamapps\common"));
    let retail = [r"C:\UT2004", r"C:\UnrealTournament", r"C:\UT3"];

    let mut found: Vec<(String, PathBuf)> = Vec::new();
    let mut push = |path: PathBuf| {
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if found.iter().all(|(_, p)| p != &canonical) {
            found.push((file_label(&path), canonical));
        }
    };
    for lib in libraries {
        let Ok(entries) = std::fs::read_dir(&lib) else {
            continue;
        };
        let mut games: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && is_unreal_game(&file_label(p)))
            .collect();
        games.sort();
        games.into_iter().for_each(&mut push);
    }
    for r in retail {
        let p = PathBuf::from(r);
        if p.is_dir() {
            push(p);
        }
    }
    found
}

fn is_unreal_game(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("unreal")
        || (n.starts_with("ut") && (n.contains("2004") || n.contains('3') || n.contains("99")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_unreal_game_folders() {
        assert!(is_unreal_game("Unreal Tournament 2004"));
        assert!(is_unreal_game("Unreal Gold"));
        assert!(is_unreal_game("UT3"));
        assert!(!is_unreal_game("Half-Life 2"));
        assert!(!is_unreal_game("Utopia"));
    }

    #[test]
    fn folder_listing_keeps_dirs_and_unreal_files_only() {
        let dir = std::env::temp_dir().join(format!("unrealizer-tree-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Maps")).unwrap();
        for f in [
            "b.ukx",
            "A.utx",
            "notes.txt",
            "Marine_a.3d",
            "Marine_d.3d",
            ".hidden.u",
        ] {
            std::fs::write(dir.join(f), b"").unwrap();
        }
        let names: Vec<String> = read_folder(&dir)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(names, ["Maps", "A.utx", "b.ukx", "Marine_d.3d"]);
    }

    #[test]
    fn reveal_expands_folders_down_to_a_file() {
        let mut tree = ContentTree::default();
        tree.set_root(PathBuf::from("/games/UT2004"));
        tree.reveal(Path::new("/games/UT2004/Animations/Sub/HumanFemaleA.ukx"));
        assert!(tree.open.contains(Path::new("/games/UT2004/Animations")));
        assert!(tree
            .open
            .contains(Path::new("/games/UT2004/Animations/Sub")));
        assert!(!tree.open.contains(Path::new("/games/UT2004")));
    }
}
