//! "3D Print" window: a step-by-step flow from the open asset to a printable
//! file (pose → size → make printable → split → colour & save), with a
//! preview in the viewport that paints too-thin walls red.
//!
//! All the work happens in `unrealizer-print` on background threads; this
//! module only holds the form state and turns results into [`ViewMesh`]es.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use eframe::egui::{self, RichText};
use unrealizer_print::{
    color, pose, thickness, AnimationInfo, BaseOptions, BaseShape, ColorMode, Format, Pose,
    PrintJob, PrintOptions, PrintReport, Size, SolidMode, SolidOptions, Source, Split,
};

use crate::scene::{AssetKind, ViewMaterial, ViewMesh, ViewSection};
use crate::theme;

/// What the app should do after the panel ran.
pub enum PrintAction {
    /// Show this preview instead of the asset.
    ShowPreview(Box<ViewMesh>),
    /// Put the asset back.
    RestoreAsset,
    /// A line for the output log (ok, text).
    Log(bool, String),
}

enum Msg {
    Staged(PathBuf, anyhow::Result<(PathBuf, Vec<AnimationInfo>)>),
    Preview(anyhow::Result<(ViewMesh, Box<PrintReport>)>),
    Exported(anyhow::Result<PrintReport>),
}

const SIZES: [(&str, f32); 4] = [
    ("Tabletop miniature · 32 mm", 32.0),
    ("Action figure · 100 mm", 100.0),
    ("Display statue · 200 mm", 200.0),
    ("Custom", 0.0),
];

const BEDS: [(&str, [f32; 3]); 4] = [
    ("Bambu Lab / Prusa MK4 · 250×210×220", [250.0, 210.0, 220.0]),
    ("Ender 3 class · 220×220×250", [220.0, 220.0, 250.0]),
    ("Resin (Saturn class) · 218×123×250", [218.0, 123.0, 250.0]),
    ("Custom", [0.0; 3]),
];

#[derive(Clone, Copy, PartialEq)]
enum SplitChoice {
    None,
    Pieces,
    FitBed,
    CutAt,
}

pub struct PrintPanel {
    pub open: bool,
    source: Option<Source>,
    gltf: Option<PathBuf>,
    work: Option<PathBuf>,
    anims: Vec<AnimationInfo>,
    /// `None` = rest pose.
    anim: Option<usize>,
    frame: usize,
    size_preset: usize,
    height_mm: f32,
    resin: bool,
    base: Option<BaseShape>,
    solid: SolidMode,
    detail_mm: f32,
    auto_detail: bool,
    thicken_mm: f32,
    split: SplitChoice,
    bed_preset: usize,
    bed: [f32; 3],
    cut_height: f32,
    color: ColorMode,
    palette: u8,
    format: Format,
    output: String,
    busy: Option<&'static str>,
    previewing: bool,
    report: Option<PrintReport>,
    error: Option<String>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
}

impl Default for PrintPanel {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        PrintPanel {
            open: false,
            source: None,
            gltf: None,
            work: None,
            anims: Vec::new(),
            anim: None,
            frame: 0,
            size_preset: 1,
            height_mm: 100.0,
            resin: false,
            base: Some(BaseShape::Round),
            solid: SolidMode::Auto,
            detail_mm: 0.25,
            auto_detail: true,
            thicken_mm: 0.0,
            split: SplitChoice::None,
            bed_preset: 0,
            bed: BEDS[0].1,
            cut_height: 50.0,
            color: ColorMode::Texture,
            palette: 4,
            format: Format::ThreeMf,
            output: String::new(),
            busy: None,
            previewing: false,
            report: None,
            error: None,
            tx,
            rx,
        }
    }
}

impl Drop for PrintPanel {
    fn drop(&mut self) {
        if let Some(w) = self.work.take() {
            let _ = std::fs::remove_dir_all(w);
        }
    }
}

impl PrintPanel {
    /// Open the window for `path` (and an object inside a package).
    pub fn open_for(&mut self, ctx: &egui::Context, path: &Path, object: Option<String>) {
        self.open = true;
        let source = Source {
            path: path.to_path_buf(),
            asset: object,
            skins: Vec::new(),
        };
        if self.source.as_ref().map(|s| (&s.path, &s.asset)) == Some((&source.path, &source.asset))
        {
            return;
        }
        let stem = source
            .asset
            .clone()
            .or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "print".into());
        // Next to the source would write into the game install.
        self.output = crate::prefs::save_dir()
            .join("prints")
            .join(format!("{stem}-print.{}", self.format.extension()))
            .display()
            .to_string();
        self.source = Some(source.clone());
        self.gltf = None;
        self.anims.clear();
        self.anim = None;
        self.frame = 0;
        self.report = None;
        self.error = None;
        if let Some(w) = self.work.take() {
            let _ = std::fs::remove_dir_all(w);
        }
        let work = match unrealizer_print::work_dir() {
            Ok(w) => w,
            Err(e) => {
                self.error = Some(e.to_string());
                return;
            }
        };
        self.work = Some(work.clone());
        self.busy = Some("Reading the asset…");
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = unrealizer_print::stage::to_gltf(&source, &work).and_then(|g| {
                let anims = pose::list_animations(&g)?;
                Ok((g, anims))
            });
            let _ = tx.send(Msg::Staged(source.path.clone(), result));
            ctx.request_repaint();
        });
    }

    fn options(&self) -> PrintOptions {
        PrintOptions {
            size: Size::HeightMm(self.height_mm.max(1.0)),
            solid: if self.thicken_mm > 0.0 {
                SolidMode::Always
            } else {
                self.solid
            },
            solid_options: SolidOptions {
                voxel_mm: (!self.auto_detail).then_some(self.detail_mm),
                thicken_mm: self.thicken_mm,
                ..Default::default()
            },
            min_wall_mm: if self.resin { 0.4 } else { 0.8 },
            base: self.base.map(|shape| BaseOptions {
                shape,
                ..Default::default()
            }),
            split: match self.split {
                SplitChoice::None => Split::None,
                SplitChoice::Pieces => Split::Pieces,
                SplitChoice::FitBed => Split::FitBed(self.bed),
                SplitChoice::CutAt => Split::Planes(vec![(2, self.cut_height)]),
            },
            color: match self.color {
                ColorMode::Palette(_) => ColorMode::Palette(self.palette),
                c => c,
            },
        }
    }

    fn pose(&self) -> Pose {
        match self.anim {
            Some(i) => match self.anims.get(i) {
                // Unnamed entry = raw vertex-animation frames.
                Some(a) if a.name.is_empty() => Pose {
                    animation: None,
                    frame: Some(self.frame),
                    time: None,
                },
                Some(a) => Pose {
                    animation: Some(a.name.clone()),
                    frame: Some(self.frame),
                    time: None,
                },
                None => Pose::default(),
            },
            None => Pose::default(),
        }
    }

    fn run_preview(&mut self, ctx: &egui::Context) {
        let Some(gltf) = self.gltf.clone() else {
            return;
        };
        let (pose, opts) = (self.pose(), self.options());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy = Some("Building the printable model…");
        std::thread::spawn(move || {
            let result = (|| {
                let model = pose::load_posed(&gltf, &pose)?;
                let (job, report) = unrealizer_print::prepare(model, &opts)?;
                Ok((preview_mesh(&job, opts.min_wall_mm), Box::new(report)))
            })();
            let _ = tx.send(Msg::Preview(result));
            ctx.request_repaint();
        });
    }

    fn run_export(&mut self, ctx: &egui::Context) {
        let Some(gltf) = self.gltf.clone() else {
            return;
        };
        let (pose, opts) = (self.pose(), self.options());
        let out = PathBuf::from(self.output.trim());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.busy = Some("Writing the print file…");
        std::thread::spawn(move || {
            let result = (|| {
                let model = pose::load_posed(&gltf, &pose)?;
                let (job, mut report) = unrealizer_print::prepare(model, &opts)?;
                report.files = unrealizer_print::write::write(&job, &out, opts.color)?;
                Ok(report)
            })();
            let _ = tx.send(Msg::Exported(result));
            ctx.request_repaint();
        });
    }

    /// Draw the window (if open) and return what the app should do.
    pub fn ui(&mut self, ctx: &egui::Context) -> Vec<PrintAction> {
        let mut actions = Vec::new();
        while let Ok(msg) = self.rx.try_recv() {
            self.busy = None;
            match msg {
                Msg::Staged(path, result) => {
                    if self.source.as_ref().map(|s| &s.path) != Some(&path) {
                        continue;
                    }
                    match result {
                        Ok((g, anims)) => {
                            self.gltf = Some(g);
                            self.anims = anims;
                        }
                        Err(e) => self.error = Some(format!("{e:#}")),
                    }
                }
                Msg::Preview(result) => match result {
                    Ok((mesh, report)) => {
                        self.error = None;
                        actions.push(PrintAction::Log(true, summary(&report)));
                        self.report = Some(*report);
                        self.previewing = true;
                        actions.push(PrintAction::ShowPreview(Box::new(mesh)));
                    }
                    Err(e) => self.error = Some(format!("{e:#}")),
                },
                Msg::Exported(result) => match result {
                    Ok(report) => {
                        self.error = None;
                        for f in &report.files {
                            actions.push(PrintAction::Log(
                                true,
                                format!("3D print saved: {}", f.display()),
                            ));
                        }
                        self.report = Some(report);
                    }
                    Err(e) => {
                        actions.push(PrintAction::Log(false, format!("3D print failed: {e:#}")));
                        self.error = Some(format!("{e:#}"));
                    }
                },
            }
        }
        if !self.open {
            return actions;
        }
        let mut open = self.open;
        egui::Window::new("⬇ 3D Print")
            .open(&mut open)
            .default_width(360.0)
            .default_height(760.0)
            .default_pos([8.0, 70.0])
            .resizable(true)
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.form(ui, &mut actions));
            });
        if !open {
            self.open = false;
            if self.previewing {
                self.previewing = false;
                actions.push(PrintAction::RestoreAsset);
            }
        }
        actions
    }

    fn form(&mut self, ui: &mut egui::Ui, actions: &mut Vec<PrintAction>) {
        let ctx = ui.ctx().clone();
        let Some(source) = &self.source else {
            ui.label("Open a character, weapon or mesh first, then choose File › 3D Print.");
            return;
        };
        let title = source.asset.clone().unwrap_or_else(|| {
            source
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        ui.label(
            RichText::new(title)
                .strong()
                .size(15.0)
                .color(theme::text_bright()),
        );
        if let Some(e) = &self.error {
            ui.colored_label(theme::error(), e);
        }
        if self.gltf.is_none() {
            if self.busy.is_some() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(self.busy.unwrap_or(""));
                });
            }
            return;
        }

        step(ui, "1", "Pose");
        if self.anims.is_empty() {
            ui.label(
                RichText::new("No animations: prints in its rest pose.").color(theme::text_dim()),
            );
        } else {
            let label = |a: &AnimationInfo| {
                if a.name.is_empty() {
                    "Vertex animation frames".to_string()
                } else {
                    a.name.clone()
                }
            };
            let current = self
                .anim
                .and_then(|i| self.anims.get(i))
                .map(label)
                .unwrap_or_else(|| "Rest pose".into());
            egui::ComboBox::from_id_salt("print_anim")
                .selected_text(current)
                .width(240.0)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.anim, None, "Rest pose");
                    for (i, a) in self.anims.iter().enumerate() {
                        ui.selectable_value(&mut self.anim, Some(i), label(a));
                    }
                });
            if let Some(a) = self.anim.and_then(|i| self.anims.get(i)) {
                let last = a.frames.saturating_sub(1);
                self.frame = self.frame.min(last);
                if last > 0 {
                    ui.add(egui::Slider::new(&mut self.frame, 0..=last).text("frame"));
                }
            }
        }

        step(ui, "2", "Size");
        egui::ComboBox::from_id_salt("print_size")
            .selected_text(SIZES[self.size_preset].0)
            .width(240.0)
            .show_ui(ui, |ui| {
                for (i, (name, h)) in SIZES.iter().enumerate() {
                    if ui
                        .selectable_value(&mut self.size_preset, i, *name)
                        .clicked()
                        && *h > 0.0
                    {
                        self.height_mm = *h;
                    }
                }
            });
        ui.add(
            egui::Slider::new(&mut self.height_mm, 10.0..=500.0)
                .text("mm tall")
                .logarithmic(true),
        );
        ui.horizontal(|ui| {
            ui.label("Printer:");
            ui.radio_value(&mut self.resin, false, "Filament (FDM)");
            ui.radio_value(&mut self.resin, true, "Resin");
        });

        step(ui, "3", "Make it printable");
        ui.horizontal(|ui| {
            ui.label("Base:");
            ui.radio_value(&mut self.base, None, "None");
            ui.radio_value(&mut self.base, Some(BaseShape::Round), "Round");
            ui.radio_value(&mut self.base, Some(BaseShape::Square), "Square");
        });
        egui::ComboBox::from_id_salt("print_solid")
            .selected_text(match self.solid {
                SolidMode::Auto => "Repair automatically (recommended)",
                SolidMode::Always => "Always rebuild as one solid",
                SolidMode::Never => "Keep original surface",
            })
            .width(260.0)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut self.solid, SolidMode::Auto, "Repair automatically (recommended)")
                    .on_hover_text("Closes holes and fixes faces; rebuilds as one watertight solid only when needed");
                ui.selectable_value(&mut self.solid, SolidMode::Always, "Always rebuild as one solid")
                    .on_hover_text("Merges overlapping pieces into one watertight shell");
                ui.selectable_value(&mut self.solid, SolidMode::Never, "Keep original surface");
            });
        ui.collapsing("Advanced", |ui| {
            ui.checkbox(&mut self.auto_detail, "Automatic solid detail");
            ui.add_enabled(
                !self.auto_detail,
                egui::Slider::new(&mut self.detail_mm, 0.1..=2.0).text("mm detail"),
            );
            ui.add(egui::Slider::new(&mut self.thicken_mm, 0.0..=2.0).text("mm thicken walls"));
        });

        step(ui, "4", "Split into parts");
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.split, SplitChoice::None, "One piece");
            ui.radio_value(&mut self.split, SplitChoice::Pieces, "Separate pieces");
            ui.radio_value(&mut self.split, SplitChoice::FitBed, "Fit my printer");
            ui.radio_value(&mut self.split, SplitChoice::CutAt, "Cut at height");
        });
        match self.split {
            SplitChoice::FitBed => {
                egui::ComboBox::from_id_salt("print_bed")
                    .selected_text(BEDS[self.bed_preset].0)
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for (i, (name, bed)) in BEDS.iter().enumerate() {
                            if ui
                                .selectable_value(&mut self.bed_preset, i, *name)
                                .clicked()
                                && bed[0] > 0.0
                            {
                                self.bed = *bed;
                            }
                        }
                    });
                if BEDS[self.bed_preset].1[0] == 0.0 {
                    ui.horizontal(|ui| {
                        for v in &mut self.bed {
                            ui.add(egui::DragValue::new(v).range(20.0..=1000.0).suffix(" mm"));
                        }
                    });
                }
            }
            SplitChoice::CutAt => {
                let max = self.height_mm.max(1.0);
                ui.add(
                    egui::Slider::new(&mut self.cut_height, 0.0..=max).text("mm from the bottom"),
                );
            }
            _ => {}
        }

        step(ui, "5", "Colour and file");
        ui.horizontal(|ui| {
            let is_pal = matches!(self.color, ColorMode::Palette(_));
            if ui
                .radio(self.color == ColorMode::Texture, "Full colour")
                .clicked()
            {
                self.color = ColorMode::Texture;
            }
            if ui.radio(is_pal, "Filament colours").clicked() {
                self.color = ColorMode::Palette(self.palette);
            }
            if ui.radio(self.color == ColorMode::None, "None").clicked() {
                self.color = ColorMode::None;
            }
        });
        if matches!(self.color, ColorMode::Palette(_)) {
            ui.add(egui::Slider::new(&mut self.palette, 1..=16).text("colours (AMS / MMU slots)"));
        }
        let before = self.format;
        egui::ComboBox::from_id_salt("print_format")
            .selected_text(self.format.label())
            .width(260.0)
            .show_ui(ui, |ui| {
                for f in Format::ALL {
                    ui.selectable_value(&mut self.format, f, f.label());
                }
            });
        if before != self.format {
            self.output = Path::new(&self.output)
                .with_extension(self.format.extension())
                .display()
                .to_string();
        }
        ui.add(egui::TextEdit::singleline(&mut self.output).desired_width(f32::INFINITY));

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let idle = self.busy.is_none();
            if ui
                .add_enabled(idle, egui::Button::new("👁 Preview"))
                .on_hover_text("Show the printable model in the viewport; red = walls too thin")
                .clicked()
            {
                self.run_preview(&ctx);
            }
            if ui
                .add_enabled(
                    idle && !self.output.trim().is_empty(),
                    egui::Button::new("💾 Export"),
                )
                .clicked()
            {
                self.run_export(&ctx);
            }
            if self.previewing && ui.button("↩ Back to asset").clicked() {
                self.previewing = false;
                actions.push(PrintAction::RestoreAsset);
            }
            if let Some(b) = self.busy {
                ui.spinner();
                ui.label(b);
            }
        });

        if let Some(r) = &self.report {
            ui.separator();
            report_ui(ui, r);
        }
    }
}

fn step(ui: &mut egui::Ui, n: &str, title: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        theme::badge(ui, n, theme::accent_warm());
        ui.label(RichText::new(title).strong().color(theme::text_bright()));
    });
}

fn summary(r: &PrintReport) -> String {
    let s = r.result.size_mm;
    format!(
        "3D print preview: {:.0}×{:.0}×{:.0} mm, {} part(s), watertight: {}, {:.1}% thin walls",
        s[0],
        s[1],
        s[2],
        r.parts.len(),
        if r.result.watertight { "yes" } else { "no" },
        r.thickness.thin_area_percent
    )
}

fn report_ui(ui: &mut egui::Ui, r: &PrintReport) {
    let s = r.result.size_mm;
    let good = |ok: bool| if ok { theme::ok() } else { theme::warn() };
    ui.label(format!(
        "Size {:.1} × {:.1} × {:.1} mm · {:.1} cm³",
        s[0],
        s[1],
        s[2],
        r.result.volume_mm3 / 1000.0
    ));
    ui.colored_label(
        good(r.result.watertight),
        if r.result.watertight {
            "✔ Watertight and manifold".to_string()
        } else {
            format!(
                "⚠ {} open / {} non-manifold edges",
                r.result.open_edges, r.result.non_manifold_edges
            )
        },
    );
    ui.colored_label(
        good(r.thickness.ok()),
        format!(
            "{} Thinnest wall {:.2} mm ({:.1}% under {:.1} mm)",
            if r.thickness.ok() { "✔" } else { "⚠" },
            r.thickness.thinnest_mm,
            r.thickness.thin_area_percent,
            r.thickness.min_wall_mm
        ),
    );
    if r.parts.len() > 1 {
        ui.label(format!("{} parts", r.parts.len()));
    }
    for w in &r.warnings {
        ui.colored_label(theme::warn(), format!("⚠ {w}"));
    }
    for t in &r.tips {
        ui.label(RichText::new(format!("💡 {t}")).color(theme::text_dim()));
    }
    for f in &r.files {
        ui.colored_label(theme::ok(), format!("Saved {}", f.display()));
    }
}

/// The prepared parts as one viewer mesh: filament-style colours, thin walls
/// in red. Print space (mm, Z up, right-handed) maps to Unreal space with a
/// Y flip, matching how the glTF loader maps converted files.
fn preview_mesh(job: &PrintJob, min_wall: f32) -> ViewMesh {
    let mut all = unrealizer_print::Mesh::default();
    let mut thin = Vec::new();
    for p in &job.parts {
        let offset = all.triangles.len() as u32;
        thin.extend(
            thickness::check(&p.mesh, min_wall)
                .thin_triangles
                .iter()
                .map(|t| t + offset),
        );
        all.append(&p.mesh, 0);
    }
    let (pal, idx) = color::palette(&all, &job.materials, 12);
    let red = pal.len();
    let mut class: Vec<usize> = idx.iter().map(|&i| i as usize).collect();
    for t in thin {
        class[t as usize] = red;
    }
    let mut order: Vec<usize> = (0..all.triangles.len()).collect();
    order.sort_by_key(|&t| class[t]);

    let mut materials: Vec<ViewMaterial> = pal
        .iter()
        .enumerate()
        .map(|(i, c)| ViewMaterial {
            name: format!("Colour {}", i + 1),
            base_color: [
                c[0] as f32 / 255.0,
                c[1] as f32 / 255.0,
                c[2] as f32 / 255.0,
                1.0,
            ],
            texture: None,
            masked: false,
            blend_mode: unrealizer_core::ir::material::BlendMode::Opaque,
            alpha_cutoff: 0.5,
            unlit: false,
            one_sided: false,
        })
        .collect();
    materials.push(ViewMaterial {
        name: "Too thin".into(),
        base_color: [0.9, 0.15, 0.15, 1.0],
        texture: None,
        masked: false,
        blend_mode: unrealizer_core::ir::material::BlendMode::Opaque,
        alpha_cutoff: 0.5,
        unlit: false,
        one_sided: false,
    });

    // Flat shading: three vertices per triangle.
    let mut positions = Vec::with_capacity(order.len() * 3);
    let mut normals = Vec::with_capacity(order.len() * 3);
    let mut sections: Vec<ViewSection> = Vec::new();
    for (k, &t) in order.iter().enumerate() {
        let n = all.normal(t);
        for c in 0..3 {
            let p = all.corner(t, c);
            positions.push([p.x, -p.y, p.z]);
            normals.push([n.x, -n.y, n.z]);
        }
        match sections.last_mut() {
            Some(s) if s.material == class[t] => s.index_count += 3,
            _ => sections.push(ViewSection {
                material: class[t],
                first_index: (k * 3) as u32,
                index_count: 3,
            }),
        }
    }
    let count = positions.len() as u32;
    ViewMesh {
        name: format!("{} (print)", job.name),
        kind: AssetKind::StaticMesh,
        source: "3D print preview · 1 unit = 1 mm".into(),
        uvs: vec![[0.0, 0.0]; positions.len()],
        positions,
        normals,
        indices: (0..count).collect(),
        sections,
        materials,
        bones: Vec::new(),
        animation_names: Vec::new(),
        morph_target_count: 0,
        skin: None,
        spawns: Vec::new(),
    }
}
