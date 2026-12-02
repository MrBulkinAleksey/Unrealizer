//! Character Builder: the part mixer (`unrealizer_core::mixer`) as a panel.
//!
//! Add characters from the Content Browser as sources, pick which source
//! supplies each body region, build, preview (with the base's animations),
//! export a glTF folder, and install into a detected game or UE5 project
//! where the core supports it.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use eframe::egui::{self, RichText};
use unrealizer_core::export::encode_texture_png;
use unrealizer_core::export::gltf::{closure_texture_files, export_closure};
use unrealizer_core::games::{
    apply_install, default_steam_roots, detect_installs, identify, plan_character_install,
    sanitize_name, FileStatus, GameInstall, InstallPlan,
};
use unrealizer_core::ir::CharacterClosure;
use unrealizer_core::mixer::{
    load_source, mix, summarize, BodyRegion, MixRecipe, PartPick, SourceRef, SourceSummary,
};
use unrealizer_core::package::Package;

use crate::loaders::{self, PackageEntry};
use crate::scene::ViewMesh;
use crate::theme;

struct Source {
    id: String,
    label: String,
    reference: SourceRef,
    closure: CharacterClosure,
    summary: SourceSummary,
}

/// What the builder asks the app to do.
pub enum BuilderEvent {
    Show(Box<ViewMesh>),
    /// Several models with their transforms (a weapon and its projectile).
    ShowMany(Vec<(ViewMesh, glam::Mat4)>),
    Info(String),
    Error(String),
}

pub struct CharacterBuilder {
    name: String,
    sources: Vec<Source>,
    base: usize,
    /// Region -> index into `sources`; absent = base.
    picks: BTreeMap<BodyRegion, usize>,
    result: Option<CharacterClosure>,
    export_dir: String,
    installs: Option<Vec<GameInstall>>,
    install_pick: Option<usize>,
    extra_install: String,
}

impl Default for CharacterBuilder {
    fn default() -> Self {
        let out = std::env::current_dir().unwrap_or_default().join("mixes");
        CharacterBuilder {
            name: "MyCharacter".into(),
            sources: Vec::new(),
            base: 0,
            picks: BTreeMap::new(),
            result: None,
            export_dir: out.display().to_string(),
            installs: None,
            install_pick: None,
            extra_install: String::new(),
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

impl CharacterBuilder {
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
        let id = format!("s{}", self.sources.len() + 1);
        let closure = load_source(&id, &reference)?;
        let summary = summarize(&closure, &reference.bone_overrides);
        let label = format!(
            "{} ({})",
            closure.character.name,
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default()
        );
        let note = if summary.missing_core.is_empty() {
            format!("Added {label} as a source")
        } else {
            format!(
                "Added {label}, but its rig is missing {:?}; it may not mix",
                summary.missing_core
            )
        };
        self.sources.push(Source {
            id,
            label,
            reference,
            closure,
            summary,
        });
        Ok(note)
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
    }

    fn recipe(&self) -> Option<MixRecipe> {
        let base = self.sources.get(self.base)?;
        let mut by_source: BTreeMap<usize, Vec<BodyRegion>> = BTreeMap::new();
        for (&region, &src) in &self.picks {
            if src != self.base && src < self.sources.len() {
                by_source.entry(src).or_default().push(region);
            }
        }
        Some(MixRecipe {
            name: self.name.clone(),
            base: base.id.clone(),
            parts: by_source
                .into_iter()
                .map(|(src, regions)| PartPick {
                    source: self.sources[src].id.clone(),
                    regions,
                })
                .collect(),
            sources: self
                .sources
                .iter()
                .map(|s| (s.id.clone(), s.reference.clone()))
                .collect(),
        })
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
        Ok(view)
    }

    /// glTF + textures + recipe, as relative path -> bytes.
    fn payloads(&self) -> anyhow::Result<HashMap<PathBuf, Vec<u8>>> {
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
        if let Some(recipe) = self.recipe() {
            out.insert(
                PathBuf::from(format!("{name}.recipe.json")),
                serde_json::to_vec_pretty(&recipe)?,
            );
        }
        Ok(out)
    }

    fn export(&self) -> anyhow::Result<PathBuf> {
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

    fn install(&self, install: &GameInstall) -> anyhow::Result<Vec<PathBuf>> {
        let plan = self.plan(install);
        let dir = plan
            .files
            .first()
            .and_then(|f| f.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let payloads = self
            .payloads()?
            .into_iter()
            .map(|(rel, b)| (dir.join(rel), b))
            .collect();
        Ok(apply_install(&plan, &payloads, false)?)
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<(&Path, Option<&PackageEntry>)>,
    ) -> Vec<BuilderEvent> {
        let mut events = Vec::new();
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
                        ui.radio_value(&mut self.base, i, "")
                            .on_hover_text("Use as base (skeleton + animations)");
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
                        .num_columns(2)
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
                                    .width(150.0)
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
                                }
                                ui.end_row();
                            }
                        });
                });

            ui.add_space(4.0);
            let build =
                egui::Button::new(RichText::new("🔨 Build character").color(theme::text_bright()))
                    .fill(theme::accent());
            if ui.add(build).clicked() {
                match self.build() {
                    Ok(view) => {
                        let report = self.result.as_ref().map(|r| &r.report);
                        let warnings = report.map_or(0, |r| r.decisions.len());
                        events.push(BuilderEvent::Info(format!(
                            "Built {}: {} verts, {} tris ({warnings} report notes)",
                            view.name,
                            view.positions.len(),
                            view.triangle_count()
                        )));
                        events.push(BuilderEvent::Show(Box::new(view)));
                    }
                    Err(e) => events.push(BuilderEvent::Error(format!("Build failed: {e:#}"))),
                }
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

        egui::CollapsingHeader::new("Install into game")
            .default_open(true)
            .show(ui, |ui| {
                let installs = self.installs.get_or_insert_with(|| {
                    let home = std::env::var_os("HOME")
                        .or_else(|| std::env::var_os("USERPROFILE"))
                        .map(PathBuf::from)
                        .unwrap_or_default();
                    detect_installs(&default_steam_roots(&home), &[])
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.extra_install)
                            .hint_text("Game or UE5 project folder")
                            .desired_width(ui.available_width() - 50.0),
                    );
                    if ui.button("Add").clicked() {
                        let root = PathBuf::from(self.extra_install.trim());
                        match identify(&root) {
                            Some(game) => {
                                installs.push(GameInstall { game, root });
                                self.install_pick = Some(installs.len() - 1);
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
                        &mut self.install_pick,
                        Some(i),
                        format!("{} · {}", inst.game.display_name(), inst.root.display()),
                    );
                }
                let Some(inst) = self.install_pick.and_then(|i| installs.get(i)).cloned() else {
                    return;
                };
                let plan = self.plan(&inst);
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
                if ui
                    .add_enabled(plan.is_installable(), egui::Button::new("📥 Install"))
                    .on_disabled_hover_text(
                        "This game needs a package writer Unrealizer doesn't have yet",
                    )
                    .clicked()
                {
                    match self.install(&inst) {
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
            });
    }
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
}
