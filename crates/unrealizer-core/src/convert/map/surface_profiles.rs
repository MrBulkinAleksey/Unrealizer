use crate::assets::ue3::material::layers::{Expr, Program};
use crate::ir::{IrTexture, IrTextureMip};

use super::{decode_srgb, encode_srgb};

pub(super) fn bake_layers(
    program: &Program,
    textures: Vec<IrTexture>,
    name: String,
    normal: bool,
) -> Option<(IrTexture, [f32; 2])> {
    let periods = [period(program, 0)?, period(program, 1)?];
    let mut size = [1; 2];
    let mut samples = Vec::with_capacity(textures.len());
    for (sample, texture) in program.samples.iter().zip(textures) {
        let texture = if sample.normal {
            texture.to_unreal_normal()?
        } else {
            texture
        };
        let mip = texture.base()?;
        for (axis, extent) in [mip.width, mip.height].into_iter().enumerate() {
            if extent == 0 {
                return None;
            }
            let pixels = extent as f32 * periods[axis] * sample.tiling[axis];
            size[axis] = size[axis].max(pixels.ceil().min(2048.0) as u32);
        }
        let srgb = texture.srgb;
        samples.push((
            texture.mips.into_iter().next()?,
            sample.tiling,
            sample.normal,
            srgb,
        ));
    }
    let constants: Vec<_> = program.constants().collect();
    let mut values = vec![[0.0; 4]; samples.len()];
    let mut pixels = Vec::with_capacity((size[0] * size[1] * 4) as usize);
    for y in 0..size[1] {
        for x in 0..size[0] {
            let uv = [
                (x as f32 + 0.5) * periods[0] / size[0] as f32,
                (y as f32 + 0.5) * periods[1] / size[1] as f32,
            ];
            for ((mip, tiling, signed, srgb), value) in samples.iter().zip(&mut values) {
                let [u, v] = [uv[0] * tiling[0], uv[1] * tiling[1]];
                let x = (u.rem_euclid(1.0) * mip.width as f32) as usize;
                let y = (v.rem_euclid(1.0) * mip.height as f32) as usize;
                let offset = (y * mip.width as usize + x) * 4;
                for (i, dst) in value.iter_mut().enumerate() {
                    let channel = mip.pixels[offset + i];
                    *dst = if i == 3 {
                        f32::from(channel) / 255.0
                    } else if *signed {
                        f32::from(channel) / 127.5 - 1.0
                    } else if *srgb {
                        decode_srgb(channel)
                    } else {
                        f32::from(channel) / 255.0
                    };
                }
            }
            let color = eval(&program.root, &values, &constants);
            pixels.extend(color[..3].iter().map(|&v| {
                if normal {
                    ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * 255.0).round() as u8
                } else {
                    encode_srgb(v)
                }
            }));
            pixels.push(255);
        }
    }
    let mut texture = IrTexture::new(name);
    texture.srgb = !normal;
    texture
        .push_mip(IrTextureMip::new(size[0], size[1], pixels).ok()?)
        .ok()?;
    Some((texture, periods.map(f32::recip)))
}

/// A single repeating tile must cover an integer number of repeats of each
/// sample. Irrational or very long periods leave the portable fallback intact.
fn period(program: &Program, axis: usize) -> Option<f32> {
    (1..=16).map(|p| p as f32).find(|p| {
        program.samples.iter().all(|sample| {
            let repeats = p * sample.tiling[axis];
            repeats.is_finite() && repeats >= 0.99999 && (repeats - repeats.round()).abs() < 1e-5
        })
    })
}

fn eval(expr: &Expr, samples: &[[f32; 4]], constants: &[[f32; 4]]) -> [f32; 4] {
    let both = |a, b| (eval(a, samples, constants), eval(b, samples, constants));
    match expr {
        Expr::Constant(value) | Expr::Vector(value, _) => *value,
        Expr::Parameter(i) => constants[*i],
        Expr::Sample(i) => samples[*i],
        Expr::VertexColor
        | Expr::ParticleColor
        | Expr::Time
        | Expr::RealTime
        | Expr::LightVector
        | Expr::LensFlare(_)
        | Expr::TangentView
        | Expr::Reflection
        | Expr::ScreenPosition
        | Expr::PixelDepth
        | Expr::SceneDepth(_, _)
        | Expr::SceneColor(_)
        | Expr::TextureCoordinates(_, _)
        | Expr::UnmirroredCoordinates(_, _, _)
        | Expr::Transform(_, _)
        | Expr::Unproject(_)
        | Expr::Dot(_, _)
        | Expr::DepthBiasedAlpha(_, _, _)
        | Expr::DepthBiasedBlend(_, _, _, _, _)
        | Expr::Sine(_, _)
        | Expr::Cosine(_, _)
        | Expr::Fresnel(_, _) => {
            unreachable!("native material operation in a static layer")
        }
        Expr::Abs(a) => eval(a, samples, constants).map(f32::abs),
        Expr::Ceil(a) => eval(a, samples, constants).map(f32::ceil),
        Expr::Floor(a) => eval(a, samples, constants).map(f32::floor),
        Expr::Normalize(a, width) => {
            let value = eval(a, samples, constants);
            let length = value[..*width].iter().map(|v| v * v).sum::<f32>().sqrt();
            value.map(|v| if length > 0.000001 { v / length } else { 0.0 })
        }
        Expr::Sqrt(a) => eval(a, samples, constants).map(|v| v.max(0.0).sqrt()),
        Expr::OneMinus(a) => eval(a, samples, constants).map(|v| 1.0 - v),
        Expr::Power(a, b) => {
            let (a, b) = both(a, b);
            std::array::from_fn(|i| a[i].abs().max(1.0e-8).powf(b[i]))
        }
        Expr::Divide(a, b) => {
            let (a, b) = both(a, b);
            std::array::from_fn(|i| if b[i] == 0.0 { 0.0 } else { a[i] / b[i] })
        }
        Expr::Append(a, na, b, nb) => {
            let (a, b) = both(a, b);
            let mut out = [0.0; 4];
            out[..*na].copy_from_slice(&a[..*na]);
            out[*na..*na + *nb].copy_from_slice(&b[..*nb]);
            out
        }
        Expr::Swizzle(expr, channels) => {
            let value = eval(expr, samples, constants);
            channels.map(|i| value[i])
        }
        Expr::Add(a, b) => {
            let (a, b) = both(a, b);
            std::array::from_fn(|i| a[i] + b[i])
        }
        Expr::Subtract(a, b) => {
            let (a, b) = both(a, b);
            std::array::from_fn(|i| a[i] - b[i])
        }
        Expr::Multiply(a, b) => {
            let (a, b) = both(a, b);
            std::array::from_fn(|i| a[i] * b[i])
        }
        Expr::Mix(a, b, f) => {
            let (a, b) = both(a, b);
            let f = eval(f, samples, constants);
            std::array::from_fn(|i| a[i] * (1.0 - f[i]) + b[i] * f[i])
        }
        Expr::Desaturate(input, fraction, weights) => {
            let (color, fraction) = both(input, fraction);
            let gray = color[..3]
                .iter()
                .zip(weights)
                .map(|(c, w)| c * w)
                .sum::<f32>();
            std::array::from_fn(|i| color[i] + (gray - color[i]) * fraction[0])
        }
        Expr::Clamp(input, min, max) => {
            let (lo, hi) = both(min, max);
            let value = eval(input, samples, constants);
            std::array::from_fn(|i| value[i].max(lo[i]).min(hi[i]))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_mix_combines_three_layers_using_an_independent_mask() {
        let sample = |i| Box::new(Expr::Sample(i));
        let mask = Box::new(Expr::Swizzle(sample(3), [0; 4]));
        let first = Box::new(Expr::Mix(sample(0), sample(1), mask));
        let nested = Expr::Mix(first, sample(2), Box::new(Expr::Parameter(0)));
        let colors = [
            [1.0, 0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0, 1.0],
            [0.25, 0.75, 0.0, 1.0],
        ];
        assert_eq!(
            eval(&nested, &colors, &[[0.5; 4]]),
            [0.375, 0.125, 0.5, 1.0]
        );
    }
}
