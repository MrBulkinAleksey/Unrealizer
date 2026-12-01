//! Dark editor theme modelled on the Unreal Engine 5 editor: near-black
//! panels, flat grey widgets, blue selection, small corner radii.

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Theme};

pub const BG_DEEP: Color32 = Color32::from_rgb(0x0F, 0x0F, 0x0F);
pub const BG_PANEL: Color32 = Color32::from_rgb(0x1A, 0x1A, 0x1A);
pub const BG_HEADER: Color32 = Color32::from_rgb(0x24, 0x24, 0x24);
pub const BG_WIDGET: Color32 = Color32::from_rgb(0x2E, 0x2E, 0x2E);
pub const BG_HOVER: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x3A);
pub const BORDER: Color32 = Color32::from_rgb(0x08, 0x08, 0x08);
pub const TEXT: Color32 = Color32::from_rgb(0xC0, 0xC0, 0xC0);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x80, 0x80, 0x80);
pub const TEXT_BRIGHT: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
/// UE5 selection blue.
pub const ACCENT: Color32 = Color32::from_rgb(0x00, 0x70, 0xE0);
/// UE5 highlight orange (active tool, play button).
pub const ACCENT_WARM: Color32 = Color32::from_rgb(0xFF, 0xA6, 0x00);
pub const OK: Color32 = Color32::from_rgb(0x6C, 0xC2, 0x4A);
pub const WARN: Color32 = Color32::from_rgb(0xE8, 0xB8, 0x3A);
pub const ERROR: Color32 = Color32::from_rgb(0xE5, 0x4B, 0x4B);

/// Badge colour per game family in the content browser.
pub fn family_color(family: &str) -> Color32 {
    match family {
        "UT99" => Color32::from_rgb(0xB8, 0x86, 0x2E),
        "UT2004 / UC2" => Color32::from_rgb(0x3E, 0x8E, 0xD0),
        "UT3" => Color32::from_rgb(0xC0, 0x45, 0x3C),
        "UE4 / UE5" => Color32::from_rgb(0x8A, 0x63, 0xD2),
        "Converted" => Color32::from_rgb(0x4C, 0xA6, 0x6B),
        _ => TEXT_DIM,
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.style_mut_of(Theme::Dark, |style| {
        let r2 = CornerRadius::same(2);
        let r4 = CornerRadius::same(4);
        let v = &mut style.visuals;
        v.dark_mode = true;
        v.override_text_color = None;
        v.panel_fill = BG_PANEL;
        v.window_fill = BG_PANEL;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = r4;
        v.menu_corner_radius = r4;
        v.extreme_bg_color = BG_DEEP;
        v.faint_bg_color = Color32::from_rgb(0x1F, 0x1F, 0x1F);
        v.code_bg_color = BG_DEEP;
        v.text_edit_bg_color = Some(BG_DEEP);
        v.hyperlink_color = ACCENT;
        v.warn_fg_color = WARN;
        v.error_fg_color = ERROR;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0, TEXT_BRIGHT);
        v.striped = true;
        v.indent_has_left_vline = false;

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = BG_PANEL;
        w.noninteractive.weak_bg_fill = BG_PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = r2;

        w.inactive.bg_fill = BG_WIDGET;
        w.inactive.weak_bg_fill = BG_WIDGET;
        w.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        w.inactive.fg_stroke = Stroke::new(1.0, TEXT);
        w.inactive.corner_radius = r2;

        w.hovered.bg_fill = BG_HOVER;
        w.hovered.weak_bg_fill = BG_HOVER;
        w.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x50, 0x50, 0x50));
        w.hovered.fg_stroke = Stroke::new(1.0, TEXT_BRIGHT);
        w.hovered.corner_radius = r2;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = ACCENT;
        w.active.weak_bg_fill = ACCENT;
        w.active.bg_stroke = Stroke::new(1.0, ACCENT);
        w.active.fg_stroke = Stroke::new(1.0, TEXT_BRIGHT);
        w.active.corner_radius = r2;
        w.active.expansion = 0.0;

        w.open.bg_fill = BG_HOVER;
        w.open.weak_bg_fill = BG_HOVER;
        w.open.fg_stroke = Stroke::new(1.0, TEXT_BRIGHT);
        w.open.corner_radius = r2;

        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(6.0, 4.0);
        s.button_padding = egui::vec2(8.0, 3.0);
        s.window_margin = Margin::same(8);
        s.menu_margin = Margin::same(4);
        s.indent = 14.0;
        s.interact_size.y = 22.0;
    });
}

/// Frame for a panel title strip ("Content Browser", "Details", ...).
pub fn header_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_HEADER)
        .inner_margin(Margin::symmetric(8, 5))
}

/// Frame for panel bodies.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_PANEL)
        .inner_margin(Margin::same(0))
        .stroke(Stroke::new(1.0, BORDER))
}

/// Draw a panel title strip with an optional icon glyph.
pub fn panel_header(ui: &mut egui::Ui, icon: &str, title: &str) {
    header_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(icon).color(ACCENT_WARM));
            ui.label(egui::RichText::new(title).color(TEXT_BRIGHT).strong());
        });
    });
}

/// A small coloured pill, used for game-family and asset-kind tags.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.25))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.8)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(5, 0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(10.5).color(color));
        })
        .response
}
