//! A display base (round or square plinth) sized to the model's feet.

use glam::Vec3;

use crate::model::Mesh;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BaseShape {
    Round,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BaseOptions {
    pub shape: BaseShape,
    pub height_mm: f32,
    /// Extra room around the footprint.
    pub margin_mm: f32,
    /// Fixed diameter / side length instead of fitting the footprint.
    pub size_mm: Option<f32>,
}

impl Default for BaseOptions {
    fn default() -> Self {
        BaseOptions {
            shape: BaseShape::Round,
            height_mm: 3.0,
            margin_mm: 3.0,
            size_mm: None,
        }
    }
}

/// How far the model sinks into the base so the two fuse when sliced.
pub const EMBED_MM: f32 = 0.6;

/// Lift `model` onto a base and return the base mesh (material 0). The model
/// is expected to stand on z = 0, centred on the origin.
pub fn add_base(model: &mut Mesh, opts: &BaseOptions) -> Mesh {
    let Some((lo, hi)) = model.bounds() else {
        return Mesh::default();
    };
    // Footprint: everything near the bottom (feet, a weapon's underside).
    let band = lo.z + ((hi.z - lo.z) * 0.08).max(2.0);
    let feet: Vec<Vec3> = model
        .triangles
        .iter()
        .flat_map(|t| t.iter())
        .map(|&i| model.positions[i as usize])
        .filter(|p| p.z <= band)
        .collect();
    let (flo, fhi) = feet.iter().fold(
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY)),
        |(a, b), p| (a.min(*p), b.max(*p)),
    );
    let center = Vec3::new((flo.x + fhi.x) * 0.5, (flo.y + fhi.y) * 0.5, 0.0);
    let (segments, phase, radius) = match opts.shape {
        BaseShape::Round => {
            let r = feet
                .iter()
                .map(|p| Vec3::new(p.x - center.x, p.y - center.y, 0.0).length())
                .fold(0.0f32, f32::max);
            let r = opts
                .size_mm
                .map(|d| d * 0.5)
                .unwrap_or(r + opts.margin_mm)
                .max(8.0);
            (72, 0.0, r)
        }
        BaseShape::Square => {
            let half = ((fhi.x - flo.x).max(fhi.y - flo.y)) * 0.5;
            let half = opts
                .size_mm
                .map(|s| s * 0.5)
                .unwrap_or(half + opts.margin_mm)
                .max(8.0);
            (
                4,
                std::f32::consts::FRAC_PI_4,
                half * std::f32::consts::SQRT_2,
            )
        }
    };
    let h = opts.height_mm.max(0.8);
    let lift = h - EMBED_MM.min(h * 0.5) - lo.z;
    model.transform(|p| p + Vec3::Z * lift);

    // Bevelled prism: bottom ring at full size, top ring pulled in.
    let bevel = (h * 0.35).min(1.5);
    let top_scale = (radius - bevel) / radius;
    let mut base = Mesh::default();
    base.positions.push(center);
    base.positions.push(center + Vec3::Z * h);
    for k in 0..segments {
        let a = phase + k as f32 / segments as f32 * std::f32::consts::TAU;
        let d = Vec3::new(a.cos(), a.sin(), 0.0) * radius;
        base.positions.push(center + d);
        base.positions.push(center + d * top_scale + Vec3::Z * h);
    }
    let ring = |k: u32| 2 + (k % segments as u32) * 2;
    for k in 0..segments as u32 {
        let (b0, b1) = (ring(k), ring(k + 1));
        let (t0, t1) = (b0 + 1, b1 + 1);
        base.triangles.push([0, b1, b0]); // bottom faces down
        base.triangles.push([1, t0, t1]); // top faces up
        base.triangles.push([b0, b1, t1]); // sides face out
        base.triangles.push([b0, t1, t0]);
    }
    base.material = vec![0; base.triangles.len()];
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::{analyze, tests::split_cube, weld};

    #[test]
    fn base_is_closed_and_model_sits_in_it() {
        let mut m = split_cube(false);
        weld(&mut m, 1e-4);
        m.transform(|p| (p - Vec3::new(0.5, 0.5, 0.0)) * 20.0);
        for shape in [BaseShape::Round, BaseShape::Square] {
            let mut model = m.clone();
            let base = add_base(
                &mut model,
                &BaseOptions {
                    shape,
                    ..Default::default()
                },
            );
            let s = analyze(&base);
            assert!(s.watertight && s.volume_mm3 > 0.0, "{shape:?} {s:?}");
            let (lo, _) = model.bounds().unwrap();
            assert!((lo.z - (3.0 - EMBED_MM)).abs() < 1e-4);
        }
    }
}
