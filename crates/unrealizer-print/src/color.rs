//! Colour for printing: keep full textures (full-colour printers, 3MF/OBJ
//! viewers) or reduce to a few filament colours (multi-material FDM such as
//! an AMS or MMU).

use crate::model::{Material, Mesh};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ColorMode {
    /// Full textures (3MF texture groups, OBJ + MTL + PNG).
    Texture,
    /// Reduce to this many solid colours, one per filament.
    Palette(u8),
    /// Geometry only.
    None,
}

/// Reduce every triangle's colour to at most `n` colours (area-weighted
/// k-means). Returns the palette and a palette index per triangle.
pub fn palette(mesh: &Mesh, materials: &[Material], n: u8) -> (Vec<[u8; 3]>, Vec<u8>) {
    let n = n.clamp(1, 16) as usize;
    let tri_colors: Vec<[f32; 3]> = (0..mesh.triangles.len())
        .map(|t| {
            let c = mesh.triangle_color(t, materials);
            [c[0] as f32, c[1] as f32, c[2] as f32]
        })
        .collect();
    let weights: Vec<f32> = (0..mesh.triangles.len())
        .map(|t| mesh.area(t).max(1e-6))
        .collect();
    if tri_colors.is_empty() {
        return (vec![[200, 200, 200]], Vec::new());
    }
    let d2 = |a: &[f32; 3], b: &[f32; 3]| {
        (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
    };
    // Deterministic farthest-point seeding from the area-weighted mean.
    let total: f32 = weights.iter().sum();
    let mean = tri_colors
        .iter()
        .zip(&weights)
        .fold([0.0f32; 3], |acc, (c, w)| {
            [
                acc[0] + c[0] * w / total,
                acc[1] + c[1] * w / total,
                acc[2] + c[2] * w / total,
            ]
        });
    let first = tri_colors
        .iter()
        .min_by(|a, b| d2(a, &mean).partial_cmp(&d2(b, &mean)).unwrap())
        .copied()
        .unwrap_or(mean);
    let mut centers = vec![first];
    while centers.len() < n {
        let far = tri_colors
            .iter()
            .zip(&weights)
            .map(|(c, w)| {
                let d = centers
                    .iter()
                    .map(|k| d2(c, k))
                    .fold(f32::INFINITY, f32::min);
                (d * w.sqrt(), *c)
            })
            .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        match far {
            Some((d, c)) if d > 1.0 => centers.push(c),
            _ => break,
        }
    }
    let mut assign = vec![0u8; tri_colors.len()];
    for _ in 0..12 {
        for (i, c) in tri_colors.iter().enumerate() {
            assign[i] = centers
                .iter()
                .enumerate()
                .min_by(|a, b| d2(c, a.1).partial_cmp(&d2(c, b.1)).unwrap())
                .map(|(k, _)| k as u8)
                .unwrap_or(0);
        }
        let mut sums = vec![[0.0f32; 4]; centers.len()];
        for (i, c) in tri_colors.iter().enumerate() {
            let s = &mut sums[assign[i] as usize];
            let w = weights[i];
            s[0] += c[0] * w;
            s[1] += c[1] * w;
            s[2] += c[2] * w;
            s[3] += w;
        }
        for (k, s) in sums.iter().enumerate() {
            if s[3] > 0.0 {
                centers[k] = [s[0] / s[3], s[1] / s[3], s[2] / s[3]];
            }
        }
    }
    let pal = centers
        .iter()
        .map(|c| c.map(|v| v.round().clamp(0.0, 255.0) as u8))
        .collect();
    (pal, assign)
}

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02X}{:02X}{:02X}", c[0], c[1], c[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    #[test]
    fn two_colour_mesh_gives_two_entries() {
        let mut m = Mesh::default();
        for (i, z) in [0.0f32, 5.0, 10.0, 15.0].iter().enumerate() {
            let b = m.positions.len() as u32;
            m.positions.extend([
                Vec3::new(0.0, 0.0, *z),
                Vec3::new(1.0, 0.0, *z),
                Vec3::new(0.0, 1.0, *z),
            ]);
            m.triangles.push([b, b + 1, b + 2]);
            m.material.push((i % 2) as u32);
        }
        let mats = [
            Material::solid("red", [1.0, 0.0, 0.0, 1.0]),
            Material::solid("blue", [0.0, 0.0, 1.0, 1.0]),
        ];
        let (pal, idx) = palette(&m, &mats, 4);
        assert_eq!(pal.len(), 2);
        assert_eq!(idx[0], idx[2]);
        assert_ne!(idx[0], idx[1]);
    }
}
