//! Compiling with the game's own compiler: `ucc make` for UE1/UE2,
//! `UT3.exe make` for UE3. Unrealizer never ships a compiler; it lays out
//! the mod the way the game expects, registers the package in the game's
//! ini, runs the tool (through Wine on Linux/macOS, since the Steam builds
//! are Windows-only) and turns its log into clickable diagnostics.
//!
//! The UE1/UE2 layout and `EditPackages` rule are long-documented modding
//! practice; the UE3 user-folder layout follows UT3's documented mod setup.
//! None of it has been run against a real install from this code yet.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::games::{Game, GameInstall};

use super::Dialect;

/// UT3's Steam app id, for finding its Proton/Wine prefix.
const UT3_STEAM_APP_ID: &str = "13210";

/// Stock UE1/UE2/UE3 packages that must never be deleted or overwritten by
/// an Unrealizer compile.
const STOCK_PACKAGES: &[&str] = &[
    "Core",
    "Engine",
    "Editor",
    "Fire",
    "IpDrv",
    "UWeb",
    "Botpack",
    "UnrealShare",
    "UnrealI",
    "UPak",
    "GUI2K4",
    "Gameplay",
    "UnrealGame",
    "XInterface",
    "XGame",
    "XWeapons",
    "XEffects",
    "XPickups",
    "XAdmin",
    "XVoting",
    "XWebAdmin",
    "UT2k4Assault",
    "UT2k4AssaultFull",
    "Onslaught",
    "OnslaughtBP",
    "OnslaughtFull",
    "BonusPack",
    "SkaarjPack",
    "SkaarjPack_rc",
    "Vehicles",
    "UTClassic",
    "WebAdmin",
    "UTV2004c",
    "UTV2004s",
    "StreamlineFX",
    "UTGame",
    "UTEditor",
];

fn is_reserved_package(package: &str) -> bool {
    STOCK_PACKAGES
        .iter()
        .any(|s| s.eq_ignore_ascii_case(package))
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompilePlan {
    pub game: Game,
    pub dialect: Dialect,
    pub package: String,
    /// Where the package's `.uc` files go (`<root>/<Pkg>/Classes`).
    pub classes_dir: PathBuf,
    /// The compiled package; deleted before `make` because `make` only
    /// rebuilds packages that are missing.
    pub output: PathBuf,
    /// Ini that must list the package, and the line to add.
    pub ini: PathBuf,
    pub ini_section: &'static str,
    pub ini_line: String,
    /// The compiler, and what to launch it with (Wine) if it isn't native.
    pub compiler: PathBuf,
    pub launcher: Option<PathBuf>,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
    /// Plain-language problems that stop the plan from running.
    pub problems: Vec<String>,
}

impl CompilePlan {
    pub fn can_run(&self) -> bool {
        self.problems.is_empty()
    }

    /// The command line as the user would type it.
    pub fn command_line(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(l) = &self.launcher {
            parts.push(l.display().to_string());
        }
        parts.push(self.compiler.display().to_string());
        parts.extend(self.args.iter().cloned());
        parts.join(" ")
    }
}

/// Plan a compile of `package` for an installed game.
pub fn plan(install: &GameInstall, package: &str) -> Result<CompilePlan, String> {
    if is_reserved_package(package) {
        return Err(format!(
            "Refusing to compile over stock game package `{package}` — choose a custom mod name."
        ));
    }
    let root = &install.root;
    let mut problems = Vec::new();
    let launcher = if cfg!(windows) {
        None
    } else {
        let wine = find_on_path("wine");
        wine.or_else(|| {
            problems.push(
                "Wine is not installed. The Steam versions of these games ship Windows-only compilers, \
                 so Unrealizer runs them through Wine (install the `wine` package)."
                    .to_string(),
            );
            Some(PathBuf::from("wine"))
        })
    };
    let plan = match install.game {
        Game::Ut99 | Game::Ut2004 => {
            let system = root.join("System");
            let (ini, dialect) = if install.game == Game::Ut99 {
                (system.join("UnrealTournament.ini"), Dialect::Ue1)
            } else {
                (system.join("UT2004.ini"), Dialect::Ue2)
            };
            let compiler = find_file(&system, &["UCC.exe", "ucc.exe"])
                .unwrap_or_else(|| system.join("UCC.exe"));
            if !compiler.is_file() {
                problems.push(format!("No UCC.exe in {}.", system.display()));
            }
            CompilePlan {
                game: install.game,
                dialect,
                package: package.to_string(),
                classes_dir: root.join(package).join("Classes"),
                output: system.join(format!("{package}.u")),
                ini,
                ini_section: "Editor.EditorEngine",
                ini_line: format!("EditPackages={package}"),
                compiler,
                launcher,
                args: vec!["make".into()],
                working_dir: system,
                problems,
            }
        }
        Game::Ut3 => {
            let user = ut3_user_dir(root).ok_or_else(|| {
                "Couldn't find UT3's user folder (My Games/Unreal Tournament 3/UTGame). Start the game once so it creates it."
                    .to_string()
            })?;
            let compiler = root.join("Binaries").join("UT3.exe");
            if !compiler.is_file() {
                problems.push(format!(
                    "No UT3.exe in {}.",
                    root.join("Binaries").display()
                ));
            }
            CompilePlan {
                game: install.game,
                dialect: Dialect::Ue3,
                package: package.to_string(),
                classes_dir: user.join("Src").join(package).join("Classes"),
                output: user
                    .join("Unpublished/CookedPC/Script")
                    .join(format!("{package}.u")),
                ini: user.join("Config/UTEditor.ini"),
                ini_section: "ModPackages",
                ini_line: format!("ModPackages={package}"),
                compiler,
                launcher,
                args: vec!["make".into(), "-unattended".into()],
                working_dir: root.join("Binaries"),
                problems,
            }
        }
        g => {
            return Err(format!(
                "{} has no UnrealScript compiler.",
                g.display_name()
            ))
        }
    };
    Ok(plan)
}

/// Is the package listed in the plan's ini section?
pub fn is_registered(plan: &CompilePlan) -> bool {
    std::fs::read_to_string(&plan.ini)
        .map(|t| ini_section_has(&t, plan.ini_section, &plan.ini_line))
        .unwrap_or(false)
}

/// Add the package line to the end of the ini section, after a `.bak`
/// backup. Returns false if it was already there.
pub fn register(plan: &CompilePlan) -> std::io::Result<bool> {
    let bytes = std::fs::read(&plan.ini)?;
    let text: String = bytes.iter().map(|&b| b as char).collect();
    if ini_section_has(&text, plan.ini_section, &plan.ini_line) {
        return Ok(false);
    }
    let updated = ini_add_line(&text, plan.ini_section, &plan.ini_line);
    std::fs::write(plan.ini.with_extension("ini.bak"), &bytes)?;
    let out: Vec<u8> = updated.chars().map(|c| c as u32 as u8).collect();
    std::fs::write(&plan.ini, out)?;
    Ok(true)
}

fn ini_section_has(text: &str, section: &str, line: &str) -> bool {
    let mut inside = false;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            inside = t
                .trim_matches(|c| c == '[' || c == ']')
                .eq_ignore_ascii_case(section);
        } else if inside && t.eq_ignore_ascii_case(line) {
            return true;
        }
    }
    false
}

/// Insert `line` after the last non-blank line of `[section]`, creating the
/// section if missing. Keeps the file's line endings.
fn ini_add_line(text: &str, section: &str, line: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split(nl).collect();
    let start = lines.iter().position(|l| {
        l.trim().starts_with('[')
            && l.trim()
                .trim_matches(|c| c == '[' || c == ']')
                .eq_ignore_ascii_case(section)
    });
    let Some(start) = start else {
        let mut out = text.trim_end().to_string();
        out.push_str(&format!("{nl}{nl}[{section}]{nl}{line}{nl}"));
        return out;
    };
    let end = lines[start + 1..]
        .iter()
        .position(|l| l.trim().starts_with('['))
        .map_or(lines.len(), |p| start + 1 + p);
    let last = (start..end)
        .rev()
        .find(|&i| !lines[i].trim().is_empty())
        .unwrap_or(start);
    let mut out: Vec<&str> = lines[..=last].to_vec();
    out.push(line);
    out.extend_from_slice(&lines[last + 1..]);
    out.join(nl)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub severity: Severity,
    /// The `.uc` file named in the log (as the game wrote it, often a
    /// Windows path), and its class name.
    pub file: String,
    pub class: String,
    pub line: usize,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct CompileResult {
    pub success: bool,
    pub log: String,
    pub diagnostics: Vec<Diagnostic>,
}

/// Run the plan. Blocking; call it off the UI thread.
pub fn run(plan: &CompilePlan) -> std::io::Result<CompileResult> {
    if is_reserved_package(&plan.package) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!(
                "refusing to delete/compile reserved stock package `{}`",
                plan.package
            ),
        ));
    }
    let backup = plan
        .output
        .is_file()
        .then(|| std::fs::read(&plan.output))
        .transpose()?;
    if plan.output.is_file() {
        std::fs::remove_file(&plan.output)?;
    }
    let mut cmd = match &plan.launcher {
        Some(l) => {
            let mut c = Command::new(l);
            c.arg(&plan.compiler);
            c
        }
        None => Command::new(&plan.compiler),
    };
    let out = cmd
        .args(&plan.args)
        .current_dir(&plan.working_dir)
        .env("WINEDEBUG", "-all")
        .output();
    let out = match out {
        Ok(o) => o,
        Err(e) => {
            if let Some(bytes) = backup {
                let _ = std::fs::write(&plan.output, bytes);
            }
            return Err(e);
        }
    };
    let mut log = String::from_utf8_lossy(&out.stdout).into_owned();
    log.push_str(&String::from_utf8_lossy(&out.stderr));
    let diagnostics = parse_diagnostics(&log);
    let failed_text =
        log.to_ascii_lowercase().contains("failure") || log.contains("Compile aborted");
    let success = out.status.success()
        && plan.output.is_file()
        && !failed_text
        && !diagnostics.iter().any(|d| d.severity == Severity::Error);
    if !success && !plan.output.exists() {
        if let Some(bytes) = backup {
            let _ = std::fs::write(&plan.output, bytes);
        }
    }
    Ok(CompileResult {
        success,
        log,
        diagnostics,
    })
}

/// Pull `File.uc(Line) : Error, message` lines out of a compiler log. Both
/// UE1/UE2 `ucc make` and UE3 `make` use this shape; UE1 sometimes prefixes
/// it with `Error: `.
pub fn parse_diagnostics(log: &str) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for raw in log.lines() {
        let line = raw.trim();
        let lower = line.to_ascii_lowercase();
        let Some(uc) = lower.find(".uc(") else {
            continue;
        };
        let after = &line[uc + 4..];
        let Some(close) = after.find(')') else {
            continue;
        };
        let Ok(line_no) = after[..close].trim().parse::<usize>() else {
            continue;
        };
        let file_start = line[..uc].rfind([' ', '\t']).map_or(0, |p| p + 1);
        let file = line[file_start..uc + 3].to_string();
        let class = file
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&file)
            .trim_end_matches(".uc")
            .trim_end_matches(".UC")
            .to_string();
        let rest = after[close + 1..].trim_start_matches([' ', ':']).trim();
        let rest_lower = rest.to_ascii_lowercase();
        let prefix_lower = lower[..file_start].to_string();
        let (severity, message) = if let Some(m) = strip_word(rest, &rest_lower, "error") {
            (Severity::Error, m)
        } else if let Some(m) = strip_word(rest, &rest_lower, "warning") {
            (Severity::Warning, m)
        } else if prefix_lower.contains("warning") {
            (Severity::Warning, rest.to_string())
        } else {
            (Severity::Error, rest.to_string())
        };
        out.push(Diagnostic {
            severity,
            file,
            class,
            line: line_no,
            message,
        });
    }
    out
}

fn strip_word(rest: &str, rest_lower: &str, word: &str) -> Option<String> {
    rest_lower.starts_with(word).then(|| {
        rest[word.len()..]
            .trim_start_matches([',', ':', ' '])
            .to_string()
    })
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    })
}

fn find_file(dir: &Path, names: &[&str]) -> Option<PathBuf> {
    names.iter().map(|n| dir.join(n)).find(|p| p.is_file())
}

/// `My Games/Unreal Tournament 3/UTGame`: Windows Documents, or the Proton
/// prefix next to the Steam library on Linux.
fn ut3_user_dir(root: &Path) -> Option<PathBuf> {
    let rel = Path::new("My Games/Unreal Tournament 3/UTGame");
    let mut candidates = Vec::new();
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        candidates.push(PathBuf::from(profile).join("Documents").join(rel));
    }
    // <library>/steamapps/common/Unreal Tournament 3 -> <library>/steamapps/compatdata/13210
    if let Some(steamapps) = root.parent().and_then(Path::parent) {
        candidates.push(
            steamapps
                .join("compatdata")
                .join(UT3_STEAM_APP_ID)
                .join("pfx/drive_c/users/steamuser/Documents")
                .join(rel),
        );
    }
    candidates.into_iter().find(|p| p.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ue2_and_ue1_logs() {
        let log = "Analyzing...\n\
            C:\\UT2004\\MyMod\\Classes\\MyGun.uc(42) : Error, Bad or missing expression in 'If'\n\
            Error: C:\\UnrealTournament\\Foo\\Classes\\FooMut.uc(7) : Error, Unrecognized type 'Weapn'\n\
            /opt/mods/MyMod/Classes/X.uc(3) : Warning, Unused local 'i'\n\
            Compile aborted due to errors.\n";
        let d = parse_diagnostics(log);
        assert_eq!(d.len(), 3);
        assert_eq!(d[0].class, "MyGun");
        assert_eq!(d[0].line, 42);
        assert_eq!(d[0].severity, Severity::Error);
        assert_eq!(d[0].message, "Bad or missing expression in 'If'");
        assert_eq!(d[1].class, "FooMut");
        assert_eq!(d[1].message, "Unrecognized type 'Weapn'");
        assert_eq!(d[2].severity, Severity::Warning);
        assert_eq!(d[2].file, "/opt/mods/MyMod/Classes/X.uc");
    }

    #[test]
    fn ini_editing_keeps_order_and_line_endings() {
        let ini = "[Engine.Engine]\r\nA=1\r\n\r\n[Editor.EditorEngine]\r\nEditPackages=Core\r\nEditPackages=Engine\r\n\r\n[Other]\r\nB=2\r\n";
        assert!(!ini_section_has(
            ini,
            "Editor.EditorEngine",
            "EditPackages=MyMod"
        ));
        let out = ini_add_line(ini, "Editor.EditorEngine", "EditPackages=MyMod");
        assert!(out.contains("EditPackages=Engine\r\nEditPackages=MyMod\r\n\r\n[Other]"));
        assert!(ini_section_has(
            &out,
            "editor.editorengine",
            "editpackages=mymod"
        ));
        let out = ini_add_line("[A]\nx=1\n", "ModPackages", "ModPackages=Foo");
        assert!(out.ends_with("[ModPackages]\nModPackages=Foo\n"));
    }

    #[test]
    fn plans_ut2004_layout() {
        let dir = std::env::temp_dir().join(format!("unrealizer-ucc-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("System")).unwrap();
        std::fs::write(dir.join("System/UCC.exe"), b"").unwrap();
        let install = GameInstall {
            game: Game::Ut2004,
            root: dir.clone(),
        };
        let p = plan(&install, "MyMod").unwrap();
        assert_eq!(p.dialect, Dialect::Ue2);
        assert_eq!(p.classes_dir, dir.join("MyMod/Classes"));
        assert_eq!(p.output, dir.join("System/MyMod.u"));
        assert_eq!(p.ini_line, "EditPackages=MyMod");
        assert!(p.command_line().contains("make"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
