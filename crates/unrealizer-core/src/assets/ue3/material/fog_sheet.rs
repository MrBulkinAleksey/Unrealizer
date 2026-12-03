use super::{
    export_bytes, expression, finite_float, linear_color, obj_array, object_value, parameter_name,
    property, tagged,
};
use crate::package::Package;

/// The named inputs shared by instances of UE3's textured fog-sheet profile.
#[derive(Default)]
pub(crate) struct FogSheet {
    pub color: Option<[f32; 4]>,
    pub opacity: Option<f32>,
    pub distance: Option<f32>,
    pub density: Option<f32>,
    pub falloff_exponent: Option<f32>,
    pub falloff: Option<i32>,
}

impl FogSheet {
    fn scalar(&mut self, parameter: &str, value: f32) {
        match parameter {
            "Opacity" => self.opacity = Some(value),
            "Distance" => self.distance = Some(value),
            "Density" => self.density = Some(value),
            "FalloffExponent" => self.falloff_exponent = Some(value),
            _ => {}
        }
    }

    pub fn from_expressions(pkg: &Package, data: &[u8], payload: &[u8]) -> Self {
        let mut sheet = Self::default();
        for r in obj_array(pkg, payload) {
            let Some((_, fields)) = expression(pkg, data, r) else {
                continue;
            };
            let Some(name) = parameter_name(pkg, &fields) else {
                continue;
            };
            if name == "FalloffTexture" {
                sheet.falloff = property(&fields, "Texture").and_then(|b| object_value(pkg, b));
            }
            let Some(value) = property(&fields, "DefaultValue") else {
                continue;
            };
            if name == "Color" {
                sheet.color = linear_color(pkg, value);
            } else if let Some(value) = finite_float(pkg, value) {
                sheet.scalar(&name, value);
            }
        }
        sheet
    }

    /// The new texture, if present, must be looked up relative to this instance.
    pub fn apply_instance(&mut self, pkg: &Package, data: &[u8], r: i32) -> Option<i32> {
        let fields = tagged(pkg, export_bytes(pkg, data, r)?.get(4..)?)?;
        let parameter = |array, name| {
            property(&fields, array).and_then(|p| super::instance_parameter(pkg, p, name))
        };
        for name in ["Opacity", "Distance", "Density", "FalloffExponent"] {
            if let Some(value) =
                parameter("ScalarParameterValues", name).and_then(|p| finite_float(pkg, p))
            {
                self.scalar(name, value);
            }
        }
        if let Some(color) =
            parameter("VectorParameterValues", "Color").and_then(|p| linear_color(pkg, p))
        {
            self.color = Some(color);
        }
        parameter("TextureParameterValues", "FalloffTexture")
            .and_then(|payload| object_value(pkg, payload))
            .filter(|&r| r != 0)
    }
}
