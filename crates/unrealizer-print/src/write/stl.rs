//! Binary STL.

use crate::model::Mesh;

pub fn encode(mesh: &Mesh) -> Vec<u8> {
    let mut out = Vec::with_capacity(84 + mesh.triangles.len() * 50);
    let mut header = [0u8; 80];
    let tag = b"Unrealizer 3D print export (mm, Z up)";
    header[..tag.len()].copy_from_slice(tag);
    out.extend_from_slice(&header);
    out.extend_from_slice(&(mesh.triangles.len() as u32).to_le_bytes());
    for t in 0..mesh.triangles.len() {
        let n = mesh.normal(t);
        for v in [n, mesh.corner(t, 0), mesh.corner(t, 1), mesh.corner(t, 2)] {
            for c in v.to_array() {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repair::tests::split_cube;

    #[test]
    fn size_matches_triangle_count() {
        let m = split_cube(false);
        assert_eq!(encode(&m).len(), 84 + 12 * 50);
    }
}
