//! `build-map`: turn a map project (brushes, meshes and pieces from any
//! game, player starts, pickups, lights) into an UnrealEd `.t3d` for UT99 or
//! UT2004 plus a glTF scene.

use std::path::Path;

use anyhow::{bail, Context};
use unrealizer_core::mapbuild::pieces::export_gltf;
use unrealizer_core::mapbuild::{t3d, ItemKind, MapProject, PieceCache, TargetGame};

pub fn run(
    project_path: Option<&Path>,
    starter: Option<&str>,
    game: Option<&str>,
    output: &Path,
    json: bool,
) -> anyhow::Result<()> {
    let game = match game.map(str::to_ascii_lowercase).as_deref() {
        None => None,
        Some("ut99" | "ut" | "ue1") => Some(TargetGame::Ut99),
        Some("ut2004" | "ut2k4" | "ue2") => Some(TargetGame::Ut2004),
        Some(other) => bail!(
            "--game {other} is not a map target yet; use ut99 or ut2004 (UT3/UT4/UE5 get the glTF scene)"
        ),
    };
    let mut project = match (project_path, starter) {
        (Some(path), _) => {
            let text = super::read_json_text(
                path,
                "map project",
                "Pass a <Map>.map.json, or start a new map with `--starter DM-X`; to convert an existing map, use `unrealizer convert <Map> --to gltf`.",
            )?;
            let mut p = MapProject::from_json(&text)?;
            // Package paths are relative to the project file.
            let dir = path.parent().unwrap_or(Path::new("."));
            for item in &mut p.items {
                if let ItemKind::Mesh { package, .. } = &mut item.kind {
                    if package.is_relative() {
                        *package = dir.join(&*package);
                    }
                }
            }
            p
        }
        (None, Some(name)) => MapProject::starter(name, game.unwrap_or_default()),
        (None, None) => bail!("give a map project JSON, or --starter <MapName>"),
    };
    if let Some(g) = game {
        project.game = g;
    }
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;

    let mut cache = PieceCache::default();
    let t3d_out = t3d::write(&project, &mut cache);
    let t3d_name = format!("{}.t3d", project.name);
    std::fs::write(output.join(&t3d_name), &t3d_out.text)?;
    if starter.is_some() {
        std::fs::write(
            output.join(format!("{}.map.json", project.name)),
            project.to_json(),
        )?;
    }
    let gltf_dir = output.join("gltf");
    // Both writers load the same pieces, so the T3D warnings cover the glTF's.
    let (gltf_path, _) =
        export_gltf(&project, &mut cache, &gltf_dir).context("failed to write the glTF scene")?;
    let warnings = t3d_out.warnings.clone();
    let steps = t3d::how_to_play(&project, &t3d_name);

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "map": project.name,
                "game": project.game.label(),
                "t3d": output.join(&t3d_name).display().to_string(),
                "gltf": gltf_path.display().to_string(),
                "brushes": t3d_out.brushes,
                "actors": t3d_out.actors,
                "warnings": warnings,
                "next_steps": steps.lines().collect::<Vec<_>>(),
            }))?
        );
    } else {
        println!(
            "unrealizer build-map: {} for {}",
            project.name,
            project.game.label()
        );
        println!(
            "  {}: {} brushes, {} actors",
            t3d_name, t3d_out.brushes, t3d_out.actors
        );
        println!("  glTF scene: {}", gltf_path.display());
        for w in &warnings {
            println!("  ! {w}");
        }
        println!("\nTo play it:\n{steps}");
    }
    Ok(())
}
