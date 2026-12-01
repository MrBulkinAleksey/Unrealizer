//! Material conversion helpers for v1: translate legacy fixed-function materials
//! toward PBR, and report what was resolved vs defaulted.
//!
//! Full expression-graph translation (UE3/UE4/UE5 material graphs) and
//! backward translation (PBR -> baked diffuse) are future stages.

use std::ops::Not;

pub use crate::ir::material::{
    translate_legacy_to_pbr, BlendMode, IrMaterial, MaterialDomain, MaterialTextureRole,
};

/// Basic fidelity summary a converter or GUI can surface to a user.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MaterialFidelity {
    pub source: String,
    pub blend_mode: BlendMode,
    pub has_base_color: bool,
    pub has_normal: bool,
    pub has_roughness: bool,
    pub has_metallic: bool,
    pub has_emissive: bool,
    pub has_opacity: bool,
    pub notes: Vec<String>,
}

impl From<&IrMaterial> for MaterialFidelity {
    fn from(m: &IrMaterial) -> Self {
        let mut notes = Vec::new();
        if let Some(n) = &m.fidelity_note {
            notes.extend(split_notes(n));
        }
        if m.base_color_tint == [1.0, 1.0, 1.0, 1.0] && m.has_maps().not() {
            notes.push("base color is default".into());
        }
        Self {
            source: m.source_name.clone(),
            blend_mode: m.blend_mode,
            has_base_color: m.base_color_tint.iter().all(|c| *c > 0.0),
            has_normal: m.normal_map.is_some(),
            has_roughness: m.roughness_map.is_some(),
            has_metallic: m.metallic_map.is_some(),
            has_emissive: m.emissive_map.is_some(),
            has_opacity: m.opacity_map.is_some(),
            notes,
        }
    }
}

fn split_notes(note: &str) -> Vec<String> {
    note.split(';')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}
