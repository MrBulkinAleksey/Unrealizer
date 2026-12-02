//! Map Builder: lay out a map from simple brushes, meshes and map pieces of
//! any supported Unreal game, plus player starts, pickups and lights, and
//! export it as an UnrealEd `.t3d` (UT99 / UT2004) and a glTF scene. The
//! data model and writers are `unrealizer_core::mapbuild`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, RichText};
use glam::{Mat4, Vec3};
use unrealizer_core::ir::IrSkeletalMesh;
use unrealizer_core::mapbuild::geometry::append_polys;
use unrealizer_core::mapbuild::pieces::export_gltf;
use unrealizer_core::mapbuild::{
    item_geometry, t3d, BrushShape, CropBox, Csg, ItemKind, MapItem, MapProject, PieceCache,
    TargetGame, PICKUPS,
};

use crate::loaders::PackageEntry;
use crate::scene::{AssetKind, ViewMesh};
use crate::theme;

/// What the map builder asks the app to do.
pub enum MapEvent {
    /// Replace the viewport scene with these meshes (world transforms).
    Show(Vec<(Arc<ViewMesh>, Mat4)>),
    Info(String),
    Error(String),
}

pub struct MapBuilder {
    pub project: MapProject,
    selected: Option<usize>,
    cache: PieceCache,
    /// Preview mesh per item, keyed by everything but the location.
    previews: HashMap<String, Arc<ViewMesh>>,
    project_file: String,
    export_dir: String,
    snap: bool,
    pickup_pick: usize,
    last_steps: Option<String>,
    last_warnings: Vec<String>,
    dirty: bool,
}

impl Default for MapBuilder {
    fn default() -> Self {
        let out = std::env::current_dir().unwrap_or_default().join("maps");
        MapBuilder {
            project: MapProject::starter("DM-MyFirstMap", TargetGame::Ut2004),
            selected: None,
            cache: PieceCache::default(),
            previews: HashMap::new(),
            project_file: out.join("DM-MyFirstMap.map.json").display().to_string(),
            export_dir: out.display().to_string(),
            snap: true,
            pickup_pick: 0,
            last_steps: None,
            last_warnings: Vec::new(),
            dirty: true,
        }
    }
}

const ADD_COLOR: [f32; 4] = [0.55, 0.62, 0.72, 1.0];
const SUB_COLOR: [f32; 4] = [0.72, 0.60, 0.45, 1.0];
const SELECT_COLOR: [f32; 4] = [1.0, 0.65, 0.0, 1.0];

/// Marker shape and colour for a gameplay actor.
fn marker(kind: &ItemKind) -> Option<(BrushShape, [f32; 4])> {
    let cube = |s: f32| BrushShape::Box { x: s, y: s, z: s };
    match kind {
        ItemKind::PlayerStart { team } => Some((
            BrushShape::Box {
                x: 48.0,
                y: 32.0,
                z: 88.0,
            },
            match team {
                Some(0) => [0.9, 0.25, 0.2, 1.0],
                Some(1) => [0.25, 0.45, 0.95, 1.0],
                _ => [0.35, 0.85, 0.35, 1.0],
            },
        )),
        ItemKind::Light {
            hue, saturation, ..
        } => {
            let rgb = hue_rgb(*hue, *saturation);
            Some((cube(24.0), [rgb[0], rgb[1], rgb[2], 1.0]))
        }
        ItemKind::Pickup { pickup } => {
            let def = unrealizer_core::mapbuild::pickup(pickup);
            let color = match def {
                Some(d) if d.weapon => [0.3, 0.85, 0.95, 1.0],
                Some(d) if d.id.starts_with("health") => [0.3, 0.5, 1.0, 1.0],
                Some(d) if d.id.ends_with("_ammo") => [0.75, 0.75, 0.75, 1.0],
                _ => [0.95, 0.85, 0.25, 1.0],
            };
            Some((cube(28.0), color))
        }
        _ => None,
    }
}

/// UnrealEd light hue/saturation (0-255; saturation 255 = white) as RGB.
fn hue_rgb(hue: u8, saturation: u8) -> [f32; 3] {
    let h = hue as f32 / 255.0 * 6.0;
    let x = 1.0 - ((h % 2.0) - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let white = saturation as f32 / 255.0;
    [r, g, b].map(|c: f32| c + (1.0 - c) * white)
}

fn preview_key(item: &MapItem, selected: bool) -> String {
    let mut at_origin = item.clone();
    at_origin.location = [0.0; 3];
    at_origin.label.clear();
    format!(
        "{}|{selected}",
        serde_json::to_string(&at_origin).unwrap_or_default()
    )
}

impl MapBuilder {
    /// Preview mesh for one item (around its location), or `None` when it
    /// has nothing to draw.
    fn preview(&mut self, index: usize) -> Result<Option<Arc<ViewMesh>>, String> {
        let item = &self.project.items[index];
        let selected = self.selected == Some(index);
        let key = preview_key(item, selected);
        if let Some(mesh) = self.previews.get(&key) {
            return Ok(Some(mesh.clone()));
        }
        let (geometry_item, color) = match marker(&item.kind) {
            Some((shape, color)) => {
                let mut m = item.clone();
                m.kind = ItemKind::Brush {
                    shape,
                    csg: Csg::Add,
                    texture: None,
                };
                m.scale = [1.0; 3];
                (m, Some(color))
            }
            None => (item.clone(), None),
        };
        let g = item_geometry(&geometry_item, &mut self.cache)?;
        if g.geometry.polys.is_empty() {
            return Ok(None);
        }
        let inside_out = g.csg == Some(Csg::Subtract);
        let mut mesh = IrSkeletalMesh::new(item.display_name());
        append_polys(
            &mut mesh,
            &g.geometry.polys,
            &g.geometry.slots,
            [0.0; 3],
            inside_out,
        );
        let textures: Vec<_> = g.geometry.slots.iter().map(|s| s.texture.clone()).collect();
        let mut view = ViewMesh::from_ir(&mesh, AssetKind::Map, "Map Builder", &textures);
        let is_brush = matches!(item.kind, ItemKind::Brush { .. });
        for (slot, m) in view.materials.iter_mut().enumerate() {
            if let Some(s) = g.geometry.slots.get(slot) {
                m.name = s.label.clone();
            }
            m.one_sided = is_brush;
            let tint = if selected {
                Some(SELECT_COLOR)
            } else if let Some(c) = color {
                Some(c)
            } else if is_brush {
                Some(if inside_out { SUB_COLOR } else { ADD_COLOR })
            } else {
                None
            };
            if let Some(c) = tint {
                if m.texture.is_none() || selected {
                    m.base_color = c;
                }
            }
        }
        let view = Arc::new(view);
        // Keep the cache bounded: drop stale previews of edited items.
        if self.previews.len() > 256 {
            self.previews.clear();
        }
        self.previews.insert(key, view.clone());
        Ok(Some(view))
    }

    fn scene_event(&mut self) -> MapEvent {
        let mut out = Vec::new();
        let mut errors = Vec::new();
        for i in 0..self.project.items.len() {
            match self.preview(i) {
                Ok(Some(mesh)) => {
                    let at = Vec3::from(self.project.items[i].location);
                    out.push((mesh, Mat4::from_translation(at)));
                }
                Ok(None) => {}
                Err(e) => errors.push(e),
            }
        }
        // Items that fail to load stay in the list (so they can be fixed or
        // removed) and are listed under Build & export.
        self.last_warnings = errors;
        MapEvent::Show(out)
    }

    /// Show the layout again (e.g. after previewing another asset).
    pub fn refresh(&mut self) {
        self.dirty = true;
    }

    fn add(&mut self, mut item: MapItem) {
        // Drop new things in front of the last selected one, or at the origin.
        if let Some(sel) = self.selected.and_then(|i| self.project.items.get(i)) {
            item.location[0] += sel.location[0] + 128.0;
            item.location[1] += sel.location[1];
        }
        self.project.items.push(item);
        self.selected = Some(self.project.items.len() - 1);
        self.dirty = true;
    }

    fn brush(shape: BrushShape, csg: Csg, z: f32) -> MapItem {
        MapItem::new(
            ItemKind::Brush {
                shape,
                csg,
                texture: None,
            },
            [0.0, 0.0, z],
        )
    }

    /// Draw the panel. `selection` is the Content Browser selection (for
    /// adding meshes and map pieces).
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
    ) -> Vec<MapEvent> {
        let mut events = Vec::new();
        ui.label(
            RichText::new(
                "Carve rooms out of solid space, add solid shapes, drop in meshes or \
                 pieces of maps from any game, then place starts, pickups and lights.",
            )
            .size(11.0)
            .color(theme::text_dim()),
        );
        ui.add_space(4.0);
        self.map_ui(ui, &mut events);
        self.add_ui(ui, selection, &mut events);
        if ui
            .button("👁 Show map in viewport")
            .on_hover_text("After previewing another asset")
            .clicked()
        {
            self.dirty = true;
        }
        self.items_ui(ui);
        self.selected_ui(ui);
        self.export_ui(ui, &mut events);
        if self.dirty {
            self.dirty = false;
            events.push(self.scene_event());
        }
        events
    }

    fn map_ui(&mut self, ui: &mut egui::Ui, events: &mut Vec<MapEvent>) {
        egui::CollapsingHeader::new("Map")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("map_props").num_columns(2).show(ui, |ui| {
                    ui.label("Name");
                    ui.text_edit_singleline(&mut self.project.name)
                        .on_hover_text(
                            "File name; the prefix picks the game type (DM-, CTF-, ...)",
                        );
                    ui.end_row();
                    ui.label("Title");
                    ui.text_edit_singleline(&mut self.project.title);
                    ui.end_row();
                    ui.label("Author");
                    ui.text_edit_singleline(&mut self.project.author);
                    ui.end_row();
                    ui.label("Game");
                    let before = self.project.game;
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.project.game, TargetGame::Ut2004, "UT2004");
                        ui.selectable_value(&mut self.project.game, TargetGame::Ut99, "UT99");
                    });
                    if before != self.project.game {
                        self.dirty = true;
                    }
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    if ui
                        .button("✨ Starter map")
                        .on_hover_text(
                            "A carved room with a platform, ramp, starts, lights and pickups",
                        )
                        .clicked()
                    {
                        self.project =
                            MapProject::starter(self.project.name.clone(), self.project.game);
                        self.selected = None;
                        self.dirty = true;
                    }
                    if ui.button("🗋 Empty").clicked() {
                        self.project =
                            MapProject::new(self.project.name.clone(), self.project.game);
                        self.selected = None;
                        self.dirty = true;
                    }
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.project_file)
                        .desired_width(ui.available_width()),
                );
                ui.horizontal(|ui| {
                    if ui.button("📂 Open").clicked() {
                        match std::fs::read_to_string(self.project_file.trim())
                            .map_err(anyhow::Error::from)
                            .and_then(|t| Ok(MapProject::from_json(&t)?))
                        {
                            Ok(p) => {
                                events.push(MapEvent::Info(format!("Opened map {}", p.name)));
                                self.project = p;
                                self.selected = None;
                                self.dirty = true;
                            }
                            Err(e) => events.push(MapEvent::Error(format!("Open failed: {e:#}"))),
                        }
                    }
                    if ui.button("💾 Save").clicked() {
                        let path = PathBuf::from(self.project_file.trim());
                        let result = path
                            .parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .and_then(|_| std::fs::write(&path, self.project.to_json()));
                        match result {
                            Ok(()) => {
                                events.push(MapEvent::Info(format!("Saved {}", path.display())))
                            }
                            Err(e) => events.push(MapEvent::Error(format!("Save failed: {e}"))),
                        }
                    }
                });
            });
    }

    fn add_ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
        events: &mut Vec<MapEvent>,
    ) {
        egui::CollapsingHeader::new("Add")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button("➖ Carve room")
                        .on_hover_text("Subtract brush: hollows out space to play in")
                        .clicked()
                    {
                        self.add(Self::brush(
                            BrushShape::Box {
                                x: 1024.0,
                                y: 1024.0,
                                z: 512.0,
                            },
                            Csg::Subtract,
                            256.0,
                        ));
                    }
                    if ui.button("■ Block").on_hover_text("Solid box").clicked() {
                        self.add(Self::brush(
                            BrushShape::Box {
                                x: 256.0,
                                y: 256.0,
                                z: 256.0,
                            },
                            Csg::Add,
                            128.0,
                        ));
                    }
                    if ui.button("Pillar").clicked() {
                        self.add(Self::brush(
                            BrushShape::Cylinder {
                                radius: 64.0,
                                height: 512.0,
                                sides: 12,
                            },
                            Csg::Add,
                            256.0,
                        ));
                    }
                    if ui.button("Ramp").clicked() {
                        self.add(Self::brush(
                            BrushShape::Ramp {
                                x: 512.0,
                                y: 256.0,
                                z: 128.0,
                            },
                            Csg::Add,
                            64.0,
                        ));
                    }
                    if ui.button("Stairs").clicked() {
                        self.add(Self::brush(
                            BrushShape::Stairs {
                                steps: 8,
                                width: 256.0,
                                step_depth: 32.0,
                                step_height: 16.0,
                            },
                            Csg::Add,
                            64.0,
                        ));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("🏃 Player start").clicked() {
                        self.add(MapItem::new(ItemKind::PlayerStart { team: None }, [0.0, 0.0, 64.0]));
                    }
                    if ui.button("💡 Light").clicked() {
                        self.add(MapItem::new(
                            ItemKind::Light {
                                radius: 64.0,
                                brightness: 160.0,
                                hue: 0,
                                saturation: 255,
                            },
                            [0.0, 0.0, 384.0],
                        ));
                    }
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("pickup_pick")
                        .selected_text(PICKUPS[self.pickup_pick].label)
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for (i, p) in PICKUPS.iter().enumerate() {
                                ui.selectable_value(&mut self.pickup_pick, i, p.label);
                            }
                        });
                    if ui.button("➕ Pickup").clicked() {
                        self.add(MapItem::new(
                            ItemKind::Pickup {
                                pickup: PICKUPS[self.pickup_pick].id.to_string(),
                            },
                            [0.0, 0.0, 40.0],
                        ));
                    }
                });
                ui.separator();
                let label = match selection {
                    Some((p, Some(o))) => format!(
                        "➕ Add {} from {}",
                        o.name,
                        p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                    ),
                    Some((p, None)) => format!(
                        "➕ Add {}",
                        p.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()
                    ),
                    None => "➕ Add selected asset".into(),
                };
                let can_add = selection.is_some();
                if ui
                    .add_enabled(can_add, egui::Button::new(label))
                    .on_hover_text(
                        "A mesh from any game, or a whole map. Pick it in the Content Browser first.",
                    )
                    .clicked()
                {
                    if let Some((path, obj)) = selection {
                        self.add_asset(path, obj.map(|o| o.name.clone()), None, events);
                    }
                }
                let is_map = selection.is_some_and(|(p, o)| {
                    o.is_none()
                        && p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| ["unr", "ut2", "un2"].contains(&e.to_ascii_lowercase().as_str()))
                });
                if is_map
                    && ui
                        .button("✂ Add a 2048-unit piece of this map")
                        .on_hover_text(
                            "Crops the map around its centre; edit the crop box under Selected to move it",
                        )
                        .clicked()
                {
                    if let Some((path, _)) = selection {
                        let crop = CropBox {
                            min: [-1024.0, -1024.0, -1024.0],
                            max: [1024.0, 1024.0, 1024.0],
                        };
                        self.add_asset(path, None, Some(crop), events);
                    }
                }
            });
    }

    fn add_asset(
        &mut self,
        path: &Path,
        object: Option<String>,
        crop: Option<CropBox>,
        events: &mut Vec<MapEvent>,
    ) {
        match self.cache.get(path, object.as_deref(), &crop) {
            Ok(piece) => {
                events.push(MapEvent::Info(format!(
                    "Added {} ({} polygons)",
                    piece.note,
                    piece.geometry.polys.len()
                )));
                self.add(MapItem::new(
                    ItemKind::Mesh {
                        package: path.to_path_buf(),
                        object,
                        crop,
                    },
                    [0.0; 3],
                ));
            }
            Err(e) => events.push(MapEvent::Error(format!("Map Builder: {e}"))),
        }
    }

    fn items_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new(format!("Items ({})", self.project.items.len()))
            .default_open(true)
            .show(ui, |ui| {
                let mut action: Option<(usize, i32)> = None;
                for (i, item) in self.project.items.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let icon = match &item.kind {
                            ItemKind::Brush {
                                csg: Csg::Subtract, ..
                            } => "➖",
                            ItemKind::Brush { .. } => "■",
                            ItemKind::Mesh { .. } => "📦",
                            ItemKind::PlayerStart { .. } => "🏃",
                            ItemKind::Light { .. } => "💡",
                            ItemKind::Pickup { .. } => "✚",
                        };
                        let sel = self.selected == Some(i);
                        if ui
                            .selectable_label(sel, format!("{icon} {}", item.display_name()))
                            .clicked()
                        {
                            action = Some((i, 0));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✖").on_hover_text("Delete").clicked() {
                                action = Some((i, -1));
                            }
                            if ui.small_button("Copy").on_hover_text("Duplicate").clicked() {
                                action = Some((i, 1));
                            }
                        });
                    });
                }
                match action {
                    Some((i, 0)) => {
                        self.selected = if self.selected == Some(i) {
                            None
                        } else {
                            Some(i)
                        };
                        self.dirty = true;
                    }
                    Some((i, -1)) => {
                        self.project.items.remove(i);
                        self.selected = None;
                        self.dirty = true;
                    }
                    Some((i, _)) => {
                        let mut copy = self.project.items[i].clone();
                        copy.location[0] += 128.0;
                        self.project.items.insert(i + 1, copy);
                        self.selected = Some(i + 1);
                        self.dirty = true;
                    }
                    None => {}
                }
                ui.checkbox(&mut self.snap, "Snap to 16-unit grid");
            });
    }

    fn selected_ui(&mut self, ui: &mut egui::Ui) {
        let Some(i) = self.selected.filter(|i| *i < self.project.items.len()) else {
            return;
        };
        let snap = self.snap;
        let item = &mut self.project.items[i];
        let before = item.clone();
        egui::CollapsingHeader::new("Selected")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("item_props").num_columns(2).show(ui, |ui| {
                    ui.label("Label");
                    ui.text_edit_singleline(&mut item.label);
                    ui.end_row();
                    ui.label("Location");
                    vec3_ui(ui, &mut item.location, if snap { 16.0 } else { 1.0 });
                    ui.end_row();
                    ui.label("Rotation °");
                    ui.horizontal(|ui| {
                        for (k, name) in ["Pitch", "Yaw", "Roll"].iter().enumerate() {
                            ui.add(
                                egui::DragValue::new(&mut item.rotation[k])
                                    .speed(1.0)
                                    .suffix("°"),
                            )
                            .on_hover_text(*name);
                        }
                    });
                    ui.end_row();
                    if matches!(item.kind, ItemKind::Brush { .. } | ItemKind::Mesh { .. }) {
                        ui.label("Scale");
                        ui.horizontal(|ui| {
                            for k in 0..3 {
                                ui.add(egui::DragValue::new(&mut item.scale[k]).speed(0.01));
                            }
                        });
                        ui.end_row();
                    }
                    kind_ui(ui, &mut item.kind);
                });
            });
        if snap && item.location != before.location {
            item.location = item.location.map(|v| (v / 16.0).round() * 16.0);
        }
        if *item != before {
            self.dirty = true;
        }
    }

    fn export_ui(&mut self, ui: &mut egui::Ui, events: &mut Vec<MapEvent>) {
        egui::CollapsingHeader::new("Build & export")
            .default_open(true)
            .show(ui, |ui| {
                for problem in self.project.check() {
                    ui.label(
                        RichText::new(format!("⚠ {problem}"))
                            .color(theme::warn())
                            .size(11.0),
                    );
                }
                ui.horizontal(|ui| {
                    ui.label("Folder");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.export_dir)
                            .desired_width(f32::INFINITY),
                    );
                });
                let label = format!("🗺 Export {} map (.t3d + glTF)", self.project.game.label());
                let button = egui::Button::new(RichText::new(label).color(theme::text_bright()))
                    .fill(theme::accent());
                if ui.add(button).clicked() {
                    match self.export() {
                        Ok((dir, steps, warnings)) => {
                            events
                                .push(MapEvent::Info(format!("Exported map to {}", dir.display())));
                            for w in &warnings {
                                events.push(MapEvent::Error(format!("Map: {w}")));
                            }
                            self.last_steps = Some(steps);
                            self.last_warnings = warnings;
                        }
                        Err(e) => events.push(MapEvent::Error(format!("Map export failed: {e:#}"))),
                    }
                }
                if let Some(steps) = &self.last_steps {
                    ui.label(RichText::new("To play it:").color(theme::text_bright()));
                    ui.label(RichText::new(steps).size(11.0));
                }
                for w in &self.last_warnings {
                    ui.label(
                        RichText::new(format!("⚠ {w}"))
                            .color(theme::warn())
                            .size(11.0),
                    );
                }
            });
    }

    /// Write `<folder>/<Map>/<Map>.t3d`, `<Map>.map.json` and `gltf/`.
    fn export(&mut self) -> anyhow::Result<(PathBuf, String, Vec<String>)> {
        let dir = PathBuf::from(self.export_dir.trim()).join(&self.project.name);
        std::fs::create_dir_all(&dir)?;
        let out = t3d::write(&self.project, &mut self.cache);
        let t3d_name = format!("{}.t3d", self.project.name);
        std::fs::write(dir.join(&t3d_name), &out.text)?;
        std::fs::write(
            dir.join(format!("{}.map.json", self.project.name)),
            self.project.to_json(),
        )?;
        export_gltf(&self.project, &mut self.cache, &dir.join("gltf"))?;
        Ok((
            dir,
            t3d::how_to_play(&self.project, &t3d_name),
            out.warnings,
        ))
    }
}

fn vec3_ui(ui: &mut egui::Ui, v: &mut [f32; 3], speed: f32) {
    ui.horizontal(|ui| {
        for (k, axis) in ["X", "Y", "Z"].iter().enumerate() {
            ui.add(
                egui::DragValue::new(&mut v[k])
                    .speed(speed)
                    .prefix(format!("{axis} ")),
            );
        }
    });
}

fn kind_ui(ui: &mut egui::Ui, kind: &mut ItemKind) {
    match kind {
        ItemKind::Brush {
            shape,
            csg,
            texture,
        } => {
            ui.label("CSG");
            ui.horizontal(|ui| {
                ui.selectable_value(csg, Csg::Subtract, "Carve (subtract)");
                ui.selectable_value(csg, Csg::Add, "Solid (add)");
            });
            ui.end_row();
            let drag = |ui: &mut egui::Ui, v: &mut f32, name: &str| {
                ui.add(
                    egui::DragValue::new(v)
                        .speed(8.0)
                        .range(1.0..=65536.0)
                        .prefix(format!("{name} ")),
                );
            };
            ui.label("Size");
            ui.horizontal(|ui| match shape {
                BrushShape::Box { x, y, z } | BrushShape::Ramp { x, y, z } => {
                    drag(ui, x, "X");
                    drag(ui, y, "Y");
                    drag(ui, z, "Z");
                }
                BrushShape::Cylinder {
                    radius,
                    height,
                    sides,
                } => {
                    drag(ui, radius, "R");
                    drag(ui, height, "H");
                    ui.add(egui::DragValue::new(sides).range(3..=16).prefix("sides "));
                }
                BrushShape::Stairs {
                    steps,
                    width,
                    step_depth,
                    step_height,
                } => {
                    ui.add(egui::DragValue::new(steps).range(1..=64).prefix("steps "));
                    drag(ui, width, "W");
                    drag(ui, step_depth, "D");
                    drag(ui, step_height, "H");
                }
            });
            ui.end_row();
            ui.label("Texture");
            let mut text = texture.clone().unwrap_or_default();
            if ui
                .text_edit_singleline(&mut text)
                .on_hover_text(
                    "Texture name in the game, e.g. Wal2 (UT99). Empty = editor default.",
                )
                .changed()
            {
                *texture = (!text.trim().is_empty()).then_some(text);
            }
            ui.end_row();
        }
        ItemKind::Mesh {
            package,
            object,
            crop,
        } => {
            ui.label("From");
            ui.label(
                RichText::new(format!(
                    "{}{}",
                    package.display(),
                    object
                        .as_deref()
                        .map(|o| format!(" › {o}"))
                        .unwrap_or_default()
                ))
                .size(10.5),
            );
            ui.end_row();
            if let Some(c) = crop {
                ui.label("Crop min");
                vec3_ui(ui, &mut c.min, 16.0);
                ui.end_row();
                ui.label("Crop max");
                vec3_ui(ui, &mut c.max, 16.0);
                ui.end_row();
            }
        }
        ItemKind::PlayerStart { team } => {
            ui.label("Team");
            ui.horizontal(|ui| {
                ui.selectable_value(team, None, "Any");
                ui.selectable_value(team, Some(0), "Red");
                ui.selectable_value(team, Some(1), "Blue");
            });
            ui.end_row();
        }
        ItemKind::Light {
            radius,
            brightness,
            hue,
            saturation,
        } => {
            ui.label("Brightness");
            ui.add(egui::Slider::new(brightness, 0.0..=255.0));
            ui.end_row();
            ui.label("Radius");
            ui.add(egui::Slider::new(radius, 1.0..=255.0));
            ui.end_row();
            ui.label("Hue");
            ui.add(egui::Slider::new(hue, 0..=255));
            ui.end_row();
            ui.label("Saturation");
            ui.add(egui::Slider::new(saturation, 0..=255))
                .on_hover_text("255 = white light (UnrealEd convention)");
            ui.end_row();
        }
        ItemKind::Pickup { pickup } => {
            ui.label("Pickup");
            let current =
                unrealizer_core::mapbuild::pickup(pickup).map_or(pickup.as_str(), |p| p.label);
            egui::ComboBox::from_id_salt("item_pickup")
                .selected_text(current.to_string())
                .show_ui(ui, |ui| {
                    for p in PICKUPS {
                        if ui
                            .selectable_label(p.id == pickup.as_str(), p.label)
                            .clicked()
                        {
                            *pickup = p.id.to_string();
                        }
                    }
                });
            ui.end_row();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starter_previews_every_item() {
        let mut b = MapBuilder::default();
        let MapEvent::Show(models) = b.scene_event() else {
            panic!("expected a scene");
        };
        assert_eq!(models.len(), b.project.items.len());
        // The carved room is drawn inside-out in the subtract colour.
        assert_eq!(models[0].0.materials[0].base_color, SUB_COLOR);
        assert!(b.last_warnings.is_empty());
    }

    #[test]
    fn white_light_is_white() {
        assert_eq!(hue_rgb(0, 255), [1.0, 1.0, 1.0]);
        assert_eq!(hue_rgb(0, 0), [1.0, 0.0, 0.0]);
    }
}
