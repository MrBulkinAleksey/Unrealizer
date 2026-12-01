//! Remesh anything into one watertight, manifold solid by voxelising it.
//!
//! Game meshes are built to be seen, not printed: hair cards, floating
//! straps, overlapping armour plates and open necks. Voxelising unions every
//! overlapping piece, seals gaps smaller than a voxel and can thicken walls.
//! The voxel set is made well-composed (no voxels touching only along an
//! edge or corner) so its boundary is a 2-manifold, then smoothed and
//! re-coloured from the original surface.

use std::collections::HashMap;

use glam::{UVec3, Vec3};

use crate::bvh::Bvh;
use crate::model::{Material, Mesh};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SolidOptions {
    /// Voxel edge in millimetres (detail level). `None` picks one from size.
    pub voxel_mm: Option<f32>,
    /// Grow the solid by this much everywhere (0 = keep size).
    pub thicken_mm: f32,
    /// Taubin smoothing passes (removes the voxel staircase).
    pub smooth: u32,
}

impl Default for SolidOptions {
    fn default() -> Self {
        SolidOptions {
            voxel_mm: None,
            thicken_mm: 0.0,
            smooth: 10,
        }
    }
}

/// Grids above this many voxels get a coarser voxel automatically.
const MAX_VOXELS: u64 = 160_000_000;

/// The voxel size [`solidify`] uses for `mesh` with these options.
pub fn voxel_size(mesh: &Mesh, opts: &SolidOptions) -> f32 {
    let (lo, hi) = mesh.bounds().unwrap_or((Vec3::ZERO, Vec3::ONE));
    let ext = (hi - lo).max(Vec3::splat(1e-3));
    let mut v = opts
        .voxel_mm
        .unwrap_or_else(|| (ext.max_element() / 400.0).max(0.12));
    loop {
        let pad = 3.0 + opts.thicken_mm / v;
        let n = (ext / v + Vec3::splat(2.0 * pad + 1.0)).ceil();
        if (n.x as u64) * (n.y as u64) * (n.z as u64) <= MAX_VOXELS {
            return v;
        }
        v *= 1.25;
    }
}

struct Grid {
    n: UVec3,
    origin: Vec3,
    v: f32,
    cells: Vec<u8>,
}

const EMPTY: u8 = 0;
const SURFACE: u8 = 1;
const OUTSIDE: u8 = 2;
const SOLID: u8 = 3;

impl Grid {
    #[inline]
    fn idx(&self, x: u32, y: u32, z: u32) -> usize {
        (x as usize)
            + (y as usize) * self.n.x as usize
            + (z as usize) * (self.n.x as usize * self.n.y as usize)
    }
    #[inline]
    fn solid(&self, x: u32, y: u32, z: u32) -> bool {
        self.cells[self.idx(x, y, z)] == SOLID
    }
}

/// Voxelise, fill, and re-surface `mesh`. The result has per-triangle
/// colours sampled from `materials` (UVs cannot survive remeshing).
pub fn solidify(mesh: &Mesh, materials: &[Material], opts: &SolidOptions) -> Mesh {
    let v = voxel_size(mesh, opts);
    let Some((lo, hi)) = mesh.bounds() else {
        return Mesh::default();
    };
    let pad = 3 + (opts.thicken_mm / v).ceil() as u32;
    let n = ((hi - lo) / v).ceil().as_uvec3() + UVec3::splat(2 * pad + 1);
    let origin = lo - Vec3::splat(pad as f32 * v);
    let mut g = Grid {
        n,
        origin,
        v,
        cells: vec![EMPTY; n.x as usize * n.y as usize * n.z as usize],
    };

    // 1. Mark every voxel a triangle passes through.
    let step = v / 3.0;
    for t in 0..mesh.triangles.len() {
        let (a, b, c) = (mesh.corner(t, 0), mesh.corner(t, 1), mesh.corner(t, 2));
        let longest = (b - a).length().max((c - a).length()).max((c - b).length());
        let m = ((longest / step).ceil() as u32).max(1);
        for i in 0..=m {
            for j in 0..=(m - i) {
                let p = a + (b - a) * (i as f32 / m as f32) + (c - a) * (j as f32 / m as f32);
                let q = ((p - origin) / v).floor().as_uvec3().min(n - UVec3::ONE);
                let k = g.idx(q.x, q.y, q.z);
                g.cells[k] = SURFACE;
            }
        }
    }

    // 2. Flood the outside from the grid border; everything else is solid.
    let mut stack: Vec<u32> = Vec::new();
    let (nx, ny, nz) = (n.x as i64, n.y as i64, n.z as i64);
    let plane = (nx * ny) as usize;
    stack.push(0);
    g.cells[0] = OUTSIDE;
    while let Some(i) = stack.pop() {
        let i = i as usize;
        let x = (i % nx as usize) as i64;
        let y = ((i / nx as usize) % ny as usize) as i64;
        let z = (i / plane) as i64;
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let (x2, y2, z2) = (x + dx, y + dy, z + dz);
            if x2 < 0 || y2 < 0 || z2 < 0 || x2 >= nx || y2 >= ny || z2 >= nz {
                continue;
            }
            let j = (x2 + y2 * nx + z2 * nx * ny) as usize;
            if g.cells[j] == EMPTY {
                g.cells[j] = OUTSIDE;
                stack.push(j as u32);
            }
        }
    }
    for c in &mut g.cells {
        *c = if *c == OUTSIDE { EMPTY } else { SOLID };
    }

    // 3. Optional thickening (alternate face and full neighbourhoods so the
    // growth stays roughly round).
    let grow = (opts.thicken_mm / v).round() as u32;
    for pass in 0..grow {
        dilate(&mut g, pass % 2 == 1);
    }

    // 4. Well-composed: no two voxels may touch only along an edge/corner.
    make_well_composed(&mut g);

    // 5. Boundary faces → quads, corners shared by lattice position.
    let mut out = surface(&g);

    // 6. Smooth away the staircase.
    taubin(&mut out, opts.smooth);

    // 7. Colour from the original surface.
    bake_colors(&mut out, mesh, materials);
    out
}

fn dilate(g: &mut Grid, full: bool) {
    let src = g.cells.clone();
    let (nx, ny, nz) = (g.n.x as i64, g.n.y as i64, g.n.z as i64);
    for z in 1..nz - 1 {
        for y in 1..ny - 1 {
            for x in 1..nx - 1 {
                let i = (x + y * nx + z * nx * ny) as usize;
                if src[i] == SOLID {
                    continue;
                }
                let mut hit = false;
                'n: for dz in -1..=1i64 {
                    for dy in -1..=1i64 {
                        for dx in -1..=1i64 {
                            let manhattan = dx.abs() + dy.abs() + dz.abs();
                            if manhattan == 0 || (!full && manhattan > 1) {
                                continue;
                            }
                            let j = ((x + dx) + (y + dy) * nx + (z + dz) * nx * ny) as usize;
                            if src[j] == SOLID {
                                hit = true;
                                break 'n;
                            }
                        }
                    }
                }
                if hit {
                    g.cells[i] = SOLID;
                }
            }
        }
    }
}

fn make_well_composed(g: &mut Grid) {
    for _ in 0..64 {
        let mut changed = false;
        for z in 0..g.n.z - 1 {
            for y in 0..g.n.y - 1 {
                for x in 0..g.n.x - 1 {
                    // Corner k = bit0 x, bit1 y, bit2 z.
                    let at = |k: u32| (x + (k & 1), y + ((k >> 1) & 1), z + ((k >> 2) & 1));
                    let mut bits = 0u8;
                    for k in 0..8 {
                        let (a, b, c) = at(k);
                        if g.solid(a, b, c) {
                            bits |= 1 << k;
                        }
                    }
                    if bits == 0 || bits == 0xFF {
                        continue;
                    }
                    let fill = |k: u32, g: &mut Grid| {
                        let (a, b, c) = at(k);
                        let i = g.idx(a, b, c);
                        g.cells[i] = SOLID;
                    };
                    // C1: on any face of the block, a 2×2 checkerboard.
                    let faces: [[u32; 4]; 6] = [
                        [0, 1, 3, 2], // z = 0  (corners in cyclic order)
                        [4, 5, 7, 6], // z = 1
                        [0, 1, 5, 4], // y = 0
                        [2, 3, 7, 6], // y = 1
                        [0, 2, 6, 4], // x = 0
                        [1, 3, 7, 5], // x = 1
                    ];
                    let on = |k: u32| bits & (1 << k) != 0;
                    let mut fixed = false;
                    for f in faces {
                        let (a, b, c, d) = (on(f[0]), on(f[1]), on(f[2]), on(f[3]));
                        if a == c && b == d && a != b {
                            // Fill one of the two empty corners.
                            fill(if a { f[1] } else { f[0] }, g);
                            fixed = true;
                            break;
                        }
                    }
                    if fixed {
                        changed = true;
                        continue;
                    }
                    // C2: exactly two antipodal voxels set (or unset).
                    let count = bits.count_ones();
                    if count == 2 || count == 6 {
                        for k in 0..4u32 {
                            let opp = 7 - k;
                            let pair = (1u8 << k) | (1u8 << opp);
                            if count == 2 && bits == pair {
                                fill(k ^ 1, g);
                                changed = true;
                                break;
                            }
                            if count == 6 && bits == !pair {
                                fill(k, g);
                                changed = true;
                                break;
                            }
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn surface(g: &Grid) -> Mesh {
    let mut out = Mesh::default();
    let mut ids: HashMap<u64, u32> = HashMap::new();
    let (lx, ly) = (g.n.x as u64 + 1, g.n.y as u64 + 1);
    let mut vertex = |p: UVec3, out: &mut Mesh| -> u32 {
        let key = p.x as u64 + p.y as u64 * lx + p.z as u64 * lx * ly;
        *ids.entry(key).or_insert_with(|| {
            out.positions.push(g.origin + p.as_vec3() * g.v);
            (out.positions.len() - 1) as u32
        })
    };
    let axes = [UVec3::X, UVec3::Y, UVec3::Z];
    for z in 0..g.n.z {
        for y in 0..g.n.y {
            for x in 0..g.n.x {
                if !g.solid(x, y, z) {
                    continue;
                }
                let c = UVec3::new(x, y, z);
                for d in 0..3 {
                    let (eu, ew) = (axes[(d + 1) % 3], axes[(d + 2) % 3]);
                    for positive in [true, false] {
                        let neighbour_empty = if positive {
                            let q = c + axes[d];
                            q[d] >= g.n[d] || !g.solid(q.x, q.y, q.z)
                        } else {
                            c[d] == 0 || {
                                let q = c - axes[d];
                                !g.solid(q.x, q.y, q.z)
                            }
                        };
                        if !neighbour_empty {
                            continue;
                        }
                        let base = if positive { c + axes[d] } else { c };
                        let mut quad = [base, base + eu, base + eu + ew, base + ew];
                        if !positive {
                            quad.reverse();
                        }
                        let q = quad.map(|p| vertex(p, &mut out));
                        out.triangles.push([q[0], q[1], q[2]]);
                        out.triangles.push([q[0], q[2], q[3]]);
                    }
                }
            }
        }
    }
    out.material = vec![0; out.triangles.len()];
    out
}

/// Taubin λ|μ smoothing: shrink-free Laplacian smoothing.
fn taubin(mesh: &mut Mesh, passes: u32) {
    if passes == 0 || mesh.positions.is_empty() {
        return;
    }
    let n = mesh.positions.len();
    let mut neighbours: Vec<Vec<u32>> = vec![Vec::new(); n];
    for t in &mesh.triangles {
        for k in 0..3 {
            let (a, b) = (t[k], t[(k + 1) % 3]);
            neighbours[a as usize].push(b);
            neighbours[b as usize].push(a);
        }
    }
    for list in &mut neighbours {
        list.sort_unstable();
        list.dedup();
    }
    let mut tmp = mesh.positions.clone();
    for _ in 0..passes {
        for factor in [0.5f32, -0.53] {
            for (i, list) in neighbours.iter().enumerate() {
                if list.is_empty() {
                    continue;
                }
                let avg = list
                    .iter()
                    .map(|&j| mesh.positions[j as usize])
                    .sum::<Vec3>()
                    / list.len() as f32;
                tmp[i] = mesh.positions[i] + (avg - mesh.positions[i]) * factor;
            }
            std::mem::swap(&mut mesh.positions, &mut tmp);
        }
    }
}

fn bake_colors(out: &mut Mesh, src: &Mesh, materials: &[Material]) {
    let bvh = Bvh::new(src);
    out.colors = (0..out.triangles.len())
        .map(|t| {
            let c = (out.corner(t, 0) + out.corner(t, 1) + out.corner(t, 2)) / 3.0;
            match bvh.closest(c) {
                Some((st, bary)) => {
                    let st = st as usize;
                    if src.has_colors() {
                        return src.colors[st];
                    }
                    let mat = src.material.get(st).copied().unwrap_or(0) as usize;
                    let Some(m) = materials.get(mat) else {
                        return [200, 200, 200, 255];
                    };
                    let uv = if src.has_uvs() {
                        let u = src.uvs[st];
                        [
                            u[0][0] * bary[0] + u[1][0] * bary[1] + u[2][0] * bary[2],
                            u[0][1] * bary[0] + u[1][1] * bary[1] + u[2][1] * bary[2],
                        ]
                    } else {
                        [0.0, 0.0]
                    };
                    m.color_at(uv)
                }
                None => [200, 200, 200, 255],
            }
        })
        .collect();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::{analyze, tests::split_cube, weld};

    #[test]
    fn overlapping_cubes_become_one_watertight_solid() {
        let mut a = split_cube(false);
        weld(&mut a, 1e-4);
        a.transform(|p| p * 10.0);
        let mut b = a.clone();
        b.transform(|p| p + Vec3::new(5.0, 5.0, 5.0));
        a.append(&b, 0);
        let mats = [Material::solid("m", [1.0, 0.0, 0.0, 1.0])];
        let out = solidify(
            &a,
            &mats,
            &SolidOptions {
                voxel_mm: Some(0.5),
                ..Default::default()
            },
        );
        let s = analyze(&out);
        assert!(s.watertight, "{s:?}");
        assert_eq!(s.pieces, 1);
        // Union of two 10 mm cubes overlapping by 5 mm: 1875 mm³ plus up to one voxel of growth on every side.
        assert!(
            s.volume_mm3 > 1875.0 && s.volume_mm3 < 1875.0 * 1.25,
            "{s:?}"
        );
        assert_eq!(out.colors[0], [255, 0, 0, 255]);
    }

    #[test]
    fn diagonal_voxels_stay_manifold() {
        // Two cubes touching along one edge only.
        let mut a = split_cube(false);
        weld(&mut a, 1e-4);
        a.transform(|p| p * 2.0);
        let mut b = a.clone();
        b.transform(|p| p + Vec3::new(2.0, 2.0, 0.0));
        a.append(&b, 0);
        let out = solidify(
            &a,
            &[Material::solid("m", [1.0; 4])],
            &SolidOptions {
                voxel_mm: Some(1.0),
                smooth: 0,
                ..Default::default()
            },
        );
        let s = analyze(&out);
        assert!(s.watertight, "{s:?}");
    }
}
