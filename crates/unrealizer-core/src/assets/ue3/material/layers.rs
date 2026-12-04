//! Static material-expression graphs that can be baked into a repeating tile.
use super::static_parameters::StaticParameters;
use super::{
    export_bytes, expression, finite_float, input_expression, instance_parameter, linear_color,
    object_value, parameter_name, property, tagged, Tagged,
};
use crate::assets::common::PkgReader;
use crate::package::Package;

pub(crate) struct Layers {
    pub color: Option<Program>,
    pub normal: Option<Program>,
}

pub(crate) struct Program {
    pub root: Expr,
    pub opacity: Option<Expr>,
    pub distortion: Option<Expr>,
    pub diffuse: bool,
    pub samples: Vec<Sample>,
    params: Vec<Parameter>,
    pub mixes: usize,
    pub view_offset: bool,
    pub uses_vertex_color: bool,
}

impl Program {
    pub fn constants(&self) -> impl Iterator<Item = [f32; 4]> + '_ {
        self.params.iter().map(|p| p.value)
    }

    pub fn parameters(&self) -> impl Iterator<Item = (&str, [f32; 4], bool)> + '_ {
        self.params
            .iter()
            .map(|p| (p.name.as_str(), p.value, p.vector))
    }

    /// The caller resolves the new texture references in the instance's package.
    pub fn apply_instance(
        &mut self,
        pkg: &Package,
        data: &[u8],
        reference: i32,
        mut bind: impl FnMut(usize, i32),
    ) {
        let Some(fields) = export_bytes(pkg, data, reference)
            .and_then(|b| b.get(4..))
            .and_then(|b| tagged(pkg, b))
        else {
            return;
        };
        let fields = &fields;
        for param in &mut self.params {
            let array = if param.vector {
                "VectorParameterValues"
            } else {
                "ScalarParameterValues"
            };
            let Some(value) =
                property(fields, array).and_then(|p| instance_parameter(pkg, p, &param.name))
            else {
                continue;
            };
            let value = if param.vector {
                linear_color(pkg, value)
            } else {
                finite_float(pkg, value).map(|v| [v; 4])
            };
            if let Some(value) = value {
                param.value = value;
            }
        }
        if let Some(textures) = property(fields, "TextureParameterValues") {
            for (i, sample) in self.samples.iter().enumerate() {
                if let Some(reference) = sample
                    .name
                    .as_deref()
                    .and_then(|name| instance_parameter(pkg, textures, name))
                    .and_then(|p| object_value(pkg, p))
                    .filter(|&r| r != 0)
                {
                    bind(i, reference);
                }
            }
        }
    }
}

#[derive(PartialEq)]
struct Parameter {
    name: String,
    value: [f32; 4],
    vector: bool,
}

#[derive(PartialEq)]
pub(crate) struct Sample {
    pub reference: i32,
    pub tiling: [f32; 2],
    pub offset: [f32; 2],
    pub normal: bool,
    pub name: Option<String>,
    pub coordinates: Option<Coordinates>,
    pub particle_sub_uv: bool,
}

#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Coordinates {
    Affine([f32; 2], [f32; 2]),
    Channel(usize, [f32; 2]),
    Unmirrored(usize, [f32; 2], [bool; 2]),
    Scale(Box<Self>, Expr),
    Add(Box<Self>, Expr),
    Subtract(Box<Self>, Expr),
    FromVector(Expr),
    BumpOffset(Box<Self>, Expr, f32, f32),
    Vector(Box<Expr>),
    Pan(Box<Self>, [f32; 2], Option<Expr>),
    Rotate(Box<Self>, [f32; 2], f32, Option<Expr>),
}

#[derive(PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Expr {
    Constant([f32; 4]),
    Vector([f32; 4], usize),
    Parameter(usize),
    Sample(usize),
    VertexColor,
    ParticleColor,
    Time,
    RealTime,
    LightVector,
    LensFlare(&'static str),
    TangentView,
    Reflection,
    ScreenPosition,
    PixelDepth,
    SceneDepth(Option<Box<Expr>>, bool),
    SceneColor(Option<Box<Expr>>),
    TextureCoordinates(usize, [f32; 2]),
    UnmirroredCoordinates(usize, [f32; 2], [bool; 2]),
    Transform(Box<Expr>, &'static str),
    Unproject(Box<Expr>),
    Dot(Box<Expr>, Box<Expr>),
    Abs(Box<Expr>),
    Ceil(Box<Expr>),
    Floor(Box<Expr>),
    Normalize(Box<Expr>, usize),
    Sqrt(Box<Expr>),
    Divide(Box<Expr>, Box<Expr>),
    Append(Box<Expr>, usize, Box<Expr>, usize),
    DepthBiasedAlpha(Box<Expr>, Box<Expr>, f32),
    DepthBiasedBlend(Box<Expr>, Box<Expr>, Box<Expr>, f32, bool),
    Sine(Box<Expr>, f32),
    Cosine(Box<Expr>, f32),
    Fresnel(f32, Option<Box<Expr>>),
    OneMinus(Box<Expr>),
    Power(Box<Expr>, Box<Expr>),
    Swizzle(Box<Expr>, [usize; 4]),
    Add(Box<Expr>, Box<Expr>),
    Subtract(Box<Expr>, Box<Expr>),
    Multiply(Box<Expr>, Box<Expr>),
    Mix(Box<Expr>, Box<Expr>, Box<Expr>),
    Clamp(Box<Expr>, Box<Expr>, Box<Expr>),
    Desaturate(Box<Expr>, Box<Expr>, [f32; 3]),
}

/// Shader channels supplied separately from the portable texture fallback.
pub(super) fn read_native_channels(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    static_parameters: Option<&StaticParameters>,
    include_diffuse: bool,
    include_specular: bool,
) -> Vec<(&'static str, Program)> {
    let mut channels = Vec::new();
    for (input, channel) in [
        ("DiffuseColor", "diffuse"),
        ("Normal", "normal"),
        ("SpecularColor", "specular"),
        ("SpecularPower", "specular_power"),
    ] {
        if (channel == "diffuse" && !include_diffuse)
            || (channel.starts_with("specular") && !include_specular)
        {
            continue;
        }
        let mut parser = Parser::new(pkg, data, true, true, static_parameters);
        let use_default_power =
            channel == "specular_power" && channels.iter().any(|(name, _)| *name == "specular");
        let root =
            property(fields, input).and_then(|input| parser.input(input, channel == "normal", 24));
        let Some(root) = root.or_else(|| use_default_power.then_some(Expr::Constant([15.0; 4])))
        else {
            continue;
        };
        let dynamic = parser.view_offset
            || parser.uses_time
            || parser.uses_vertex_color
            || parser
                .samples
                .iter()
                .any(|sample| sample.coordinates.is_some() || sample.particle_sub_uv);
        let composed = !matches!(
            root,
            Expr::Constant(_) | Expr::Vector(_, _) | Expr::Sample(_)
        ) && !matches!(&root, Expr::Swizzle(sample, [0, 1, 2, 2]) if matches!(sample.as_ref(), Expr::Sample(_)));
        if dynamic || composed || use_default_power {
            channels.push((channel, parser.finish(root, None)));
        }
    }
    channels
}

pub(super) fn read_native_coverage(
    pkg: &Package,
    data: &[u8],
    input: &[u8],
    static_parameters: Option<&StaticParameters>,
) -> Option<Program> {
    let mut parser = Parser::new(pkg, data, true, true, static_parameters);
    let root = parser.input(input, false, 24)?;
    Some(parser.finish(root, None))
}

pub(super) fn read(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    static_parameters: Option<&StaticParameters>,
) -> Option<Layers> {
    let color = property(fields, "DiffuseColor").and_then(|input| {
        let mut parser = Parser::new(pkg, data, false, false, static_parameters);
        let root = parser.input(input, false, 16)?;
        ((parser.resolved_static_parameter && !parser.samples.is_empty())
            || (parser.mixes > 0 && parser.samples.len() >= 2))
            .then(|| parser.finish(root, None))
    });
    let normal = property(fields, "Normal").and_then(|input| {
        let mut parser = Parser::new(pkg, data, false, false, static_parameters);
        let root = parser.input(input, true, 16)?;
        (parser.samples.len() >= 2
            || (parser.resolved_static_parameter && !parser.samples.is_empty()))
        .then(|| parser.finish(root, None))
    });
    (color.is_some() || normal.is_some()).then_some(Layers { color, normal })
}

/// Keep authored emissive color and blend coverage in separate channels.
pub(super) fn read_emissive(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    coverage: Option<&str>,
    static_parameters: Option<&StaticParameters>,
) -> Option<Program> {
    let mut parser = Parser::new(pkg, data, true, true, static_parameters);
    let root = parser.input(property(fields, "EmissiveColor")?, false, 24)?;
    if coverage.is_none() && parser.samples.is_empty() && !parser.uses_time && !parser.view_offset {
        return None;
    }
    let opacity = if let Some(coverage) = coverage {
        let opacity = property(fields, coverage)
            .map(|payload| {
                let fields = tagged(pkg, payload)?;
                let connected = input_expression(pkg, payload).is_some()
                    || ["UseConstant", "bUseConstant"]
                        .iter()
                        .any(|name| field_enabled(pkg, &fields, name));
                if connected {
                    parser.input(payload, false, 24)
                } else {
                    Some(Expr::Constant([1.0; 4]))
                }
            })
            .unwrap_or(Some(Expr::Constant([1.0; 4])))?;
        Some(opacity)
    } else {
        None
    };
    Some(parser.finish(root, opacity))
}

pub(super) fn read_animated_diffuse(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    static_parameters: Option<&StaticParameters>,
) -> Option<Program> {
    let mut parser = Parser::new(pkg, data, true, true, static_parameters);
    let root = parser.input(property(fields, "DiffuseColor")?, false, 24)?;
    if !parser.uses_time {
        return None;
    }
    let mut program = parser.finish(root, None);
    program.diffuse = true;
    Some(program)
}

pub(super) fn read_distorted_translucency(
    pkg: &Package,
    data: &[u8],
    fields: &Tagged<'_>,
    static_parameters: Option<&StaticParameters>,
) -> Option<Program> {
    let mut parser = Parser::new(pkg, data, true, true, static_parameters);
    let root = parser.input(property(fields, "EmissiveColor")?, false, 24)?;
    let opacity = parser.input(property(fields, "Opacity")?, false, 24)?;
    let distortion = parser.input(property(fields, "Distortion")?, false, 24)?;
    let mut program = parser.finish(root, Some(opacity));
    program.distortion = Some(distortion);
    Some(program)
}

struct Parser<'a> {
    pkg: &'a Package,
    data: &'a [u8],
    samples: Vec<Sample>,
    params: Vec<Parameter>,
    budget: usize,
    mixes: usize,
    view_offset: bool,
    affine_coordinates: bool,
    native_graph: bool,
    uses_vertex_color: bool,
    static_parameters: Option<&'a StaticParameters>,
    resolved_static_parameter: bool,
    uses_time: bool,
}

impl<'a> Parser<'a> {
    fn new(
        pkg: &'a Package,
        data: &'a [u8],
        affine_coordinates: bool,
        native_graph: bool,
        static_parameters: Option<&'a StaticParameters>,
    ) -> Self {
        Self {
            pkg,
            data,
            samples: Vec::new(),
            params: Vec::new(),
            budget: if native_graph { 512 } else { 96 },
            mixes: 0,
            view_offset: false,
            affine_coordinates,
            native_graph,
            uses_vertex_color: false,
            static_parameters,
            resolved_static_parameter: false,
            uses_time: false,
        }
    }

    fn finish(self, root: Expr, opacity: Option<Expr>) -> Program {
        Program {
            root,
            opacity,
            distortion: None,
            diffuse: false,
            samples: self.samples,
            params: self.params,
            mixes: self.mixes,
            view_offset: self.view_offset,
            uses_vertex_color: self.uses_vertex_color,
        }
    }

    fn input(&mut self, payload: &[u8], normal: bool, depth: usize) -> Option<Expr> {
        let fields = tagged(self.pkg, payload)?;
        let enabled = |name| field_enabled(self.pkg, &fields, name);
        let expr = if enabled("UseConstant") || enabled("bUseConstant") {
            Expr::Constant([finite_float(self.pkg, property(&fields, "Constant")?)?; 4])
        } else {
            self.node(input_expression(self.pkg, payload)?, normal, depth)?
        };
        if !enabled("Mask") {
            return Some(expr);
        }
        swizzle(expr, ["MaskR", "MaskG", "MaskB", "MaskA"].map(enabled))
    }

    fn node(&mut self, reference: i32, normal: bool, depth: usize) -> Option<Expr> {
        self.budget = self.budget.checked_sub(1)?;
        let depth = depth.checked_sub(1)?;
        let (class, fields) = expression(self.pkg, self.data, reference)?;
        let channel = |name| {
            property(&fields, name)
                .and_then(|p| finite_float(self.pkg, p))
                .unwrap_or(0.0)
        };
        let pkg = self.pkg;
        let native_graph = self.native_graph;
        let mut child = |name, normal| {
            self.input(property(&fields, name)?, normal, depth)
                .map(Box::new)
        };
        Some(match class.as_str() {
            "MaterialExpressionTextureSample"
            | "MaterialExpressionTextureSampleParameter2D"
            | "MaterialExpressionTextureSampleParameterCube"
            | "MaterialExpressionParticleSubUV"
            | "MaterialExpressionDepthBiasBlend" => {
                let cube_parameter = class == "MaterialExpressionTextureSampleParameterCube";
                let particle_sub_uv = class == "MaterialExpressionParticleSubUV";
                let depth_blend = class == "MaterialExpressionDepthBiasBlend";
                if (cube_parameter || particle_sub_uv || depth_blend) && !native_graph {
                    return None;
                }
                let coordinates =
                    property(&fields, "Coordinates").and_then(|p| input_expression(self.pkg, p));
                let mut animated_coordinates = None;
                let (tiling, offset) = if self.affine_coordinates {
                    if let Some(reference) = coordinates {
                        let coords = if cube_parameter {
                            Coordinates::Vector(Box::new(self.node(reference, false, 16)?))
                        } else {
                            self.coordinates(reference, 16)?
                        };
                        match coords {
                            Coordinates::Affine(tiling, offset) => (tiling, offset),
                            program => {
                                animated_coordinates = Some(program);
                                ([1.0; 2], [0.0; 2])
                            }
                        }
                    } else if cube_parameter {
                        animated_coordinates =
                            Some(Coordinates::Vector(Box::new(Expr::Reflection)));
                        ([1.0; 2], [0.0; 2])
                    } else {
                        ([1.0; 2], [0.0; 2])
                    }
                } else {
                    let (tiling, view_offset) =
                        coordinates.map_or(Some(([1.0; 2], false)), |r| self.uv(r))?;
                    self.view_offset |= view_offset;
                    (tiling, [0.0; 2])
                };
                let sample = Sample {
                    reference: property(&fields, "Texture")
                        .and_then(|p| object_value(self.pkg, p))
                        .unwrap_or(0),
                    tiling,
                    offset,
                    normal,
                    name: parameter_name(self.pkg, &fields),
                    coordinates: animated_coordinates,
                    particle_sub_uv,
                };
                let existing = self
                    .affine_coordinates
                    .then(|| self.samples.iter().position(|s| *s == sample))
                    .flatten();
                let index = existing.unwrap_or_else(|| {
                    self.samples.push(sample);
                    self.samples.len() - 1
                });
                let sample = Expr::Sample(index);
                if depth_blend {
                    let bias = self.depth_blend_bias(&fields, depth)?;
                    self.view_offset = true;
                    Expr::DepthBiasedBlend(
                        Box::new(Expr::Sample(index)),
                        Box::new(Expr::Swizzle(Box::new(sample), [3; 4])),
                        bias,
                        property(&fields, "BiasScale")
                            .map_or(Some(1.0), |value| finite_float(pkg, value))?,
                        field_enabled(pkg, &fields, "bNormalize"),
                    )
                } else {
                    sample
                }
            }
            "MaterialExpressionConstant" => Expr::Constant([channel("R"); 4]),
            "MaterialExpressionConstant2Vector" => {
                Expr::Vector([channel("R"), channel("G"), 0.0, 0.0], 2)
            }
            "MaterialExpressionConstant3Vector" => {
                Expr::Vector(["R", "G", "B", "A"].map(channel), 3)
            }
            "MaterialExpressionConstant4Vector" => {
                Expr::Vector(["R", "G", "B", "A"].map(channel), 4)
            }
            "MaterialExpressionVertexColor" if native_graph => {
                self.uses_vertex_color = true;
                Expr::VertexColor
            }
            "MaterialExpressionMeshEmitterVertexColor" if native_graph => Expr::ParticleColor,
            "MaterialExpressionTime" if native_graph => {
                self.uses_time = true;
                if field_enabled(pkg, &fields, "bIgnorePause") {
                    Expr::RealTime
                } else {
                    Expr::Time
                }
            }
            "MaterialExpressionLightVector" if native_graph => {
                self.view_offset = true;
                Expr::LightVector
            }
            "MaterialExpressionLensFlareIntensity"
            | "MaterialExpressionLensFlareOcclusion"
            | "MaterialExpressionLensFlareRadialDistance"
                if native_graph =>
            {
                self.view_offset = true;
                Expr::LensFlare(match class.as_str() {
                    "MaterialExpressionLensFlareIntensity" => "intensity",
                    "MaterialExpressionLensFlareOcclusion" => "occlusion",
                    _ => "radial_distance",
                })
            }
            "MaterialExpressionDestDepth" if native_graph => {
                self.view_offset = true;
                Expr::SceneDepth(None, field_enabled(pkg, &fields, "bNormalize"))
            }
            "MaterialExpressionCameraVector" if native_graph => {
                self.view_offset = true;
                Expr::TangentView
            }
            "MaterialExpressionReflectionVector" if native_graph => {
                self.view_offset = true;
                Expr::Reflection
            }
            "MaterialExpressionScreenPosition" if native_graph => {
                self.view_offset = true;
                Expr::ScreenPosition
            }
            "MaterialExpressionPixelDepth" if native_graph => {
                self.view_offset = true;
                Expr::PixelDepth
            }
            "MaterialExpressionSceneDepth" | "MaterialExpressionSceneTexture" if native_graph => {
                let coordinates = property(&fields, "Coordinates")
                    .filter(|input| input_expression(pkg, input).is_some())
                    .map(|input| self.input(input, false, depth).map(Box::new))
                    .map_or(Some(None), |input| input.map(Some))?;
                self.view_offset = true;
                if class == "MaterialExpressionSceneDepth" {
                    Expr::SceneDepth(coordinates, field_enabled(pkg, &fields, "bNormalize"))
                } else {
                    Expr::SceneColor(coordinates)
                }
            }
            "MaterialExpressionTextureCoordinate" if native_graph => {
                let index = property(&fields, "CoordinateIndex")
                    .and_then(|p| object_value(pkg, p))
                    .unwrap_or(0);
                let index = usize::try_from(index).ok().filter(|&value| value <= 7)?;
                let tiling = [
                    property(&fields, "UTiling").map_or(Some(1.0), |p| finite_float(pkg, p))?,
                    property(&fields, "VTiling").map_or(Some(1.0), |p| finite_float(pkg, p))?,
                ];
                let unmirror =
                    ["UnMirrorU", "UnMirrorV"].map(|name| field_enabled(pkg, &fields, name));
                if unmirror == [false; 2] {
                    Expr::TextureCoordinates(index, tiling)
                } else {
                    self.view_offset = true;
                    Expr::UnmirroredCoordinates(index, tiling, unmirror)
                }
            }
            "MaterialExpressionTransform" if native_graph => {
                use super::props;
                let destination = fields
                    .iter()
                    .find(|(t, _)| t.name == "TransformType")
                    .map_or(Some("0".to_string()), |(tag, payload)| {
                        props::read_enum_value(&mut PkgReader::new(payload, pkg), pkg, tag).ok()
                    })?;
                let destination = match destination.as_str() {
                    "0" | "TRANSFORM_World" => "WORLD",
                    "1" | "TRANSFORM_View" => "VIEW",
                    "2" | "TRANSFORM_Local" => "LOCAL",
                    _ => return None,
                };
                Expr::Transform(child("Input", normal)?, destination)
            }
            "MaterialExpressionTransformPosition" if native_graph => {
                Expr::Unproject(child("Input", false)?)
            }
            "MaterialExpressionAbs" => Expr::Abs(child("Input", normal)?),
            "MaterialExpressionCeil" => Expr::Ceil(child("Input", normal)?),
            "MaterialExpressionFloor" => Expr::Floor(child("Input", normal)?),
            "MaterialExpressionNormalize" => {
                let input = child("VectorInput", normal)?;
                let width = self.width(&input);
                Expr::Normalize(input, width)
            }
            "MaterialExpressionConstantClamp" => Expr::Clamp(
                child("Input", normal)?,
                Box::new(Expr::Constant([channel("Min"); 4])),
                Box::new(Expr::Constant(
                    [property(&fields, "Max")
                        .and_then(|p| finite_float(pkg, p))
                        .unwrap_or(1.0); 4],
                )),
            ),
            "MaterialExpressionSquareRoot" => Expr::Sqrt(child("Input", normal)?),
            "MaterialExpressionDivide" => Expr::Divide(child("A", normal)?, child("B", false)?),
            "MaterialExpressionAppendVector" => {
                let a = child("A", normal)?;
                let b = child("B", normal)?;
                let na = self.width(&a);
                let nb = self.width(&b);
                if na + nb > 4 {
                    return None;
                }
                Expr::Append(a, na, b, nb)
            }
            "MaterialExpressionDotProduct" if native_graph => {
                Expr::Dot(child("A", normal)?, child("B", normal)?)
            }
            "MaterialExpressionDepthBiasedAlpha" if native_graph => {
                let scale = property(&fields, "BiasScale")
                    .map_or(Some(1.0), |value| finite_float(pkg, value))?;
                let mut input = |name| {
                    if property(&fields, name).is_some() {
                        child(name, false)
                    } else {
                        Some(Box::new(Expr::Constant([1.0; 4])))
                    }
                };
                Expr::DepthBiasedAlpha(input("Alpha")?, input("Bias")?, scale)
            }
            "MaterialExpressionDepthBiasedBlend" if native_graph => {
                let scale = property(&fields, "BiasScale")
                    .map_or(Some(1.0), |value| finite_float(pkg, value))?;
                let rgb = child("RGB", false)?;
                let mut optional = |name| {
                    if property(&fields, name)
                        .and_then(|p| input_expression(pkg, p))
                        .is_some()
                    {
                        child(name, false)
                    } else {
                        Some(Box::new(Expr::Constant([1.0; 4])))
                    }
                };
                let result = Expr::DepthBiasedBlend(
                    rgb,
                    optional("Alpha")?,
                    optional("Bias")?,
                    scale,
                    field_enabled(pkg, &fields, "bNormalize"),
                );
                self.view_offset = true;
                result
            }
            "MaterialExpressionSine" | "MaterialExpressionCosine" if native_graph => {
                let period = property(&fields, "Period")
                    .map_or(Some(1.0), |value| finite_float(pkg, value))?;
                let input = child("Input", normal)?;
                if class == "MaterialExpressionSine" {
                    Expr::Sine(input, period)
                } else {
                    Expr::Cosine(input, period)
                }
            }
            "MaterialExpressionStaticSwitchParameter" => {
                let branch = self.static_branch(&fields)?;
                return self.input(property(&fields, branch)?, normal, depth);
            }
            "MaterialExpressionStaticComponentMaskParameter" => {
                let mask = self
                    .static_parameters?
                    .mask(pkg, &fields)
                    .unwrap_or_else(|| {
                        ["DefaultR", "DefaultG", "DefaultB", "DefaultA"]
                            .map(|name| field_enabled(pkg, &fields, name))
                    });
                self.resolved_static_parameter = true;
                let input = self.input(property(&fields, "Input")?, normal, depth)?;
                return swizzle(input, mask);
            }
            "MaterialExpressionFresnel" if native_graph => {
                let normal = if property(&fields, "Normal")
                    .and_then(|p| input_expression(pkg, p))
                    .is_some()
                {
                    Some(child("Normal", true)?)
                } else {
                    None
                };
                self.view_offset = true;
                Expr::Fresnel(
                    property(&fields, "Exponent")
                        .map_or(Some(3.0), |value| finite_float(pkg, value))?,
                    normal,
                )
            }
            "MaterialExpressionOneMinus" => Expr::OneMinus(child("Input", normal)?),
            "MaterialExpressionPower" => {
                Expr::Power(child("Base", normal)?, child("Exponent", false)?)
            }
            "MaterialExpressionScalarParameter" | "MaterialExpressionVectorParameter" => {
                let vector = class == "MaterialExpressionVectorParameter";
                let mut value = [0.0; 4];
                if let Some(payload) = property(&fields, "DefaultValue") {
                    value = if vector {
                        linear_color(self.pkg, payload)?
                    } else {
                        [finite_float(self.pkg, payload)?; 4]
                    };
                }
                let name = parameter_name(self.pkg, &fields).filter(|name| name != "None");
                let Some(name) = name else {
                    return native_graph.then_some(Expr::Constant(value));
                };
                let parameter = Parameter {
                    name,
                    value,
                    vector,
                };
                let existing = self
                    .affine_coordinates
                    .then(|| self.params.iter().position(|p| *p == parameter))
                    .flatten();
                let index = existing.unwrap_or_else(|| {
                    self.params.push(parameter);
                    self.params.len() - 1
                });
                Expr::Parameter(index)
            }
            "MaterialExpressionAdd" => Expr::Add(child("A", normal)?, child("B", normal)?),
            "MaterialExpressionSubtract" => {
                Expr::Subtract(child("A", normal)?, child("B", normal)?)
            }
            "MaterialExpressionMultiply" => {
                Expr::Multiply(child("A", normal)?, child("B", normal)?)
            }
            "MaterialExpressionLinearInterpolate" => {
                let result = Expr::Mix(
                    child("A", normal)?,
                    child("B", normal)?,
                    child("Alpha", false)?,
                );
                self.mixes += 1;
                result
            }
            "MaterialExpressionComponentMask" => {
                let mask = ["R", "G", "B", "A"].map(|name| field_enabled(pkg, &fields, name));
                swizzle(*child("Input", normal)?, mask)?
            }
            "MaterialExpressionDesaturation" => {
                let factors = match property(&fields, "LuminanceFactors") {
                    Some(payload) => {
                        let [r, g, b, _] = linear_color(pkg, payload)?;
                        [r, g, b]
                    }
                    None => [0.3, 0.59, 0.11],
                };
                let color = child("Input", normal)?;
                let percent = match property(&fields, "Percent")
                    .filter(|input| input_expression(pkg, input).is_some())
                {
                    Some(input) => Box::new(self.input(input, false, depth)?),
                    None => Box::new(Expr::Constant([1.0; 4])),
                };
                Expr::Desaturate(color, percent, factors)
            }
            "MaterialExpressionClamp" => {
                let min = if property(&fields, "Min").is_some() {
                    child("Min", false)?
                } else {
                    Box::new(Expr::Constant([0.0; 4]))
                };
                let max = if property(&fields, "Max").is_some() {
                    child("Max", false)?
                } else {
                    Box::new(Expr::Constant([1.0; 4]))
                };
                Expr::Clamp(child("Input", normal)?, min, max)
            }
            _ => return None,
        })
    }

    fn depth_blend_bias(&mut self, fields: &Tagged<'_>, depth: usize) -> Option<Box<Expr>> {
        match property(fields, "Bias").filter(|input| input_expression(self.pkg, input).is_some()) {
            Some(input) => self.input(input, false, depth).map(Box::new),
            None => Some(Box::new(Expr::Constant([1.0; 4]))),
        }
    }

    fn width(&self, expr: &Expr) -> usize {
        match expr {
            Expr::Vector(_, width) => *width,
            Expr::Parameter(i) => {
                if self.params[*i].vector {
                    4
                } else {
                    1
                }
            }
            Expr::Sample(_)
            | Expr::VertexColor
            | Expr::ParticleColor
            | Expr::ScreenPosition
            | Expr::SceneColor(_)
            | Expr::DepthBiasedBlend(_, _, _, _, _) => 4,
            Expr::Reflection
            | Expr::TangentView
            | Expr::LightVector
            | Expr::Transform(_, _)
            | Expr::Unproject(_) => 3,
            Expr::TextureCoordinates(_, _) | Expr::UnmirroredCoordinates(_, _, _) => 2,
            Expr::Normalize(_, width) => *width,
            Expr::Swizzle(_, channels) => {
                channels.windows(2).take_while(|c| c[0] != c[1]).count() + 1
            }
            Expr::Append(_, a, _, b) => a + b,
            Expr::Add(a, b)
            | Expr::Subtract(a, b)
            | Expr::Multiply(a, b)
            | Expr::Divide(a, b)
            | Expr::Mix(a, b, _) => self.width(a).max(self.width(b)),
            Expr::OneMinus(a)
            | Expr::Ceil(a)
            | Expr::Floor(a)
            | Expr::Abs(a)
            | Expr::Sqrt(a)
            | Expr::Power(a, _)
            | Expr::Clamp(a, _, _)
            | Expr::Sine(a, _)
            | Expr::Cosine(a, _)
            | Expr::Desaturate(a, _, _) => self.width(a),
            _ => 1,
        }
    }

    fn coordinates(&mut self, reference: i32, depth: usize) -> Option<Coordinates> {
        let depth = depth.checked_sub(1)?;
        let (class, fields) = expression(self.pkg, self.data, reference)?;
        let value = |name, default| {
            property(&fields, name).map_or(Some(default), |p| finite_float(self.pkg, p))
        };
        let input_ref = |name| property(&fields, name).and_then(|p| input_expression(self.pkg, p));
        if class == "MaterialExpressionStaticSwitchParameter" {
            let branch = self.static_branch(&fields)?;
            return self.coordinates(input_ref(branch)?, depth);
        }
        if class == "MaterialExpressionTextureCoordinate" {
            let index = property(&fields, "CoordinateIndex")
                .and_then(|payload| object_value(self.pkg, payload))
                .unwrap_or(0);
            if !(0..=7).contains(&index) {
                return None;
            }
            let unmirror =
                ["UnMirrorU", "UnMirrorV"].map(|name| field_enabled(self.pkg, &fields, name));
            if unmirror != [false; 2] {
                return self.native_graph.then_some(Coordinates::Unmirrored(
                    index as usize,
                    [value("UTiling", 1.0)?, value("VTiling", 1.0)?],
                    unmirror,
                ));
            }
            if index != 0 {
                return Some(Coordinates::Channel(
                    index as usize,
                    [value("UTiling", 1.0)?, value("VTiling", 1.0)?],
                ));
            }
        }
        if class == "MaterialExpressionBumpOffset" {
            let input = match input_ref("Coordinate") {
                Some(input) => self.coordinates(input, depth)?,
                None => Coordinates::Affine([1.0; 2], [0.0; 2]),
            };
            let height = self.input(property(&fields, "Height")?, false, depth)?;
            self.view_offset = true;
            return Some(Coordinates::BumpOffset(
                Box::new(input),
                height,
                value("HeightRatio", 0.05)?,
                value("ReferencePlane", 0.5)?,
            ));
        }
        if matches!(
            class.as_str(),
            "MaterialExpressionReflectionVector"
                | "MaterialExpressionComponentMask"
                | "MaterialExpressionStaticComponentMaskParameter"
        ) {
            return Some(Coordinates::Vector(Box::new(
                self.node(reference, false, depth)?,
            )));
        }
        if !matches!(
            class.as_str(),
            "MaterialExpressionPanner" | "MaterialExpressionRotator"
        ) {
            if let Some((tiling, offset)) = self.affine_uv(reference, depth) {
                return Some(Coordinates::Affine(tiling, offset));
            }
            if matches!(
                class.as_str(),
                "MaterialExpressionAdd" | "MaterialExpressionSubtract"
            ) {
                let input = self.input(property(&fields, "A")?, false, depth)?;
                let offset = self.input(property(&fields, "B")?, false, depth)?;
                return Some(if class == "MaterialExpressionAdd" {
                    Coordinates::Add(Box::new(Coordinates::FromVector(input)), offset)
                } else {
                    Coordinates::Subtract(Box::new(Coordinates::FromVector(input)), offset)
                });
            }
            if class == "MaterialExpressionMultiply" {
                for (coord, scale) in [("A", "B"), ("B", "A")] {
                    let scale_ref = input_ref(scale)?;
                    if matches!(
                        expression(self.pkg, self.data, scale_ref)?.0.as_str(),
                        "MaterialExpressionConstant" | "MaterialExpressionScalarParameter"
                    ) {
                        let coord = self.coordinates(input_ref(coord)?, depth)?;
                        let scale = self.input(property(&fields, scale)?, false, depth)?;
                        return Some(Coordinates::Scale(Box::new(coord), scale));
                    }
                }
            }
            return self
                .node(reference, false, depth)
                .map(Coordinates::FromVector);
        }
        let speed = [value("SpeedX", 0.0)?, value("SpeedY", 0.0)?];
        let center = [value("CenterX", 0.5)?, value("CenterY", 0.5)?];
        let rotation_speed = value("Speed", 0.25)?;
        let input =
            match property(&fields, "Coordinate").and_then(|p| input_expression(self.pkg, p)) {
                Some(r) => self.coordinates(r, depth)?,
                None => Coordinates::Affine([1.0; 2], [0.0; 2]),
            };
        let time = property(&fields, "Time").filter(|p| input_expression(self.pkg, p).is_some());
        let time = match time {
            Some(payload) => Some(self.input(payload, false, depth)?),
            None => {
                self.uses_time = true;
                None
            }
        };
        Some(if class == "MaterialExpressionPanner" {
            Coordinates::Pan(Box::new(input), speed, time)
        } else {
            Coordinates::Rotate(Box::new(input), center, rotation_speed, time)
        })
    }

    fn affine_uv(&mut self, reference: i32, depth: usize) -> Option<([f32; 2], [f32; 2])> {
        let depth = depth.checked_sub(1)?;
        let (class, fields) = expression(self.pkg, self.data, reference)?;
        if class == "MaterialExpressionTextureCoordinate" {
            return self.uv(reference).map(|(tiling, _)| (tiling, [0.0; 2]));
        }
        if class == "MaterialExpressionStaticSwitchParameter" {
            let branch = self.static_branch(&fields)?;
            let input = property(&fields, branch)?;
            return self.affine_uv(input_expression(self.pkg, input)?, depth);
        }
        let input = |name| {
            let input = property(&fields, name)?;
            if field_enabled(self.pkg, &tagged(self.pkg, input)?, "Mask") {
                return None;
            }
            input_expression(self.pkg, input)
        };
        let (pkg, data) = (self.pkg, self.data);
        let constant = |reference| {
            let (class, fields) = expression(pkg, data, reference)?;
            let component =
                |name| property(&fields, name).map_or(Some(0.0), |p| finite_float(pkg, p));
            match class.as_str() {
                "MaterialExpressionConstant" => Some([component("R")?; 2]),
                "MaterialExpressionConstant2Vector" => Some([component("R")?, component("G")?]),
                _ => None,
            }
        };
        let a = input("A")?;
        let b = input("B")?;
        let mut transform = |uv, value, reversed| {
            let (mut scale, mut offset) = self.affine_uv(uv, depth)?;
            let value = constant(value)?;
            for i in 0..2 {
                match (class.as_str(), reversed) {
                    ("MaterialExpressionMultiply", _) => {
                        scale[i] *= value[i];
                        offset[i] *= value[i];
                    }
                    ("MaterialExpressionAdd", _) => offset[i] += value[i],
                    ("MaterialExpressionSubtract", false) => offset[i] -= value[i],
                    ("MaterialExpressionSubtract", true) => {
                        scale[i] = -scale[i];
                        offset[i] = value[i] - offset[i];
                    }
                    _ => return None,
                }
            }
            scale
                .iter()
                .chain(&offset)
                .all(|v| v.is_finite())
                .then_some((scale, offset))
        };
        transform(a, b, false).or_else(|| transform(b, a, true))
    }

    fn static_branch(&mut self, fields: &Tagged<'_>) -> Option<&'static str> {
        let value = self
            .static_parameters?
            .switch(self.pkg, fields)
            .unwrap_or_else(|| field_enabled(self.pkg, fields, "DefaultValue"));
        self.resolved_static_parameter = true;
        Some(if value { "A" } else { "B" })
    }

    fn uv(&self, reference: i32) -> Option<([f32; 2], bool)> {
        let (class, fields) = expression(self.pkg, self.data, reference)?;
        let (class, fields, offset) = if class == "MaterialExpressionBumpOffset" {
            let uv = property(&fields, "Coordinate").and_then(|p| input_expression(self.pkg, p));
            let Some(uv) = uv else {
                return Some(([1.0; 2], true));
            };
            let (class, fields) = expression(self.pkg, self.data, uv)?;
            (class, fields, true)
        } else {
            (class, fields, false)
        };
        if class != "MaterialExpressionTextureCoordinate"
            || property(&fields, "CoordinateIndex")
                .and_then(|p| object_value(self.pkg, p))
                .unwrap_or(0)
                != 0
            || ["UnMirrorU", "UnMirrorV"]
                .into_iter()
                .any(|name| field_enabled(self.pkg, &fields, name))
        {
            return None;
        }
        let tiling = ["UTiling", "VTiling"].map(|name| {
            property(&fields, name)
                .and_then(|p| finite_float(self.pkg, p))
                .unwrap_or(1.0)
        });
        tiling.iter().all(|v| *v > 0.0).then_some((tiling, offset))
    }
}

fn field_enabled(pkg: &Package, fields: &Tagged<'_>, name: &str) -> bool {
    fields.iter().any(|(t, p)| {
        t.name == name && (t.bool_value || object_value(pkg, p).is_some_and(|v| v != 0))
    })
}

fn swizzle(expr: Expr, selected: [bool; 4]) -> Option<Expr> {
    let indices: Vec<_> = (0..4).filter(|&i| selected[i]).collect();
    let channels = match indices.as_slice() {
        &[i] => [i; 4],
        &[a, b] => [a, b, b, b],
        &[a, b, c] => [a, b, c, c],
        &[0, 1, 2, 3] => return Some(expr),
        _ => return None,
    };
    Some(Expr::Swizzle(Box::new(expr), channels))
}
