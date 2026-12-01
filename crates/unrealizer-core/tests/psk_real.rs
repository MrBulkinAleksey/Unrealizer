//! PSK export of a real UT2004 character, read back with an independent
//! chunk reader: every wedge must come back at its IR position (after undoing
//! the Y mirror) with its IR skin weights, and the skeleton must survive.

use unrealizer_core::export::psk::export_psk;
use unrealizer_core::mixer::{load_source, SourceRef};

fn chunks(data: &[u8]) -> Vec<(String, usize, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 0;
    while at + 32 <= data.len() {
        let id = String::from_utf8_lossy(&data[at..at + 20])
            .trim_end_matches('\0')
            .to_string();
        let size = i32::from_le_bytes(data[at + 24..at + 28].try_into().unwrap()) as usize;
        let count = i32::from_le_bytes(data[at + 28..at + 32].try_into().unwrap()) as usize;
        out.push((id, count, data[at + 32..at + 32 + size * count].to_vec()));
        at += 32 + size * count;
    }
    assert_eq!(at, data.len(), "chunks must tile the file");
    out
}

fn f(b: &[u8], i: usize) -> f32 {
    f32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}
fn i(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

#[test]
fn merc_female_a_psk_reads_back_exactly() {
    let Some(package) =
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), "HumanFemaleA.ukx")
    else {
        return;
    };
    let src = SourceRef {
        package,
        asset: Some("MercFemaleA".into()),
        ..Default::default()
    };
    let closure = load_source("merc", &src).unwrap();
    let mesh = &closure.character.mesh;
    let psk = export_psk(mesh, &[]).unwrap();
    let c = chunks(&psk);
    let (pts, wedges, faces, bones, weights) = (&c[1], &c[2], &c[3], &c[5], &c[6]);
    assert_eq!(wedges.1, mesh.vertices.len());
    assert_eq!(faces.1, mesh.indices.len() / 3);
    assert_eq!(bones.1, mesh.skeleton.bone_count());
    assert!(pts.1 < wedges.1, "UV-seam wedges share points");

    let mut point_weights: Vec<Vec<(i32, f32)>> = vec![Vec::new(); pts.1];
    for k in 0..weights.1 {
        let w = &weights.2[k * 12..k * 12 + 12];
        point_weights[i(w, 4) as usize].push((i(w, 8), f(w, 0)));
    }
    for (n, v) in mesh.vertices.iter().enumerate() {
        let w = &wedges.2[n * 16..n * 16 + 16];
        let p = i(w, 0) as usize;
        let pos = [
            f(&pts.2, p * 12),
            -f(&pts.2, p * 12 + 4),
            f(&pts.2, p * 12 + 8),
        ];
        assert_eq!(pos, v.position, "wedge {n}");
        assert_eq!([f(w, 4), f(w, 8)], v.uv);
        let want: Vec<(i32, f32)> = v
            .influences
            .iter()
            .map(|x| (x.bone as i32, x.weight))
            .collect();
        assert_eq!(point_weights[p], want, "wedge {n} weights");
    }
    // Faces: winding swapped back gives the IR triangles.
    for t in 0..faces.1 {
        let fb = &faces.2[t * 12..t * 12 + 12];
        let w = |k: usize| u16::from_le_bytes([fb[k * 2], fb[k * 2 + 1]]) as u32;
        assert_eq!([w(1), w(0), w(2)], mesh.indices[t * 3..t * 3 + 3]);
    }
    // Bones: names and parents, root parent 0.
    for (n, b) in mesh.skeleton.bones.iter().enumerate() {
        let rec = &bones.2[n * 120..n * 120 + 120];
        let name = String::from_utf8_lossy(&rec[..64])
            .trim_end_matches('\0')
            .to_string();
        assert_eq!(name, b.name);
        assert_eq!(i(rec, 72), b.parent.max(0));
        assert_eq!(-f(rec, 96), b.bind_translation[1]);
    }
}
