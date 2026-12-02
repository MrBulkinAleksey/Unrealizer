//! UE3 material -> diffuse and normal texture lookup.
//!
//! A `Material`'s `DiffuseColor` input is a tagged struct whose `Expression`
//! points at a material-expression export; the diffuse texture is the first
//! `MaterialExpressionTextureSample*` reached by following expression inputs
//! (`A`, `B`, `Input`, ...). When the graph yields nothing, the material's
//! `ReferencedTextures` list is searched for a `_D`/`Diffuse` name. A
//! `MaterialInstanceConstant` prefers a diffuse-looking texture parameter and
//! otherwise defers to its `Parent`. Normal maps are found the same way
//! from the `Normal` input, `normal`-named parameters and `_N` names.

use crate::assets::common::{export_class_name, object_name, PkgReader};
use crate::ir::material::BlendMode;
use crate::package::{ObjectRef, Package};

use super::props::{self, PropTag};

const MAX_DEPTH: usize = 8;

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
}

impl Channel {
    /// The material input property.
    fn input(self) -> &'static str {
        match self {
            Channel::Diffuse => "DiffuseColor",
            Channel::Normal => "Normal",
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
        let (suffix, word) = match self {
            Channel::Diffuse => ("_d", "diffuse"),
            Channel::Normal => ("_n", "normal"),
        };
        name.ends_with(suffix) || name.contains(word) || name.contains(&format!("{suffix}_"))
    }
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
    let export = pkg.exports.get(usize::try_from(reference - 1).ok()?)?;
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
        let word = match channel {
            Channel::Diffuse => "diffuse",
            Channel::Normal => "normal",
        };
        let pick = params.iter().find(|(name, tex)| {
            channel.accepts_texture(pkg, *tex)
                && (name.to_ascii_lowercase().contains(word) || channel.looks_like(pkg, *tex))
        });
        if let Some((_, texture)) = pick {
            return Some(ChannelSource::Texture(*texture));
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
        Channel::Normal => named,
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
}

pub(crate) enum SurfaceSource {
    Material(Surface),
    Parent(i32),
}

pub(crate) enum OpacityInput {
    Constant(f32),
    Texture { reference: i32, channel: usize },
}

/// The render state lives on the base material, even when the mesh uses an
/// instance. Parameter overrides on more complex inputs are not evaluated.
pub(crate) fn surface_source(pkg: &Package, data: &[u8], reference: i32) -> Option<SurfaceSource> {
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
                surface.unlit = props::read_enum_value(&mut reader, pkg, tag)
                    .is_ok_and(|value| value == "MLM_Unlit");
            }
            "TwoSided" => surface.two_sided = tag.bool_value,
            "OpacityMaskClipValue" => {
                surface.alpha_cutoff = props::read_f32_value(&mut reader, tag)
                    .ok()
                    .filter(|v| v.is_finite())
                    .map(|v| v.clamp(0.0, 1.0));
            }
            "Opacity" => opacity = Some(*payload),
            "OpacityMask" => opacity_mask = Some(*payload),
            _ => {}
        }
    }
    let input = match surface.blend {
        BlendMode::Opaque => None,
        BlendMode::Masked => opacity_mask,
        _ => opacity,
    };
    surface.opacity = input.and_then(|payload| simple_opacity(pkg, data, payload));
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
    let export = pkg.exports.get(usize::try_from(reference - 1).ok()?)?;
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
