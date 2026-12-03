//! Canonical material IR: the common representation every engine material reader
//! produces and every converter/writer consumes.
//!
//! v1scope: enough to represent UE1/UE2 fixed-function and UE3/UE4/UE5
//! PBR-ish material intent, plus a clear "this is what we could resolve and
//! this is what we defaulted" fidelity picture. Full expression-graph model and
//! round-trip serialization come later.

use crate::ir::texture::IrTexture;

/// How a material blends its final color with what's behind it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlendMode {
    /// Opaque.
    #[default]
    Opaque,
    /// Alpha-blended (translucent).
    Translucent,
    /// Masked: alpha threshold test.
    Masked,
    /// Additive blending.
    Additive,
    /// Modulate (multiply with background) — common in older Unreal.
    Modulate,
}

/// Which channels the voxel/material responds to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialDomain {
    /// Surface material.
    Surface,
    /// Post-process / decal / UI domains are out of v1 scope.
    Other,
}

/// PBR-like canonical material parameters.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct IrMaterial {
    pub name: String,

    /// What kind of material this is.
    pub domain: MaterialDomain,

    /// Blend mode for the surface.
    pub blend_mode: BlendMode,

    /// Base color ( albedo ) multiplied by this tint. RGBA, linear-ish.
    pub base_color_tint: [f32; 4],

    /// Diffuse / albedo texture name when one was resolved or named on the slot.
    pub base_color_map: Option<String>,

    /// Roughness 0..1 (1 = fully rough). Default when unknown.
    pub roughness: f32,

    /// Metallic 0..1 (0 = non-metal). Default when unknown.
    pub metallic: f32,

    /// Normal map texture reference, when present.
    pub normal_map: Option<String>,

    /// Roughness map texture reference, when present.
    pub roughness_map: Option<String>,

    /// Metallic map texture reference, when present.
    pub metallic_map: Option<String>,

    /// Emissive color multiplier.
    pub emissive_color: [f32; 4],

    /// Emissive texture reference, when present.
    pub emissive_map: Option<String>,

    /// Opacity / opacity-mask texture reference, when present.
    pub opacity_map: Option<String>,

    /// Whether the material uses an opacity mask (cutout) rather than blended
    /// alpha. Mostly relevant when `opacity_map` is set.
    pub opacity_mask: bool,

    /// Render both faces (legacy `PF_TwoSided`).
    #[serde(default)]
    pub two_sided: bool,

    /// Alpha-test cutoff (0..1) used when `blend_mode` is `Masked`.
    #[serde(default = "default_alpha_cutoff")]
    pub alpha_cutoff: f32,

    /// Render without lighting (self-illuminated only, e.g. a `Shader` with
    /// `SelfIllumination` but no `Diffuse`).
    #[serde(default)]
    pub unlit: bool,

    /// This source graph evaluates the mesh's vertex color.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uses_vertex_color: bool,

    /// Source asset name / object name this material was derived from.
    pub source_name: String,

    /// Short note about what could and could not be resolved from the source.
    pub fidelity_note: Option<String>,
}

fn default_alpha_cutoff() -> f32 {
    0.5
}

impl IrMaterial {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            domain: MaterialDomain::Surface,
            blend_mode: BlendMode::Opaque,
            base_color_tint: [1.0, 1.0, 1.0, 1.0],
            base_color_map: None,
            roughness: 0.8,
            metallic: 0.0,
            normal_map: None,
            roughness_map: None,
            metallic_map: None,
            emissive_color: [0.0, 0.0, 0.0, 1.0],
            emissive_map: None,
            opacity_map: None,
            opacity_mask: false,
            two_sided: false,
            alpha_cutoff: default_alpha_cutoff(),
            unlit: false,
            uses_vertex_color: false,
            source_name: String::new(),
            fidelity_note: None,
        }
    }

    /// Try to attach a source texture by name into the first relevant map slot.
    pub fn attach_texture(&mut self, role: MaterialTextureRole, name: String) {
        match role {
            MaterialTextureRole::BaseColor => {
                self.base_color_map = Some(name);
                self.base_color_tint[3] = 1.0;
            }
            MaterialTextureRole::NormalMap => self.normal_map = Some(name),
            MaterialTextureRole::RoughnessMap => self.roughness_map = Some(name),
            MaterialTextureRole::MetallicMap => self.metallic_map = Some(name),
            MaterialTextureRole::EmissiveMap => self.emissive_map = Some(name),
            MaterialTextureRole::OpacityMap => self.opacity_map = Some(name),
            MaterialTextureRole::RoughnessMetallicMap => {
                self.roughness_map = Some(name.clone());
                self.metallic_map = Some(name);
            }
        }
    }

    /// Attach a decoded texture (already in IR) into the relevant slot by name.
    pub fn attach_ir_texture(&mut self, role: MaterialTextureRole, texture: &IrTexture) {
        self.attach_texture(role, texture.name.clone());
    }

    /// Set a fidelity note, coalescing multiple notes into one.
    pub fn note(&mut self, note: &str) {
        let existing = std::mem::take(&mut self.fidelity_note).unwrap_or_default();
        let combined = if existing.is_empty() {
            note.to_string()
        } else if existing.contains(note) {
            existing
        } else {
            format!("{existing}; {note}")
        };
        self.fidelity_note = Some(combined);
    }

    /// Whether any material map beyond base color was resolved.
    pub fn has_maps(&self) -> bool {
        self.normal_map.is_some()
            || self.roughness_map.is_some()
            || self.metallic_map.is_some()
            || self.emissive_map.is_some()
            || self.opacity_map.is_some()
    }
}

/// Which material texture role a source texture is being used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialTextureRole {
    BaseColor,
    NormalMap,
    RoughnessMap,
    MetallicMap,
    RoughnessMetallicMap,
    EmissiveMap,
    OpacityMap,
}

impl MaterialTextureRole {
    pub fn map_name(self, source_name: &str) -> String {
        format!("{}_map", source_name)
    }
}

/// UE1/UE2 `EPolyFlags` bits used to pick a PBR blend mode.
pub const PF_MASKED: u32 = 0x0000_0002;
pub const PF_TRANSLUCENT: u32 = 0x0000_0004;
pub const PF_MODULATED: u32 = 0x0000_0040;
pub const PF_TWO_SIDED: u32 = 0x0000_0100;
/// UT2003+ alphablend (replaces the older `PF_DirtyShadows` bit).
pub const PF_ALPHA_BLEND: u32 = 0x0002_0000;
pub const PF_UNLIT: u32 = 0x0040_0000;

/// Map Unreal poly flags to a PBR blend mode.
pub fn blend_mode_from_poly_flags(flags: u32) -> BlendMode {
    if flags & (PF_TRANSLUCENT | PF_ALPHA_BLEND) != 0 {
        BlendMode::Translucent
    } else if flags & PF_MODULATED != 0 {
        BlendMode::Modulate
    } else if flags & PF_MASKED != 0 {
        BlendMode::Masked
    } else {
        BlendMode::Opaque
    }
}

/// Classify a UE2 `UTexture` whose `bAlphaTexture` flag is true (and `bMasked` is false).
///
/// Bare UE2 `UTexture`s with `bAlphaTexture = true` always write depth (`ZWrite = true`)
/// and alpha-test transparent holes (`AlphaTest = true`). Since glTF and the viewport have
/// no combined depth-writing alpha-test + blend mode:
/// - All texels effectively opaque (`min >= 250`) -> `BlendMode::Opaque`.
/// - At least half of visible texels (`a >= 16`) are effectively opaque (`a >= 240`) ->
///   `BlendMode::Masked` (preserves depth sorting on solid bodies with cutout hair/lace/fins).
/// - Otherwise (genuinely semi-transparent ghosts/glass/decals, or missing mip pixels) ->
///   `BlendMode::Translucent`.
pub fn classify_alpha_texture(texture: &IrTexture) -> BlendMode {
    let Some(mip) = texture.base() else {
        return BlendMode::Translucent;
    };
    if mip.pixels.len() < 4 {
        return BlendMode::Translucent;
    }
    let mut min_a = u8::MAX;
    let mut visible = 0u64;
    let mut opaque = 0u64;
    for px in mip.pixels.chunks_exact(4) {
        let a = px[3];
        if a < min_a {
            min_a = a;
        }
        if a >= 16 {
            visible += 1;
            if a >= 240 {
                opaque += 1;
            }
        }
    }
    if min_a >= 250 {
        BlendMode::Opaque
    } else if visible > 0 && opaque * 2 >= visible {
        BlendMode::Masked
    } else {
        BlendMode::Translucent
    }
}

/// Resolve the canonical [`BlendMode`] for a legacy UE1/UE2 surface from its
/// `PolyFlags` and base texture flags (`masked`, `alpha_texture`).
pub fn legacy_blend_mode(base_texture: Option<&IrTexture>, flags: u32) -> BlendMode {
    let mode = blend_mode_from_poly_flags(flags);
    if mode != BlendMode::Opaque {
        return mode;
    }
    let Some(tex) = base_texture else {
        return BlendMode::Opaque;
    };
    if tex.masked {
        BlendMode::Masked
    } else if tex.alpha_texture {
        classify_alpha_texture(tex)
    } else {
        BlendMode::Opaque
    }
}

/// Best-effort translation from a legacy fixed-function/combiner material into
/// PBR-ish canonical form. Returns defaults with a fidelity note when source
/// data is missing; never fails on missing data.
pub fn translate_legacy_to_pbr(
    name: &str,
    base_texture: Option<IrTexture>,
    normal_texture: Option<IrTexture>,
    emissive_texture: Option<IrTexture>,
    flags: u32,
    two_sided: bool,
) -> IrMaterial {
    let mut material = IrMaterial::new(name);
    material.source_name = name.to_string();

    material.blend_mode = legacy_blend_mode(base_texture.as_ref(), flags);
    if material.blend_mode == BlendMode::Masked {
        material.opacity_mask = true;
    }
    let tex_two_sided = base_texture.as_ref().is_some_and(|t| t.two_sided);

    if let Some(tex) = base_texture {
        material.attach_ir_texture(MaterialTextureRole::BaseColor, &tex);
        material.base_color_tint = [1.0, 1.0, 1.0, 1.0];
    } else {
        material.note("no base texture resolved; base color is default white");
    }

    if let Some(tex) = normal_texture {
        material.attach_ir_texture(MaterialTextureRole::NormalMap, &tex);
    }

    if let Some(tex) = emissive_texture {
        material.attach_ir_texture(MaterialTextureRole::EmissiveMap, &tex);
        material.emissive_color = [1.0, 1.0, 1.0, 1.0];
    }

    material.two_sided = two_sided || flags & PF_TWO_SIDED != 0 || tex_two_sided;
    material.unlit = flags & PF_UNLIT != 0;
    material.note("roughness defaulted to 0.8");
    material.note("metallic defaulted to 0.0");

    material
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_material_has_sensible_defaults() {
        let m = IrMaterial::new("TestMaterial");
        assert_eq!(m.base_color_tint, [1.0, 1.0, 1.0, 1.0]);
        assert!(m.base_color_map.is_none());
        assert_eq!(m.roughness, 0.8);
        assert_eq!(m.metallic, 0.0);
        assert_eq!(m.blend_mode, BlendMode::Opaque);
        assert!(m.fidelity_note.is_none());
    }

    #[test]
    fn attach_texture_sets_the_right_map() {
        let mut m = IrMaterial::new("X");
        m.attach_texture(MaterialTextureRole::BaseColor, "Diffuse".to_string());
        assert_eq!(m.base_color_map.as_deref(), Some("Diffuse"));
        m.attach_texture(MaterialTextureRole::NormalMap, "Normal".to_string());
        assert_eq!(m.normal_map.as_deref(), Some("Normal"));
        m.attach_texture(MaterialTextureRole::RoughnessMetallicMap, "RM".to_string());
        assert_eq!(m.roughness_map.as_deref(), Some("RM"));
        assert_eq!(m.metallic_map.as_deref(), Some("RM"));
    }

    #[test]
    fn notes_coalesce() {
        let mut m = IrMaterial::new("X");
        m.note("a");
        m.note("b");
        m.note("a");
        assert_eq!(m.fidelity_note.as_deref(), Some("a; b"));
    }

    #[test]
    fn translate_legacy_to_pbr_keeps_defaults_when_nothing_resolved() {
        let m = translate_legacy_to_pbr("LegacyMat", None, None, None, 0, false);
        assert_eq!(m.blend_mode, BlendMode::Opaque);
        assert!(m.fidelity_note.is_some());
    }

    fn make_rgba_tex(pixels: &[[u8; 4]], alpha_texture: bool) -> IrTexture {
        use crate::ir::IrTextureMip;
        let mut tex = IrTexture::new("T");
        tex.alpha_texture = alpha_texture;
        let flat: Vec<u8> = pixels.iter().flatten().copied().collect();
        tex.push_mip(IrTextureMip::new(pixels.len() as u32, 1, flat).unwrap())
            .unwrap();
        tex
    }

    #[test]
    fn classify_alpha_texture_handles_opaque_cutout_and_translucent() {
        let all_opaque = make_rgba_tex(&[[10, 20, 30, 255]; 4], true);
        assert_eq!(classify_alpha_texture(&all_opaque), BlendMode::Opaque);

        let near_opaque = make_rgba_tex(&[[10, 20, 30, 250]; 4], true);
        assert_eq!(classify_alpha_texture(&near_opaque), BlendMode::Opaque);

        // Cutout hair/lace: solid opaque body + alpha=0 holes + minor soft fringe.
        let cutout = make_rgba_tex(
            &[
                [10, 20, 30, 255],
                [10, 20, 30, 255],
                [10, 20, 30, 128],
                [10, 20, 30, 0],
            ],
            true,
        );
        assert_eq!(classify_alpha_texture(&cutout), BlendMode::Masked);

        // Ghost/glass: no opaque texels, only partial alpha.
        let ghost = make_rgba_tex(&[[0, 200, 100, 56], [0, 0, 0, 0]], true);
        assert_eq!(classify_alpha_texture(&ghost), BlendMode::Translucent);

        // No mips falls back safely to Translucent.
        let empty = IrTexture::new("Empty");
        assert_eq!(classify_alpha_texture(&empty), BlendMode::Translucent);

        // Exact classification boundaries: 249 vs 250 min-alpha, 15 vs 16 visible cutoff,
        // 50% opaque split, and all-invisible (a <= 15).
        let bound_249 = make_rgba_tex(&[[10, 20, 30, 249], [10, 20, 30, 255]], true);
        assert_eq!(classify_alpha_texture(&bound_249), BlendMode::Masked);

        let ignore_15 = make_rgba_tex(
            &[[10, 20, 30, 240], [10, 20, 30, 128], [10, 20, 30, 15]],
            true,
        );
        // a=15 is below the visible threshold (<16); 1 of 2 visible texels is >=240 -> 50% Masked.
        assert_eq!(classify_alpha_texture(&ignore_15), BlendMode::Masked);

        let visible_16 = make_rgba_tex(
            &[
                [10, 20, 30, 240],
                [10, 20, 30, 128],
                [10, 20, 30, 16],
                [10, 20, 30, 0],
            ],
            true,
        );
        // 3 visible texels (240, 128, 16), only 1 opaque (1/3 < 50%) -> Translucent.
        assert_eq!(classify_alpha_texture(&visible_16), BlendMode::Translucent);

        let all_invisible = make_rgba_tex(&[[0, 0, 0, 15], [0, 0, 0, 0]], true);
        assert_eq!(
            classify_alpha_texture(&all_invisible),
            BlendMode::Translucent
        );
    }

    #[test]
    fn translate_legacy_to_pbr_classifies_alpha_texture_without_guessing_opaque_textures() {
        let opaque_alpha = make_rgba_tex(&[[10, 20, 30, 255]; 4], true);
        let m_opaque = translate_legacy_to_pbr("O", Some(opaque_alpha), None, None, 0, false);
        assert_eq!(m_opaque.blend_mode, BlendMode::Opaque);
        assert!(!m_opaque.opacity_mask);

        let cutout = make_rgba_tex(&[[10, 20, 30, 255], [10, 20, 30, 0]], true);
        let m_cutout = translate_legacy_to_pbr("C", Some(cutout), None, None, 0, false);
        assert_eq!(m_cutout.blend_mode, BlendMode::Masked);
        assert!(m_cutout.opacity_mask);

        let ghost = make_rgba_tex(&[[10, 20, 30, 56], [10, 20, 30, 0]], true);
        let m_ghost = translate_legacy_to_pbr("G", Some(ghost), None, None, 0, false);
        assert_eq!(m_ghost.blend_mode, BlendMode::Translucent);
        assert!(!m_ghost.opacity_mask);

        // Explicit PF_TRANSLUCENT overrides bAlphaTexture cutout classification.
        let cutout2 = make_rgba_tex(&[[10, 20, 30, 255], [10, 20, 30, 0]], true);
        let m_pf = translate_legacy_to_pbr("P", Some(cutout2), None, None, PF_TRANSLUCENT, false);
        assert_eq!(m_pf.blend_mode, BlendMode::Translucent);

        // Gloss-in-alpha without bAlphaTexture must stay Opaque.
        let gloss = make_rgba_tex(&[[10, 20, 30, 0]; 4], false);
        let m_gloss = translate_legacy_to_pbr("S", Some(gloss), None, None, 0, false);
        assert_eq!(m_gloss.blend_mode, BlendMode::Opaque);
    }
}
