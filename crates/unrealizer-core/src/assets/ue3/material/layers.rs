//! Static material-expression graphs that can be baked into a repeating tile.
use super::{
    export_bytes, expression, finite_float, input_expression, instance_parameter, linear_color,
    object_value, parameter_name, property, tagged, Tagged,
};
use crate::package::Package;

pub(crate) struct Layers {
    pub color: Program,
    pub normal: Option<Program>,
}

pub(crate) struct Program {
    pub root: Expr,
    pub samples: Vec<Sample>,
    params: Vec<Parameter>,
    pub mixes: usize,
    pub view_offset: bool,
}

impl Program {
    pub fn constants(&self) -> impl Iterator<Item = [f32; 4]> + '_ {
        self.params.iter().map(|p| p.value)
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

struct Parameter {
    name: String,
    value: [f32; 4],
    vector: bool,
}

pub(crate) struct Sample {
    pub reference: i32,
    pub tiling: [f32; 2],
    pub normal: bool,
    name: Option<String>,
}

pub(crate) enum Expr {
    Constant([f32; 4]),
    Parameter(usize),
    Sample(usize),
    Swizzle(Box<Expr>, [usize; 4]),
    Add(Box<Expr>, Box<Expr>),
    Subtract(Box<Expr>, Box<Expr>),
    Multiply(Box<Expr>, Box<Expr>),
    Mix(Box<Expr>, Box<Expr>, Box<Expr>),
    Clamp(Box<Expr>, Box<Expr>, Box<Expr>),
}

pub(super) fn read(pkg: &Package, data: &[u8], fields: &Tagged<'_>) -> Option<Layers> {
    let color = Parser::read(pkg, data, property(fields, "DiffuseColor")?, false)?;
    if color.mixes == 0 || color.samples.len() < 2 {
        return None;
    }
    let normal = property(fields, "Normal").and_then(|p| Parser::read(pkg, data, p, true));
    Some(Layers { color, normal })
}

struct Parser<'a> {
    pkg: &'a Package,
    data: &'a [u8],
    samples: Vec<Sample>,
    params: Vec<Parameter>,
    budget: usize,
    mixes: usize,
    view_offset: bool,
}

impl<'a> Parser<'a> {
    fn read(pkg: &'a Package, data: &'a [u8], input: &[u8], normal: bool) -> Option<Program> {
        let mut parser = Self {
            pkg,
            data,
            samples: Vec::new(),
            params: Vec::new(),
            budget: 96,
            mixes: 0,
            view_offset: false,
        };
        let root = parser.input(input, normal, 16)?;
        Some(Program {
            root,
            samples: parser.samples,
            params: parser.params,
            mixes: parser.mixes,
            view_offset: parser.view_offset,
        })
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
        let mut child = |name, normal| {
            self.input(property(&fields, name)?, normal, depth)
                .map(Box::new)
        };
        Some(match class.as_str() {
            "MaterialExpressionTextureSample" | "MaterialExpressionTextureSampleParameter2D" => {
                let (tiling, view_offset) = property(&fields, "Coordinates")
                    .and_then(|p| input_expression(self.pkg, p))
                    .map_or(Some(([1.0; 2], false)), |r| self.uv(r))?;
                self.view_offset |= view_offset;
                let index = self.samples.len();
                self.samples.push(Sample {
                    reference: property(&fields, "Texture")
                        .and_then(|p| object_value(self.pkg, p))
                        .unwrap_or(0),
                    tiling,
                    normal,
                    name: parameter_name(self.pkg, &fields),
                });
                Expr::Sample(index)
            }
            "MaterialExpressionConstant" => Expr::Constant([channel("R"); 4]),
            "MaterialExpressionConstant3Vector" | "MaterialExpressionConstant4Vector" => {
                Expr::Constant(["R", "G", "B", "A"].map(channel))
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
                let index = self.params.len();
                self.params.push(Parameter {
                    name: parameter_name(self.pkg, &fields)?,
                    value,
                    vector,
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
            "MaterialExpressionClamp" => Expr::Clamp(
                child("Input", normal)?,
                child("Min", false)?,
                child("Max", false)?,
            ),
            _ => return None,
        })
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
        &[a, b, c] => [a, b, c, c],
        &[0, 1, 2, 3] => return Some(expr),
        _ => return None,
    };
    Some(Expr::Swizzle(Box::new(expr), channels))
}
