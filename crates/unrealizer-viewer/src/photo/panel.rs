//! The viewer's Photo Mode tab: settings on the right, a live preview over
//! the viewport (the viewport camera is the photo camera), PNG export.

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

use eframe::egui::{self, Color32, RichText};

use super::{
    clear_backdrop, focal_to_fov, place_on_map, shot_camera, Anchor, Background, CameraShot,
    LightPreset, Look, MapBackdrop, Overlay, PhotoRenderer, PhotoSettings, PoseChoice, Rgb, Shot,
    STYLES,
};
use crate::anim::AnimPlayer;
use crate::camera::OrbitCamera;
use crate::scene::{Scene, ViewMesh};
use crate::theme;
use crate::viewport::Viewport;

/// Longest side of the live preview, in pixels.
const PREVIEW_MAX: f32 = 1280.0;

pub enum PhotoEvent {
    Info(String),
    Error(String),
}

type MapLoad = (PathBuf, anyhow::Result<ViewMesh>);

#[derive(Clone, PartialEq)]
struct PreviewKey {
    settings: PhotoSettings,
    camera: OrbitCamera,
    scene: (u64, u64),
    size: [u32; 2],
}

pub struct PhotoPanel {
    pub settings: PhotoSettings,
    active: bool,
    /// The viewport's own lens and auto-framing, given back on exit.
    saved_view: Option<(f32, bool)>,
    /// Scene revision the photo camera was last framed for.
    framed: Option<u64>,
    renderer: Option<PhotoRenderer>,
    preview: Option<egui::TextureHandle>,
    preview_key: Option<PreviewKey>,
    preview_error: Option<String>,
    map: Option<(PathBuf, Arc<ViewMesh>)>,
    map_rx: Option<mpsc::Receiver<MapLoad>>,
    placed: Option<MapBackdrop>,
    map_starts: usize,
    map_edit: String,
    bg_edit: String,
    output: String,
    recipe: String,
}

impl Default for PhotoPanel {
    fn default() -> Self {
        PhotoPanel {
            settings: PhotoSettings::default(),
            active: false,
            saved_view: None,
            framed: None,
            renderer: None,
            preview: None,
            preview_key: None,
            preview_error: None,
            map: None,
            map_rx: None,
            placed: None,
            map_starts: 0,
            map_edit: String::new(),
            bg_edit: String::new(),
            output: crate::prefs::save_dir()
                .join("renders")
                .join("showcase.png")
                .display()
                .to_string(),
            recipe: crate::prefs::save_dir()
                .join("renders")
                .join("showcase.json")
                .display()
                .to_string(),
        }
    }
}

/// The player's current frame as a recipe pose.
pub fn current_pose(scene: &Scene, player: &AnimPlayer) -> PoseChoice {
    let name = scene
        .models()
        .first()
        .and_then(|m| m.mesh.skin.clone())
        .and_then(|skin| {
            player
                .current
                .and_then(|i| skin.animations.get(i).map(|a| a.name.clone()))
        });
    PoseChoice {
        animation: name,
        time: player.time,
        frame: None,
    }
}

fn unique_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "render".into());
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "png".into());
    (2..)
        .map(|n| path.with_file_name(format!("{stem}-{n}.{ext}")))
        .find(|p| !p.exists())
        .expect("some free name")
}

impl PhotoPanel {
    pub fn is_active(&self) -> bool {
        self.active
    }

    /// Enter or leave photo mode. The viewport takes the photo lens while
    /// active and gets its own back afterwards.
    pub fn set_active(&mut self, active: bool, viewport: &mut Viewport) {
        if active == self.active {
            return;
        }
        self.active = active;
        if active {
            self.saved_view = Some((viewport.camera.fov_y, viewport.keep_camera));
            // Photo mode frames shots itself (see `sync`).
            viewport.keep_camera = true;
            self.framed = None;
            set_fov(
                &mut viewport.camera,
                focal_to_fov(self.settings.camera.focal_mm),
            );
        } else if let Some((fov, keep)) = self.saved_view.take() {
            set_fov(&mut viewport.camera, fov);
            viewport.keep_camera = keep;
        }
    }

    fn frame_shot(&self, scene: &Scene, viewport: &mut Viewport) {
        let aspect = self.settings.width as f32 / self.settings.height.max(1) as f32;
        let shot = CameraShot {
            exact: None,
            ..self.settings.camera.clone()
        };
        viewport.camera = shot_camera(scene, &shot, aspect);
    }

    /// A dropped picture becomes the background (.hdr/.exr as an HDRI).
    pub fn set_background_file(&mut self, path: &Path) {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        self.bg_edit = path.display().to_string();
        self.settings.background = if matches!(ext.as_str(), "hdr" | "exr") {
            Background::Hdri {
                path: path.to_path_buf(),
                rotation: 0.0,
                exposure: 0.0,
                light_from_hdri: true,
            }
        } else {
            Background::Image {
                path: path.to_path_buf(),
                blur: 0.0,
            }
        };
    }

    /// Per frame, after animation ticks: finish map loads, keep the map
    /// backdrop in the scene while photo mode is on, and frame the shot when
    /// the subject changes.
    pub fn sync(
        &mut self,
        scene: &mut Scene,
        player: &mut AnimPlayer,
        viewport: &mut Viewport,
    ) -> Vec<PhotoEvent> {
        let mut events = Vec::new();
        if let Some(rx) = &self.map_rx {
            if let Ok((path, result)) = rx.try_recv() {
                self.map_rx = None;
                match result {
                    Ok(mesh) => {
                        events.push(PhotoEvent::Info(format!(
                            "Photo backdrop {}: {} triangles, {} player starts",
                            mesh.name,
                            mesh.triangle_count(),
                            mesh.spawns.len()
                        )));
                        self.map = Some((path, Arc::new(mesh)));
                        self.placed = None;
                    }
                    Err(e) => {
                        events.push(PhotoEvent::Error(format!("Photo backdrop: {e:#}")));
                        self.settings.map = None;
                    }
                }
            }
        }
        let want = self
            .settings
            .map
            .clone()
            .filter(|_| self.active)
            .and_then(|m| {
                let (path, mesh) = self.map.as_ref()?;
                (*path == m.path).then(|| (m, mesh.clone()))
            });
        let has_backdrop = scene.models().iter().any(|m| m.backdrop);
        match want {
            Some((m, mesh)) if !has_backdrop || self.placed.as_ref() != Some(&m) => {
                if !scene.models().is_empty() {
                    self.map_starts = place_on_map(scene, mesh, &m);
                    player.adopt_scene(scene);
                    self.placed = Some(m);
                }
            }
            None if has_backdrop => {
                clear_backdrop(scene);
                player.adopt_scene(scene);
                self.placed = None;
            }
            _ => {}
        }
        if self.active && !scene.models().is_empty() {
            match self.framed {
                // Entering photo mode keeps the user's framing.
                None => self.framed = Some(scene.revision()),
                Some(r) if r != scene.revision() => {
                    self.frame_shot(scene, viewport);
                    self.framed = Some(scene.revision());
                }
                _ => {}
            }
        }
        events
    }

    fn load_map(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.settings.map = Some(MapBackdrop {
            path: path.clone(),
            ..Default::default()
        });
        if self.map.as_ref().is_some_and(|(p, _)| *p == path) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.map_rx = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = crate::loaders::load(&path, None);
            let _ = tx.send((path, result));
            ctx.request_repaint();
        });
    }

    fn renderer(&mut self, state: &eframe::egui_wgpu::RenderState) -> &mut PhotoRenderer {
        self.renderer
            .get_or_insert_with(|| PhotoRenderer::new(&state.device, &state.queue))
    }

    /// Paint the live preview over the viewport rect.
    pub fn preview_ui(
        &mut self,
        ui: &egui::Ui,
        frame: &eframe::Frame,
        rect: egui::Rect,
        scene: &Scene,
        camera: &OrbitCamera,
    ) {
        let Some(state) = frame.wgpu_render_state() else {
            return;
        };
        if scene.models().is_empty() {
            return;
        }
        let aspect = self.settings.width as f32 / self.settings.height.max(1) as f32;
        let room = rect.shrink(16.0);
        let fit = if room.width() / room.height() > aspect {
            egui::vec2(room.height() * aspect, room.height())
        } else {
            egui::vec2(room.width(), room.width() / aspect)
        };
        let shown = egui::Rect::from_center_size(room.center(), fit);
        let ppp = ui.ctx().pixels_per_point();
        let scale = (PREVIEW_MAX / (fit.x.max(fit.y) * ppp)).min(1.0) * ppp;
        let size = [
            (fit.x * scale).round().max(16.0) as u32,
            (fit.y * scale).round().max(16.0) as u32,
        ];
        let key = PreviewKey {
            settings: self.settings.clone(),
            camera: *camera,
            scene: (scene.revision(), scene.pose_revision()),
            size,
        };
        if self.preview_key.as_ref() != Some(&key) {
            let settings = self.settings.clone();
            let result = self.renderer(state).render(
                &state.device,
                &state.queue,
                scene,
                &settings,
                camera,
                size,
                1,
            );
            match result {
                Ok(img) => {
                    let color = egui::ColorImage::from_rgba_unmultiplied(
                        [img.width() as usize, img.height() as usize],
                        img.as_raw(),
                    );
                    match &mut self.preview {
                        Some(tex) => tex.set(color, egui::TextureOptions::LINEAR),
                        None => {
                            self.preview = Some(ui.ctx().load_texture(
                                "photo-preview",
                                color,
                                egui::TextureOptions::LINEAR,
                            ))
                        }
                    }
                    self.preview_error = None;
                }
                Err(e) => self.preview_error = Some(format!("{e:#}")),
            }
            self.preview_key = Some(key);
        }

        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(200));
        if matches!(self.settings.background, Background::Transparent) {
            checkerboard(&painter, shown);
        }
        if let Some(tex) = &self.preview {
            painter.image(
                tex.id(),
                shown,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
        painter.rect_stroke(
            shown,
            0.0,
            egui::Stroke::new(1.0, theme::bg_hover()),
            egui::StrokeKind::Outside,
        );
        let label = match &self.preview_error {
            Some(e) => RichText::new(format!("⚠ {e}")).color(theme::error()),
            None => RichText::new(format!(
                "📷 Photo preview · {}×{} · drag to orbit, wheel to zoom",
                self.settings.width, self.settings.height
            ))
            .color(theme::text_dim()),
        };
        painter.text(
            rect.left_top() + egui::vec2(10.0, 8.0),
            egui::Align2::LEFT_TOP,
            label.text(),
            egui::FontId::proportional(11.5),
            if self.preview_error.is_some() {
                theme::error()
            } else {
                theme::text_dim()
            },
        );
    }

    /// Render at full size and write the PNG plus its recipe.
    fn export(
        &mut self,
        frame: &eframe::Frame,
        scene: &Scene,
        camera: &OrbitCamera,
        pose: PoseChoice,
    ) -> anyhow::Result<PathBuf> {
        let state = frame
            .wgpu_render_state()
            .ok_or_else(|| anyhow::anyhow!("no GPU renderer"))?;
        let mut settings = self.settings.clone();
        settings.camera.exact = Some(camera.into());
        settings.pose = pose;
        let image = self.renderer(state).render(
            &state.device,
            &state.queue,
            scene,
            &settings,
            camera,
            [settings.width, settings.height],
            settings.supersample,
        )?;
        let path = unique_path(Path::new(self.output.trim()));
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        image.save(&path)?;
        settings.save(&path.with_extension("json"))?;
        Ok(path)
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        scene: &mut Scene,
        viewport: &mut Viewport,
        player: &AnimPlayer,
    ) -> Vec<PhotoEvent> {
        self.settings_ui(ui, scene, viewport, player);
        ui.add_space(6.0);
        ui.separator();
        self.actions_ui(ui, frame, scene, viewport, player)
    }

    /// The look, output, camera, pose, background, lighting and effects
    /// controls: everything but the buttons that act on them.
    pub fn settings_ui(
        &mut self,
        ui: &mut egui::Ui,
        scene: &Scene,
        viewport: &mut Viewport,
        player: &AnimPlayer,
    ) {
        let ctx = ui.ctx().clone();
        ui.label(
            RichText::new(
                "Frame your shot in the viewport, pick a look, then render. \
                 Pause the animation bar on the pose you want.",
            )
            .size(11.0)
            .color(theme::text_dim()),
        );
        ui.add_space(4.0);

        // Quick looks.
        ui.horizontal_wrapped(|ui| {
            for style in STYLES {
                let label = format!("{}{}", style[..1].to_uppercase(), &style[1..]);
                if ui.button(label).clicked() {
                    let _ = self.settings.apply_style(style);
                }
            }
        });
        ui.add_space(4.0);

        let s = &mut self.settings;
        egui::CollapsingHeader::new("📐 Output")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (label, w, h) in [
                        ("1080p", 1920, 1080),
                        ("1440p", 2560, 1440),
                        ("4K", 3840, 2160),
                        ("Square", 2048, 2048),
                        ("4:5", 1080, 1350),
                        ("Story", 1080, 1920),
                        ("Banner", 3000, 1000),
                    ] {
                        if ui
                            .selectable_label(s.width == w && s.height == h, label)
                            .clicked()
                        {
                            s.width = w;
                            s.height = h;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut s.width)
                            .range(16..=16384)
                            .suffix(" px"),
                    );
                    ui.label("×");
                    ui.add(
                        egui::DragValue::new(&mut s.height)
                            .range(16..=16384)
                            .suffix(" px"),
                    );
                    egui::ComboBox::from_id_salt("photo_ss")
                        .selected_text(format!("{}× AA", s.supersample))
                        .width(64.0)
                        .show_ui(ui, |ui| {
                            for n in 1..=4 {
                                ui.selectable_value(&mut s.supersample, n, format!("{n}×"));
                            }
                        });
                });
            });

        let mut shot_clicked = false;
        egui::CollapsingHeader::new("🎥 Camera")
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for shot in Shot::ALL {
                        if ui.button(shot.label()).clicked() {
                            s.camera.shot = shot;
                            shot_clicked = true;
                        }
                    }
                });
                let before = s.camera.focal_mm;
                ui.add(
                    egui::Slider::new(&mut s.camera.focal_mm, 14.0..=200.0)
                        .logarithmic(true)
                        .suffix(" mm")
                        .text("Lens"),
                );
                if s.camera.focal_mm != before {
                    set_fov(&mut viewport.camera, focal_to_fov(s.camera.focal_mm));
                }
            });

        if shot_clicked {
            self.frame_shot(scene, viewport);
        }
        let s = &mut self.settings;
        egui::CollapsingHeader::new("🏃 Pose")
            .default_open(false)
            .show(ui, |ui| {
                let pose = current_pose(scene, player);
                let text = match &pose.animation {
                    Some(a) => format!("{a} at {:.2}s", pose.time),
                    None => "Bind pose".into(),
                };
                ui.label(RichText::new(text).color(theme::text_bright()));
                ui.label(
                    RichText::new("Use the animation bar under the viewport: pick, pause, scrub.")
                        .size(10.5)
                        .color(theme::text_dim()),
                );
            });

        egui::CollapsingHeader::new("🖼 Background")
            .default_open(true)
            .show(ui, |ui| {
                let current = s.background.kind_label();
                egui::ComboBox::from_id_salt("photo_bg")
                    .selected_text(current)
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        let path = PathBuf::from(self.bg_edit.trim());
                        let options = [
                            Background::Radial {
                                center: Rgb::hex(0x3a4a60),
                                edge: Rgb::hex(0x0b0d12),
                            },
                            Background::Gradient {
                                top: Rgb::hex(0x2b1d4a),
                                bottom: Rgb::hex(0xf08a4b),
                            },
                            Background::Solid {
                                color: Rgb::hex(0x202428),
                            },
                            Background::Image {
                                path: path.clone(),
                                blur: 0.0,
                            },
                            Background::Hdri {
                                path,
                                rotation: 0.0,
                                exposure: 0.0,
                                light_from_hdri: true,
                            },
                            Background::Transparent,
                        ];
                        for option in options {
                            let label = option.kind_label();
                            if ui.selectable_label(current == label, label).clicked()
                                && current != label
                            {
                                s.background = option;
                            }
                        }
                    });
                match &mut s.background {
                    Background::Solid { color } => color_row(ui, "Colour", color),
                    Background::Gradient { top, bottom } => {
                        color_row(ui, "Top", top);
                        color_row(ui, "Bottom", bottom);
                    }
                    Background::Radial { center, edge } => {
                        color_row(ui, "Centre", center);
                        color_row(ui, "Edge", edge);
                    }
                    Background::Image { path, blur } => {
                        path_row(
                            ui,
                            &mut self.bg_edit,
                            path,
                            "Picture file (or drop one here)",
                        );
                        ui.add(egui::Slider::new(blur, 0.0..=40.0).text("Blur"));
                    }
                    Background::Hdri {
                        path,
                        rotation,
                        exposure,
                        light_from_hdri,
                    } => {
                        path_row(ui, &mut self.bg_edit, path, "Panorama .hdr / .exr / .jpg");
                        ui.add(
                            egui::Slider::new(rotation, -180.0..=180.0)
                                .suffix("°")
                                .text("Turn"),
                        );
                        ui.add(egui::Slider::new(exposure, -4.0..=4.0).text("Exposure"));
                        ui.checkbox(light_from_hdri, "Light the subject from it");
                    }
                    Background::Transparent => {
                        ui.label(
                            RichText::new("PNG keeps an alpha channel")
                                .size(10.5)
                                .color(theme::text_dim()),
                        );
                    }
                }
            });

        egui::CollapsingHeader::new("🗺 Map backdrop")
            .default_open(false)
            .show(ui, |ui| {
                ui.label(
                    RichText::new("Stand your character in a level (UT99 .unr) at a player start.")
                        .size(10.5)
                        .color(theme::text_dim()),
                );
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut self.map_edit)
                            .hint_text("Map file")
                            .desired_width(ui.available_width() - 70.0),
                    );
                    if ui.button("Load").clicked() && !self.map_edit.trim().is_empty() {
                        let path = PathBuf::from(self.map_edit.trim());
                        self.load_map(&ctx, path);
                    }
                });
                if self.map_rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading map…");
                    });
                }
                let starts = self.map_starts;
                if let Some(m) = self.settings.map.as_mut() {
                    ui.horizontal(|ui| {
                        ui.label(format!("Player start ({} found)", starts));
                        ui.add(egui::DragValue::new(&mut m.spawn).range(0..=starts.max(1) - 1));
                        if ui.small_button("Next").clicked() {
                            m.spawn = (m.spawn + 1) % starts.max(1);
                        }
                    });
                    ui.add(
                        egui::Slider::new(&mut m.turn, -180.0..=180.0)
                            .suffix("°")
                            .text("Turn"),
                    );
                    ui.horizontal(|ui| {
                        ui.label("Nudge");
                        for v in m.offset.iter_mut() {
                            ui.add(egui::DragValue::new(v).speed(1.0));
                        }
                    });
                    if ui.button("✖ Remove map").clicked() {
                        self.settings.map = None;
                    }
                }
            });

        let s = &mut self.settings;
        egui::CollapsingHeader::new("💡 Lighting")
            .default_open(true)
            .show(ui, |ui| {
                egui::ComboBox::from_id_salt("photo_light")
                    .selected_text(s.light.label())
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        for p in LightPreset::ALL {
                            ui.selectable_value(&mut s.light, p, p.label());
                        }
                    });
                ui.add(
                    egui::Slider::new(&mut s.light_angle, -180.0..=180.0)
                        .suffix("°")
                        .text("Key angle"),
                );
            });

        egui::CollapsingHeader::new("✨ Effects")
            .default_open(true)
            .show(ui, |ui| {
                let fx = &mut s.post;
                egui::ComboBox::from_id_salt("photo_look")
                    .selected_text(fx.look.label())
                    .width(160.0)
                    .show_ui(ui, |ui| {
                        for l in Look::ALL {
                            ui.selectable_value(&mut fx.look, l, l.label());
                        }
                    });
                ui.add(egui::Slider::new(&mut fx.bloom, 0.0..=1.5).text("Bloom"));
                ui.add(egui::Slider::new(&mut fx.outline, 0.0..=16.0).text("Outline"));
                if fx.outline > 0.0 {
                    color_row(ui, "Outline colour", &mut fx.outline_color);
                }
                ui.add(egui::Slider::new(&mut fx.vignette, 0.0..=1.0).text("Vignette"));
                ui.add(egui::Slider::new(&mut fx.ground_shadow, 0.0..=1.0).text("Floor shadow"));
                ui.add(egui::Slider::new(&mut fx.exposure, -2.0..=2.0).text("Exposure"));
                ui.add(egui::Slider::new(&mut fx.contrast, 0.5..=1.8).text("Contrast"));
                ui.add(egui::Slider::new(&mut fx.saturation, 0.0..=2.0).text("Saturation"));
                ui.add(egui::Slider::new(&mut fx.grain, 0.0..=1.0).text("Grain"));
            });

        egui::CollapsingHeader::new(format!("🔤 Text & logos ({})", s.overlays.len()))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("➕ Title").clicked() {
                        let name = scene
                            .models()
                            .first()
                            .map(|m| m.mesh.name.clone())
                            .unwrap_or_else(|| "Title".into());
                        s.overlays.push(Overlay::Text {
                            text: name,
                            anchor: Anchor::BottomLeft,
                            size: 0.07,
                            color: Rgb::hex(0xffffff),
                            shadow: true,
                            font: None,
                        });
                    }
                    if ui.button("➕ Logo").clicked() {
                        s.overlays.push(Overlay::Logo {
                            path: PathBuf::new(),
                            anchor: Anchor::TopRight,
                            size: 0.12,
                            opacity: 1.0,
                        });
                    }
                });
                let mut remove = None;
                for (i, overlay) in s.overlays.iter_mut().enumerate() {
                    ui.push_id(i, |ui| {
                        ui.separator();
                        match overlay {
                            Overlay::Text {
                                text,
                                anchor,
                                size,
                                color,
                                shadow,
                                ..
                            } => {
                                ui.add(
                                    egui::TextEdit::multiline(text)
                                        .desired_rows(1)
                                        .desired_width(f32::INFINITY),
                                );
                                ui.horizontal(|ui| {
                                    anchor_combo(ui, anchor);
                                    ui.color_edit_button_rgb(&mut color.0);
                                    ui.checkbox(shadow, "Shadow");
                                });
                                ui.add(egui::Slider::new(size, 0.01..=0.3).text("Size"));
                            }
                            Overlay::Logo {
                                path,
                                anchor,
                                size,
                                opacity,
                            } => {
                                let mut edit = path.display().to_string();
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut edit)
                                            .hint_text("Logo image (.png)")
                                            .desired_width(f32::INFINITY),
                                    )
                                    .changed()
                                {
                                    *path = PathBuf::from(edit.trim());
                                }
                                ui.horizontal(|ui| anchor_combo(ui, anchor));
                                ui.add(egui::Slider::new(size, 0.02..=0.5).text("Size"));
                                ui.add(egui::Slider::new(opacity, 0.0..=1.0).text("Opacity"));
                            }
                        }
                        if ui.small_button("✖ Remove").clicked() {
                            remove = Some(i);
                        }
                    });
                }
                if let Some(i) = remove {
                    s.overlays.remove(i);
                }
            });
    }

    /// Where to save, the Render button and the recipe row. Apart from
    /// [`Self::settings_ui`] so a host can keep them on screen while the
    /// settings scroll.
    pub fn actions_ui(
        &mut self,
        ui: &mut egui::Ui,
        frame: &eframe::Frame,
        scene: &Scene,
        viewport: &mut Viewport,
        player: &AnimPlayer,
    ) -> Vec<PhotoEvent> {
        let mut events = Vec::new();
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.label("Save to");
            ui.add(egui::TextEdit::singleline(&mut self.output).desired_width(f32::INFINITY));
        });
        let can = !scene.models().is_empty();
        if ui
            .add_enabled(
                can,
                egui::Button::new(
                    RichText::new(format!(
                        "📸 Render {}×{} PNG",
                        self.settings.width, self.settings.height
                    ))
                    .strong(),
                )
                .min_size(egui::vec2(ui.available_width(), 30.0)),
            )
            .clicked()
        {
            let pose = current_pose(scene, player);
            match self.export(frame, scene, &viewport.camera, pose) {
                Ok(path) => events.push(PhotoEvent::Info(format!(
                    "Rendered {} (recipe beside it: {})",
                    path.display(),
                    path.with_extension("json").display()
                ))),
                Err(e) => events.push(PhotoEvent::Error(format!("Render failed: {e:#}"))),
            }
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.recipe)
                    .desired_width(ui.available_width() - 120.0)
                    .hint_text("recipe.json"),
            );
            if ui
                .button("Save")
                .on_hover_text("Save these settings")
                .clicked()
            {
                let mut settings = self.settings.clone();
                settings.camera.exact = Some((&viewport.camera).into());
                settings.pose = current_pose(scene, player);
                match settings.save(Path::new(self.recipe.trim())) {
                    Ok(()) => events.push(PhotoEvent::Info(format!(
                        "Saved render recipe {} (use with: unrealizer render <asset> --recipe …)",
                        self.recipe.trim()
                    ))),
                    Err(e) => events.push(PhotoEvent::Error(format!("{e:#}"))),
                }
            }
            if ui.button("Load").clicked() {
                match PhotoSettings::load(Path::new(self.recipe.trim())) {
                    Ok(loaded) => {
                        if let Some(exact) = loaded.camera.exact {
                            viewport.camera = exact.into();
                        }
                        if let Some(m) = &loaded.map {
                            self.map_edit = m.path.display().to_string();
                            let path = m.path.clone();
                            self.load_map(&ctx, path);
                        }
                        self.settings = loaded;
                        events.push(PhotoEvent::Info(format!("Loaded {}", self.recipe.trim())));
                    }
                    Err(e) => events.push(PhotoEvent::Error(format!("{e:#}"))),
                }
            }
        });
        events
    }
}

/// Change the lens but keep the subject the same size on screen.
fn set_fov(cam: &mut OrbitCamera, fov: f32) {
    let ratio = (cam.fov_y * 0.5).tan() / (fov * 0.5).tan();
    cam.distance = (cam.distance * ratio).max(1.0);
    cam.fov_y = fov;
}

fn color_row(ui: &mut egui::Ui, label: &str, color: &mut Rgb) {
    ui.horizontal(|ui| {
        ui.color_edit_button_rgb(&mut color.0);
        ui.label(label);
    });
}

fn path_row(ui: &mut egui::Ui, edit: &mut String, path: &mut PathBuf, hint: &str) {
    if edit.is_empty() && !path.as_os_str().is_empty() {
        *edit = path.display().to_string();
    }
    if ui
        .add(
            egui::TextEdit::singleline(edit)
                .hint_text(hint)
                .desired_width(f32::INFINITY),
        )
        .changed()
    {
        *path = PathBuf::from(edit.trim());
    }
}

fn anchor_combo(ui: &mut egui::Ui, anchor: &mut Anchor) {
    egui::ComboBox::from_id_salt("anchor")
        .selected_text(anchor.label())
        .width(110.0)
        .show_ui(ui, |ui| {
            for a in Anchor::ALL {
                ui.selectable_value(anchor, a, a.label());
            }
        });
}

fn checkerboard(painter: &egui::Painter, rect: egui::Rect) {
    let cell = 12.0;
    painter.rect_filled(rect, 0.0, Color32::from_gray(90));
    let (cols, rows) = (
        (rect.width() / cell).ceil() as i32,
        (rect.height() / cell).ceil() as i32,
    );
    for y in 0..rows {
        for x in (y % 2..cols).step_by(2) {
            let min = rect.min + egui::vec2(x as f32 * cell, y as f32 * cell);
            let r = egui::Rect::from_min_size(min, egui::vec2(cell, cell)).intersect(rect);
            painter.rect_filled(r, 0.0, Color32::from_gray(120));
        }
    }
}
