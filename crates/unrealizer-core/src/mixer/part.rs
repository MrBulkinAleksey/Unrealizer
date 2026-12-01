//! Splitting a skinned mesh into body-region parts.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::rig::{BodyRegion, RigMap};
use crate::ir::{IrMeshSection, IrSkeletalMesh};

/// The body region of every triangle: the region holding the most skin weight
/// across its three vertices. Ties go to the region listed first in
/// [`BodyRegion::ALL`].
pub fn triangle_regions(mesh: &IrSkeletalMesh, rig: &RigMap) -> Vec<BodyRegion> {
    mesh.indices
        .chunks_exact(3)
        .map(|tri| {
            let mut weight: BTreeMap<BodyRegion, f32> = BTreeMap::new();
            for &vi in tri {
                let Some(v) = mesh.vertices.get(vi as usize) else {
                    continue;
                };
                for inf in &v.influences {
                    *weight
                        .entry(rig.bone_region(inf.bone as usize))
                        .or_default() += inf.weight;
                }
            }
            weight
                .into_iter()
                .fold(None, |best: Option<(BodyRegion, f32)>, (r, w)| match best {
                    Some((_, bw)) if bw >= w => best,
                    _ => Some((r, w)),
                })
                .map(|(r, _)| r)
                .unwrap_or(BodyRegion::Hips)
        })
        .collect()
}

/// The material slot of every triangle, from the mesh sections (slot 0 when a
/// triangle is outside every section).
pub fn triangle_slots(mesh: &IrSkeletalMesh) -> Vec<usize> {
    let mut slots = vec![0usize; mesh.indices.len() / 3];
    for s in &mesh.sections {
        let first = (s.first_index / 3) as usize;
        let count = (s.index_count / 3) as usize;
        for slot in slots.iter_mut().skip(first).take(count) {
            *slot = s.material_index.max(0) as usize;
        }
    }
    slots
}

/// Triangle counts per region, for a viewer's part picker.
pub fn region_triangle_counts(mesh: &IrSkeletalMesh, rig: &RigMap) -> BTreeMap<BodyRegion, usize> {
    let mut counts = BTreeMap::new();
    for r in triangle_regions(mesh, rig) {
        *counts.entry(r).or_insert(0) += 1;
    }
    counts
}

/// Copy the triangles of `regions` into a standalone mesh, still in the
/// source's bind space and bound to the source skeleton (for previewing a part
/// before it is mixed). Material slots keep their source indices.
pub fn extract_part(
    mesh: &IrSkeletalMesh,
    rig: &RigMap,
    regions: &BTreeSet<BodyRegion>,
) -> IrSkeletalMesh {
    extract_part_with_cuts(mesh, rig, regions).0
}

/// [`extract_part`], plus a flag per output vertex: true where the cut runs,
/// i.e. the vertex's position is also used by a triangle left behind in the
/// source. Positions, not indices, because UE meshes split a point into
/// several wedge vertices along UV seams.
pub fn extract_part_with_cuts(
    mesh: &IrSkeletalMesh,
    rig: &RigMap,
    regions: &BTreeSet<BodyRegion>,
) -> (IrSkeletalMesh, Vec<bool>) {
    let tri_region = triangle_regions(mesh, rig);
    let tri_slot = triangle_slots(mesh);
    let mut out = IrSkeletalMesh::new(mesh.name.clone());
    out.skeleton = mesh.skeleton.clone();
    out.materials = mesh.materials.clone();

    let key = |p: [f32; 3]| p.map(f32::to_bits);
    let mut left_behind: HashSet<[u32; 3]> = HashSet::new();
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if !regions.contains(&tri_region[t]) {
            for &vi in tri {
                if let Some(v) = mesh.vertices.get(vi as usize) {
                    left_behind.insert(key(v.position));
                }
            }
        }
    }

    let mut remap = vec![u32::MAX; mesh.vertices.len()];
    let mut by_slot: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if !regions.contains(&tri_region[t])
            || tri.iter().any(|&vi| vi as usize >= mesh.vertices.len())
        {
            continue;
        }
        let dst = by_slot.entry(tri_slot[t]).or_default();
        for &vi in tri {
            let slot = &mut remap[vi as usize];
            if *slot == u32::MAX {
                *slot = out.add_vertex(mesh.vertices[vi as usize].clone());
            }
            dst.push(*slot);
        }
    }
    for (slot, indices) in by_slot {
        out.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: out.indices.len() as u32,
            index_count: indices.len() as u32,
        });
        out.indices.extend(indices);
    }
    let cuts = out
        .vertices
        .iter()
        .map(|v| left_behind.contains(&key(v.position)))
        .collect();
    (out, cuts)
}
