//! The printable mesh: plain triangles in millimetres, Z up, right-handed
//! (the convention STL, 3MF and every slicer use).

use std::sync::Arc;

use glam::Vec3;

/// An RGBA8 image, row-major, top-to-bottom.
#[derive(Debug, Clone, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    /// Nearest-texel sample with wrapping (glTF UV origin is top-left).
    pub fn sample(&self, uv: [f32; 2]) -> [u8; 4] {
        if self.width == 0 || self.height == 0 {
            return [255; 4];
        }
        let fx = uv[0] - uv[0].floor();
        let fy = uv[1] - uv[1].floor();
        let x = ((fx * self.width as f32) as u32).min(self.width - 1);
        let y = ((fy * self.height as f32) as u32).min(self.height - 1);
        let i = ((y * self.width + x) * 4) as usize;
        match self.rgba.get(i..i + 4) {
            Some(p) => [p[0], p[1], p[2], p[3]],
            None => [255; 4],
        }
    }
}

/// One surface material.
#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    pub name: String,
    /// Linear-ish RGBA factor, 0..1 (multiplied with the texture).
    pub color: [f32; 4],
    pub texture: Option<Arc<Image>>,
}

impl Material {
    pub fn solid(name: impl Into<String>, color: [f32; 4]) -> Self {
        Material {
            name: name.into(),
            color,
            texture: None,
        }
    }

    /// Colour of this material at `uv`, as sRGB bytes.
    pub fn color_at(&self, uv: [f32; 2]) -> [u8; 4] {
        let t = self
            .texture
            .as_ref()
            .map(|t| t.sample(uv))
            .unwrap_or([255; 4]);
        let mut out = [0u8; 4];
        for i in 0..4 {
            out[i] = (t[i] as f32 * self.color[i].clamp(0.0, 1.0)).round() as u8;
        }
        out
    }
}

/// A triangle soup with optional per-corner UVs and per-triangle material
/// or colour. Vertices may be shared (after [`crate::repair::weld`]) or not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<Vec3>,
    pub triangles: Vec<[u32; 3]>,
    /// Per triangle: material index into [`Model::materials`].
    pub material: Vec<u32>,
    /// Per triangle, per corner UV. Empty when the mesh has no UVs.
    pub uvs: Vec<[[f32; 2]; 3]>,
    /// Per triangle baked colour (set by remeshing, which loses UVs).
    pub colors: Vec<[u8; 4]>,
}

impl Mesh {
    pub fn has_uvs(&self) -> bool {
        !self.uvs.is_empty() && self.uvs.len() == self.triangles.len()
    }

    pub fn has_colors(&self) -> bool {
        !self.colors.is_empty() && self.colors.len() == self.triangles.len()
    }

    pub fn bounds(&self) -> Option<(Vec3, Vec3)> {
        let mut it = self
            .triangles
            .iter()
            .flat_map(|t| t.iter())
            .map(|&i| self.positions[i as usize]);
        let first = it.next()?;
        Some(it.fold((first, first), |(lo, hi), p| (lo.min(p), hi.max(p))))
    }

    pub fn corner(&self, tri: usize, k: usize) -> Vec3 {
        self.positions[self.triangles[tri][k] as usize]
    }

    pub fn normal(&self, tri: usize) -> Vec3 {
        let (a, b, c) = (
            self.corner(tri, 0),
            self.corner(tri, 1),
            self.corner(tri, 2),
        );
        (b - a).cross(c - a).normalize_or_zero()
    }

    pub fn area(&self, tri: usize) -> f32 {
        let (a, b, c) = (
            self.corner(tri, 0),
            self.corner(tri, 1),
            self.corner(tri, 2),
        );
        (b - a).cross(c - a).length() * 0.5
    }

    /// Signed volume (positive when the closed surface faces outward).
    pub fn signed_volume(&self) -> f32 {
        let mut v = 0.0f64;
        for t in &self.triangles {
            let a = self.positions[t[0] as usize].as_dvec3();
            let b = self.positions[t[1] as usize].as_dvec3();
            let c = self.positions[t[2] as usize].as_dvec3();
            v += a.dot(b.cross(c));
        }
        (v / 6.0) as f32
    }

    pub fn surface_area(&self) -> f32 {
        (0..self.triangles.len()).map(|t| self.area(t)).sum()
    }

    pub fn transform(&mut self, f: impl Fn(Vec3) -> Vec3) {
        for p in &mut self.positions {
            *p = f(*p);
        }
    }

    /// Append another mesh, offsetting its material indices by `material_offset`.
    pub fn append(&mut self, other: &Mesh, material_offset: u32) {
        let base = self.positions.len() as u32;
        let before = self.triangles.len();
        let (self_uv, other_uv) = (self.has_uvs(), other.has_uvs());
        let (self_col, other_col) = (self.has_colors(), other.has_colors());
        self.positions.extend_from_slice(&other.positions);
        self.triangles
            .extend(other.triangles.iter().map(|t| t.map(|i| i + base)));
        self.material
            .extend(other.material.iter().map(|m| m + material_offset));
        let after = self.triangles.len();
        if self_uv || other_uv {
            self.uvs.resize(before, [[0.0; 2]; 3]);
            if other_uv {
                self.uvs.extend_from_slice(&other.uvs);
            }
            self.uvs.resize(after, [[0.0; 2]; 3]);
        }
        if self_col || other_col {
            const GREY: [u8; 4] = [200, 200, 200, 255];
            self.colors.resize(before, GREY);
            if other_col {
                self.colors.extend_from_slice(&other.colors);
            }
            self.colors.resize(after, GREY);
        }
    }

    /// Keep only the triangles for which `keep` is true; drops unused vertices.
    pub fn retain(&self, keep: impl Fn(usize) -> bool) -> Mesh {
        let mut remap = vec![u32::MAX; self.positions.len()];
        let mut out = Mesh::default();
        for t in 0..self.triangles.len() {
            if !keep(t) {
                continue;
            }
            let tri = self.triangles[t].map(|i| {
                let r = &mut remap[i as usize];
                if *r == u32::MAX {
                    *r = out.positions.len() as u32;
                    out.positions.push(self.positions[i as usize]);
                }
                *r
            });
            out.triangles.push(tri);
            out.material
                .push(self.material.get(t).copied().unwrap_or(0));
            if self.has_uvs() {
                out.uvs.push(self.uvs[t]);
            }
            if self.has_colors() {
                out.colors.push(self.colors[t]);
            }
        }
        out
    }

    /// Colour of triangle `t` (its baked colour, or its material sampled at
    /// the triangle's UV centroid).
    pub fn triangle_color(&self, t: usize, materials: &[Material]) -> [u8; 4] {
        if self.has_colors() {
            return self.colors[t];
        }
        let Some(mat) = materials.get(self.material.get(t).copied().unwrap_or(0) as usize) else {
            return [200, 200, 200, 255];
        };
        if !self.has_uvs() || mat.texture.is_none() {
            return mat.color_at([0.0, 0.0]);
        }
        // Average the centroid and the three corners pulled toward it, so
        // one stray texel at a UV seam does not decide the colour.
        let uv = self.uvs[t];
        let c = [
            (uv[0][0] + uv[1][0] + uv[2][0]) / 3.0,
            (uv[0][1] + uv[1][1] + uv[2][1]) / 3.0,
        ];
        let mut acc = [0u32; 4];
        let mut samples = vec![c];
        for corner in uv {
            samples.push([
                (corner[0] + 2.0 * c[0]) / 3.0,
                (corner[1] + 2.0 * c[1]) / 3.0,
            ]);
        }
        for s in &samples {
            let px = mat.color_at(*s);
            for i in 0..4 {
                acc[i] += px[i] as u32;
            }
        }
        acc.map(|v| (v / samples.len() as u32) as u8)
    }
}

/// A posed, unit-converted asset ready for the print pipeline.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Model {
    pub name: String,
    pub mesh: Mesh,
    pub materials: Vec<Material>,
}
