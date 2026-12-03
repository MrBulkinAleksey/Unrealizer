//! Two-mask, camera-dependent light shafts drawn on translucent meshes.
use super::{
    expression, finite_float, input_expression, linear_color, object_value, parameter_name,
    property, surface_mask::constant, Tagged,
};
use crate::package::Package;

pub(crate) struct Beam {
    pub color: [f32; 4],
    pub opacity: f32,
    pub distance: f32,
    pub color_parameter: String,
    pub opacity_parameter: String,
    pub distance_parameter: String,
    pub falloffs: [Falloff; 2],
    pub depth_scale: f32,
    pub depth_max: f32,
    /// Reflection-vector projection to falloff UVs: gain, Z bias, UV center.
    pub projection: [f32; 3],
}

pub(crate) struct Falloff {
    pub reference: i32,
    pub parameter: Option<String>,
}

struct Graph<'a> {
    pkg: &'a Package,
    data: &'a [u8],
}

impl<'a> Graph<'a> {
    fn fields(&self, input: &[u8], kind: &str) -> Option<Tagged<'a>> {
        let (class, fields) = expression(self.pkg, self.data, input_expression(self.pkg, input)?)?;
        (class == kind).then_some(fields)
    }

    fn pair(&self, input: &[u8], kind: &str) -> Option<[&'a [u8]; 2]> {
        let fields = self.fields(input, kind)?;
        Some([property(&fields, "A")?, property(&fields, "B")?])
    }

    fn constant(&self, input: &[u8]) -> Option<f32> {
        constant(self.pkg, self.data, input)
    }

    fn scalar(&self, input: &[u8]) -> Option<(String, f32)> {
        let fields = self.fields(input, "MaterialExpressionScalarParameter")?;
        Some((
            parameter_name(self.pkg, &fields)?,
            finite_float(self.pkg, property(&fields, "DefaultValue")?)?,
        ))
    }

    fn leaves(&self, input: &'a [u8], depth: usize, output: &mut Vec<&'a [u8]>) {
        if depth > 0 {
            if let Some([a, b]) = self.pair(input, "MaterialExpressionMultiply") {
                self.leaves(a, depth - 1, output);
                self.leaves(b, depth - 1, output);
                return;
            }
        }
        output.push(input);
    }

    fn channel_of(&self, input: &[u8], channel: &str, kind: &str) -> Option<Tagged<'a>> {
        let fields = self.fields(input, "MaterialExpressionComponentMask")?;
        for name in ["R", "G", "B", "A"] {
            let enabled = fields
                .iter()
                .any(|(tag, _)| tag.name == name && tag.bool_value);
            if enabled != (name == channel) {
                return None;
            }
        }
        self.fields(property(&fields, "Input")?, kind)
    }

    fn projection(&self, uv: &[u8], channel: &str) -> Option<[f32; 3]> {
        let [a, b] = self.pair(uv, "MaterialExpressionAdd")?;
        let match_order = |divide, center| {
            let center = self.constant(center)?;
            let [numerator, denominator] = self.pair(divide, "MaterialExpressionDivide")?;
            self.channel_of(numerator, channel, "MaterialExpressionReflectionVector")?;
            let sqrt = self.fields(denominator, "MaterialExpressionSquareRoot")?;
            let [a, b] = self.pair(property(&sqrt, "Input")?, "MaterialExpressionMultiply")?;
            let root = |sum, gain| {
                let gain = self.constant(gain)?;
                let [a, b] = self.pair(sum, "MaterialExpressionAdd")?;
                let bias = |z, term| {
                    self.channel_of(z, "B", "MaterialExpressionReflectionVector")?;
                    let bias = self.constant(term)?;
                    (gain > 0.0 && bias >= 1.0).then_some([gain, bias, center])
                };
                bias(a, b).or_else(|| bias(b, a))
            };
            root(a, b).or_else(|| root(b, a))
        };
        match_order(a, b).or_else(|| match_order(b, a))
    }

    fn falloff(&self, input: &[u8]) -> Option<(Falloff, bool, [f32; 3])> {
        let fields = self
            .fields(input, "MaterialExpressionTextureSample")
            .or_else(|| self.fields(input, "MaterialExpressionTextureSampleParameter2D"))?;
        let [u, v] = self.pair(
            property(&fields, "Coordinates")?,
            "MaterialExpressionAppendVector",
        )?;
        let uv = self.projection(u, "R")?;
        let axial = if let Some(texcoord) =
            self.channel_of(v, "G", "MaterialExpressionTextureCoordinate")
        {
            // The axial mask uses the mesh's unmodified UV0.y.
            if [
                "CoordinateIndex",
                "UTiling",
                "VTiling",
                "UnMirrorU",
                "UnMirrorV",
            ]
            .iter()
            .any(|name| property(&texcoord, name).is_some())
            {
                return None;
            }
            true
        } else {
            if self.projection(v, "G")? != uv {
                return None;
            }
            false
        };
        Some((
            Falloff {
                reference: object_value(self.pkg, property(&fields, "Texture")?)?,
                parameter: parameter_name(self.pkg, &fields),
            },
            axial,
            uv,
        ))
    }

    fn depth(&self, input: &[u8]) -> Option<(String, f32, f32, f32)> {
        let clamp = self.fields(input, "MaterialExpressionClamp")?;
        if property(&clamp, "Min")
            .and_then(|b| input_expression(self.pkg, b))
            .is_some()
        {
            return None;
        }
        let max = self.constant(property(&clamp, "Max")?)?;
        let [a, b] = self.pair(property(&clamp, "Input")?, "MaterialExpressionMultiply")?;
        let match_order = |pixel_depth, divide| {
            self.fields(pixel_depth, "MaterialExpressionPixelDepth")?;
            let [a, b] = self.pair(divide, "MaterialExpressionDivide")?;
            let scale = self.constant(a)?;
            let (parameter, distance) = self.scalar(b)?;
            (distance > 0.0 && scale > 0.0 && max > 0.0)
                .then_some((parameter, distance, scale, max))
        };
        match_order(a, b).or_else(|| match_order(b, a))
    }

    fn color(&self, input: &[u8]) -> Option<(String, [f32; 4])> {
        let [a, b] = self.pair(input, "MaterialExpressionMultiply")?;
        // The two outputs of the same VectorParameter supply RGB and A.
        let expr = input_expression(self.pkg, a)?;
        if input_expression(self.pkg, b)? != expr {
            return None;
        }
        let fields = self.fields(a, "MaterialExpressionVectorParameter")?;
        Some((
            parameter_name(self.pkg, &fields)?,
            linear_color(self.pkg, property(&fields, "DefaultValue")?)?,
        ))
    }
}

pub(super) fn read(pkg: &Package, data: &[u8], root: &Tagged<'_>) -> Option<Beam> {
    let graph = Graph { pkg, data };
    let (color_parameter, color) = graph.color(property(root, "EmissiveColor")?)?;
    let mut leaves = Vec::new();
    graph.leaves(property(root, "Opacity")?, 5, &mut leaves);
    if leaves.len() != 4 {
        return None;
    }
    let mut axial = None;
    let mut angular = None;
    let mut depth = None;
    let mut scalar = None;
    for input in leaves {
        if let Some((sample, along, curve)) = graph.falloff(input) {
            if along {
                axial = Some((sample, curve));
            } else {
                angular = Some((sample, curve));
            }
        } else if let Some(fade) = graph.depth(input) {
            depth = Some(fade);
        } else {
            scalar = Some(graph.scalar(input)?);
        }
    }
    let (axial, projection) = axial?;
    let (angular, angular_projection) = angular?;
    let (distance_parameter, distance, depth_scale, depth_max) = depth?;
    let (opacity_parameter, opacity) = scalar?;
    (projection == angular_projection && opacity >= 0.0).then_some(Beam {
        color,
        opacity,
        distance,
        color_parameter,
        opacity_parameter,
        distance_parameter,
        falloffs: [axial, angular],
        depth_scale,
        depth_max,
        projection,
    })
}
