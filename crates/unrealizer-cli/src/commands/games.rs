//! `games`: list detected game installs and what a character install needs.

use std::io::Write;
use std::path::PathBuf;

use unrealizer_core::games::{
    default_steam_roots, detect_installs, plan_character_install, FileStatus,
};

pub fn run(paths: &[PathBuf], json: bool) -> anyhow::Result<()> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    for path in paths {
        if !path.is_dir() {
            eprintln!("{} does not exist or is not a folder.", path.display());
        } else if unrealizer_core::games::identify(path).is_none() {
            eprintln!(
                "{} is not a UT99, UT2004 or UT3 install (no game program or config found).",
                path.display()
            );
        }
    }
    let installs = detect_installs(&default_steam_roots(&home), paths);
    let plans: Vec<_> = installs
        .iter()
        .map(|i| plan_character_install(i, "MyCharacter"))
        .collect();

    if json {
        serde_json::to_writer_pretty(std::io::stdout(), &plans)?;
        std::io::stdout().write_all(b"\n")?;
        return Ok(());
    }
    if plans.is_empty() {
        println!("No game installs found. Pass install or project folders as arguments.");
    }
    for plan in &plans {
        let state = if plan.playable_after_install {
            "character install ready"
        } else if plan.is_installable() {
            "installable (editor import needed)"
        } else {
            "character install blocked"
        };
        println!(
            "{} at {}: {state}",
            plan.game.display_name(),
            plan.root.display()
        );
        for f in &plan.files {
            match &f.status {
                FileStatus::Ready => println!("  ready    {}", f.path.display()),
                FileStatus::Blocked(why) => println!("  blocked  {} ({why})", f.path.display()),
            }
        }
        for (i, step) in plan.build_steps.iter().enumerate() {
            println!("  then {}: {step}", i + 1);
        }
        for note in &plan.notes {
            println!("  note: {note}");
        }
    }
    Ok(())
}
