//! CPU compositing for photo mode: backgrounds, contact shadow, outline,
//! bloom, colour grades, vignette, grain and text/logo overlays.
//!
//! Images are premultiplied RGBA in sRGB-encoded 0..1 floats, so gradients
//! and grades behave the way they look in a paint program.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use anyhow::Context;
use glam::{Mat4, Vec3, Vec4};

use super::{Anchor, Background, Look, Overlay, PhotoSettings, Rgb};
use crate::render::Lighting;

/// A premultiplied RGBA image.
#[derive(Debug, Clone)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub px: Vec<[f32; 4]>,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    let c = c.max(0.0);
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn luma(c: [f32; 3]) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn mix3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Cheap stable per-pixel noise in 0..1.
fn hash(x: u32, y: u32, seed: u32) -> f32 {
    let mut h =
        x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5bd1_e995);
    h ^= h >> 15;
    (h & 0xffff) as f32 / 65535.0
}

impl Canvas {
    pub fn new(width: u32, height: u32, fill: [f32; 4]) -> Self {
        Canvas {
            width,
            height,
            px: vec![fill; width as usize * height as usize],
        }
    }

    /// From the GPU capture (premultiplied linear light in sRGB bytes),
    /// box-downsampled by `ss` in linear light.
    pub fn from_premultiplied(raw: &[u8], width: u32, height: u32, ss: u32) -> Self {
        let lut: Vec<f32> = (0..256).map(|i| srgb_to_linear(i as f32 / 255.0)).collect();
        let (ow, oh) = (width / ss, height / ss);
        let inv = 1.0 / (ss * ss) as f32;
        let mut px = Vec::with_capacity(ow as usize * oh as usize);
        for y in 0..oh {
            for x in 0..ow {
                let mut acc = [0f32; 4];
                for sy in 0..ss {
                    let row = ((y * ss + sy) * width + x * ss) as usize * 4;
                    for sx in 0..ss as usize {
                        let p = &raw[row + sx * 4..row + sx * 4 + 4];
                        acc[0] += lut[p[0] as usize];
                        acc[1] += lut[p[1] as usize];
                        acc[2] += lut[p[2] as usize];
                        acc[3] += p[3] as f32 / 255.0;
                    }
                }
                let a = acc[3] * inv;
                px.push(if a <= 1e-5 {
                    [0.0; 4]
                } else {
                    let s = |c: f32| linear_to_srgb(c * inv / a).min(1.0) * a;
                    [s(acc[0]), s(acc[1]), s(acc[2]), a]
                });
            }
        }
        Canvas {
            width: ow,
            height: oh,
            px,
        }
    }

    fn idx(&self, x: u32, y: u32) -> usize {
        (y * self.width + x) as usize
    }

    /// `top` over `self` (same size).
    pub fn over(&mut self, top: &Canvas) {
        for (d, s) in self.px.iter_mut().zip(&top.px) {
            let k = 1.0 - s[3];
            *d = [0, 1, 2, 3].map(|i| s[i] + d[i] * k);
        }
    }

    /// Blend a straight colour at `alpha` onto one pixel.
    fn blend(&mut self, x: i32, y: i32, color: [f32; 3], alpha: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 || alpha <= 0.0 {
            return;
        }
        let i = self.idx(x as u32, y as u32);
        let d = &mut self.px[i];
        let a = alpha.min(1.0);
        for c in 0..3 {
            d[c] = color[c] * a + d[c] * (1.0 - a);
        }
        d[3] = a + d[3] * (1.0 - a);
    }

    /// Unpremultiply, dither and quantise.
    pub fn to_image(&self) -> image::RgbaImage {
        let mut out = image::RgbaImage::new(self.width, self.height);
        for (i, p) in out.pixels_mut().enumerate() {
            let s = self.px[i];
            let (x, y) = (i as u32 % self.width, i as u32 / self.width);
            let a = s[3].clamp(0.0, 1.0);
            let dither = hash(x, y, 7) - 0.5;
            let q = |c: f32| ((c * 255.0 + dither).round()).clamp(0.0, 255.0) as u8;
            *p = if a <= 1e-5 {
                image::Rgba([0, 0, 0, 0])
            } else {
                image::Rgba([
                    q(s[0] / a),
                    q(s[1] / a),
                    q(s[2] / a),
                    (a * 255.0).round() as u8,
                ])
            };
        }
        out
    }
}

/// Separable box blur, three passes (close to a Gaussian).
fn box_blur<const N: usize>(buf: &mut [[f32; N]], w: usize, h: usize, radius: usize) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    let mut tmp = vec![[0f32; N]; w.max(h)];
    for _ in 0..3 {
        for line in 0..h {
            blur_line(buf, line * w, 1, w, radius, &mut tmp);
        }
        for col in 0..w {
            blur_line(buf, col, w, h, radius, &mut tmp);
        }
    }
}

fn blur_line<const N: usize>(
    buf: &mut [[f32; N]],
    start: usize,
    stride: usize,
    len: usize,
    r: usize,
    tmp: &mut [[f32; N]],
) {
    let at = |i: isize| start + (i.clamp(0, len as isize - 1) as usize) * stride;
    let norm = 1.0 / (2 * r + 1) as f32;
    let mut sum = [0f32; N];
    for i in -(r as isize)..=(r as isize) {
        let v = buf[at(i)];
        for c in 0..N {
            sum[c] += v[c];
        }
    }
    for (i, slot) in tmp.iter_mut().enumerate().take(len) {
        *slot = sum.map(|s| s * norm);
        let add = buf[at(i as isize + r as isize + 1)];
        let sub = buf[at(i as isize - r as isize)];
        for c in 0..N {
            sum[c] += add[c] - sub[c];
        }
    }
    for (i, v) in tmp.iter().enumerate().take(len) {
        buf[start + i * stride] = *v;
    }
}

/// Euclidean distance (pixels) from each pixel to the nearest `inside` one
/// (Felzenszwalb & Huttenlocher).
fn distance_field(inside: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f32 = 1e12;
    let mut grid: Vec<f32> = inside.iter().map(|&b| if b { 0.0 } else { INF }).collect();
    let n = w.max(h);
    let (mut f, mut d) = (vec![0f32; n], vec![0f32; n]);
    let (mut v, mut z) = (vec![0usize; n], vec![0f32; n + 1]);
    let mut pass = |grid: &mut [f32], start: usize, stride: usize, len: usize| {
        for i in 0..len {
            f[i] = grid[start + i * stride];
        }
        let mut k = 0;
        v[0] = 0;
        z[0] = -INF;
        z[1] = INF;
        for q in 1..len {
            let mut s;
            loop {
                let p = v[k];
                s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q - p) as f32);
                if s <= z[k] && k > 0 {
                    k -= 1;
                } else {
                    break;
                }
            }
            if s <= z[k] {
                // k == 0 and the new parabola wins everywhere.
                v[0] = q;
                z[1] = INF;
                continue;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = INF;
        }
        k = 0;
        for (q, dst) in d.iter_mut().enumerate().take(len) {
            while z[k + 1] < q as f32 {
                k += 1;
            }
            let p = v[k];
            let dq = q as f32 - p as f32;
            *dst = dq * dq + f[p];
        }
        for i in 0..len {
            grid[start + i * stride] = d[i];
        }
    };
    for x in 0..w {
        pass(&mut grid, x, w, h);
    }
    for y in 0..h {
        pass(&mut grid, y * w, 1, w);
    }
    grid.iter().map(|d| d.sqrt()).collect()
}

/// A loaded panorama: linear RGB plus what it says about the lighting.
pub struct Hdri {
    width: u32,
    height: u32,
    px: Vec<[f32; 3]>,
    sky: [f32; 3],
    ground: [f32; 3],
    mean: f32,
    /// Brightest region: (u, v, linear colour).
    sun: (f32, f32, [f32; 3]),
}

impl Hdri {
    fn load(path: &Path) -> anyhow::Result<Self> {
        let img = image::open(path)
            .with_context(|| format!("reading panorama {}", path.display()))?
            .into_rgb32f();
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let linear = matches!(ext.as_str(), "hdr" | "exr");
        let (width, height) = img.dimensions();
        let px: Vec<[f32; 3]> = img
            .pixels()
            .map(|p| {
                if linear {
                    p.0.map(|c| c.max(0.0))
                } else {
                    p.0.map(srgb_to_linear)
                }
            })
            .collect();
        // Light probe from a 64×32 average grid.
        let (gw, gh) = (64u32, 32u32);
        let mut grid = vec![([0f32; 3], 0u32); (gw * gh) as usize];
        for (i, c) in px.iter().enumerate() {
            let (x, y) = (i as u32 % width, i as u32 / width);
            let g = &mut grid[((y * gh / height) * gw + x * gw / width) as usize];
            for (acc, v) in g.0.iter_mut().zip(c) {
                *acc += v;
            }
            g.1 += 1;
        }
        let cells: Vec<[f32; 3]> = grid
            .iter()
            .map(|(s, n)| s.map(|v| v / (*n).max(1) as f32))
            .collect();
        let avg = |rows: std::ops::Range<u32>| {
            let mut acc = [0f32; 3];
            let mut n = 0.0;
            for y in rows {
                for x in 0..gw {
                    let c = cells[(y * gw + x) as usize];
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                    n += 1.0;
                }
            }
            acc.map(|v| v / n)
        };
        let sky = avg(0..gh / 2);
        let ground = avg(gh / 2..gh);
        let mean = (luma(sky) + luma(ground)) * 0.5;
        let (best, color) = cells
            .iter()
            .enumerate()
            .max_by(|a, b| luma(*a.1).total_cmp(&luma(*b.1)))
            .map(|(i, c)| (i as u32, *c))
            .unwrap_or((0, [1.0; 3]));
        let sun = (
            ((best % gw) as f32 + 0.5) / gw as f32,
            ((best / gw) as f32 + 0.5) / gh as f32,
            color,
        );
        Ok(Hdri {
            width,
            height,
            px,
            sky,
            ground,
            mean,
            sun,
        })
    }

    /// Bilinear lookup in linear light.
    fn sample(&self, u: f32, v: f32) -> [f32; 3] {
        let x = u.rem_euclid(1.0) * self.width as f32 - 0.5;
        let y = (v.clamp(0.0, 1.0) * self.height as f32 - 0.5).clamp(0.0, self.height as f32 - 1.0);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let w = self.width as i64;
        let at = |xi: i64, yi: i64| {
            let xi = xi.rem_euclid(w) as u32;
            let yi = (yi.clamp(0, self.height as i64 - 1)) as u32;
            self.px[(yi * self.width + xi) as usize]
        };
        let (x0, y0) = (x0 as i64, y0 as i64);
        let top = mix3(at(x0, y0), at(x0 + 1, y0), fx);
        let bottom = mix3(at(x0, y0 + 1), at(x0 + 1, y0 + 1), fx);
        mix3(top, bottom, fy)
    }

    /// Ambient from the sky and ground halves; the key from the sun when
    /// one stands out.
    pub fn light(&self, rig: &mut Lighting, rotation_deg: f32) {
        let k = 0.5 / self.mean.max(1e-4);
        let scale = |c: [f32; 3]| c.map(|v| (v * k).min(1.5));
        rig.sky = scale(self.sky);
        rig.ground = scale(self.ground);
        let (u, v, color) = self.sun;
        let sun_luma = luma(color);
        if sun_luma > self.mean * 3.0 {
            let phi = (u - 0.5 - rotation_deg / 360.0) * std::f32::consts::TAU;
            let theta = v * std::f32::consts::PI;
            rig.key_world = Some(Vec3::new(
                theta.sin() * phi.cos(),
                theta.sin() * phi.sin(),
                theta.cos(),
            ));
            rig.key_color = color.map(|c| c / sun_luma * 1.1);
        } else {
            let tint = scale(self.sky);
            let t = luma(tint).max(1e-4);
            rig.key_color = rig.key_color.map(|c| c * 0.7).map(|c| c.min(1.5));
            for (kc, s) in rig.key_color.iter_mut().zip(tint) {
                *kc *= 0.6 + 0.4 * s / t;
            }
        }
    }
}

/// Images, panoramas and fonts by path, so live previews don't reload them.
#[derive(Default)]
pub struct Cache {
    images: HashMap<PathBuf, Arc<image::RgbaImage>>,
    hdris: HashMap<PathBuf, Arc<Hdri>>,
    fonts: HashMap<PathBuf, FontArc>,
}

impl Cache {
    pub fn image(&mut self, path: &Path) -> anyhow::Result<Arc<image::RgbaImage>> {
        if let Some(img) = self.images.get(path) {
            return Ok(img.clone());
        }
        let img = Arc::new(
            image::open(path)
                .with_context(|| format!("reading image {}", path.display()))?
                .into_rgba8(),
        );
        self.images.insert(path.to_path_buf(), img.clone());
        Ok(img)
    }

    pub fn hdri(&mut self, path: &Path) -> anyhow::Result<Arc<Hdri>> {
        if let Some(h) = self.hdris.get(path) {
            return Ok(h.clone());
        }
        let h = Arc::new(Hdri::load(path)?);
        self.hdris.insert(path.to_path_buf(), h.clone());
        Ok(h)
    }

    fn font(&mut self, path: Option<&Path>) -> anyhow::Result<FontArc> {
        let key = path.map(Path::to_path_buf).unwrap_or_default();
        if let Some(f) = self.fonts.get(&key) {
            return Ok(f.clone());
        }
        let font = match path {
            Some(p) => FontArc::try_from_vec(
                std::fs::read(p).with_context(|| format!("reading font {}", p.display()))?,
            )
            .with_context(|| format!("{} is not a TrueType/OpenType font", p.display()))?,
            None => FontArc::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT)
                .context("bundled font")?,
        };
        self.fonts.insert(key, font.clone());
        Ok(font)
    }
}

/// Bilinear sample of an RGBA8 image at pixel coords, premultiplied 0..1.
fn sample_image(img: &image::RgbaImage, x: f32, y: f32) -> [f32; 4] {
    let (w, h) = (img.width() as i64, img.height() as i64);
    let (x, y) = (x - 0.5, y - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |xi: i64, yi: i64| {
        let p = img
            .get_pixel(xi.clamp(0, w - 1) as u32, yi.clamp(0, h - 1) as u32)
            .0;
        let a = p[3] as f32 / 255.0;
        [
            p[0] as f32 / 255.0 * a,
            p[1] as f32 / 255.0 * a,
            p[2] as f32 / 255.0 * a,
            a,
        ]
    };
    let (x0, y0) = (x0 as i64, y0 as i64);
    let lerp = |a: [f32; 4], b: [f32; 4], t: f32| [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * t);
    lerp(
        lerp(at(x0, y0), at(x0 + 1, y0), fx),
        lerp(at(x0, y0 + 1), at(x0 + 1, y0 + 1), fx),
        fy,
    )
}

/// Fill a canvas with the background.
pub fn background(
    bg: &Background,
    w: u32,
    h: u32,
    view_proj: Mat4,
    cache: &mut Cache,
) -> anyhow::Result<Canvas> {
    let mut c = Canvas::new(w, h, [0.0; 4]);
    let opaque = |rgb: [f32; 3]| [rgb[0], rgb[1], rgb[2], 1.0];
    // Dither smooth ramps so 8-bit output doesn't band.
    let ramp = |x: u32, y: u32, rgb: [f32; 3]| {
        let n = (hash(x, y, 3) - 0.5) / 255.0;
        opaque(rgb.map(|v| v + n))
    };
    match bg {
        Background::Transparent => {}
        Background::Solid { color } => c.px.fill(opaque(color.0)),
        Background::Gradient { top, bottom } => {
            for y in 0..h {
                let t = smoothstep(0.0, 1.0, (y as f32 + 0.5) / h as f32);
                let rgb = mix3(top.0, bottom.0, t);
                for x in 0..w {
                    let i = c.idx(x, y);
                    c.px[i] = ramp(x, y, rgb);
                }
            }
        }
        Background::Radial { center, edge } => {
            let (cx, cy) = (w as f32 * 0.5, h as f32 * 0.45);
            let scale = 1.0 / (w.max(h) as f32 * 0.62);
            for y in 0..h {
                for x in 0..w {
                    let (dx, dy) = ((x as f32 - cx) * scale, (y as f32 - cy) * scale);
                    let t = smoothstep(0.0, 1.0, (dx * dx + dy * dy).sqrt());
                    let i = c.idx(x, y);
                    c.px[i] = ramp(x, y, mix3(center.0, edge.0, t));
                }
            }
        }
        Background::Image { path, blur } => {
            let img = cache.image(path)?;
            let scale = (w as f32 / img.width() as f32).max(h as f32 / img.height() as f32);
            let ox = (img.width() as f32 * scale - w as f32) * 0.5;
            let oy = (img.height() as f32 * scale - h as f32) * 0.5;
            for y in 0..h {
                for x in 0..w {
                    let s = sample_image(
                        &img,
                        (x as f32 + 0.5 + ox) / scale,
                        (y as f32 + 0.5 + oy) / scale,
                    );
                    let i = c.idx(x, y);
                    c.px[i] = s;
                }
            }
            let r = (blur * h as f32 / 1080.0).round() as usize;
            box_blur(&mut c.px, w as usize, h as usize, r);
        }
        Background::Hdri {
            path,
            rotation,
            exposure,
            ..
        } => {
            let hdri = cache.hdri(path)?;
            let inv = view_proj.inverse();
            let gain = 2f32.powf(*exposure);
            let rot = rotation / 360.0;
            for y in 0..h {
                let ny = 1.0 - (y as f32 + 0.5) / h as f32 * 2.0;
                for x in 0..w {
                    let nx = (x as f32 + 0.5) / w as f32 * 2.0 - 1.0;
                    let near = inv * Vec4::new(nx, ny, 0.0, 1.0);
                    let far = inv * Vec4::new(nx, ny, 1.0, 1.0);
                    let d =
                        (far.truncate() / far.w - near.truncate() / near.w).normalize_or(Vec3::X);
                    let u = 0.5 + d.y.atan2(d.x) / std::f32::consts::TAU + rot;
                    let v = d.z.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
                    let lin = hdri.sample(u, v);
                    let i = c.idx(x, y);
                    c.px[i] = opaque(lin.map(|l| linear_to_srgb(l * gain).min(1.0)));
                }
            }
        }
    }
    Ok(c)
}

/// Soft dark ellipse on the floor under the subject's bounds.
pub fn ground_shadow(canvas: &mut Canvas, view_proj: Mat4, bounds: (Vec3, Vec3), strength: f32) {
    let (lo, hi) = bounds;
    let center = Vec3::new((lo.x + hi.x) * 0.5, (lo.y + hi.y) * 0.5, lo.z);
    let radius = (hi.x - lo.x).max(hi.y - lo.y) * 0.5 * 0.9;
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let to_px = |p: Vec3| {
        let clip = view_proj * p.extend(1.0);
        (clip.w > 0.0).then(|| {
            let n = clip.truncate() / clip.w;
            ((n.x + 1.0) * 0.5 * w, (1.0 - n.y) * 0.5 * h)
        })
    };
    let pts: Vec<(f32, f32)> = (0..32)
        .filter_map(|i| {
            let a = i as f32 / 32.0 * std::f32::consts::TAU;
            to_px(center + Vec3::new(a.cos(), a.sin(), 0.0) * radius)
        })
        .collect();
    if pts.len() < 32 {
        return; // camera under the floor
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for (x, y) in &pts {
        x0 = x0.min(*x);
        y0 = y0.min(*y);
        x1 = x1.max(*x);
        y1 = y1.max(*y);
    }
    let (cx, cy) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let (rx, ry) = (((x1 - x0) * 0.5).max(1.0), ((y1 - y0) * 0.5).max(1.0));
    let (minx, maxx) = (
        (cx - rx * 1.6).max(0.0) as u32,
        (cx + rx * 1.6).min(w - 1.0).max(0.0) as u32,
    );
    let (miny, maxy) = (
        (cy - ry * 1.6).max(0.0) as u32,
        (cy + ry * 1.6).min(h - 1.0).max(0.0) as u32,
    );
    for y in miny..=maxy {
        for x in minx..=maxx {
            let (dx, dy) = ((x as f32 + 0.5 - cx) / rx, (y as f32 + 0.5 - cy) / ry);
            let r2 = dx * dx + dy * dy;
            let a = strength.min(1.0)
                * 0.7
                * (-2.5 * r2).exp()
                * (1.0 - smoothstep(1.2, 1.6, r2.sqrt()));
            canvas.blend(x as i32, y as i32, [0.0; 3], a);
        }
    }
}

/// Everything after the background: outline, subject, bloom, grade,
/// vignette, grain, retro pixels, overlays.
pub fn finish(
    canvas: &mut Canvas,
    subject: Canvas,
    settings: &PhotoSettings,
    cache: &mut Cache,
) -> anyhow::Result<()> {
    let fx = &settings.post;
    let (w, h) = (canvas.width as usize, canvas.height as usize);
    let res = h as f32 / 1080.0;

    if fx.outline > 0.0 {
        let inside: Vec<bool> = subject.px.iter().map(|p| p[3] > 0.5).collect();
        let dist = distance_field(&inside, w, h);
        let width = fx.outline * res;
        for (i, d) in dist.iter().enumerate() {
            let a = (width + 0.5 - d).clamp(0.0, 1.0);
            if a > 0.0 {
                canvas.blend((i % w) as i32, (i / w) as i32, fx.outline_color.0, a);
            }
        }
    }
    canvas.over(&subject);

    if fx.bloom > 0.0 {
        bloom(canvas, fx.bloom, fx.bloom_threshold);
    }

    let gain = 2f32.powf(fx.exposure);
    for p in canvas.px.iter_mut() {
        let a = p[3];
        if a <= 1e-5 {
            continue;
        }
        let c = [p[0] / a * gain, p[1] / a * gain, p[2] / a * gain];
        let c = grade(look(c, fx.look), fx.contrast, fx.saturation);
        for k in 0..3 {
            p[k] = c[k].clamp(0.0, 1.0) * a;
        }
    }

    if fx.vignette > 0.0 {
        let half_diag = ((w * w + h * h) as f32).sqrt() * 0.5;
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 - w as f32 * 0.5, y as f32 - h as f32 * 0.5);
                let r = (dx * dx + dy * dy).sqrt() / half_diag;
                let f = 1.0 - fx.vignette.min(1.0) * smoothstep(0.35, 1.05, r);
                let p = &mut canvas.px[y * w + x];
                for c in p.iter_mut().take(3) {
                    *c *= f;
                }
            }
        }
    }

    if fx.grain > 0.0 {
        let amount = fx.grain * 0.12;
        for y in 0..h {
            for x in 0..w {
                let n = (hash(x as u32, y as u32, 11) - 0.5) * amount;
                let p = &mut canvas.px[y * w + x];
                let a = p[3];
                for c in p.iter_mut().take(3) {
                    *c = (*c + n * a).clamp(0.0, a);
                }
            }
        }
    }

    if fx.look == Look::Retro {
        retro(canvas);
    }

    for overlay in &settings.overlays {
        match overlay {
            Overlay::Text {
                text,
                anchor,
                size,
                color,
                shadow,
                font,
            } => {
                let font = cache.font(font.as_deref())?;
                draw_text(
                    canvas,
                    &font,
                    text,
                    *size * h as f32,
                    *anchor,
                    *color,
                    *shadow,
                );
            }
            Overlay::Logo {
                path,
                anchor,
                size,
                opacity,
            } => {
                // A logo just added has no file yet: draw nothing, no error.
                if path.as_os_str().is_empty() {
                    continue;
                }
                let img = cache.image(path)?;
                draw_logo(canvas, &img, *anchor, *size, *opacity);
            }
        }
    }
    Ok(())
}

fn bloom(canvas: &mut Canvas, strength: f32, threshold: f32) {
    const DOWN: usize = 4;
    let (w, h) = (canvas.width as usize, canvas.height as usize);
    let (bw, bh) = (w.div_ceil(DOWN), h.div_ceil(DOWN));
    let t = threshold.clamp(0.0, 0.99);
    let mut small = vec![[0f32; 3]; bw * bh];
    for y in 0..h {
        for x in 0..w {
            let p = canvas.px[y * w + x];
            let s = &mut small[(y / DOWN) * bw + x / DOWN];
            for c in 0..3 {
                s[c] += ((p[c] - t) / (1.0 - t)).max(0.0) / (DOWN * DOWN) as f32;
            }
        }
    }
    let radius = ((bh as f32 * 0.025).round() as usize).max(1);
    box_blur(&mut small, bw, bh, radius);
    let k = strength * 1.6;
    for y in 0..h {
        // Bilinear upsample.
        let sy = ((y as f32 + 0.5) / DOWN as f32 - 0.5).clamp(0.0, (bh - 1) as f32);
        let (y0, fy) = (sy.floor() as usize, sy.fract());
        let y1 = (y0 + 1).min(bh - 1);
        for x in 0..w {
            let sx = ((x as f32 + 0.5) / DOWN as f32 - 0.5).clamp(0.0, (bw - 1) as f32);
            let (x0, fx) = (sx.floor() as usize, sx.fract());
            let x1 = (x0 + 1).min(bw - 1);
            let top = mix3(small[y0 * bw + x0], small[y0 * bw + x1], fx);
            let bot = mix3(small[y1 * bw + x0], small[y1 * bw + x1], fx);
            let b = mix3(top, bot, fy);
            let p = &mut canvas.px[y * w + x];
            for c in 0..3 {
                p[c] += b[c] * k;
            }
            p[3] = p[3].max(luma(b).min(1.0) * k.min(1.0));
        }
    }
}

fn look(c: [f32; 3], look: Look) -> [f32; 3] {
    match look {
        Look::None | Look::Retro => c,
        Look::Cinematic => {
            // Teal shadows, warm highlights, a little punch.
            let l = luma(c);
            let tinted = [0, 1, 2].map(|i| c[i] + (l - 0.5) * [0.14, 0.03, -0.12][i]);
            grade(tinted, 1.12, 1.05)
        }
        Look::Noir => {
            let l = ((luma(c) - 0.5) * 1.4 + 0.5).clamp(0.0, 1.0);
            [l * 0.98, l, l * 1.03]
        }
        Look::Vintage => {
            let sepia = [
                0.393 * c[0] + 0.769 * c[1] + 0.189 * c[2],
                0.349 * c[0] + 0.686 * c[1] + 0.168 * c[2],
                0.272 * c[0] + 0.534 * c[1] + 0.131 * c[2],
            ];
            mix3(c, sepia, 0.65).map(|v| v * 0.86 + 0.07)
        }
        Look::Synthwave => {
            let l = luma(c).clamp(0.0, 1.0);
            let (a, b, d) = (
                Rgb::hex(0x2b0a5a).0,
                Rgb::hex(0xff3fd0).0,
                Rgb::hex(0x2de2ff).0,
            );
            let duo = if l < 0.5 {
                mix3(a, b, l * 2.0)
            } else {
                mix3(b, d, (l - 0.5) * 2.0)
            };
            grade(mix3(c, duo, 0.5), 1.05, 1.15)
        }
        Look::Toon => grade(c, 1.05, 1.25),
    }
}

fn grade(c: [f32; 3], contrast: f32, saturation: f32) -> [f32; 3] {
    let l = luma(c);
    c.map(|v| {
        let v = l + (v - l) * saturation;
        (v - 0.5) * contrast + 0.5
    })
}

/// Chunky pixels and a small palette.
fn retro(canvas: &mut Canvas) {
    let (w, h) = (canvas.width as usize, canvas.height as usize);
    let block = (h / 180).max(2);
    let levels = 7.0;
    for by in (0..h).step_by(block) {
        for bx in (0..w).step_by(block) {
            let mut acc = [0f32; 4];
            let mut n = 0.0;
            for y in by..(by + block).min(h) {
                for x in bx..(bx + block).min(w) {
                    let p = canvas.px[y * w + x];
                    for c in 0..4 {
                        acc[c] += p[c];
                    }
                    n += 1.0;
                }
            }
            let a = acc[3] / n;
            let q = if a <= 1e-5 {
                [0.0; 4]
            } else {
                let s = |c: f32| ((c / n / a * levels).round() / levels).clamp(0.0, 1.0) * a;
                [s(acc[0]), s(acc[1]), s(acc[2]), a]
            };
            for y in by..(by + block).min(h) {
                for x in bx..(bx + block).min(w) {
                    canvas.px[y * w + x] = q;
                }
            }
        }
    }
}

/// Top-left corner of a `bw × bh` block placed at `anchor` with a margin.
fn place(canvas: &Canvas, anchor: Anchor, bw: f32, bh: f32) -> (f32, f32) {
    let (w, h) = (canvas.width as f32, canvas.height as f32);
    let m = h * 0.045;
    let (fx, fy) = anchor.factors();
    (m + fx * (w - 2.0 * m - bw), m + fy * (h - 2.0 * m - bh))
}

fn draw_text(
    canvas: &mut Canvas,
    font: &FontArc,
    text: &str,
    size_px: f32,
    anchor: Anchor,
    color: Rgb,
    shadow: bool,
) {
    let scale = PxScale::from(size_px.max(4.0));
    let sf = font.as_scaled(scale);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return;
    }
    let width_of = |line: &str| {
        let mut x = 0.0;
        let mut prev = None;
        for ch in line.chars() {
            let id = sf.glyph_id(ch);
            if let Some(p) = prev {
                x += sf.kern(p, id);
            }
            x += sf.h_advance(id);
            prev = Some(id);
        }
        x
    };
    let widths: Vec<f32> = lines.iter().map(|l| width_of(l)).collect();
    let line_h = sf.height() + sf.line_gap();
    let block_w = widths.iter().copied().fold(0.0, f32::max);
    let block_h = line_h * (lines.len() - 1) as f32 + sf.height();
    let (x0, y0) = place(canvas, anchor, block_w, block_h);
    let (fx, _) = anchor.factors();

    let (w, h) = (canvas.width as usize, canvas.height as usize);
    let mut mask = vec![[0f32; 1]; w * h];
    for (i, line) in lines.iter().enumerate() {
        let mut caret = x0 + fx * (block_w - widths[i]);
        let baseline = y0 + sf.ascent() + i as f32 * line_h;
        let mut prev = None;
        for ch in line.chars() {
            let id = sf.glyph_id(ch);
            if let Some(p) = prev {
                caret += sf.kern(p, id);
            }
            let glyph = id.with_scale_and_position(scale, ab_glyph::point(caret, baseline));
            caret += sf.h_advance(id);
            prev = Some(id);
            if let Some(outlined) = font.outline_glyph(glyph) {
                let b = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let (x, y) = (b.min.x as i64 + gx as i64, b.min.y as i64 + gy as i64);
                    if x >= 0 && y >= 0 && (x as usize) < w && (y as usize) < h {
                        let m = &mut mask[y as usize * w + x as usize][0];
                        *m = m.max(cov);
                    }
                });
            }
        }
    }
    if shadow {
        let off = (size_px * 0.05).round().max(1.0) as usize;
        let mut sh = vec![[0f32; 1]; w * h];
        for y in off..h {
            for x in off..w {
                sh[y * w + x] = mask[(y - off) * w + x - off];
            }
        }
        box_blur(&mut sh, w, h, (size_px * 0.04).round() as usize);
        for (i, s) in sh.iter().enumerate() {
            canvas.blend((i % w) as i32, (i / w) as i32, [0.0; 3], s[0] * 0.65);
        }
    }
    for (i, m) in mask.iter().enumerate() {
        canvas.blend((i % w) as i32, (i / w) as i32, color.0, m[0]);
    }
}

fn draw_logo(canvas: &mut Canvas, img: &image::RgbaImage, anchor: Anchor, size: f32, opacity: f32) {
    let lh = (size * canvas.height as f32).max(1.0);
    let lw = lh * img.width() as f32 / img.height().max(1) as f32;
    let (x0, y0) = place(canvas, anchor, lw, lh);
    let scale = img.height() as f32 / lh;
    let (w, h) = (canvas.width as i64, canvas.height as i64);
    let o = opacity.clamp(0.0, 1.0);
    for y in (y0.floor() as i64).max(0)..((y0 + lh).ceil() as i64).min(h) {
        for x in (x0.floor() as i64).max(0)..((x0 + lw).ceil() as i64).min(w) {
            let (lx, ly) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
            if lx < 0.0 || ly < 0.0 || lx > lw || ly > lh {
                continue;
            }
            let s = sample_image(img, lx * scale, ly * scale);
            let a = s[3] * o;
            if a <= 0.0 {
                continue;
            }
            let i = (y * w + x) as usize;
            let d = &mut canvas.px[i];
            for c in 0..3 {
                d[c] = s[c] * o + d[c] * (1.0 - a);
            }
            d[3] = a + d[3] * (1.0 - a);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_field_measures_pixels() {
        let (w, h) = (9, 5);
        let mut inside = vec![false; w * h];
        inside[2 * w + 4] = true;
        let d = distance_field(&inside, w, h);
        assert_eq!(d[2 * w + 4], 0.0);
        assert!((d[2 * w + 7] - 3.0).abs() < 1e-4);
        assert!((d[0] - (16.0f32 + 4.0).sqrt()).abs() < 1e-4);
    }

    #[test]
    fn supersampled_capture_averages_coverage() {
        // 2×2 block: one opaque white sample, three empty.
        let mut raw = vec![0u8; 2 * 2 * 4];
        raw[..4].copy_from_slice(&[255, 255, 255, 255]);
        let c = Canvas::from_premultiplied(&raw, 2, 2, 2);
        assert_eq!((c.width, c.height), (1, 1));
        let p = c.px[0];
        assert!((p[3] - 0.25).abs() < 1e-5);
        // Straight colour stays white.
        assert!((p[0] / p[3] - 1.0).abs() < 1e-4);
    }

    #[test]
    fn blur_keeps_a_flat_image_flat() {
        let mut buf = vec![[0.5f32, 0.25]; 20 * 10];
        box_blur(&mut buf, 20, 10, 3);
        assert!(buf
            .iter()
            .all(|p| (p[0] - 0.5).abs() < 1e-5 && (p[1] - 0.25).abs() < 1e-5));
    }

    #[test]
    fn styles_and_overlays_render_without_a_gpu() {
        let mut settings = PhotoSettings {
            width: 160,
            height: 90,
            ..Default::default()
        };
        settings.post.outline = 3.0;
        settings.post.grain = 0.3;
        settings.overlays.push(Overlay::Text {
            text: "Unrealizer\nshowcase".into(),
            anchor: Anchor::BottomLeft,
            size: 0.12,
            color: Rgb::hex(0xffffff),
            shadow: true,
            font: None,
        });
        let mut cache = Cache::default();
        for style in super::super::STYLES {
            settings.apply_style(style).unwrap();
            let mut canvas =
                background(&settings.background, 160, 90, Mat4::IDENTITY, &mut cache).unwrap();
            let mut subject = Canvas::new(160, 90, [0.0; 4]);
            for y in 30..60 {
                for x in 70..90 {
                    subject.px[y * 160 + x] = [0.8, 0.2, 0.2, 1.0];
                }
            }
            finish(&mut canvas, subject, &settings, &mut cache).unwrap();
            let img = canvas.to_image();
            assert_eq!(img.dimensions(), (160, 90));
            // The subject survives the grade (not black, not background).
            assert!(img.get_pixel(80, 45).0[3] == 255);
        }
        // Text darkened or lit something in the bottom-left corner.
        settings.apply_style("showcase").unwrap();
        let blank = {
            let mut s = settings.clone();
            s.overlays.clear();
            let mut c = background(&s.background, 160, 90, Mat4::IDENTITY, &mut cache).unwrap();
            finish(&mut c, Canvas::new(160, 90, [0.0; 4]), &s, &mut cache).unwrap();
            c.to_image()
        };
        let mut c = background(&settings.background, 160, 90, Mat4::IDENTITY, &mut cache).unwrap();
        finish(
            &mut c,
            Canvas::new(160, 90, [0.0; 4]),
            &settings,
            &mut cache,
        )
        .unwrap();
        let with_text = c.to_image();
        let changed = (0..90)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .filter(|&(x, y)| with_text.get_pixel(x, y) != blank.get_pixel(x, y))
            .count();
        assert!(changed > 50, "text changed only {changed} pixels");
    }
}
