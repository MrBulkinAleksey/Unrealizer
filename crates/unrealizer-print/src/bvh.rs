//! A small triangle BVH for ray casts (wall thickness), closest-point queries
//! (colour transfer after remeshing) and overlap tests (intersecting pieces).

use glam::Vec3;

use crate::model::Mesh;

#[derive(Clone, Copy)]
struct Aabb {
    lo: Vec3,
    hi: Vec3,
}

impl Aabb {
    fn empty() -> Self {
        Aabb {
            lo: Vec3::splat(f32::INFINITY),
            hi: Vec3::splat(f32::NEG_INFINITY),
        }
    }
    fn grow(&mut self, p: Vec3) {
        self.lo = self.lo.min(p);
        self.hi = self.hi.max(p);
    }
    fn merge(&mut self, o: &Aabb) {
        self.lo = self.lo.min(o.lo);
        self.hi = self.hi.max(o.hi);
    }
    fn overlaps(&self, o: &Aabb) -> bool {
        self.lo.cmple(o.hi).all() && o.lo.cmple(self.hi).all()
    }
    fn dist2(&self, p: Vec3) -> f32 {
        let d = (self.lo - p).max(p - self.hi).max(Vec3::ZERO);
        d.length_squared()
    }
    /// Ray slab test; returns entry distance if hit before `max`.
    fn ray(&self, o: Vec3, inv: Vec3, max: f32) -> Option<f32> {
        let t1 = (self.lo - o) * inv;
        let t2 = (self.hi - o) * inv;
        let tmin = t1.min(t2).max_element().max(0.0);
        let tmax = t1.max(t2).min_element().min(max);
        (tmin <= tmax).then_some(tmin)
    }
}

struct Node {
    bb: Aabb,
    /// Leaf: `count > 0`, triangles `first..first+count` of `order`.
    /// Inner: children at `first` and `first + 1`.
    first: u32,
    count: u32,
}

pub struct Bvh<'m> {
    mesh: &'m Mesh,
    nodes: Vec<Node>,
    order: Vec<u32>,
    boxes: Vec<Aabb>,
}

const LEAF: usize = 4;

impl<'m> Bvh<'m> {
    pub fn new(mesh: &'m Mesh) -> Self {
        let boxes: Vec<Aabb> = (0..mesh.triangles.len())
            .map(|t| {
                let mut b = Aabb::empty();
                for k in 0..3 {
                    b.grow(mesh.corner(t, k));
                }
                b
            })
            .collect();
        let centers: Vec<Vec3> = boxes.iter().map(|b| (b.lo + b.hi) * 0.5).collect();
        let mut order: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
        let mut nodes = vec![Node {
            bb: Aabb::empty(),
            first: 0,
            count: 0,
        }];
        // Iterative build: (node index, start, end).
        let mut stack = vec![(0usize, 0usize, order.len())];
        while let Some((ni, start, end)) = stack.pop() {
            let mut bb = Aabb::empty();
            let mut cb = Aabb::empty();
            for &t in &order[start..end] {
                bb.merge(&boxes[t as usize]);
                cb.grow(centers[t as usize]);
            }
            nodes[ni].bb = bb;
            let n = end - start;
            let ext = cb.hi - cb.lo;
            if n <= LEAF || ext.max_element() <= 0.0 {
                nodes[ni].first = start as u32;
                nodes[ni].count = n as u32;
                continue;
            }
            let axis = if ext.x >= ext.y && ext.x >= ext.z {
                0
            } else if ext.y >= ext.z {
                1
            } else {
                2
            };
            let mid = start + n / 2;
            order[start..end].select_nth_unstable_by(n / 2, |&a, &b| {
                centers[a as usize][axis]
                    .partial_cmp(&centers[b as usize][axis])
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let left = nodes.len();
            for _ in 0..2 {
                nodes.push(Node {
                    bb: Aabb::empty(),
                    first: 0,
                    count: 0,
                });
            }
            nodes[ni].first = left as u32;
            nodes[ni].count = 0;
            stack.push((left, start, mid));
            stack.push((left + 1, mid, end));
        }
        Bvh {
            mesh,
            nodes,
            order,
            boxes,
        }
    }

    /// Nearest triangle hit along `dir` from `origin` among those `accept`s.
    pub fn raycast(
        &self,
        origin: Vec3,
        dir: Vec3,
        max: f32,
        accept: impl Fn(u32) -> bool,
    ) -> Option<(f32, u32)> {
        if self.order.is_empty() {
            return None;
        }
        let inv = Vec3::ONE / dir;
        let mut best: Option<(f32, u32)> = None;
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let node = &self.nodes[ni];
            let limit = best.map(|b| b.0).unwrap_or(max);
            if node.bb.ray(origin, inv, limit).is_none() {
                continue;
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    if !accept(t) {
                        continue;
                    }
                    let (a, b, c) = (
                        self.mesh.corner(t as usize, 0),
                        self.mesh.corner(t as usize, 1),
                        self.mesh.corner(t as usize, 2),
                    );
                    if let Some(d) = ray_triangle(origin, dir, a, b, c) {
                        if d < best.map(|b| b.0).unwrap_or(max) {
                            best = Some((d, t));
                        }
                    }
                }
            } else {
                stack.push(node.first as usize);
                stack.push(node.first as usize + 1);
            }
        }
        best
    }

    /// Closest point on the mesh to `p`: (triangle, barycentric u/v/w).
    pub fn closest(&self, p: Vec3) -> Option<(u32, [f32; 3])> {
        let mut best: Option<(f32, u32, [f32; 3])> = None;
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let node = &self.nodes[ni];
            if self.order.is_empty() {
                break;
            }
            if let Some(b) = best {
                if node.bb.dist2(p) > b.0 {
                    continue;
                }
            }
            if node.count > 0 {
                for &t in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    let (a, b, c) = (
                        self.mesh.corner(t as usize, 0),
                        self.mesh.corner(t as usize, 1),
                        self.mesh.corner(t as usize, 2),
                    );
                    let (q, bary) = closest_on_triangle(p, a, b, c);
                    let d = (q - p).length_squared();
                    if best.is_none_or(|b| d < b.0) {
                        best = Some((d, t, bary));
                    }
                }
            } else {
                let (l, r) = (node.first as usize, node.first as usize + 1);
                // Visit the nearer child first (pushed last).
                let (dl, dr) = (self.nodes[l].bb.dist2(p), self.nodes[r].bb.dist2(p));
                if dl < dr {
                    stack.push(r);
                    stack.push(l);
                } else {
                    stack.push(l);
                    stack.push(r);
                }
            }
        }
        best.map(|(_, t, b)| (t, b))
    }

    /// Triangles whose bounding boxes overlap triangle `t`'s box.
    pub fn overlapping(&self, t: u32, out: &mut Vec<u32>) {
        out.clear();
        let bb = self.boxes[t as usize];
        let mut stack = vec![0usize];
        while let Some(ni) = stack.pop() {
            let node = &self.nodes[ni];
            if self.order.is_empty() || !node.bb.overlaps(&bb) {
                continue;
            }
            if node.count > 0 {
                for &o in &self.order[node.first as usize..(node.first + node.count) as usize] {
                    if o != t && self.boxes[o as usize].overlaps(&bb) {
                        out.push(o);
                    }
                }
            } else {
                stack.push(node.first as usize);
                stack.push(node.first as usize + 1);
            }
        }
    }
}

/// Möller–Trumbore; two-sided, returns distance along `dir` (unit or not).
pub fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<f32> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 0.0).then_some(t)
}

/// Closest point on triangle (Ericson, Real-Time Collision Detection 5.1.5).
pub fn closest_on_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, [f32; 3]) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, [1.0, 0.0, 0.0]);
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, [0.0, 1.0, 0.0]);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return (a + ab * v, [1.0 - v, v, 0.0]);
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, [0.0, 0.0, 1.0]);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return (a + ac * w, [1.0 - w, 0.0, w]);
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return (b + (c - b) * w, [0.0, 1.0 - w, w]);
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    (a + ab * v + ac * w, [1.0 - v - w, v, w])
}

/// Do two triangles properly intersect (any edge of one pierces the other)?
pub fn triangles_intersect(t1: [Vec3; 3], t2: [Vec3; 3]) -> bool {
    fn edge_hits(e0: Vec3, e1: Vec3, t: &[Vec3; 3]) -> bool {
        let d = e1 - e0;
        match ray_triangle(e0, d, t[0], t[1], t[2]) {
            Some(s) => s > 1e-4 && s < 1.0 - 1e-4,
            None => false,
        }
    }
    for k in 0..3 {
        if edge_hits(t1[k], t1[(k + 1) % 3], &t2) || edge_hits(t2[k], t2[(k + 1) % 3], &t1) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad() -> Mesh {
        Mesh {
            positions: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(1.0, 1.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            triangles: vec![[0, 1, 2], [0, 2, 3]],
            material: vec![0, 0],
            ..Default::default()
        }
    }

    #[test]
    fn ray_hits_quad() {
        let m = quad();
        let bvh = Bvh::new(&m);
        let hit = bvh.raycast(Vec3::new(0.25, 0.75, 5.0), -Vec3::Z, 100.0, |_| true);
        assert_eq!(hit.map(|h| (h.0, h.1)), Some((5.0, 1)));
    }

    #[test]
    fn closest_point() {
        let m = quad();
        let bvh = Bvh::new(&m);
        let (t, b) = bvh.closest(Vec3::new(0.9, 0.1, 3.0)).unwrap();
        assert_eq!(t, 0);
        let p = m.corner(0, 0) * b[0] + m.corner(0, 1) * b[1] + m.corner(0, 2) * b[2];
        assert!((p - Vec3::new(0.9, 0.1, 0.0)).length() < 1e-5);
    }
}
