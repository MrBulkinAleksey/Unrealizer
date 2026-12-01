//! Closing the seams where parts from different characters meet.
//!
//! Each part keeps its own open border where it was cut from its source (the
//! neck ring of a head, the shoulder ring of an arm). After the parts are
//! rebound onto one skeleton those rings sit close together but do not
//! match. Welding snaps each border vertex of the *dependent* part onto the
//! nearest border vertex of the part it hangs from, and copies that vertex's
//! skin weights and normal, so the seam closes in the bind pose and stays
//! closed (and smooth-shaded) under animation.

use super::rig::BodyRegion;
use crate::ir::IrSkeletalMesh;

/// How a seam weld went.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SeamStats {
    /// Cut vertices moved onto another part.
    pub snapped: usize,
    /// Cut vertices that neither moved nor received another part's vertex:
    /// a gap is left there (one ring much wider than the other, or parts
    /// that do not meet).
    pub unmatched: usize,
}

/// How far a region sits from the body's core: limbs hang from the torso,
/// hands and feet from limbs. The part further out is the one that moves.
pub fn region_rank(region: BodyRegion) -> u8 {
    use BodyRegion::*;
    match region {
        Torso | Hips => 0,
        Head | LeftArm | RightArm | LeftLeg | RightLeg => 1,
        LeftHand | RightHand | LeftFoot | RightFoot => 2,
    }
}

fn dist2(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|k| (a[k] - b[k]).powi(2)).sum()
}

/// Weld part borders. `part[v]` is the index of the part vertex `v` came from
/// (0 = base, then recipe order), `region[v]` its body region and `cut[v]`
/// whether it lies on the line where its part was cut from its source. A cut
/// vertex moves onto the nearest cut vertex, within `max_dist`, of another
/// part that ranks before it: closer to the core, or the same depth but an
/// earlier part.
pub fn weld_seams(
    mesh: &mut IrSkeletalMesh,
    part: &[usize],
    region: &[BodyRegion],
    cut: &[bool],
    max_dist: f32,
) -> SeamStats {
    let key = |v: usize| (region_rank(region[v]), part[v]);
    let borders: Vec<usize> = (0..mesh.vertices.len()).filter(|&v| cut[v]).collect();
    // Anchors are resolved against the original positions, so the order in
    // which vertices move does not matter.
    let original: Vec<[f32; 3]> = mesh.vertices.iter().map(|v| v.position).collect();
    let max2 = max_dist * max_dist;
    let mut stats = SeamStats::default();
    let mut moves = Vec::new();

    for &v in &borders {
        let mut best: Option<(f32, usize)> = None;
        for &u in &borders {
            if part[u] == part[v] || key(u) >= key(v) {
                continue;
            }
            let d = dist2(original[v], original[u]);
            if d <= max2 && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, u));
            }
        }
        if let Some((_, u)) = best {
            moves.push((v, u));
        }
    }

    let mut touched = vec![false; mesh.vertices.len()];
    for &(v, u) in &moves {
        touched[v] = true;
        touched[u] = true;
    }
    for (v, u) in moves {
        copy_vertex(mesh, u, v);
        stats.snapped += 1;
    }

    // Second pass, from the anchor side: an anchor ring with more vertices
    // than the ring that snapped onto it still has gaps between the used
    // vertices. Pull each unused anchor vertex onto the nearest vertex of
    // the other part's (now welded) ring.
    let mut late = Vec::new();
    for &v in borders.iter().filter(|&&v| !touched[v]) {
        let p = mesh.vertices[v].position;
        let nearest = borders
            .iter()
            .filter(|&&u| part[u] != part[v] && touched[u] && key(u) > key(v))
            .map(|&u| (dist2(p, mesh.vertices[u].position), u))
            .filter(|&(d, _)| d <= max2)
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, u)) = nearest {
            late.push((v, u));
        }
    }
    for &(v, u) in &late {
        copy_vertex(mesh, u, v);
        touched[v] = true;
        stats.snapped += 1;
    }
    stats.unmatched = borders.iter().filter(|&&v| !touched[v]).count();
    stats
}

/// Make vertex `dst` coincide with `src`, skin weights and normal included,
/// so the two stay together under animation. UVs stay: each part keeps its
/// own texture.
fn copy_vertex(mesh: &mut IrSkeletalMesh, src: usize, dst: usize) {
    let s = mesh.vertices[src].clone();
    let d = &mut mesh.vertices[dst];
    d.position = s.position;
    d.normal = s.normal;
    d.influences = s.influences;
}

/// Remove triangles that welding collapsed (two corners now at the same
/// position), keeping each section's range. Returns how many were removed.
/// UT2004's mesh import drops these itself with a warning per face.
pub fn drop_collapsed_triangles(mesh: &mut IrSkeletalMesh) -> usize {
    let pos = |i: u32| mesh.vertices[i as usize].position.map(f32::to_bits);
    let mut indices = Vec::with_capacity(mesh.indices.len());
    let mut sections = mesh.sections.clone();
    for s in &mut sections {
        let start = indices.len() as u32;
        let range = s.first_index as usize..(s.first_index + s.index_count) as usize;
        for tri in mesh.indices[range].chunks_exact(3) {
            let [a, b, c] = [pos(tri[0]), pos(tri[1]), pos(tri[2])];
            if a != b && b != c && a != c {
                indices.extend_from_slice(tri);
            }
        }
        s.first_index = start;
        s.index_count = indices.len() as u32 - start;
    }
    let removed = (mesh.indices.len() - indices.len()) / 3;
    mesh.indices = indices;
    mesh.sections = sections;
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{IrInfluence, IrVertex};

    fn vert(p: [f32; 3], bone: u32) -> IrVertex {
        let mut v = IrVertex::new(p, [0.0, 0.0]);
        v.influences.push(IrInfluence { bone, weight: 1.0 });
        v
    }

    /// A torso quad (base) and a head quad (other part) above it with a gap.
    fn two_parts(gap: f32) -> (IrSkeletalMesh, Vec<usize>, Vec<BodyRegion>) {
        let mut m = IrSkeletalMesh::new("m");
        for p in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
        ] {
            m.add_vertex(vert(p, 0));
        }
        for p in [
            [0.0, 0.0, 1.0 + gap],
            [1.0, 0.0, 1.0 + gap],
            [1.0, 0.0, 2.0],
            [0.0, 0.0, 2.0],
        ] {
            m.add_vertex(vert(p, 1));
        }
        m.indices = vec![0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7];
        let part = vec![0, 0, 0, 0, 1, 1, 1, 1];
        let region = [[BodyRegion::Torso; 4], [BodyRegion::Head; 4]].concat();
        (m, part, region)
    }

    #[test]
    fn head_border_snaps_onto_torso_border() {
        let (mut m, part, region) = two_parts(0.05);
        // Cut runs along the torso top (2, 3) and the head bottom (4, 5).
        let cut = [false, false, true, true, true, true, false, false];
        let stats = weld_seams(&mut m, &part, &region, &cut, 0.2);
        assert_eq!(
            stats,
            SeamStats {
                snapped: 2,
                unmatched: 0
            }
        );
        assert_eq!(m.vertices[4].position, [0.0, 0.0, 1.0]);
        assert_eq!(m.vertices[5].position, [1.0, 0.0, 1.0]);
        assert_eq!(m.vertices[4].influences[0].bone, 0);
        // The torso (base) never moves.
        assert_eq!(m.vertices[2].position, [1.0, 0.0, 1.0]);
        assert_eq!(m.vertices[6].position, [1.0, 0.0, 2.0]);
    }

    #[test]
    fn spare_anchor_vertices_close_onto_the_welded_ring() {
        // Torso ring has three cut vertices; the head ring only two.
        let (mut m, mut part, mut region) = two_parts(0.05);
        m.add_vertex(vert([0.5, 0.0, 1.0], 0));
        m.indices.extend([3, 2, 8]);
        part.push(0);
        region.push(BodyRegion::Torso);
        // Move the extra vertex up so it is not the nearest anchor for either head vertex.
        m.vertices[8].position = [0.5, 0.0, 1.02];
        let cut = [false, false, true, true, true, true, false, false, true];
        let stats = weld_seams(&mut m, &part, &region, &cut, 0.6);
        assert_eq!(
            stats,
            SeamStats {
                snapped: 3,
                unmatched: 0
            }
        );
        assert!([[0.0, 0.0, 1.0], [1.0, 0.0, 1.0]].contains(&m.vertices[8].position));
    }

    #[test]
    fn far_parts_are_left_alone() {
        let (mut m, part, region) = two_parts(0.5);
        let cut = [false, false, true, true, true, true, false, false];
        let stats = weld_seams(&mut m, &part, &region, &cut, 0.2);
        assert_eq!(
            stats,
            SeamStats {
                snapped: 0,
                unmatched: 4
            }
        );
        assert_eq!(m.vertices[4].position, [0.0, 0.0, 1.5]);
    }

    #[test]
    fn collapsed_triangles_are_removed_per_section() {
        let mut m = IrSkeletalMesh::new("m");
        for p in [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [1.0, 0.0, 0.0],
        ] {
            m.add_vertex(vert(p, 0));
        }
        // Section 0: one good triangle, one with corners 1 and 3 coincident.
        // Section 1: one good triangle.
        m.indices = vec![0, 1, 2, 0, 1, 3, 2, 1, 0];
        m.sections = vec![
            crate::ir::IrMeshSection {
                material_index: 0,
                first_index: 0,
                index_count: 6,
            },
            crate::ir::IrMeshSection {
                material_index: 1,
                first_index: 6,
                index_count: 3,
            },
        ];
        assert_eq!(drop_collapsed_triangles(&mut m), 1);
        assert_eq!(m.indices, [0, 1, 2, 2, 1, 0]);
        assert_eq!(
            (m.sections[1].first_index, m.sections[1].index_count),
            (3, 3)
        );
    }
}
