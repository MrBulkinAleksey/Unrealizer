//! Character Builder: the part mixer (`unrealizer_core::mixer`) as a panel.
//!
//! Add characters from the Content Browser or pick a built-in showcase preset,
//! swap or nudge body regions live, preview in 3D, copy/save portable
//! `.recipe.json` files, export glTF, and install into detected games.

use anyhow::Context as _;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use unrealizer_core::assets::ue2::mesh_animation_name;
use unrealizer_core::export::encode_texture_png;
use unrealizer_core::export::gltf::{closure_texture_files, export_closure};
use unrealizer_core::games::{
    apply_install, default_steam_roots, detect_installs, identify, plan_character_install,
    sanitize_name, ut2004, FileStatus, Game, GameInstall, InstallPlan,
};
use unrealizer_core::ir::CharacterClosure;
use unrealizer_core::mixer::{
    load_source, mix, summarize, BodyRegion, MixRecipe, PartNudge, PartPick, SourceRef,
    SourceSummary,
};
use unrealizer_core::package::{EngineGeneration, Package};
use unrealizer_core::recipe_file::{resolve_paths, RecipeFile, RecipeMeta};

use crate::loaders::{self, PackageEntry};
use crate::presets::{self, PresetEntry};
use crate::scene::ViewMesh;
use crate::theme;

pub(crate) struct CompileJob {
    pub(crate) package: String,
    pub(crate) rx: Receiver<Result<ut2004::Ut2004CompileOutcome, String>>,
}

pub(crate) const LIVE_DEBOUNCE: Duration = Duration::from_millis(150);

struct Source {
    id: String,
    label: String,
    reference: SourceRef,
    closure: CharacterClosure,
    summary: SourceSummary,
}

/// What the builder asks the app to do.
pub enum BuilderEvent {
    Show {
        mesh: Box<ViewMesh>,
        keep_camera: bool,
    },
    /// Several models with their transforms (a weapon and its projectile).
    ShowMany {
        models: Vec<(ViewMesh, glam::Mat4)>,
        keep_camera: bool,
    },
    Info(String),
    Error(String),
}

pub(crate) enum RecipeBarAction {
    LoadPreset(usize),
    LoadFile(PathBuf),
    SaveFile(PathBuf),
    CopyJson,
}

pub(crate) fn detect_viewer_installs() -> Vec<GameInstall> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    detect_installs(&default_steam_roots(&home), &[])
}

pub(crate) fn file_stem_label(name: &str, path: &Path) -> String {
    format!(
        "{name} ({})",
        path.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default()
    )
}

/// Shared toolbar for starter presets + loading/saving/copying portable recipes.
pub(crate) fn recipe_toolbar_ui(
    ui: &mut egui::Ui,
    salt: &str,
    presets: &[PresetEntry],
    preset_pick: &mut usize,
    recipe_path: &mut String,
    can_save: bool,
) -> Option<RecipeBarAction> {
    let mut action = None;
    egui::CollapsingHeader::new("Presets & Recipes")
        .id_salt((salt, "presets"))
        .default_open(true)
        .show(ui, |ui| {
            if !presets.is_empty() {
                if *preset_pick >= presets.len() {
                    *preset_pick = 0;
                }
                ui.horizontal(|ui| {
                    let cur = &presets[*preset_pick];
                    let games = cur.games.join(", ");
                    // Titles that already name their games skip the id list.
                    let selected_label = if games.is_empty() || cur.title.contains('(') {
                        cur.title.clone()
                    } else {
                        format!("{} ({games})", cur.title)
                    };
                    egui::ComboBox::from_id_salt((salt, "preset_combo"))
                        .selected_text(selected_label)
                        .width((ui.available_width() - 62.0).max(120.0))
                        .show_ui(ui, |ui| {
                            for (i, p) in presets.iter().enumerate() {
                                let label = if p.games.is_empty() || p.title.contains('(') {
                                    p.title.clone()
                                } else {
                                    format!("{} ({})", p.title, p.games.join(", "))
                                };
                                let resp = ui.selectable_value(preset_pick, i, label);
                                if !p.description.is_empty() {
                                    resp.on_hover_text(&p.description);
                                }
                            }
                        });
                    if ui
                        .button("Load")
                        .on_hover_text("Load starter recipe from your game installs and build it")
                        .clicked()
                    {
                        action = Some(RecipeBarAction::LoadPreset(*preset_pick));
                    }
                });
            }
            // Buttons first, from the right edge, so the path field takes
            // whatever is left and the row never outgrows the panel.
            let row = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            let right_to_left = egui::Layout::right_to_left(egui::Align::Center);
            ui.allocate_ui_with_layout(row, right_to_left, |ui| {
                let has_path = !recipe_path.trim().is_empty();
                if ui
                    .add_enabled(can_save, egui::Button::new("📋"))
                    .on_hover_text("Copy portable recipe JSON to clipboard")
                    .clicked()
                {
                    action = Some(RecipeBarAction::CopyJson);
                }
                if ui
                    .add_enabled(can_save && has_path, egui::Button::new("💾 Save"))
                    .on_hover_text("Save portable .recipe.json")
                    .clicked()
                {
                    action = Some(RecipeBarAction::SaveFile(PathBuf::from(recipe_path.trim())));
                }
                if ui
                    .add_enabled(has_path, egui::Button::new("📂 Load"))
                    .on_hover_text("Load .recipe.json file")
                    .clicked()
                {
                    action = Some(RecipeBarAction::LoadFile(PathBuf::from(recipe_path.trim())));
                }
                ui.add(
                    egui::TextEdit::singleline(recipe_path)
                        .hint_text("path/to/mix.recipe.json")
                        .desired_width(ui.available_width()),
                );
            });
        });
    action
}

/// Shared offset / rotation / scale editor for a picked body region or weapon part.
pub(crate) fn nudge_editor_ui(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    title: &str,
    nudge: &mut PartNudge,
) -> bool {
    let mut changed = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("Nudge: {title}"))
                    .strong()
                    .color(theme::text_bright()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!nudge.is_identity(), egui::Button::new("Reset").small())
                    .clicked()
                {
                    *nudge = PartNudge::default();
                    changed = true;
                }
            });
        });
        egui::Grid::new(salt).num_columns(4).show(ui, |ui| {
            ui.label("Offset");
            for k in 0..3 {
                changed |= ui
                    .add(egui::DragValue::new(&mut nudge.offset[k]).speed(0.25))
                    .changed();
            }
            ui.end_row();
            ui.label("Rotate");
            for k in 0..3 {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut nudge.rotation[k])
                            .speed(0.5)
                            .range(-180.0..=180.0)
                            .suffix("°"),
                    )
                    .changed();
            }
            ui.end_row();
            ui.label("Scale");
            changed |= ui
                .add(
                    egui::Slider::new(&mut nudge.scale, 0.25..=3.0)
                        .step_by(0.01)
                        .clamping(egui::SliderClamping::Never),
                )
                .changed();
            ui.end_row();
        });
    });
    changed
}

pub struct CharacterBuilder {
    name: String,
    sources: Vec<Source>,
    base: usize,
    /// Region -> index into `sources`; absent = base.
    picks: BTreeMap<BodyRegion, usize>,
    /// Optional per-region spatial adjustments (`offset`, `rotation`, `scale`).
    nudges: BTreeMap<BodyRegion, PartNudge>,
    active_nudge: Option<BodyRegion>,
    preset_pick: usize,
    recipe_path: String,
    live_preview: bool,
    has_built: bool,
    live_dirty_since: Option<Instant>,
    result: Option<CharacterClosure>,
    export_dir: String,
    installs: Option<Vec<GameInstall>>,
    install_pick: Option<usize>,
    extra_install: String,
    overwrite_install: bool,
    compile_job: Option<CompileJob>,
}

impl Default for CharacterBuilder {
    fn default() -> Self {
        let out = crate::prefs::save_dir().join("mixes");
        let recipe = out.join("MyCharacter.recipe.json");
        CharacterBuilder {
            name: "MyCharacter".into(),
            sources: Vec::new(),
            base: 0,
            picks: BTreeMap::new(),
            nudges: BTreeMap::new(),
            active_nudge: None,
            preset_pick: 0,
            recipe_path: recipe.display().to_string(),
            live_preview: true,
            has_built: false,
            live_dirty_since: None,
            result: None,
            export_dir: out.display().to_string(),
            installs: None,
            install_pick: None,
            extra_install: String::new(),
            overwrite_install: false,
            compile_job: None,
        }
    }
}

fn region_label(r: BodyRegion) -> &'static str {
    match r {
        BodyRegion::Head => "Head",
        BodyRegion::Torso => "Torso",
        BodyRegion::Hips => "Hips",
        BodyRegion::LeftArm => "Left arm",
        BodyRegion::RightArm => "Right arm",
        BodyRegion::LeftHand => "Left hand",
        BodyRegion::RightHand => "Right hand",
        BodyRegion::LeftLeg => "Left leg",
        BodyRegion::RightLeg => "Right leg",
        BodyRegion::LeftFoot => "Left foot",
        BodyRegion::RightFoot => "Right foot",
    }
}

/// Group identical `(source, nudge)` pairs deterministically for serialization.
fn build_part_picks(
    base: usize,
    sources: &[Source],
    picks: &BTreeMap<BodyRegion, usize>,
    nudges: &BTreeMap<BodyRegion, PartNudge>,
) -> Vec<PartPick> {
    let mut grouped: BTreeMap<(usize, ([u32; 3], [u32; 3], u32)), (PartNudge, Vec<BodyRegion>)> =
        BTreeMap::new();
    for region in BodyRegion::ALL {
        let src = picks
            .get(&region)
            .copied()
            .filter(|&i| i < sources.len())
            .unwrap_or(base);
        let nudge = nudges.get(&region).copied().unwrap_or_default();
        if src == base && nudge.is_identity() {
            continue;
        }
        let key = (src, nudge.key());
        grouped
            .entry(key)
            .or_insert_with(|| (nudge, Vec::new()))
            .1
            .push(region);
    }
    grouped
        .into_iter()
        .map(|((src, _), (nudge, regions))| PartPick {
            source: sources[src].id.clone(),
            regions,
            offset: nudge.offset,
            rotation: nudge.rotation,
            scale: nudge.scale,
        })
        .collect()
}

impl CharacterBuilder {
    fn ensure_installs(&mut self) -> Vec<GameInstall> {
        self.installs
            .get_or_insert_with(detect_viewer_installs)
            .clone()
    }

    /// Load `path` (optionally one named mesh) as a new source.
    pub fn add_source(&mut self, path: &Path, asset: Option<&str>) -> anyhow::Result<String> {
        let skins = Package::open(path)
            .map(|(pkg, _)| loaders::imported_texture_packages(path, &pkg))
            .unwrap_or_default();
        let reference = SourceRef {
            package: path.to_path_buf(),
            asset: asset.map(String::from),
            skins,
            ..Default::default()
        };
        let id = self.next_source_id();
        let src = Self::load_source_entry(id, reference)?;
        let note = if src.summary.missing_core.is_empty() {
            format!("Added {} as a source", src.label)
        } else {
            format!(
                "Added {}, but its rig is missing {:?}; it may not mix",
                src.label, src.summary.missing_core
            )
        };
        self.sources.push(src);
        self.result = None;
        Ok(note)
    }

    fn next_source_id(&self) -> String {
        let mut n = self.sources.len() + 1;
        loop {
            let id = format!("s{n}");
            if !self.sources.iter().any(|s| s.id == id) {
                return id;
            }
            n += 1;
        }
    }

    fn load_source_entry(id: String, reference: SourceRef) -> anyhow::Result<Source> {
        let closure = load_source(&id, &reference)
            .with_context(|| format!("loading {}", reference.package.display()))?;
        let summary = summarize(&closure, &reference.bone_overrides);
        let label = file_stem_label(&closure.character.name, &reference.package);
        Ok(Source {
            id,
            label,
            reference,
            closure,
            summary,
        })
    }

    /// Drop source `i`; regions it supplied go back to the base.
    pub fn remove_source(&mut self, i: usize) {
        if i >= self.sources.len() {
            return;
        }
        self.sources.remove(i);
        self.picks.retain(|_, s| *s != i);
        for s in self.picks.values_mut() {
            if *s > i {
                *s -= 1;
            }
        }
        if self.base == i {
            self.base = 0;
        } else if self.base > i {
            self.base -= 1;
        }
        self.result = None;
        if self.sources.is_empty() {
            self.has_built = false;
            self.live_dirty_since = None;
        }
    }

    fn recipe(&self) -> Option<MixRecipe> {
        let base = self.sources.get(self.base)?;
        Some(MixRecipe {
            name: self.name.clone(),
            base: base.id.clone(),
            parts: build_part_picks(self.base, &self.sources, &self.picks, &self.nudges),
            sources: self
                .sources
                .iter()
                .map(|s| (s.id.clone(), s.reference.clone()))
                .collect(),
        })
    }

    /// Wrap the current build in a portable `RecipeFile` using detected installs.
    pub fn portable_recipe_file(&mut self) -> anyhow::Result<RecipeFile> {
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a source first"))?;
        let installs = self.ensure_installs();
        Ok(RecipeFile::from_character(
            RecipeMeta::default(),
            &recipe,
            &installs,
        )?)
    }

    /// Load a JSON recipe string (bare `MixRecipe` or `RecipeFile`), resolving
    /// game paths against detected installs before replacing builder state.
    pub fn load_recipe_str(&mut self, text: &str, recipe_dir: &Path) -> anyhow::Result<String> {
        let mut file = RecipeFile::parse(text)?;
        let installs = self.ensure_installs();
        resolve_paths(&mut file, recipe_dir, &installs)?;
        let mix_recipe = file.character()?;

        let mut loaded_sources = Vec::with_capacity(mix_recipe.sources.len());
        let mut by_id = HashMap::new();
        for (id, reference) in mix_recipe.sources {
            let idx = loaded_sources.len();
            loaded_sources.push(Self::load_source_entry(id.clone(), reference)?);
            by_id.insert(id, idx);
        }
        let base = *by_id
            .get(&mix_recipe.base)
            .ok_or_else(|| anyhow::anyhow!("recipe base `{}` not in sources", mix_recipe.base))?;

        let mut picks = BTreeMap::new();
        let mut nudges = BTreeMap::new();
        for pick in &mix_recipe.parts {
            let src_idx = *by_id
                .get(&pick.source)
                .ok_or_else(|| anyhow::anyhow!("part source `{}` not in sources", pick.source))?;
            let nudge = pick.nudge();
            for &region in &pick.regions {
                if src_idx != base {
                    picks.insert(region, src_idx);
                } else {
                    picks.remove(&region);
                }
                if nudge.is_identity() {
                    nudges.remove(&region);
                } else {
                    nudges.insert(region, nudge);
                }
            }
        }

        let title = if file.meta.title.trim().is_empty() {
            mix_recipe.name.clone()
        } else {
            file.meta.title
        };
        self.name = mix_recipe.name;
        self.sources = loaded_sources;
        self.base = base;
        self.picks = picks;
        self.nudges = nudges;
        self.active_nudge = None;
        self.result = None;
        self.has_built = false;
        self.live_dirty_since = None;
        Ok(format!(
            "Loaded recipe {title} ({} source(s))",
            self.sources.len()
        ))
    }

    fn load_and_build(&mut self, text: &str, dir: &Path, events: &mut Vec<BuilderEvent>) {
        match self.load_recipe_str(text, dir) {
            Ok(note) => {
                events.push(BuilderEvent::Info(note));
                self.emit_build(false, events);
            }
            Err(e) => events.push(BuilderEvent::Error(format!("Recipe load failed: {e:#}"))),
        }
    }

    fn build(&mut self) -> anyhow::Result<ViewMesh> {
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a source first"))?;
        let closures: HashMap<String, CharacterClosure> = self
            .sources
            .iter()
            .map(|s| (s.id.clone(), s.closure.clone()))
            .collect();
        let mixed = mix(&recipe, &closures)?;
        let mut view = loaders::view_closure(&mixed, "Character Builder");
        view.name = self.name.clone();
        self.result = Some(mixed);
        self.has_built = true;
        Ok(view)
    }

    fn emit_build(&mut self, keep_camera: bool, events: &mut Vec<BuilderEvent>) {
        match self.build() {
            Ok(view) => {
                if !keep_camera {
                    let warnings = self.result.as_ref().map_or(0, |r| r.report.decisions.len());
                    events.push(BuilderEvent::Info(format!(
                        "Built {}: {} verts, {} tris ({warnings} report notes)",
                        view.name,
                        view.positions.len(),
                        view.triangle_count()
                    )));
                }
                events.push(BuilderEvent::Show {
                    mesh: Box::new(view),
                    keep_camera,
                });
            }
            Err(e) => events.push(BuilderEvent::Error(format!("Build failed: {e:#}"))),
        }
    }

    /// glTF + textures + portable recipe, as relative path -> bytes.
    fn payloads(&mut self) -> anyhow::Result<HashMap<PathBuf, Vec<u8>>> {
        let portable = self.portable_recipe_file().ok();
        let mixed = self
            .result
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("build first"))?;
        let name = sanitize_name(&self.name);
        let bin = format!("{name}.bin");
        let doc = export_closure(mixed, &bin, "textures")?;
        let mut out = HashMap::new();
        out.insert(PathBuf::from(format!("{name}.gltf")), doc.json.into_bytes());
        out.insert(PathBuf::from(bin), doc.bin);
        for (file, tex) in closure_texture_files(mixed) {
            out.insert(Path::new("textures").join(file), encode_texture_png(tex)?);
        }
        if let Some(file) = portable {
            out.insert(
                PathBuf::from(format!("{name}.recipe.json")),
                serde_json::to_vec_pretty(&file)?,
            );
        }
        Ok(out)
    }

    fn export(&mut self) -> anyhow::Result<PathBuf> {
        let dir = PathBuf::from(self.export_dir.trim()).join(sanitize_name(&self.name));
        for (rel, bytes) in self.payloads()? {
            let dest = dir.join(rel);
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&dest, bytes)?;
        }
        Ok(dir)
    }

    fn plan(&self, install: &GameInstall) -> InstallPlan {
        plan_character_install(install, &sanitize_name(&self.name))
    }

    fn base_animation_link(&self) -> Option<ut2004::AnimationLink> {
        let base = self.sources.get(self.base)?;
        let (pkg, data) = Package::open(&base.reference.package).ok()?;
        if pkg.header.generation != EngineGeneration::Ue2 {
            return None;
        }
        let mesh = base
            .reference
            .asset
            .clone()
            .unwrap_or_else(|| base.closure.character.name.clone());
        let animation = mesh_animation_name(&pkg, &data, &mesh).ok().flatten()?;
        let package = base
            .reference
            .package
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        Some(ut2004::AnimationLink { package, animation })
    }

    fn install(&mut self, install: &GameInstall, overwrite: bool) -> anyhow::Result<Vec<PathBuf>> {
        let plan = self.plan(install);
        let payloads: HashMap<PathBuf, Vec<u8>> = match install.game {
            Game::Ut2004 => {
                let anim = self.base_animation_link();
                let recipe = self
                    .recipe()
                    .ok_or_else(|| anyhow::anyhow!("add a source first"))?;
                let base_mesh = source_mesh(&recipe, &recipe.base);
                let face = face_mesh(&recipe);
                let stock =
                    ut2004::stock_content(&install.root, base_mesh.as_deref(), face.as_deref());
                let mixed = self
                    .result
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("build first"))?;
                ut2004::character_files(mixed, &sanitize_name(&self.name), anim.as_ref(), &stock)?
            }
            Game::Ue5Project => self
                .payloads()?
                .into_iter()
                .map(|(rel, b)| (plan.content_dir.join(rel), b))
                .collect(),
            _ => HashMap::new(),
        };
        Ok(apply_install(&plan, &payloads, overwrite)?)
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
    ) -> Vec<BuilderEvent> {
        let mut events = Vec::new();
        let mut live_changed = false;
        ui.label(
            RichText::new("Mix body parts from any loaded characters. The base supplies the skeleton and animations.")
                .size(11.0)
                .color(theme::text_dim()),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.name);
        });

        let presets = presets::character_presets();
        let can_save = !self.sources.is_empty();
        if let Some(action) = recipe_toolbar_ui(
            ui,
            "char_builder",
            presets,
            &mut self.preset_pick,
            &mut self.recipe_path,
            can_save,
        ) {
            match action {
                RecipeBarAction::LoadPreset(i) => {
                    if let Some(p) = presets.get(i) {
                        self.load_and_build(p.json, Path::new("."), &mut events);
                        // Save next to the old recipe, under the preset's name.
                        let dir = Path::new(self.recipe_path.trim())
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_default();
                        self.recipe_path = dir
                            .join(format!("{}.recipe.json", self.name))
                            .display()
                            .to_string();
                    }
                }
                RecipeBarAction::LoadFile(path) => match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let dir = path.parent().unwrap_or_else(|| Path::new("."));
                        self.load_and_build(&text, dir, &mut events);
                    }
                    Err(e) => events.push(BuilderEvent::Error(format!(
                        "Could not read {}: {e}",
                        path.display()
                    ))),
                },
                RecipeBarAction::SaveFile(path) => match self.portable_recipe_file() {
                    Ok(file) => match serde_json::to_string_pretty(&file) {
                        Ok(json) => {
                            if let Some(parent) = path.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            match std::fs::write(&path, json) {
                                Ok(()) => events.push(BuilderEvent::Info(format!(
                                    "Saved recipe to {}",
                                    path.display()
                                ))),
                                Err(e) => {
                                    events.push(BuilderEvent::Error(format!("Save failed: {e}")))
                                }
                            }
                        }
                        Err(e) => events.push(BuilderEvent::Error(format!("Save failed: {e}"))),
                    },
                    Err(e) => events.push(BuilderEvent::Error(format!("Save failed: {e:#}"))),
                },
                RecipeBarAction::CopyJson => match self.portable_recipe_file() {
                    Ok(file) => match serde_json::to_string_pretty(&file) {
                        Ok(json) => {
                            ui.ctx().copy_text(json);
                            events.push(BuilderEvent::Info(
                                "Copied portable recipe JSON to clipboard".into(),
                            ));
                        }
                        Err(e) => events.push(BuilderEvent::Error(format!("Copy failed: {e}"))),
                    },
                    Err(e) => events.push(BuilderEvent::Error(format!("Copy failed: {e:#}"))),
                },
            }
        }

        egui::CollapsingHeader::new(format!("Sources ({})", self.sources.len()))
            .default_open(true)
            .show(ui, |ui| {
                let can_add = selection.is_some();
                let label = match selection {
                    Some((_, Some(o))) => format!("➕ Add {}", o.name),
                    Some((p, None)) => format!(
                        "➕ Add {}",
                        p.file_name()
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_default()
                    ),
                    None => "➕ Add selected character".into(),
                };
                if ui
                    .add_enabled(can_add, egui::Button::new(label))
                    .on_disabled_hover_text("Pick a character in the Content Browser first")
                    .clicked()
                {
                    if let Some((path, obj)) = selection {
                        match self.add_source(path, obj.map(|o| o.name.as_str())) {
                            Ok(note) => events.push(BuilderEvent::Info(note)),
                            Err(e) => events
                                .push(BuilderEvent::Error(format!("Character Builder: {e:#}"))),
                        }
                    }
                }
                let mut remove = None;
                for (i, s) in self.sources.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .radio_value(&mut self.base, i, "")
                            .on_hover_text("Use as base (skeleton + animations)")
                            .changed()
                        {
                            live_changed = true;
                        }
                        ui.label(RichText::new(&s.label).color(theme::text_bright()));
                        if !s.summary.missing_core.is_empty() {
                            theme::badge(ui, "rig?", theme::warn())
                                .on_hover_text(format!("Missing {:?}", s.summary.missing_core));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove {
                    self.remove_source(i);
                    live_changed = true;
                }
                if !self.sources.is_empty() {
                    ui.label(
                        RichText::new("The selected radio button is the base character")
                            .size(10.5)
                            .color(theme::text_dim()),
                    );
                }
            });

        if !self.sources.is_empty() {
            egui::CollapsingHeader::new("Body parts")
                .default_open(true)
                .show(ui, |ui| {
                    egui::Grid::new("regions")
                        .num_columns(3)
                        .striped(true)
                        .show(ui, |ui| {
                            for region in BodyRegion::ALL {
                                ui.label(region_label(region));
                                let current = self.picks.get(&region).copied().unwrap_or(self.base);
                                let mut chosen = current;
                                let text = self
                                    .sources
                                    .get(current)
                                    .map_or("", |s| s.closure.character.name.as_str());
                                egui::ComboBox::from_id_salt(("region", region as u8))
                                    .selected_text(text)
                                    .width(136.0)
                                    .show_ui(ui, |ui| {
                                        for (i, s) in self.sources.iter().enumerate() {
                                            let tris = s
                                                .summary
                                                .regions
                                                .get(&region)
                                                .copied()
                                                .unwrap_or(0);
                                            ui.selectable_value(
                                                &mut chosen,
                                                i,
                                                format!(
                                                    "{} · {tris} tris",
                                                    s.closure.character.name
                                                ),
                                            );
                                        }
                                    });
                                if chosen != current {
                                    self.picks.insert(region, chosen);
                                    live_changed = true;
                                }
                                let is_nudged =
                                    self.nudges.get(&region).is_some_and(|n| !n.is_identity());
                                let active = self.active_nudge == Some(region);
                                let btn_text = if is_nudged { "⚙*" } else { "⚙" };
                                if ui
                                    .selectable_label(active, btn_text)
                                    .on_hover_text("Nudge offset, rotation, or scale for this part")
                                    .clicked()
                                {
                                    self.active_nudge = if active { None } else { Some(region) };
                                }
                                ui.end_row();
                            }
                        });

                    if let Some(region) = self.active_nudge {
                        let entry = self.nudges.entry(region).or_default();
                        if nudge_editor_ui(
                            ui,
                            ("char_nudge", region as u8),
                            region_label(region),
                            entry,
                        ) {
                            live_changed = true;
                        }
                        if entry.is_identity() {
                            self.nudges.remove(&region);
                        }
                    }
                });

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let build = egui::Button::new(
                    RichText::new("🔨 Build character").color(theme::text_bright()),
                )
                .fill(theme::accent());
                if ui.add(build).clicked() {
                    self.live_dirty_since = None;
                    self.emit_build(false, &mut events);
                }
                ui.checkbox(&mut self.live_preview, "Live preview")
                    .on_hover_text("Rebuild automatically while tweaking parts or nudges");
            });

            if self.live_preview && self.has_built {
                if live_changed {
                    self.live_dirty_since = Some(Instant::now());
                    ui.ctx().request_repaint_after(LIVE_DEBOUNCE);
                } else if let Some(since) = self.live_dirty_since {
                    let elapsed = since.elapsed();
                    if elapsed >= LIVE_DEBOUNCE {
                        self.live_dirty_since = None;
                        self.emit_build(true, &mut events);
                    } else {
                        ui.ctx().request_repaint_after(LIVE_DEBOUNCE - elapsed);
                    }
                }
            } else {
                self.live_dirty_since = None;
            }
        }

        if self.result.is_some() {
            self.output_ui(ui, &mut events);
        }
        events
    }

    fn output_ui(&mut self, ui: &mut egui::Ui, events: &mut Vec<BuilderEvent>) {
        egui::CollapsingHeader::new("Export")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Folder");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.export_dir)
                            .desired_width(f32::INFINITY),
                    );
                });
                if ui.button("💾 Export glTF").clicked() {
                    match self.export() {
                        Ok(dir) => events
                            .push(BuilderEvent::Info(format!("Exported to {}", dir.display()))),
                        Err(e) => events.push(BuilderEvent::Error(format!("Export failed: {e:#}"))),
                    }
                }
            });

        let name = self.name.clone();
        let mut installs = self.installs.take().unwrap_or_else(detect_viewer_installs);
        let mut install_pick = self.install_pick;
        let mut extra_install = std::mem::take(&mut self.extra_install);
        let mut overwrite = self.overwrite_install;
        let mut compile_job = self.compile_job.take();
        install_panel_ui(
            ui,
            "char_install",
            &name,
            &mut installs,
            &mut install_pick,
            &mut extra_install,
            &mut overwrite,
            &mut compile_job,
            events,
            plan_character_install,
            |inst, ow| self.install(inst, ow),
        );
        self.installs = Some(installs);
        self.install_pick = install_pick;
        self.extra_install = extra_install;
        self.overwrite_install = overwrite;
        self.compile_job = compile_job;
    }
}

fn source_mesh(recipe: &MixRecipe, id: &str) -> Option<String> {
    let src = recipe.sources.get(id)?;
    let package = src.package.file_stem()?.to_str()?;
    Some(format!("{package}.{}", src.asset.as_ref()?))
}

fn face_mesh(recipe: &MixRecipe) -> Option<String> {
    let id = recipe
        .parts
        .iter()
        .rev()
        .find(|p| p.regions.contains(&BodyRegion::Head))
        .map_or(&recipe.base, |p| &p.source);
    source_mesh(recipe, id)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn install_panel_ui(
    ui: &mut egui::Ui,
    salt: &str,
    name: &str,
    installs: &mut Vec<GameInstall>,
    install_pick: &mut Option<usize>,
    extra_install: &mut String,
    overwrite: &mut bool,
    compile_job: &mut Option<CompileJob>,
    events: &mut Vec<BuilderEvent>,
    plan_fn: fn(&GameInstall, &str) -> InstallPlan,
    install_fn: impl FnOnce(&GameInstall, bool) -> anyhow::Result<Vec<PathBuf>>,
) {
    if let Some(job) = compile_job.as_ref() {
        match job.rx.try_recv() {
            Ok(Ok(outcome)) if outcome.success => {
                events.push(BuilderEvent::Info(format!(
                    "Compiled {} (patched {} skeletal mesh slot(s))",
                    outcome.output.display(),
                    outcome.patched_meshes
                )));
                *compile_job = None;
            }
            Ok(Ok(outcome)) => {
                let tail: String = outcome
                    .log
                    .lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(" | ");
                events.push(BuilderEvent::Error(format!("ucc make failed: {tail}")));
                *compile_job = None;
            }
            Ok(Err(e)) => {
                events.push(BuilderEvent::Error(format!("Compile failed: {e}")));
                *compile_job = None;
            }
            Err(TryRecvError::Empty) => {
                ui.ctx().request_repaint_after(Duration::from_millis(100));
            }
            Err(TryRecvError::Disconnected) => {
                events.push(BuilderEvent::Error(
                    "Compile worker stopped unexpectedly".into(),
                ));
                *compile_job = None;
            }
        }
    }

    egui::CollapsingHeader::new("Install into game")
        .id_salt((salt, "header"))
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(extra_install)
                        .hint_text("Game or UE5 project folder")
                        .desired_width(ui.available_width() - 50.0),
                );
                if ui.button("Add").clicked() {
                    let root = PathBuf::from(extra_install.trim());
                    match identify(&root) {
                        Some(game) => {
                            installs.push(GameInstall { game, root });
                            *install_pick = Some(installs.len() - 1);
                        }
                        None => events.push(BuilderEvent::Error(format!(
                            "{} is not a recognized game install or UE5 project",
                            root.display()
                        ))),
                    }
                }
            });
            if installs.is_empty() {
                ui.label(
                    RichText::new("No installs detected")
                        .size(11.0)
                        .color(theme::text_dim()),
                );
                return;
            }
            for (i, inst) in installs.iter().enumerate() {
                ui.radio_value(
                    install_pick,
                    Some(i),
                    format!("{} · {}", inst.game.display_name(), inst.root.display()),
                );
            }
            let Some(inst) = (*install_pick).and_then(|i| installs.get(i)).cloned() else {
                return;
            };
            let clean_name = sanitize_name(name);
            let plan = plan_fn(&inst, &clean_name);
            for f in &plan.files {
                let (icon, color, why) = match &f.status {
                    FileStatus::Ready => ("✔", theme::ok(), String::new()),
                    FileStatus::Blocked(r) => ("⛔", theme::error(), format!(" — {r}")),
                };
                ui.label(
                    RichText::new(format!("{icon} {}{why}", f.path.display()))
                        .size(11.0)
                        .color(color),
                );
            }
            for note in &plan.notes {
                ui.label(RichText::new(note).size(11.0).color(theme::text_dim()));
            }
            for (i, step) in plan.build_steps.iter().enumerate() {
                ui.label(
                    RichText::new(format!("Next {}: {step}", i + 1))
                        .size(10.5)
                        .color(theme::text_dim()),
                );
            }
            ui.checkbox(overwrite, "Overwrite existing");
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(plan.is_installable(), egui::Button::new("📥 Install"))
                    .on_disabled_hover_text(
                        "This game needs a package writer Unrealizer doesn't have yet",
                    )
                    .clicked()
                {
                    match install_fn(&inst, *overwrite) {
                        Ok(files) => events.push(BuilderEvent::Info(format!(
                            "Installed {} file(s) into {}",
                            files.len(),
                            inst.root.display()
                        ))),
                        Err(e) => {
                            events.push(BuilderEvent::Error(format!("Install failed: {e:#}")))
                        }
                    }
                }
                if inst.game == Game::Ut2004 {
                    let uc_ready = plan
                        .files
                        .iter()
                        .filter(|f| f.path.extension().and_then(|e| e.to_str()) == Some("uc"))
                        .all(|f| inst.root.join(&f.path).is_file());
                    let busy = compile_job.is_some();
                    let label = match compile_job.as_ref() {
                        Some(job) => format!("⏳ Compiling {}...", job.package),
                        None => "🔨 Compile (ucc make)".into(),
                    };
                    if ui
                        .add_enabled(
                            plan.is_installable() && uc_ready && !busy,
                            egui::Button::new(label),
                        )
                        .on_hover_text("Compile the installed UnrealScript package via ucc make")
                        .on_disabled_hover_text(if busy {
                            "Compile already running"
                        } else {
                            "Click Install first to write the .uc scripts"
                        })
                        .clicked()
                    {
                        let pkg = sanitize_name(name);
                        let inst_bg = inst.clone();
                        let pkg_bg = pkg.clone();
                        let (tx, rx) = mpsc::channel();
                        std::thread::spawn(move || {
                            let res = ut2004::compile_package(&inst_bg, &pkg_bg)
                                .map_err(|e| format!("{e:#}"));
                            let _ = tx.send(res);
                        });
                        *compile_job = Some(CompileJob { package: pkg, rx });
                        ui.ctx().request_repaint_after(Duration::from_millis(100));
                    }
                }
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Option<PathBuf> {
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")
    }

    #[test]
    fn builds_a_head_swap_and_exports_it() {
        let Some(sample) = sample() else {
            return;
        };
        let mut b = CharacterBuilder::default();
        b.add_source(&sample, Some("MercFemaleB")).unwrap();
        b.add_source(&sample, Some("EgyptFemaleA")).unwrap();
        b.picks.insert(BodyRegion::Head, 1);
        let recipe = b.recipe().unwrap();
        assert_eq!(recipe.base, "s1");
        assert_eq!(recipe.parts.len(), 1);
        assert_eq!(recipe.parts[0].regions, vec![BodyRegion::Head]);

        let view = b.build().unwrap();
        assert!(
            view.skin.is_some(),
            "mixed character keeps the base animations"
        );
        assert_eq!(
            view.bones.len(),
            b.sources[0].closure.character.skeleton.bone_count()
        );

        let dir = std::env::temp_dir().join(format!("unrealizer-builder-{}", std::process::id()));
        b.export_dir = dir.display().to_string();
        let out = b.export().unwrap();
        assert!(out.join("MyCharacter.gltf").is_file());
        assert!(out.join("MyCharacter.recipe.json").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_source_reindexes_picks() {
        let Some(sample) = sample() else {
            return;
        };
        let mut b = CharacterBuilder::default();
        for a in ["MercFemaleB", "EgyptFemaleA", "NightFemaleA"] {
            b.add_source(&sample, Some(a)).unwrap();
        }
        b.picks.insert(BodyRegion::Head, 1);
        b.picks.insert(BodyRegion::LeftArm, 2);
        b.base = 2;
        b.remove_source(1);
        assert_eq!(b.base, 1);
        assert_eq!(b.picks.get(&BodyRegion::LeftArm), Some(&1));
        assert!(!b.picks.contains_key(&BodyRegion::Head));
    }

    #[test]
    fn portable_recipe_and_nudges_round_trip_through_builder() {
        let Some(sample) = sample() else {
            return;
        };
        let mut b = CharacterBuilder::default();
        b.name = "NudgeDemo".into();
        b.add_source(&sample, Some("MercFemaleB")).unwrap();
        b.nudges.insert(
            BodyRegion::Head,
            PartNudge {
                offset: [0.0, 0.0, 5.0],
                rotation: [0.0, 15.0, 0.0],
                scale: 1.2,
            },
        );
        let env = b.portable_recipe_file().unwrap();
        let json = serde_json::to_string_pretty(&env).unwrap();

        let mut b2 = CharacterBuilder::default();
        b2.load_recipe_str(&json, Path::new(".")).unwrap();
        assert_eq!(b2.name, "NudgeDemo");
        let n = b2.nudges.get(&BodyRegion::Head).unwrap();
        assert_eq!(n.offset, [0.0, 0.0, 5.0]);
        assert!((n.scale - 1.2).abs() < 1e-6);
    }
}
