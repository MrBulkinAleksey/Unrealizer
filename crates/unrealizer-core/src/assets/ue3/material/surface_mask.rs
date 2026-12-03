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
    pub gain: f32,
    pub bias: f32,
    pub normal: Option<i32>,
    pub damage: Option<(i32, f32)>,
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

fn glass_ramp(pkg: &Package, data: &[u8], fields: &Tagged<'_>) -> Option<GlassLayer> {
    let mask = mask_sample(pkg, data, property(fields, "Alpha")?)?;
    let base = mask_sample(pkg, data, property(fields, "A")?)?;
    let gain = constant(pkg, data, property(fields, "B")?)?;
    (mask == base && gain > 0.0).then_some(GlassLayer {
        mask,
        gain,
        bias: 0.0,
        normal: None,
        damage: None,
    })
}

pub(super) fn glass(pkg: &Package, data: &[u8], root: &Tagged<'_>) -> Option<GlassLayer> {
    let opacity = property(root, "Opacity")?;
    let (class, fields) = expression(pkg, data, input_expression(pkg, opacity)?)?;
    let mut layer = match class.as_str() {
        "MaterialExpressionLinearInterpolate" => glass_ramp(pkg, data, &fields),
        "MaterialExpressionAdd" => {
            let a = property(&fields, "A")?;
            let b = property(&fields, "B")?;
            let biased = |ramp, bias| {
                let (class, fields) = expression(pkg, data, input_expression(pkg, ramp)?)?;
                if class != "MaterialExpressionLinearInterpolate" {
                    return None;
                }
                let mut layer = glass_ramp(pkg, data, &fields)?;
                layer.bias = constant(pkg, data, bias)?;
                Some(layer)
            };
            biased(a, b).or_else(|| biased(b, a))
        }
        _ => None,
    }?;
    layer.normal = property(root, "Normal").and_then(|input| texture_sample(pkg, data, input));
    layer.damage = property(root, "EmissiveColor").and_then(|input| {
        let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
        if class != "MaterialExpressionAdd" {
            return None;
        }
        let scaled_sample = |input| {
            let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
            if class != "MaterialExpressionMultiply" {
                return None;
            }
            let a = property(&fields, "A")?;
            let b = property(&fields, "B")?;
            let parse = |sample, gain| {
                Some((
                    texture_sample(pkg, data, sample)?,
                    constant(pkg, data, gain)?,
                ))
            };
            parse(a, b).or_else(|| parse(b, a))
        };
        scaled_sample(property(&fields, "A")?).or_else(|| scaled_sample(property(&fields, "B")?))
    });
    Some(layer)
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
