//! `mix` for weapon recipes (see docs/weapon-mixer.md), and `weapon-info`.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context};
use unrealizer_core::mixer::weapon::{
    analyze, load_projectile, load_weapon, mix_weapon, write_weapon_folder, WeaponRecipe,
    WeaponSourceRef, WeaponView,
};

/// Build a weapon recipe whose package paths are already resolved.
pub fn run(
    recipe: WeaponRecipe,
    output: &Path,
    install: Option<&Path>,
    json: bool,
) -> anyhow::Result<()> {
    if install.is_some() {
        bail!("installing weapons into a game is not supported yet; drop --install");
    }
    let mut sources = HashMap::new();
    for (id, src) in &recipe.sources {
        let w = load_weapon(id, src).with_context(|| {
            format!(
                "failed to load weapon `{id}` from {}",
                src.package.display()
            )
        })?;
        sources.insert(id.clone(), w);
    }
    let mut projectiles = HashMap::new();
    for (id, p) in &recipe.projectiles {
        let loaded = load_projectile(id, p).with_context(|| {
            format!(
                "failed to load projectile `{id}` from {}",
                p.package.display()
            )
        })?;
        projectiles.insert(id.clone(), loaded);
    }
    let weapon = mix_weapon(&recipe, &sources, &projectiles).context("weapon mix failed")?;
    let files = write_weapon_folder(output, &recipe, &weapon, &projectiles)
        .with_context(|| format!("failed to write {}", output.display()))?;

    let mesh = &weapon.closure.character.mesh;
    if json {
        let out = serde_json::json!({
            "name": weapon.name,
            "kind": "weapon",
            "output": output.display().to_string(),
            "vertices": mesh.vertices.len(),
            "triangles": mesh.indices.len() / 3,
            "parts": weapon.parts,
            "sockets": weapon.sockets,
            "fire_modes": weapon.fire_modes,
            "files": files,
            "report": weapon.closure.report,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("unrealizer mix (weapon): {}", weapon.name);
        println!("  output: {}", output.display());
        println!(
            "  {} vertices, {} triangles, {} material slot(s), {} file(s)",
            mesh.vertices.len(),
            mesh.indices.len() / 3,
            mesh.materials.len(),
            files.len()
        );
        for (part, source) in &weapon.parts {
            println!("  {:<9} {source}", part.label());
        }
        for m in &weapon.fire_modes {
            let what = m
                .projectile_class
                .clone()
                .or_else(|| m.instant_hit.then(|| "instant hit".to_string()))
                .unwrap_or_else(|| "-".into());
            let props: Vec<String> = m
                .properties
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect();
            println!("  fire {}: {what} {}", m.mode, props.join(" "));
        }
        for d in &weapon.closure.report.decisions {
            println!("  [{:?}] {}", d.severity, d.message);
        }
    }
    Ok(())
}

/// `weapon-info`: how the mixer splits one weapon, and its fire modes.
pub fn info(
    package: &Path,
    asset: Option<&str>,
    class: Option<&str>,
    view: WeaponView,
    json: bool,
) -> anyhow::Result<()> {
    let r = WeaponSourceRef {
        package: package.to_path_buf(),
        asset: asset.map(String::from),
        class: class.map(String::from),
        view,
        ..Default::default()
    };
    let w = load_weapon("weapon", &r)
        .with_context(|| format!("failed to load a weapon from {}", package.display()))?;
    let a = analyze(&w.closure, &r);
    if json {
        let out = serde_json::json!({ "analysis": a, "class": w.class_info });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
        return Ok(());
    }
    println!("{}", a.name);
    println!(
        "  forward {}  up {}  length {:.2}  {}",
        a.frame.forward.label(),
        a.frame.up.label(),
        a.frame.length(),
        if a.vertex_animated {
            "vertex-animated"
        } else {
            "skinned"
        }
    );
    println!(
        "  muzzle {:?} ({})",
        a.muzzle.map(|v| (v * 100.0).round() / 100.0),
        a.muzzle_from
    );
    for (part, tris) in &a.part_triangles {
        println!("  {:<9} {tris} triangles", part.label());
    }
    if let Some(info) = &w.class_info {
        println!("  class {}", info.class);
        for m in &info.fire_modes {
            println!(
                "  fire {}: {}",
                m.mode,
                m.projectile_class
                    .clone()
                    .unwrap_or_else(|| "instant hit".into())
            );
        }
    }
    Ok(())
}
