//! The 3D viewport widget: camera input, toolbar, axis gizmo.
//!
//! Self-contained so other tools (the character part mixer) can embed a
//! viewport over their own [`Scene`].

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Sense, Stroke, Vec2};
use glam::Vec3;

use crate::camera::{unreal_to_render, OrbitCamera};
use crate::prefs::{LookUpdate, ViewerPrefs};
use crate::render::{
    is_light_background, BackdropPreset, RenderOptions, ViewMode, ViewportRenderer,
};
use crate::scene::Scene;
use crate::theme;

#[derive(Default)]
pub struct Viewport {
    pub camera: OrbitCamera,
    pub options: RenderOptions,
    /// Leave the camera alone when the scene changes (editors that move parts
    /// around set this; the asset browser re-frames each new asset).
    pub keep_camera: bool,
    renderer: Option<ViewportRenderer>,
    framed_revision: Option<u64>,
}

impl Viewport {
    /// Frame the scene (UE "F").
    pub fn frame_scene(&mut self, scene: &Scene) {
        if let Some((lo, hi)) = scene.bounds() {
            self.camera.frame(lo, hi);
        }
    }

    /// Toolbar strip shown above the viewport, UE-style.
    pub fn toolbar(&mut self, ui: &mut egui::Ui, scene: &Scene) {
        let _ = self.toolbar_with_prefs(ui, scene, None);
    }

    /// Toolbar strip with optional saved look/lighting controls; returns
    /// [`LookUpdate`] indicating whether options changed or should flush to disk.
    pub fn toolbar_with_prefs(
        &mut self,
        ui: &mut egui::Ui,
        scene: &Scene,
        mut prefs: Option<&mut ViewerPrefs>,
    ) -> LookUpdate {
        let mut out = LookUpdate::default();
        ui.horizontal_wrapped(|ui| {
            let prev_mode = self.options.mode;
            egui::ComboBox::from_id_salt("view_mode")
                .selected_text(format!("💡 {}", self.options.mode.label()))
                .width(135.0)
                .show_ui(ui, |ui| {
                    for mode in ViewMode::ALL {
                        ui.selectable_value(&mut self.options.mode, mode, mode.label());
                    }
                });
            if self.options.mode != prev_mode {
                if let Some(p) = &mut prefs {
                    p.view_mode = self.options.mode;
                }
                out.changed = true;
                out.commit = true;
            }

            if let Some(p) = &mut prefs {
                ui.separator();
                let prev_bg = p.backdrop;
                egui::ComboBox::from_id_salt("backdrop_preset")
                    .selected_text(format!("🖼 {}", p.backdrop.label()))
                    .width(145.0)
                    .show_ui(ui, |ui| {
                        for preset in BackdropPreset::ALL {
                            ui.selectable_value(&mut p.backdrop, preset, preset.label());
                        }
                    });
                if p.backdrop != prev_bg {
                    out.changed = true;
                    out.commit = true;
                }

                ui.menu_button(format!("☀ {:.0}%", p.exposure * 100.0), |ui| {
                    ui.set_min_width(220.0);
                    let sub = p.draw_look_controls(ui, p.theme);
                    out.changed |= sub.changed;
                    out.commit |= sub.commit;
                });
            }

            ui.separator();
            if ui
                .toggle_value(&mut self.options.show_grid, "⊞ Grid")
                .changed()
            {
                if let Some(p) = &mut prefs {
                    p.show_grid = self.options.show_grid;
                }
                out.changed = true;
                out.commit = true;
            }
            if ui
                .toggle_value(&mut self.options.show_bones, "💀 Skeleton")
                .changed()
            {
                if let Some(p) = &mut prefs {
                    p.show_bones = self.options.show_bones;
                }
                out.changed = true;
                out.commit = true;
            }
            ui.separator();
            if ui
                .button("⛶ Frame")
                .on_hover_text("Frame the asset (F)")
                .clicked()
            {
                self.frame_scene(scene);
            }
            if ui.button("⟲ Reset").on_hover_text("Reset camera").clicked() {
                self.camera = OrbitCamera::default();
                self.frame_scene(scene);
            }
        });
        out
    }

    /// Draw the viewport filling the available space.
    pub fn ui(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame, scene: &Scene) {
        let rect = ui.available_rect_before_wrap();
        let response = ui.allocate_rect(rect, Sense::click_and_drag());

        // Auto-frame whenever new content arrives.
        if self.framed_revision != Some(scene.revision()) {
            let was_empty = self.framed_revision.is_none();
            self.framed_revision = Some(scene.revision());
            if (was_empty || !self.keep_camera) && !scene.models().is_empty() {
                self.frame_scene(scene);
            }
        }
        self.handle_input(ui, &response, rect, scene);

        let ppp = ui.ctx().pixels_per_point();
        let size = [
            (rect.width() * ppp).round() as u32,
            (rect.height() * ppp).round() as u32,
        ];
        let painter = ui.painter_at(rect);
        match frame.wgpu_render_state() {
            Some(state) if size[0] > 0 && size[1] > 0 => {
                let renderer = self
                    .renderer
                    .get_or_insert_with(|| ViewportRenderer::new(&state.device, &state.queue));
                let tex = renderer.render(state, scene, &self.camera, &self.options, size);
                painter.image(
                    tex,
                    rect,
                    egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
            _ => {
                painter.rect_filled(rect, 0.0, theme::bg_deep());
            }
        }

        let overlay_ink = if is_light_background(self.options.background) {
            Color32::from_rgb(0x18, 0x1C, 0x24)
        } else {
            Color32::from_rgb(0xD8, 0xDF, 0xEB)
        };
        if scene.models().is_empty() {
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Pick a mesh in the Content Browser, or drop a package / .gltf here",
                FontId::proportional(14.0),
                overlay_ink,
            );
        }
        self.draw_axis_gizmo(&painter, rect);
        painter.text(
            rect.right_bottom() + Vec2::new(-10.0, -8.0),
            Align2::RIGHT_BOTTOM,
            "LMB orbit · RMB/MMB pan · RMB+WASD fly · wheel zoom · F frame",
            FontId::proportional(11.0),
            overlay_ink,
        );
    }

    fn handle_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        rect: egui::Rect,
        scene: &Scene,
    ) {
        let delta = response.drag_delta();
        if response.dragged_by(egui::PointerButton::Primary) {
            self.camera.orbit(delta.x, delta.y);
        }
        if response.dragged_by(egui::PointerButton::Secondary)
            || response.dragged_by(egui::PointerButton::Middle)
        {
            self.camera.pan(delta.x, delta.y, rect.height());
        }
        if response.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll != 0.0 {
                self.camera.zoom(scroll);
            }
            if ui.input(|i| i.key_pressed(egui::Key::F)) {
                self.frame_scene(scene);
            }
        }
        // UE-style fly: hold RMB and use WASD / Q E.
        if response.is_pointer_button_down_on() && ui.input(|i| i.pointer.secondary_down()) {
            let (f, r, u, dt) = ui.input(|i| {
                let axis = |pos: egui::Key, neg: egui::Key| {
                    i.key_down(pos) as i32 as f32 - i.key_down(neg) as i32 as f32
                };
                (
                    axis(egui::Key::W, egui::Key::S),
                    axis(egui::Key::D, egui::Key::A),
                    axis(egui::Key::E, egui::Key::Q),
                    i.stable_dt.min(0.1),
                )
            });
            if f != 0.0 || r != 0.0 || u != 0.0 {
                self.camera.fly(f, r, u, dt);
                ui.ctx().request_repaint();
            }
        }
        if response.double_clicked() {
            self.frame_scene(scene);
        }
    }

    /// Bottom-left XYZ triad in Unreal colours.
    fn draw_axis_gizmo(&self, painter: &egui::Painter, rect: egui::Rect) {
        let eye = unreal_to_render().transform_point3(self.camera.eye());
        let target = unreal_to_render().transform_point3(self.camera.target);
        let view = glam::Mat4::look_at_rh(eye, target, Vec3::Z) * unreal_to_render();
        let origin = rect.left_bottom() + Vec2::new(34.0, -34.0);
        let mut axes = [
            (Vec3::X, "X", Color32::from_rgb(0xE0, 0x40, 0x3A)),
            (Vec3::Y, "Y", Color32::from_rgb(0x6C, 0xC2, 0x4A)),
            (Vec3::Z, "Z", Color32::from_rgb(0x3E, 0x8E, 0xE6)),
        ]
        .map(|(axis, label, color)| (view.transform_vector3(axis), label, color));
        // Draw back-to-front.
        axes.sort_by(|a, b| a.0.z.total_cmp(&b.0.z));
        for (dir, label, color) in axes {
            let tip = origin + Vec2::new(dir.x, -dir.y) * 22.0;
            painter.line_segment([origin, tip], Stroke::new(2.0, color));
            painter.text(
                tip + Vec2::new(dir.x, -dir.y) * 7.0,
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(11.0),
                color,
            );
        }
    }
}
