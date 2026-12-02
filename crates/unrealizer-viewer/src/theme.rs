//! Dynamic UI themes for the Unrealizer desktop viewer.
//!
//! Ships five curated palettes (`Slate`, `Light`, `WarmPaper`, `HighContrast`,
//! `UnrealDark`) so users can switch cleanly between bright, light, warm, or
//! classic dark interfaces without restarting.

use std::sync::atomic::{AtomicU8, Ordering};

use eframe::egui::{self, Color32, CornerRadius, Margin, Stroke, Theme, ThemePreference};
use serde::{Deserialize, Serialize};

use crate::render::BackdropPreset;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeKind {
    #[default]
    Slate,
    Light,
    WarmPaper,
    HighContrast,
    UnrealDark,
}

impl ThemeKind {
    pub const ALL: [ThemeKind; 5] = [
        ThemeKind::Slate,
        ThemeKind::Light,
        ThemeKind::WarmPaper,
        ThemeKind::HighContrast,
        ThemeKind::UnrealDark,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ThemeKind::Slate => "Studio Slate (Default)",
            ThemeKind::Light => "Studio Light",
            ThemeKind::WarmPaper => "Warm Paper",
            ThemeKind::HighContrast => "High Contrast",
            ThemeKind::UnrealDark => "Unreal Dark",
        }
    }

    pub fn default_backdrop(self) -> BackdropPreset {
        match self {
            ThemeKind::Slate | ThemeKind::HighContrast => BackdropPreset::StudioGrey,
            ThemeKind::Light => BackdropPreset::LightStudio,
            ThemeKind::WarmPaper => BackdropPreset::WarmStudio,
            ThemeKind::UnrealDark => BackdropPreset::Charcoal,
        }
    }

    fn index(self) -> u8 {
        match self {
            ThemeKind::Slate => 0,
            ThemeKind::Light => 1,
            ThemeKind::WarmPaper => 2,
            ThemeKind::HighContrast => 3,
            ThemeKind::UnrealDark => 4,
        }
    }

    fn from_index(v: u8) -> Self {
        match v {
            1 => ThemeKind::Light,
            2 => ThemeKind::WarmPaper,
            3 => ThemeKind::HighContrast,
            4 => ThemeKind::UnrealDark,
            _ => ThemeKind::Slate,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub dark_mode: bool,
    pub bg_deep: Color32,
    pub bg_panel: Color32,
    pub bg_header: Color32,
    pub bg_widget: Color32,
    pub bg_hover: Color32,
    pub bg_faint: Color32,
    pub border: Color32,
    pub hover_border: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_bright: Color32,
    pub accent: Color32,
    pub accent_warm: Color32,
    pub ok: Color32,
    pub warn: Color32,
    pub error: Color32,
    pub error_bg: Color32,
}

impl ThemeKind {
    pub const fn palette(self) -> Palette {
        match self {
            ThemeKind::Slate => Palette {
                dark_mode: true,
                bg_deep: Color32::from_rgb(0x22, 0x27, 0x30),
                bg_panel: Color32::from_rgb(0x2B, 0x31, 0x3C),
                bg_header: Color32::from_rgb(0x33, 0x3A, 0x47),
                bg_widget: Color32::from_rgb(0x3D, 0x45, 0x54),
                bg_hover: Color32::from_rgb(0x4A, 0x54, 0x66),
                bg_faint: Color32::from_rgb(0x30, 0x37, 0x44),
                border: Color32::from_rgb(0x19, 0x1D, 0x24),
                hover_border: Color32::from_rgb(0x64, 0x72, 0x8A),
                text: Color32::from_rgb(0xE4, 0xE9, 0xF2),
                text_dim: Color32::from_rgb(0xA3, 0xAE, 0xBF),
                text_bright: Color32::WHITE,
                accent: Color32::from_rgb(0x14, 0x66, 0xC2),
                accent_warm: Color32::from_rgb(0xFF, 0xB3, 0x38),
                ok: Color32::from_rgb(0x6C, 0xC2, 0x4A),
                warn: Color32::from_rgb(0xF0, 0xC2, 0x48),
                error: Color32::from_rgb(0xEE, 0x5A, 0x5A),
                error_bg: Color32::from_rgb(0x52, 0x1F, 0x24),
            },
            ThemeKind::Light => Palette {
                dark_mode: false,
                bg_deep: Color32::from_rgb(0xDD, 0xE2, 0xEA),
                bg_panel: Color32::from_rgb(0xED, 0xF0, 0xF5),
                bg_header: Color32::from_rgb(0xE2, 0xE7, 0xEF),
                bg_widget: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                bg_hover: Color32::from_rgb(0xD4, 0xDC, 0xE7),
                bg_faint: Color32::from_rgb(0xE6, 0xEA, 0xF1),
                border: Color32::from_rgb(0xBF, 0xC8, 0xD6),
                hover_border: Color32::from_rgb(0x7D, 0x8C, 0xA3),
                text: Color32::from_rgb(0x1F, 0x24, 0x2D),
                text_dim: Color32::from_rgb(0x54, 0x60, 0x70),
                text_bright: Color32::from_rgb(0x0B, 0x0E, 0x14),
                accent: Color32::from_rgb(0x00, 0x66, 0xCC),
                accent_warm: Color32::from_rgb(0xC9, 0x67, 0x00),
                ok: Color32::from_rgb(0x23, 0x7A, 0x2A),
                warn: Color32::from_rgb(0x9A, 0x67, 0x00),
                error: Color32::from_rgb(0xB8, 0x20, 0x20),
                error_bg: Color32::from_rgb(0xFB, 0xDF, 0xDF),
            },
            ThemeKind::WarmPaper => Palette {
                dark_mode: false,
                bg_deep: Color32::from_rgb(0xE3, 0xDD, 0xD2),
                bg_panel: Color32::from_rgb(0xF1, 0xEC, 0xE3),
                bg_header: Color32::from_rgb(0xE8, 0xE2, 0xD7),
                bg_widget: Color32::from_rgb(0xFA, 0xF7, 0xF2),
                bg_hover: Color32::from_rgb(0xDE, 0xD6, 0xC8),
                bg_faint: Color32::from_rgb(0xEA, 0xE4, 0xDA),
                border: Color32::from_rgb(0xC6, 0xBC, 0xAE),
                hover_border: Color32::from_rgb(0x8D, 0x80, 0x70),
                text: Color32::from_rgb(0x26, 0x21, 0x1C),
                text_dim: Color32::from_rgb(0x66, 0x5E, 0x54),
                text_bright: Color32::from_rgb(0x12, 0x0F, 0x0C),
                accent: Color32::from_rgb(0xB8, 0x5D, 0x19),
                accent_warm: Color32::from_rgb(0x9E, 0x4A, 0x08),
                ok: Color32::from_rgb(0x2B, 0x73, 0x35),
                warn: Color32::from_rgb(0x9E, 0x60, 0x05),
                error: Color32::from_rgb(0xAF, 0x22, 0x22),
                error_bg: Color32::from_rgb(0xF9, 0xDF, 0xDC),
            },
            ThemeKind::HighContrast => Palette {
                dark_mode: true,
                bg_deep: Color32::from_rgb(0x0E, 0x11, 0x17),
                bg_panel: Color32::from_rgb(0x16, 0x1B, 0x22),
                bg_header: Color32::from_rgb(0x21, 0x26, 0x2D),
                bg_widget: Color32::from_rgb(0x29, 0x30, 0x3A),
                bg_hover: Color32::from_rgb(0x38, 0x42, 0x52),
                bg_faint: Color32::from_rgb(0x1C, 0x21, 0x28),
                border: Color32::from_rgb(0x6E, 0x7A, 0x8A),
                hover_border: Color32::from_rgb(0x9E, 0xAC, 0xC0),
                text: Color32::from_rgb(0xF2, 0xF6, 0xFC),
                text_dim: Color32::from_rgb(0xBA, 0xC4, 0xD4),
                text_bright: Color32::WHITE,
                accent: Color32::from_rgb(0x13, 0x66, 0xC9),
                accent_warm: Color32::from_rgb(0xFF, 0xC4, 0x40),
                ok: Color32::from_rgb(0x6C, 0xDC, 0x5A),
                warn: Color32::from_rgb(0xFF, 0xCF, 0x54),
                error: Color32::from_rgb(0xFF, 0x6B, 0x6B),
                error_bg: Color32::from_rgb(0x5E, 0x18, 0x18),
            },
            ThemeKind::UnrealDark => Palette {
                dark_mode: true,
                bg_deep: Color32::from_rgb(0x0F, 0x0F, 0x0F),
                bg_panel: Color32::from_rgb(0x1A, 0x1A, 0x1A),
                bg_header: Color32::from_rgb(0x24, 0x24, 0x24),
                bg_widget: Color32::from_rgb(0x2E, 0x2E, 0x2E),
                bg_hover: Color32::from_rgb(0x3A, 0x3A, 0x3A),
                bg_faint: Color32::from_rgb(0x1F, 0x1F, 0x1F),
                border: Color32::from_rgb(0x08, 0x08, 0x08),
                hover_border: Color32::from_rgb(0x50, 0x50, 0x50),
                text: Color32::from_rgb(0xC0, 0xC0, 0xC0),
                text_dim: Color32::from_rgb(0x80, 0x80, 0x80),
                text_bright: Color32::from_rgb(0xF0, 0xF0, 0xF0),
                accent: Color32::from_rgb(0x00, 0x70, 0xE0),
                accent_warm: Color32::from_rgb(0xFF, 0xA6, 0x00),
                ok: Color32::from_rgb(0x6C, 0xC2, 0x4A),
                warn: Color32::from_rgb(0xE8, 0xB8, 0x3A),
                error: Color32::from_rgb(0xE5, 0x4B, 0x4B),
                error_bg: Color32::from_rgb(0x52, 0x1C, 0x1C),
            },
        }
    }
}

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0);

pub fn active() -> ThemeKind {
    ThemeKind::from_index(ACTIVE_THEME.load(Ordering::Relaxed))
}

pub fn set_active(kind: ThemeKind) {
    ACTIVE_THEME.store(kind.index(), Ordering::Relaxed);
}

pub fn palette() -> Palette {
    active().palette()
}

pub fn is_dark() -> bool {
    palette().dark_mode
}
pub fn bg_deep() -> Color32 {
    palette().bg_deep
}
pub fn bg_panel() -> Color32 {
    palette().bg_panel
}
pub fn bg_header() -> Color32 {
    palette().bg_header
}
pub fn bg_widget() -> Color32 {
    palette().bg_widget
}
pub fn bg_hover() -> Color32 {
    palette().bg_hover
}
pub fn border() -> Color32 {
    palette().border
}
pub fn text() -> Color32 {
    palette().text
}
pub fn text_dim() -> Color32 {
    palette().text_dim
}
pub fn text_bright() -> Color32 {
    palette().text_bright
}
pub fn accent() -> Color32 {
    palette().accent
}
pub fn accent_warm() -> Color32 {
    palette().accent_warm
}
pub fn ok() -> Color32 {
    palette().ok
}
pub fn warn() -> Color32 {
    palette().warn
}
pub fn error() -> Color32 {
    palette().error
}
pub fn error_bg() -> Color32 {
    palette().error_bg
}

/// Badge colour per game family in the content browser.
pub fn family_color(family: &str) -> Color32 {
    if is_dark() {
        match family {
            "UT99" => Color32::from_rgb(0xB8, 0x86, 0x2E),
            "UT2004 / UC2" => Color32::from_rgb(0x3E, 0x8E, 0xD0),
            "UT3" => Color32::from_rgb(0xC0, 0x45, 0x3C),
            "UE4 / UE5" => Color32::from_rgb(0x8A, 0x63, 0xD2),
            "Unreal II" => Color32::from_rgb(0x2F, 0x9E, 0x8F),
            "Converted" => Color32::from_rgb(0x4C, 0xA6, 0x6B),
            "Image" => Color32::from_rgb(0xD2, 0x6A, 0x9C),
            "Audio" => Color32::from_rgb(0xE0, 0x91, 0x32),
            "Script" => Color32::from_rgb(0x5C, 0x9C, 0xE6),
            "Config" => Color32::from_rgb(0x78, 0x90, 0x9C),
            _ => text_dim(),
        }
    } else {
        // Darker saturated ink on light themes so badges stay crisp and readable.
        match family {
            "UT99" => Color32::from_rgb(0x8A, 0x5D, 0x0B),
            "UT2004 / UC2" => Color32::from_rgb(0x16, 0x62, 0xA3),
            "UT3" => Color32::from_rgb(0x9E, 0x26, 0x1E),
            "UE4 / UE5" => Color32::from_rgb(0x63, 0x3A, 0xB0),
            "Unreal II" => Color32::from_rgb(0x11, 0x74, 0x66),
            "Converted" => Color32::from_rgb(0x24, 0x7A, 0x42),
            "Image" => Color32::from_rgb(0xA6, 0x36, 0x6D),
            "Audio" => Color32::from_rgb(0xA8, 0x5D, 0x08),
            "Script" => Color32::from_rgb(0x1D, 0x60, 0xAC),
            "Config" => Color32::from_rgb(0x47, 0x5B, 0x66),
            _ => text_dim(),
        }
    }
}

pub fn apply(ctx: &egui::Context, kind: ThemeKind) {
    set_active(kind);
    let p = kind.palette();
    let (pref, target) = if p.dark_mode {
        (ThemePreference::Dark, Theme::Dark)
    } else {
        (ThemePreference::Light, Theme::Light)
    };
    ctx.set_theme(pref);
    ctx.style_mut_of(target, |style| {
        let r2 = CornerRadius::same(2);
        let r4 = CornerRadius::same(4);
        let v = &mut style.visuals;
        v.dark_mode = p.dark_mode;
        v.override_text_color = None;
        v.panel_fill = p.bg_panel;
        v.window_fill = p.bg_panel;
        v.window_stroke = Stroke::new(1.0, p.border);
        v.window_corner_radius = r4;
        v.menu_corner_radius = r4;
        v.extreme_bg_color = p.bg_deep;
        v.faint_bg_color = p.bg_faint;
        v.code_bg_color = p.bg_deep;
        v.text_edit_bg_color = Some(p.bg_deep);
        v.hyperlink_color = p.accent;
        v.warn_fg_color = p.warn;
        v.error_fg_color = p.error;
        v.selection.bg_fill = p.accent;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.striped = true;
        v.indent_has_left_vline = false;

        let w = &mut v.widgets;
        w.noninteractive.bg_fill = p.bg_panel;
        w.noninteractive.weak_bg_fill = p.bg_panel;
        w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
        w.noninteractive.corner_radius = r2;

        w.inactive.bg_fill = p.bg_widget;
        w.inactive.weak_bg_fill = p.bg_widget;
        w.inactive.bg_stroke = Stroke::new(1.0, p.border);
        w.inactive.fg_stroke = Stroke::new(1.0, p.text);
        w.inactive.corner_radius = r2;

        w.hovered.bg_fill = p.bg_hover;
        w.hovered.weak_bg_fill = p.bg_hover;
        w.hovered.bg_stroke = Stroke::new(1.0, p.hover_border);
        w.hovered.fg_stroke = Stroke::new(1.0, p.text_bright);
        w.hovered.corner_radius = r2;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = p.accent;
        w.active.weak_bg_fill = p.accent;
        w.active.bg_stroke = Stroke::new(1.0, p.accent);
        w.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
        w.active.corner_radius = r2;
        w.active.expansion = 0.0;

        w.open.bg_fill = p.bg_hover;
        w.open.weak_bg_fill = p.bg_hover;
        w.open.bg_stroke = Stroke::new(1.0, p.hover_border);
        w.open.fg_stroke = Stroke::new(1.0, p.text_bright);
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
        .fill(bg_header())
        .inner_margin(Margin::symmetric(8, 5))
}

/// Frame for panel bodies.
pub fn panel_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(bg_panel())
        .inner_margin(Margin::same(0))
        .stroke(Stroke::new(1.0, border()))
}

/// Draw a panel title strip with an optional icon glyph.
pub fn panel_header(ui: &mut egui::Ui, icon: &str, title: &str) {
    header_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(icon).color(accent_warm()));
            ui.label(egui::RichText::new(title).color(text_bright()).strong());
        });
    });
}

/// A small coloured pill, used for game-family and asset-kind tags.
pub fn badge(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let fill_mul = if is_dark() { 0.25 } else { 0.14 };
    egui::Frame::new()
        .fill(color.gamma_multiply(fill_mul))
        .stroke(Stroke::new(1.0, color.gamma_multiply(0.8)))
        .corner_radius(CornerRadius::same(3))
        .inner_margin(Margin::symmetric(5, 0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(10.5).color(color));
        })
        .response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast_ratio(a: Color32, b: Color32) -> f32 {
        let lum = |c: Color32| {
            let lin = [c.r(), c.g(), c.b()].map(|v| {
                let s = v as f32 / 255.0;
                if s <= 0.04045 {
                    s / 12.92
                } else {
                    ((s + 0.055) / 1.055).powf(2.4)
                }
            });
            0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]
        };
        let (l1, l2) = (lum(a), lum(b));
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    #[test]
    fn all_themes_have_accessible_contrast() {
        for kind in ThemeKind::ALL {
            let p = kind.palette();
            assert!(!kind.label().is_empty());
            assert!(
                contrast_ratio(p.text, p.bg_panel) >= 4.5,
                "{kind:?} text/panel"
            );
            assert!(
                contrast_ratio(p.text_dim, p.bg_panel) >= 3.0,
                "{kind:?} text_dim/panel"
            );
            assert!(
                contrast_ratio(Color32::WHITE, p.accent) >= 4.0,
                "{kind:?} white/accent"
            );
        }
    }

    #[test]
    fn active_theme_round_trips() {
        for kind in ThemeKind::ALL {
            set_active(kind);
            assert_eq!(active(), kind);
            assert_eq!(palette(), kind.palette());
        }
        set_active(ThemeKind::default());
    }
}
