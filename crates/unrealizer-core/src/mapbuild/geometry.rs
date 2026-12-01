//! Brush polygons: generating shapes, placing them, turning meshes into
//! textured polygons and polygons back into triangle meshes.
//!
//! A [`Poly`] follows UnrealEd's brush convention: a convex planar polygon
//! whose corners give `(v1 - v0) x (v2 - v0)` along the outward normal, with
//! texture mapping `u = (p - origin) . u_axis` in texels.

use crate::ir::math::{rotate_by_axes, rotator_axes};
use crate::ir::{IrMeshMaterial, IrMeshSection, IrSkeletalMesh, IrTexture, IrVertex};

use super::{BrushShape, MapItem};

/// One texture slot shared by polygons.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Slot {
    /// Name the target game resolves (`Texture=` in T3D); `None` leaves the
    /// editor default.
    pub name: Option<String>,
    /// Display name (also used in glTF).
    pub label: String,
    pub texture: Option<IrTexture>,
}

impl Slot {
    /// Texel size the polygon mapping is expressed in.
    pub fn size(&self) -> (f32, f32) {
        self.texture
            .as_ref()
            .map(|t| (t.width.max(1) as f32, t.height.max(1) as f32))
            .unwrap_or((256.0, 256.0))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Poly {
    pub verts: Vec<[f32; 3]>,
    pub normal: [f32; 3],
    pub origin: [f32; 3],
    pub u: [f32; 3],
    pub v: [f32; 3],
    pub slot: usize,
}

/// Polygons plus their texture slots.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Geometry {
    pub polys: Vec<Poly>,
    pub slots: Vec<Slot>,
}

pub(crate) fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(crate) fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(crate) fn scale(a: [f32; 3], s: f32) -> [f32; 3] {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub(crate) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub(crate) fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub(crate) fn normalize(a: [f32; 3]) -> Option<[f32; 3]> {
    let len = dot(a, a).sqrt();
    (len > 1e-8).then(|| scale(a, 1.0 / len))
}

/// World-aligned planar mapping at one texel per unit, as UnrealEd gives a
/// new brush: floors and ceilings map X/Y, walls map horizontal/down.
pub fn planar_mapping(normal: [f32; 3]) -> ([f32; 3], [f32; 3]) {
    if normal[2].abs() > 0.7 {
        ([1.0, 0.0, 0.0], [0.0, -1.0, 0.0])
    } else {
        let u = normalize(cross([0.0, 0.0, 1.0], normal)).unwrap_or([1.0, 0.0, 0.0]);
        (u, [0.0, 0.0, -1.0])
    }
}

impl Poly {
    /// A polygon with its normal from the corner order and planar mapping.
    /// `None` when the corners are degenerate.
    pub fn new(verts: Vec<[f32; 3]>, slot: usize) -> Option<Self> {
        let normal = normalize(newell(&verts))?;
        let (u, v) = planar_mapping(normal);
        Some(Poly {
            verts,
            normal,
            origin: [0.0; 3],
            u,
            v,
            slot,
        })
    }
}

/// Newell's polygon normal (robust to collinear leading corners). Points
/// along `(v1 - v0) x (v2 - v0)` for a convex polygon.
pub fn newell(verts: &[[f32; 3]]) -> [f32; 3] {
    let mut n = [0.0f32; 3];
    for (i, a) in verts.iter().enumerate() {
        let b = verts[(i + 1) % verts.len()];
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// Polygons of a brush shape around the pivot, outward-facing, in one slot.
pub fn brush_polys(shape: &BrushShape) -> Vec<Poly> {
    let mut out = Vec::new();
    let mut quad = |a: [f32; 3], b: [f32; 3], c: [f32; 3], d: [f32; 3]| {
        out.extend(Poly::new(vec![a, b, c, d], 0));
    };
    match *shape {
        BrushShape::Box { x, y, z } => {
            let (x0, x1, y0, y1, z0, z1) =
                (-x / 2.0, x / 2.0, -y / 2.0, y / 2.0, -z / 2.0, z / 2.0);
            quad([x0, y0, z0], [x0, y0, z1], [x0, y1, z1], [x0, y1, z0]);
            quad([x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]);
            quad([x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]);
            quad([x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]);
            quad([x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]);
            quad([x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]);
        }
        BrushShape::Stairs {
            steps,
            width,
            step_depth: d,
            step_height: h,
        } => {
            let n = steps.max(1);
            let (x0, z0) = (-(n as f32) * d / 2.0, -(n as f32) * h / 2.0);
            let (y0, y1) = (-width / 2.0, width / 2.0);
            for i in 0..n {
                let xa = x0 + i as f32 * d;
                let xb = xa + d;
                let top = z0 + (i + 1) as f32 * h;
                let below = z0 + i as f32 * h;
                // Tread, riser, both sides of this column.
                quad([xa, y0, top], [xa, y1, top], [xb, y1, top], [xb, y0, top]);
                quad(
                    [xa, y0, below],
                    [xa, y0, top],
                    [xa, y1, top],
                    [xa, y1, below],
                );
                quad([xa, y0, z0], [xb, y0, z0], [xb, y0, top], [xa, y0, top]);
                quad([xa, y1, z0], [xa, y1, top], [xb, y1, top], [xb, y1, z0]);
            }
            let x1 = x0 + n as f32 * d;
            let z1 = z0 + n as f32 * h;
            quad([x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]);
            quad([x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]);
        }
        BrushShape::Ramp { x, y, z } => {
            let (x0, x1, y0, y1, z0, z1) =
                (-x / 2.0, x / 2.0, -y / 2.0, y / 2.0, -z / 2.0, z / 2.0);
            quad([x0, y0, z0], [x0, y1, z0], [x1, y1, z0], [x1, y0, z0]); // bottom
            quad([x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]); // back
            quad([x0, y0, z0], [x1, y0, z1], [x1, y1, z1], [x0, y1, z0]); // slope
            out.extend(Poly::new(vec![[x0, y0, z0], [x1, y0, z0], [x1, y0, z1]], 0));
            out.extend(Poly::new(vec![[x0, y1, z0], [x1, y1, z1], [x1, y1, z0]], 0));
        }
        BrushShape::Cylinder {
            radius,
            height,
            sides,
        } => {
            // UnrealEd polygons hold at most 16 corners (the caps).
            let n = sides.clamp(3, 16);
            let (z0, z1) = (-height / 2.0, height / 2.0);
            let ring: Vec<[f32; 2]> = (0..n)
                .map(|i| {
                    let a = i as f32 / n as f32 * std::f32::consts::TAU;
                    [radius * a.cos(), radius * a.sin()]
                })
                .collect();
            for i in 0..n as usize {
                let a = ring[i];
                let b = ring[(i + 1) % n as usize];
                quad(
                    [a[0], a[1], z0],
                    [b[0], b[1], z0],
                    [b[0], b[1], z1],
                    [a[0], a[1], z1],
                );
            }
            out.extend(Poly::new(
                ring.iter().map(|p| [p[0], p[1], z1]).collect(),
                0,
            ));
            out.extend(Poly::new(
                ring.iter().rev().map(|p| [p[0], p[1], z0]).collect(),
                0,
            ));
        }
    }
    // Face every polygon outward. Box, ramp and cylinder are convex, so
    // "away from the centre" decides it; stairs are not, so go by axis.
    if let BrushShape::Stairs { .. } = shape {
        fix_stairs(&mut out);
    } else {
        let centre = centroid(&out);
        for p in &mut out {
            if dot(p.normal, sub(poly_centre(p), centre)) < 0.0 {
                flip(p);
            }
        }
    }
    out
}

/// Stair faces by axis: treads and the back face +X / +Z, risers -X, the
/// bottom -Z, sides away from the centre line.
fn fix_stairs(polys: &mut [Poly]) {
    let (lo, hi) = bounds(polys.iter().flat_map(|p| p.verts.iter().copied()));
    for p in polys.iter_mut() {
        let c = poly_centre(p);
        let n = p.normal;
        let want = if n[1].abs() > 0.5 {
            // Side.
            [0.0, if c[1] > 0.0 { 1.0 } else { -1.0 }, 0.0]
        } else if n[2].abs() > 0.5 {
            [
                0.0,
                0.0,
                if (c[2] - lo[2]).abs() < 1e-3 {
                    -1.0
                } else {
                    1.0
                },
            ]
        } else {
            [
                if (c[0] - hi[0]).abs() < 1e-3 {
                    1.0
                } else {
                    -1.0
                },
                0.0,
                0.0,
            ]
        };
        if dot(n, want) < 0.0 {
            flip(p);
        }
    }
}

pub(crate) fn bounds(points: impl Iterator<Item = [f32; 3]>) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in points {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    (lo, hi)
}

fn flip(p: &mut Poly) {
    p.verts.reverse();
    p.normal = scale(p.normal, -1.0);
    let (u, v) = planar_mapping(p.normal);
    p.u = u;
    p.v = v;
}

fn poly_centre(p: &Poly) -> [f32; 3] {
    let s = p.verts.iter().fold([0.0; 3], |a, v| add(a, *v));
    scale(s, 1.0 / p.verts.len().max(1) as f32)
}

/// Mean corner position: inside a convex solid (a ramp's bounding-box
/// centre sits on its slope, so that would not do).
fn centroid(polys: &[Poly]) -> [f32; 3] {
    let n: usize = polys.iter().map(|p| p.verts.len()).sum();
    let s = polys
        .iter()
        .flat_map(|p| p.verts.iter())
        .fold([0.0; 3], |a, v| add(a, *v));
    scale(s, 1.0 / n.max(1) as f32)
}

/// The linear part (scale then rotation) of an item's transform.
#[derive(Debug, Clone, Copy)]
pub struct Linear {
    axes: [[f32; 3]; 3],
    scale: [f32; 3],
}

impl Linear {
    pub fn of(item: &MapItem) -> Self {
        let r = item.rotation.map(degrees_to_rotator);
        Linear {
            axes: rotator_axes(r[0], r[1], r[2]),
            scale: item.scale,
        }
    }

    pub fn apply(&self, p: [f32; 3]) -> [f32; 3] {
        rotate_by_axes(
            &self.axes,
            [
                p[0] * self.scale[0],
                p[1] * self.scale[1],
                p[2] * self.scale[2],
            ],
        )
    }

    /// Inverse-transpose: carries normals and texture axes so mapping
    /// follows the stretched surface.
    pub fn apply_covector(&self, n: [f32; 3]) -> [f32; 3] {
        let s = self.scale.map(|s| if s.abs() < 1e-6 { 1e-6 } else { s });
        rotate_by_axes(&self.axes, [n[0] / s[0], n[1] / s[1], n[2] / s[2]])
    }

    /// Mirrors (an odd number of negative scales) reverse corner order.
    pub fn mirrors(&self) -> bool {
        self.scale.iter().filter(|s| **s < 0.0).count() % 2 == 1
    }
}

/// Unreal rotation units from degrees (65536 per turn).
pub fn degrees_to_rotator(deg: f32) -> i32 {
    (deg / 360.0 * 65536.0).round() as i32
}

/// Place polygons by `lin` (no translation). Generated brushes get a fresh
/// planar mapping; imported pieces keep theirs, stretched with the surface.
pub fn transform_polys(polys: &mut [Poly], lin: &Linear, remap: bool) {
    for p in polys.iter_mut() {
        for v in &mut p.verts {
            *v = lin.apply(*v);
        }
        if lin.mirrors() {
            p.verts.reverse();
        }
        p.normal = normalize(lin.apply_covector(p.normal)).unwrap_or(p.normal);
        if remap {
            let (u, v) = planar_mapping(p.normal);
            p.u = u;
            p.v = v;
            p.origin = [0.0; 3];
        } else {
            p.origin = lin.apply(p.origin);
            p.u = lin.apply_covector(p.u);
            p.v = lin.apply_covector(p.v);
        }
    }
}

/// Triangles of an IR mesh as textured polygons, one per triangle, with the
/// mesh's UVs turned back into UnrealEd's origin/U/V mapping. `slot_base`
/// offsets section material indices into a shared slot list whose sizes
/// `slot_size` reports.
pub fn mesh_polys(
    mesh: &IrSkeletalMesh,
    slot_base: usize,
    slot_size: impl Fn(usize) -> (f32, f32),
) -> Vec<Poly> {
    let mut out = Vec::with_capacity(mesh.indices.len() / 3);
    let mut emit = |tri: &[u32], material: usize| {
        let Some(vs) = tri
            .iter()
            .map(|&i| mesh.vertices.get(i as usize))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        // IR triangles face against `(b-a)x(c-a)`; Unreal polygons face along
        // it, so list the corners as (a, c, b).
        let verts = vec![vs[0].position, vs[2].position, vs[1].position];
        let Some(normal) = normalize(cross(sub(verts[1], verts[0]), sub(verts[2], verts[0])))
        else {
            return;
        };
        let slot = slot_base + material;
        let (w, h) = slot_size(slot);
        let uv = [vs[0].uv, vs[2].uv, vs[1].uv];
        let (origin, u, v) = solve_mapping(&verts, normal, &uv, w, h).unwrap_or_else(|| {
            let (u, v) = planar_mapping(normal);
            ([0.0; 3], u, v)
        });
        out.push(Poly {
            verts,
            normal,
            origin,
            u,
            v,
            slot,
        });
    };
    if mesh.sections.is_empty() {
        for tri in mesh.indices.chunks_exact(3) {
            emit(tri, 0);
        }
    } else {
        for s in &mesh.sections {
            let start = s.first_index as usize;
            let end = (start + s.index_count as usize).min(mesh.indices.len());
            for tri in mesh.indices[start..end].chunks_exact(3) {
                emit(tri, s.material_index.max(0) as usize);
            }
        }
    }
    out
}

/// Origin and texel-per-unit U/V axes in the triangle's plane that
/// reproduce `uv` (0..1 scaled by `w`x`h` texels).
fn solve_mapping(
    p: &[[f32; 3]],
    n: [f32; 3],
    uv: &[[f32; 2]; 3],
    w: f32,
    h: f32,
) -> Option<([f32; 3], [f32; 3], [f32; 3])> {
    let e1 = sub(p[1], p[0]);
    let e2 = sub(p[2], p[0]);
    let s = [uv[0][0] * w, uv[1][0] * w, uv[2][0] * w];
    let t = [uv[0][1] * h, uv[1][1] * h, uv[2][1] * h];
    // Solve M x = b with rows e1, e2, n for x = U (then V).
    let m = [e1, e2, n];
    let inv = inverse3(m)?;
    let u = mul3(&inv, [s[1] - s[0], s[2] - s[0], 0.0]);
    let v = mul3(&inv, [t[1] - t[0], t[2] - t[0], 0.0]);
    // Origin: p0 shifted so u(origin) = v(origin) = 0 within the plane.
    let basis = inverse3([u, v, n])?;
    let shift = mul3(&basis, [s[0], t[0], 0.0]);
    let origin = sub(p[0], shift);
    Some((origin, u, v))
}

/// Inverse of a 3x3 matrix given by rows, as rows.
fn inverse3(m: [[f32; 3]; 3]) -> Option<[[f32; 3]; 3]> {
    let c0 = cross(m[1], m[2]);
    let c1 = cross(m[2], m[0]);
    let c2 = cross(m[0], m[1]);
    let det = dot(m[0], c0);
    if det.abs() < 1e-12 {
        return None;
    }
    let k = 1.0 / det;
    // inverse = adjugate / det; columns of the inverse are c0, c1, c2.
    Some([
        [c0[0] * k, c1[0] * k, c2[0] * k],
        [c0[1] * k, c1[1] * k, c2[1] * k],
        [c0[2] * k, c1[2] * k, c2[2] * k],
    ])
}

fn mul3(m: &[[f32; 3]; 3], x: [f32; 3]) -> [f32; 3] {
    [dot(m[0], x), dot(m[1], x), dot(m[2], x)]
}

/// Append polygons to an IR mesh, translated by `offset`. `inside_out`
/// draws the back faces (a carved room seen from inside). Sections are
/// grouped by slot; slot `k` becomes material `k`.
pub fn append_polys(
    mesh: &mut IrSkeletalMesh,
    polys: &[Poly],
    slots: &[Slot],
    offset: [f32; 3],
    inside_out: bool,
) {
    let mut by_slot: std::collections::BTreeMap<usize, Vec<u32>> = Default::default();
    for p in polys {
        let (w, h) = slots.get(p.slot).map(Slot::size).unwrap_or((256.0, 256.0));
        let normal = if inside_out {
            scale(p.normal, -1.0)
        } else {
            p.normal
        };
        let first = mesh.vertices.len() as u32;
        for v in &p.verts {
            let d = sub(*v, p.origin);
            let mut vert = IrVertex::new(add(*v, offset), [dot(d, p.u) / w, dot(d, p.v) / h]);
            vert.normal = normal;
            mesh.vertices.push(vert);
        }
        let run = by_slot.entry(p.slot).or_default();
        for k in 1..p.verts.len() as u32 - 1 {
            if inside_out {
                run.extend_from_slice(&[first, first + k, first + k + 1]);
            } else {
                run.extend_from_slice(&[first, first + k + 1, first + k]);
            }
        }
    }
    for (slot, run) in by_slot {
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: run.len() as u32,
        });
        mesh.indices.extend(run);
    }
    while mesh.materials.len() < slots.len() {
        mesh.materials.push(IrMeshMaterial::default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outward_ok(polys: &[Poly]) {
        let (lo, hi) = bounds(polys.iter().flat_map(|p| p.verts.iter().copied()));
        let c = scale(add(lo, hi), 0.5);
        for p in polys {
            let n = cross(sub(p.verts[1], p.verts[0]), sub(p.verts[2], p.verts[0]));
            assert!(dot(n, p.normal) > 0.0, "corner order disagrees with normal");
            // Convex shapes: every face looks away from the centre.
            assert!(dot(p.normal, sub(poly_centre(p), c)) > -1e-3);
        }
    }

    #[test]
    fn box_faces_point_out_like_unrealed() {
        let polys = brush_polys(&BrushShape::Box {
            x: 256.0,
            y: 256.0,
            z: 256.0,
        });
        assert_eq!(polys.len(), 6);
        outward_ok(&polys);
    }

    #[test]
    fn ramp_and_cylinder_are_closed_and_outward() {
        outward_ok(&brush_polys(&BrushShape::Ramp {
            x: 512.0,
            y: 256.0,
            z: 128.0,
        }));
        let cyl = brush_polys(&BrushShape::Cylinder {
            radius: 64.0,
            height: 256.0,
            sides: 8,
        });
        assert_eq!(cyl.len(), 10);
        outward_ok(&cyl);
    }

    #[test]
    fn stairs_faces_follow_their_axes() {
        let polys = brush_polys(&BrushShape::Stairs {
            steps: 4,
            width: 256.0,
            step_depth: 32.0,
            step_height: 16.0,
        });
        assert_eq!(polys.len(), 4 * 4 + 2);
        let treads = polys.iter().filter(|p| p.normal[2] > 0.9).count();
        let risers = polys.iter().filter(|p| p.normal[0] < -0.9).count();
        assert_eq!((treads, risers), (4, 4));
        for p in &polys {
            let n = cross(sub(p.verts[1], p.verts[0]), sub(p.verts[2], p.verts[0]));
            assert!(dot(n, p.normal) > 0.0);
        }
    }

    #[test]
    fn mesh_triangles_keep_their_uvs() {
        let mut mesh = IrSkeletalMesh::new("tri");
        for (p, uv) in [
            ([0.0, 0.0, 0.0], [0.25, 0.5]),
            ([0.0, 128.0, 0.0], [0.75, 0.5]),
            ([128.0, 0.0, 0.0], [0.25, 1.0]),
        ] {
            mesh.vertices.push(IrVertex::new(p, uv));
        }
        mesh.indices = vec![0, 1, 2];
        let polys = mesh_polys(&mesh, 0, |_| (256.0, 256.0));
        assert_eq!(polys.len(), 1);
        let mut back = IrSkeletalMesh::new("back");
        append_polys(&mut back, &polys, &[Slot::default()], [0.0; 3], false);
        // Same corners, same UVs, same facing as the source triangle.
        for v in &back.vertices {
            let src = mesh
                .vertices
                .iter()
                .find(|s| s.position == v.position)
                .unwrap();
            assert!((src.uv[0] - v.uv[0]).abs() < 1e-4 && (src.uv[1] - v.uv[1]).abs() < 1e-4);
        }
        let tri = |m: &IrSkeletalMesh| {
            let p = |i: u32| m.vertices[m.indices[i as usize] as usize].position;
            cross(sub(p(1), p(0)), sub(p(2), p(0)))
        };
        assert!(dot(tri(&mesh), tri(&back)) > 0.0);
    }

    #[test]
    fn rotation_by_degrees_turns_x_toward_y() {
        let mut item = MapItem::new(super::super::ItemKind::PlayerStart { team: None }, [0.0; 3]);
        item.rotation = [0.0, 90.0, 0.0];
        let p = Linear::of(&item).apply([1.0, 0.0, 0.0]);
        assert!(p[0].abs() < 1e-4 && (p[1] - 1.0).abs() < 1e-4);
    }
}
