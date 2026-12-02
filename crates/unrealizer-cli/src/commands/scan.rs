//! `scan`: point it at any file or folder and it says which game it is from,
//! what is inside, and the exact command to convert each thing. This is the
//! first command a newcomer runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::Serialize;
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::games::catalog::{
    self, identify_install, identify_package, sniff_file, AssetKind, FileKind, Level, Title,
};
use unrealizer_core::package::{EngineGeneration, Package};

/// How many object names to print per group before "and N more".
const SHOW: usize = 5;

#[derive(Serialize)]
struct Group {
    kind: &'static str,
    names: Vec<String>,
    /// Command to convert one of `names` (with `<NAME>` to fill in), or why not.
    how: String,
}

#[derive(Serialize)]
pub(crate) struct FileReport {
    path: String,
    file_kind: FileKind,
    games: Vec<&'static str>,
    engine: Option<String>,
    version: Option<String>,
    groups: Vec<Group>,
    advice: Vec<String>,
}

pub fn run(path: &Path, json: bool) -> anyhow::Result<()> {
    let report = if path.is_dir() && has_archives(path) {
        // A Content/Paks folder: one mounted view over all its archives.
        let mut report = FileReport {
            path: path.display().to_string(),
            file_kind: FileKind::Pak,
            games: Vec::new(),
            engine: Some("UE4/UE5".into()),
            version: None,
            groups: Vec::new(),
            advice: Vec::new(),
        };
        scan_archive(path, &mut report);
        report
    } else if path.is_dir() {
        return scan_folder(path, json);
    } else {
        scan_file(path)?
    };
    if json {
        serde_json::to_writer_pretty(std::io::stdout(), &report)?;
        println!();
        return Ok(());
    }
    print_file(&report);
    Ok(())
}

fn quote(p: &Path) -> String {
    let s = p.display().to_string();
    if s.contains(' ') {
        format!("\"{s}\"")
    } else {
        s
    }
}

fn level_of(title: Title, kind: AssetKind) -> (Level, &'static str) {
    catalog::info(title)
        .support
        .iter()
        .find(|s| s.kind == kind)
        .map(|s| (s.level, s.note))
        .unwrap_or((Level::No, "not listed"))
}

const WEAPON_WORDS: &[&str] = &[
    "weapon",
    "wp_",
    "1st",
    "3rd",
    "pickup",
    "rifle",
    "launcher",
    "flak",
    "minigun",
    "shock",
    "link",
    "redeemer",
    "sniper",
    "enforcer",
    "ripper",
    "pulse",
    "biogun",
    "translocator",
    "avril",
    "mine",
    "gun",
    "hammer",
];

fn looks_like_weapon(package_stem: &str, object: &str) -> bool {
    let p = package_stem.to_ascii_lowercase();
    let o = object.to_ascii_lowercase();
    p.contains("weapon") || p.starts_with("wp_") || WEAPON_WORDS.iter().any(|w| o.contains(w))
}

fn kind_of_class(class: &str) -> Option<AssetKind> {
    Some(match class {
        "SkeletalMesh" | "LodMesh" | "Mesh" | "VertMesh" => AssetKind::Characters,
        "Level" | "World" => AssetKind::Maps,
        "StaticMesh" => AssetKind::StaticMeshes,
        "Texture" | "Texture2D" => AssetKind::Textures,
        "Sound" | "SoundNodeWave" | "SoundWave" => AssetKind::Sounds,
        _ => return None,
    })
}

fn command_for(kind: AssetKind, path: &Path, generation: EngineGeneration) -> String {
    let p = quote(path);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("out")
        .to_string();
    match kind {
        AssetKind::Characters | AssetKind::Weapons => {
            format!("unrealizer convert {p} --asset <NAME>")
        }
        AssetKind::Maps => format!("unrealizer convert {p}"),
        AssetKind::StaticMeshes => format!("unrealizer export-mesh {p} -o {stem}.gltf"),
        AssetKind::Textures
            if matches!(generation, EngineGeneration::Ue1 | EngineGeneration::Ue2) =>
        {
            format!("unrealizer export-texture {p} --all -o {stem}_textures/")
        }
        AssetKind::Textures => format!("unrealizer export-texture {p} <NAME> -o <NAME>.png"),
        AssetKind::Sounds => format!("unrealizer export-sound {p} -o {stem}.wav"),
    }
}

fn has_archives(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten()
            .any(|e| unrealizer_core::archive::vfs::is_archive(&e.path()))
    })
}

/// Opens a .pak/.utoc (or a folder of them) and says what is inside and
/// how to export it.
fn scan_archive(path: &Path, report: &mut FileReport) {
    let p = quote(path);
    let key = super::ue45::key().ok().flatten();
    let has_key = key.is_some();
    let g = match unrealizer_core::archive::GameFiles::open(&[path.to_path_buf()], key) {
        Ok(g) => g,
        Err(e) => {
            let msg = e.to_string();
            report.advice.push(if msg.contains("key") && !has_key {
                format!("This UE4/UE5 archive is encrypted. Pass the game's AES key:\n    unrealizer scan {p} --aes-key <KEY>\n  (Unrealizer never guesses or downloads keys.)")
            } else {
                format!("This UE4/UE5 archive could not be opened: {msg}")
            });
            return;
        }
    };
    let packages = g.packages();
    let prev_ver = unrealizer_core::package::ue_version::default_version();
    if prev_ver.is_none() && g.detect_ut4() {
        unrealizer_core::package::ue_version::set_default(Some(
            unrealizer_core::package::ue_version::UT4,
        ));
    }
    let mut groups: std::collections::BTreeMap<&str, Vec<String>> = Default::default();
    for pkg in &packages {
        let name = &pkg[..pkg.rfind('.').unwrap_or(pkg.len())];
        let lower = name.to_ascii_lowercase();
        let stem = name.rsplit('/').next().unwrap_or(name);
        let kind = if pkg.to_ascii_lowercase().ends_with(".umap") {
            "Maps"
        } else if stem.starts_with("SK_") {
            "Skeletal meshes"
        } else if stem.starts_with("SM_") || stem.starts_with("S_") {
            "Static meshes"
        } else if stem.starts_with("T_") {
            "Textures"
        } else if stem.starts_with("A_")
            || stem.starts_with("SW_")
            || stem.starts_with("SC_")
            || lower.contains("/audio/")
            || lower.contains("/sounds/")
        {
            "Sounds"
        } else {
            "Other packages"
        };
        groups.entry(kind).or_default().push(name.to_string());
    }
    for (kind, names) in groups {
        let first = names[0].as_str();
        let stem = first.rsplit('/').next().unwrap_or(first);
        let how = match kind {
            "Maps" => format!("unrealizer convert --game {p} {first} --to gltf -o {stem}"),
            "Textures" => format!("unrealizer export-texture --game {p} {first} -o {stem}.png"),
            "Sounds" => format!("unrealizer export-sound --game {p} {first} -o {stem}.wav"),
            "Other packages" => format!(
                "unrealizer export-mesh --game {p} {first} -o {stem}.gltf   (or export-texture / export-sound)"
            ),
            _ => format!("unrealizer export-mesh --game {p} {first} -o {stem}.gltf"),
        };
        report.groups.push(Group { kind, names, how });
    }
    unrealizer_core::package::ue_version::set_default(prev_ver);
    if !has_key && g.skipped.iter().any(|(_, msg)| msg.contains("--aes-key")) {
        report.advice.push(format!(
            "Some UE4/UE5 archives are encrypted and were skipped. Pass the game's AES key:\n    unrealizer scan {p} --aes-key <KEY>\n  (Unrealizer never guesses or downloads keys.)"
        ));
    }
    report.advice.push(format!(
        "{} archive(s), {} files, {} packages{}. Packages are named by their path inside the archive (e.g. /Game/Characters/SK_Hero). Cooked files often carry no engine version: add --ue X.Y (4.15 for UT4), and for unversioned UE5 games --usmap <mappings.usmap>. Groups above are guessed from UE naming (SK_, SM_, T_); list everything with:\n    unrealizer unpack {p} --list",
        g.archive_count(),
        g.entries().count(),
        packages.len(),
        if g.skipped.is_empty() { String::new() } else { format!(", {} archive(s) skipped", g.skipped.len()) },
    ));
}

pub(crate) fn scan_file(path: &Path) -> anyhow::Result<FileReport> {
    let kind = sniff_file(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut report = FileReport {
        path: path.display().to_string(),
        file_kind: kind.clone(),
        games: Vec::new(),
        engine: None,
        version: None,
        groups: Vec::new(),
        advice: Vec::new(),
    };
    let p = quote(path);
    match kind {
        FileKind::Package => {}
        FileKind::Umod => {
            report.advice.push(format!(
                "This is a container of game files. Unpack it first:\n    unrealizer unpack {p} -o {}_files/\n  then run `unrealizer scan` on the folder.",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("umod")
            ));
            return Ok(report);
        }
        FileKind::Golem => {
            report.games.push(catalog::info(Title::Unreal2).name);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("mesh");
            let is_weapon = path.components().any(|c| {
                c.as_os_str()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("Weapons")
            });
            match std::fs::read(path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| Ok(unrealizer_core::assets::golem::inspect_golem(&raw)?))
            {
                Ok(s) => {
                    report.engine = Some("UE2 (Golem)".into());
                    report.version = Some(format!("LGEM v{}", s.version));
                    let meshes = if !s.blueprints.is_empty() {
                        s.blueprints
                    } else {
                        s.models
                    };
                    if !meshes.is_empty() {
                        let kind = if is_weapon || looks_like_weapon(stem, stem) {
                            "Weapons"
                        } else {
                            "Characters"
                        };
                        report.groups.push(Group {
                            kind,
                            names: meshes,
                            how: format!(
                                "unrealizer convert {p} --asset <NAME> --to gltf -o {stem}_gltf/"
                            ),
                        });
                    }
                    if !s.animations.is_empty() {
                        report.groups.push(Group {
                            kind: "Animations",
                            names: s.animations.clone(),
                            how: format!(
                                "unrealizer convert <CHARACTER.gem> --skins {p} --to gltf"
                            ),
                        });
                    }
                    if report.groups.iter().any(|g| g.kind != "Animations") {
                        report.advice.push(format!(
                            "Unreal II Golem model (.gem, {} bones, {} embedded animation(s)). Convert to glTF:\n    unrealizer convert {p} --to gltf -o {stem}_gltf/\n  Pass `--asset <NAME>` to pick a variant blueprint, or `--skins <Anims.gem>` for extra animations.",
                            s.bone_count,
                            s.animations.len(),
                        ));
                    } else {
                        report.advice.push(format!(
                            "Unreal II Golem animation library ({} animation(s)). Pass alongside a character `.gem` with `--skins {p}`, or convert a character from the same install directly (discovered automatically).",
                            s.animations.len(),
                        ));
                    }
                }
                Err(e) => {
                    report.advice.push(format!(
                        "Unreal II Golem file (.gem), but could not parse LGEM tables ({e})."
                    ));
                }
            }
            return Ok(report);
        }
        FileKind::LinearLoad => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let Ok(raw) = std::fs::read(path) else {
                report.advice.push(
                    "Console linear-load stream (.lin or Dreamcast .dat), but could not read its bytes.".into(),
                );
                return Ok(report);
            };
            let is_uc1 = unrealizer_core::assets::linear::is_uc1_chunked_zlib(&raw);
            let summary = unrealizer_core::assets::linear::inspect_linear(&raw);
            let title = if is_uc1 {
                Title::Uc1
            } else if ext == "dat" {
                Title::Ut99Dreamcast
            } else {
                Title::Ut99Ps2
            };
            report.games.push(catalog::info(title).name);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("map");
            let out_arg = format!("{stem}_map/");
            let out_quoted = if out_arg.contains(' ') {
                format!("\"{out_arg}\"")
            } else {
                out_arg
            };
            match summary {
                Ok(s) => {
                    report.engine = Some(s.generation.to_string());
                    report.version =
                        Some(format!("{} (licensee {})", s.version, s.licensee_version));
                    if s.has_level {
                        report.groups.push(Group {
                            kind: "Maps",
                            names: vec![s.level_name.unwrap_or_else(|| stem.to_string())],
                            how: format!("unrealizer convert {p} --to gltf -o {out_quoted}"),
                        });
                        report.advice.push(format!(
                            "Console linear-load map stream ({} exports in package 0). Convert its BSP to glTF:\n    unrealizer convert {p} --to gltf -o {out_quoted}\n  Pass `--search <textures_dir>` to resolve external textures.",
                            s.export_count
                        ));
                    } else {
                        report.advice.push(format!(
                            "Shared console linear-load stream ({} exports in package 0, no Level). For Unreal Championship characters unpack System/XBoxGame.umd; for UT99 PS2 skins unpack PSX2SHIP.UMD.",
                            s.export_count
                        ));
                    }
                }
                Err(e) => {
                    report.advice.push(format!(
                        "Console linear-load stream (.lin or Dreamcast .dat). Could not inspect Package 0 tables ({e}); try passing a map .lin or unpacking System/XBoxGame.umd / PSX2SHIP.UMD."
                    ));
                }
            }
            return Ok(report);
        }
        FileKind::Pvr => {
            report.games.push(catalog::info(Title::Ut99Dreamcast).name);
            report.advice.push(format!(
                "This is a Dreamcast PowerVR texture (.pvr). Export it to PNG:\n    unrealizer export-texture {p} -o {}.png",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("texture")
            ));
            return Ok(report);
        }
        FileKind::Adx => {
            report.games.push(catalog::info(Title::Ut99Dreamcast).name);
            report.advice.push(format!(
                "This is a CRI .adx audio stream. Export it to WAV:\n    unrealizer export-sound {p} -o {}.wav",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("sound")
            ));
            return Ok(report);
        }
        FileKind::Pak | FileKind::IoStore => {
            report.engine = Some("UE4/UE5".into());
            scan_archive(path, &mut report);
            return Ok(report);
        }
        FileKind::Karma => {
            report.advice.push(
                "This is UT2004 Karma ragdoll data (XML). It goes with a character; there is nothing to convert on its own.".into(),
            );
            return Ok(report);
        }
        FileKind::Vertex3d => {
            report.games.push(catalog::info(Title::Unreal).name);
            report.advice.push(format!(
                "This is half of a UE1 vertex mesh pair (_d.3d data + _a.3d animation). Convert the _d.3d file:\n    unrealizer export-mesh3d {p} -o {}.gltf",
                path.file_stem().and_then(|s| s.to_str()).unwrap_or("mesh")
            ));
            return Ok(report);
        }
        FileKind::Unknown => {
            report.advice.push(
                "This is not an Unreal package or container Unrealizer recognises. Unreal packages start with the bytes C1 83 2A 9E.".into(),
            );
            return Ok(report);
        }
    }

    let (pkg, _raw) = match Package::open(path) {
        Ok(ok) => ok,
        Err(e) => {
            // Header-only fallback so we can still say which game it is.
            let head = std::fs::read(path)?;
            let mut r = unrealizer_core::binary::BinaryReader::new(&head);
            if let Ok(h) = unrealizer_core::package::PackageHeader::parse(&mut r) {
                report.engine = Some(h.generation.to_string());
                report.version = Some(format!("{} (licensee {})", h.version, h.licensee_version));
                report.games = identify_package(&h, path)
                    .into_iter()
                    .map(|t| catalog::info(t).name)
                    .collect();
            }
            report.advice.push(format!(
                "The package header reads, but its tables do not ({e}). This game's packages are not supported yet; see `unrealizer support`."
            ));
            return Ok(report);
        }
    };
    let h = &pkg.header;
    let titles = identify_package(h, path);
    report.engine = Some(h.generation.to_string());
    report.version = Some(format!("{} (licensee {})", h.version, h.licensee_version));
    report.games = titles.iter().map(|t| catalog::info(*t).name).collect();
    let title = titles.first().copied();

    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let mut by_kind: BTreeMap<u8, (AssetKind, Vec<String>)> = BTreeMap::new();
    for e in &pkg.exports {
        let class = export_class_name(&pkg, e);
        let Some(mut kind) = kind_of_class(&class) else {
            continue;
        };
        if kind == AssetKind::Characters && looks_like_weapon(stem, &e.object_name) {
            kind = AssetKind::Weapons;
        }
        let key = AssetKind::ALL.iter().position(|k| *k == kind).unwrap() as u8;
        by_kind
            .entry(key)
            .or_insert((kind, Vec::new()))
            .1
            .push(e.object_name.clone());
    }
    for (_, (kind, names)) in by_kind {
        let how = match title.map(|t| level_of(t, kind)) {
            Some((Level::No, note)) => format!("not supported yet: {note}"),
            Some((level, note)) => {
                let cmd = command_for(kind, path, h.generation);
                if level == Level::Partial {
                    format!("{cmd}   (partial: {note})")
                } else {
                    cmd
                }
            }
            None => "unknown game: try the command for its engine, see `unrealizer support`".into(),
        };
        // UE1 vertex meshes cover decorations and gibs too.
        let label = if kind == AssetKind::Characters && h.generation == EngineGeneration::Ue1 {
            "Characters and other meshes"
        } else {
            kind.label()
        };
        report.groups.push(Group {
            kind: label,
            names,
            how,
        });
    }
    if report.groups.is_empty() {
        report.advice.push(
            "No characters, weapons, maps, meshes, textures or sounds in this package (it may hold code, animations or materials only). `unrealizer list` shows every object."
                .into(),
        );
    }
    if titles.is_empty() {
        report.advice.push(format!(
            "Package version {} (licensee {}) is not one of the Unreal series games Unrealizer knows. It may still work with the {} readers.",
            h.version, h.licensee_version, h.generation
        ));
    }
    if matches!(h.generation, EngineGeneration::Ue2)
        && report
            .groups
            .iter()
            .any(|g| g.kind.starts_with("Characters"))
    {
        report.advice.push(
            "Character skins usually live in another package (UT2004: Textures/PlayerSkins.utx, UC2: Textures/T_CharacterSkins.utx). `convert` looks for it next to the game folders; add `--skins <file.utx>` if textures come out missing."
                .into(),
        );
    }
    Ok(report)
}

fn print_file(r: &FileReport) {
    println!("{}", r.path);
    match r.games.as_slice() {
        [] => {}
        [one] => println!("  Game:     {one}"),
        [first, rest @ ..] => println!("  Game:     {first} (or {})", rest.join(", ")),
    }
    if let (Some(engine), Some(version)) = (&r.engine, &r.version) {
        println!("  Engine:   {engine}, package version {version}");
    }
    for g in &r.groups {
        let shown: Vec<&str> = g.names.iter().take(SHOW).map(String::as_str).collect();
        let more = g.names.len().saturating_sub(SHOW);
        println!();
        println!(
            "  {} ({}): {}{}",
            g.kind,
            g.names.len(),
            shown.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        );
        let first = g.names.first().map(String::as_str).unwrap_or("");
        println!("    {}", g.how.replace("<NAME>", first));
    }
    for a in &r.advice {
        println!();
        println!("  {a}");
    }
}

/// Extensions worth counting in a folder, with what they hold.
fn describe_ext(ext: &str, install: Option<Title>) -> Option<&'static str> {
    let ue1_u = matches!(
        install,
        None | Some(Title::Unreal | Title::Ut99 | Title::Ut99Dreamcast | Title::Ut99Ps2)
    );
    Some(match ext {
        "ukx" => "characters, weapons and animations",
        "utx" => "textures and skins",
        "usx" => "static meshes",
        "unr" | "ut2" | "un2" | "ut3" | "umap" => "maps",
        "uax" => "sounds",
        "umx" => "music",
        "u" => {
            if ue1_u {
                "code (UE1: also characters and weapons)"
            } else {
                "code / scripts"
            }
        }
        "upk" => "UE3 content",
        "xxx" => "UE3 console cooked packages",
        "uasset" => "UE4/UE5 assets",
        "umod" | "ut4mod" | "umd" => "containers (unpack first)",
        "gem" | "ugx" => "Unreal II Golem models",
        "lin" | "dat" => "console load streams",
        "pvr" => "Dreamcast PowerVR textures",
        "adx" => "CRI audio streams",
        "vgm" => "PS2 audio tracks",
        "pak" | "utoc" => "UE4/UE5 archives",
        "ka" => "Karma ragdolls",
        _ => return None,
    })
}

#[derive(Serialize, Default)]
struct FolderReport {
    path: String,
    install_of: Option<&'static str>,
    layout: Option<&'static str>,
    /// (subfolder, extension) -> file count
    counts: Vec<(String, String, usize, &'static str)>,
    games: BTreeMap<&'static str, usize>,
    examples: Vec<String>,
}

fn scan_folder(root: &Path, json: bool) -> anyhow::Result<()> {
    let mut rep = FolderReport {
        path: root.display().to_string(),
        ..Default::default()
    };
    let install = identify_install(root);
    if let Some(t) = install {
        let info = catalog::info(t);
        rep.install_of = Some(info.name);
        rep.layout = Some(info.layout);
    }
    let mut counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut example: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut files = Vec::new();
    walk(root, 0, &mut files);
    for f in &files {
        let ext = f
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if describe_ext(&ext, install).is_none() {
            continue;
        }
        let sub = f
            .strip_prefix(root)
            .ok()
            .and_then(|r| r.components().next())
            .filter(|_| f.parent() != Some(root))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".into());
        *counts.entry((sub, ext.clone())).or_default() += 1;
        example.entry(ext).or_insert_with(|| f.clone());
        // Inside an install every package belongs to that game (UT2004
        // ships some at UE1-era versions), so only count loose folders.
        if rep.install_of.is_none() {
            if let Some(t) = header_title(f) {
                *rep.games.entry(catalog::info(t).name).or_default() += 1;
            }
        }
    }
    rep.counts = counts
        .into_iter()
        .map(|((sub, ext), n)| {
            let d = describe_ext(&ext, install).unwrap_or("");
            (sub, ext, n, d)
        })
        .collect();
    for (ext, f) in &example {
        if matches!(ext.as_str(), "pak" | "utoc") {
            if let Some(dir) = f.parent() {
                rep.examples.push(format!("unrealizer scan {}", quote(dir)));
            }
        }
        if matches!(
            ext.as_str(),
            "ukx" | "unr" | "ut2" | "upk" | "xxx" | "umod" | "umd" | "utx"
        ) {
            rep.examples.push(format!("unrealizer scan {}", quote(f)));
        }
    }
    if json {
        serde_json::to_writer_pretty(std::io::stdout(), &rep)?;
        println!();
        return Ok(());
    }
    println!("{}", rep.path);
    if let Some(name) = rep.install_of {
        println!("  This is an install of {name}.");
        if let Some(l) = rep.layout {
            println!("  Where things are: {l}");
        }
    }
    if rep.counts.is_empty() {
        println!("  No Unreal files found here (looked 4 folders deep).");
        return Ok(());
    }
    println!();
    let width = rep
        .counts
        .iter()
        .map(|c| c.0.len())
        .max()
        .unwrap_or(0)
        .max(12);
    for (sub, ext, n, d) in &rep.counts {
        println!("  {:<width$} {:>5} .{:<7} {}", sub, n, ext, d);
    }
    if !rep.games.is_empty() {
        println!();
        let games: Vec<String> = rep
            .games
            .iter()
            .map(|(g, n)| format!("{g} ({n})"))
            .collect();
        println!("  Packages by game: {}", games.join(", "));
    }
    if !rep.examples.is_empty() {
        println!();
        println!("  Next, scan one file to see what it holds and how to convert it:");
        for e in rep.examples.iter().take(4) {
            println!("    {e}");
        }
    }
    Ok(())
}

const MAX_FILES: usize = 20_000;

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > 4 || out.len() >= MAX_FILES {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            walk(&p, depth + 1, out);
        } else if out.len() < MAX_FILES {
            out.push(p);
        }
    }
}

/// Game of a package from its first few hundred bytes (no table reads).
fn header_title(path: &Path) -> Option<Title> {
    use std::io::Read;
    let mut buf = [0u8; 512];
    let n = std::fs::File::open(path).ok()?.read(&mut buf).ok()?;
    let mut r = unrealizer_core::binary::BinaryReader::new(&buf[..n]);
    let h = unrealizer_core::package::PackageHeader::parse(&mut r).ok()?;
    identify_package(&h, path).first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(rel: &str) -> Option<PathBuf> {
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
    }

    #[test]
    fn scans_a_ut2004_character_package() {
        let Some(path) = asset("HumanFemaleA.ukx") else {
            eprintln!("skipping: test-assets/HumanFemaleA.ukx not present");
            return;
        };
        let r = scan_file(&path).unwrap();
        assert_eq!(r.games.first(), Some(&"Unreal Tournament 2004"));
        let chars = r.groups.iter().find(|g| g.kind == "Characters").unwrap();
        assert!(chars.names.iter().any(|n| n == "MercFemaleA"));
        assert!(chars.how.starts_with("unrealizer convert"));
    }

    #[test]
    fn scans_a_uc2_package_and_gives_the_command() {
        let Some(path) = asset("T_CharacterSkins.utx") else {
            eprintln!("skipping: test-assets/T_CharacterSkins.utx not present");
            return;
        };
        let r = scan_file(&path).unwrap();
        assert_eq!(
            r.games.first().copied(),
            Some(catalog::info(Title::Uc2).name)
        );
        let tex = r.groups.iter().find(|g| g.kind == "Textures").unwrap();
        assert!(tex.how.starts_with("unrealizer export-texture"));
    }

    #[test]
    fn explains_a_golem_file() {
        let Some(path) = asset("Aida.gem") else {
            eprintln!("skipping: test-assets/Aida.gem not present");
            return;
        };
        let r = scan_file(&path).unwrap();
        assert_eq!(
            r.games.first().copied(),
            Some(catalog::info(Title::Unreal2).name)
        );
        let chars = r.groups.iter().find(|g| g.kind == "Characters").unwrap();
        assert!(chars.names.iter().any(|n| n == "Aida"));
        assert!(r.groups.iter().any(|g| g.kind == "Animations"));
        assert!(r.advice[0].contains("unrealizer convert"));
    }

    #[test]
    fn weapon_heuristic() {
        assert!(looks_like_weapon("Weapons", "Flak_1st"));
        assert!(looks_like_weapon("WP_LinkGun", "SK_WP_LinkGun_1P"));
        assert!(!looks_like_weapon("HumanFemaleA", "MercFemaleA"));
    }

    #[test]
    fn u_description_depends_on_engine_generation() {
        assert_eq!(
            describe_ext("u", Some(Title::Unreal2)),
            Some("code / scripts")
        );
        assert_eq!(
            describe_ext("u", Some(Title::Ut2004)),
            Some("code / scripts")
        );
        assert_eq!(
            describe_ext("u", Some(Title::Ut99)),
            Some("code (UE1: also characters and weapons)")
        );
        assert_eq!(
            describe_ext("u", None),
            Some("code (UE1: also characters and weapons)")
        );
    }
}
