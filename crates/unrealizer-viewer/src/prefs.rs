//! Persistent user preferences for theme, 3D backdrop, and lighting clarity.

use std::path::{Path, PathBuf};

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::render::{
    BackdropPreset, LightingPreset, RenderOptions, ViewMode, DEFAULT_STUDIO_BG_SRGB,
};
use crate::theme::ThemeKind;

pub const MIN_EXPOSURE: f32 = 0.5;
pub const MAX_EXPOSURE: f32 = 2.5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ViewerPrefs {
    pub theme: ThemeKind,
    pub backdrop: BackdropPreset,
    pub custom_bg_srgb: [u8; 3],
    pub lighting: LightingPreset,
    pub exposure: f32,
    pub view_mode: ViewMode,
    pub show_grid: bool,
    pub show_bones: bool,
    /// Ask GitHub once at startup whether a newer release exists.
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
}

fn default_true() -> bool {
    true
}

impl Default for ViewerPrefs {
    fn default() -> Self {
        ViewerPrefs {
            theme: ThemeKind::Slate,
            backdrop: BackdropPreset::StudioGrey,
            custom_bg_srgb: DEFAULT_STUDIO_BG_SRGB,
            lighting: LightingPreset::StudioBright,
            exposure: 1.15,
            view_mode: ViewMode::Lit,
            show_grid: true,
            show_bones: false,
            check_updates_on_startup: true,
        }
    }
}

/// Result from rendering the shared look-settings controls.
#[derive(Debug, Clone, Copy, Default)]
pub struct LookUpdate {
    /// Any live option changed (update `RenderOptions` immediately).
    pub changed: bool,
    /// Discrete click or drag release completed (safe to flush to disk).
    pub commit: bool,
}

impl ViewerPrefs {
    /// Clamp numeric values and apply these preferences onto a viewport's [`RenderOptions`].
    pub fn apply_to_options(&mut self, opts: &mut RenderOptions) {
        self.exposure = self.exposure.clamp(MIN_EXPOSURE, MAX_EXPOSURE);
        opts.mode = self.view_mode;
        opts.show_grid = self.show_grid;
        opts.show_bones = self.show_bones;
        opts.background = self.backdrop.linear_rgb(self.custom_bg_srgb);
        opts.lighting = self.lighting.rig();
        opts.exposure = self.exposure;
    }

    /// Draw shared Model Lighting, Brightness, Custom Backdrop, and Reset Look controls.
    pub fn draw_look_controls(&mut self, ui: &mut egui::Ui, active_theme: ThemeKind) -> LookUpdate {
        let mut out = LookUpdate::default();
        ui.label(egui::RichText::new("Model Lighting").strong());
        for preset in LightingPreset::ALL {
            if ui
                .radio_value(&mut self.lighting, preset, preset.label())
                .changed()
            {
                out.changed = true;
                out.commit = true;
            }
        }
        ui.separator();
        ui.label("Brightness");
        let slider = ui.add(
            egui::Slider::new(&mut self.exposure, MIN_EXPOSURE..=MAX_EXPOSURE)
                .custom_formatter(|v, _| format!("{:.0}%", v * 100.0)),
        );
        if slider.changed() {
            out.changed = true;
        }
        if slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
            out.commit = true;
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Custom backdrop:");
            let picker = ui.color_edit_button_srgb(&mut self.custom_bg_srgb);
            if picker.changed() {
                self.backdrop = BackdropPreset::Custom;
                out.changed = true;
                out.commit = true;
            }
        });
        ui.add_space(4.0);
        if ui.button("Reset look").clicked() {
            let def = ViewerPrefs::default();
            self.backdrop = active_theme.default_backdrop();
            self.lighting = def.lighting;
            self.exposure = def.exposure;
            self.view_mode = def.view_mode;
            out.changed = true;
            out.commit = true;
        }
        out
    }

    pub fn config_path() -> Option<PathBuf> {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            })
            .or_else(|| {
                std::env::var_os("APPDATA")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })?;
        Some(base.join("unrealizer").join("viewer.json"))
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut prefs: Self = serde_json::from_str(&raw).unwrap_or_default();
        prefs.exposure = prefs.exposure.clamp(MIN_EXPOSURE, MAX_EXPOSURE);
        prefs
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, path)
    }

    /// Load saved preferences, or return clean studio defaults on missing/bad JSON.
    pub fn load() -> Self {
        Self::config_path()
            .map(|p| Self::load_from(&p))
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            if let Err(err) = self.save_to(&path) {
                tracing::warn!("failed to save viewer prefs to {}: {err}", path.display());
            }
        }
    }
}

/// Where exports, mixes, maps, prints and renders go by default: the working
/// folder when the viewer was started from a terminal, else `Documents/Unrealizer`.
/// A shortcut starts the viewer in its own install folder (read-only under
/// Program Files) and a macOS app starts in `/`, so neither is used.
pub fn save_dir() -> PathBuf {
    let cwd = std::env::current_dir().ok();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));
    match cwd {
        Some(c) if c.parent().is_some() && Some(&c) != exe_dir.as_ref() => c,
        cwd => {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(PathBuf::from);
            match home {
                Some(h) if h.join("Documents").is_dir() => h.join("Documents").join("Unrealizer"),
                Some(h) => h.join("Unrealizer"),
                None => cwd.unwrap_or_default(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_round_trip_and_fill_missing_fields() {
        let prefs = ViewerPrefs {
            theme: ThemeKind::Light,
            backdrop: BackdropPreset::Custom,
            custom_bg_srgb: [210, 215, 220],
            lighting: LightingPreset::SoftEven,
            exposure: 1.5,
            view_mode: ViewMode::Clay,
            show_grid: false,
            show_bones: true,
            check_updates_on_startup: false,
        };
        let json = serde_json::to_string(&prefs).unwrap();
        let parsed: ViewerPrefs = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, prefs);
        assert!(!parsed.check_updates_on_startup);

        let partial: ViewerPrefs = serde_json::from_str(r#"{"theme":"WarmPaper"}"#).unwrap();
        assert_eq!(partial.theme, ThemeKind::WarmPaper);
        assert_eq!(partial.backdrop, BackdropPreset::StudioGrey);
        assert_eq!(partial.lighting, LightingPreset::StudioBright);
        // Old prefs files without the field keep update checks on.
        assert!(partial.check_updates_on_startup);
        assert!(ViewerPrefs::default().check_updates_on_startup);
        let off: ViewerPrefs =
            serde_json::from_str(r#"{"check_updates_on_startup":false}"#).unwrap();
        assert!(!off.check_updates_on_startup);
    }

    #[test]
    fn save_and_load_atomic_clamps_exposure() {
        let dir = std::env::temp_dir().join(format!("unrealizer_prefs_{}", std::process::id()));
        let path = dir.join("viewer.json");
        let _ = std::fs::remove_dir_all(&dir);

        let prefs = ViewerPrefs {
            theme: ThemeKind::WarmPaper,
            backdrop: BackdropPreset::Custom,
            custom_bg_srgb: [200, 210, 220],
            exposure: 9.0,
            ..ViewerPrefs::default()
        };
        prefs.save_to(&path).unwrap();
        let loaded = ViewerPrefs::load_from(&path);
        assert_eq!(loaded.theme, ThemeKind::WarmPaper);
        assert!((loaded.exposure - MAX_EXPOSURE).abs() < 1e-6);

        let mut opts = RenderOptions::default();
        let mut copy = loaded.clone();
        copy.apply_to_options(&mut opts);
        assert!((opts.exposure - MAX_EXPOSURE).abs() < 1e-6);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
