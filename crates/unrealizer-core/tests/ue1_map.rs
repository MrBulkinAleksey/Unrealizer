//! UE1 map conversion against a real shipped UT99 level:
//! `test-assets/ue1/UT-Logo-Map.unr` (v68, one room, 19 actors).

use unrealizer_core::assets::level::read_level;
use unrealizer_core::convert::map::{load_map, PackageSearch};
use unrealizer_core::export::gltf::export_level;
use unrealizer_core::package::Package;

fn logo_map() -> Option<(Package, Vec<u8>)> {
    let path = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        "ue1/UT-Logo-Map.unr",
    )?;
    let data = std::fs::read(&path).expect("read UT-Logo-Map.unr");
    let pkg = Package::parse(&data).expect("parse");
    Some((pkg, data))
}

#[test]
fn reads_level_bsp_and_actors() {
    let Some((pkg, data)) = logo_map() else {
        return;
    };
    let level = read_level(&pkg, &data).expect("read level");
    assert_eq!(level.bsp.len(), 15);
    assert_eq!(level.actors.len(), 19);
    let starts: Vec<_> = level
        .actors
        .iter()
        .filter(|a| a.class == "PlayerStart")
        .collect();
    assert_eq!(starts.len(), 3);
    assert_eq!(starts[1].rotation, [0, -16040, 0]);
    // The room spans x 128..1152; every BSP polygon lies inside it.
    for poly in &level.bsp {
        for v in &poly.vertices {
            assert!((128.0..=1152.0).contains(&v[0]), "{v:?}");
        }
    }
}

#[test]
fn bsp_triangles_face_along_surface_normals_in_gltf() {
    let Some((pkg, data)) = logo_map() else {
        return;
    };
    let mut search = PackageSearch::new(Vec::new());
    let map = load_map("UT-Logo-Map", &pkg, &data, &mut search).expect("load map");
    let mesh = &map.world;
    assert_eq!(mesh.indices.len() / 3, 37);
    let g = |v: [f32; 3]| [v[0], v[2], v[1]];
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
        assert!(face[0] * n[0] + face[1] * n[1] + face[2] * n[2] > 0.0);
    }
    // The four surface textures live in packages not on the search path.
    assert_eq!(map.texture_status.len(), 4);
    assert!(map.texture_status.iter().all(|(_, ok)| !ok));
}

#[test]
fn exports_level_scene_with_actor_nodes() {
    let Some((pkg, data)) = logo_map() else {
        return;
    };
    let mut search = PackageSearch::new(Vec::new());
    let map = load_map("UT-Logo-Map", &pkg, &data, &mut search).unwrap();
    let doc = export_level(
        "UT-Logo-Map",
        std::slice::from_ref(&map.world),
        &map.placed_meshes,
        &map.actors,
        &map.materials,
        &map.textures,
        &[],
        "map.bin",
        "textures",
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&doc.json).unwrap();
    let root = &json["nodes"][0];
    assert_eq!(root["name"], "UT-Logo-Map");
    // One BSP node + one node per actor.
    assert_eq!(root["children"].as_array().unwrap().len(), 1 + 19);
    let start = json["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["name"] == "PlayerStart0")
        .unwrap();
    assert_eq!(start["extras"]["class"], "PlayerStart");
    let t = start["translation"].as_array().unwrap();
    // Unreal (183.1, -987.3, 34.0) cm -> glTF (x, z, y) m.
    assert!((t[0].as_f64().unwrap() - 1.831).abs() < 1e-3);
    assert!((t[1].as_f64().unwrap() - 0.340).abs() < 1e-3);
    assert!((t[2].as_f64().unwrap() + 9.873).abs() < 1e-3);
}

/// Pickups take their mesh from class defaults; the defaults list sits at
/// the end of the class export and must be found by a validated back-scan.
#[test]
fn reads_ue1_class_defaults_with_mesh() {
    let Some(path) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "ue1/UPak.u")
    else {
        return;
    };
    let data = std::fs::read(&path).expect("read UPak.u");
    let pkg = Package::parse(&data).expect("parse");
    let classes: Vec<_> = pkg
        .exports
        .iter()
        .filter(|e| e.class.is_null() && e.object_name != "None")
        .collect();
    let found = classes
        .iter()
        .filter(|e| unrealizer_core::assets::level::read_class_defaults(&pkg, e, &data).is_some())
        .count();
    assert_eq!(found, classes.len(), "every UPak class has a defaults list");

    let launcher = classes
        .iter()
        .find(|e| e.object_name == "GrenadeLauncher")
        .unwrap();
    let props = unrealizer_core::assets::level::read_class_defaults(&pkg, launcher, &data).unwrap();
    let mesh = props
        .iter()
        .find(|p| p.name == "Mesh")
        .and_then(|p| p.as_object())
        .unwrap();
    let unrealizer_core::package::ObjectRef::Export(i) = mesh else {
        panic!("mesh is local")
    };
    assert_eq!(
        unrealizer_core::assets::common::export_class_name(&pkg, &pkg.exports[i as usize]),
        "LodMesh"
    );
}
