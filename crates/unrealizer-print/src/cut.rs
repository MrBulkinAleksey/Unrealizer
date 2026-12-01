//! Split a model into printable parts: by separate pieces, by plane cuts
//! (with the cut faces capped so every part stays solid), or automatically
//! so each part fits a printer's build volume.

use std::collections::HashMap;

use glam::Vec3;

use crate::earcut::earcut;
use crate::model::Mesh;
use crate::repair;

/// Cut `mesh` by the plane `p[axis] = at`. Returns (below, above). Closed
/// input gives closed parts: cut faces are capped with `cap_material`.
/// The bool is false when some cut outline was open and left uncapped.
pub fn cut(mesh: &Mesh, axis: usize, at: f32, cap_material: u32) -> (Mesh, Mesh, bool) {
    const EPS: f32 = 1e-4;
    let mut positions = mesh.positions.clone();
    let side: Vec<f32> = positions
        .iter()
        .map(|p| {
            let d = p[axis] - at;
            if d.abs() < EPS {
                EPS
            } else {
                d
            }
        })
        .collect();
    let uvs = mesh.has_uvs();
    let colors = mesh.has_colors();
    let mut halves = [Mesh::default(), Mesh::default()];
    let mut cache: HashMap<(u32, u32), u32> = HashMap::new();
    let mut split_vertex = |a: u32, b: u32, positions: &mut Vec<Vec3>| -> (u32, f32) {
        let f = side[a as usize] / (side[a as usize] - side[b as usize]);
        let key = if a < b { (a, b) } else { (b, a) };
        let id = *cache.entry(key).or_insert_with(|| {
            let mut p = positions[a as usize].lerp(positions[b as usize], f);
            p[axis] = at;
            positions.push(p);
            (positions.len() - 1) as u32
        });
        (id, f)
    };
    let lerp_uv =
        |a: [f32; 2], b: [f32; 2], f: f32| [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f];

    for (t, tri) in mesh.triangles.iter().enumerate() {
        let above = tri.map(|i| side[i as usize] > 0.0);
        let mat = mesh.material.get(t).copied().unwrap_or(0);
        let uv = if uvs { mesh.uvs[t] } else { [[0.0; 2]; 3] };
        let col = if colors { mesh.colors[t] } else { [0; 4] };
        let mut push = |h: usize, tri: [u32; 3], tuv: [[f32; 2]; 3]| {
            halves[h].triangles.push(tri);
            halves[h].material.push(mat);
            if uvs {
                halves[h].uvs.push(tuv);
            }
            if colors {
                halves[h].colors.push(col);
            }
        };
        if above[0] == above[1] && above[1] == above[2] {
            push(above[0] as usize, *tri, uv);
            continue;
        }
        // The lone vertex is the one on its own side.
        let k = if above[0] != above[1] && above[0] != above[2] {
            0
        } else if above[1] != above[0] && above[1] != above[2] {
            1
        } else {
            2
        };
        let (l, o1, o2) = (tri[k], tri[(k + 1) % 3], tri[(k + 2) % 3]);
        let (ul, u1, u2) = (uv[k], uv[(k + 1) % 3], uv[(k + 2) % 3]);
        let (i1, f1) = split_vertex(l, o1, &mut positions);
        let (i2, f2) = split_vertex(l, o2, &mut positions);
        let (uv1, uv2) = (lerp_uv(ul, u1, f1), lerp_uv(ul, u2, f2));
        let lone_side = above[k] as usize;
        push(lone_side, [l, i1, i2], [ul, uv1, uv2]);
        push(1 - lone_side, [i1, o1, o2], [uv1, u1, u2]);
        push(1 - lone_side, [i1, o2, i2], [uv1, u2, uv2]);
    }

    let mut all_capped = true;
    let mut out = Vec::new();
    for (h, mut half) in halves.into_iter().enumerate() {
        half.positions = positions.clone();
        // Below gets a cap facing +axis, above one facing -axis.
        all_capped &= cap(&mut half, axis, at, h == 0, cap_material);
        out.push(half.retain(|_| true));
    }
    let above = out.pop().unwrap_or_default();
    let below = out.pop().unwrap_or_default();
    (below, above, all_capped)
}

/// Close the boundary loops lying on the cut plane with flat caps.
fn cap(mesh: &mut Mesh, axis: usize, at: f32, facing_positive: bool, material: u32) -> bool {
    let on_plane = |p: Vec3| (p[axis] - at).abs() < 1e-3;
    // Directed boundary edges.
    let mut count: HashMap<(u32, u32), u32> = HashMap::new();
    for t in &mesh.triangles {
        for k in 0..3 {
            *count.entry((t[k], t[(k + 1) % 3])).or_default() += 1;
        }
    }
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(a, b) in count.keys() {
        if count.contains_key(&(b, a)) {
            continue;
        }
        if on_plane(mesh.positions[a as usize]) && on_plane(mesh.positions[b as usize]) {
            next.entry(a).or_default().push(b);
        }
    }
    if next.is_empty() {
        return true;
    }
    let (u, w) = ((axis + 1) % 3, (axis + 2) % 3);
    let mut loops: Vec<Vec<u32>> = Vec::new();
    let mut closed_all = true;
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    for s in starts {
        while let Some(n) = next.get_mut(&s).and_then(|v| v.pop()) {
            let mut lp = vec![s];
            let mut cur = n;
            let mut ok = false;
            for _ in 0..1_000_000 {
                if cur == s {
                    ok = true;
                    break;
                }
                lp.push(cur);
                match next.get_mut(&cur).and_then(|v| v.pop()) {
                    Some(x) => cur = x,
                    None => break,
                }
            }
            if ok && lp.len() >= 3 {
                // Caps walk the outline backwards.
                lp.reverse();
                loops.push(lp);
            } else {
                closed_all = false;
            }
        }
    }
    let p2 = |m: &Mesh, i: u32| {
        let p = m.positions[i as usize];
        (p[u] as f64, p[w] as f64)
    };
    let area = |m: &Mesh, lp: &[u32]| -> f64 {
        let mut a = 0.0;
        for i in 0..lp.len() {
            let (x0, y0) = p2(m, lp[i]);
            let (x1, y1) = p2(m, lp[(i + 1) % lp.len()]);
            a += x0 * y1 - x1 * y0;
        }
        a * 0.5
    };
    // With the cap winding, outer outlines turn the cap's way; holes the other.
    let sign = if facing_positive { 1.0 } else { -1.0 };
    let (mut outers, holes): (Vec<Vec<u32>>, Vec<Vec<u32>>) = loops
        .into_iter()
        .partition(|lp| area(mesh, lp) * sign > 0.0);
    outers.sort_by(|a, b| {
        area(mesh, a)
            .abs()
            .partial_cmp(&area(mesh, b).abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut assigned: Vec<Vec<Vec<u32>>> = vec![Vec::new(); outers.len()];
    for h in holes {
        let pt = p2(mesh, h[0]);
        // Smallest outer outline containing the hole.
        if let Some(o) = outers
            .iter()
            .position(|o| point_in_polygon(pt, &o.iter().map(|&i| p2(mesh, i)).collect::<Vec<_>>()))
        {
            assigned[o].push(h);
        } else {
            closed_all = false;
        }
    }
    let uvs = mesh.has_uvs();
    let colors = mesh.has_colors();
    for (outer, holes) in outers.iter().zip(&assigned) {
        let mut ids: Vec<u32> = outer.clone();
        let mut hole_starts = Vec::new();
        for h in holes {
            hole_starts.push(ids.len());
            ids.extend_from_slice(h);
        }
        let mut coords = Vec::with_capacity(ids.len() * 2);
        for &i in &ids {
            let (x, y) = p2(mesh, i);
            coords.push(x);
            coords.push(y);
        }
        for t in earcut(&coords, &hole_starts) {
            let (a, b, c) = (
                (coords[t[0] * 2], coords[t[0] * 2 + 1]),
                (coords[t[1] * 2], coords[t[1] * 2 + 1]),
                (coords[t[2] * 2], coords[t[2] * 2 + 1]),
            );
            let ccw = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1) > 0.0;
            let tri = if ccw == facing_positive {
                [ids[t[0]], ids[t[1]], ids[t[2]]]
            } else {
                [ids[t[0]], ids[t[2]], ids[t[1]]]
            };
            mesh.triangles.push(tri);
            mesh.material.push(material);
            if uvs {
                mesh.uvs.push([[0.0; 2]; 3]);
            }
            if colors {
                mesh.colors.push([160, 160, 160, 255]);
            }
        }
    }
    closed_all
}

fn point_in_polygon(p: (f64, f64), poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// One mesh per connected piece, largest first.
pub fn split_pieces(mesh: &Mesh) -> Vec<Mesh> {
    let (piece, count) = repair::pieces(mesh);
    let mut parts: Vec<Mesh> = (0..count as u32)
        .map(|p| mesh.retain(|t| piece[t] == p))
        .collect();
    parts.sort_by(|a, b| {
        b.signed_volume()
            .abs()
            .partial_cmp(&a.signed_volume().abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    parts
}

/// Cut until every part fits inside `bed` (x, y, z in mm). Each oversize
/// axis is cut into equal slabs. Returns the parts and whether every cut
/// could be capped.
pub fn split_to_fit(mesh: &Mesh, bed: Vec3, cap_material: u32) -> (Vec<Mesh>, bool) {
    let mut parts = vec![mesh.clone()];
    let mut capped = true;
    for axis in [2usize, 0, 1] {
        let mut next = Vec::new();
        for part in parts {
            let Some((lo, hi)) = part.bounds() else {
                continue;
            };
            let size = hi[axis] - lo[axis];
            let limit = bed[axis] * 0.95;
            if size <= limit {
                next.push(part);
                continue;
            }
            let n = (size / limit).ceil() as usize;
            let mut rest = part;
            for k in 1..n {
                let at = lo[axis] + size * k as f32 / n as f32;
                let (below, above, ok) = cut(&rest, axis, at, cap_material);
                capped &= ok;
                if !below.triangles.is_empty() {
                    next.push(below);
                }
                rest = above;
            }
            if !rest.triangles.is_empty() {
                next.push(rest);
            }
        }
        parts = next;
    }
    (parts, capped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::{analyze, tests::split_cube, weld};

    fn cube(size: f32) -> Mesh {
        let mut m = split_cube(false);
        weld(&mut m, 1e-4);
        m.transform(|p| p * size);
        m
    }

    #[test]
    fn cut_cube_gives_two_closed_halves() {
        let m = cube(10.0);
        let (below, above, ok) = cut(&m, 2, 4.0, 0);
        assert!(ok);
        let (sb, sa) = (analyze(&below), analyze(&above));
        assert!(sb.watertight && sa.watertight, "{sb:?} {sa:?}");
        assert!((sb.volume_mm3 - 400.0).abs() < 0.1, "{sb:?}");
        assert!((sa.volume_mm3 - 600.0).abs() < 0.1, "{sa:?}");
    }

    #[test]
    fn cut_hollow_box_caps_ring() {
        // A box with a box-shaped cavity: the cut outline has a hole.
        let mut outer = cube(10.0);
        let mut inner = cube(4.0);
        inner.transform(|p| p + Vec3::splat(3.0));
        for t in &mut inner.triangles {
            t.swap(1, 2);
        }
        outer.append(&inner, 0);
        let (below, above, ok) = cut(&outer, 2, 5.0, 0);
        assert!(ok);
        let (sb, sa) = (analyze(&below), analyze(&above));
        assert!(sb.watertight && sa.watertight, "{sb:?} {sa:?}");
        assert!((sb.volume_mm3 - (500.0 - 32.0)).abs() < 0.1, "{sb:?}");
    }

    #[test]
    fn splits_to_fit_bed() {
        let mut m = cube(10.0);
        m.transform(|p| p * Vec3::new(1.0, 1.0, 5.0)); // 10 × 10 × 50
        let (parts, ok) = split_to_fit(&m, Vec3::new(100.0, 100.0, 20.0), 0);
        assert!(ok);
        assert_eq!(parts.len(), 3);
        for p in &parts {
            assert!(analyze(p).watertight);
        }
    }
}
