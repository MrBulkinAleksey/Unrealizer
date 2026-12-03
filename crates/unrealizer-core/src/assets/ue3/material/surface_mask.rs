//! A shared UV0 mask sample and two view-dependent UE3 layer patterns.
use super::{expression, finite_float, input_expression, object_value, property, tagged, Tagged};
use crate::package::Package;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct MaskSample {
    pub reference: i32,
    pub channel: usize,
}

pub(crate) struct GlassLayer {
    pub mask: MaskSample,
    pub gain: Option<f32>,
    pub bias: f32,
    pub stain_gain: Option<f32>,
    pub distortion: GlassDistortion,
    pub damage: Option<(i32, f32)>,
}

pub(crate) enum GlassDistortion {
    DirtRamp(f32),
    NormalChannel(MaskSample),
}

pub(crate) struct ReflectionLayer {
    pub mask: MaskSample,
    pub uses_base: bool,
    pub reflection: i32,
    pub strength: f32,
}

fn enabled(pkg: &Package, fields: &Tagged<'_>, name: &str) -> bool {
    fields.iter().any(|(t, p)| {
        t.name == name && (t.bool_value || object_value(pkg, p).is_some_and(|v| v != 0))
    })
}

fn mask_sample(pkg: &Package, data: &[u8], input: &[u8]) -> Option<MaskSample> {
    let fields = tagged(pkg, input)?;
    let channels = ["MaskR", "MaskG", "MaskB", "MaskA"].map(|name| enabled(pkg, &fields, name));
    if channels.iter().filter(|&&value| value).count() != 1 {
        return None;
    }
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if class != "MaterialExpressionTextureSample"
        || property(&fields, "Coordinates")
            .and_then(|b| input_expression(pkg, b))
            .is_some()
    {
        return None;
    }
    Some(MaskSample {
        reference: object_value(pkg, property(&fields, "Texture")?)?,
        channel: channels.iter().position(|&value| value)?,
    })
}

fn constant(pkg: &Package, data: &[u8], input: &[u8]) -> Option<f32> {
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if class != "MaterialExpressionConstant" {
        return None;
    }
    property(&fields, "R").map_or(Some(0.0), |b| finite_float(pkg, b))
}

fn ramp(pkg: &Package, data: &[u8], input: &[u8]) -> Option<(MaskSample, f32)> {
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if class != "MaterialExpressionLinearInterpolate" {
        return None;
    }
    let mask = mask_sample(pkg, data, property(&fields, "Alpha")?)?;
    let base = mask_sample(pkg, data, property(&fields, "A")?)?;
    let gain = constant(pkg, data, property(&fields, "B")?)?;
    (mask == base && gain > 0.0).then_some((mask, gain))
}

fn opacity_ramp(pkg: &Package, data: &[u8], input: &[u8]) -> Option<(MaskSample, f32, f32)> {
    if let Some((mask, gain)) = ramp(pkg, data, input) {
        return Some((mask, gain, 0.0));
    }
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if class != "MaterialExpressionAdd" {
        return None;
    }
    let biased = |curve, bias| {
        let (mask, gain) = ramp(pkg, data, curve)?;
        Some((mask, gain, constant(pkg, data, bias)?))
    };
    let a = property(&fields, "A")?;
    let b = property(&fields, "B")?;
    biased(a, b).or_else(|| biased(b, a))
}

/// Read the UV0 texture contributions to emissive. Reflection-vector samples
/// and other expressions still need their own renderer.
fn emissive_samples(
    pkg: &Package,
    data: &[u8],
    input: &[u8],
    scale: f32,
    depth: usize,
    samples: &mut Vec<(i32, f32)>,
) {
    if depth == 0 || !scale.is_finite() {
        return;
    }
    if let Some(reference) = texture_sample(pkg, data, input) {
        samples.push((reference, scale));
        return;
    }
    let Some((class, fields)) = input_expression(pkg, input).and_then(|r| expression(pkg, data, r))
    else {
        return;
    };
    let (Some(a), Some(b)) = (property(&fields, "A"), property(&fields, "B")) else {
        return;
    };
    match class.as_str() {
        "MaterialExpressionAdd" => {
            emissive_samples(pkg, data, a, scale, depth - 1, samples);
            emissive_samples(pkg, data, b, scale, depth - 1, samples);
        }
        "MaterialExpressionMultiply" => {
            if let Some(gain) = constant(pkg, data, a) {
                emissive_samples(pkg, data, b, scale * gain, depth - 1, samples);
            } else if let Some(gain) = constant(pkg, data, b) {
                emissive_samples(pkg, data, a, scale * gain, depth - 1, samples);
            }
        }
        _ => {}
    }
}

pub(super) fn glass(pkg: &Package, data: &[u8], root: &Tagged<'_>) -> Option<GlassLayer> {
    let opacity = property(root, "Opacity")?;
    let distortion = property(root, "Distortion")?;
    let mut samples = Vec::new();
    if let Some(input) = property(root, "EmissiveColor") {
        emissive_samples(pkg, data, input, 1.0, 8, &mut samples);
    }
    if let Some((mask, gain, bias)) = opacity_ramp(pkg, data, opacity) {
        let (offset_mask, strength) = ramp(pkg, data, distortion)?;
        if offset_mask != mask {
            return None;
        }
        let stain_gain = samples
            .iter()
            .find(|(r, _)| *r == mask.reference)
            .map(|(_, g)| *g);
        return Some(GlassLayer {
            mask,
            gain: Some(gain),
            bias,
            stain_gain,
            distortion: GlassDistortion::DirtRamp(strength),
            damage: samples.into_iter().find(|(r, _)| *r != mask.reference),
        });
    }

    // Some panes keep constant opacity and use a signed channel of their
    // normal sample for distortion. Require one identifiable emissive stain.
    let bias = constant(pkg, data, opacity)?;
    let normal = mask_sample(pkg, data, distortion)?;
    if normal.channel >= 3
        || texture_sample(pkg, data, property(root, "Normal")?)? != normal.reference
    {
        return None;
    }
    let [(reference, strength)] = samples.as_slice() else {
        return None;
    };
    Some(GlassLayer {
        mask: MaskSample {
            reference: *reference,
            channel: 0,
        },
        gain: None,
        bias,
        stain_gain: Some(*strength),
        distortion: GlassDistortion::NormalChannel(normal),
        damage: None,
    })
}

fn texture_sample(pkg: &Package, data: &[u8], input: &[u8]) -> Option<i32> {
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if class != "MaterialExpressionTextureSample"
        || property(&fields, "Coordinates")
            .and_then(|b| input_expression(pkg, b))
            .is_some()
    {
        return None;
    }
    object_value(pkg, property(&fields, "Texture")?)
}

/// A camera-aligned 2D highlight masked by one channel of an ordinary UV0 sample.
pub(super) fn reflection(pkg: &Package, data: &[u8], root: &Tagged<'_>) -> Option<ReflectionLayer> {
    let (class, root) = expression(
        pkg,
        data,
        input_expression(pkg, property(root, "DiffuseColor")?)?,
    )?;
    if class != "MaterialExpressionAdd" {
        return None;
    }
    let base_a = property(&root, "A")?;
    let base_b = property(&root, "B")?;
    let parse = |layer, base| {
        let (base_class, base_fields) = expression(pkg, data, input_expression(pkg, base)?)?;
        if base_class != "MaterialExpressionTextureSample"
            || property(&base_fields, "Coordinates")
                .and_then(|b| input_expression(pkg, b))
                .is_some()
        {
            return None;
        }
        let base_reference = object_value(pkg, property(&base_fields, "Texture")?)?;
        let (class, fields) = expression(pkg, data, input_expression(pkg, layer)?)?;
        if class != "MaterialExpressionMultiply" {
            return None;
        }
        let multiplied = |effect, mask| {
            let mask = mask_sample(pkg, data, mask)?;
            let (class, fields) = expression(pkg, data, input_expression(pkg, effect)?)?;
            if class != "MaterialExpressionMultiply" {
                return None;
            }
            let source = |strength, image| {
                let strength = constant(pkg, data, strength)?;
                let (class, fields) = expression(pkg, data, input_expression(pkg, image)?)?;
                if class != "MaterialExpressionTextureSample" {
                    return None;
                }
                let uv = property(&fields, "Coordinates")?;
                let (uv_class, uv_fields) = expression(pkg, data, input_expression(pkg, uv)?)?;
                if uv_class != "MaterialExpressionComponentMask"
                    || !enabled(pkg, &uv_fields, "R")
                    || !enabled(pkg, &uv_fields, "G")
                    || enabled(pkg, &uv_fields, "B")
                    || enabled(pkg, &uv_fields, "A")
                {
                    return None;
                }
                let (_, camera) = uv_fields.iter().find(|(tag, _)| tag.name == "Input")?;
                let (class, _) = expression(pkg, data, input_expression(pkg, camera)?)?;
                if class != "MaterialExpressionCameraVector" {
                    return None;
                }
                let reflection = object_value(pkg, property(&fields, "Texture")?)?;
                (strength > 0.0).then_some(ReflectionLayer {
                    mask,
                    uses_base: mask.reference == base_reference,
                    reflection,
                    strength,
                })
            };
            let a = property(&fields, "A")?;
            let b = property(&fields, "B")?;
            source(a, b).or_else(|| source(b, a))
        };
        let a = property(&fields, "A")?;
        let b = property(&fields, "B")?;
        multiplied(a, b).or_else(|| multiplied(b, a))
    };
    parse(base_a, base_b).or_else(|| parse(base_b, base_a))
}
