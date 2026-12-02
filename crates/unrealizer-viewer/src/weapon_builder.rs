//! Weapon Builder: the weapon part mixer (`unrealizer_core::mixer::weapon`)
//! as a panel.
//!
//! Add weapons from the Content Browser (a mesh, or a weapon class typed in
//! for the selected script package), pick which weapon supplies each part,
//! add projectiles, pair each fire mode with one and tune its numbers,
//! build, preview (the projectile sits at the muzzle), and export the
//! weapon folder.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use glam::{Mat4, Vec3};
use unrealizer_core::games::sanitize_name;
use unrealizer_core::mixer::weapon::{
    analyze, load_projectile, load_weapon, mix_weapon, write_weapon_folder, FireModePick,
    LoadedProjectile, LoadedWeapon, MixedWeapon, ProjectileRef, WeaponAnalysis, WeaponPart,
    WeaponPartPick, WeaponRecipe, WeaponSourceRef,
};
use unrealizer_core::package::Package;

use crate::builder::BuilderEvent;
use crate::loaders::{self, PackageEntry};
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
    projectiles: Vec<Projectile>,
    fire: Vec<FireRow>,
    class_input: String,
    projectile_class_input: String,
    result: Option<MixedWeapon>,
    export_dir: String,
}

impl Default for WeaponBuilder {
    fn default() -> Self {
        let out = std::env::current_dir().unwrap_or_default().join("mixes");
        WeaponBuilder {
            name: "MyWeapon".into(),
            sources: Vec::new(),
            base: 0,
            picks: BTreeMap::new(),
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
            class_input: String::new(),
            projectile_class_input: String::new(),
            result: None,
            export_dir: out.display().to_string(),
        }
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn skins_for(path: &Path) -> Vec<PathBuf> {
    Package::open(path)
        .map(|(pkg, _)| loaders::imported_texture_packages(path, &pkg))
        .unwrap_or_default()
}

impl WeaponBuilder {
    /// Add a weapon: a mesh `asset`, or a script `class` (UE1/UE2 classes
    /// name their meshes; UE3 needs the asset).
    pub fn add_source(
        &mut self,
        path: &Path,
        asset: Option<&str>,
        class: Option<&str>,
    ) -> anyhow::Result<String> {
        let reference = WeaponSourceRef {
            package: path.to_path_buf(),
            asset: asset.map(String::from),
            class: class.map(String::from),
            skins: skins_for(path),
            ..Default::default()
        };
        let id = format!("w{}", self.sources.len() + 1);
        let weapon = load_weapon(&id, &reference)?;
        let analysis = analyze(&weapon.closure, &reference);
        let label = format!("{} ({})", weapon.closure.character.name, file_name(path));
        let note = format!(
            "Added weapon {label}: {} part(s), muzzle from {}",
            analysis.part_triangles.len(),
            analysis.muzzle_from
        );
        self.sources.push(Source {
            id,
            label,
            reference,
            weapon,
            analysis,
        });
        self.result = None;
        Ok(note)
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
        let id = format!("p{}", self.projectiles.len() + 1);
        let loaded = load_projectile(&id, &reference)?;
        let label = class
            .or(asset)
            .map(String::from)
            .unwrap_or_else(|| id.clone());
        let note = match &loaded.mesh_note {
            Some(n) => format!("Added projectile {label} ({n})"),
            None => format!("Added projectile {label}"),
        };
        self.projectiles.push(Projectile {
            id,
            label,
            reference,
            loaded,
        });
        Ok(note)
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
    }

    fn recipe(&self) -> Option<WeaponRecipe> {
        let base = self.sources.get(self.base)?;
        let mut by_source: BTreeMap<usize, Vec<WeaponPart>> = BTreeMap::new();
        let mut remove = Vec::new();
        for (&part, &choice) in &self.picks {
            match choice {
                Choice::Removed => remove.push(part),
                Choice::Source(s) if s != self.base && s < self.sources.len() => {
                    by_source.entry(s).or_default().push(part)
                }
                Choice::Source(_) => {}
            }
        }
        Some(WeaponRecipe {
            name: self.name.clone(),
            base: base.id.clone(),
            parts: by_source
                .into_iter()
                .map(|(s, parts)| WeaponPartPick {
                    source: self.sources[s].id.clone(),
                    parts,
                    scale: 1.0,
                })
                .collect(),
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
        Ok(out)
    }

    fn export(&self) -> anyhow::Result<PathBuf> {
        let weapon = self
            .result
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("build first"))?;
        let recipe = self
            .recipe()
            .ok_or_else(|| anyhow::anyhow!("add a weapon first"))?;
        let (_, projectiles) = self.loaded();
        let dir = PathBuf::from(self.export_dir.trim()).join(sanitize_name(&self.name));
        write_weapon_folder(&dir, &recipe, weapon, &projectiles)?;
        Ok(dir)
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
    ) -> Vec<BuilderEvent> {
        let mut events = Vec::new();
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

        self.sources_ui(ui, selection, &mut events);
        if !self.sources.is_empty() {
            self.parts_ui(ui);
        }
        self.projectiles_ui(ui, selection, &mut events);
        if !self.sources.is_empty() {
            self.fire_ui(ui);
            ui.add_space(4.0);
            let build =
                egui::Button::new(RichText::new("🔨 Build weapon").color(theme::text_bright()))
                    .fill(theme::accent());
            if ui.add(build).clicked() {
                match self.build() {
                    Ok(models) => {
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
                        events.push(BuilderEvent::ShowMany(models));
                    }
                    Err(e) => events.push(BuilderEvent::Error(format!("Build failed: {e:#}"))),
                }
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
    ) {
        egui::CollapsingHeader::new(format!("Weapons ({})", self.sources.len()))
            .default_open(true)
            .show(ui, |ui| {
                let label = match selection {
                    Some((_, Some(o))) => format!("➕ Add {}", o.name),
                    _ => "➕ Add selected mesh".into(),
                };
                let mesh = selection.and_then(|(p, o)| o.map(|o| (p, o.name.clone())));
                if ui
                    .add_enabled(mesh.is_some(), egui::Button::new(label))
                    .on_disabled_hover_text("Pick a weapon mesh in the Content Browser first")
                    .clicked()
                {
                    if let Some((path, name)) = &mesh {
                        match self.add_source(path, Some(name), None) {
                            Ok(note) => events.push(BuilderEvent::Info(note)),
                            Err(e) => {
                                events.push(BuilderEvent::Error(format!("Weapon Builder: {e:#}")))
                            }
                        }
                    }
                }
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
                        ui.radio_value(&mut self.base, i, "")
                            .on_hover_text("Use as base (animations, unpicked parts)");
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
                }
            });
    }

    fn parts_ui(&mut self, ui: &mut egui::Ui) {
        egui::CollapsingHeader::new("Parts")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("weapon_parts")
                    .num_columns(2)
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
                                .width(160.0)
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
                            }
                            ui.end_row();
                        }
                    });
            });
    }

    fn projectiles_ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
        events: &mut Vec<BuilderEvent>,
    ) {
        egui::CollapsingHeader::new(format!("Projectiles ({})", self.projectiles.len()))
            .default_open(!self.sources.is_empty())
            .show(ui, |ui| {
                let mesh = selection.and_then(|(p, o)| o.map(|o| (p, o.name.clone())));
                if ui
                    .add_enabled(
                        mesh.is_some(),
                        egui::Button::new("➕ Add selected mesh as projectile"),
                    )
                    .clicked()
                {
                    if let Some((path, name)) = &mesh {
                        match self.add_projectile(path, Some(name), None) {
                            Ok(note) => events.push(BuilderEvent::Info(note)),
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
                                Ok(note) => events.push(BuilderEvent::Info(note)),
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
                }
            });
    }

    fn fire_ui(&mut self, ui: &mut egui::Ui) {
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
                                }
                                if let Some(v) = row.overrides.get_mut(key) {
                                    ui.add(egui::DragValue::new(v).speed(1.0));
                                } else {
                                    ui.label("");
                                }
                                ui.end_row();
                            }
                        });
                    ui.add_space(4.0);
                }
            });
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
                    RichText::new("glTF + projectiles + weapon.json (sockets, fire modes). Game install is not supported for weapons yet.")
                        .size(10.5)
                        .color(theme::text_dim()),
                );
            });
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
}
