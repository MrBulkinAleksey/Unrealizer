//! UE1 `LodMesh` (UT99-era weapons, pickups and vertex-animated models) read
//! from a real shipped package: `test-assets/ue1/UPak.u` holds 50 of them.

use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue1;
use unrealizer_core::ir::IrSkeletalMesh;
use unrealizer_core::package::Package;

fn upak() -> Option<(Package, Vec<u8>)> {
    let path = unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")?;
    let data = std::fs::read(&path).expect("read UPak.u");
    let pkg = Package::parse(&data).expect("parse UPak.u");
    Some((pkg, data))
}

/// Signed volume of the closed surface (divergence theorem). Positive means
/// the triangle normals implied by the export winding point outward once
/// the exporter's Y/Z swap is applied.
fn signed_volume_gltf(mesh: &IrSkeletalMesh) -> f64 {
    let p = |i: u32| {
        let v = mesh.vertices[i as usize].position;
        [v[0] as f64, v[2] as f64, v[1] as f64] // glTF axes
    };
    mesh.indices
        .chunks_exact(3)
        .map(|t| {
            let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
            (a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0])
                + a[2] * (b[0] * c[1] - b[1] * c[0]))
                / 6.0
        })
        .sum()
}

#[test]
fn reads_every_lodmesh_in_upak() {
    let Some((pkg, data)) = upak() else {
        return;
    };
    let exports: Vec<_> = pkg
        .exports
        .iter()
        .filter(|e| export_class_name(&pkg, e) == "LodMesh")
        .collect();
    assert_eq!(exports.len(), 50);

    let mut outward = 0;
    for export in &exports {
        let mesh = ue1::read_vertex_mesh_export(&pkg, export, &data)
            .unwrap_or_else(|e| panic!("{}: {e}", export.object_name));
        assert!(!mesh.vertices.is_empty(), "{}", export.object_name);
        assert_eq!(mesh.indices.len() % 3, 0);
        assert!(mesh
            .indices
            .iter()
            .all(|&i| (i as usize) < mesh.vertices.len()));
        for target in &mesh.morph_targets {
            assert_eq!(target.position_deltas.len(), mesh.vertices.len());
        }
        for seq in &mesh.morph_sequences {
            assert!(seq.start_frame + seq.num_frames <= mesh.morph_targets.len() as u32 + 1);
        }
        if signed_volume_gltf(&mesh) > 0.0 {
            outward += 1;
            // Smooth normals agree with the face winding in glTF space.
            let g = |v: [f32; 3]| [v[0], v[2], v[1]];
            let (mut agree, mut total) = (0usize, 0usize);
            for t in mesh.indices.chunks_exact(3) {
                let [a, b, c] = [t[0], t[1], t[2]].map(|i| g(mesh.vertices[i as usize].position));
                let (u, w) = (
                    [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                    [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
                );
                let face = [
                    u[1] * w[2] - u[2] * w[1],
                    u[2] * w[0] - u[0] * w[2],
                    u[0] * w[1] - u[1] * w[0],
                ];
                let n = g(mesh.vertices[t[0] as usize].normal);
                total += 1;
                if face[0] * n[0] + face[1] * n[1] + face[2] * n[2] > 0.0 {
                    agree += 1;
                }
            }
            assert!(
                agree * 4 >= total * 3,
                "{}: {agree}/{total} normals agree",
                export.object_name
            );
        }
    }
    // Open meshes (muzzle flashes, sprites) can go either way; solid weapons
    // and pickups dominate.
    assert!(
        outward * 4 >= exports.len() * 3,
        "only {outward} of {} wind outward",
        exports.len()
    );
}
