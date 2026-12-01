//! The asset viewer application: content browser, viewport, details, log.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use eframe::egui::{self, Color32, RichText};

use crate::anim::AnimPlayer;
use crate::browser::{ContentTree, TreeEvent, TreeHighlight};
use crate::builder::{BuilderEvent, CharacterBuilder};
use crate::loaders::{self, PackageEntry};
use crate::mapbuilder::{MapBuilder, MapEvent};
use crate::photo::panel::{PhotoEvent, PhotoPanel};
use crate::print_panel::{PrintAction, PrintPanel};
use crate::scene::{Scene, ViewMesh};
use crate::script_editor::ScriptEditor;
use crate::theme;
use crate::viewport::Viewport;
use crate::weapon_builder::WeaponBuilder;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Info,
    Ok,
    Warn,
    Error,
}

struct LogLine {
    at: f32,
    level: LogLevel,
    text: String,
}

/// What was asked to load, so the result can be matched to the selection.
#[derive(Clone, PartialEq)]
struct LoadRequest {
    path: PathBuf,
    object: Option<PackageEntry>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Details,
    Builder,
    Map,
    Photo,
    Weapons,
}

type LoadResult = (LoadRequest, anyhow::Result<ViewMesh>, f32);

/// The top-level workspaces, switched from the menu bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Workspace {
    Viewer,
    Script,
}

pub struct ViewerApp {
    /// The scene shown in the viewport. Public so embedding tools can drive it.
    pub scene: Scene,
    pub viewport: Viewport,
    pub player: AnimPlayer,
    pub builder: CharacterBuilder,
    pub map_builder: MapBuilder,
    /// The viewport shows the Map Builder's layout (keep the camera on edits).
    map_shown: bool,
    pub photo: PhotoPanel,
    pub weapon_builder: WeaponBuilder,
    right_tab: RightTab,
    tree: ContentTree,
    selected: Option<LoadRequest>,
    loading: Option<LoadRequest>,
    tx: mpsc::Sender<LoadResult>,
    rx: mpsc::Receiver<LoadResult>,
    thumbnails: Vec<Option<egui::TextureHandle>>,
    thumbnails_for: Option<u64>,
    log: Vec<LogLine>,
    started: Instant,
    workspace: Workspace,
    /// The UnrealScript editor workspace.
    pub script: ScriptEditor,
    print: PrintPanel,
    /// The asset scene while a print preview is shown.
    stashed_scene: Option<Scene>,
}

impl ViewerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        theme::apply(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let folder = match &start {
            Some(p) if p.is_dir() => p.clone(),
            Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_default(),
            None => default_folder(),
        };
        let mut app = ViewerApp {
            scene: Scene::default(),
            viewport: Viewport::default(),
            player: AnimPlayer::default(),
            builder: CharacterBuilder::default(),
            map_builder: {
                let mut m = MapBuilder::default();
                m.refresh();
                m
            },
            map_shown: false,
            photo: PhotoPanel::default(),
            weapon_builder: WeaponBuilder::default(),
            right_tab: RightTab::Details,
            tree: ContentTree::new(folder),
            selected: None,
            loading: None,
            tx,
            rx,
            thumbnails: Vec::new(),
            thumbnails_for: None,
            log: Vec::new(),
            started: Instant::now(),
            workspace: Workspace::Viewer,
            script: ScriptEditor::default(),
            print: PrintPanel::default(),
            stashed_scene: None,
        };
        app.log(LogLevel::Info, "Unrealizer viewer ready".into());
        if let Some(p) = start
            .as_ref()
            .filter(|p| crate::script_editor::is_script_path(p))
        {
            app.workspace = Workspace::Script;
            app.script.open_start(&cc.egui_ctx, p);
            return app;
        }
        if let Some(p) = start.filter(|p| p.is_file()) {
            app.tree.reveal(&p);
            app.request_load(&cc.egui_ctx, p, None);
        }
        app
    }

    fn log(&mut self, level: LogLevel, text: String) {
        let at = self.started.elapsed().as_secs_f32();
        match level {
            LogLevel::Error => tracing::warn!("{text}"),
            _ => tracing::info!("{text}"),
        }
        self.log.push(LogLine { at, level, text });
    }

    /// Load a file in the background; the viewport keeps running meanwhile.
    pub fn request_load(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        object: Option<PackageEntry>,
    ) {
        let request = LoadRequest { path, object };
        self.selected = Some(request.clone());
        self.loading = Some(request.clone());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            let result = loaders::load(&request.path, request.object.as_ref());
            let _ = tx.send((request, result, t.elapsed().as_secs_f32()));
            ctx.request_repaint();
        });
    }

    fn poll_loads(&mut self) {
        while let Ok((request, result, secs)) = self.rx.try_recv() {
            if self.loading.as_ref() == Some(&request) {
                self.loading = None;
            }
            let label = match &request.object {
                Some(o) => format!("{} › {}", file_name(&request.path), o.name),
                None => file_name(&request.path),
            };
            match result {
                Ok(mesh) => {
                    self.stashed_scene = None;
                    self.log(
                        LogLevel::Ok,
                        format!(
                            "Loaded {label}: {} verts, {} tris, {} bones ({:.0} ms)",
                            mesh.positions.len(),
                            mesh.triangle_count(),
                            mesh.bones.len(),
                            secs * 1000.0
                        ),
                    );
                    self.show_single(mesh);
                }
                Err(e) => self.log(LogLevel::Error, format!("{label}: {e:#}")),
            }
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("menu")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.label(
                        RichText::new("⚡ UNREALIZER")
                            .strong()
                            .color(theme::TEXT_BRIGHT),
                    );
                    ui.add_space(12.0);
                    ui.selectable_value(&mut self.workspace, Workspace::Viewer, "👁 Viewer");
                    ui.selectable_value(&mut self.workspace, Workspace::Script, "📜 UnrealScript");
                    ui.add_space(12.0);
                    ui.menu_button("File", |ui| {
                        if ui
                            .add_enabled(self.selected.is_some(), egui::Button::new("⬇ 3D Print…"))
                            .on_hover_text(
                                "Export the open asset for a 3D printer (STL / 3MF / OBJ)",
                            )
                            .clicked()
                        {
                            self.open_print(ui.ctx());
                        }
                        if ui.button("Clear viewport").clicked() {
                            self.scene.clear();
                            self.selected = None;
                        }
                        if ui.button("Quit").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button("Tools", |ui| {
                        if ui.button("🔨 Character Builder").clicked() {
                            self.right_tab = RightTab::Builder;
                        }
                        if ui.button("🗺 Map Builder").clicked() {
                            self.right_tab = RightTab::Map;
                            self.map_builder.refresh();
                        }
                        if ui.button("📷 Photo Mode").clicked() {
                            self.right_tab = RightTab::Photo;
                        }
                        if ui.button("🔫 Weapon Builder").clicked() {
                            self.right_tab = RightTab::Weapons;
                        }
                    });
                    ui.menu_button("View", |ui| {
                        for mode in crate::render::ViewMode::ALL {
                            ui.radio_value(&mut self.viewport.options.mode, mode, mode.label());
                        }
                        ui.separator();
                        ui.checkbox(&mut self.viewport.options.show_grid, "Grid");
                        ui.checkbox(&mut self.viewport.options.show_bones, "Skeleton");
                    });
                    ui.menu_button("Help", |ui| {
                        ui.label("Unrealizer asset viewer");
                        ui.label(
                            RichText::new("UT99 · UT2004 · UC2 · UT3 · UE4 · UE5")
                                .color(theme::TEXT_DIM),
                        );
                    });
                });
            });
    }

    fn open_print(&mut self, ctx: &egui::Context) {
        if let Some(sel) = self.selected.clone() {
            self.print
                .open_for(ctx, &sel.path, sel.object.map(|o| o.name));
        }
    }

    fn print_window(&mut self, ctx: &egui::Context) {
        for action in self.print.ui(ctx) {
            match action {
                PrintAction::ShowPreview(mesh) => {
                    if self.stashed_scene.is_none() {
                        self.stashed_scene = Some(self.scene.clone());
                    }
                    self.scene.set_single(*mesh);
                }
                PrintAction::RestoreAsset => {
                    if let Some(s) = self.stashed_scene.take() {
                        // Its older revision differs from the preview's, so
                        // the viewport re-uploads it.
                        self.scene = s;
                    }
                }
                PrintAction::Log(ok, text) => {
                    self.log(if ok { LogLevel::Ok } else { LogLevel::Error }, text)
                }
            }
        }
    }

    fn content_browser(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::left("content_browser")
            .resizable(true)
            .default_size(320.0)
            .min_size(220.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::panel_header(ui, "🗁", "Content Browser");
                egui::Frame::new()
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("⬆").on_hover_text("Parent folder").clicked() {
                                if let Some(parent) = self.tree.root().and_then(Path::parent) {
                                    self.tree.set_root(parent.to_path_buf());
                                }
                            }
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut self.tree.path_edit)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Folder path"),
                            );
                            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let path = PathBuf::from(self.tree.path_edit.trim());
                                self.tree.set_root(path);
                            }
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.tree.filter)
                                .desired_width(f32::INFINITY)
                                .hint_text("🔍 Search assets"),
                        );
                    });
                ui.separator();
                let events = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let hl = TreeHighlight {
                            path: self.selected.as_ref().map(|s| s.path.as_path()),
                            object: self.selected.as_ref().and_then(|s| s.object.as_ref()),
                            loading: self.loading.as_ref().map(|l| l.path.as_path()),
                        };
                        self.tree.ui(ui, hl)
                    })
                    .inner;
                for event in events {
                    match event {
                        TreeEvent::Load(path, obj) => self.request_load(&ctx, path, obj),
                        TreeEvent::Error(e) => self.log(LogLevel::Warn, e),
                    }
                }
            });
    }

    fn refresh_thumbnails(&mut self, ctx: &egui::Context) {
        if self.thumbnails_for == Some(self.scene.revision()) {
            return;
        }
        self.thumbnails_for = Some(self.scene.revision());
        self.thumbnails = self
            .scene
            .models()
            .first()
            .map(|m| {
                m.mesh
                    .materials
                    .iter()
                    .map(|mat| {
                        let img = mat.texture.as_ref()?;
                        let pixels_ok = img.pixels.len() == (img.width * img.height * 4) as usize;
                        pixels_ok.then(|| {
                            ctx.load_texture(
                                &img.name,
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [img.width as usize, img.height as usize],
                                    &img.pixels,
                                ),
                                egui::TextureOptions::LINEAR,
                            )
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    fn details(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        self.refresh_thumbnails(&ui.ctx().clone());
        egui::Panel::right("details")
            .resizable(true)
            .default_size(330.0)
            .min_size(260.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::header_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.right_tab, RightTab::Details, "☰ Details");
                        ui.selectable_value(
                            &mut self.right_tab,
                            RightTab::Builder,
                            "🔨 Character Builder",
                        );
                        if ui
                            .selectable_value(&mut self.right_tab, RightTab::Map, "🗺 Map Builder")
                            .clicked()
                        {
                            self.map_builder.refresh();
                        }
                        ui.selectable_value(&mut self.right_tab, RightTab::Photo, "📷 Photo");
                        ui.selectable_value(
                            &mut self.right_tab,
                            RightTab::Weapons,
                            "🔫 Weapon Builder",
                        );
                    });
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| match self.right_tab {
                                RightTab::Details => self.details_body(ui),
                                RightTab::Builder => self.builder_body(ui),
                                RightTab::Map => self.map_body(ui),
                                RightTab::Photo => self.photo_body(ui, frame),
                                RightTab::Weapons => self.weapon_builder_body(ui),
                            });
                    });
            });
    }

    fn builder_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        self.handle_builder_events(events);
    }

    fn weapon_builder_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.weapon_builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        self.handle_builder_events(events);
    }

    fn handle_builder_events(&mut self, events: Vec<BuilderEvent>) {
        for event in events {
            match event {
                BuilderEvent::Show(mesh) => self.show_single(*mesh),
                BuilderEvent::ShowMany(models) => {
                    self.map_shown = false;
                    self.viewport.keep_camera = false;
                    self.scene.clear();
                    for (mesh, transform) in models {
                        self.scene.add(mesh, transform);
                    }
                }
                BuilderEvent::Info(text) => self.log(LogLevel::Ok, text),
                BuilderEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    /// Show one asset; the camera frames it.
    fn show_single(&mut self, mesh: ViewMesh) {
        self.map_shown = false;
        self.viewport.keep_camera = false;
        self.scene.set_single(mesh);
    }

    fn map_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.map_builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        for event in events {
            match event {
                MapEvent::Show(models) => {
                    // Frame the layout when it first appears, then leave the
                    // camera where the user put it while they edit.
                    self.viewport.keep_camera = self.map_shown;
                    self.map_shown = true;
                    self.scene.clear();
                    for (mesh, transform) in models {
                        self.scene.add_shared(mesh, transform);
                    }
                }
                MapEvent::Info(text) => self.log(LogLevel::Ok, text),
                MapEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    fn photo_body(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let events = self
            .photo
            .ui(ui, frame, &mut self.scene, &mut self.viewport, &self.player);
        self.photo_events(events);
    }

    fn photo_events(&mut self, events: Vec<PhotoEvent>) {
        for event in events {
            match event {
                PhotoEvent::Info(text) => self.log(LogLevel::Ok, text),
                PhotoEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    fn details_body(&mut self, ui: &mut egui::Ui) {
        let Some(model) = self.scene.models().first() else {
            ui.label(RichText::new("Nothing selected").color(theme::TEXT_DIM));
            return;
        };
        let mesh = model.mesh.clone();
        ui.label(
            RichText::new(&mesh.name)
                .size(17.0)
                .strong()
                .color(theme::TEXT_BRIGHT),
        );
        ui.horizontal(|ui| {
            theme::badge(ui, mesh.kind.label(), theme::ACCENT_WARM);
            ui.label(
                RichText::new(&mesh.source)
                    .color(theme::TEXT_DIM)
                    .size(11.0),
            );
        });
        ui.add_space(6.0);

        egui::CollapsingHeader::new("Mesh")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("stats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        let mut row = |k: &str, v: String| {
                            ui.label(RichText::new(k).color(theme::TEXT_DIM));
                            ui.label(v);
                            ui.end_row();
                        };
                        row("Vertices", mesh.positions.len().to_string());
                        row("Triangles", mesh.triangle_count().to_string());
                        row("Sections", mesh.sections.len().to_string());
                        row("Materials", mesh.materials.len().to_string());
                        row("Bones", mesh.bones.len().to_string());
                        row("Animations", mesh.animation_names.len().to_string());
                        if mesh.morph_target_count > 0 {
                            row("Morph frames", mesh.morph_target_count.to_string());
                        }
                        if let Some((lo, hi)) = mesh.bounds() {
                            let s = hi - lo;
                            row(
                                "Bounds (uu)",
                                format!("{:.0} × {:.0} × {:.0}", s.x, s.y, s.z),
                            );
                        }
                    });
            });

        egui::CollapsingHeader::new(format!("Materials ({})", mesh.materials.len()))
            .default_open(true)
            .show(ui, |ui| {
                for (i, mat) in mesh.materials.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let size = egui::vec2(36.0, 36.0);
                        match self.thumbnails.get(i).and_then(|t| t.as_ref()) {
                            Some(tex) => {
                                ui.add(egui::Image::new((tex.id(), size)).corner_radius(2));
                            }
                            None => {
                                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                let c = mat.base_color;
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    Color32::from_rgb(
                                        (c[0] * 255.0) as u8,
                                        (c[1] * 255.0) as u8,
                                        (c[2] * 255.0) as u8,
                                    ),
                                );
                            }
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&mat.name).color(theme::TEXT_BRIGHT));
                            let detail = match &mat.texture {
                                Some(t) => format!("Slot {i} · {}×{}", t.width, t.height),
                                None => format!("Slot {i} · no texture"),
                            };
                            ui.label(RichText::new(detail).size(11.0).color(theme::TEXT_DIM));
                        });
                    });
                }
            });

        if !mesh.bones.is_empty() {
            egui::CollapsingHeader::new(format!("Skeleton ({})", mesh.bones.len()))
                .default_open(false)
                .show(ui, |ui| {
                    let mut children: Vec<Vec<usize>> = vec![Vec::new(); mesh.bones.len()];
                    let mut roots = Vec::new();
                    for (i, b) in mesh.bones.iter().enumerate() {
                        match b.parent {
                            Some(p) if p < mesh.bones.len() && p != i => children[p].push(i),
                            _ => roots.push(i),
                        }
                    }
                    let mut stack: Vec<(usize, usize)> =
                        roots.into_iter().rev().map(|r| (r, 0)).collect();
                    let mut shown = 0;
                    while let Some((i, depth)) = stack.pop() {
                        shown += 1;
                        if shown > 2000 || depth > 256 {
                            break;
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 10.0);
                            ui.label(RichText::new(format!("• {}", mesh.bones[i].name)).size(12.0));
                        });
                        for &c in children[i].iter().rev() {
                            stack.push((c, depth + 1));
                        }
                    }
                });
        }

        if !mesh.animation_names.is_empty() {
            egui::CollapsingHeader::new(format!("Animations ({})", mesh.animation_names.len()))
                .default_open(false)
                .show(ui, |ui| match mesh.skin.as_ref() {
                    Some(skin) => {
                        for (i, a) in skin.animations.iter().enumerate() {
                            let playing = self.player.current == Some(i);
                            let label = format!("▶ {}  ({:.1}s)", a.name, a.duration);
                            if ui
                                .selectable_label(playing, RichText::new(label).size(12.0))
                                .clicked()
                            {
                                self.player.play(i);
                            }
                        }
                    }
                    None => {
                        for name in &mesh.animation_names {
                            ui.label(RichText::new(format!("▶ {name}")).size(12.0));
                        }
                    }
                });
        }
    }

    fn output_log(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("output_log")
            .resizable(true)
            .default_size(120.0)
            .min_size(60.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::panel_header(ui, "📋", "Output Log");
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                for line in &self.log {
                                    let (tag, color) = match line.level {
                                        LogLevel::Info => ("Log", theme::TEXT),
                                        LogLevel::Ok => ("Log", theme::OK),
                                        LogLevel::Warn => ("Warning", theme::WARN),
                                        LogLevel::Error => ("Error", theme::ERROR),
                                    };
                                    ui.label(
                                        RichText::new(format!(
                                            "[{:>7.2}] LogUnrealizer: {tag}: {}",
                                            line.at, line.text
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(color),
                                    );
                                }
                            });
                    });
            });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::BG_DEEP)
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let text = match &self.loading {
                        Some(l) => format!("Loading {}…", file_name(&l.path)),
                        None => format!("{} asset(s) in scene", self.scene.models().len()),
                    };
                    ui.label(RichText::new(text).size(11.0).color(theme::TEXT_DIM));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Unrealizer {}", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(theme::TEXT_DIM),
                        );
                    });
                });
            });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        for path in dropped {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let picture = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "hdr" | "exr");
            if self.photo.is_active() && picture {
                self.photo.set_background_file(&path);
                self.log(
                    LogLevel::Ok,
                    format!("Photo background: {}", path.display()),
                );
            } else if path.is_dir() {
                self.tree.set_root(path);
            } else {
                if let Some(parent) = path.parent() {
                    self.tree.set_root(parent.to_path_buf());
                }
                self.request_load(ctx, path, None);
            }
        }
    }
}

impl eframe::App for ViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_loads();
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        if self.player.tick(dt, &mut self.scene) {
            ctx.request_repaint();
        }
        self.photo
            .set_active(self.right_tab == RightTab::Photo, &mut self.viewport);
        let events = self
            .photo
            .sync(&mut self.scene, &mut self.player, &mut self.viewport);
        self.photo_events(events);
        self.handle_dropped_files(&ctx);

        self.menu_bar(ui);
        if self.workspace == Workspace::Script {
            egui::CentralPanel::no_frame().show(ui, |ui| self.script.ui(ui));
            return;
        }
        self.status_bar(ui);
        self.content_browser(ui);
        self.details(ui, frame);
        self.output_log(ui);

        egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(theme::BG_DEEP))
            .show(ui, |ui| {
                theme::header_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        self.viewport.toolbar(ui, &self.scene);
                        ui.separator();
                        if ui
                            .add_enabled(self.selected.is_some(), egui::Button::new("⬇ 3D Print"))
                            .on_hover_text("Make a printable STL / 3MF / OBJ of this asset")
                            .clicked()
                        {
                            self.open_print(&ctx);
                        }
                    });
                });
                let skin = self
                    .scene
                    .models()
                    .first()
                    .and_then(|m| m.mesh.skin.clone());
                if skin.is_some() {
                    egui::Panel::bottom("transport")
                        .frame(theme::header_frame())
                        .show(ui, |ui| self.player.ui(ui, skin.as_deref()));
                }
                let rect = ui.available_rect_before_wrap();
                self.viewport.ui(ui, frame, &self.scene);
                if self.photo.is_active() {
                    self.photo
                        .preview_ui(ui, frame, rect, &self.scene, &self.viewport.camera);
                }
            });
        self.print_window(&ctx);
        // Keep the viewport live while a load runs in the background.
        if self.loading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn default_folder() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    let assets = cwd.join("test-assets");
    if assets.is_dir() {
        assets
    } else {
        cwd
    }
}
