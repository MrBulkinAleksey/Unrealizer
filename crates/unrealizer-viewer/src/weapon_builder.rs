//! Weapon Builder: the weapon part mixer (`unrealizer_core::mixer::weapon`)
//! as a panel.
//!
//! Add weapons from the Content Browser (meshes or script classes) or pick a
//! built-in showcase preset, swap or nudge parts live, attach projectiles and
//! fire-mode tweaks, preview in 3D, copy/save portable `.recipe.json`, and
//! export the weapon folder.

use anyhow::Context as _;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::{self, RichText};
use glam::{Mat4, Vec3};
use unrealizer_core::games::{
    apply_install, plan_weapon_install, sanitize_name, ut2004, Game, GameInstall, InstallPlan,
};
use unrealizer_core::mixer::weapon::{
    analyze, load_projectile, load_weapon, mix_weapon, weapon_payloads, write_weapon_folder,
    FireModePick, LoadedProjectile, LoadedWeapon, MixedWeapon, ProjectileRef, WeaponAnalysis,
    WeaponPart, WeaponPartPick, WeaponRecipe, WeaponSourceRef, WeaponView,
};
use unrealizer_core::mixer::PartNudge;
use unrealizer_core::package::Package;
use unrealizer_core::recipe_file::{resolve_paths, RecipeFile, RecipeMeta};

use crate::builder::{
    detect_viewer_installs, file_stem_label, install_panel_ui, nudge_editor_ui, recipe_toolbar_ui,
    BuilderEvent, CompileJob, RecipeBarAction, LIVE_DEBOUNCE,
};
use crate::loaders::{self, PackageEntry};
use crate::presets;
use crate::theme;

struct Source {
    id: String,
    label: String,
    reference: WeaponSourceRef,
    weapon: LoadedWeapon,
    analysis: WeaponAnalysis,
}

struct Projectile {
    id: String,
    label: String,
    reference: ProjectileRef,
    loaded: LoadedProjectile,
}

/// Who supplies a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Choice {
    Source(usize),
    Removed,
}

struct FireRow {
    mode: String,
    /// Index into `projectiles`; `None` = the base weapon's own.
    projectile: Option<usize>,
    overrides: BTreeMap<String, f32>,
}

/// Fire-mode numbers the panel lets you override.
const TUNABLE: [(&str, &str, f32); 5] = [
    ("speed", "Speed", 1000.0),
    ("damage", "Damage", 50.0),
    ("damage_radius", "Damage radius", 100.0),
    ("lifespan", "Lifespan", 5.0),
    ("fire_rate", "Fire interval", 0.5),
];

pub struct WeaponBuilder {
    name: String,
    sources: Vec<Source>,
    base: usize,
    /// Part -> choice; absent = base.
    picks: BTreeMap<WeaponPart, Choice>,
    /// Optional per-part spatial adjustments (`offset`, `rotation`, `scale`).
    nudges: BTreeMap<WeaponPart, PartNudge>,
    active_nudge: Option<WeaponPart>,
    projectiles: Vec<Projectile>,
    fire: Vec<FireRow>,
    source_view: WeaponView,
    class_input: String,
    projectile_class_input: String,
    preset_pick: usize,
    recipe_path: String,
    live_preview: bool,
    has_built: bool,
    live_dirty_since: Option<Instant>,
    installs: Option<Vec<GameInstall>>,
    install_pick: Option<usize>,
    extra_install: String,
    overwrite_install: bool,
    compile_job: Option<CompileJob>,
    result: Option<MixedWeapon>,
    export_dir: String,
}

impl Default for WeaponBuilder {
    fn default() -> Self {
        let out = crate::prefs::save_dir().join("mixes");
        let recipe = out.join("MyWeapon.recipe.json");
        WeaponBuilder {
            name: "MyWeapon".into(),
            sources: Vec::new(),
            base: 0,
            picks: BTreeMap::new(),
            nudges: BTreeMap::new(),
            active_nudge: None,
            projectiles: Vec::new(),
            fire: vec![
                FireRow {
                    mode: "primary".into(),
                    projectile: None,
                    overrides: BTreeMap::new(),
                },
                FireRow {
                    mode: "alt".into(),
                    projectile: None,
                    overrides: BTreeMap::new(),
                },
            ],
            source_view: WeaponView::FirstPerson,
            class_input: String::new(),
            projectile_class_input: String::new(),
            preset_pick: 0,
            recipe_path: recipe.display().to_string(),
            live_preview: true,
            has_built: false,
            live_dirty_since: None,
            installs: None,
            install_pick: None,
            extra_install: String::new(),
            overwrite_install: false,
            compile_job: None,
            result: None,
            export_dir: out.display().to_string(),
        }
    }
}

fn skins_for(path: &Path) -> Vec<PathBuf> {
    Package::open(path)
        .map(|(pkg, _)| loaders::imported_texture_packages(path, &pkg))
        .unwrap_or_default()
}

fn view_label(view: WeaponView) -> &'static str {
    match view {
        WeaponView::FirstPerson => "1st person",
        WeaponView::ThirdPerson => "3rd person",
        WeaponView::Pickup => "Pickup",
    }
}

/// Resolve Content Browser selection to `(path, asset, class, button_label)`,
/// routing `Class` entries to `class` instead of `asset`.
fn selection_target<'a>(
    selection: Option<(&'a Path, Option<&'a PackageEntry>)>,
    suffix: &str,
) -> (Option<(&'a Path, Option<&'a str>, Option<&'a str>)>, String) {
    match selection {
        Some((path, Some(entry))) if entry.class.eq_ignore_ascii_case("Class") => (
            Some((path, None, Some(entry.name.as_str()))),
            format!("➕ Add class {}{suffix}", entry.name),
        ),
        Some((path, Some(entry))) => (
            Some((path, Some(entry.name.as_str()), None)),
            format!("➕ Add mesh {}{suffix}", entry.name),
        ),
        _ => (None, format!("➕ Add selected mesh/class{suffix}")),
    }
}

fn build_weapon_part_picks(
    base: usize,
    sources: &[Source],
    picks: &BTreeMap<WeaponPart, Choice>,
    nudges: &BTreeMap<WeaponPart, PartNudge>,
) -> (Vec<WeaponPartPick>, Vec<WeaponPart>) {
    let mut grouped: BTreeMap<(usize, ([u32; 3], [u32; 3], u32)), (PartNudge, Vec<WeaponPart>)> =
        BTreeMap::new();
    let mut remove = Vec::new();
    for part in WeaponPart::ALL {
        let choice = picks.get(&part).copied().unwrap_or(Choice::Source(base));
        match choice {
            Choice::Removed => remove.push(part),
            Choice::Source(s) if s < sources.len() => {
                let nudge = nudges.get(&part).copied().unwrap_or_default();
                if s == base && nudge.is_identity() {
                    continue;
                }
                let key = (s, nudge.key());
                grouped
                    .entry(key)
                    .or_insert_with(|| (nudge, Vec::new()))
                    .1
                    .push(part);
            }
            Choice::Source(_) => {}
        }
    }
    let parts = grouped
        .into_iter()
        .map(|((s, _), (nudge, parts))| WeaponPartPick {
            source: sources[s].id.clone(),
            parts,
            scale: nudge.scale,
            offset: nudge.offset,
            rotation: nudge.rotation,
        })
        .collect();
    (parts, remove)
}

impl WeaponBuilder {
    fn ensure_installs(&mut self) -> Vec<GameInstall> {
        self.installs
            .get_or_insert_with(detect_viewer_installs)
            .clone()
    }

    fn next_source_id(&self) -> String {
        let mut n = self.sources.len() + 1;
        loop {
            let id = format!("w{n}");
            if !self.sources.iter().any(|s| s.id == id) {
                return id;
            }
            n += 1;
        }
    }

    fn next_projectile_id(&self) -> String {
        let mut n = self.projectiles.len() + 1;
        loop {
            let id = format!("p{n}");
            if !self.projectiles.iter().any(|p| p.id == id) {
                return id;
            }
            n += 1;
        }
    }

    /// Add a weapon: a mesh `asset`, or a script `class` (UE1/UE2 classes
    /// name their meshes; UE3 needs the asset).
    pub fn add_source(
        &mut self,
        path: &Path,
        asset: Option<&str>,
        class: Option<&str>,
    ) -> anyhow::Result<String> {
        self.add_source_with_view(path, asset, class, self.source_view)
    }

    pub fn add_source_with_view(
        &mut self,
        path: &Path,
        asset: Option<&str>,
        class: Option<&str>,
        view: WeaponView,
    ) -> anyhow::Result<String> {
        let reference = WeaponSourceRef {
            package: path.to_path_buf(),
            asset: asset.map(String::from),
            class: class.map(String::from),
            view,
            skins: skins_for(path),
            ..Default::default()
        };
        let id = self.next_source_id();
        let src = Self::load_source_entry(id, reference)?;
        let note = format!(
            "Added weapon {}: {} part(s), muzzle from {}",
            src.label,
            src.analysis.part_triangles.len(),
            src.analysis.muzzle_from
        );
        self.sources.push(src);
        self.result = None;
        Ok(note)
    }

    fn load_source_entry(id: String, reference: WeaponSourceRef) -> anyhow::Result<Source> {
        let weapon = load_weapon(&id, &reference)
            .with_context(|| format!("loading {}", reference.package.display()))?;
        let analysis = analyze(&weapon.closure, &reference);
        let label = file_stem_label(&weapon.closure.character.name, &reference.package);
        Ok(Source {
            id,
            label,
            reference,
            weapon,
            analysis,
        })
    }

    /// Add a projectile from a class or a mesh.
    pub fn add_projectile(
        &mut self,
        path: &Path,
        asset: Option<&str>,
        class: Option<&str>,
    ) -> anyhow::Result<String> {
        let reference = ProjectileRef {
            package: path.to_path_buf(),
            asset: asset.map(String::from),
            class: class.map(String::from),
            skins: skins_for(path),
        };
        let id = self.next_projectile_id();
        let proj = Self::load_projectile_entry(id, reference)?;
        let note = match &proj.loaded.mesh_note {
            Some(n) => format!("Added projectile {} ({n})", proj.label),
            None => format!("Added projectile {}", proj.label),
        };
        self.projectiles.push(proj);
        self.result = None;
        Ok(note)
    }

    fn load_projectile_entry(id: String, reference: ProjectileRef) -> anyhow::Result<Projectile> {
        let loaded = load_projectile(&id, &reference)
            .with_context(|| format!("loading {}", reference.package.display()))?;
        let label = reference
            .class
            .as_deref()
            .or(reference.asset.as_deref())
            .map(String::from)
            .unwrap_or_else(|| id.clone());
        Ok(Projectile {
            id,
            label,
            reference,
            loaded,
        })
    }

    pub fn remove_source(&mut self, i: usize) {
        if i >= self.sources.len() {
            return;
        }
        self.sources.remove(i);
        self.picks.retain(|_, c| *c != Choice::Source(i));
        for c in self.picks.values_mut() {
            if let Choice::Source(s) = c {
                if *s > i {
                    *s -= 1;
                }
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

    pub fn remove_projectile(&mut self, i: usize) {
        if i >= self.projectiles.len() {
            return;
        }
        self.projectiles.remove(i);
        for row in &mut self.fire {
            row.projectile = match row.projectile {
                Some(p) if p == i => None,
                Some(p) if p > i => Some(p - 1),
                p => p,
            };
        }
        self.result = None;
        if self.sources.is_empty() {
            self.has_built = false;
            self.live_dirty_since = None;
        }
    }

    fn recipe(&self) -> Option<WeaponRecipe> {
        let base = self.sources.get(self.base)?;
        let (parts, remove) =
            build_weapon_part_picks(self.base, &self.sources, &self.picks, &self.nudges);
        Some(WeaponRecipe {
            name: self.name.clone(),
            base: base.id.clone(),
            parts,
            remove,
            fire_modes: self
                .fire
                .iter()
                .filter(|r| r.projectile.is_some() || !r.overrides.is_empty())
                .map(|r| FireModePick {
                    mode: r.mode.clone(),
                    projectile: r
                        .projectile
                        .and_then(|p| self.projectiles.get(p))
                        .map(|p| p.id.clone()),
                    overrides: r.overrides.clone(),
                })
                .collect(),
            sources: self
                .sources
                .iter()
                .map(|s| (s.id.clone(), s.reference.clone()))
                .collect(),
            projectiles: self
                .projectiles
                .iter()
                .map(|p| (p.id.clone(), p.reference.clone()))
                .collect(),
        })
    }

    /// Wrap the current build in a portable `RecipeFile` using detected installs.
    pub fn portable_recipe_file(&mut self) -> anyhow::Result<RecipeFile> {
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a weapon first"))?;
        let installs = self.ensure_installs();
        Ok(RecipeFile::from_weapon(
            RecipeMeta::default(),
            &recipe,
            &installs,
        )?)
    }

    /// Load a JSON weapon recipe string (bare `WeaponRecipe` or `RecipeFile`).
    pub fn load_recipe_str(&mut self, text: &str, recipe_dir: &Path) -> anyhow::Result<String> {
        let mut file = RecipeFile::parse(text)?;
        let installs = self.ensure_installs();
        resolve_paths(&mut file, recipe_dir, &installs)?;
        let recipe = file.weapon()?;

        let mut loaded_sources = Vec::with_capacity(recipe.sources.len());
        let mut src_by_id = HashMap::new();
        for (id, reference) in recipe.sources {
            let idx = loaded_sources.len();
            loaded_sources.push(Self::load_source_entry(id.clone(), reference)?);
            src_by_id.insert(id, idx);
        }
        let base = *src_by_id
            .get(&recipe.base)
            .ok_or_else(|| anyhow::anyhow!("recipe base `{}` not in sources", recipe.base))?;

        let mut loaded_projectiles = Vec::with_capacity(recipe.projectiles.len());
        let mut proj_by_id = HashMap::new();
        for (id, reference) in recipe.projectiles {
            let idx = loaded_projectiles.len();
            loaded_projectiles.push(Self::load_projectile_entry(id.clone(), reference)?);
            proj_by_id.insert(id, idx);
        }

        let mut picks = BTreeMap::new();
        let mut nudges = BTreeMap::new();
        for pick in &recipe.parts {
            let src_idx = *src_by_id
                .get(&pick.source)
                .ok_or_else(|| anyhow::anyhow!("part source `{}` not in sources", pick.source))?;
            let nudge = pick.nudge();
            for &part in &pick.parts {
                if src_idx != base {
                    picks.insert(part, Choice::Source(src_idx));
                } else {
                    picks.remove(&part);
                }
                if nudge.is_identity() {
                    nudges.remove(&part);
                } else {
                    nudges.insert(part, nudge);
                }
            }
        }
        for part in &recipe.remove {
            picks.insert(*part, Choice::Removed);
            nudges.remove(part);
        }

        let mut fire = vec![
            FireRow {
                mode: "primary".into(),
                projectile: None,
                overrides: BTreeMap::new(),
            },
            FireRow {
                mode: "alt".into(),
                projectile: None,
                overrides: BTreeMap::new(),
            },
        ];
        for fm in &recipe.fire_modes {
            let proj_idx = match &fm.projectile {
                Some(id) => Some(*proj_by_id.get(id).ok_or_else(|| {
                    anyhow::anyhow!(
                        "fire mode `{}` references unknown projectile `{id}`",
                        fm.mode
                    )
                })?),
                None => None,
            };
            if let Some(row) = fire.iter_mut().find(|r| r.mode == fm.mode) {
                row.projectile = proj_idx;
                row.overrides = fm.overrides.clone();
            } else {
                fire.push(FireRow {
                    mode: fm.mode.clone(),
                    projectile: proj_idx,
                    overrides: fm.overrides.clone(),
                });
            }
        }

        let title = if file.meta.title.trim().is_empty() {
            recipe.name.clone()
        } else {
            file.meta.title
        };
        self.name = recipe.name;
        self.sources = loaded_sources;
        self.base = base;
        self.picks = picks;
        self.nudges = nudges;
        self.active_nudge = None;
        self.projectiles = loaded_projectiles;
        self.fire = fire;
        self.result = None;
        self.has_built = false;
        self.live_dirty_since = None;
        Ok(format!(
            "Loaded weapon recipe {title} ({} source(s))",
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

    fn loaded(
        &self,
    ) -> (
        HashMap<String, LoadedWeapon>,
        HashMap<String, LoadedProjectile>,
    ) {
        (
            self.sources
                .iter()
                .map(|s| (s.id.clone(), s.weapon.clone()))
                .collect(),
            self.projectiles
                .iter()
                .map(|p| (p.id.clone(), p.loaded.clone()))
                .collect(),
        )
    }

    /// Build the weapon; returns the weapon view plus the primary fire's
    /// projectile placed at the muzzle.
    fn build(&mut self) -> anyhow::Result<Vec<(crate::scene::ViewMesh, Mat4)>> {
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a weapon first"))?;
        let (sources, projectiles) = self.loaded();
        let weapon = mix_weapon(&recipe, &sources, &projectiles)?;
        let mut view = loaders::view_closure(&weapon.closure, "Weapon Builder");
        view.name = self.name.clone();
        let mut out = vec![(view, Mat4::IDENTITY)];
        let muzzle = weapon.sockets.iter().find(|s| s.name == "Muzzle");
        let shot = weapon
            .fire_modes
            .iter()
            .filter_map(|m| m.projectile.as_ref())
            .find_map(|id| projectiles.get(id)?.mesh.as_ref());
        if let (Some(m), Some(p)) = (muzzle, shot) {
            let size = weapon_length(&weapon) * 0.15 / mesh_length(p).max(1e-3);
            let at = Vec3::from(m.position) + Vec3::from(m.forward) * mesh_length(p) * size;
            let mut pv = loaders::view_closure(p, "Projectile");
            pv.name = format!("{} (projectile)", p.character.name);
            out.push((
                pv,
                Mat4::from_scale_rotation_translation(Vec3::splat(size), glam::Quat::IDENTITY, at),
            ));
        }
        self.result = Some(weapon);
        self.has_built = true;
        Ok(out)
    }

    fn emit_build(&mut self, keep_camera: bool, events: &mut Vec<BuilderEvent>) {
        match self.build() {
            Ok(models) => {
                if !keep_camera {
                    let notes = self
                        .result
                        .as_ref()
                        .map_or(0, |r| r.closure.report.decisions.len());
                    let (view, _) = &models[0];
                    events.push(BuilderEvent::Info(format!(
                        "Built {}: {} verts, {} tris ({notes} report notes)",
                        view.name,
                        view.positions.len(),
                        view.triangle_count()
                    )));
                }
                events.push(BuilderEvent::ShowMany {
                    models,
                    keep_camera,
                });
            }
            Err(e) => events.push(BuilderEvent::Error(format!("Build failed: {e:#}"))),
        }
    }

    fn export(&mut self) -> anyhow::Result<PathBuf> {
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a weapon first"))?;
        let portable = self.portable_recipe_file().ok();
        let weapon = self
            .result
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("build first"))?;
        let (_, projectiles) = self.loaded();
        let name = sanitize_name(&self.name);
        let dir = PathBuf::from(self.export_dir.trim()).join(&name);
        write_weapon_folder(&dir, &recipe, weapon, &projectiles)?;
        if let Some(file) = portable {
            std::fs::write(
                dir.join(format!("{name}.recipe.json")),
                serde_json::to_vec_pretty(&file)?,
            )?;
        }
        Ok(dir)
    }

    fn plan(&self, install: &GameInstall) -> InstallPlan {
        plan_weapon_install(install, &sanitize_name(&self.name))
    }

    fn install(&mut self, install: &GameInstall, overwrite: bool) -> anyhow::Result<Vec<PathBuf>> {
        let plan = self.plan(install);
        let name = sanitize_name(&self.name);
        let payloads: HashMap<PathBuf, Vec<u8>> = match install.game {
            Game::Ut2004 => {
                let weapon = self
                    .result
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("build first"))?;
                ut2004::weapon_files(weapon, &name)?
            }
            Game::Ue5Project => {
                let recipe = self
                    .recipe()
                    .ok_or_else(|| anyhow::anyhow!("add a weapon first"))?;
                let weapon = self
                    .result
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("build first"))?;
                let (_, projectiles) = self.loaded();
                weapon_payloads(&recipe, weapon, &projectiles)?
                    .into_iter()
                    .map(|(rel, b)| (plan.content_dir.join(rel), b))
                    .collect()
            }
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
            RichText::new("Mix parts of any loaded weapons and give each fire mode any projectile. The base supplies the animations.")
                .size(11.0)
                .color(theme::text_dim()),
        );
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.text_edit_singleline(&mut self.name);
        });

        let presets = presets::weapon_presets();
        let can_save = !self.sources.is_empty();
        if let Some(action) = recipe_toolbar_ui(
            ui,
            "weapon_builder",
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
                                "Copied portable weapon recipe JSON to clipboard".into(),
                            ));
                        }
                        Err(e) => events.push(BuilderEvent::Error(format!("Copy failed: {e}"))),
                    },
                    Err(e) => events.push(BuilderEvent::Error(format!("Copy failed: {e:#}"))),
                },
            }
        }

        live_changed |= self.sources_ui(ui, selection, &mut events);
        if !self.sources.is_empty() {
            live_changed |= self.parts_ui(ui);
        }
        live_changed |= self.projectiles_ui(ui, selection, &mut events);
        if !self.sources.is_empty() {
            live_changed |= self.fire_ui(ui);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let build =
                    egui::Button::new(RichText::new("🔨 Build weapon").color(theme::text_bright()))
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
            self.result_ui(ui, &mut events);
        }
        events
    }

    fn sources_ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
        events: &mut Vec<BuilderEvent>,
    ) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new(format!("Weapons ({})", self.sources.len()))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (target, label) = selection_target(selection, "");
                    if ui
                        .add_enabled(target.is_some(), egui::Button::new(label))
                        .on_disabled_hover_text(
                            "Pick a weapon mesh or Class in the Content Browser first",
                        )
                        .clicked()
                    {
                        if let Some((path, asset, class)) = target {
                            let path = path.to_path_buf();
                            let asset = asset.map(str::to_string);
                            let class = class.map(str::to_string);
                            match self.add_source(&path, asset.as_deref(), class.as_deref()) {
                                Ok(note) => events.push(BuilderEvent::Info(note)),
                                Err(e) => events
                                    .push(BuilderEvent::Error(format!("Weapon Builder: {e:#}"))),
                            }
                        }
                    }
                    egui::ComboBox::from_id_salt("weapon_source_view")
                        .selected_text(view_label(self.source_view))
                        .width(88.0)
                        .show_ui(ui, |ui| {
                            for v in [
                                WeaponView::FirstPerson,
                                WeaponView::ThirdPerson,
                                WeaponView::Pickup,
                            ] {
                                ui.selectable_value(&mut self.source_view, v, view_label(v));
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.class_input)
                            .hint_text("Weapon class, e.g. RocketLauncher")
                            .desired_width(200.0),
                    );
                    let can = selection.is_some() && !self.class_input.trim().is_empty();
                    if ui
                        .add_enabled(can, egui::Button::new("Add class"))
                        .on_disabled_hover_text(
                            "Select the script package (.u) and type a weapon class",
                        )
                        .clicked()
                    {
                        if let Some((path, _)) = selection {
                            let class = self.class_input.trim().to_string();
                            match self.add_source(path, None, Some(&class)) {
                                Ok(note) => events.push(BuilderEvent::Info(note)),
                                Err(e) => events
                                    .push(BuilderEvent::Error(format!("Weapon Builder: {e:#}"))),
                            }
                        }
                    }
                });
                let mut remove = None;
                for (i, s) in self.sources.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .radio_value(&mut self.base, i, "")
                            .on_hover_text("Use as base (animations, unpicked parts)")
                            .changed()
                        {
                            changed = true;
                        }
                        ui.label(RichText::new(&s.label).color(theme::text_bright()))
                            .on_hover_text(format!(
                                "forward {}, up {}, muzzle from {}",
                                s.analysis.frame.forward.label(),
                                s.analysis.frame.up.label(),
                                s.analysis.muzzle_from
                            ));
                        if s.analysis.vertex_animated {
                            theme::badge(ui, "vertex", theme::text_dim())
                                .on_hover_text("UE1 vertex animation");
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
                    changed = true;
                }
            });
        changed
    }

    fn parts_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new("Parts")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("weapon_parts")
                    .num_columns(3)
                    .striped(true)
                    .show(ui, |ui| {
                        for part in WeaponPart::ALL {
                            ui.label(part.label());
                            let current = self
                                .picks
                                .get(&part)
                                .copied()
                                .unwrap_or(Choice::Source(self.base));
                            let mut chosen = current;
                            let text = match current {
                                Choice::Removed => "(none)".to_string(),
                                Choice::Source(i) => {
                                    self.sources.get(i).map_or(String::new(), |s| {
                                        s.weapon.closure.character.name.clone()
                                    })
                                }
                            };
                            egui::ComboBox::from_id_salt(("wpart", part as u8))
                                .selected_text(text)
                                .width(142.0)
                                .show_ui(ui, |ui| {
                                    for (i, s) in self.sources.iter().enumerate() {
                                        let tris = s
                                            .analysis
                                            .part_triangles
                                            .get(&part)
                                            .copied()
                                            .unwrap_or(0);
                                        ui.selectable_value(
                                            &mut chosen,
                                            Choice::Source(i),
                                            format!(
                                                "{} · {tris} tris",
                                                s.weapon.closure.character.name
                                            ),
                                        );
                                    }
                                    ui.selectable_value(&mut chosen, Choice::Removed, "(none)");
                                });
                            if chosen != current {
                                self.picks.insert(part, chosen);
                                changed = true;
                            }
                            let is_nudged =
                                self.nudges.get(&part).is_some_and(|n| !n.is_identity());
                            let active = self.active_nudge == Some(part);
                            let btn_text = if is_nudged { "⚙*" } else { "⚙" };
                            if ui
                                .add_enabled(
                                    chosen != Choice::Removed,
                                    egui::Button::new(btn_text).selected(active),
                                )
                                .on_hover_text("Nudge offset, rotation, or scale for this part")
                                .clicked()
                            {
                                self.active_nudge = if active { None } else { Some(part) };
                            }
                            ui.end_row();
                        }
                    });

                if let Some(part) = self.active_nudge {
                    if self.picks.get(&part) != Some(&Choice::Removed) {
                        let entry = self.nudges.entry(part).or_default();
                        if nudge_editor_ui(ui, ("weapon_nudge", part as u8), part.label(), entry) {
                            changed = true;
                        }
                        if entry.is_identity() {
                            self.nudges.remove(&part);
                        }
                    }
                }
            });
        changed
    }

    fn projectiles_ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
        events: &mut Vec<BuilderEvent>,
    ) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new(format!("Projectiles ({})", self.projectiles.len()))
            .default_open(!self.sources.is_empty())
            .show(ui, |ui| {
                let (target, label) = selection_target(selection, " as projectile");
                if ui
                    .add_enabled(target.is_some(), egui::Button::new(label))
                    .clicked()
                {
                    if let Some((path, asset, class)) = target {
                        let path = path.to_path_buf();
                        let asset = asset.map(str::to_string);
                        let class = class.map(str::to_string);
                        match self.add_projectile(&path, asset.as_deref(), class.as_deref()) {
                            Ok(note) => {
                                events.push(BuilderEvent::Info(note));
                                changed = true;
                            }
                            Err(e) => {
                                events.push(BuilderEvent::Error(format!("Weapon Builder: {e:#}")))
                            }
                        }
                    }
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.projectile_class_input)
                            .hint_text("Projectile class, e.g. UPakRocket")
                            .desired_width(200.0),
                    );
                    let can = selection.is_some() && !self.projectile_class_input.trim().is_empty();
                    if ui
                        .add_enabled(can, egui::Button::new("Add class"))
                        .clicked()
                    {
                        if let Some((path, _)) = selection {
                            let class = self.projectile_class_input.trim().to_string();
                            match self.add_projectile(path, None, Some(&class)) {
                                Ok(note) => {
                                    events.push(BuilderEvent::Info(note));
                                    changed = true;
                                }
                                Err(e) => events
                                    .push(BuilderEvent::Error(format!("Weapon Builder: {e:#}"))),
                            }
                        }
                    }
                });
                let mut remove = None;
                for (i, p) in self.projectiles.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&p.label).color(theme::text_bright()));
                        let props = &p.loaded.profile.properties;
                        let summary: Vec<String> = ["speed", "damage"]
                            .iter()
                            .filter_map(|k| props.get(*k).map(|v| format!("{k} {v}")))
                            .collect();
                        ui.label(
                            RichText::new(summary.join(" · "))
                                .size(10.5)
                                .color(theme::text_dim()),
                        );
                        if p.loaded.mesh.is_none() {
                            theme::badge(ui, "no mesh", theme::warn())
                                .on_hover_text(p.loaded.mesh_note.clone().unwrap_or_default());
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("✖").on_hover_text("Remove").clicked() {
                                remove = Some(i);
                            }
                        });
                    });
                }
                if let Some(i) = remove {
                    self.remove_projectile(i);
                    changed = true;
                }
            });
        changed
    }

    fn fire_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new("Fire modes")
            .default_open(true)
            .show(ui, |ui| {
                let names: Vec<String> = self.projectiles.iter().map(|p| p.label.clone()).collect();
                let shipped: Vec<(String, String)> = self
                    .sources
                    .get(self.base)
                    .and_then(|s| s.weapon.class_info.as_ref())
                    .map(|c| {
                        c.fire_modes
                            .iter()
                            .map(|m| {
                                (
                                    m.mode.clone(),
                                    m.projectile_class
                                        .clone()
                                        .unwrap_or_else(|| "instant hit".into()),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (row_index, row) in self.fire.iter_mut().enumerate() {
                    ui.label(
                        RichText::new(&row.mode)
                            .strong()
                            .color(theme::text_bright()),
                    );
                    let own = shipped
                        .iter()
                        .find(|(m, _)| *m == row.mode)
                        .map_or("weapon's own".to_string(), |(_, p)| {
                            format!("weapon's own ({p})")
                        });
                    let before = row.projectile;
                    let text = row
                        .projectile
                        .and_then(|p| names.get(p).cloned())
                        .unwrap_or_else(|| own.clone());
                    egui::ComboBox::from_id_salt(("fire", row_index))
                        .selected_text(text)
                        .width(200.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut row.projectile, None, own);
                            for (i, n) in names.iter().enumerate() {
                                ui.selectable_value(&mut row.projectile, Some(i), n);
                            }
                        });
                    if row.projectile != before {
                        changed = true;
                    }
                    egui::Grid::new(("fire_tune", row_index))
                        .num_columns(2)
                        .show(ui, |ui| {
                            for (key, label, default) in TUNABLE {
                                let mut on = row.overrides.contains_key(key);
                                if ui.checkbox(&mut on, label).changed() {
                                    if on {
                                        row.overrides.insert(key.to_string(), default);
                                    } else {
                                        row.overrides.remove(key);
                                    }
                                    changed = true;
                                }
                                if let Some(v) = row.overrides.get_mut(key) {
                                    changed |= ui.add(egui::DragValue::new(v).speed(1.0)).changed();
                                } else {
                                    ui.label("");
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(4.0);
                }
            });
        changed
    }

    fn result_ui(&mut self, ui: &mut egui::Ui, events: &mut Vec<BuilderEvent>) {
        if let Some(w) = &self.result {
            egui::CollapsingHeader::new("Result")
                .default_open(true)
                .show(ui, |ui| {
                    for m in &w.fire_modes {
                        let props: Vec<String> = m
                            .properties
                            .iter()
                            .map(|(k, v)| format!("{k} {v}"))
                            .collect();
                        ui.label(
                            RichText::new(format!(
                                "{}: {} · {}",
                                m.mode,
                                m.projectile_class
                                    .clone()
                                    .unwrap_or_else(|| "instant hit".into()),
                                props.join(", ")
                            ))
                            .size(11.0),
                        );
                    }
                    for d in &w.closure.report.decisions {
                        ui.label(
                            RichText::new(format!("{:?}: {}", d.severity, d.message))
                                .size(10.5)
                                .color(theme::text_dim()),
                        );
                    }
                });
        }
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
                if ui.button("💾 Export weapon").clicked() {
                    match self.export() {
                        Ok(dir) => events
                            .push(BuilderEvent::Info(format!("Exported to {}", dir.display()))),
                        Err(e) => events.push(BuilderEvent::Error(format!("Export failed: {e:#}"))),
                    }
                }
                ui.label(
                    RichText::new("glTF + projectiles + weapon.json (sockets, fire modes).")
                        .size(10.5)
                        .color(theme::text_dim()),
                );
            });

        let name = self.name.clone();
        let mut installs = self.installs.take().unwrap_or_else(detect_viewer_installs);
        let mut install_pick = self.install_pick;
        let mut extra_install = std::mem::take(&mut self.extra_install);
        let mut overwrite = self.overwrite_install;
        let mut compile_job = self.compile_job.take();
        install_panel_ui(
            ui,
            "weapon_install",
            &name,
            &mut installs,
            &mut install_pick,
            &mut extra_install,
            &mut overwrite,
            &mut compile_job,
            events,
            plan_weapon_install,
            |inst, ow| self.install(inst, ow),
        );
        self.installs = Some(installs);
        self.install_pick = install_pick;
        self.extra_install = extra_install;
        self.overwrite_install = overwrite;
        self.compile_job = compile_job;
    }
}

fn mesh_length(c: &unrealizer_core::ir::CharacterClosure) -> f32 {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for v in &c.character.mesh.vertices {
        for k in 0..3 {
            lo[k] = lo[k].min(v.position[k]);
            hi[k] = hi[k].max(v.position[k]);
        }
    }
    (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f32::max)
}

fn weapon_length(w: &MixedWeapon) -> f32 {
    mesh_length(&w.closure)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn upak() -> Option<PathBuf> {
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")
    }

    #[test]
    fn builds_a_mixed_weapon_with_a_projectile_and_exports_it() {
        let Some(upak) = upak() else {
            return;
        };
        let mut b = WeaponBuilder::default();
        b.add_source(&upak, Some("Car1st"), None).unwrap();
        b.add_source(&upak, None, Some("RocketLauncher")).unwrap();
        b.add_projectile(&upak, None, Some("UPakRocket")).unwrap();
        b.picks.insert(WeaponPart::Barrel, Choice::Source(1));
        b.picks.insert(WeaponPart::Grip, Choice::Removed);
        b.fire[0].projectile = Some(0);
        b.fire[0].overrides.insert("damage".into(), 99.0);

        let recipe = b.recipe().unwrap();
        assert_eq!(recipe.parts.len(), 1);
        assert_eq!(recipe.remove, vec![WeaponPart::Grip]);
        assert_eq!(recipe.fire_modes.len(), 1);

        let models = b.build().unwrap();
        assert_eq!(models.len(), 2, "weapon + projectile at the muzzle");
        let w = b.result.as_ref().unwrap();
        assert_eq!(w.fire_modes[0].properties["damage"], 99.0);

        let dir = std::env::temp_dir().join(format!("unrealizer-wbuilder-{}", std::process::id()));
        b.export_dir = dir.display().to_string();
        let out = b.export().unwrap();
        assert!(out.join("MyWeapon.gltf").is_file());
        assert!(out.join("weapon.json").is_file());
        assert!(out.join("projectiles/p1/rocketL.gltf").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_a_source_reindexes_picks() {
        let Some(upak) = upak() else {
            return;
        };
        let mut b = WeaponBuilder::default();
        for a in ["Car1st", "RL1st", "GL1st"] {
            b.add_source(&upak, Some(a), None).unwrap();
        }
        b.picks.insert(WeaponPart::Barrel, Choice::Source(1));
        b.picks.insert(WeaponPart::Stock, Choice::Source(2));
        b.base = 2;
        b.remove_source(1);
        assert_eq!(b.base, 1);
        assert_eq!(b.picks.get(&WeaponPart::Stock), Some(&Choice::Source(1)));
        assert!(!b.picks.contains_key(&WeaponPart::Barrel));
    }

    #[test]
    fn class_selection_routes_to_class_field() {
        let entry = PackageEntry {
            name: "RocketLauncher".into(),
            class: "Class".into(),
        };
        let p = Path::new("/tmp/UPak.u");
        let (target, label) = selection_target(Some((p, Some(&entry))), "");
        assert_eq!(target, Some((p, None, Some("RocketLauncher"))));
        assert!(label.contains("Add class RocketLauncher"));
    }

    #[test]
    fn portable_recipe_and_nudges_round_trip_through_weapon_builder() {
        let Some(upak) = upak() else {
            return;
        };
        let mut b = WeaponBuilder::default();
        b.name = "NudgedCar".into();
        b.add_source(&upak, Some("Car1st"), None).unwrap();
        b.add_projectile(&upak, None, Some("UPakRocket")).unwrap();
        b.nudges.insert(
            WeaponPart::Barrel,
            PartNudge {
                offset: [10.0, 0.0, 2.0],
                rotation: [0.0, 5.0, 0.0],
                scale: 1.5,
            },
        );
        b.fire[0].projectile = Some(0);
        let env = b.portable_recipe_file().unwrap();
        let json = serde_json::to_string_pretty(&env).unwrap();

        let mut b2 = WeaponBuilder::default();
        b2.load_recipe_str(&json, Path::new(".")).unwrap();
        assert_eq!(b2.name, "NudgedCar");
        assert_eq!(b2.fire[0].projectile, Some(0));
        let n = b2.nudges.get(&WeaponPart::Barrel).unwrap();
        assert_eq!(n.offset, [10.0, 0.0, 2.0]);
        assert!((n.scale - 1.5).abs() < 1e-6);
    }
}
