//! `mix`: build a character from parts of others (recipe JSON) and write it as
//! glTF, optionally installing it into a game or UE5 project. Weapon recipes
//! go to [`super::mix_weapon`].

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context};
use unrealizer_core::export::encode_texture_png;
use unrealizer_core::export::gltf::{closure_texture_files, export_closure};
use unrealizer_core::games::{
    apply_install, default_steam_roots, detect_installs, identify, plan_character_install,
    sanitize_name, ut2004, Game, GameInstall,
};
use unrealizer_core::mixer::{load_source, mix, MixRecipe};
use unrealizer_core::recipe_file::{resolve_paths, RecipeFile, RecipeKind};

pub fn run(
    recipe_path: &Path,
    output: &Path,
    install: Option<&Path>,
    game_dirs: &[PathBuf],
    overwrite: bool,
    compile: bool,
    json: bool,
) -> anyhow::Result<()> {
    let text = super::read_json_text(
        recipe_path,
        "mixer recipe",
        "Pass a recipe like the ones in docs/recipes/examples; to convert a package itself, run `unrealizer scan` on it.",
    )?;
    let mut file = RecipeFile::parse(&text)
        .with_context(|| format!("invalid recipe {}", recipe_path.display()))?;

    // `ut2004:...` paths resolve against detected installs; other relative
    // paths are relative to the recipe file.
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_default();
    let installs = detect_installs(&default_steam_roots(&home), game_dirs);
    let recipe_dir = recipe_path.parent().unwrap_or(Path::new("."));
    resolve_paths(&mut file, recipe_dir, &installs)?;
    if file.kind == RecipeKind::Weapon {
        let recipe = file
            .weapon()
            .with_context(|| format!("invalid weapon recipe {}", recipe_path.display()))?;
        return super::mix_weapon::run(recipe, output, install, overwrite, compile, json);
    }
    let recipe = file
        .character()
        .with_context(|| format!("invalid recipe {}", recipe_path.display()))?;

    let mut closures = HashMap::new();
    for (id, src) in &recipe.sources {
        let closure = load_source(id, src).with_context(|| {
            format!(
                "failed to load source `{id}` from {}",
                src.package.display()
            )
        })?;
        closures.insert(id.clone(), closure);
    }
    let mixed = mix(&recipe, &closures).context("mix failed")?;

    let name = sanitize_name(&recipe.name);
    let bin_name = format!("{name}.bin");
    let doc = export_closure(&mixed, &bin_name, "textures").context("failed to build glTF")?;
    let mut payloads: HashMap<PathBuf, Vec<u8>> = HashMap::new();
    payloads.insert(PathBuf::from(format!("{name}.gltf")), doc.json.into_bytes());
    payloads.insert(PathBuf::from(&bin_name), doc.bin);
    for (file, tex) in closure_texture_files(&mixed) {
        let png = encode_texture_png(tex).context("failed to encode texture PNG")?;
        payloads.insert(Path::new("textures").join(file), png);
    }

    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    for (rel, bytes) in &payloads {
        let dest = output.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes)
            .with_context(|| format!("failed to write {}", dest.display()))?;
    }
    let report_path = output.join("mix-report.json");
    serde_json::to_writer_pretty(
        std::fs::File::create(&report_path)?,
        &serde_json::json!({ "recipe": recipe, "report": mixed.report }),
    )?;

    let mut installed = Vec::new();
    let mut plan_json = serde_json::Value::Null;
    let mut build_steps: Vec<String> = Vec::new();
    let mut compile_json = serde_json::Value::Null;
    if let Some(root) = install {
        let Some(game) = identify(root) else {
            bail!(
                "{} is not a recognized game install or UE5 project",
                root.display()
            );
        };
        let inst = GameInstall {
            game,
            root: root.to_path_buf(),
        };
        let plan = plan_character_install(&inst, &name);
        plan_json = serde_json::to_value(&plan)?;
        let install_payloads: HashMap<PathBuf, Vec<u8>> = match game {
            Game::Ut2004 => {
                let anim = base_animation_link(&recipe, &closures)?;
                let stock = ut2004::stock_content(
                    root,
                    source_mesh(&recipe, &recipe.base).as_deref(),
                    face_mesh(&recipe).as_deref(),
                );
                ut2004::character_files(&mixed, &name, anim.as_ref(), &stock)
                    .context("failed to build UT2004 files")?
            }
            Game::Ue5Project => payloads
                .iter()
                .map(|(rel, b)| (plan.content_dir.join(rel), b.clone()))
                .collect(),
            _ => HashMap::new(),
        };
        installed = apply_install(&plan, &install_payloads, overwrite)
            .with_context(|| format!("install into {} failed", root.display()))?;
        build_steps = plan.build_steps.clone();
        if compile && game == Game::Ut2004 {
            let outcome = ut2004::compile_package(&inst, &name)
                .with_context(|| format!("ucc make failed in {}", root.display()))?;
            if !outcome.success {
                bail!("ucc make failed:\n{}", outcome.log);
            }
            compile_json = serde_json::json!({
                "output": outcome.output.display().to_string(),
                "patched_meshes": outcome.patched_meshes,
            });
            build_steps.clear();
        }
    }

    if json {
        let out = serde_json::json!({
            "name": name,
            "output": output.display().to_string(),
            "vertices": doc.stats.vertex_count,
            "bones": doc.stats.bone_count,
            "animations": doc.stats.animation_count,
            "materials": mixed.materials.len(),
            "install_plan": plan_json,
            "installed": installed,
            "compiled": compile_json,
            "build_steps": build_steps,
            "report": mixed.report,
        });
        serde_json::to_writer_pretty(std::io::stdout(), &out)?;
        std::io::stdout().write_all(b"\n")?;
    } else {
        println!("unrealizer mix: {name}");
        println!("  output: {}", output.display());
        println!(
            "  {} vertices, {} bones, {} animation(s), {} material slot(s)",
            doc.stats.vertex_count,
            doc.stats.bone_count,
            doc.stats.animation_count,
            mixed.materials.len()
        );
        for d in &mixed.report.decisions {
            println!("  [{:?}] {}", d.severity, d.message);
        }
        for p in &mixed.report.preserved {
            println!("  [preserved] {p}");
        }
        for path in &installed {
            println!("  installed: {}", path.display());
        }
        for (i, step) in build_steps.iter().enumerate() {
            println!("  next {}: {step}", i + 1);
        }
    }
    Ok(())
}

/// `<Package>.<Mesh>` of the character whose head the mix wears (the last
/// pick of the head, else the base), to borrow its menu portrait.
fn face_mesh(recipe: &MixRecipe) -> Option<String> {
    let id = recipe
        .parts
        .iter()
        .rev()
        .find(|p| {
            p.regions
                .contains(&unrealizer_core::mixer::BodyRegion::Head)
        })
        .map_or(&recipe.base, |p| &p.source);
    source_mesh(recipe, id)
}

/// `<Package>.<Mesh>` of recipe source `id`.
fn source_mesh(recipe: &MixRecipe, id: &str) -> Option<String> {
    let src = recipe.sources.get(id)?;
    let package = src.package.file_stem()?.to_str()?;
    Some(format!("{package}.{}", src.asset.as_ref()?))
}

/// The base character's animation set, for UT2004 to link the new mesh to.
fn base_animation_link(
    recipe: &MixRecipe,
    closures: &HashMap<String, unrealizer_core::ir::closure::CharacterClosure>,
) -> anyhow::Result<Option<ut2004::AnimationLink>> {
    use unrealizer_core::package::{EngineGeneration, Package};
    let (Some(src), Some(base)) = (recipe.sources.get(&recipe.base), closures.get(&recipe.base))
    else {
        return Ok(None);
    };
    let (pkg, data) = Package::open(&src.package)?;
    if pkg.header.generation != EngineGeneration::Ue2 {
        return Ok(None);
    }
    let mesh = src
        .asset
        .clone()
        .unwrap_or_else(|| base.character.name.clone());
    let animation = unrealizer_core::assets::ue2::mesh_animation_name(&pkg, &data, &mesh)?;
    let package = src
        .package
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    Ok(animation.map(|animation| ut2004::AnimationLink { package, animation }))
}
