//! The UnrealScript workspace: a class browser, a highlighted code editor
//! with go-to-definition, a plain-language helper, mod templates, and
//! compiling through the game's own `ucc`.
//!
//! All language knowledge lives in `unrealizer_core::script`; this file is
//! only UI. [`ScriptEditor::ui`] draws into any `Ui`, so it can live in the
//! viewer's central area or anywhere else.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{self, text::LayoutJob, Color32, FontId, RichText, TextFormat};
use unrealizer_core::games::{default_steam_roots, detect_installs, Game, GameInstall};
use unrealizer_core::script::compile::{self, CompilePlan, CompileResult, Diagnostic, Severity};
use unrealizer_core::script::help::{explain_error, explain_symbol, SymbolHelp};
use unrealizer_core::script::index::ClassIndex;
use unrealizer_core::script::lexer::{line_of, tokenize, word_at, TokenKind};
use unrealizer_core::script::outline::{outline, MemberKind};
use unrealizer_core::script::source::{
    find_uc_files, read_package_scripts, read_uc_file, ClassSource,
};
use unrealizer_core::script::templates::{self, Place, TemplateKind};
use unrealizer_core::script::Dialect;

use crate::theme;

struct SyntaxColors {
    keyword: Color32,
    modifier: Color32,
    type_name: Color32,
    number: Color32,
    string: Color32,
    name: Color32,
    comment: Color32,
    punct: Color32,
}

impl SyntaxColors {
    fn for_theme(kind: theme::ThemeKind) -> Self {
        if kind.palette().dark_mode {
            SyntaxColors {
                keyword: Color32::from_rgb(0x5C, 0x9C, 0xE6),
                modifier: Color32::from_rgb(0xC5, 0x86, 0xC0),
                type_name: Color32::from_rgb(0x4E, 0xC9, 0xB0),
                number: Color32::from_rgb(0xB5, 0xCE, 0xA8),
                string: Color32::from_rgb(0xCE, 0x91, 0x78),
                name: Color32::from_rgb(0xD7, 0xBA, 0x7D),
                comment: Color32::from_rgb(0x6A, 0x99, 0x55),
                punct: Color32::from_rgb(0xA8, 0xA8, 0xA8),
            }
        } else {
            SyntaxColors {
                keyword: Color32::from_rgb(0x00, 0x52, 0xB3),
                modifier: Color32::from_rgb(0x88, 0x26, 0x8F),
                type_name: Color32::from_rgb(0x0B, 0x72, 0x62),
                number: Color32::from_rgb(0x16, 0x6E, 0x35),
                string: Color32::from_rgb(0xA3, 0x34, 0x1A),
                name: Color32::from_rgb(0x8B, 0x52, 0x05),
                comment: Color32::from_rgb(0x3E, 0x73, 0x33),
                punct: Color32::from_rgb(0x4C, 0x55, 0x64),
            }
        }
    }
}
const FONT_SIZE: f32 = 13.0;

struct Buffer {
    uid: u64,
    class: String,
    package: String,
    /// The file it saves to; `None` for read-only sources from packages.
    path: Option<PathBuf>,
    text: String,
    saved: String,
    crlf: bool,
    /// True when original disk bytes were valid UTF-8 (preserve UTF-8 on save).
    utf8: bool,
    dialect: Dialect,
    /// Where the text came from, for the tab tooltip.
    origin: String,
    goto_line: Option<usize>,
    /// Byte offset of the text cursor.
    cursor: usize,
}

impl Buffer {
    fn read_only(&self) -> bool {
        self.path.is_none()
    }

    fn dirty(&self) -> bool {
        self.text != self.saved
    }
}

enum Job {
    Classes {
        label: String,
        sources: Vec<ClassSource>,
        notes: Vec<String>,
        auto_open: Option<String>,
    },
    Compiled(Result<CompileResult, String>),
}

struct NewMod {
    kind: TemplateKind,
    package: String,
    name: String,
    dialect: Dialect,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum BottomTab {
    Problems,
    Log,
}

/// Cached highlight of the active buffer, so layout isn't redone every frame.
#[derive(Default)]
struct HighlightCache {
    key: u64,
    job: Option<LayoutJob>,
}

pub struct ScriptEditor {
    index: ClassIndex,
    /// Language used for new buffers and highlighting of loose files.
    pub dialect: Dialect,
    installs: Vec<GameInstall>,
    install: Option<usize>,
    buffers: Vec<Buffer>,
    active: Option<usize>,
    next_uid: u64,
    /// The mod's `Classes/` folder new files go to.
    mod_dir: Option<PathBuf>,
    class_filter: String,
    expanded: HashSet<String>,
    open_path: String,
    busy: Option<String>,
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<Job>,
    diagnostics: Vec<Diagnostic>,
    selected_diag: Option<usize>,
    log: String,
    messages: Vec<(Color32, String)>,
    bottom: BottomTab,
    pending_register: Option<CompilePlan>,
    new_mod: Option<NewMod>,
    highlight: HighlightCache,
    help: Option<(String, Option<SymbolHelp>)>,
}

impl Default for ScriptEditor {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_default();
        let installs: Vec<GameInstall> = detect_installs(&default_steam_roots(&home), &[])
            .into_iter()
            .filter(|i| matches!(i.game, Game::Ut99 | Game::Ut2004 | Game::Ut3))
            .collect();
        let mut editor = ScriptEditor {
            index: ClassIndex::default(),
            dialect: Dialect::Ue2,
            install: None,
            installs,
            buffers: Vec::new(),
            active: None,
            next_uid: 0,
            mod_dir: None,
            class_filter: String::new(),
            expanded: HashSet::new(),
            open_path: String::new(),
            busy: None,
            tx,
            rx,
            diagnostics: Vec::new(),
            selected_diag: None,
            log: String::new(),
            messages: Vec::new(),
            bottom: BottomTab::Problems,
            pending_register: None,
            new_mod: None,
            highlight: HighlightCache::default(),
            help: None,
        };
        if !editor.installs.is_empty() {
            editor.select_install(Some(0));
        }
        editor
    }
}

impl ScriptEditor {
    fn note(&mut self, color: Color32, text: impl Into<String>) {
        let text = text.into();
        tracing::info!("script: {text}");
        self.messages.push((color, text));
        if self.messages.len() > 200 {
            self.messages.remove(0);
        }
    }

    fn select_install(&mut self, i: Option<usize>) {
        self.install = i;
        if let Some(inst) = i.and_then(|i| self.installs.get(i)) {
            self.dialect = match inst.game {
                Game::Ut99 => Dialect::Ue1,
                Game::Ut3 => Dialect::Ue3,
                _ => Dialect::Ue2,
            };
        }
    }

    // ---- loading -------------------------------------------------------

    /// Open what the app was started with: a `.uc` file (its whole package
    /// is indexed too) or a folder of sources.
    pub fn open_start(&mut self, ctx: &egui::Context, path: &Path) {
        if path.is_file() {
            if let Some(classes) = path.parent() {
                self.open_path(ctx, classes);
            }
        }
        self.open_path(ctx, path);
    }

    /// Index every class with source in a game's script packages.
    pub fn load_install_classes(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.install.and_then(|i| self.installs.get(i)).cloned() else {
            return;
        };
        if inst.game == Game::Ut3 {
            self.note(
                theme::warn(),
                "UT3 shipped its script packages without source. Download Epic's UT3 script source \
                 release and open its folder here to browse and jump through the stock classes.",
            );
            return;
        }
        let system = inst.root.join("System");
        self.spawn_load(ctx, inst.game.display_name().to_string(), move || {
            let mut sources = Vec::new();
            let mut notes = Vec::new();
            let mut packages: Vec<PathBuf> = std::fs::read_dir(&system)
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("u")))
                        .collect()
                })
                .unwrap_or_default();
            packages.sort();
            for p in packages {
                match read_package_scripts(&p) {
                    Ok(s) => sources.extend(s.sources),
                    Err(e) => notes.push(format!("{e}")),
                }
            }
            (sources, notes)
        });
    }

    fn spawn_load(
        &mut self,
        ctx: &egui::Context,
        label: String,
        work: impl FnOnce() -> (Vec<ClassSource>, Vec<String>) + Send + 'static,
    ) {
        self.spawn_load_with_open(ctx, label, None, work);
    }

    fn spawn_load_with_open(
        &mut self,
        ctx: &egui::Context,
        label: String,
        auto_open: Option<String>,
        work: impl FnOnce() -> (Vec<ClassSource>, Vec<String>) + Send + 'static,
    ) {
        self.busy = Some(format!("Reading {label}…"));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let (sources, notes) = work();
            let _ = tx.send(Job::Classes {
                label,
                sources,
                notes,
                auto_open,
            });
            ctx.request_repaint();
        });
    }

    /// Open a `.uc` / config file or extract scripts from a package and open `class_name`
    /// (or the first class when `class_name` is `None`).
    pub fn open_package_class(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        class_name: Option<String>,
    ) {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(ext.as_str(), "uc" | "uci" | "int" | "upl" | "ini") || path.is_dir() {
            self.open_path(ctx, path);
            return;
        }
        let p = path.to_path_buf();
        let target = class_name.unwrap_or_default();
        self.spawn_load_with_open(ctx, file_name(path), Some(target), move || {
            match read_package_scripts(&p) {
                Ok(s) => {
                    let mut notes = Vec::new();
                    if s.sources.is_empty() {
                        notes.push(format!(
                            "{} has no script source (stripped when cooked).",
                            s.package
                        ));
                    }
                    (s.sources, notes)
                }
                Err(e) => (Vec::new(), vec![e.to_string()]),
            }
        });
    }

    /// Open a `.uc` file, a `.u` package, or a folder of `.uc` files.
    pub fn open_path(&mut self, ctx: &egui::Context, path: &Path) {
        if path.is_dir() {
            if path
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
            {
                self.mod_dir = Some(path.to_path_buf());
            }
            let dir = path.to_path_buf();
            let dialect = self.dialect;
            self.spawn_load(ctx, dir.display().to_string(), move || {
                let mut notes = Vec::new();
                let files = find_uc_files(&dir, 20_000);
                if files.is_empty() {
                    notes.push(format!("No .uc files under {}", dir.display()));
                }
                let sources = files
                    .iter()
                    .filter_map(|f| match read_uc_file(f, dialect) {
                        Ok(s) => Some(s),
                        Err(e) => {
                            notes.push(format!("{}: {e}", f.display()));
                            None
                        }
                    })
                    .collect();
                (sources, notes)
            });
            return;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "uc" | "uci" | "int" | "upl" | "ini" => match read_uc_file(path, self.dialect) {
                Ok(mut src) => {
                    if ext == "uc" {
                        src.dialect = Dialect::guess(&src.text);
                        if let Some(dir) = path.parent().filter(|d| {
                            d.file_name()
                                .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
                        }) {
                            self.mod_dir = Some(dir.to_path_buf());
                        }
                        self.index.insert(src.clone());
                    }
                    let (crlf, utf8) = file_encoding_flags(path);
                    self.open_buffer(src, Some(path.to_path_buf()), crlf, utf8);
                }
                Err(e) => self.note(theme::error(), format!("{}: {e}", path.display())),
            },
            _ => {
                let p = path.to_path_buf();
                self.spawn_load(ctx, file_name(path), move || {
                    match read_package_scripts(&p) {
                        Ok(s) => {
                            let mut notes = Vec::new();
                            if s.sources.is_empty() {
                                notes.push(format!(
                                    "{} has no script source (stripped when cooked).",
                                    s.package
                                ));
                            }
                            (s.sources, notes)
                        }
                        Err(e) => (Vec::new(), vec![e.to_string()]),
                    }
                });
            }
        }
    }

    fn poll_jobs(&mut self) {
        while let Ok(job) = self.rx.try_recv() {
            match job {
                Job::Classes {
                    label,
                    sources,
                    notes,
                    auto_open,
                } => {
                    self.busy = None;
                    let n = sources.len();
                    let first_class = sources.first().map(|s| s.class.clone());
                    let packages: HashSet<String> =
                        sources.iter().map(|s| s.package.clone()).collect();
                    if let Some(first) = sources.first() {
                        self.dialect = first.dialect;
                    }
                    self.index.extend(sources);
                    self.help = None;
                    for note in notes.iter().take(5) {
                        self.note(theme::warn(), note.clone());
                    }
                    if let Some(want) = auto_open {
                        let pick = if want.is_empty() {
                            first_class.as_deref()
                        } else {
                            Some(want.as_str())
                        };
                        if let Some(idx) = pick.and_then(|c| self.index.find(c)) {
                            self.open_class(idx, 1);
                        }
                    }
                    let color = if n > 0 { theme::ok() } else { theme::warn() };
                    self.note(
                        color,
                        format!(
                            "{label}: indexed {n} classes from {} package(s). {} classes known.",
                            packages.len(),
                            self.index.len()
                        ),
                    );
                }
                Job::Compiled(result) => {
                    self.busy = None;
                    match result {
                        Ok(r) => {
                            self.log = r.log;
                            self.diagnostics = r.diagnostics;
                            self.selected_diag = None;
                            let errors = self
                                .diagnostics
                                .iter()
                                .filter(|d| d.severity == Severity::Error)
                                .count();
                            if r.success {
                                self.note(
                                    theme::ok(),
                                    format!(
                                        "Compiled with {} warning(s).",
                                        self.diagnostics.len() - errors
                                    ),
                                );
                                self.bottom = BottomTab::Problems;
                            } else {
                                let msg = if errors == 0 {
                                    "Compile failed. The compiler log below says why.".to_string()
                                } else {
                                    format!("Compile failed: {errors} error(s). See Problems and the compiler log.")
                                };
                                self.note(theme::error(), msg);
                                self.bottom = if self.diagnostics.is_empty() {
                                    BottomTab::Log
                                } else {
                                    BottomTab::Problems
                                };
                            }
                            self.highlight.key = 0;
                        }
                        Err(e) => self.note(theme::error(), e),
                    }
                }
            }
        }
    }

    // ---- buffers -------------------------------------------------------

    fn open_buffer(
        &mut self,
        src: ClassSource,
        path: Option<PathBuf>,
        crlf: bool,
        utf8: bool,
    ) -> usize {
        if let Some(i) = self.buffers.iter().position(|b| {
            (path.is_some() && b.path == path)
                || (path.is_none()
                    && b.path.is_none()
                    && b.class.eq_ignore_ascii_case(&src.class)
                    && b.package.eq_ignore_ascii_case(&src.package))
        }) {
            self.active = Some(i);
            return i;
        }
        self.next_uid += 1;
        self.buffers.push(Buffer {
            uid: self.next_uid,
            class: src.class.clone(),
            package: src.package.clone(),
            origin: src.origin.display().to_string(),
            path,
            saved: src.text.clone(),
            text: src.text,
            crlf,
            utf8,
            dialect: src.dialect,
            goto_line: None,
            cursor: 0,
        });
        self.active = Some(self.buffers.len() - 1);
        self.buffers.len() - 1
    }

    /// Open an indexed class at a line.
    fn open_class(&mut self, class: usize, line: usize) {
        let Some(entry) = self.index.get(class) else {
            return;
        };
        let src = (*entry.source).clone();
        let path = (!src.from_package).then(|| src.origin.clone());
        // An open, edited buffer is newer than the index; reuse it.
        let existing = self.buffers.iter().position(|b| match &path {
            Some(p) => b.path.as_ref() == Some(p),
            None => {
                b.path.is_none()
                    && b.class.eq_ignore_ascii_case(&src.class)
                    && b.package.eq_ignore_ascii_case(&src.package)
            }
        });
        let i = match existing {
            Some(i) => i,
            None => {
                let (crlf, utf8) = path.as_deref().map_or((false, true), file_encoding_flags);
                self.open_buffer(src, path, crlf, utf8)
            }
        };
        self.active = Some(i);
        self.buffers[i].goto_line = Some(line.max(1));
        // A loose source file in a Classes folder is a mod you can add to.
        if self.mod_dir.is_none() {
            self.mod_dir = self.buffers[i]
                .path
                .as_ref()
                .and_then(|p| p.parent())
                .filter(|d| {
                    d.file_name()
                        .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
                })
                .map(Path::to_path_buf);
        }
    }

    fn save(&mut self, i: usize) -> bool {
        let b = &mut self.buffers[i];
        let Some(path) = b.path.clone() else {
            return false;
        };
        let text = if b.crlf {
            b.text.replace("\r\n", "\n").replace('\n', "\r\n")
        } else {
            b.text.clone()
        };
        let bytes = encode_script_bytes(text, b.utf8);
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|_| write_atomic_file(&path, &bytes));
        match result {
            Ok(()) => {
                b.saved = b.text.clone();
                let msg = format!("Saved {}", path.display());
                self.note(theme::ok(), msg);
                true
            }
            Err(e) => {
                self.note(
                    theme::error(),
                    format!("Couldn't save {}: {e}", path.display()),
                );
                false
            }
        }
    }

    fn reindex(&mut self, i: usize) {
        let b = &self.buffers[i];
        if b.path
            .as_ref()
            .is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("uc")))
        {
            self.index.insert(ClassSource {
                class: b.class.clone(),
                package: b.package.clone(),
                dialect: b.dialect,
                text: b.text.clone(),
                origin: b.path.clone().unwrap_or_default(),
                from_package: false,
            });
        }
    }

    // ---- templates ------------------------------------------------------

    fn current_install(&self) -> Option<&GameInstall> {
        self.install.and_then(|i| self.installs.get(i))
    }

    /// Where a new mod package's files go: inside the selected game, or a
    /// local `UnrealScript/<Pkg>` folder when no game is selected.
    fn mod_layout(&self, package: &str) -> (PathBuf, PathBuf, PathBuf) {
        if let Some(plan) = self
            .current_install()
            .and_then(|i| compile::plan(i, package).ok())
        {
            let root = self
                .current_install()
                .map(|i| i.root.clone())
                .unwrap_or_default();
            let config = plan.ini.parent().map(Path::to_path_buf).unwrap_or_default();
            return (plan.classes_dir, root.join("System"), config);
        }
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        let base = home
            .unwrap_or_default()
            .join("UnrealizerMods")
            .join(package);
        (
            base.join("Classes"),
            base.join("System"),
            base.join("Config"),
        )
    }

    fn create_mod(&mut self, m: &NewMod) {
        let (classes, system, config) = self.mod_layout(&m.package);
        let files = templates::render(m.kind, m.dialect, &m.package, &m.name);
        let mut opened = 0;
        for f in files {
            let dir = match f.place {
                Place::Classes => &classes,
                Place::System => &system,
                Place::Config => &config,
            };
            let path = dir.join(&f.name);
            if path.exists() {
                self.note(
                    theme::warn(),
                    format!("{} already exists; left it unchanged.", path.display()),
                );
            } else {
                let text = f.contents.replace('\n', "\r\n");
                if let Err(e) =
                    std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, text))
                {
                    self.note(
                        theme::error(),
                        format!("Couldn't write {}: {e}", path.display()),
                    );
                    continue;
                }
                self.note(theme::ok(), format!("Created {}", path.display()));
            }
            let class = f
                .name
                .rsplit_once('.')
                .map_or(f.name.clone(), |(s, _)| s.to_string());
            let src = ClassSource {
                class,
                package: m.package.clone(),
                dialect: m.dialect,
                text: std::fs::read_to_string(&path)
                    .unwrap_or(f.contents)
                    .replace("\r\n", "\n"),
                origin: path.clone(),
                from_package: false,
            };
            if f.place == Place::Classes {
                self.index.insert(src.clone());
            }
            let (crlf, utf8) = if path.exists() {
                file_encoding_flags(&path)
            } else {
                (true, true)
            };
            self.open_buffer(src, Some(path), crlf, utf8);
            opened += 1;
        }
        self.mod_dir = Some(classes);
        if opened > 0 {
            self.active = self
                .buffers
                .iter()
                .position(|b| b.class == m.name)
                .or(self.active);
        }
    }

    fn new_subclass(&mut self, parent: &str) {
        let Some(dir) = self.mod_dir.clone() else {
            return;
        };
        let package = dir
            .parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "MyMod".into());
        let name = format!("My{parent}");
        let path = dir.join(format!("{name}.uc"));
        let text = format!(
            "//=============================================================================\n\
             // {name}: your version of {parent}. Override its functions below and\n\
             // change its defaults in defaultproperties.\n\
             //=============================================================================\n\
             class {name} extends {parent};\n\n\
             defaultproperties\n{{\n}}\n"
        );
        let src = ClassSource {
            class: name,
            package,
            dialect: self.dialect,
            text: if path.exists() { String::new() } else { text },
            origin: path.clone(),
            from_package: false,
        };
        if path.exists() {
            self.open_path(&egui::Context::default(), &path);
            return;
        }
        let i = self.open_buffer(src, Some(path), true, true);
        self.buffers[i].saved.clear(); // unsaved until the user saves
        self.reindex(i);
    }

    // ---- compiling ------------------------------------------------------

    fn compile_package(&self) -> Option<String> {
        let dir = self
            .active
            .and_then(|i| self.buffers[i].path.as_ref())
            .and_then(|p| p.parent())
            .filter(|d| {
                d.file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
            })
            .map(Path::to_path_buf)
            .or_else(|| self.mod_dir.clone())?;
        dir.parent()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
    }

    fn compile(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.current_install().cloned() else {
            self.note(theme::warn(), "Pick a game install to compile with.");
            return;
        };
        let Some(package) = self.compile_package() else {
            self.note(
                theme::warn(),
                "Open or create a mod first (New mod…). Stock classes can't be recompiled.",
            );
            return;
        };
        let plan = match compile::plan(&inst, &package) {
            Ok(p) => p,
            Err(e) => return self.note(theme::error(), e),
        };
        for p in &plan.problems {
            self.note(theme::error(), p.clone());
        }
        if !plan.can_run() {
            return;
        }
        // A character mod is only a .upl record: registering it would make
        // every later `ucc make` fail looking for its Classes folder.
        let has_sources = std::fs::read_dir(&plan.classes_dir).is_ok_and(|rd| {
            rd.flatten().any(|e| {
                e.path()
                    .extension()
                    .is_some_and(|x| x.eq_ignore_ascii_case("uc"))
            })
        });
        if !has_sources {
            return self.note(
                theme::text(),
                format!(
                    "{package} has no classes to compile. A character is just its .upl file: start the game and it is in the character list."
                ),
            );
        }
        let in_place = self
            .mod_dir
            .as_ref()
            .is_some_and(|d| same_dir(d, &plan.classes_dir));
        if !in_place {
            self.note(
                theme::warn(),
                format!(
                    "{} compiles sources from {}. Create the mod with a game selected, or move your Classes folder there.",
                    inst.game.display_name(),
                    plan.classes_dir.display()
                ),
            );
            return;
        }
        if !compile::is_registered(&plan) {
            self.pending_register = Some(plan);
            return;
        }
        for i in 0..self.buffers.len() {
            if self.buffers[i].dirty() && !self.buffers[i].read_only() {
                self.save(i);
            }
        }
        self.note(theme::text(), format!("Running {}", plan.command_line()));
        self.busy = Some(format!("Compiling {package}…"));
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = compile::run(&plan).map_err(|e| format!("Couldn't run the compiler: {e}"));
            let _ = tx.send(Job::Compiled(result));
            ctx.request_repaint();
        });
    }

    fn open_diagnostic(&mut self, d: usize) {
        self.selected_diag = Some(d);
        let diag = self.diagnostics[d].clone();
        if let Some(i) = self
            .buffers
            .iter()
            .position(|b| !b.read_only() && b.class.eq_ignore_ascii_case(&diag.class))
        {
            self.active = Some(i);
            self.buffers[i].goto_line = Some(diag.line);
            return;
        }
        if let Some(path) = self
            .mod_dir
            .as_ref()
            .map(|d| d.join(format!("{}.uc", diag.class)))
            .filter(|p| p.is_file())
        {
            self.open_path(&egui::Context::default(), &path);
            if let Some(i) = self.active {
                self.buffers[i].goto_line = Some(diag.line);
            }
        } else if let Some(c) = self.index.find(&diag.class) {
            self.open_class(c, diag.line);
        }
    }

    fn go_to_definition(&mut self) {
        let Some(i) = self.active else {
            return;
        };
        let b = &self.buffers[i];
        let Some((s, e)) = word_at(&b.text, b.cursor) else {
            return;
        };
        let word = b.text[s..e].to_string();
        let from = self.index.find(&b.class);
        match self.index.definition(&word, from) {
            Some(def) => self.open_class(def.class, def.line),
            None => self.note(theme::warn(), format!("No definition found for '{word}'. Load the game's stock classes to search them.")),
        }
    }

    // ---- UI -------------------------------------------------------------

    /// Draw the whole workspace into `ui`.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_jobs();
        self.shortcuts(&ctx);
        self.toolbar(ui);
        self.class_browser(ui);
        self.helper_panel(ui);
        self.bottom_panel(ui);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::bg_deep()))
            .show(ui, |ui| self.editor_area(ui));
        self.new_mod_window(&ctx);
        self.register_window(&ctx);
        if self.busy.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (save, f12) = ctx.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::S),
                i.consume_key(egui::Modifiers::NONE, egui::Key::F12),
            )
        });
        if save {
            if let Some(i) = self.active {
                self.save(i);
                self.reindex(i);
            }
        }
        if f12 {
            self.go_to_definition();
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("script_toolbar")
            .frame(theme::header_frame())
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let label = self
                        .current_install()
                        .map_or("No game".to_string(), |i| i.game.display_name().to_string());
                    let mut pick = None;
                    egui::ComboBox::from_id_salt("script_game")
                        .selected_text(label)
                        .width(210.0)
                        .show_ui(ui, |ui| {
                            if ui.selectable_label(self.install.is_none(), "No game").clicked() {
                                pick = Some(None);
                            }
                            for (i, inst) in self.installs.iter().enumerate() {
                                let r = ui.selectable_label(self.install == Some(i), inst.game.display_name());
                                if r.on_hover_text(inst.root.display().to_string()).clicked() {
                                    pick = Some(Some(i));
                                }
                            }
                        })
                        .response
                        .on_hover_text("The game you're modding: sets the language version, where mods go, and which compiler runs.");
                    if let Some(p) = pick {
                        self.select_install(p);
                    }
                    let can_load = self.install.is_some() && self.busy.is_none();
                    if ui
                        .add_enabled(can_load, egui::Button::new("📚 Load stock classes"))
                        .on_hover_text("Read the source of every class the game ships, for browsing and Go to definition.")
                        .clicked()
                    {
                        self.load_install_classes(&ctx);
                    }
                    egui::ComboBox::from_id_salt("script_dialect")
                        .selected_text(self.dialect.label())
                        .show_ui(ui, |ui| {
                            for d in Dialect::ALL {
                                ui.selectable_value(&mut self.dialect, d, d.label());
                            }
                        });
                    ui.separator();
                    if ui.button("✨ New mod…").on_hover_text("Start from a working mutator, weapon, character or game type.").clicked() {
                        self.new_mod = Some(NewMod {
                            kind: TemplateKind::Mutator,
                            package: "MyMod".into(),
                            name: default_class_name(TemplateKind::Mutator).into(),
                            dialect: self.dialect,
                        });
                    }
                    let editable = self.active.is_some_and(|i| !self.buffers[i].read_only());
                    ui.add_enabled_ui(editable, |ui| {
                        ui.menu_button("✂ Snippets", |ui| {
                            for s in templates::snippets(self.dialect) {
                                if ui.button(s.label).on_hover_text(s.help).clicked() {
                                    self.insert_at_cursor(s.body);
                                    ui.close();
                                }
                            }
                        })
                    });
                    if ui.add_enabled(editable, egui::Button::new("💾 Save")).on_hover_text("Ctrl+S").clicked() {
                        if let Some(i) = self.active {
                            self.save(i);
                            self.reindex(i);
                        }
                    }
                    let can_compile = self.install.is_some() && self.busy.is_none();
                    let pkg = self.compile_package();
                    let compile_label = match &pkg {
                        Some(p) => format!("▶ Compile {p}"),
                        None => "▶ Compile".into(),
                    };
                    if ui
                        .add_enabled(can_compile, egui::Button::new(compile_label))
                        .on_hover_text("Saves your files and runs the game's own compiler (ucc make).")
                        .clicked()
                    {
                        self.compile(&ctx);
                    }
                    ui.separator();
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.open_path)
                            .desired_width(260.0)
                            .hint_text("Open a .uc, .u package or folder…"),
                    );
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if (ui.button("Open").clicked() || enter) && !self.open_path.trim().is_empty() {
                        let p = PathBuf::from(self.open_path.trim());
                        if p.exists() {
                            self.open_path(&ctx, &p);
                        } else {
                            self.note(theme::error(), format!("{} doesn't exist", p.display()));
                        }
                    }
                    if let Some(b) = &self.busy {
                        ui.spinner();
                        ui.label(RichText::new(b).color(theme::text_dim()));
                    }
                });
            });
    }

    fn insert_at_cursor(&mut self, body: &str) {
        let Some(i) = self.active else {
            return;
        };
        let b = &mut self.buffers[i];
        let at = b.cursor.min(b.text.len());
        // Indent the snippet to the current line's indentation.
        let line_start = b.text[..at].rfind('\n').map_or(0, |p| p + 1);
        let indent: String = b.text[line_start..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let body = body.replace('\n', &format!("\n{indent}"));
        let body = body.trim_end_matches([' ', '\t']).to_string();
        b.text.insert_str(at, &body);
        b.cursor = at + body.len();
    }

    fn class_browser(&mut self, ui: &mut egui::Ui) {
        let mut open: Option<(usize, usize)> = None;
        egui::Panel::left("script_classes")
            .resizable(true)
            .default_size(250.0)
            .min_size(180.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::panel_header(ui, "🗁", &format!("Classes ({})", self.index.len()));
                egui::Frame::new().inner_margin(egui::Margin::same(6)).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.class_filter)
                            .desired_width(f32::INFINITY)
                            .hint_text("🔍 Find class"),
                    );
                });
                ui.separator();
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    if self.index.is_empty() {
                        ui.label(
                            RichText::new(
                                "No classes yet.\n\nPick your game above and press Load stock classes, \
                                 or open a mod's Classes folder.",
                            )
                            .color(theme::text_dim()),
                        );
                        return;
                    }
                    let filter = self.class_filter.trim().to_ascii_lowercase();
                    if filter.is_empty() {
                        let roots = self.index.roots();
                        for r in roots {
                            self.class_row(ui, r, 0, &mut open);
                        }
                    } else {
                        let mut hits: Vec<usize> = (0..self.index.len())
                            .filter(|&i| self.index.classes()[i].name().to_ascii_lowercase().contains(&filter))
                            .collect();
                        hits.sort_by_key(|&i| {
                            let n = self.index.classes()[i].name().to_ascii_lowercase();
                            (!n.starts_with(&filter), n.len(), n)
                        });
                        for &i in hits.iter().take(400) {
                            let e = &self.index.classes()[i];
                            let r = ui.selectable_label(false, format!("{}  ", e.name()));
                            if r.on_hover_text(format!("{}.{} extends {}", e.source.package, e.name(), e.parent().unwrap_or("-"))).clicked() {
                                open = Some((i, e.outline.line));
                            }
                        }
                    }
                });
            });
        if let Some((c, line)) = open {
            self.open_class(c, line);
        }
    }

    fn class_row(
        &mut self,
        ui: &mut egui::Ui,
        class: usize,
        depth: usize,
        open: &mut Option<(usize, usize)>,
    ) {
        if depth > 64 {
            return;
        }
        let children = self.index.children(class);
        let entry = &self.index.classes()[class];
        let name = entry.name().to_string();
        let key = name.to_ascii_lowercase();
        let package = entry.source.package.clone();
        let line = entry.outline.line;
        let expanded = self.expanded.contains(&key);
        ui.horizontal(|ui| {
            ui.add_space(depth as f32 * 12.0);
            let arrow = match (children.is_empty(), expanded) {
                (true, _) => "  ",
                (false, true) => "⏷",
                (false, false) => "⏵",
            };
            if ui
                .add(egui::Button::new(RichText::new(arrow).size(11.0)).frame(false))
                .clicked()
                && !children.is_empty()
            {
                if expanded {
                    self.expanded.remove(&key);
                } else {
                    self.expanded.insert(key.clone());
                }
            }
            let active = self
                .active
                .is_some_and(|i| self.buffers[i].class.eq_ignore_ascii_case(&name));
            let r = ui.selectable_label(active, RichText::new(&name).color(theme::text_bright()));
            let r = r.on_hover_text(format!("{package} · {} subclasses", children.len()));
            if r.clicked() {
                *open = Some((class, line));
            }
            ui.label(RichText::new(package).size(10.5).color(theme::text_dim()));
        });
        if expanded {
            for c in children {
                self.class_row(ui, c, depth + 1, open);
            }
        }
    }

    fn helper_panel(&mut self, ui: &mut egui::Ui) {
        let mut jump: Option<usize> = None;
        let mut subclass: Option<String> = None;
        let mut replace_word: Option<String> = None;
        egui::Panel::right("script_helper")
            .resizable(true)
            .default_size(300.0)
            .min_size(220.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::panel_header(ui, "💡", "Helper");
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    egui::Frame::new().inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                        // A selected compiler problem comes first.
                        if let Some(d) = self.selected_diag.and_then(|d| self.diagnostics.get(d)) {
                            ui.label(RichText::new("Compiler says").strong().color(theme::error()));
                            ui.label(RichText::new(&d.message).monospace());
                            match explain_error(&d.message) {
                                Some(h) => {
                                    ui.add_space(4.0);
                                    ui.label(RichText::new("What it means").strong());
                                    ui.label(h.meaning);
                                    ui.label(RichText::new("How to fix it").strong());
                                    ui.label(h.fix);
                                }
                                None => {
                                    ui.label(RichText::new("No plain-language note for this one yet; the line it points at is highlighted.").color(theme::text_dim()));
                                }
                            }
                            ui.separator();
                        }
                        let Some(i) = self.active else {
                            ui.label(RichText::new(
                                "Put the cursor on any word to see what it is.\n\n\
                                 F12 or Ctrl+click jumps to where it's defined.\nCtrl+S saves.",
                            ).color(theme::text_dim()));
                            return;
                        };
                        let b = &self.buffers[i];
                        let word = word_at(&b.text, b.cursor).map(|(s, e)| b.text[s..e].to_string()).unwrap_or_default();
                        let from = self.index.find(&b.class);
                        let stale = self.help.as_ref().is_none_or(|(w, _)| *w != word);
                        if stale {
                            let help = explain_symbol(&word, &self.index, from, b.dialect);
                            self.help = Some((word.clone(), help));
                        }
                        if let Some((_, Some(h))) = &self.help {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&h.title).size(16.0).strong().color(theme::text_bright()));
                                theme::badge(ui, &h.kind, theme::accent_warm());
                            });
                            ui.label(&h.summary);
                            for d in &h.details {
                                ui.label(RichText::new(d).size(11.5).color(theme::text_dim()));
                            }
                            if h.kind == "Class" {
                                let tip = if self.mod_dir.is_some() {
                                    "Make your own class that extends this one, in your mod."
                                } else {
                                    "Create or open a mod first (New mod…)."
                                };
                                if ui.add_enabled(self.mod_dir.is_some(), egui::Button::new("➕ Subclass in my mod")).on_hover_text(tip).clicked() {
                                    subclass = Some(h.title.clone());
                                }
                            }
                            ui.separator();
                        } else if word.len() >= 2 && !b.read_only() {
                            let suggestions = self.index.complete(&word, from, 12);
                            if !suggestions.is_empty() {
                                ui.label(RichText::new("Did you mean").strong());
                                ui.horizontal_wrapped(|ui| {
                                    for s in suggestions {
                                        if ui.small_button(&s).clicked() {
                                            replace_word = Some(s);
                                        }
                                    }
                                });
                                ui.separator();
                            }
                        }
                        // Outline of the open class.
                        let o = outline(&b.text, b.dialect);
                        ui.label(RichText::new(format!("In {}", o.name.as_deref().unwrap_or(&b.class))).strong());
                        if let Some(p) = &o.parent {
                            ui.label(RichText::new(format!("extends {p}")).size(11.5).color(theme::text_dim()));
                        }
                        let current_line = line_of(&b.text, b.cursor);
                        for m in &o.members {
                            if m.kind == MemberKind::Variable {
                                continue;
                            }
                            let label = match &m.state {
                                Some(s) => format!("{} {}.{}", m.kind.icon(), s, m.name),
                                None => format!("{} {}", m.kind.icon(), m.name),
                            };
                            let here = current_line >= m.line;
                            let r = ui.selectable_label(false, RichText::new(label).size(12.0).color(if here { theme::text() } else { theme::text_dim() }));
                            if r.on_hover_text(&m.signature).clicked() {
                                jump = Some(m.line);
                            }
                        }
                        let vars = o.members.iter().filter(|m| m.kind == MemberKind::Variable).count();
                        if vars > 0 {
                            egui::CollapsingHeader::new(format!("Variables ({vars})")).id_salt("script_vars").show(ui, |ui| {
                                for m in o.members.iter().filter(|m| m.kind == MemberKind::Variable) {
                                    if ui.selectable_label(false, RichText::new(&m.name).size(12.0)).on_hover_text(&m.signature).clicked() {
                                        jump = Some(m.line);
                                    }
                                }
                            });
                        }
                    });
                });
            });
        if let (Some(line), Some(i)) = (jump, self.active) {
            self.buffers[i].goto_line = Some(line);
        }
        if let Some(parent) = subclass {
            self.new_subclass(&parent);
        }
        if let (Some(word), Some(i)) = (replace_word, self.active) {
            let b = &mut self.buffers[i];
            if let Some((s, e)) = word_at(&b.text, b.cursor) {
                b.text.replace_range(s..e, &word);
                b.cursor = s + word.len();
            }
        }
    }

    fn bottom_panel(&mut self, ui: &mut egui::Ui) {
        let mut open_diag = None;
        egui::Panel::bottom("script_bottom")
            .resizable(true)
            .default_size(140.0)
            .min_size(60.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::header_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let errors = self
                            .diagnostics
                            .iter()
                            .filter(|d| d.severity == Severity::Error)
                            .count();
                        ui.selectable_value(
                            &mut self.bottom,
                            BottomTab::Problems,
                            format!("⚠ Problems ({errors})"),
                        );
                        ui.selectable_value(&mut self.bottom, BottomTab::Log, "📋 Output");
                    });
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(self.bottom == BottomTab::Log)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .show(ui, |ui| match self.bottom {
                                BottomTab::Problems => {
                                    if self.diagnostics.is_empty() {
                                        for (c, m) in &self.messages {
                                            ui.label(RichText::new(m).size(12.0).color(*c));
                                        }
                                        if self.messages.is_empty() {
                                            ui.label(
                                                RichText::new(
                                                    "No problems. Compile to check your mod.",
                                                )
                                                .color(theme::text_dim()),
                                            );
                                        }
                                    }
                                    for (i, d) in self.diagnostics.iter().enumerate() {
                                        let (icon, color) = match d.severity {
                                            Severity::Error => ("⛔", theme::error()),
                                            Severity::Warning => ("⚠", theme::warn()),
                                        };
                                        let text = RichText::new(format!(
                                            "{icon} {}.uc:{}  {}",
                                            d.class, d.line, d.message
                                        ))
                                        .size(12.0)
                                        .color(color);
                                        if ui
                                            .selectable_label(self.selected_diag == Some(i), text)
                                            .clicked()
                                        {
                                            open_diag = Some(i);
                                        }
                                    }
                                }
                                BottomTab::Log => {
                                    for (c, m) in &self.messages {
                                        ui.label(RichText::new(m).size(12.0).color(*c));
                                    }
                                    if !self.log.is_empty() {
                                        ui.separator();
                                        ui.label(RichText::new(&self.log).monospace().size(11.5));
                                    }
                                }
                            });
                    });
            });
        if let Some(d) = open_diag {
            self.open_diagnostic(d);
        }
    }

    fn editor_area(&mut self, ui: &mut egui::Ui) {
        // Tabs.
        let mut close = None;
        theme::header_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::horizontal()
                .id_salt("script_tabs")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (i, b) in self.buffers.iter().enumerate() {
                            let mut title = b.class.clone();
                            if b.path.as_ref().is_some_and(|p| {
                                p.extension().is_some_and(|e| !e.eq_ignore_ascii_case("uc"))
                            }) {
                                title = b.path.as_ref().map(|p| file_name(p)).unwrap_or(title);
                            }
                            if b.dirty() {
                                title.push_str(" •");
                            }
                            if b.read_only() {
                                title = format!("🔒 {title}");
                            }
                            let r = ui.selectable_label(self.active == Some(i), title);
                            let tip = if b.read_only() {
                                format!(
                                    "{}.{} from {} (read-only: subclass it to change it)",
                                    b.package, b.class, b.origin
                                )
                            } else {
                                b.origin.clone()
                            };
                            if r.on_hover_text(tip).clicked() {
                                self.active = Some(i);
                            }
                            if ui.small_button("✖").clicked() {
                                close = Some(i);
                            }
                            ui.add_space(6.0);
                        }
                    });
                });
        });
        if let Some(i) = close {
            self.buffers.remove(i);
            self.active = match self.active {
                Some(a) if a > i => Some(a - 1),
                Some(a) if a == i => {
                    (!self.buffers.is_empty()).then(|| i.min(self.buffers.len() - 1))
                }
                a => a,
            };
            self.highlight.key = 0;
        }
        let Some(i) = self.active else {
            self.welcome(ui);
            return;
        };
        self.code_view(ui, i);
    }

    fn welcome(&mut self, ui: &mut egui::Ui) {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new("UnrealScript").size(26.0).strong().color(theme::text_bright()));
            ui.label(RichText::new("UT99 · UT2004 · UC2 · UT3").color(theme::text_dim()));
            ui.add_space(16.0);
            ui.label("1. Pick your game at the top left and press 📚 Load stock classes.");
            ui.label("2. Browse classes on the left. Click a word and the Helper explains it.");
            ui.label("3. Press ✨ New mod… to start from a working mutator, weapon, character or game type.");
            ui.label("4. Press ▶ Compile. Errors show up below, with a plain-language fix.");
        });
    }

    fn code_view(&mut self, ui: &mut egui::Ui, i: usize) {
        let font = FontId::monospace(FONT_SIZE);
        let row_h = ui.fonts_mut(|f| f.row_height(&font));
        let error_lines: HashSet<usize> = self
            .diagnostics
            .iter()
            .filter(|d| {
                d.class.eq_ignore_ascii_case(&self.buffers[i].class) && !self.buffers[i].read_only()
            })
            .map(|d| d.line)
            .collect();
        let b = &mut self.buffers[i];
        let id = egui::Id::unique(("script_buffer", b.uid));

        // A pending jump: put the cursor on the line and scroll to it.
        let mut scroll_to = None;
        if let Some(line) = b.goto_line.take() {
            let byte = line_start_byte(&b.text, line);
            b.cursor = byte;
            let ci = b.text[..byte].chars().count();
            let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(ci),
                )));
            egui::TextEdit::store_state(ui.ctx(), id, state);
            ui.ctx().memory_mut(|m| m.request_focus(id));
            scroll_to = Some(((line.saturating_sub(6)) as f32 * row_h).max(0.0));
        }

        let lines = b.text.split('\n').count();
        let gutter: String = (1..=lines).map(|n| format!("{n:>5}\n")).collect();
        let dialect = b.dialect;
        let read_only = b.read_only();
        let index = &self.index;
        let cache = &mut self.highlight;
        let key = {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            b.uid.hash(&mut h);
            b.text.hash(&mut h);
            index.len().hash(&mut h);
            (theme::active() as u8).hash(&mut h);
            let mut el: Vec<_> = error_lines.iter().collect();
            el.sort();
            el.hash(&mut h);
            h.finish()
        };
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, _wrap: f32| {
            if cache.key != key || cache.job.as_ref().is_none_or(|j| j.text != buf.as_str()) {
                cache.job = Some(highlight(buf.as_str(), dialect, index, &error_lines));
                cache.key = key;
            }
            let job = cache.job.clone().unwrap_or_default();
            ui.fonts_mut(|f| f.layout_job(job))
        };

        let mut area = egui::ScrollArea::both()
            .id_salt(("script_scroll", b.uid))
            .auto_shrink([false, false]);
        if let Some(y) = scroll_to {
            area = area.vertical_scroll_offset(y);
        }
        let mut clicked_with_ctrl = false;
        area.show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.label(
                    RichText::new(gutter)
                        .font(font.clone())
                        .color(theme::text_dim())
                        .line_height(Some(row_h)),
                );
                let mut ro_text: &str = &b.text;
                let text: &mut dyn egui::TextBuffer =
                    if read_only { &mut ro_text } else { &mut b.text };
                let output = egui::TextEdit::multiline(text)
                    .id(id)
                    .code_editor()
                    .font(font.clone())
                    .frame(egui::Frame::NONE)
                    .background_color(theme::bg_deep())
                    .desired_width(f32::INFINITY)
                    .desired_rows(lines.max(30))
                    .layouter(&mut layouter)
                    .show(ui);
                if let Some(r) = output.cursor_range {
                    let ci = r.primary.index.0;
                    b.cursor = b
                        .text
                        .char_indices()
                        .nth(ci)
                        .map_or(b.text.len(), |(bi, _)| bi);
                }
                if output.response.clicked() && ui.input(|i| i.modifiers.command) {
                    clicked_with_ctrl = true;
                }
            });
        });
        let changed = !b.read_only()
            && b.text.as_str() != self.highlight.job.as_ref().map_or("", |j| j.text.as_str());
        if changed {
            self.reindex(i);
        }
        if clicked_with_ctrl {
            self.go_to_definition();
        }
    }

    fn new_mod_window(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.new_mod.take() else {
            return;
        };
        let mut open = true;
        let mut create = false;
        let (classes, system, config) = self.mod_layout(m.package.trim());
        egui::Window::new("New mod")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            // Open in the middle, clear of the menu bar.
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label("What do you want to make?");
                for k in TemplateKind::ALL {
                    let before = m.kind;
                    if ui.radio_value(&mut m.kind, k, k.label()).on_hover_text(k.blurb()).changed()
                        && m.name == default_class_name(before)
                    {
                        m.name = default_class_name(k).to_string();
                    }
                }
                ui.label(RichText::new(m.kind.blurb()).color(theme::text_dim()));
                ui.add_space(6.0);
                egui::Grid::new("new_mod_grid").num_columns(2).show(ui, |ui| {
                    ui.label("Game");
                    egui::ComboBox::from_id_salt("new_mod_dialect")
                        .selected_text(m.dialect.label())
                        .show_ui(ui, |ui| {
                            for d in Dialect::ALL {
                                ui.selectable_value(&mut m.dialect, d, d.label());
                            }
                        });
                    ui.end_row();
                    ui.label("Package");
                    ui.text_edit_singleline(&mut m.package).on_hover_text("Your mod's name; it becomes <Package>.u. Letters, digits and _ only.");
                    ui.end_row();
                    ui.label("Class name");
                    ui.text_edit_singleline(&mut m.name);
                    ui.end_row();
                });
                ui.add_space(6.0);
                let files = templates::render(m.kind, m.dialect, m.package.trim(), m.name.trim());
                ui.label(RichText::new("Files:").strong());
                for f in &files {
                    let dir = match f.place {
                        Place::Classes => &classes,
                        Place::System => &system,
                        Place::Config => &config,
                    };
                    ui.label(RichText::new(dir.join(&f.name).display().to_string()).size(11.0).color(theme::text_dim()));
                }
                if self.install.is_none() {
                    ui.label(RichText::new("No game selected: files go in your UnrealizerMods folder and can't be compiled until moved into a game.").size(11.0).color(theme::warn()));
                }
                let valid = is_ident(m.package.trim()) && is_ident(m.name.trim());
                if !valid {
                    ui.label(RichText::new("Names must start with a letter and use only letters, digits and _.").color(theme::error()));
                }
                if ui.add_enabled(valid, egui::Button::new("Create")).clicked() {
                    create = true;
                }
            });
        if create {
            m.package = m.package.trim().to_string();
            m.name = m.name.trim().to_string();
            self.dialect = m.dialect;
            self.create_mod(&m);
        } else if open {
            self.new_mod = Some(m);
        }
    }

    fn register_window(&mut self, ctx: &egui::Context) {
        let Some(plan) = self.pending_register.clone() else {
            return;
        };
        let mut decided = None;
        egui::Window::new("Register your package")
            .collapsible(false)
            .resizable(false)
            // Open in the middle, clear of the menu bar.
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .show(ctx, |ui| {
                ui.label(format!(
                    "The compiler only builds packages listed in {}. Add this line to its [{}] section?",
                    file_name(&plan.ini),
                    plan.ini_section
                ));
                ui.label(RichText::new(&plan.ini_line).monospace().color(theme::text_bright()));
                ui.label(RichText::new(format!("A backup is saved as {}.bak first.", file_name(&plan.ini))).size(11.0).color(theme::text_dim()));
                ui.horizontal(|ui| {
                    if ui.button("Add it and compile").clicked() {
                        decided = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decided = Some(false);
                    }
                });
            });
        match decided {
            Some(true) => {
                self.pending_register = None;
                match compile::register(&plan) {
                    Ok(_) => {
                        self.note(
                            theme::ok(),
                            format!("Added {} to {}", plan.ini_line, plan.ini.display()),
                        );
                        self.compile(ctx);
                    }
                    Err(e) => self.note(
                        theme::error(),
                        format!("Couldn't update {}: {e}", plan.ini.display()),
                    ),
                }
            }
            Some(false) => self.pending_register = None,
            None => {}
        }
    }
}

/// A `.uc` file, a `Classes` folder, or a folder holding `<Pkg>/Classes`.
pub fn is_script_path(path: &Path) -> bool {
    if path.is_file() {
        return path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("uc"));
    }
    if path
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("Classes"))
    {
        return true;
    }
    std::fs::read_dir(path).is_ok_and(|rd| {
        rd.flatten().any(|e| {
            let classes = e.path().join("Classes");
            classes.is_dir() && find_uc_files(&classes, 1).len() == 1
        })
    })
}

/// Syntax-highlight `src` into a layout job for the given UI theme.
fn highlight(
    src: &str,
    dialect: Dialect,
    index: &ClassIndex,
    error_lines: &HashSet<usize>,
) -> LayoutJob {
    highlight_for(src, dialect, index, error_lines, theme::active())
}

fn highlight_for(
    src: &str,
    dialect: Dialect,
    index: &ClassIndex,
    error_lines: &HashSet<usize>,
    kind: theme::ThemeKind,
) -> LayoutJob {
    let syn = SyntaxColors::for_theme(kind);
    let pal = kind.palette();
    let error_bg = pal.error_bg;
    let font = FontId::monospace(FONT_SIZE);
    let mut job = LayoutJob {
        text: String::new(),
        ..Default::default()
    };
    job.wrap.max_width = f32::INFINITY;
    let mut line = 1usize;
    for t in tokenize(src, dialect) {
        let text = t.text(src);
        let color = match t.kind {
            TokenKind::Keyword => syn.keyword,
            TokenKind::Modifier => syn.modifier,
            TokenKind::Type => syn.type_name,
            TokenKind::Ident if index.find(text).is_some() => syn.type_name,
            TokenKind::Ident | TokenKind::Whitespace => pal.text,
            TokenKind::Number => syn.number,
            TokenKind::String => syn.string,
            TokenKind::Name => syn.name,
            TokenKind::Comment => syn.comment,
            TokenKind::Directive => pal.accent_warm,
            TokenKind::Punct => syn.punct,
        };
        if error_lines.is_empty() {
            job.append(text, 0.0, TextFormat::simple(font.clone(), color));
        } else {
            // Split per line so only the offending lines get a background.
            for (k, part) in text.split_inclusive('\n').enumerate() {
                if k > 0 {
                    line += 1;
                }
                let mut fmt = TextFormat::simple(font.clone(), color);
                if error_lines.contains(&line) {
                    fmt.background = error_bg;
                }
                job.append(part, 0.0, fmt);
            }
            if text.ends_with('\n') {
                line += 1;
            }
            continue;
        }
    }
    job
}

fn default_class_name(kind: TemplateKind) -> &'static str {
    match kind {
        TemplateKind::Mutator => "MyMutator",
        TemplateKind::Weapon => "MyGun",
        TemplateKind::Character => "MyCharacter",
        TemplateKind::GameType => "MyGameType",
    }
}

fn line_start_byte(text: &str, line: usize) -> usize {
    if line <= 1 {
        return 0;
    }
    text.match_indices('\n')
        .nth(line - 2)
        .map_or(text.len(), |(i, _)| i + 1)
}

fn is_ident(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canon(a) == canon(b)
        || a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn file_encoding_flags(path: &Path) -> (bool, bool) {
    match std::fs::read(path) {
        Ok(b) => (
            b.windows(2).any(|w| w == b"\r\n"),
            std::str::from_utf8(&b).is_ok(),
        ),
        Err(_) => (false, true),
    }
}

fn encode_script_bytes(text: String, utf8: bool) -> Vec<u8> {
    if utf8 {
        return text.into_bytes();
    }
    if text.chars().all(|c| (c as u32) < 256) {
        text.chars().map(|c| c as u8).collect()
    } else {
        text.into_bytes()
    }
}

fn write_atomic_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unrealizer");
    let tmp = parent.join(format!(".{stem}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_keeps_text_and_marks_errors() {
        let src = "class A extends B;\nvar int X;\n// c\n";
        let idx = ClassIndex::default();
        let kind = theme::ThemeKind::Slate;
        let job = highlight_for(src, Dialect::Ue2, &idx, &HashSet::new(), kind);
        assert_eq!(job.text, src);
        let errors: HashSet<usize> = [2].into();
        let job = highlight_for(src, Dialect::Ue2, &idx, &errors, kind);
        assert_eq!(job.text, src);
        let marked: String = job
            .sections
            .iter()
            .filter(|s| s.format.background == kind.palette().error_bg)
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(marked, "var int X;\n");
    }

    #[test]
    fn known_classes_are_coloured() {
        let mut idx = ClassIndex::default();
        idx.insert(ClassSource {
            class: "Mutator".into(),
            package: "Engine".into(),
            dialect: Dialect::Ue2,
            text: "class Mutator extends Info;".into(),
            origin: PathBuf::new(),
            from_package: true,
        });
        let src = "class A extends Mutator;";
        let kind = theme::ThemeKind::Slate;
        let job = highlight_for(src, Dialect::Ue2, &idx, &HashSet::new(), kind);
        let s = job
            .sections
            .iter()
            .find(|s| &src[s.byte_range.start.0..s.byte_range.end.0] == "Mutator")
            .unwrap();
        assert_eq!(s.format.color, SyntaxColors::for_theme(kind).type_name);
    }

    #[test]
    fn line_starts() {
        let t = "a\nbb\nccc";
        assert_eq!(line_start_byte(t, 1), 0);
        assert_eq!(line_start_byte(t, 3), 5);
        assert_eq!(line_start_byte(t, 9), t.len());
    }

    #[test]
    fn encode_script_bytes_preserves_original_encoding() {
        assert_eq!(encode_script_bytes("café".into(), true), "café".as_bytes());
        assert_eq!(encode_script_bytes("café".into(), false), b"caf\xe9");
    }
}
