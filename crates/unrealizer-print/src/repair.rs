//! Make a game mesh printable as a surface: weld seams, drop degenerate and
//! doubled faces, orient every piece consistently outward and close holes.
//! What this cannot fix (non-manifold edges) is reported, and
//! [`crate::solid`] remeshes into one guaranteed-watertight solid.

use std::collections::HashMap;

use glam::{DVec3, Vec3};
use serde::Serialize;

use crate::bvh::{triangles_intersect, Bvh};
use crate::earcut::earcut;
use crate::model::Mesh;

/// Topology and size facts about a mesh.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct MeshStats {
    pub triangles: usize,
    pub vertices: usize,
    /// Separate connected pieces.
    pub pieces: usize,
    /// Edges used by only one triangle (open seams / holes).
    pub open_edges: usize,
    /// Boundary loops (holes).
    pub holes: usize,
    /// Edges shared by more than two triangles.
    pub non_manifold_edges: usize,
    /// Edges whose two faces disagree about which side is outside.
    pub flipped_edges: usize,
    /// Every edge has exactly two consistently oriented faces.
    pub watertight: bool,
    pub volume_mm3: f32,
    pub area_mm2: f32,
    pub size_mm: [f32; 3],
}

type EdgeMap = HashMap<(u32, u32), Vec<u32>>;

fn key(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

fn edge_map(mesh: &Mesh) -> EdgeMap {
    let mut map: EdgeMap = HashMap::with_capacity(mesh.triangles.len() * 3 / 2);
    for (t, tri) in mesh.triangles.iter().enumerate() {
        for k in 0..3 {
            map.entry(key(tri[k], tri[(k + 1) % 3]))
                .or_default()
                .push(t as u32);
        }
    }
    map
}

/// Does triangle `tri` traverse the directed edge `a → b`?
fn has_directed(tri: &[u32; 3], a: u32, b: u32) -> bool {
    (0..3).any(|k| tri[k] == a && tri[(k + 1) % 3] == b)
}

struct UnionFind(Vec<u32>);

impl UnionFind {
    fn new(n: usize) -> Self {
        UnionFind((0..n as u32).collect())
    }
    fn find(&mut self, mut x: u32) -> u32 {
        while self.0[x as usize] != x {
            let p = self.0[self.0[x as usize] as usize];
            self.0[x as usize] = p;
            x = p;
        }
        x
    }
    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a as usize] = b;
        }
    }
}

/// Connected pieces: a piece id per triangle, and the piece count.
pub fn pieces(mesh: &Mesh) -> (Vec<u32>, usize) {
    let mut uf = UnionFind::new(mesh.positions.len());
    for t in &mesh.triangles {
        uf.union(t[0], t[1]);
        uf.union(t[1], t[2]);
    }
    let mut ids: HashMap<u32, u32> = HashMap::new();
    let per_tri: Vec<u32> = mesh
        .triangles
        .iter()
        .map(|t| {
            let root = uf.find(t[0]);
            let next = ids.len() as u32;
            *ids.entry(root).or_insert(next)
        })
        .collect();
    (per_tri, ids.len())
}

pub fn analyze(mesh: &Mesh) -> MeshStats {
    let edges = edge_map(mesh);
    let mut open = 0;
    let mut non_manifold = 0;
    let mut flipped = 0;
    let mut boundary_uf = UnionFind::new(mesh.positions.len());
    let mut boundary_vertices = Vec::new();
    for (&(a, b), faces) in &edges {
        match faces.len() {
            1 => {
                open += 1;
                boundary_uf.union(a, b);
                boundary_vertices.push(a);
            }
            2 => {
                let (f0, f1) = (
                    &mesh.triangles[faces[0] as usize],
                    &mesh.triangles[faces[1] as usize],
                );
                if has_directed(f0, a, b) == has_directed(f1, a, b) {
                    flipped += 1;
                }
            }
            _ => non_manifold += 1,
        }
    }
    let mut roots: Vec<u32> = boundary_vertices
        .iter()
        .map(|&v| boundary_uf.find(v))
        .collect();
    roots.sort_unstable();
    roots.dedup();
    let used = {
        let mut u = vec![false; mesh.positions.len()];
        for t in &mesh.triangles {
            for &i in t {
                u[i as usize] = true;
            }
        }
        u.iter().filter(|&&x| x).count()
    };
    let size = mesh
        .bounds()
        .map(|(lo, hi)| (hi - lo).to_array())
        .unwrap_or([0.0; 3]);
    MeshStats {
        triangles: mesh.triangles.len(),
        vertices: used,
        pieces: pieces(mesh).1,
        open_edges: open,
        holes: roots.len(),
        non_manifold_edges: non_manifold,
        flipped_edges: flipped,
        watertight: open == 0 && non_manifold == 0 && flipped == 0 && !mesh.triangles.is_empty(),
        volume_mm3: mesh.signed_volume(),
        area_mm2: mesh.surface_area(),
        size_mm: size,
    }
}

/// Merge vertices closer than `tol` (closes UV/normal seams that game meshes
/// split). Unused vertices are dropped.
pub fn weld(mesh: &mut Mesh, tol: f32) {
    let tol = tol.max(1e-7);
    let inv = 1.0 / tol;
    let cell = |p: Vec3| -> (i64, i64, i64) {
        (
            (p.x * inv).floor() as i64,
            (p.y * inv).floor() as i64,
            (p.z * inv).floor() as i64,
        )
    };
    let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    let mut remap = vec![u32::MAX; mesh.positions.len()];
    let mut out: Vec<Vec3> = Vec::new();
    let mut used = vec![false; mesh.positions.len()];
    for t in &mesh.triangles {
        for &i in t {
            used[i as usize] = true;
        }
    }
    for (i, &p) in mesh.positions.iter().enumerate() {
        if !used[i] {
            continue;
        }
        let c = cell(p);
        let mut found = None;
        'search: for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(list) = grid.get(&(c.0 + dx, c.1 + dy, c.2 + dz)) {
                        for &j in list {
                            if out[j as usize].distance_squared(p) <= tol * tol {
                                found = Some(j);
                                break 'search;
                            }
                        }
                    }
                }
            }
        }
        remap[i] = match found {
            Some(j) => j,
            None => {
                let j = out.len() as u32;
                out.push(p);
                grid.entry(c).or_default().push(j);
                j
            }
        };
    }
    for t in &mut mesh.triangles {
        *t = t.map(|i| remap[i as usize]);
    }
    mesh.positions = out;
}

/// Remove zero-area triangles, exact duplicates, and back-to-back pairs (the
/// same three vertices facing opposite ways enclose nothing). Returns how
/// many triangles were removed.
pub fn remove_degenerate(mesh: &mut Mesh) -> usize {
    let before = mesh.triangles.len();
    let mut seen: HashMap<[u32; 3], (usize, bool)> = HashMap::new();
    let mut keep = vec![true; before];
    for (t, tri) in mesh.triangles.iter().enumerate() {
        if tri[0] == tri[1] || tri[1] == tri[2] || tri[0] == tri[2] || mesh.area(t) <= 1e-10 {
            keep[t] = false;
            continue;
        }
        let mut sorted = *tri;
        sorted.sort_unstable();
        // Parity of the rotation that puts the smallest index first.
        let m = tri.iter().position(|&v| v == sorted[0]).unwrap_or(0);
        let parity = tri[(m + 1) % 3] == sorted[1];
        match seen.get(&sorted) {
            Some(&(other, p)) if keep[other] => {
                keep[t] = false;
                if p != parity {
                    keep[other] = false;
                }
            }
            _ => {
                seen.insert(sorted, (t, parity));
            }
        }
    }
    let out = mesh.retain(|t| keep[t]);
    *mesh = out;
    before - mesh.triangles.len()
}

fn flip(mesh: &mut Mesh, t: usize) {
    mesh.triangles[t].swap(1, 2);
    if mesh.has_uvs() {
        mesh.uvs[t].swap(1, 2);
    }
}

/// Make neighbouring faces agree, then turn each closed-ish piece so it faces
/// outward (positive volume). Returns the number of faces flipped.
pub fn orient(mesh: &mut Mesh) -> usize {
    let edges = edge_map(mesh);
    let n = mesh.triangles.len();
    let mut visited = vec![false; n];
    let mut flipped = 0;
    let mut piece: Vec<u32> = Vec::new();
    for seed in 0..n {
        if visited[seed] {
            continue;
        }
        visited[seed] = true;
        piece.clear();
        let mut queue = vec![seed as u32];
        while let Some(t) = queue.pop() {
            piece.push(t);
            let tri = mesh.triangles[t as usize];
            for k in 0..3 {
                let (a, b) = (tri[k], tri[(k + 1) % 3]);
                let Some(faces) = edges.get(&key(a, b)) else {
                    continue;
                };
                if faces.len() != 2 {
                    continue;
                }
                let o = if faces[0] == t { faces[1] } else { faces[0] };
                if visited[o as usize] {
                    continue;
                }
                visited[o as usize] = true;
                if has_directed(&mesh.triangles[o as usize], a, b) {
                    flip(mesh, o as usize);
                    flipped += 1;
                }
                queue.push(o);
            }
        }
        // Outward: positive enclosed volume (meaningful for closed pieces,
        // a good guess for nearly closed ones).
        let mut vol = 0.0f64;
        for &t in &piece {
            let tri = mesh.triangles[t as usize];
            let p = |i: u32| mesh.positions[i as usize].as_dvec3();
            vol += p(tri[0]).dot(p(tri[1]).cross(p(tri[2])));
        }
        if vol < 0.0 {
            for &t in &piece {
                flip(mesh, t as usize);
            }
            flipped += piece.len();
        }
    }
    flipped
}

/// Close every boundary loop with new triangles (planar-ish holes get a
/// clean ear-clipped cap, twisted ones a fan around their centre). Returns
/// the number of holes filled.
pub fn fill_holes(mesh: &mut Mesh) -> usize {
    let edges = edge_map(mesh);
    // Directed boundary half-edges a → b (as the existing face walks them).
    let mut out_edges: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&(a, b), faces) in &edges {
        if faces.len() != 1 {
            continue;
        }
        let tri = &mesh.triangles[faces[0] as usize];
        let (from, to) = if has_directed(tri, a, b) {
            (a, b)
        } else {
            (b, a)
        };
        out_edges.entry(from).or_default().push(to);
    }
    // Per-vertex UV and material to paint the patches with.
    let mut rep: HashMap<u32, (u32, [f32; 2])> = HashMap::new();
    for (t, tri) in mesh.triangles.iter().enumerate() {
        for (k, &v) in tri.iter().enumerate() {
            rep.entry(v).or_insert((
                mesh.material.get(t).copied().unwrap_or(0),
                if mesh.has_uvs() {
                    mesh.uvs[t][k]
                } else {
                    [0.0; 2]
                },
            ));
        }
    }

    let mut starts: Vec<u32> = out_edges.keys().copied().collect();
    starts.sort_unstable();
    let mut filled = 0;
    let mut new_tris: Vec<[u32; 3]> = Vec::new();
    for s in starts {
        while let Some(next) = out_edges.get_mut(&s).and_then(|v| v.pop()) {
            // Walk the loop s → next → … → s.
            let mut lp = vec![s];
            let mut cur = next;
            let mut closed = false;
            for _ in 0..1_000_000 {
                if cur == s {
                    closed = true;
                    break;
                }
                lp.push(cur);
                match out_edges.get_mut(&cur).and_then(|v| v.pop()) {
                    Some(n) => cur = n,
                    None => break,
                }
            }
            if !closed || lp.len() < 3 {
                continue;
            }
            // The patch walks the loop backwards so its edges pair up with
            // the existing faces.
            lp.reverse();
            triangulate_loop(&mut mesh.positions, &lp, &mut new_tris);
            filled += 1;
        }
    }
    let uvs = mesh.has_uvs();
    let colors = mesh.has_colors();
    for tri in new_tris {
        let (mat, _) = rep.get(&tri[0]).copied().unwrap_or((0, [0.0; 2]));
        mesh.triangles.push(tri);
        mesh.material.push(mat);
        if uvs {
            mesh.uvs
                .push(tri.map(|v| rep.get(&v).map(|r| r.1).unwrap_or([0.0; 2])));
        }
        if colors {
            let c = mesh.colors.first().copied().unwrap_or([200, 200, 200, 255]);
            mesh.colors.push(c);
        }
    }
    filled
}

/// Triangulate a closed 3D loop (vertex indices, in the winding the patch
/// should have), appending a centre vertex if ear clipping fails.
pub fn triangulate_loop(positions: &mut Vec<Vec3>, lp: &[u32], out: &mut Vec<[u32; 3]>) {
    if lp.len() == 3 {
        out.push([lp[0], lp[1], lp[2]]);
        return;
    }
    let pts: Vec<DVec3> = lp
        .iter()
        .map(|&i| positions[i as usize].as_dvec3())
        .collect();
    // Newell normal of the loop in its patch winding.
    let mut n = DVec3::ZERO;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        n += DVec3::new(
            (a.y - b.y) * (a.z + b.z),
            (a.z - b.z) * (a.x + b.x),
            (a.x - b.x) * (a.y + b.y),
        );
    }
    let n = n.normalize_or_zero();
    if n != DVec3::ZERO {
        let u = n.any_orthonormal_vector();
        let v = n.cross(u);
        let mut coords = Vec::with_capacity(pts.len() * 2);
        for p in &pts {
            coords.push(p.dot(u));
            coords.push(p.dot(v));
        }
        let tris = earcut(&coords, &[]);
        if tris.len() == lp.len() - 2 {
            for t in tris {
                let p = |i: usize| (coords[i * 2], coords[i * 2 + 1]);
                let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                let ccw = (b.0 - a.0) * (c.1 - a.1) - (c.0 - a.0) * (b.1 - a.1) > 0.0;
                if ccw {
                    out.push([lp[t[0]], lp[t[1]], lp[t[2]]]);
                } else {
                    out.push([lp[t[0]], lp[t[2]], lp[t[1]]]);
                }
            }
            return;
        }
    }
    // Fan around the centroid.
    let c = pts.iter().sum::<DVec3>() / pts.len() as f64;
    let ci = positions.len() as u32;
    positions.push(c.as_vec3());
    for i in 0..lp.len() {
        out.push([lp[i], lp[(i + 1) % lp.len()], ci]);
    }
}

/// How many pieces cut through another piece (overlapping shells). Slicers
/// merge these when printing; [`crate::solid`] merges them into one surface.
pub fn intersecting_pieces(mesh: &Mesh) -> usize {
    let (piece, count) = pieces(mesh);
    if count < 2 {
        return 0;
    }
    let bvh = Bvh::new(mesh);
    let mut hit = vec![false; count];
    let mut cand = Vec::new();
    let corners = |t: u32| {
        [
            mesh.corner(t as usize, 0),
            mesh.corner(t as usize, 1),
            mesh.corner(t as usize, 2),
        ]
    };
    for t in 0..mesh.triangles.len() as u32 {
        let p = piece[t as usize] as usize;
        if hit[p] {
            continue;
        }
        bvh.overlapping(t, &mut cand);
        for &o in &cand {
            let q = piece[o as usize] as usize;
            if q == p || (hit[p] && hit[q]) {
                continue;
            }
            if triangles_intersect(corners(t), corners(o)) {
                hit[p] = true;
                hit[q] = true;
                break;
            }
        }
    }
    hit.iter().filter(|&&h| h).count()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A unit cube with every face's vertices split (like a game mesh with
    /// per-face normals), optionally missing its top.
    pub fn split_cube(open_top: bool) -> Mesh {
        let mut m = Mesh::default();
        let faces: [[Vec3; 4]; 6] = [
            [
                Vec3::new(0., 0., 0.),
                Vec3::new(0., 1., 0.),
                Vec3::new(1., 1., 0.),
                Vec3::new(1., 0., 0.),
            ],
            [
                Vec3::new(0., 0., 1.),
                Vec3::new(1., 0., 1.),
                Vec3::new(1., 1., 1.),
                Vec3::new(0., 1., 1.),
            ],
            [
                Vec3::new(0., 0., 0.),
                Vec3::new(1., 0., 0.),
                Vec3::new(1., 0., 1.),
                Vec3::new(0., 0., 1.),
            ],
            [
                Vec3::new(0., 1., 0.),
                Vec3::new(0., 1., 1.),
                Vec3::new(1., 1., 1.),
                Vec3::new(1., 1., 0.),
            ],
            [
                Vec3::new(0., 0., 0.),
                Vec3::new(0., 0., 1.),
                Vec3::new(0., 1., 1.),
                Vec3::new(0., 1., 0.),
            ],
            [
                Vec3::new(1., 0., 0.),
                Vec3::new(1., 1., 0.),
                Vec3::new(1., 1., 1.),
                Vec3::new(1., 0., 1.),
            ],
        ];
        for (i, f) in faces.iter().enumerate() {
            if open_top && i == 1 {
                continue;
            }
            let b = m.positions.len() as u32;
            m.positions.extend_from_slice(f);
            m.triangles.push([b, b + 1, b + 2]);
            m.triangles.push([b, b + 2, b + 3]);
            m.material.extend([0, 0]);
        }
        m
    }

    #[test]
    fn welding_closes_a_split_cube() {
        let mut m = split_cube(false);
        assert!(!analyze(&m).watertight);
        weld(&mut m, 1e-4);
        let s = analyze(&m);
        assert!(s.watertight, "{s:?}");
        assert_eq!(s.vertices, 8);
        assert!((s.volume_mm3 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn orient_fixes_flipped_and_inside_out() {
        let mut m = split_cube(false);
        weld(&mut m, 1e-4);
        m.triangles[3].swap(1, 2);
        for t in &mut m.triangles {
            t.swap(1, 2);
        }
        assert!(orient(&mut m) > 0);
        let s = analyze(&m);
        assert!(s.watertight && s.volume_mm3 > 0.0, "{s:?}");
    }

    #[test]
    fn fills_open_top() {
        let mut m = split_cube(true);
        weld(&mut m, 1e-4);
        assert_eq!(analyze(&m).holes, 1);
        assert_eq!(fill_holes(&mut m), 1);
        let s = analyze(&m);
        assert!(s.watertight, "{s:?}");
        assert!((s.volume_mm3 - 1.0).abs() < 1e-5);
    }

    #[test]
    fn drops_back_to_back_faces() {
        let mut m = split_cube(false);
        weld(&mut m, 1e-4);
        let t = m.triangles[0];
        m.triangles.push([t[0], t[2], t[1]]);
        m.material.push(0);
        assert_eq!(remove_degenerate(&mut m), 2);
    }

    #[test]
    fn detects_overlapping_pieces() {
        let mut a = split_cube(false);
        weld(&mut a, 1e-4);
        let mut b = a.clone();
        b.transform(|p| p + Vec3::splat(0.5));
        let mut both = a.clone();
        both.append(&b, 0);
        assert_eq!(intersecting_pieces(&both), 2);
        let mut far = b.clone();
        far.transform(|p| p + Vec3::splat(5.0));
        let mut apart = a;
        apart.append(&far, 0);
        assert_eq!(intersecting_pieces(&apart), 0);
    }
}
