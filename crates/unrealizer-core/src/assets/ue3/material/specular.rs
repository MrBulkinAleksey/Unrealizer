//! A portable subset of the UE3 Phong inputs used by the directional lightmap.
use super::{
    export_bytes, expression, finite_float, input_expression, instance_parameter, object_value,
    parameter_name, property, tagged,
};
use crate::package::Package;

#[derive(Clone)]
pub(crate) struct Scalar {
    name: Option<String>,
    pub value: f32,
}

pub(crate) struct Specular {
    pub power: Scalar,
    pub gain: Scalar,
    pub texture: Option<TextureInput>,
}

pub(crate) struct TextureInput {
    pub reference: i32,
    pub name: Option<String>,
}

fn scalar(pkg: &Package, data: &[u8], r: i32) -> Option<Scalar> {
    let (class, fields) = expression(pkg, data, r)?;
    let (name, value) = match class.as_str() {
        "MaterialExpressionConstant" => (
            None,
            property(&fields, "R")
                .and_then(|b| finite_float(pkg, b))
                .unwrap_or(0.0),
        ),
        "MaterialExpressionScalarParameter" => (
            Some(parameter_name(pkg, &fields)?),
            property(&fields, "DefaultValue")
                .and_then(|b| finite_float(pkg, b))
                .unwrap_or(0.0),
        ),
        _ => return None,
    };
    Some(Scalar { name, value })
}

fn texture(pkg: &Package, data: &[u8], input: &[u8]) -> Option<TextureInput> {
    let fields = tagged(pkg, input)?;
    // The preview supports an RGB sample on UV0, without a separate mask.
    let enabled = |name| {
        fields.iter().any(|(t, p)| {
            t.name == name && (t.bool_value || object_value(pkg, p).is_some_and(|v| v != 0))
        })
    };
    if enabled("MaskA")
        || (enabled("Mask") && !["MaskR", "MaskG", "MaskB"].into_iter().all(enabled))
    {
        return None;
    }
    let (class, fields) = expression(pkg, data, input_expression(pkg, input)?)?;
    if !matches!(
        class.as_str(),
        "MaterialExpressionTextureSample" | "MaterialExpressionTextureSampleParameter2D"
    ) || property(&fields, "Coordinates")
        .and_then(|p| input_expression(pkg, p))
        .is_some()
    {
        return None;
    }
    Some(TextureInput {
        reference: object_value(pkg, property(&fields, "Texture")?)?,
        name: parameter_name(pkg, &fields),
    })
}

pub(super) fn read(pkg: &Package, data: &[u8], fields: &super::Tagged<'_>) -> Option<Specular> {
    let input = property(fields, "SpecularColor")?;
    let color = input_expression(pkg, input)?;
    let power = scalar(
        pkg,
        data,
        input_expression(pkg, property(fields, "SpecularPower")?)?,
    )?;
    let unit = Scalar {
        name: None,
        value: 1.0,
    };
    let (texture, gain) = if let Some(value) = scalar(pkg, data, color) {
        (None, value)
    } else if let Some(sample) = texture(pkg, data, input) {
        (Some(sample), unit)
    } else {
        let (class, fields) = expression(pkg, data, color)?;
        if class != "MaterialExpressionMultiply" {
            return None;
        }
        let a = property(&fields, "A")?;
        let b = property(&fields, "B")?;
        let sampled = |sample, factor| {
            Some((
                Some(texture(pkg, data, sample)?),
                scalar(pkg, data, input_expression(pkg, factor)?)?,
            ))
        };
        sampled(a, b).or_else(|| sampled(b, a))?
    };
    Some(Specular {
        power,
        gain,
        texture,
    })
}

impl Specular {
    /// Apply one instance on top of its parent. The returned reference belongs
    /// to the package of this instance, if it overrides the specular sample.
    pub fn apply_instance(&mut self, pkg: &Package, data: &[u8], r: i32) -> Option<i32> {
        let fields = tagged(pkg, export_bytes(pkg, data, r)?.get(4..)?)?;
        if let Some(params) = property(&fields, "ScalarParameterValues") {
            for scalar in [&mut self.power, &mut self.gain] {
                if let Some(value) = scalar
                    .name
                    .as_deref()
                    .and_then(|name| instance_parameter(pkg, params, name))
                    .and_then(|p| finite_float(pkg, p))
                {
                    scalar.value = value;
                }
            }
        }
        let parameter = self.texture.as_ref()?.name.as_deref()?;
        let params = property(&fields, "TextureParameterValues")?;
        object_value(pkg, instance_parameter(pkg, params, parameter)?).filter(|r| *r != 0)
    }
}
