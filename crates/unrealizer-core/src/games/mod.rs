//! Game installations: find UT99 / UT2004 / UT3 / UT4 installs and UE5
//! projects on disk, and plan where a converted character goes inside one.
//!
//! Planning is separate from writing so a GUI can show the user exactly which
//! files will land where (and which are still blocked on a missing writer)
//! before anything touches their game folder.

pub mod catalog;

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;

use crate::error::{ParseError, Result};

pub mod ut2004;

/// A game (or engine project) a character can be installed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Game {
    Ut99,
    Ut2004,
    /// Unreal Championship 2 (original Xbox): readable from extracted discs,
    /// but there is no PC install to write into.
    Uc2,
    Ut3,
    /// The 2014-2017 Unreal Tournament pre-alpha (UE4).
    Ut4,
    /// Any UE5 project (`*.uproject`).
    Ue5Project,
}

impl Game {
    pub const ALL: [Game; 6] = [
        Game::Ut99,
        Game::Ut2004,
        Game::Uc2,
        Game::Ut3,
        Game::Ut4,
        Game::Ue5Project,
    ];

    /// Short id used on the command line (`ut2004`, `ue5`...).
    pub fn id(self) -> &'static str {
        match self {
            Game::Ut99 => "ut99",
            Game::Ut2004 => "ut2004",
            Game::Uc2 => "uc2",
            Game::Ut3 => "ut3",
            Game::Ut4 => "ut4",
            Game::Ue5Project => "ue5",
        }
    }

    pub fn from_id(id: &str) -> Option<Game> {
        Game::ALL
            .into_iter()
            .find(|g| g.id().eq_ignore_ascii_case(id))
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Game::Ut99 => "Unreal Tournament (UT99)",
            Game::Ut2004 => "Unreal Tournament 2004",
            Game::Uc2 => "Unreal Championship 2",
            Game::Ut3 => "Unreal Tournament 3",
            Game::Ut4 => "Unreal Tournament (UT4 pre-alpha)",
            Game::Ue5Project => "Unreal Engine 5 project",
        }
    }

    /// Folder name under `steamapps/common` for Steam releases.
    fn steam_dir(self) -> Option<&'static str> {
        match self {
            Game::Ut99 => Some("Unreal Tournament"),
            Game::Ut2004 => Some("Unreal Tournament 2004"),
            Game::Ut3 => Some("Unreal Tournament 3"),
            _ => None,
        }
    }

    /// Files whose presence (relative to the install root) identifies the game.
    fn markers(self) -> &'static [&'static str] {
        match self {
            Game::Ut99 => &[
                "System/UnrealTournament.exe",
                "System/UnrealTournament.ini",
                "System64/UnrealTournament.ini",
                "System/ut-bin",
            ],
            Game::Ut2004 => &[
                "System/UT2004.exe",
                "System/UT2004.ini",
                "System/ut2004-bin",
            ],
            Game::Ut3 => &["Binaries/UT3.exe", "UTGame/Config/DefaultEngine.ini"],
            Game::Ut4 => &[
                "UnrealTournament/Content/Paks",
                "UnrealTournament/UnrealTournament.uproject",
            ],
            Game::Uc2 | Game::Ue5Project => &[],
        }
    }
}

/// Which game `root` is an install of, if any.
pub fn identify(root: &Path) -> Option<Game> {
    for game in Game::ALL {
        if game.markers().iter().any(|m| root.join(m).exists()) {
            return Some(game);
        }
    }
    let has_uproject = std::fs::read_dir(root).ok()?.flatten().any(|e| {
        e.path()
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("uproject"))
    });
    has_uproject.then_some(Game::Ue5Project)
}

/// A game found on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GameInstall {
    pub game: Game,
    pub root: PathBuf,
}

/// Steam roots to look in on this OS, given the user's home directory.
pub fn default_steam_roots(home: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        home.join(".local/share/Steam"),
        home.join(".steam/steam"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"),
        home.join("Library/Application Support/Steam"),
    ];
    if cfg!(windows) {
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        roots.push(PathBuf::from(r"C:\Program Files\Steam"));
    }
    roots
}

/// Library folders listed in `<steam_root>/steamapps/libraryfolders.vdf`, plus
/// the root itself.
pub fn steam_library_folders(steam_root: &Path) -> Vec<PathBuf> {
    let mut out = vec![steam_root.to_path_buf()];
    let vdf = steam_root.join("steamapps/libraryfolders.vdf");
    if let Ok(text) = std::fs::read_to_string(vdf) {
        for line in text.lines() {
            // `"path"		"/srv/games/SteamLibrary"`
            let mut quoted = line.split('"').skip(1).step_by(2);
            if quoted.next() == Some("path") {
                if let Some(p) = quoted.next() {
                    let p = PathBuf::from(p.replace("\\\\", "\\"));
                    if !out.contains(&p) {
                        out.push(p);
                    }
                }
            }
        }
    }
    out
}

/// Find installs in every Steam library under `steam_roots`, and identify each
/// directory in `extra` (non-Steam installs, UE5 projects) directly.
pub fn detect_installs(steam_roots: &[PathBuf], extra: &[PathBuf]) -> Vec<GameInstall> {
    let mut found: Vec<GameInstall> = Vec::new();
    let mut push = |game: Game, root: PathBuf| {
        let root = root.canonicalize().unwrap_or(root);
        if !found.iter().any(|f| f.root == root) {
            found.push(GameInstall { game, root });
        }
    };
    for steam in steam_roots {
        for lib in steam_library_folders(steam) {
            for game in Game::ALL {
                let Some(dir) = game.steam_dir() else {
                    continue;
                };
                let root = lib.join("steamapps/common").join(dir);
                if identify(&root) == Some(game) {
                    push(game, root);
                }
            }
        }
    }
    for root in extra {
        if let Some(game) = identify(root) {
            push(game, root.clone());
        }
    }
    found
}

/// The game whose stock packages a package of this header version imports:
/// UE1 versions (61-69) use UT99's, UE2 (100-129, UT2003/UT2004) UT2004's,
/// UT3's 512 UT3's. Other versions (UC2's 151, other UE3 games, UE4+) none.
pub fn game_for_package_version(version: i32) -> Option<Game> {
    match version {
        61..=69 => Some(Game::Ut99),
        100..=129 => Some(Game::Ut2004),
        512 => Some(Game::Ut3),
        _ => None,
    }
}

/// [`game_for_package_version`] of the package file at `path`, read from its
/// first 8 bytes (tag, then the version in the low 16 bits). `None` for
/// anything else, including compressed `.uz2` files.
pub fn package_game(path: &Path) -> Option<Game> {
    use std::io::Read;
    let mut head = [0u8; 8];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if u32::from_le_bytes([head[0], head[1], head[2], head[3]]) != 0x9E2A_83C1 {
        return None;
    }
    game_for_package_version(i32::from(u16::from_le_bytes([head[4], head[5]])))
}

/// Package folders of this machine's install of `game` (detected once from
/// the Steam libraries under `$HOME`), for resolving stock packages a mod
/// outside the install imports. Empty when there is no install, or when
/// `UNREALIZER_NO_GAME_SEARCH` is set.
pub fn install_search_dirs(game: Game) -> Vec<PathBuf> {
    static DIRS: std::sync::OnceLock<Vec<(Game, Vec<PathBuf>)>> = std::sync::OnceLock::new();
    if std::env::var_os("UNREALIZER_NO_GAME_SEARCH").is_some() {
        return Vec::new();
    }
    DIRS.get_or_init(|| {
        let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
        else {
            return Vec::new();
        };
        let mut out: Vec<(Game, Vec<PathBuf>)> = Vec::new();
        for install in detect_installs(&default_steam_roots(Path::new(&home)), &[]) {
            if !out.iter().any(|(g, _)| *g == install.game) {
                out.push((
                    install.game,
                    crate::convert::map::expand_search_dir(&install.root),
                ));
            }
        }
        out
    })
    .iter()
    .find(|(g, _)| *g == game)
    .map(|(_, dirs)| dirs.clone())
    .unwrap_or_default()
}

/// Whether a planned file can be produced today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", content = "reason", rename_all = "snake_case")]
pub enum FileStatus {
    Ready,
    Blocked(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannedFile {
    /// Path relative to the install root.
    pub path: PathBuf,
    pub description: String,
    #[serde(flatten)]
    pub status: FileStatus,
}

/// Where a character would go inside one install.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InstallPlan {
    pub game: Game,
    pub root: PathBuf,
    pub character: String,
    pub files: Vec<PlannedFile>,
    /// Folder (relative to the root) that owns the character's own files;
    /// extra payloads (textures) may only be written below it.
    pub content_dir: PathBuf,
    /// True when every file is ready and the game picks the character up
    /// without any editor or build step.
    pub playable_after_install: bool,
    /// What the user (or a later automated step) runs after the files land.
    pub build_steps: Vec<String>,
    pub notes: Vec<String>,
}

impl InstallPlan {
    pub fn is_installable(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.status == FileStatus::Ready)
    }
}

/// Package-safe character name: ASCII letters, digits and `_`, not starting
/// with a digit.
pub fn sanitize_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if s.is_empty() || s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, 'C');
    }
    s
}

fn blocked(what: &str) -> FileStatus {
    FileStatus::Blocked(format!(
        "needs a {what} writer, which Unrealizer does not have yet"
    ))
}

/// Plan a character install. For UE5 projects the plan's files are the glTF
/// folder written by `convert --to gltf` / `mix`.
pub fn plan_character_install(install: &GameInstall, character: &str) -> InstallPlan {
    let name = sanitize_name(character);
    let file = |path: String, description: &str, status: FileStatus| PlannedFile {
        path: PathBuf::from(path),
        description: description.into(),
        status,
    };
    let (files, playable, notes): (Vec<PlannedFile>, bool, Vec<String>) = match install.game {
        Game::Ut99 => (
            vec![
                file(
                    format!("System/{name}.u"),
                    "skeletal mesh + skins package",
                    blocked("UE1 package"),
                ),
                file(
                    format!("System/{name}.int"),
                    "player class registration",
                    blocked("UE1 package (the .int names its classes)"),
                ),
            ],
            true,
            vec![],
        ),
        Game::Ut2004 => (
            vec![
                file(
                    format!("{name}/Classes/{name}.uc"),
                    "#exec import script: mesh, skins, default animation",
                    FileStatus::Ready,
                ),
                file(
                    format!("{name}/Models/{name}.psk"),
                    "skeletal mesh (ActorX)",
                    FileStatus::Ready,
                ),
                file(
                    format!("System/{name}.upl"),
                    "player record for the character menu",
                    FileStatus::Ready,
                ),
            ],
            false,
            vec!["UT2004's own compiler builds the package (mesh LOD data is engine-generated), so the character needs one ucc make run before it shows up".into()],
        ),
        Game::Ut3 => (
            vec![file(
                format!("UTGame/Published/CookedPC/CustomChars/{name}.upk"),
                "cooked character package",
                blocked("cooked UE3 package"),
            )],
            true,
            vec!["UT3 also needs the character registered in UTCustomChar.ini".into()],
        ),
        Game::Ut4 => (
            vec![file(
                format!("UnrealTournament/Content/Paks/{name}-WindowsNoEditor.pak"),
                "cooked character pak",
                blocked("cooked UE4 .pak"),
            )],
            true,
            vec![],
        ),
        Game::Uc2 => (
            vec![],
            false,
            vec![
                "Unreal Championship 2 is an Xbox game; there is no PC install to write into"
                    .into(),
            ],
        ),
        Game::Ue5Project => {
            let dir = format!("Content/Unrealizer/Characters/{name}");
            (
                vec![
                    file(format!("{dir}/{name}.gltf"), "glTF scene (skeleton, skinned mesh, animations)", FileStatus::Ready),
                    file(format!("{dir}/{name}.bin"), "glTF buffers", FileStatus::Ready),
                ],
                false,
                vec!["The editor imports the glTF (Interchange) the next time it scans Content, or via Import; it is not a cooked .uasset yet".into()],
            )
        }
    };
    let ready = !files.is_empty() && files.iter().all(|f| f.status == FileStatus::Ready);
    let content_dir = match install.game {
        Game::Ut2004 => PathBuf::from(&name),
        _ => files
            .first()
            .and_then(|f| f.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_default(),
    };
    let build_steps = match install.game {
        Game::Ut2004 => ut2004::build_steps(&install.root, &name),
        _ => Vec::new(),
    };
    InstallPlan {
        game: install.game,
        root: install.root.clone(),
        character: name,
        files,
        content_dir,
        playable_after_install: playable && ready,
        build_steps,
        notes,
    }
}

/// Plan a weapon install into a game folder or UE5 project.
pub fn plan_weapon_install(install: &GameInstall, weapon: &str) -> InstallPlan {
    let name = sanitize_name(weapon);
    let file = |path: String, description: &str, status: FileStatus| PlannedFile {
        path: PathBuf::from(path),
        description: description.into(),
        status,
    };
    let (files, playable, notes): (Vec<PlannedFile>, bool, Vec<String>) = match install.game {
        Game::Ut2004 => (
            vec![
                file(
                    format!("{name}/Classes/{name}.uc"),
                    "UT2004 Weapon subclass + #exec mesh/skin import",
                    FileStatus::Ready,
                ),
                file(
                    format!("{name}/Classes/{name}Fire.uc"),
                    "weapon fire mode subclass",
                    FileStatus::Ready,
                ),
                file(
                    format!("{name}/Classes/{name}Pickup.uc"),
                    "weapon pickup subclass",
                    FileStatus::Ready,
                ),
                file(
                    format!("{name}/Models/{name}.psk"),
                    "weapon skeletal mesh (ActorX)",
                    FileStatus::Ready,
                ),
            ],
            false,
            vec!["Compile once with `ucc make` to build System/<Name>.u".into()],
        ),
        Game::Ue5Project => {
            let dir = format!("Content/Unrealizer/Weapons/{name}");
            (
                vec![
                    file(
                        format!("{dir}/{name}.gltf"),
                        "glTF weapon mesh + animations + sockets",
                        FileStatus::Ready,
                    ),
                    file(format!("{dir}/{name}.bin"), "glTF buffers", FileStatus::Ready),
                    file(
                        format!("{dir}/weapon.json"),
                        "weapon sockets, parts, and fire-mode specs",
                        FileStatus::Ready,
                    ),
                ],
                false,
                vec!["The UE5 editor imports the glTF on Content scan; sockets and fire modes live in weapon.json".into()],
            )
        }
        Game::Ut99 => (
            vec![file(
                format!("System/{name}.u"),
                "weapon package",
                blocked("UE1 weapon package"),
            )],
            true,
            vec![],
        ),
        Game::Ut3 => (
            vec![file(
                format!("UTGame/Published/CookedPC/{name}.upk"),
                "cooked UE3 weapon package",
                blocked("cooked UE3 package"),
            )],
            true,
            vec![],
        ),
        Game::Ut4 => (
            vec![file(
                format!("UnrealTournament/Content/Paks/{name}-WindowsNoEditor.pak"),
                "cooked weapon pak",
                blocked("cooked UE4 .pak"),
            )],
            true,
            vec![],
        ),
        Game::Uc2 => (
            vec![],
            false,
            vec![
                "Unreal Championship 2 is an Xbox game; there is no PC install to write into"
                    .into(),
            ],
        ),
    };
    let ready = !files.is_empty() && files.iter().all(|f| f.status == FileStatus::Ready);
    let content_dir = match install.game {
        Game::Ut2004 => PathBuf::from(&name),
        _ => files
            .first()
            .and_then(|f| f.path.parent())
            .map(Path::to_path_buf)
            .unwrap_or_default(),
    };
    let build_steps = match install.game {
        Game::Ut2004 => ut2004::build_steps(&install.root, &name),
        _ => Vec::new(),
    };
    InstallPlan {
        game: install.game,
        root: install.root.clone(),
        character: name,
        files,
        content_dir,
        playable_after_install: playable && ready,
        build_steps,
        notes,
    }
}

/// Write a plan's files. `payloads` maps each planned relative path to its
/// bytes; extra payload entries under the plan's `content_dir` (e.g.
/// `textures/*.png` next to the glTF) are written too. Nothing is written
/// unless every planned file is ready and has a payload, and existing files
/// are only replaced when `overwrite` is set.
pub fn apply_install(
    plan: &InstallPlan,
    payloads: &HashMap<PathBuf, Vec<u8>>,
    overwrite: bool,
) -> Result<Vec<PathBuf>> {
    if let Some(f) = plan.files.iter().find(|f| f.status != FileStatus::Ready) {
        return Err(ParseError::Unsupported(format!(
            "{} cannot be installed into {} yet: {}",
            plan.character,
            plan.game.display_name(),
            match &f.status {
                FileStatus::Blocked(why) => format!("{} {why}", f.path.display()),
                FileStatus::Ready => unreachable!(),
            }
        )));
    }
    if plan.files.is_empty() {
        return Err(ParseError::Unsupported(format!(
            "nothing to install into {}",
            plan.game.display_name()
        )));
    }
    for f in &plan.files {
        if !payloads.contains_key(&f.path) {
            return Err(ParseError::Unsupported(format!(
                "no data for {}",
                f.path.display()
            )));
        }
    }
    let base_dir = &plan.content_dir;
    for rel in payloads.keys() {
        let planned = plan.files.iter().any(|f| &f.path == rel);
        let inside = (planned || rel.starts_with(base_dir))
            && rel.components().all(|c| matches!(c, Component::Normal(_)));
        if !inside {
            return Err(ParseError::Unsupported(format!(
                "refusing to write {} outside {}",
                rel.display(),
                base_dir.display()
            )));
        }
        let dest = plan.root.join(rel);
        if dest.exists() && !overwrite {
            return Err(ParseError::Unsupported(format!(
                "{} already exists (pass overwrite to replace it)",
                dest.display()
            )));
        }
    }
    let mut written = Vec::new();
    let mut paths: Vec<&PathBuf> = payloads.keys().collect();
    paths.sort();
    for rel in paths {
        let dest = plan.root.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, &payloads[rel])?;
        written.push(dest);
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("unrealizer-games-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"").unwrap();
    }

    #[test]
    fn identifies_installs_by_marker_files() {
        let root = tmp("identify");
        let ut2004 = root.join("UT2004");
        touch(&ut2004.join("System/UT2004.ini"));
        let project = root.join("MyGame");
        touch(&project.join("MyGame.uproject"));
        assert_eq!(identify(&ut2004), Some(Game::Ut2004));
        assert_eq!(identify(&project), Some(Game::Ue5Project));
        assert_eq!(identify(&root), None);
    }

    #[test]
    fn finds_games_in_secondary_steam_libraries() {
        let root = tmp("steam");
        let steam = root.join("Steam");
        let lib = root.join("Games/SteamLibrary");
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::write(
            steam.join("steamapps/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\"\n{{\n\t\"0\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n\t\"1\"\n\t{{\n\t\t\"path\"\t\t\"{}\"\n\t}}\n}}\n",
                steam.display(),
                lib.display()
            ),
        )
        .unwrap();
        touch(&steam.join("steamapps/common/Unreal Tournament/System/UnrealTournament.ini"));
        touch(&lib.join("steamapps/common/Unreal Tournament 3/Binaries/UT3.exe"));
        let found = detect_installs(&[steam], &[]);
        let games: Vec<Game> = found.iter().map(|f| f.game).collect();
        assert_eq!(games, vec![Game::Ut99, Game::Ut3]);
    }

    #[test]
    fn package_versions_map_to_their_game() {
        assert_eq!(game_for_package_version(69), Some(Game::Ut99));
        assert_eq!(game_for_package_version(128), Some(Game::Ut2004));
        assert_eq!(game_for_package_version(512), Some(Game::Ut3));
        assert_eq!(game_for_package_version(151), None);
        let dir = tmp("pkgver");
        let pkg = dir.join("A.usx");
        let mut head = 0x9E2A_83C1u32.to_le_bytes().to_vec();
        head.extend_from_slice(&128u16.to_le_bytes());
        head.extend_from_slice(&29u16.to_le_bytes());
        std::fs::write(&pkg, &head).unwrap();
        assert_eq!(package_game(&pkg), Some(Game::Ut2004));
        std::fs::write(&pkg, b"[Public]\n").unwrap();
        assert_eq!(package_game(&pkg), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn legacy_games_are_planned_but_blocked() {
        let plan = plan_character_install(
            &GameInstall {
                game: Game::Ut3,
                root: "/g".into(),
            },
            "Night Merc!",
        );
        assert_eq!(plan.character, "Night_Merc_");
        assert!(!plan.is_installable());
        assert!(!plan.playable_after_install);
        assert!(plan.files[0].path.ends_with("CustomChars/Night_Merc_.upk"));
        let err = apply_install(&plan, &HashMap::new(), false).unwrap_err();
        assert!(err.to_string().contains("cooked UE3"));
    }

    #[test]
    fn ut2004_plan_needs_a_build_step() {
        let plan = plan_character_install(
            &GameInstall {
                game: Game::Ut2004,
                root: "/g".into(),
            },
            "NightMerc",
        );
        assert!(plan.is_installable());
        assert!(!plan.playable_after_install);
        assert_eq!(plan.content_dir, PathBuf::from("NightMerc"));
        assert!(plan.build_steps.iter().any(|s| s.contains("ucc make")));
    }

    #[test]
    fn ue5_install_writes_inside_the_character_folder_only() {
        let root = tmp("ue5");
        let install = GameInstall {
            game: Game::Ue5Project,
            root: root.clone(),
        };
        let plan = plan_character_install(&install, "Mix");
        assert!(plan.is_installable());
        let dir = PathBuf::from("Content/Unrealizer/Characters/Mix");
        let mut payloads = HashMap::from([
            (dir.join("Mix.gltf"), b"{}".to_vec()),
            (dir.join("Mix.bin"), vec![0u8; 4]),
            (dir.join("textures/Skin.png"), vec![1u8]),
        ]);
        let written = apply_install(&plan, &payloads, false).unwrap();
        assert_eq!(written.len(), 3);
        assert!(root.join(dir.join("textures/Skin.png")).exists());
        // Second run refuses to clobber without overwrite.
        assert!(apply_install(&plan, &payloads, false).is_err());
        assert!(apply_install(&plan, &payloads, true).is_ok());
        payloads.insert(PathBuf::from("Content/../../evil"), vec![]);
        assert!(apply_install(&plan, &payloads, true)
            .unwrap_err()
            .to_string()
            .contains("refusing"));
    }

    #[test]
    fn weapon_install_plans_cover_ut2004_ue5_and_blocked_games() {
        let ut2004 = plan_weapon_install(
            &GameInstall {
                game: Game::Ut2004,
                root: "/g".into(),
            },
            "Rocket CAR!",
        );
        assert_eq!(ut2004.character, "Rocket_CAR_");
        assert!(ut2004.is_installable());
        assert!(!ut2004.playable_after_install);
        assert!(ut2004
            .files
            .iter()
            .any(|f| f.path == PathBuf::from("Rocket_CAR_/Classes/Rocket_CAR_Fire.uc")));

        let ue5 = plan_weapon_install(
            &GameInstall {
                game: Game::Ue5Project,
                root: "/proj".into(),
            },
            "PulseRifle",
        );
        assert!(ue5.is_installable());
        assert_eq!(
            ue5.content_dir,
            PathBuf::from("Content/Unrealizer/Weapons/PulseRifle")
        );

        let ut99 = plan_weapon_install(
            &GameInstall {
                game: Game::Ut99,
                root: "/old".into(),
            },
            "PulseRifle",
        );
        assert!(!ut99.is_installable());
    }
}
