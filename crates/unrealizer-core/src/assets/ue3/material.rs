//! UE3 material -> diffuse, normal, opacity, blend mode, two-sided, and unlit lookup.
//!
//! A `Material`'s `DiffuseColor`, `Normal`, `EmissiveColor`, `Opacity`, and
//! `OpacityMask` inputs are tagged structs whose `Expression` points at a
//! material-expression export; textures are reached by following expression
//! inputs (`A`, `B`, `Input`, ...). When the graph yields nothing,
//! `ReferencedTextures` is searched by channel naming conventions. A
//! `MaterialInstanceConstant` overrides textures via `TextureParameterValues`
//! and surface flags via `BasePropertyOverrides`, inheriting unresolved fields
//! from its `Parent`.

use crate::assets::common::{export_class_name, object_name, PkgReader};
use crate::ir::material::BlendMode;
use crate::package::{ObjectRef, Package};

use super::props::{self, PropTag};
mod beam;
mod fog_sheet;
pub(crate) mod layers;
mod specular;
pub(crate) mod static_parameters;
mod surface_mask;
pub(crate) use beam::{Beam, Falloff as BeamFalloff};
pub(crate) use specular::Specular;
pub(crate) use surface_mask::{GlassDistortion, GlassReflection};

const MAX_DEPTH: usize = 8;

/// Resolved surface flags and texture references extracted from a UE3
/// `Material` or `MaterialInstanceConstant` export.
#[derive(Debug, Clone)]
pub struct Ue3MaterialInfo {
    pub name: String,
    pub blend_mode: BlendMode,
    pub two_sided: bool,
    pub alpha_cutoff: f32,
    pub unlit: bool,
    pub diffuse_ref: Option<i32>,
    pub normal_ref: Option<i32>,
    pub emissive_ref: Option<i32>,
    pub opacity_ref: Option<i32>,
    pub parent_ref: Option<i32>,
    pub is_instance: bool,
    pub has_blend_override: bool,
    pub has_two_sided_override: bool,
    pub has_cutoff_override: bool,
    pub has_unlit_override: bool,
    pub summary: String,
}

impl Default for Ue3MaterialInfo {
    fn default() -> Self {
        Self {
            name: String::new(),
            blend_mode: BlendMode::Opaque,
            two_sided: false,
            alpha_cutoff: 0.3333,
            unlit: false,
            diffuse_ref: None,
            normal_ref: None,
            emissive_ref: None,
            opacity_ref: None,
            parent_ref: None,
            is_instance: false,
            has_blend_override: false,
            has_two_sided_override: false,
            has_cutoff_override: false,
            has_unlit_override: false,
            summary: String::new(),
        }
    }
}

impl Ue3MaterialInfo {
    /// Merge `parent`'s base settings under `self`'s child overrides.
    pub fn with_parent(mut self, parent: &Self) -> Self {
        if self.diffuse_ref.is_none() {
            self.diffuse_ref = parent.diffuse_ref;
        }
        if self.normal_ref.is_none() {
            self.normal_ref = parent.normal_ref;
        }
        if self.emissive_ref.is_none() {
            self.emissive_ref = parent.emissive_ref;
        }
        if self.opacity_ref.is_none() {
            self.opacity_ref = parent.opacity_ref;
        }
        if self.is_instance {
            if !self.has_blend_override {
                self.blend_mode = parent.blend_mode;
                self.has_blend_override = parent.has_blend_override;
            }
            if !self.has_two_sided_override {
                self.two_sided = parent.two_sided;
                self.has_two_sided_override = parent.has_two_sided_override;
            }
            if !self.has_cutoff_override {
                self.alpha_cutoff = parent.alpha_cutoff;
                self.has_cutoff_override = parent.has_cutoff_override;
            }
            if !self.has_unlit_override {
                self.unlit = parent.unlit;
                self.has_unlit_override = parent.has_unlit_override;
            }
        }
        self.summary = format_summary(&self);
        self
    }
}

fn format_summary(info: &Ue3MaterialInfo) -> String {
    let mut parts = vec![format!("{} blend={:?}", info.name, info.blend_mode)];
    if info.two_sided {
        parts.push("TwoSided".into());
    }
    if info.unlit {
        parts.push("Unlit".into());
    }
    if info.blend_mode == BlendMode::Masked {
        parts.push(format!("clip={:.3}", info.alpha_cutoff));
    }
    parts.join(" ")
}

/// Read a single UE3 `Material` / `MaterialInstanceConstant` export without
/// following `Parent` hops (used by callers walking cross-package chains).
pub fn read_material_info_single(
    pkg: &Package,
    data: &[u8],
    reference: i32,
) -> Option<Ue3MaterialInfo> {
    let export_idx = usize::try_from(reference)
        .ok()
        .and_then(|u| u.checked_sub(1))?;
    let export = pkg.exports.get(export_idx)?;
    let class = export_class_name(pkg, export);
    let is_instance = class.eq_ignore_ascii_case("MaterialInstanceConstant")
        || class.eq_ignore_ascii_case("MaterialInstance");
    if !is_instance && !matches!(class.as_str(), "Material" | "DecalMaterial") {
        return None;
    }
    let bytes = export_bytes(pkg, data, reference)?;
    let tags = tagged(pkg, bytes.get(4..)?)?; // skip NetIndex

    let mut info = Ue3MaterialInfo {
        name: export.object_name.clone(),
        is_instance,
        ..Default::default()
    };

    if is_instance {
        let mut params = Vec::new();
        for (tag, payload) in &tags {
            match tag.name.as_str() {
                "Parent" => info.parent_ref = object_value(pkg, payload).filter(|&v| v != 0),
                "TextureParameterValues" => params = texture_parameters(pkg, payload),
                "BasePropertyOverrides" => {
                    if let Some(sub) = tagged(pkg, payload) {
                        let bpo_flag = |k: &str| {
                            sub.iter()
                                .find(|(t, _)| t.name == k)
                                .map(|(t, _)| t.bool_value)
                                .unwrap_or(false)
                        };
                        for (st, sp) in &sub {
                            if st.name == "BlendMode" && bpo_flag("bOverride_BlendMode") {
                                if let Some(bm) = parse_ue3_blend(pkg, st, sp) {
                                    info.blend_mode = bm;
                                    info.has_blend_override = true;
                                }
                            } else if st.name == "TwoSided" && bpo_flag("bOverride_TwoSided") {
                                info.two_sided = st.bool_value;
                                info.has_two_sided_override = true;
                            } else if st.name == "OpacityMaskClipValue"
                                && bpo_flag("bOverride_OpacityMaskClipValue")
                            {
                                if let Some(v) = f32_value(pkg, sp) {
                                    info.alpha_cutoff = v.clamp(0.0, 1.0);
                                    info.has_cutoff_override = true;
                                }
                            } else if st.name == "LightingModel"
                                && bpo_flag("bOverride_LightingModel")
                            {
                                if let Some(unlit) = parse_ue3_unlit(pkg, st, sp) {
                                    info.unlit = unlit;
                                    info.has_unlit_override = true;
                                }
                            }
                        }
                    }
                }
                "BlendMode" => {
                    if let Some(bm) = parse_ue3_blend(pkg, tag, payload) {
                        info.blend_mode = bm;
                        info.has_blend_override = true;
                    }
                }
                "TwoSided" => {
                    info.two_sided = tag.bool_value;
                    info.has_two_sided_override = true;
                }
                "OpacityMaskClipValue" => {
                    if let Some(v) = f32_value(pkg, payload) {
                        info.alpha_cutoff = v.clamp(0.0, 1.0);
                        info.has_cutoff_override = true;
                    }
                }
                _ => {}
            }
        }
        info.diffuse_ref = pick_instance_param(pkg, &params, Channel::Diffuse);
        info.normal_ref = pick_instance_param(pkg, &params, Channel::Normal);
        info.emissive_ref = pick_instance_param(pkg, &params, Channel::Emissive);
        info.opacity_ref = pick_instance_param(pkg, &params, Channel::Opacity);
    } else {
        let mut referenced = Vec::new();
        let mut has_diffuse_input = false;
        for (tag, payload) in &tags {
            match tag.name.as_str() {
                "BlendMode" => {
                    if let Some(bm) = parse_ue3_blend(pkg, tag, payload) {
                        info.blend_mode = bm;
                        info.has_blend_override = true;
                    }
                }
                "TwoSided" => {
                    info.two_sided = tag.bool_value;
                    info.has_two_sided_override = true;
                }
                "OpacityMaskClipValue" => {
                    if let Some(v) = f32_value(pkg, payload) {
                        info.alpha_cutoff = v.clamp(0.0, 1.0);
                        info.has_cutoff_override = true;
                    }
                }
                "LightingModel" => {
                    if let Some(unlit) = parse_ue3_unlit(pkg, tag, payload) {
                        info.unlit = unlit;
                        info.has_unlit_override = true;
                    }
                }
                "DiffuseColor" => {
                    has_diffuse_input = true;
                    info.diffuse_ref = input_expression(pkg, payload)
                        .and_then(|e| texture_in_expression(pkg, data, e, Channel::Diffuse, 1));
                }
                "Normal" => {
                    info.normal_ref = input_expression(pkg, payload)
                        .and_then(|e| texture_in_expression(pkg, data, e, Channel::Normal, 1));
                }
                "EmissiveColor" => {
                    info.emissive_ref = input_expression(pkg, payload)
                        .and_then(|e| texture_in_expression(pkg, data, e, Channel::Emissive, 1));
                }
                "OpacityMask" | "Opacity" => {
                    if info.opacity_ref.is_none() {
                        info.opacity_ref = input_expression(pkg, payload)
                            .and_then(|e| texture_in_expression(pkg, data, e, Channel::Opacity, 1));
                    }
                }
                "ReferencedTextures" => referenced = obj_array(pkg, payload),
                _ => {}
            }
        }
        if info.diffuse_ref.is_none() {
            info.diffuse_ref = referenced
                .iter()
                .copied()
                .find(|&t| Channel::Diffuse.looks_like(pkg, t))
                .or_else(|| (!has_diffuse_input).then_some(info.emissive_ref).flatten())
                .or_else(|| referenced.first().copied());
        }
        if info.normal_ref.is_none() {
            info.normal_ref = referenced
                .iter()
                .copied()
                .find(|&t| Channel::Normal.looks_like(pkg, t));
        }
        if !info.has_unlit_override && !has_diffuse_input && info.emissive_ref.is_some() {
            info.unlit = true;
        }
    }

    info.summary = format_summary(&info);
    Some(info)
}

/// Resolve UE3 material metadata following in-package `Parent` chains up to `MAX_DEPTH`.
pub fn read_material_info(pkg: &Package, data: &[u8], reference: i32) -> Option<Ue3MaterialInfo> {
    let mut chain = vec![read_material_info_single(pkg, data, reference)?];
    let mut next = chain[0].parent_ref;
    for _ in 0..MAX_DEPTH {
        let Some(p_ref) = next.filter(|&r| r > 0) else {
            break;
        };
        let Some(parent) = read_material_info_single(pkg, data, p_ref) else {
            break;
        };
        next = parent.parent_ref;
        chain.push(parent);
    }
    let mut merged = chain.pop().expect("non-empty chain");
    while let Some(child) = chain.pop() {
        merged = child.with_parent(&merged);
    }
    Some(merged)
}

/// Object reference of the diffuse texture of material `reference` (an
/// export of `pkg`), if one can be found.
pub fn diffuse_texture(pkg: &Package, data: &[u8], reference: i32) -> Option<i32> {
    channel_source(pkg, data, reference, Channel::Diffuse, 0)?.texture_ref()
}

/// Object reference of the normal map of material `reference`, if any.
pub fn normal_texture(pkg: &Package, data: &[u8], reference: i32) -> Option<i32> {
    channel_source(pkg, data, reference, Channel::Normal, 0)?.texture_ref()
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Channel {
    Diffuse,
    Normal,
    Emissive,
    Opacity,
}

impl Channel {
    /// The material input property.
    fn input(self) -> &'static str {
        match self {
            Channel::Diffuse => "DiffuseColor",
            Channel::Normal => "Normal",
            Channel::Emissive => "EmissiveColor",
            Channel::Opacity => "OpacityMask",
        }
    }

    /// Skip specular and reflection inputs used as masks in material graphs.
    fn accepts_texture(self, pkg: &Package, reference: i32) -> bool {
        let name = object_name(pkg, ObjectRef::from_raw(reference)).to_ascii_lowercase();
        !is_cubemap(pkg, reference, &name)
            && !(if self == Self::Diffuse {
                Self::Normal
            } else {
                Self::Diffuse
            })
            .looks_like(pkg, reference)
            && !name.ends_with("_s")
            && !name.ends_with("_spec")
            && !name.contains("_specular")
    }

    /// Whether texture `reference` is named like this channel's texture.
    fn looks_like(self, pkg: &Package, reference: i32) -> bool {
        let name = object_name(pkg, ObjectRef::from_raw(reference)).to_ascii_lowercase();
        match self {
            Channel::Diffuse => {
                name.ends_with("_d") || name.contains("diffuse") || name.contains("_d_")
            }
            Channel::Normal => {
                name.ends_with("_n") || name.contains("normal") || name.contains("_n_")
            }
            Channel::Emissive => {
                name.ends_with("_e") || name.contains("emissive") || name.contains("glow")
            }
            Channel::Opacity => {
                name.ends_with("_a")
                    || name.ends_with("_alpha")
                    || name.contains("opacity")
                    || name.contains("alphamask")
            }
        }
    }
}

fn pick_instance_param(pkg: &Package, params: &[(String, i32)], channel: Channel) -> Option<i32> {
    let mut candidates = params
        .iter()
        .filter(|(_, texture)| channel.accepts_texture(pkg, *texture));
    let matched = match channel {
        Channel::Diffuse => candidates.find(|(n, tex)| {
            let nl = n.to_ascii_lowercase();
            nl.contains("diffuse")
                || nl.contains("basecolor")
                || nl == "panorama"
                || channel.looks_like(pkg, *tex)
        }),
        Channel::Normal => candidates.find(|(n, tex)| {
            n.to_ascii_lowercase().contains("normal") || channel.looks_like(pkg, *tex)
        }),
        Channel::Emissive => candidates.find(|(n, tex)| {
            let nl = n.to_ascii_lowercase();
            nl.contains("emissive") || nl.contains("glow") || channel.looks_like(pkg, *tex)
        }),
        Channel::Opacity => candidates.find(|(n, tex)| {
            let nl = n.to_ascii_lowercase();
            nl.contains("opacity")
                || nl.contains("alphamask")
                || nl == "alpha"
                || nl == "alpha_mask"
                || channel.looks_like(pkg, *tex)
        }),
    };
    matched.map(|(_, tex)| *tex)
}

fn enum_text(pkg: &Package, tag: &PropTag, payload: &[u8]) -> Option<String> {
    let mut r = PkgReader::new(payload, pkg);
    props::read_enum_value(&mut r, pkg, tag).ok()
}

fn parse_ue3_blend(pkg: &Package, tag: &PropTag, payload: &[u8]) -> Option<BlendMode> {
    let raw = enum_text(pkg, tag, payload)?;
    let up = raw.to_ascii_uppercase();
    if up.contains("MASKED") || up.contains("SOFTMASKED") {
        return Some(BlendMode::Masked);
    }
    if up.contains("TRANSLUCENT") || up.contains("ALPHACOMPOSITE") {
        return Some(BlendMode::Translucent);
    }
    if up.contains("ADDITIVE") {
        return Some(BlendMode::Additive);
    }
    if up.contains("MODULATE") {
        return Some(BlendMode::Modulate);
    }
    if up.contains("OPAQUE") {
        return Some(BlendMode::Opaque);
    }
    match raw.trim().parse::<u8>().ok()? {
        0 => Some(BlendMode::Opaque),
        1 | 6 => Some(BlendMode::Masked),
        2 | 7 | 8 => Some(BlendMode::Translucent),
        3 => Some(BlendMode::Additive),
        4 | 5 => Some(BlendMode::Modulate),
        _ => None,
    }
}

fn parse_ue3_unlit(pkg: &Package, tag: &PropTag, payload: &[u8]) -> Option<bool> {
    let raw = enum_text(pkg, tag, payload)?;
    let up = raw.to_ascii_uppercase();
    if up.contains("UNLIT") {
        return Some(true);
    }
    if up.contains("PHONG") || up.contains("NONDIRECTIONAL") {
        return Some(false);
    }
    match raw.trim().parse::<u8>().ok()? {
        2 => Some(true),
        0 | 1 => Some(false),
        _ => None,
    }
}

fn f32_value(pkg: &Package, payload: &[u8]) -> Option<f32> {
    let raw: [u8; 4] = payload.get(..4)?.try_into().ok()?;
    Some(if pkg.reverse_bytes {
        f32::from_be_bytes(raw)
    } else {
        f32::from_le_bytes(raw)
    })
}

fn is_cubemap(pkg: &Package, reference: i32, name: &str) -> bool {
    // Cooked UT3 packages also store reflection maps in Texture2D exports.
    if name.contains("_cubemaps_") || name.starts_with("cubemap_") {
        return true;
    }
    match ObjectRef::from_raw(reference) {
        ObjectRef::Import(index) => pkg
            .imports
            .get(index as usize)
            .is_some_and(|import| import.class_name.eq_ignore_ascii_case("TextureCube")),
        ObjectRef::Export(index) => pkg.exports.get(index as usize).is_some_and(|export| {
            export_class_name(pkg, export).eq_ignore_ascii_case("TextureCube")
        }),
        ObjectRef::Null => false,
    }
}

pub(crate) enum ChannelSource {
    Texture(i32),
    ImportedParent(i32),
}

impl ChannelSource {
    fn texture_ref(self) -> Option<i32> {
        match self {
            Self::Texture(reference) => Some(reference),
            Self::ImportedParent(_) => None,
        }
    }
}

pub(crate) fn channel_source(
    pkg: &Package,
    data: &[u8],
    reference: i32,
    channel: Channel,
    depth: usize,
) -> Option<ChannelSource> {
    if depth > MAX_DEPTH {
        return None;
    }
    let export_idx = usize::try_from(reference)
        .ok()
        .and_then(|u| u.checked_sub(1))?;
    let export = pkg.exports.get(export_idx)?;
    let class = export_class_name(pkg, export);
    let bytes = export_bytes(pkg, data, reference)?;
    let tags = tagged(pkg, bytes.get(4..)?)?; // skip NetIndex

    if class.eq_ignore_ascii_case("MaterialInstanceConstant") {
        let mut parent = None;
        let mut params = Vec::new();
        for (tag, payload) in &tags {
            match tag.name.as_str() {
                "Parent" => parent = object_value(pkg, payload),
                "TextureParameterValues" => params = texture_parameters(pkg, payload),
                _ => {}
            }
        }
        if let Some(texture) = pick_instance_param(pkg, &params, channel) {
            return Some(ChannelSource::Texture(texture));
        }
        let parent = parent?;
        if parent < 0 {
            return Some(ChannelSource::ImportedParent(parent));
        }
        return channel_source(pkg, data, parent, channel, depth + 1);
    }

    let mut referenced = Vec::new();
    let is_decal = class.eq_ignore_ascii_case("DecalMaterial");
    let mut emissive = None;
    for (tag, payload) in &tags {
        if tag.name == channel.input() {
            if let Some(found) = input_expression(pkg, payload)
                .and_then(|e| texture_in_expression(pkg, data, e, channel, depth + 1))
            {
                return Some(ChannelSource::Texture(found));
            }
        } else if channel == Channel::Opacity && tag.name == "Opacity" {
            if let Some(found) = input_expression(pkg, payload)
                .and_then(|e| texture_in_expression(pkg, data, e, channel, depth + 1))
            {
                return Some(ChannelSource::Texture(found));
            }
        } else if tag.name == "ReferencedTextures" {
            referenced = obj_array(pkg, payload);
        } else if is_decal && tag.name == "EmissiveColor" {
            emissive = input_expression(pkg, payload);
        }
    }
    let candidates = referenced
        .iter()
        .copied()
        .filter(|&t| channel.accepts_texture(pkg, t));
    let named = candidates.clone().find(|&t| channel.looks_like(pkg, t));
    let texture = match channel {
        Channel::Diffuse if is_decal => named
            .or_else(|| {
                candidates.clone().find(|&reference| {
                    let name =
                        object_name(pkg, ObjectRef::from_raw(reference)).to_ascii_lowercase();
                    name.contains("decal") && !name.contains("blend")
                })
            })
            .or_else(|| {
                emissive.and_then(|e| texture_in_expression(pkg, data, e, channel, depth + 1))
            })
            .or_else(|| candidates.into_iter().next()),
        Channel::Diffuse => named.or_else(|| candidates.into_iter().next()),
        Channel::Normal | Channel::Emissive | Channel::Opacity => named,
    }?;
    Some(ChannelSource::Texture(texture))
}

#[derive(Default)]
pub(crate) struct Surface {
    pub blend: BlendMode,
    pub unlit: bool,
    pub two_sided: bool,
    pub alpha_cutoff: Option<f32>,
    pub opacity: Option<OpacityInput>,
    pub beam: Option<Beam>,
    pub fog_sheet: Option<fog_sheet::FogSheet>,
    pub layers: Option<layers::Layers>,
    pub emissive: Option<layers::Program>,
    pub native_channels: Vec<(&'static str, layers::Program)>,
    pub glass_stain: Option<i32>,
    pub glass_layer: Option<surface_mask::GlassLayer>,
    pub reflection_layer: Option<surface_mask::ReflectionLayer>,
    pub specular: Option<Specular>,
}

pub(crate) enum SurfaceSource {
    Material(Surface),
    Parent(i32),
}

pub(crate) enum OpacityInput {
    Constant(f32),
    Texture { reference: i32, channel: usize },
}

fn finite_float(pkg: &Package, bytes: &[u8]) -> Option<f32> {
    PkgReader::new(bytes, pkg)
        .read_f32()
        .ok()
        .filter(|v| v.is_finite())
}

fn property<'a>(fields: &Tagged<'a>, name: &str) -> Option<&'a [u8]> {
    fields
        .iter()
        .find_map(|(tag, p)| (tag.name == name).then_some(*p))
}

fn parameter_name(pkg: &Package, fields: &Tagged<'_>) -> Option<String> {
    let (tag, payload) = fields.iter().find(|(tag, _)| tag.name == "ParameterName")?;
    props::read_fname_value(&mut PkgReader::new(payload, pkg), pkg, tag).ok()
}

fn expression<'a>(pkg: &Package, data: &'a [u8], r: i32) -> Option<(String, Tagged<'a>)> {
    let export = pkg.exports.get(usize::try_from(r).ok()?.checked_sub(1)?)?;
    let fields = tagged(pkg, export_bytes(pkg, data, r)?.get(4..)?)?;
    Some((export_class_name(pkg, export), fields))
}

fn linear_color(pkg: &Package, bytes: &[u8]) -> Option<[f32; 4]> {
    let mut reader = PkgReader::new(bytes, pkg);
    let color = [
        reader.read_f32().ok()?,
        reader.read_f32().ok()?,
        reader.read_f32().ok()?,
        reader.read_f32().ok()?,
    ];
    color.iter().all(|v| v.is_finite()).then_some(color)
}

fn instance_parameter<'a>(
    pkg: &Package,
    mut payload: &'a [u8],
    parameter: &str,
) -> Option<&'a [u8]> {
    let count = PkgReader::new(payload, pkg).read_i32().ok()?;
    payload = payload.get(4..)?;
    for _ in 0..count.clamp(0, 256) {
        let (fields, len) = tagged_len(pkg, payload)?;
        payload = payload.get(len..)?;
        let name = fields.iter().find(|(t, _)| t.name == "ParameterName");
        if name.is_some_and(|(t, p)| {
            props::read_fname_value(&mut PkgReader::new(p, pkg), pkg, t)
                .is_ok_and(|name| name == parameter)
        }) {
            return fields
                .into_iter()
                .find_map(|(t, p)| (t.name == "ParameterValue").then_some(p));
        }
    }
    None
}

pub(crate) fn apply_beam_overrides(beam: &mut Beam, pkg: &Package, data: &[u8], reference: i32) {
    let Some(fields) = export_bytes(pkg, data, reference)
        .and_then(|b| b.get(4..))
        .and_then(|b| tagged(pkg, b))
    else {
        return;
    };
    if let Some(values) = property(&fields, "VectorParameterValues") {
        if let Some(color) = instance_parameter(pkg, values, &beam.color_parameter)
            .and_then(|payload| linear_color(pkg, payload))
        {
            beam.color = color;
        }
    }
    if let Some(values) = property(&fields, "ScalarParameterValues") {
        let get = |name| instance_parameter(pkg, values, name).and_then(|p| finite_float(pkg, p));
        if let Some(opacity) = get(&beam.opacity_parameter).filter(|v| *v >= 0.0) {
            beam.opacity = opacity;
        }
        if let Some(distance) = get(&beam.distance_parameter).filter(|v| *v > 0.0) {
            beam.distance = distance;
        }
    }
}

/// Read the base material and bind its graph to the instance's static parameters.
pub(crate) fn surface_source(
    pkg: &Package,
    data: &[u8],
    reference: i32,
    static_parameters: Option<&static_parameters::StaticParameters>,
) -> Option<SurfaceSource> {
    let export = pkg.exports.get(usize::try_from(reference - 1).ok()?)?;
    let class = export_class_name(pkg, export);
    let is_base = matches!(class.as_str(), "Material" | "DecalMaterial");
    if !is_base && !class.starts_with("MaterialInstance") {
        return None;
    }
    let tags = tagged(pkg, export_bytes(pkg, data, reference)?.get(4..)?)?;
    if !is_base {
        let (_, payload) = tags.iter().find(|(t, _)| t.name == "Parent")?;
        return object_value(pkg, payload)
            .filter(|r| *r != 0)
            .map(SurfaceSource::Parent);
    }

    let mut surface = Surface::default();
    let name = export.object_name.to_ascii_lowercase();
    let is_fog_sheet = name == "m_ev_fogsheet_master_01";
    let is_window = name.starts_with("m_hu_deck_sm_fwindow_glass");
    let mut phong = true;
    let mut opacity = None;
    let mut opacity_mask = None;
    for (tag, payload) in &tags {
        let mut reader = PkgReader::new(payload, pkg);
        match tag.name.as_str() {
            "BlendMode" => {
                if let Ok(value) = props::read_enum_value(&mut reader, pkg, tag) {
                    surface.blend = match value.as_str() {
                        "1" | "BLEND_Masked" => BlendMode::Masked,
                        "2" | "BLEND_Translucent" => BlendMode::Translucent,
                        "3" | "BLEND_Additive" => BlendMode::Additive,
                        "4" | "BLEND_Modulate" => BlendMode::Modulate,
                        _ => BlendMode::Opaque,
                    };
                }
            }
            "LightingModel" => {
                if let Ok(value) = props::read_enum_value(&mut reader, pkg, tag) {
                    surface.unlit = matches!(value.as_str(), "2" | "MLM_Unlit");
                    phong = matches!(value.as_str(), "0" | "MLM_Phong");
                }
            }
            "TwoSided" => surface.two_sided = tag.bool_value,
            "OpacityMaskClipValue" => {
                surface.alpha_cutoff = props::read_f32_value(&mut reader, tag)
                    .ok()
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 1.0));
            }
            "Expressions" if is_fog_sheet => {
                surface.fog_sheet = Some(fog_sheet::FogSheet::from_expressions(pkg, data, payload));
            }
            "ReferencedTextures" if is_window => {
                surface.glass_stain = obj_array(pkg, payload).into_iter().find(|&r| {
                    object_name(pkg, ObjectRef::from_raw(r))
                        .eq_ignore_ascii_case("T_ASC_Base_BSP_Plaster_S")
                });
            }
            "Opacity" => opacity = Some(*payload),
            "OpacityMask" => opacity_mask = Some(*payload),
            _ => {}
        }
    }
    if class == "DecalMaterial" && surface.unlit {
        let coverage = if surface.blend == BlendMode::Masked {
            "OpacityMask"
        } else {
            "Opacity"
        };
        surface.emissive =
            layers::read_emissive(pkg, data, &tags, Some(coverage), static_parameters);
    } else if surface.blend == BlendMode::Opaque {
        surface.emissive = layers::read_emissive(pkg, data, &tags, None, static_parameters)
            .or_else(|| {
                (!surface.unlit)
                    .then(|| layers::read_animated_diffuse(pkg, data, &tags, static_parameters))
                    .flatten()
            });
    } else if surface.blend == BlendMode::Additive && surface.unlit {
        surface.emissive =
            layers::read_emissive(pkg, data, &tags, Some("Opacity"), static_parameters);
    }
    if surface.blend == BlendMode::Translucent && surface.unlit {
        surface.beam = beam::read(pkg, data, &tags);
    }
    if surface.blend == BlendMode::Translucent
        && tags
            .iter()
            .any(|(tag, _)| tag.name == "bUsesDistortion" && tag.bool_value)
    {
        surface.glass_layer = surface_mask::glass(pkg, data, &tags);
        if surface.glass_layer.is_none() {
            surface.emissive =
                layers::read_distorted_translucency(pkg, data, &tags, static_parameters);
        }
    }
    if surface.unlit
        && surface.emissive.is_none()
        && surface.beam.is_none()
        && surface.fog_sheet.is_none()
        && surface.glass_layer.is_none()
        && matches!(surface.blend, BlendMode::Translucent | BlendMode::Masked)
    {
        let coverage = if surface.blend == BlendMode::Masked {
            "OpacityMask"
        } else {
            "Opacity"
        };
        surface.emissive =
            layers::read_emissive(pkg, data, &tags, Some(coverage), static_parameters);
    }
    if surface.blend == BlendMode::Opaque && !surface.unlit {
        surface.reflection_layer = surface_mask::reflection(pkg, data, &tags);
    }
    let input = match surface.blend {
        BlendMode::Opaque => None,
        BlendMode::Masked => opacity_mask,
        _ => opacity,
    };
    surface.opacity = input.and_then(|payload| simple_opacity(pkg, data, payload));
    if surface.blend == BlendMode::Opaque && !surface.unlit {
        surface.layers = layers::read(pkg, data, &tags, static_parameters);
    }
    if phong && surface.blend == BlendMode::Opaque {
        surface.specular = specular::read(pkg, data, &tags);
    }
    if matches!(surface.blend, BlendMode::Opaque | BlendMode::Masked) && !surface.unlit {
        surface.native_channels = layers::read_native_channels(
            pkg,
            data,
            &tags,
            static_parameters,
            surface.emissive.as_ref().is_none_or(|graph| !graph.diffuse),
            phong && surface.blend == BlendMode::Opaque,
        );
    } else if surface.blend == BlendMode::Translucent && surface.glass_layer.is_none() {
        surface.native_channels =
            layers::read_native_channels(pkg, data, &tags, static_parameters, false, false);
    }
    if !surface.unlit && surface.glass_layer.is_none() && surface.emissive.is_none() {
        if let Some(program) = input
            .filter(|_| surface.opacity.is_none())
            .and_then(|input| layers::read_native_coverage(pkg, data, input, static_parameters))
        {
            let channel = if surface.blend == BlendMode::Masked {
                "opacity_mask"
            } else {
                "opacity"
            };
            surface.native_channels.push((channel, program));
        }
    }
    Some(SurfaceSource::Material(surface))
}

fn simple_opacity(pkg: &Package, data: &[u8], payload: &[u8]) -> Option<OpacityInput> {
    let fields = tagged(pkg, payload)?;
    let field_enabled = |name| {
        fields
            .iter()
            .find(|(t, _)| t.name == name)
            .is_some_and(|(t, p)| {
                t.bool_value || object_value(pkg, p).is_some_and(|value| value != 0)
            })
    };
    if field_enabled("UseConstant") || field_enabled("bUseConstant") {
        let (_, payload) = fields.iter().find(|(t, _)| t.name == "Constant")?;
        let value = PkgReader::new(payload, pkg).read_f32().ok()?;
        return value
            .is_finite()
            .then_some(OpacityInput::Constant(value.clamp(0.0, 1.0)));
    }
    let expr = input_expression(pkg, payload)?;
    let export = pkg.exports.get((expr - 1) as usize)?;
    if export_class_name(pkg, export) != "MaterialExpressionTextureSample" {
        return None;
    }
    let tags = tagged(pkg, export_bytes(pkg, data, expr)?.get(4..)?)?;
    if tags
        .iter()
        .any(|(t, p)| t.name == "Coordinates" && input_expression(pkg, p).is_some())
    {
        return None;
    }
    let (_, texture) = tags.iter().find(|(t, _)| t.name == "Texture")?;
    let reference = object_value(pkg, texture).filter(|&r| r != 0)?;
    let channel = ["MaskR", "MaskG", "MaskB", "MaskA"]
        .iter()
        .position(|name| field_enabled(name))
        .unwrap_or(0);
    Some(OpacityInput::Texture { reference, channel })
}

/// Follow an expression graph to the first texture sample's `Texture`.
fn texture_in_expression(
    pkg: &Package,
    data: &[u8],
    reference: i32,
    channel: Channel,
    depth: usize,
) -> Option<i32> {
    if depth > MAX_DEPTH || reference <= 0 {
        return None;
    }
    let export = pkg.exports.get((reference - 1) as usize)?;
    let class = export_class_name(pkg, export);
    let bytes = export_bytes(pkg, data, reference)?;
    let tags = tagged(pkg, bytes.get(4..)?)?;
    if class.starts_with("MaterialExpressionTextureSample") {
        return tags
            .iter()
            .find(|(t, _)| t.name == "Texture")
            .and_then(|(_, p)| object_value(pkg, p))
            .filter(|&t| t != 0 && channel.accepts_texture(pkg, t));
    }
    let mut candidates = tags
        .iter()
        .filter(|(t, _)| t.is_type("StructProperty"))
        .filter_map(|(_, p)| input_expression(pkg, p))
        .filter_map(|e| texture_in_expression(pkg, data, e, channel, depth + 1));
    let first = candidates.next()?;
    if !channel.looks_like(pkg, first) {
        candidates
            .find(|&texture| channel.looks_like(pkg, texture))
            .or(Some(first))
    } else {
        Some(first)
    }
}

/// The `Expression` object of a tagged `*MaterialInput`/`ExpressionInput`.
fn input_expression(pkg: &Package, payload: &[u8]) -> Option<i32> {
    tagged(pkg, payload)?
        .iter()
        .find(|(t, _)| t.name == "Expression")
        .and_then(|(_, p)| object_value(pkg, p))
        .filter(|&e| e > 0)
}

/// `TArray<FTextureParameterValue>`: count, then one tagged list per element.
pub(crate) fn texture_parameter_override(
    pkg: &Package,
    data: &[u8],
    reference: i32,
    name: &str,
) -> Option<i32> {
    let fields = tagged(pkg, export_bytes(pkg, data, reference)?.get(4..)?)?;
    texture_parameters(pkg, property(&fields, "TextureParameterValues")?)
        .into_iter()
        .find_map(|(parameter, value)| parameter.eq_ignore_ascii_case(name).then_some(value))
}

fn texture_parameters(pkg: &Package, payload: &[u8]) -> Vec<(String, i32)> {
    let mut out = Vec::new();
    let mut r = PkgReader::new(payload, pkg);
    let Ok(count) = r.read_i32() else {
        return out;
    };
    for _ in 0..count.clamp(0, 256) {
        let (mut name, mut value) = (String::new(), 0);
        loop {
            let Ok(Some(tag)) = props::read_tag(&mut r, pkg) else {
                break;
            };
            let start = r.pos();
            if tag.name == "ParameterName" {
                name = props::read_fname_value(&mut r, pkg, &tag).unwrap_or_default();
            } else if tag.name == "ParameterValue" {
                value = r.read_i32().unwrap_or(0);
            }
            if r.seek(start).is_err() || props::skip_value(&mut r, &tag).is_err() {
                return out;
            }
        }
        if value != 0 {
            out.push((name, value));
        }
    }
    out
}

pub(super) fn export_bytes<'a>(pkg: &Package, data: &'a [u8], reference: i32) -> Option<&'a [u8]> {
    let export_idx = usize::try_from(reference)
        .ok()
        .and_then(|u| u.checked_sub(1))?;
    let export = pkg.exports.get(export_idx)?;
    let start = export.serial_offset.max(0) as usize;
    data.get(start..start + export.serial_size.max(0) as usize)
}

/// Tags with their payload bytes.
pub(super) type Tagged<'a> = Vec<(PropTag, &'a [u8])>;

/// Read a tagged property list, returning each tag with its payload bytes.
pub(super) fn tagged<'a>(pkg: &Package, bytes: &'a [u8]) -> Option<Tagged<'a>> {
    tagged_len(pkg, bytes).map(|(tags, _)| tags)
}

/// [`tagged`] plus the byte length of the list, its "None" terminator
/// included (for struct elements packed back to back in an array).
pub(super) fn tagged_len<'a>(pkg: &Package, bytes: &'a [u8]) -> Option<(Tagged<'a>, usize)> {
    let mut r = PkgReader::new(bytes, pkg);
    let mut out = Vec::new();
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        let start = r.pos() as usize;
        let len = if tag.is_type("BoolProperty") {
            0
        } else {
            usize::try_from(tag.size).ok()?
        };
        let payload = bytes.get(start..start + len)?;
        r.seek((start + len) as u64).ok()?;
        out.push((tag, payload));
    }
    Some((out, r.pos() as usize))
}

fn object_value(pkg: &Package, payload: &[u8]) -> Option<i32> {
    let raw: [u8; 4] = payload.get(..4)?.try_into().ok()?;
    Some(if pkg.reverse_bytes {
        i32::from_be_bytes(raw)
    } else {
        i32::from_le_bytes(raw)
    })
}

fn obj_array(pkg: &Package, payload: &[u8]) -> Vec<i32> {
    payload
        .get(4..)
        .unwrap_or_default()
        .chunks_exact(4)
        .map(|c| {
            let raw = [c[0], c[1], c[2], c[3]];
            if pkg.reverse_bytes {
                i32::from_be_bytes(raw)
            } else {
                i32::from_le_bytes(raw)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package::{
        ExportEntry, ImportEntry, NameTableEntry, PackageHeader, PACKAGE_FILE_TAG,
    };

    fn test_pkg(names: Vec<String>, exports: Vec<ExportEntry>) -> Package {
        let header = PackageHeader {
            tag: PACKAGE_FILE_TAG,
            generation: crate::package::EngineGeneration::Ue3,
            version: 512,
            licensee_version: 0,
            legacy_file_version: 0,
            file_version_ue4: 0,
            file_version_ue5: 0,
            total_header_size: 0,
            custom_versions: Vec::new(),
            folder_name: String::new(),
            package_flags: 0,
            name_count: names.len() as i32,
            name_offset: 0,
            export_count: exports.len() as i32,
            export_offset: 0,
            import_count: 2,
            import_offset: 0,
            depends_offset: None,
            guid: None,
            generations: Vec::new(),
            engine_version: None,
            cooker_version: None,
            compression_flags: None,
            compressed_chunks: Vec::new(),
            bulk_data_start_offset: 0,
            unversioned: false,
            soft_object_path_count: 0,
        };
        Package {
            header,
            names: names
                .into_iter()
                .map(|name| NameTableEntry {
                    name,
                    ..Default::default()
                })
                .collect(),
            imports: vec![
                ImportEntry {
                    class_package: "Core".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "Material".into(),
                },
                ImportEntry {
                    class_package: "Core".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Null,
                    object_name: "MaterialInstanceConstant".into(),
                },
            ],
            exports,
            reverse_bytes: false,
            source_dir: None,
        }
    }

    fn push_tag(buf: &mut Vec<u8>, name_idx: i32, type_idx: i32, size: i32, extra: &[u8]) {
        buf.extend_from_slice(&name_idx.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&type_idx.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.extend_from_slice(&size.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes()); // array_index
        buf.extend_from_slice(extra);
    }

    #[test]
    fn reads_opaque_emission_with_signed_uv_transform_and_desaturation() {
        let names = [
            "None",
            "StructProperty",
            "ObjectProperty",
            "FloatProperty",
            "ByteProperty",
            "LightingModel",
            "EmissiveColor",
            "Expression",
            "Input",
            "A",
            "B",
            "Texture",
            "Coordinates",
            "R",
            "G",
            "BoolProperty",
            "NameProperty",
            "ParameterName",
            "DefaultValue",
            "ExpressionGUID",
            "EnableFullEmission",
            "bHasStaticPermutationResource",
            "Parent",
        ];
        let id = |name| names.iter().position(|&n| n == name).unwrap() as i32;
        let object = |buf: &mut Vec<u8>, name, reference: i32| {
            push_tag(
                buf,
                id(name),
                id("ObjectProperty"),
                4,
                &reference.to_le_bytes(),
            );
        };
        let input = |buf: &mut Vec<u8>, name, reference| {
            let mut payload = Vec::new();
            object(&mut payload, "Expression", reference);
            payload.extend([0; 8]);
            let mut extra = id("Input").to_le_bytes().to_vec();
            extra.extend(0_i32.to_le_bytes());
            extra.extend(&payload);
            push_tag(
                buf,
                id(name),
                id("StructProperty"),
                payload.len() as i32,
                &extra,
            );
        };
        let value = |buf: &mut Vec<u8>, name, v: f32| {
            push_tag(buf, id(name), id("FloatProperty"), 4, &v.to_le_bytes());
        };

        let mut data = Vec::new();
        let mut exports = Vec::new();
        let mut export = |class, mut bytes: Vec<u8>| {
            bytes.extend([0; 8]);
            exports.push(ExportEntry {
                object_name: format!("Fixture{}", exports.len() + 1),
                class: ObjectRef::Import(class),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                flags: 0,
                serial_size: bytes.len() as i64,
                serial_offset: data.len() as i64,
            });
            data.extend(bytes);
        };
        let mut material = vec![0; 4];
        push_tag(
            &mut material,
            id("LightingModel"),
            id("ByteProperty"),
            1,
            &[2],
        );
        input(&mut material, "EmissiveColor", 11);
        export(0, material);

        for (class, a, b) in [(2, 3, 5), (3, 4, 0)] {
            let mut bytes = vec![0; 4];
            if b == 0 {
                input(&mut bytes, "Input", a);
            } else {
                input(&mut bytes, "A", a);
                input(&mut bytes, "B", b);
            }
            export(class, bytes);
        }
        let mut first = vec![0; 4];
        object(&mut first, "Texture", 20);
        export(4, first);
        let mut second = vec![0; 4];
        object(&mut second, "Texture", 21);
        input(&mut second, "Coordinates", 6);
        export(4, second);
        for (class, a, b) in [(2, 7, 9), (5, 8, 10)] {
            let mut bytes = vec![0; 4];
            input(&mut bytes, "A", a);
            input(&mut bytes, "B", b);
            export(class, bytes);
        }
        export(6, vec![0; 4]);
        for [r, g] in [[-2.0, -0.5], [16.0, 3.0]] {
            let mut bytes = vec![0; 4];
            value(&mut bytes, "R", r);
            value(&mut bytes, "G", g);
            export(7, bytes);
        }
        let guid = [37; 16];
        let mut switch = vec![0; 4];
        input(&mut switch, "A", 2);
        input(&mut switch, "B", 4);
        let mut name = id("EnableFullEmission").to_le_bytes().to_vec();
        name.extend(0_i32.to_le_bytes());
        push_tag(
            &mut switch,
            id("ParameterName"),
            id("NameProperty"),
            8,
            &name,
        );
        push_tag(
            &mut switch,
            id("DefaultValue"),
            id("BoolProperty"),
            0,
            &1_i32.to_le_bytes(),
        );
        let mut guid_payload = id("ExpressionGUID").to_le_bytes().to_vec();
        guid_payload.extend(0_i32.to_le_bytes());
        guid_payload.extend(guid);
        push_tag(
            &mut switch,
            id("ExpressionGUID"),
            id("StructProperty"),
            16,
            &guid_payload,
        );
        export(8, switch);

        for enabled in [false, true] {
            let mut instance = vec![0; 4];
            object(&mut instance, "Parent", 1);
            push_tag(
                &mut instance,
                id("bHasStaticPermutationResource"),
                id("BoolProperty"),
                0,
                &1_i32.to_le_bytes(),
            );
            instance.extend([0; 8]); // end of tagged properties
            instance.extend([17; 24]); // material resource
            instance.extend([23; 16]); // base material ID
            instance.extend(1_i32.to_le_bytes());
            instance.extend(&name);
            instance.extend(i32::from(enabled).to_le_bytes());
            instance.extend(1_i32.to_le_bytes()); // bOverride
            instance.extend(guid);
            instance.extend(0_i32.to_le_bytes()); // no component masks
            exports.push(ExportEntry {
                object_name: format!("Instance{enabled}"),
                class: ObjectRef::Import(1),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                flags: 0,
                serial_size: instance.len() as i64,
                serial_offset: data.len() as i64,
            });
            data.extend(instance);
        }

        let mut pkg = test_pkg(names.iter().map(|name| name.to_string()).collect(), exports);
        pkg.imports.extend(
            [
                "Add",
                "Desaturation",
                "TextureSample",
                "Multiply",
                "TextureCoordinate",
                "Constant2Vector",
                "StaticSwitchParameter",
            ]
            .into_iter()
            .map(|name| ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: format!("MaterialExpression{name}"),
            }),
        );
        let defaults = static_parameters::StaticParameters::default();
        let SurfaceSource::Material(surface) =
            surface_source(&pkg, &data, 1, Some(&defaults)).unwrap()
        else {
            panic!("expected an opaque emissive material");
        };
        let graph = surface.emissive.unwrap();
        assert_eq!(graph.samples.len(), 2);
        assert_eq!(graph.samples[1].tiling, [16.0, 3.0]);
        assert_eq!(graph.samples[1].offset, [-2.0, -0.5]);
        assert_eq!(
            serde_json::to_value(graph.root).unwrap(),
            serde_json::json!({"add": [{"desaturate": [
                {"sample": 0}, {"constant": ([1.0; 4])}, [0.3f32, 0.59f32, 0.11f32]
            ]}, {"sample": 1}]})
        );
        let mut overrides = static_parameters::read_instance(&pkg, &data, 12).unwrap();
        overrides.inherit(static_parameters::read_instance(&pkg, &data, 13).unwrap());
        let SurfaceSource::Material(surface) =
            surface_source(&pkg, &data, 1, Some(&overrides)).unwrap()
        else {
            panic!("expected the overridden opaque material");
        };
        let graph = surface.emissive.unwrap();
        assert_eq!(graph.samples.len(), 1);
        assert_eq!(graph.samples[0].reference, 20);
        assert_eq!(
            serde_json::to_value(graph.root).unwrap(),
            serde_json::json!({"sample": 0})
        );
    }

    #[test]
    fn reads_three_layers_and_an_inherited_texture_parameter() {
        let names = [
            "None",
            "StructProperty",
            "ObjectProperty",
            "NameProperty",
            "ArrayProperty",
            "Input",
            "DiffuseColor",
            "Expression",
            "A",
            "B",
            "Alpha",
            "Texture",
            "ParameterName",
            "ParameterValue",
            "TextureParameterValues",
            "Detail",
        ];
        let id = |name| names.iter().position(|&n| n == name).unwrap() as i32;
        let object = |buf: &mut Vec<u8>, name, reference: i32| {
            push_tag(
                buf,
                id(name),
                id("ObjectProperty"),
                4,
                &reference.to_le_bytes(),
            );
        };
        let name_prop = |buf: &mut Vec<u8>, name, value| {
            let mut payload = id(value).to_le_bytes().to_vec();
            payload.extend(0_i32.to_le_bytes());
            push_tag(buf, id(name), id("NameProperty"), 8, &payload);
        };
        let input = |buf: &mut Vec<u8>, name, expression| {
            let mut payload = Vec::new();
            object(&mut payload, "Expression", expression);
            payload.extend([0; 8]);
            let mut extra = id("Input").to_le_bytes().to_vec();
            extra.extend(0_i32.to_le_bytes());
            extra.extend(&payload);
            push_tag(
                buf,
                id(name),
                id("StructProperty"),
                payload.len() as i32,
                &extra,
            );
        };

        let mut data = Vec::new();
        let mut exports = Vec::new();
        let mut export = |class, mut bytes: Vec<u8>| {
            bytes.extend([0; 8]);
            exports.push(ExportEntry {
                object_name: format!("LayerFixture{}", exports.len() + 1),
                class: ObjectRef::Import(class),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                flags: 0,
                serial_size: bytes.len() as i64,
                serial_offset: data.len() as i64,
            });
            data.extend(bytes);
        };
        let mut material = vec![0; 4];
        input(&mut material, "DiffuseColor", 2);
        export(0, material);
        for (a, b) in [(3, 6), (4, 5)] {
            let mut mix = vec![0; 4];
            input(&mut mix, "A", a);
            input(&mut mix, "B", b);
            input(&mut mix, "Alpha", 7);
            export(2, mix);
        }
        for r in 21..=24 {
            let mut sample = vec![0; 4];
            object(&mut sample, "Texture", r);
            if r == 23 {
                name_prop(&mut sample, "ParameterName", "Detail");
            }
            export(if r == 23 { 4 } else { 3 }, sample);
        }
        let mut instance = vec![0; 4];
        let mut overrides = 1_i32.to_le_bytes().to_vec();
        name_prop(&mut overrides, "ParameterName", "Detail");
        object(&mut overrides, "ParameterValue", 25);
        overrides.extend([0; 8]);
        push_tag(
            &mut instance,
            id("TextureParameterValues"),
            id("ArrayProperty"),
            overrides.len() as i32,
            &overrides,
        );
        export(1, instance);
        let mut pkg = test_pkg(names.into_iter().map(str::to_string).collect(), exports);
        pkg.imports.extend(
            [
                "LinearInterpolate",
                "TextureSample",
                "TextureSampleParameter2D",
            ]
            .map(|class| ImportEntry {
                class_package: "Core".into(),
                class_name: "Class".into(),
                outer: ObjectRef::Null,
                object_name: format!("MaterialExpression{class}"),
            }),
        );

        let Some(SurfaceSource::Material(surface)) = surface_source(&pkg, &data, 1, None) else {
            panic!("expected layered material");
        };
        let mut color = surface.layers.unwrap().color.unwrap();
        assert_eq!(color.mixes, 2);
        let samples: Vec<_> = color
            .samples
            .iter()
            .map(|sample| sample.reference)
            .collect();
        assert_eq!(samples, [21, 22, 24, 23, 24]);
        let mut overridden = Vec::new();
        color.apply_instance(&pkg, &data, 8, |slot, reference| {
            overridden.push((slot, reference))
        });
        assert_eq!(overridden, [(3, 25)]);
    }

    #[test]
    fn reads_blend_two_sided_cutoff_unlit_and_mic_inheritance() {
        let names = vec![
            "None".into(),                                  // 0
            "Material".into(),                              // 1
            "MaterialInstanceConstant".into(),              // 2
            "ByteProperty".into(),                          // 3
            "BoolProperty".into(),                          // 4
            "FloatProperty".into(),                         // 5
            "ObjectProperty".into(),                        // 6
            "BlendMode".into(),                             // 7
            "TwoSided".into(),                              // 8
            "OpacityMaskClipValue".into(),                  // 9
            "LightingModel".into(),                         // 10
            "Parent".into(),                                // 11
            "StructProperty".into(),                        // 12
            "BasePropertyOverrides".into(),                 // 13
            "MaterialInstanceBasePropertyOverrides".into(), // 14
            "bOverride_BlendMode".into(),                   // 15
        ];

        // Export 1: Material (Masked, TwoSided, clip=0.25, MLM_Unlit byte 2)
        let mut mat_bytes = vec![0u8; 4]; // NetIndex
        push_tag(&mut mat_bytes, 7, 3, 1, &[1u8]); // BlendMode = 1 (Masked)
        push_tag(&mut mat_bytes, 8, 4, 0, &[1, 0, 0, 0]); // TwoSided = true (version 512 bool i32)
        push_tag(&mut mat_bytes, 9, 5, 4, &0.25f32.to_le_bytes());
        push_tag(&mut mat_bytes, 10, 3, 1, &[2u8]); // LightingModel = 2 (MLM_Unlit)
        mat_bytes.extend_from_slice(&0i32.to_le_bytes());
        mat_bytes.extend_from_slice(&0i32.to_le_bytes());

        // Export 2: MIC inheriting TwoSided + Unlit + clip from Parent (Export 1), overriding BlendMode -> Translucent (2)
        let mut bpo_bytes = Vec::new();
        push_tag(&mut bpo_bytes, 15, 4, 0, &[1, 0, 0, 0]); // bOverride_BlendMode = true
        push_tag(&mut bpo_bytes, 7, 3, 1, &[2u8]); // BlendMode = 2 (Translucent)
        bpo_bytes.extend_from_slice(&0i32.to_le_bytes());
        bpo_bytes.extend_from_slice(&0i32.to_le_bytes());

        let mut mic_bytes = vec![0u8; 4]; // NetIndex
        push_tag(&mut mic_bytes, 11, 6, 4, &1i32.to_le_bytes()); // Parent = Export 1
                                                                 // StructProperty carries StructName after array_index.
        let mut s_hdr = Vec::new();
        s_hdr.extend_from_slice(&14i32.to_le_bytes());
        s_hdr.extend_from_slice(&0i32.to_le_bytes());
        s_hdr.extend_from_slice(&bpo_bytes);
        push_tag(&mut mic_bytes, 13, 12, bpo_bytes.len() as i32, &s_hdr);
        mic_bytes.extend_from_slice(&0i32.to_le_bytes());
        mic_bytes.extend_from_slice(&0i32.to_le_bytes());

        let mut data = Vec::new();
        let off1 = data.len() as i64;
        data.extend_from_slice(&mat_bytes);
        let off2 = data.len() as i64;
        data.extend_from_slice(&mic_bytes);

        let exports = vec![
            ExportEntry {
                object_name: "M_Base".into(),
                class: ObjectRef::Import(0),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                flags: 0,
                serial_size: mat_bytes.len() as i64,
                serial_offset: off1,
            },
            ExportEntry {
                object_name: "MI_Child".into(),
                class: ObjectRef::Import(1),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                flags: 0,
                serial_size: mic_bytes.len() as i64,
                serial_offset: off2,
            },
        ];
        let pkg = test_pkg(names, exports);

        let base = read_material_info(&pkg, &data, 1).unwrap();
        assert_eq!(base.blend_mode, BlendMode::Masked);
        assert!(base.two_sided);
        assert!((base.alpha_cutoff - 0.25).abs() < 1e-6);
        assert!(base.unlit);

        let child = read_material_info(&pkg, &data, 2).unwrap();
        assert_eq!(child.blend_mode, BlendMode::Translucent);
        assert!(child.two_sided);
        assert!((child.alpha_cutoff - 0.25).abs() < 1e-6);
        assert!(child.unlit);
    }
}
