//! `unrealizer batch` over a mock mod folder built from the sample packages:
//! good packages convert, a `.uz2` redirect file converts like its package,
//! and broken or foreign files are reported in plain words without stopping
//! the batch.

use std::path::{Path, PathBuf};
use std::process::Command;

use unrealizer_core::compression::uz2;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_unrealizer"))
}

fn asset(rel: &str) -> Option<PathBuf> {
    unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
}

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("unrealizer-batch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A mod folder with two good packages (one as .uz2), an empty package, a
/// truncated one, a UMOD archive and a readme saved as .utx.
fn mock_mod(root: &Path) -> Option<()> {
    let icons = asset("ue2/ServerIcons.utx")?;
    let steps = asset("ue2/PlayerFootSteps.uax")?;
    let statics_path = asset("ue2/GeneralStatic.usx")?;
    std::fs::create_dir_all(root.join("Textures")).unwrap();
    std::fs::create_dir_all(root.join("Sounds")).unwrap();
    std::fs::create_dir_all(root.join("System")).unwrap();
    std::fs::copy(icons, root.join("Textures/ServerIcons.utx")).unwrap();
    let sounds = std::fs::read(steps).unwrap();
    std::fs::write(
        root.join("Sounds/PlayerFootSteps.uax.uz2"),
        uz2::compress(&sounds),
    )
    .unwrap();
    std::fs::write(root.join("System/Empty.u"), b"").unwrap();
    let statics = std::fs::read(statics_path).unwrap();
    std::fs::write(root.join("Cut.usx"), &statics[..statics.len() / 3]).unwrap();
    let mut umod = vec![0u8; 100];
    umod.extend_from_slice(&0x9FE3_C5A3u32.to_le_bytes());
    umod.extend_from_slice(&[0u8; 16]);
    std::fs::write(root.join("MyMod.umod"), umod).unwrap();
    std::fs::write(
        root.join("Readme.utx"),
        b"Thanks for downloading my mod!\n".repeat(4),
    )
    .unwrap();
    Some(())
}

fn report(out: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(out.join("batch-report.json")).unwrap()).unwrap()
}

fn package<'a>(report: &'a serde_json::Value, path: &str) -> &'a serde_json::Value {
    report["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["path"].as_str().unwrap().replace('\\', "/") == path)
        .unwrap_or_else(|| panic!("{path} missing from report"))
}

#[test]
fn batch_converts_a_mod_folder_and_explains_bad_files() {
    let root = fresh_dir("mod");
    let src = root.join("MyMod");
    let out = root.join("out");
    if mock_mod(&src).is_none() {
        let _ = std::fs::remove_dir_all(&root);
        return;
    }

    let run = Command::new(bin())
        .args(["batch"])
        .arg(&src)
        .arg("-o")
        .arg(&out)
        .args(["--jobs", "2"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "batch failed: {stderr}");
    assert!(stderr.contains("[6/6]"), "progress missing: {stderr}");

    let r = report(&out);
    assert_eq!(r["summary"]["packages"], 6);
    assert_eq!(r["summary"]["converted"], 2);
    assert_eq!(r["summary"]["unreadable"], 4);

    let textures = package(&r, "Textures/ServerIcons.utx");
    assert_eq!(textures["status"], "converted");
    assert_eq!(textures["outputs"].as_array().unwrap().len(), 12);
    assert!(out.join("Textures/ServerIcons.utx/textures").is_dir());

    let sounds = package(&r, "Sounds/PlayerFootSteps.uax.uz2");
    assert_eq!(sounds["status"], "converted");
    let wavs = std::fs::read_dir(out.join("Sounds/PlayerFootSteps.uax.uz2/sounds"))
        .unwrap()
        .count();
    assert_eq!(wavs, 4);

    let summary = |p: &str| {
        package(&r, p)["problems"][0]["summary"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(summary("System/Empty.u").contains("empty"));
    assert!(summary("Cut.usx").contains("incomplete"));
    assert!(summary("MyMod.umod").contains("UMOD"));
    assert!(summary("Readme.utx").contains("text file"));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn batch_check_reads_without_converting() {
    let Some(alfa) = asset("ue1/AlfaFX.utx") else {
        return;
    };
    let root = fresh_dir("check");
    let out = root.join("out");
    let run = Command::new(bin())
        .args(["batch"])
        .arg(alfa)
        .arg("-o")
        .arg(&out)
        .arg("--check")
        // Keep `missing_dependencies` independent of the games installed here.
        .env("UNREALIZER_NO_GAME_SEARCH", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let r = report(&out);
    let p = package(&r, "AlfaFX.utx");
    assert_eq!(p["status"], "readable");
    assert!(p["contents"]["procedural_textures"].as_u64().unwrap() > 0);
    assert!(p["missing_dependencies"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d == "Engine"));
    // Nothing but the report is written.
    assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn info_explains_an_unreadable_file() {
    let root = fresh_dir("info");
    let path = root.join("Broken.utx");
    std::fs::write(&path, b"<?xml version=\"1.0\"?><KARMA/>").unwrap();
    let run = Command::new(bin())
        .arg("info")
        .arg(&path)
        .env("RUST_BACKTRACE", "0")
        .output()
        .unwrap();
    assert!(!run.status.success());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("XML text file"), "{stderr}");
    let _ = std::fs::remove_dir_all(&root);
}
