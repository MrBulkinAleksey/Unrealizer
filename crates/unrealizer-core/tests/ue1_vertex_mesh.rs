//! End-to-end test for the UE1 vertex mesh (`.3d`) reader, using the real
//! Naliskel and Marine model files from `test-assets/ue1/`. These are shipped
//! UT99 assets, so this exercises the reader against real bytes rather than a
//! synthetic fixture.

use unrealizer_core::assets::ue1;
use unrealizer_core::export::gltf;
use unrealizer_core::ir::IrCharacter;

fn asset(name: &str) -> Option<Vec<u8>> {
    let path = unrealizer_core::test_support::test_asset(
        env!("CARGO_MANIFEST_DIR"),
        &format!("ue1/{name}"),
    )?;
    Some(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display())))
}

fn read_pair(name: &str) -> Option<unrealizer_core::Result<unrealizer_core::ir::IrSkeletalMesh>> {
    let data = asset(&format!("{name}_d.3d"))?;
    let anim = asset(&format!("{name}_a.3d"))?;
    Some(ue1::read_vertex_mesh(&data, &anim))
}

#[test]
fn reads_naliskel_vertex_mesh() {
    // Naliskel_d.3d: 194 triangles, 248 base vertices.
    // Naliskel_a.3d: 3 frames, 992 bytes each (248 verts * 4 bytes).
    let Some(res) = read_pair("Naliskel") else {
        return;
    };
    let mesh = res.expect("read Naliskel vertex mesh");

    assert_eq!(mesh.vertices.len(), 194 * 3);
    assert_eq!(mesh.indices.len(), 194 * 3);
    // One morph target per animation frame beyond the base pose.
    assert_eq!(mesh.morph_targets.len(), 2);
    assert!(mesh.sections.len() > 1, "mesh has multiple material slots");
    assert_eq!(mesh.skeleton.bone_count(), 1);

    // Positions decode to finite mesh-unit coordinates; the model is not
    // degenerate (many distinct positions).
    let distinct: std::collections::HashSet<[i32; 3]> = mesh
        .vertices
        .iter()
        .map(|v| {
            [
                (v.position[0] * 8.0).round() as i32,
                (v.position[1] * 8.0).round() as i32,
                (v.position[2] * 4.0).round() as i32,
            ]
        })
        .collect();
    assert!(distinct.len() > 100);

    // Every render vertex is rigid-skinned to the single root bone.
    for v in &mesh.vertices {
        assert_eq!(v.influences.len(), 1);
        assert_eq!(v.influences[0].bone, 0);
        assert!((v.influences[0].weight - 1.0).abs() < 1e-6);
    }

    // Morph deltas are aligned with the render-vertex count and are non-zero
    // for at least one vertex (the animation actually moves the mesh).
    for target in &mesh.morph_targets {
        assert_eq!(target.position_deltas.len(), mesh.vertices.len());
    }
    assert!(
        mesh.morph_targets
            .iter()
            .any(|t| t.position_deltas.iter().any(|d| *d != [0.0; 3])),
        "animation frames produce non-zero position deltas"
    );
}

#[test]
fn reads_marine_vertex_mesh() {
    // Marine_d.3d: 826 triangles, 880 base vertices.
    let Some(res) = read_pair("Marine") else {
        return;
    };
    let mesh = res.expect("read Marine vertex mesh");

    assert_eq!(mesh.vertices.len(), 826 * 3);
    assert_eq!(mesh.indices.len(), 826 * 3);
    // Marine_a.3d: 284 frames, 3520 bytes each (880 verts * 4 bytes), so 283
    // morph targets beyond the base pose.
    assert_eq!(mesh.morph_targets.len(), 283);
    assert!(mesh.sections.len() > 1);
}

#[test]
fn exports_vertex_mesh_to_gltf_with_morph_targets() {
    let Some(res) = read_pair("Naliskel") else {
        return;
    };
    let mesh = res.expect("read Naliskel vertex mesh");

    let mut character = IrCharacter::new(mesh.name.clone());
    character.skeleton = mesh.skeleton.clone();
    character.mesh = mesh;
    character.sync_mesh_skeleton();

    let doc = gltf::export_character(&character, "character.bin").expect("export glTF");
    assert_eq!(doc.stats.vertex_count, 194 * 3);
    assert_eq!(doc.stats.index_count, 194 * 3);
    assert_eq!(doc.stats.bone_count, 1);
    assert!(!doc.bin.is_empty());

    let json: serde_json::Value = serde_json::from_str(&doc.json).expect("valid JSON");
    let primitives = json["meshes"][0]["primitives"].as_array().unwrap();
    // Morph targets are attached to every section primitive.
    for primitive in primitives {
        let targets = primitive["targets"]
            .as_array()
            .expect("primitive has morph targets");
        assert_eq!(targets.len(), 2);
        assert!(targets[0]["POSITION"].is_u64());
    }
}

/// Builds a minimal Ion Storm stride-8 vertex mesh entirely in memory: one
/// triangle (3 base vertices) and a 2-frame animation where each vertex is an
/// int16 triple scaled by 1/256. The shipped UT99 fixtures are Unreal-format
/// (stride-4, 11/11/10 packed), so this synthetic pair covers the int16 decode
/// branch that real assets can't exercise here.
fn build_stride8_fixture() -> (Vec<u8>, Vec<u8>) {
    use unrealizer_core::binary::BinaryWriter;

    let mut data = BinaryWriter::new();
    data.write_u16(1); // poly_count
    data.write_u16(3); // vertex_count
    for _ in 0..44 {
        data.write_u8(0); // legacy/unused header fields
    }
    // One polygon: indices 0,1,2 with full-bright byte UVs.
    data.write_u16(0);
    data.write_u16(1);
    data.write_u16(2);
    data.write_u8(0); // poly_flags
    data.write_u8(0); // unused
    for _ in 0..6 {
        data.write_u8(255); // uv[3][2]
    }
    data.write_u8(0); // texture_index
    data.write_u8(0); // unused

    let mut anim = BinaryWriter::new();
    anim.write_u16(2); // frame_count
    anim.write_u16(24); // frame_size = 3 verts * 8 bytes

    // Frame 0 (base pose): (1, 2, 4), (-1, 0, -4), (0, -2, 0) in int16/256.
    let frame0 = [[256i16, 512, 1024], [-256, 0, -1024], [0, -512, 0]];
    // Frame 1 (morph target): vertex 0 and 2 move +1 unit in X.
    let frame1 = [[512i16, 512, 1024], [-256, 0, -1024], [256, -512, 0]];
    for frame in [&frame0, &frame1] {
        for v in frame {
            anim.write_i16(v[0]);
            anim.write_i16(v[1]);
            anim.write_i16(v[2]);
            anim.write_i16(0); // stride-8 padding word
        }
    }

    (data.into_bytes(), anim.into_bytes())
}

#[test]
fn reads_ion_storm_stride8_animation() {
    let (data, anim) = build_stride8_fixture();
    let mesh = ue1::read_vertex_mesh(&data, &anim).expect("read stride-8 vertex mesh");

    // One render vertex per polygon corner, emitted in base-vertex order 0,1,2.
    assert_eq!(mesh.vertices.len(), 3);
    assert_eq!(mesh.indices.len(), 3);
    // Two frames -> one morph target beyond the base pose.
    assert_eq!(mesh.morph_targets.len(), 1);

    // Base positions are int16 / 256, not 11/11/10 packed.
    let expected = [[1.0, 2.0, 4.0], [-1.0, 0.0, -4.0], [0.0, -2.0, 0.0]];
    for (v, exp) in mesh.vertices.iter().zip(expected) {
        for k in 0..3 {
            assert!(
                (v.position[k] - exp[k]).abs() < 1e-5,
                "vertex position {k}: {} != {}",
                v.position[k],
                exp[k]
            );
        }
    }

    // The morph target holds frame1 - frame0 deltas in base-vertex order:
    // vertex 0 and 2 moved +1 in X, vertex 1 is unchanged.
    let target = &mesh.morph_targets[0];
    assert_eq!(target.position_deltas.len(), 3);
    assert!((target.position_deltas[0][0] - 1.0).abs() < 1e-5);
    assert!((target.position_deltas[0][1]).abs() < 1e-5);
    assert!((target.position_deltas[0][2]).abs() < 1e-5);
    assert!(target.position_deltas[1].iter().all(|d| d.abs() < 1e-5));
    assert!((target.position_deltas[2][0] - 1.0).abs() < 1e-5);
    assert!((target.position_deltas[2][1]).abs() < 1e-5);
    assert!((target.position_deltas[2][2]).abs() < 1e-5);
}
