//! Real cooked UE4/UE5 assets (UAssetAPI's MIT test set): CodeVein (UE4.18)
//! and Clay (UE5.1, unversioned + .usmap).

use std::path::PathBuf;
use std::sync::Mutex;
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue45::props::{skip_object_guid, Ctx};
use unrealizer_core::assets::ue45::usmap::set_default_path;
use unrealizer_core::binary::BinaryReader;
use unrealizer_core::package::ue_version::{set_default, ue};
use unrealizer_core::package::Package;

static LOCK: Mutex<()> = Mutex::new(());

fn asset(rel: &str) -> PathBuf {
    unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel).unwrap_or_default()
}

fn props_of(rel: &str, class: &str) -> Option<String> {
    let p = asset(rel);
    if !p.is_file() {
        return None;
    }
    let (pkg, data) = Package::open(&p).unwrap();
    let ctx = Ctx::new(&pkg).unwrap();
    let e = pkg
        .exports
        .iter()
        .find(|e| export_class_name(&pkg, e) == class)
        .unwrap();
    let mut r = BinaryReader::new(&data);
    r.seek(e.serial_offset as u64);
    let props = ctx.read_object_props(&mut r, class).unwrap();
    skip_object_guid(&mut r).unwrap();
    Some(format!(
        "{props:?} @ {}/{}",
        r.position() - e.serial_offset as u64,
        e.serial_size
    ))
}

#[test]
fn ue418_skeletal_mesh_properties() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(4, 18)));
    if let Some(s) = props_of(
        "ue4/cooked/CodeVein/SK_Inner_Female1.uasset",
        "SkeletalMesh",
    ) {
        println!("{s}");
        assert!(s.contains("Skeleton"), "{s}");
    }
}

#[test]
fn ue51_unversioned_static_mesh_properties() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(5, 1)));
    set_default_path(asset("ue5/cooked/Clay/Clay.usmap"));
    if let Some(s) = props_of("ue5/cooked/Clay/Sphere.uasset", "StaticMesh") {
        println!("{s}");
        assert!(s.contains("StaticMaterials"), "{s}");
    }
}

#[test]
fn dump_clay_sphere_head() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(5, 1)));
    let p = asset("ue5/cooked/Clay/Sphere.uasset");
    if !p.is_file() {
        return;
    }
    let (pkg, data) = Package::open(&p).unwrap();
    let e = &pkg.exports[2];
    let s = e.serial_offset as usize;
    println!("{:02x?}", &data[s..s + 48]);
    let m = unrealizer_core::assets::ue45::usmap::Usmap::open(&asset("ue5/cooked/Clay/Clay.usmap"))
        .unwrap();
    for st in m.chain("StaticMesh") {
        let mut ps: Vec<_> = st
            .properties
            .iter()
            .map(|(i, p)| (*i, p.name.clone(), p.ty.name().to_string()))
            .collect();
        ps.sort();
        println!("{} count={} {:?}", st.name, st.property_count, ps);
    }
}

#[test]
fn ue51_static_meshes_to_ir() {
    use unrealizer_core::assets::ue45::static_mesh::read_static_mesh;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(5, 1)));
    set_default_path(asset("ue5/cooked/Clay/Clay.usmap"));
    for name in ["Sphere", "S_1_Unit_Plane", "SM_SkySphere"] {
        let p = asset(&format!("ue5/cooked/Clay/{name}.uasset"));
        if !p.is_file() {
            return;
        }
        let (pkg, data) = Package::open(&p).unwrap();
        let e = pkg
            .exports
            .iter()
            .find(|e| export_class_name(&pkg, e) == "StaticMesh")
            .unwrap();
        let m = read_static_mesh(&pkg, e, &data, None).unwrap();
        let max = m
            .vertices
            .iter()
            .fold(0f32, |a, v| a.max(v.position[0].abs()));
        println!(
            "{name}: {} verts, {} indices, sections {:?}, |x|max {max}, n0 {:?} uv0 {:?}",
            m.vertices.len(),
            m.indices.len(),
            m.sections,
            m.vertices[0].normal,
            m.vertices[0].uv
        );
        assert!(!m.vertices.is_empty() && m.indices.len() % 3 == 0);
        assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
        for v in &m.vertices {
            let l = v.normal.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((l - 1.0).abs() < 0.05, "normal {:?}", v.normal);
        }
        if name == "Sphere" {
            // A sphere's normals point away from its centre.
            let c = m.vertices.iter().fold([0f32; 3], |a, v| {
                [
                    a[0] + v.position[0],
                    a[1] + v.position[1],
                    a[2] + v.position[2],
                ]
            });
            let c = c.map(|x| x / m.vertices.len() as f32);
            for v in &m.vertices {
                let d = [
                    v.position[0] - c[0],
                    v.position[1] - c[1],
                    v.position[2] - c[2],
                ];
                let l = d.iter().map(|x| x * x).sum::<f32>().sqrt();
                let dot = (d[0] * v.normal[0] + d[1] * v.normal[1] + d[2] * v.normal[2]) / l;
                assert!(dot > 0.95, "normal {:?} at {:?}", v.normal, v.position);
            }
        }
    }
}

#[test]
fn ue418_skeletal_mesh_to_ir() {
    use unrealizer_core::assets::ue45::skeletal_mesh::read_skeletal_mesh;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(4, 18)));
    let p = asset("ue4/cooked/CodeVein/SK_Inner_Female1.uasset");
    if !p.is_file() {
        return;
    }
    let (pkg, data) = Package::open(&p).unwrap();
    let e = pkg
        .exports
        .iter()
        .find(|e| export_class_name(&pkg, e) == "SkeletalMesh")
        .unwrap();
    let m = read_skeletal_mesh(&pkg, e, &data, None).unwrap();
    println!(
        "{} bones (root {}), {} verts, {} indices, {} sections, {} slots",
        m.skeleton.bones.len(),
        m.skeleton.bones[0].name,
        m.vertices.len(),
        m.indices.len(),
        m.sections.len(),
        m.materials.len()
    );
    assert!(m.skeleton.bones.len() > 10);
    assert!(m.indices.iter().all(|&i| (i as usize) < m.vertices.len()));
    let weighted = m
        .vertices
        .iter()
        .filter(|v| !v.influences.is_empty())
        .count();
    assert_eq!(weighted, m.vertices.len());
    for v in &m.vertices {
        let s: f32 = v.influences.iter().map(|i| i.weight).sum();
        assert!((s - 1.0).abs() < 0.01);
        let l = v.normal.iter().map(|c| c * c).sum::<f32>().sqrt();
        assert!((l - 1.0).abs() < 0.05, "normal {:?}", v.normal);
    }
}

#[test]
fn ue51_textures_to_ir() {
    use unrealizer_core::assets::ue45::texture::read_texture;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(5, 1)));
    set_default_path(asset("ue5/cooked/Clay/Clay.usmap"));
    for name in ["T_Default_Material_Grid_M", "T_Sky_Blue"] {
        let p = asset(&format!("ue5/cooked/Clay/{name}.uasset"));
        if !p.is_file() {
            return;
        }
        let (pkg, data) = Package::open(&p).unwrap();
        let e = pkg
            .exports
            .iter()
            .find(|e| export_class_name(&pkg, e) == "Texture2D")
            .unwrap();
        let t = read_texture(&pkg, e, &data, None).unwrap();
        println!(
            "{name}: {} mips, top {}x{}",
            t.mips.len(),
            t.mips[0].width,
            t.mips[0].height
        );
        assert!(t.mips[0].width >= 64);
    }
}

#[test]
fn ue4_map_static_mesh_placements() {
    use unrealizer_core::assets::ue45::level::read_level;
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_default(Some(ue(4, 22)));
    let p = asset("ue4/cooked/Bloodstained/m01SIP_000_BG.umap");
    if !p.is_file() {
        return;
    }
    let (pkg, data) = Package::open(&p).unwrap();
    println!(
        "ue4 {} ue5 {} unversioned {}",
        pkg.header.file_version_ue4, pkg.header.file_version_ue5, pkg.header.unversioned
    );
    let l = read_level(&pkg, &data).unwrap();
    println!("{} placed, {} skipped", l.placements.len(), l.skipped.len());
    for s in l.skipped.iter().take(5) {
        println!("  skip {s}");
    }
    for pl in l.placements.iter().take(5) {
        println!(
            "  {} {} {:?} {:?} {:?}",
            pl.actor.name,
            pl.mesh_package,
            pl.actor.location,
            pl.actor.rotation,
            pl.actor.draw_scale3d
        );
    }
    assert!(l.placements.len() > 100);
}
