use std::path::PathBuf;

use clap::{Parser, Subcommand};

mod commands;

#[derive(Parser)]
#[command(
    name = "unrealizer",
    version,
    about = "Universal Unreal Engine asset conversion tool",
    long_about = "Converts characters, weapons, maps, textures and sounds from Unreal, UT99, Unreal II, UT2004, \
Unreal Championship 1-2, UT3, UT4 and UE5.\n\nNew here? Start with:  unrealizer scan <any game file or folder>"
)]
struct Cli {
    /// Emit structured JSON to stdout instead of human-oriented text.
    #[arg(long, global = true, hide = true)]
    json: bool,

    /// Engine release for cooked UE4/UE5 files saved without version info
    /// (e.g. 4.15 for UT4, 4.27, 5.1). Also UNREALIZER_UE_VERSION.
    #[arg(long = "ue", global = true, value_name = "X.Y")]
    ue_version: Option<String>,

    /// .usmap mappings for cooked UE5 (and late UE4) games whose properties
    /// are unversioned. Also UNREALIZER_USMAP.
    #[arg(long, global = true, value_name = "FILE")]
    usmap: Option<PathBuf>,

    /// Read UE4/UE5 assets from inside a game's archives: a Content/Paks
    /// folder, a game install, or one .pak/.utoc. Package arguments are then
    /// paths inside it (/Game/..., Content/..., or a unique suffix).
    #[arg(long, global = true, value_name = "DIR|PAK")]
    game: Option<PathBuf>,

    /// AES-256 key for encrypted .pak/.utoc (hex or base64). Also
    /// UNREALIZER_AES_KEY.
    #[arg(long, global = true, value_name = "KEY")]
    aes_key: Option<String>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start here: say which game a file or folder is from, what it holds, and how to convert it
    #[command(visible_alias = "what")]
    Scan {
        /// Any game file (.u, .utx, .ukx, .upk, .umod, ...) or folder (a whole install works)
        path: PathBuf,
    },
    /// What converts for each Unreal game, plus known per-game quirks
    Support {
        /// Game id (unreal, ut99, ut99ps2, ut2003, unreal2, ut2004, uc1, uc2, ut3, udk, ut4, ue5); omit for the table
        #[arg(id = "support_game", value_name = "GAME")]
        game: Option<String>,
        /// Print the page as Markdown (this is docs/games.md)
        #[arg(long)]
        markdown: bool,
    },
    /// Unpack a .umod / .ut4mod / .umd container, or UE4/UE5 .pak / .utoc
    /// archives (a file or a whole Paks folder), into a folder
    Unpack {
        container: PathBuf,
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Only list the files inside
        #[arg(long)]
        list: bool,
        /// .pak/.utoc only: keep paths containing this text
        #[arg(long)]
        filter: Option<String>,
    },
    /// Dump package header metadata
    Info { package: PathBuf },
    /// List package exports
    List { package: PathBuf },
    /// Browse a package: structured summary + per-export metadata
    Browse {
        /// Path to any .u/.ukx/.upk/.uasset/.utx package
        package: PathBuf,
        /// Export name or index to inspect in detail (optional)
        #[arg(long)]
        object: Option<String>,
    },
    /// Convert an asset to another format or engine package
    Convert {
        /// Path to the source package
        source: PathBuf,
        /// What to convert (auto-detected from the package when omitted)
        #[arg(long)]
        asset: Option<String>,
        /// Target format/engine (gltf, ue45; default gltf)
        #[arg(long, default_value = "gltf")]
        to: String,
        /// Output path (default: a folder named after the asset, in the current folder)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Emit a machine-readable conversion report alongside the output
        #[arg(long)]
        report: Option<PathBuf>,
        /// Extra package(s) to resolve slot textures from (e.g. PlayerSkins.utx); `--to gltf` only
        #[arg(long)]
        skins: Vec<PathBuf>,
        /// Directory to search for packages a map imports (Textures/, System/, StaticMeshes/...); repeatable. `--to gltf` maps only
        #[arg(long)]
        search: Vec<PathBuf>,
        /// UE4/UE5 `AnimSequence` package(s) to bake into `--to gltf` character animations; repeatable
        #[arg(long)]
        anim: Vec<PathBuf>,
    },
    /// Export a character (skeletal mesh + skeleton + animation) to glTF 2.0
    Export {
        package: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Export a standalone mesh (UE2 StaticMesh) to FBX 7.4 or glTF 2.0
    ExportMesh {
        package: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Export a UE1 vertex mesh (*_d.3d + *_a.3d) to glTF 2.0
    ExportMesh3d {
        data: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Export sounds/music (UAX, UMX, UE3 SoundNodeWave, UE4/5 SoundWave)
    ExportSound {
        package: PathBuf,
        /// Sound or music object name (default: the first one)
        object: Option<String>,
        /// Output file or folder (a folder gets <sound>.<ext>; --all fills it)
        #[arg(short, long)]
        output: PathBuf,
        /// Export every sound and music track into the output folder
        #[arg(long)]
        all: bool,
        /// Decode to WAV (Ogg via built-in decoder; tracker music via openmpt123/ffmpeg)
        #[arg(long)]
        wav: bool,
    },
    /// Pack WAV/OGG files into a UT99 or UT2004 .uax sound package
    PackSound {
        /// Input .wav / .ogg files (object name = file name)
        inputs: Vec<PathBuf>,
        /// Target game: ut99 or ut2004
        #[arg(long)]
        to: String,
        /// Optional group (sounds become Package.Group.Name)
        #[arg(long)]
        group: Option<String>,
        /// Output .uax (its file name is the package name)
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Convert every package under a game install or mod folder, with a report
    Batch {
        /// Game install, mod folder, or a single package
        dir: PathBuf,
        /// Output folder (mirrors the source layout; batch-report.json goes here)
        #[arg(short, long)]
        output: PathBuf,
        /// Only check which files can be read and what they hold; convert nothing
        #[arg(long)]
        check: bool,
        /// Extra folders holding packages the converted ones depend on; repeatable
        #[arg(long)]
        search: Vec<PathBuf>,
        /// Packages to convert at once (default: one per CPU core)
        #[arg(short, long)]
        jobs: Option<usize>,
        /// Seconds before giving up on one package
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Internal: convert one package for `batch` (runs as a child process)
    #[command(hide = true)]
    BatchPackage {
        package: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        search: Vec<PathBuf>,
    },
    /// Export a texture from a package to PNG, TGA, or EXR
    ExportTexture {
        package: PathBuf,
        object: Option<String>,
        #[arg(short, long)]
        output: PathBuf,
        #[arg(long)]
        all: bool,
        #[arg(long, default_value_t = 0)]
        mip: usize,
    },
    /// Build a character or weapon from parts of others (docs/character-mixer.md, docs/weapon-mixer.md)
    Mix {
        /// Recipe file (*.recipe.json, docs/recipes/README.md) or bare mix recipe JSON (character or weapon)
        recipe: PathBuf,
        /// Output folder for the glTF, textures and mix-report.json
        #[arg(short, long)]
        output: PathBuf,
        /// Also install into this game folder or UE5 project
        #[arg(long)]
        install: Option<PathBuf>,
        /// Game install folder for `ut2004:`-style paths when Steam detection misses it (repeatable)
        #[arg(long = "game-dir")]
        game_dirs: Vec<PathBuf>,
        /// Replace files that already exist in the install
        #[arg(long)]
        overwrite: bool,
        /// Also compile UT2004 installs into System/<Name>.u via ucc make
        #[arg(long)]
        compile: bool,
    },
    /// Build a map from a map project JSON (see docs/map-builder.md): writes
    /// an UnrealEd .t3d for UT99/UT2004 and a glTF scene
    BuildMap {
        /// Map project JSON (as saved by the viewer's Map Builder)
        project: Option<PathBuf>,
        /// Start from the starter arena with this map name instead (e.g. DM-MyMap)
        #[arg(long, conflicts_with = "project")]
        starter: Option<String>,
        /// Output folder for <Map>.t3d, <Map>.map.json and the glTF scene
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Showcase render of an asset to PNG: pose, camera shot, background,
    /// lighting, effects and text (see docs/viewer/photo-mode.md)
    Render(commands::render::RenderArgs),
    /// Show how the weapon mixer splits a weapon into parts, and its fire modes
    WeaponInfo {
        /// Package with the weapon mesh or class
        package: PathBuf,
        /// Mesh export name
        #[arg(long)]
        asset: Option<String>,
        /// Weapon script class (UE1/UE2: supplies the mesh)
        #[arg(long)]
        class: Option<String>,
        /// Which mesh of the class: first-person, third-person, pickup
        #[arg(long, default_value = "first-person")]
        view: String,
    },
    /// 3D print any character (posed), weapon, mesh, map or mixed character: STL / 3MF / OBJ
    Print(commands::print::PrintArgs),
    /// Check shareable recipe files, or build a gallery page from a folder of them
    Recipe {
        #[command(subcommand)]
        action: RecipeAction,
    },
    /// List detected game installs (Steam + given folders) and character install support
    Games {
        /// Extra install or UE5 project folders to check
        paths: Vec<PathBuf>,
    },
    /// UnrealScript: extract source from .u packages, outline classes, explain errors
    #[command(subcommand)]
    Script(ScriptCommand),
}

#[derive(Subcommand)]
enum ScriptCommand {
    /// Write each class's source to <out>/<Package>/Classes/<Class>.uc
    Extract {
        package: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// List a class's variables, functions and states with line numbers
    Outline {
        /// A .uc file or a .u package
        path: PathBuf,
        /// Only this class (for packages)
        #[arg(long)]
        class: Option<String>,
    },
    /// Explain a compiler error message in plain language
    Explain { message: String },
}

#[derive(Subcommand)]
enum RecipeAction {
    /// Report anything that would stop someone else from using these recipes
    Check { files: Vec<PathBuf> },
    /// Write a static HTML gallery of every *.recipe.json under a folder
    Gallery {
        dir: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
}

fn main() -> anyhow::Result<()> {
    // Rust ignores SIGPIPE, so `unrealizer list pkg | head` would panic with
    // "failed printing to stdout" once head exits. Restore the default: the
    // command just ends when its reader goes away.
    #[cfg(unix)]
    // SAFETY: called once, before any other thread exists.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    tracing_subscriber::fmt::init();

    let cli = Cli::parse();
    if let Some(v) = &cli.ue_version {
        let v: unrealizer_core::package::ue_version::UeVersion =
            v.parse().map_err(|e: String| anyhow::anyhow!(e))?;
        unrealizer_core::package::ue_version::set_default(Some(v));
    }
    if let Some(p) = &cli.usmap {
        unrealizer_core::assets::ue45::usmap::set_default_path(p.clone());
    }
    commands::ue45::set_source(cli.game.clone(), cli.aes_key.clone());
    let Some(command) = cli.command else {
        print_start();
        return Ok(());
    };
    match command {
        Command::Scan { path } => commands::scan::run(&path, cli.json),
        Command::Support { game, markdown } => {
            commands::support::run(game.as_deref(), markdown, cli.json)
        }
        Command::Unpack {
            container,
            output,
            list,
            filter,
        } => {
            let output = output.unwrap_or_else(|| {
                let stem = container
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unpacked");
                PathBuf::from(format!("{stem}_files"))
            });
            if container.is_dir() || unrealizer_core::archive::vfs::is_archive(&container) {
                let key = commands::unpack::aes_key(cli.aes_key.as_deref())?;
                commands::unpack::run_archives(
                    std::slice::from_ref(&container),
                    &output,
                    list,
                    filter.as_deref(),
                    key,
                )
            } else {
                commands::unpack::run(&container, &output, list)
            }
        }
        Command::Info { package } => commands::info::run(&package, cli.json),
        Command::List { package } => commands::list::run(&package, cli.json),
        Command::Browse { package, object } => {
            commands::browse::run(&package, object.as_deref(), cli.json)
        }
        Command::Convert {
            source,
            asset,
            to,
            output,
            report,
            skins,
            search,
            anim,
        } => {
            let output = output.unwrap_or_else(|| {
                let name = asset.clone().unwrap_or_else(|| {
                    source
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("out")
                        .to_string()
                });
                PathBuf::from(format!("{name}_{to}"))
            });
            commands::convert::run(
                &source,
                asset.as_deref(),
                &to,
                &output,
                report.as_deref(),
                &skins,
                &search,
                &anim,
                cli.json,
            )
        }
        Command::Export { package, output } => commands::export::run(&package, &output),
        Command::ExportMesh { package, output } => commands::export_mesh::run(&package, &output),
        Command::ExportMesh3d { data, output } => commands::export_mesh3d::run(&data, &output),
        Command::ExportSound {
            package,
            object,
            output,
            all,
            wav,
        } => commands::export_sound::run(&package, object.as_deref(), &output, all, wav),
        Command::PackSound {
            inputs,
            to,
            group,
            output,
        } => commands::pack_sound::run(&inputs, &to, group.as_deref(), &output),
        Command::Batch {
            dir,
            output,
            check,
            search,
            jobs,
            timeout,
        } => commands::batch::run(
            &dir,
            &output,
            &commands::batch::BatchOptions {
                check_only: check,
                search,
                jobs,
                timeout: std::time::Duration::from_secs(timeout),
                json: cli.json,
            },
        ),
        Command::BatchPackage {
            package,
            output,
            search,
        } => commands::batch::run_package(&package, &output, &search),
        Command::Mix {
            recipe,
            output,
            install,
            game_dirs,
            overwrite,
            compile,
        } => commands::mix::run(
            &recipe,
            &output,
            install.as_deref(),
            &game_dirs,
            overwrite,
            compile,
            cli.json,
        ),
        Command::Recipe { action } => match action {
            RecipeAction::Check { files } => commands::recipe::check(&files, cli.json),
            RecipeAction::Gallery { dir, output } => commands::recipe::gallery(&dir, &output),
        },
        Command::WeaponInfo {
            package,
            asset,
            class,
            view,
        } => {
            let view = match view.as_str() {
                "first-person" => unrealizer_core::mixer::weapon::WeaponView::FirstPerson,
                "third-person" => unrealizer_core::mixer::weapon::WeaponView::ThirdPerson,
                "pickup" => unrealizer_core::mixer::weapon::WeaponView::Pickup,
                other => {
                    eprintln!("unknown --view {other} (first-person, third-person, pickup)");
                    std::process::exit(2);
                }
            };
            commands::mix_weapon::info(&package, asset.as_deref(), class.as_deref(), view, cli.json)
        }
        Command::Print(args) => commands::print::run(&args, cli.json),
        Command::Games { paths } => commands::games::run(&paths, cli.json),
        Command::BuildMap {
            project,
            starter,
            output,
        } => commands::build_map::run(
            project.as_deref(),
            starter.as_deref(),
            cli.game.as_deref().and_then(|p| p.to_str()),
            &output,
            cli.json,
        ),
        Command::Render(args) => commands::render::run(&args),
        Command::Script(ScriptCommand::Extract { package, output }) => {
            commands::script::extract(&package, &output)
        }
        Command::Script(ScriptCommand::Outline { path, class }) => {
            commands::script::outline_cmd(&path, class.as_deref())
        }
        Command::Script(ScriptCommand::Explain { message }) => commands::script::explain(&message),
        Command::ExportTexture {
            package,
            object,
            output,
            all,
            mip,
        } => commands::export_texture::run(&package, object.as_deref(), &output, all, mip),
    }
}

fn print_start() {
    println!(
        "Unrealizer {}: convert Unreal game assets (Unreal, UT99, Unreal II, UT2004, UC1, UC2, UT3, UT4, UE5)

Three steps:
  1. unrealizer scan <file or folder>      which game it is, what is inside, the command to convert it
  2. unrealizer convert <file> --asset <Name>   character, weapon or map -> a glTF folder (Blender, UE5)
  3. unrealizer-viewer <that folder>      look at it (or open the .gltf in Blender)

Also useful:
  unrealizer support             what converts for each game
  unrealizer support ut2004      details and known quirks for one game
  unrealizer games               game installs found on this computer
  unrealizer unpack <x.umod>     unpack a .umod / .ut4mod / .umd container
  unrealizer --help              every command",
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        <Cli as clap::CommandFactory>::command().debug_assert();
        assert!(Cli::try_parse_from(["unrealizer", "support", "ut4"]).is_ok());
        assert!(Cli::try_parse_from([
            "unrealizer",
            "build-map",
            "--starter",
            "DM-Test",
            "--game",
            "ut2004",
            "-o",
            "out",
        ])
        .is_ok());
    }
}
