//! `batch <dir>`: convert every package under a game install or mod folder.
//!
//! The parent walks the folder, reads each package's header and tables
//! in-process (cheap, and enough to explain unreadable files), then hands
//! each readable package to a `batch-package` child process. A child that
//! crashes or hangs on an odd community package only costs that package;
//! the batch carries on and the report says what happened.

use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::sound::read_sound_export;
use unrealizer_core::convert::map::{default_search_dirs, expand_search_dir, PackageSearch};
use unrealizer_core::diagnose::{self, export_kinds, ExportKind, PackageContents, Problem};
use unrealizer_core::games::{game_for_package_version, install_search_dirs, Game};
use unrealizer_core::package::{EngineGeneration, Package};

/// Options for [`run`].
pub struct BatchOptions {
    pub check_only: bool,
    pub search: Vec<PathBuf>,
    pub jobs: Option<usize>,
    pub timeout: Duration,
    pub json: bool,
}

#[derive(Serialize)]
struct BatchReport {
    tool_version: &'static str,
    source: String,
    output: String,
    check_only: bool,
    seconds: f64,
    summary: Summary,
    packages: Vec<PackageReport>,
}

#[derive(Serialize, Default)]
struct Summary {
    packages: usize,
    converted: usize,
    partial: usize,
    failed: usize,
    unreadable: usize,
    nothing_to_convert: usize,
    readable: usize,
    files_written: usize,
}

#[derive(Serialize)]
struct PackageReport {
    /// Path relative to the scanned folder.
    path: String,
    bytes: u64,
    /// `converted`, `partial`, `failed`, `unreadable`, `nothing-to-convert`,
    /// or `readable` (with `--check`).
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    contents: Option<PackageContents>,
    /// Packages this one imports that weren't found in the scanned or
    /// `--search` folders.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    missing_dependencies: Vec<String>,
    /// Files written, relative to the batch output folder.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    problems: Vec<Problem>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

/// What a `batch-package` child prints as its last stdout line.
#[derive(Serialize, Deserialize, Default)]
struct WorkerResult {
    problems: Vec<WorkerProblem>,
    notes: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct WorkerProblem {
    summary: String,
    technical: Option<String>,
}

pub fn run(source: &Path, output: &Path, opts: &BatchOptions) -> anyhow::Result<()> {
    let started = Instant::now();
    if super::ue45::using_game()
        || unrealizer_core::archive::vfs::is_archive(source)
        || (has_archives(source) && scan(source).map(|v| v.is_empty()).unwrap_or(false))
    {
        return run_archives(source, output, opts, started);
    }
    let files = scan(source)?;
    if files.is_empty() {
        bail!(
            "no Unreal packages found under {} (looked for: {})",
            source.display(),
            diagnose::PACKAGE_EXTENSIONS.join(", ")
        );
    }
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    let output = output
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", output.display()))?;

    // Package names available to satisfy imports: everything scanned plus
    // whatever sits in the --search folders.
    let mut known: Vec<String> = files.iter().map(|f| package_name(f)).collect();
    for dir in &opts.search {
        known.extend(package_names_in(&expand_search_dir(dir)));
    }
    known.sort();
    known.dedup();
    // Stock packages of this machine's game installs, which the converters
    // fall back to (`default_search_dirs`), per game.
    let installed: Vec<(Game, Vec<String>)> = [Game::Ut99, Game::Ut2004, Game::Ut3]
        .into_iter()
        .map(|g| {
            let mut names = package_names_in(&install_search_dirs(g));
            names.sort();
            (g, names)
        })
        .collect();

    let jobs = opts
        .jobs
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
        .clamp(1, files.len());
    let exe = std::env::current_exe().context("failed to locate the unrealizer executable")?;
    let total = files.len();
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let reports: Vec<Mutex<Option<PackageReport>>> =
        files.iter().map(|_| Mutex::new(None)).collect();

    eprintln!(
        "{} {} package(s) under {} with {jobs} worker(s)",
        if opts.check_only {
            "Checking"
        } else {
            "Converting"
        },
        total,
        source.display()
    );
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(file) = files.get(i) else { break };
                let report = process(&exe, source, file, &output, &known, &installed, opts);
                let n = done.fetch_add(1, Ordering::Relaxed) + 1;
                eprintln!(
                    "[{n:>width$}/{total}] {}",
                    progress_line(&report),
                    width = total.to_string().len()
                );
                *reports[i].lock().unwrap() = Some(report);
            });
        }
    });

    let packages: Vec<PackageReport> = reports
        .into_iter()
        .map(|m| m.into_inner().unwrap().expect("every package is processed"))
        .collect();
    let mut summary = Summary {
        packages: packages.len(),
        ..Summary::default()
    };
    for p in &packages {
        summary.files_written += p.outputs.len();
        match p.status {
            "converted" => summary.converted += 1,
            "partial" => summary.partial += 1,
            "failed" => summary.failed += 1,
            "unreadable" => summary.unreadable += 1,
            "nothing-to-convert" => summary.nothing_to_convert += 1,
            _ => summary.readable += 1,
        }
    }
    let report = BatchReport {
        tool_version: env!("CARGO_PKG_VERSION"),
        source: source.display().to_string(),
        output: output.display().to_string(),
        check_only: opts.check_only,
        seconds: (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        summary,
        packages,
    };
    let report_path = output.join("batch-report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)
        .with_context(|| format!("failed to write {}", report_path.display()))?;

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_summary(&report, &report_path);
    }
    Ok(())
}

fn has_archives(root: &Path) -> bool {
    if root.is_file() {
        return unrealizer_core::archive::vfs::is_archive(root);
    }
    let mut stack = vec![(root.to_path_buf(), 0)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && depth < 8 {
                stack.push((p, depth + 1));
            } else if unrealizer_core::archive::vfs::is_archive(&p) {
                return true;
            }
        }
    }
    false
}

/// `batch` over UE4/UE5 archives (`--game`, or a folder holding .pak/.utoc):
/// every static/skeletal mesh to glTF and every Texture2D to PNG, in
/// process, mirroring the package paths under `output`.
fn run_archives(
    source: &Path,
    output: &Path,
    opts: &BatchOptions,
    started: Instant,
) -> anyhow::Result<()> {
    let prev_ver = unrealizer_core::package::ue_version::default_version();
    let opened;
    let g = match super::ue45::game()? {
        Some(g) => g,
        None => {
            opened = unrealizer_core::archive::GameFiles::open(
                &[source.to_path_buf()],
                super::ue45::key()?,
            )
            .with_context(|| format!("failed to open the archives under {}", source.display()))?;
            if prev_ver.is_none() && opened.detect_ut4() {
                unrealizer_core::package::ue_version::set_default(Some(
                    unrealizer_core::package::ue_version::UT4,
                ));
            }
            &opened
        }
    };
    let res = run_archives_inner(source, g, output, opts, started);
    unrealizer_core::package::ue_version::set_default(prev_ver);
    res
}

fn run_archives_inner(
    source: &Path,
    g: &unrealizer_core::archive::GameFiles,
    output: &Path,
    opts: &BatchOptions,
    started: Instant,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(output)
        .with_context(|| format!("failed to create {}", output.display()))?;
    let output = output
        .canonicalize()
        .with_context(|| format!("failed to resolve {}", output.display()))?;
    let packages = g.packages();
    eprintln!(
        "{} {} package(s) in {} archive(s) under {}",
        if opts.check_only {
            "Checking"
        } else {
            "Converting"
        },
        packages.len(),
        g.archive_count(),
        source.display()
    );
    let total = packages.len();
    let mut reports = Vec::with_capacity(total);
    for (n, path) in packages.iter().enumerate() {
        let mut rep = PackageReport {
            path: path.to_string(),
            bytes: 0,
            status: "nothing-to-convert",
            engine: Some("UE4/UE5".into()),
            contents: None,
            missing_dependencies: Vec::new(),
            outputs: Vec::new(),
            problems: Vec::new(),
            notes: Vec::new(),
        };
        let loaded = match catch_unwind(AssertUnwindSafe(|| g.load_package(path))) {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => {
                rep.status = "unreadable";
                rep.notes.push(e.to_string());
                reports.push(rep);
                continue;
            }
            Err(_) => {
                rep.status = "unreadable";
                rep.notes.push("the reader crashed on this package".into());
                reports.push(rep);
                continue;
            }
        };
        rep.bytes = loaded.data.len() as u64;
        let classes: Vec<String> = loaded
            .package
            .exports
            .iter()
            .map(|e| export_class_name(&loaded.package, e))
            .collect();
        let mesh = classes
            .iter()
            .any(|c| c == "StaticMesh" || c == "SkeletalMesh");
        let texture = classes.iter().any(|c| c == "Texture2D");
        let sound = classes.iter().any(|c| c == "SoundWave");
        if opts.check_only {
            rep.status = "readable";
        } else if mesh || texture || sound {
            let Some(safe_path) = unrealizer_core::archive::sanitize_archive_path(path) else {
                rep.status = "failed";
                rep.notes.push(format!("unsafe archive path `{path}`"));
                reports.push(rep);
                continue;
            };
            let stem = &safe_path[..safe_path.rfind('.').unwrap_or(safe_path.len())];
            let out = output.join(stem);
            let result = catch_unwind(AssertUnwindSafe(|| -> anyhow::Result<Vec<PathBuf>> {
                std::fs::create_dir_all(out.parent().unwrap_or(&output))?;
                if mesh {
                    let m = super::ue45::read_mesh(&loaded)?;
                    let mut os = out.as_os_str().to_os_string();
                    os.push(".gltf");
                    let gltf = PathBuf::from(os);
                    super::export_mesh::write_gltf(&m, &gltf)?;
                    Ok(vec![gltf])
                } else if texture {
                    // The first Texture2D keeps the package's name; further
                    // ones (font pages) get `<package>_<texture>.png`.
                    let names: Vec<&str> = loaded
                        .package
                        .exports
                        .iter()
                        .zip(&classes)
                        .filter(|(_, c)| *c == "Texture2D")
                        .map(|(e, _)| e.object_name.as_str())
                        .collect();
                    let mut pngs = Vec::with_capacity(names.len());
                    for (i, name) in names.iter().enumerate() {
                        let t = super::ue45::read_texture(&loaded, Some(name))?;
                        let mut os = out.as_os_str().to_os_string();
                        if i > 0 {
                            os.push(format!("_{}", safe_name(name)));
                        }
                        os.push(".png");
                        let png = PathBuf::from(os);
                        std::fs::write(
                            &png,
                            unrealizer_core::export::png::encode_texture_png(&t)?,
                        )?;
                        pngs.push(png);
                    }
                    Ok(pngs)
                } else {
                    let s = unrealizer_core::assets::sound::read_first_sound_with_bulk(
                        &loaded.package,
                        &loaded.data,
                        loaded.bulk.as_deref(),
                    )?;
                    let mut os = out.as_os_str().to_os_string();
                    os.push(".");
                    os.push(s.format.extension());
                    let dest = PathBuf::from(os);
                    std::fs::write(&dest, &s.data)?;
                    Ok(vec![dest])
                }
            }));
            match result {
                Ok(Ok(files)) => {
                    rep.status = "converted";
                    for file in files {
                        if let Ok(rel) = file.strip_prefix(&output) {
                            rep.outputs.push(rel.display().to_string());
                        }
                    }
                }
                Ok(Err(e)) => {
                    rep.status = "failed";
                    rep.notes.push(format!("{e:#}"));
                }
                Err(_) => {
                    rep.status = "failed";
                    rep.notes.push("the reader crashed on this package".into());
                }
            }
        }
        eprintln!(
            "[{:>width$}/{total}] {} {}",
            n + 1,
            rep.status,
            rep.path,
            width = total.to_string().len()
        );
        reports.push(rep);
    }
    let mut summary = Summary {
        packages: reports.len(),
        ..Summary::default()
    };
    for p in &reports {
        summary.files_written += p.outputs.len();
        match p.status {
            "converted" => summary.converted += 1,
            "failed" => summary.failed += 1,
            "unreadable" => summary.unreadable += 1,
            "nothing-to-convert" => summary.nothing_to_convert += 1,
            _ => summary.readable += 1,
        }
    }
    let report = BatchReport {
        tool_version: env!("CARGO_PKG_VERSION"),
        source: source.display().to_string(),
        output: output.display().to_string(),
        check_only: opts.check_only,
        seconds: (started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
        summary,
        packages: reports,
    };
    let report_path = output.join("batch-report.json");
    std::fs::write(&report_path, serde_json::to_string_pretty(&report)?)
        .with_context(|| format!("failed to write {}", report_path.display()))?;
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_summary(&report, &report_path);
    }
    Ok(())
}

/// Every package file under `root` (or `root` itself), sorted.
fn scan(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    if root.is_file() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let entries =
            std::fs::read_dir(&dir).with_context(|| format!("failed to read {}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                stack.push(path);
            } else if diagnose::is_package_path(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// `Textures/Foo.utx.uz2` -> `foo`.
fn package_name(path: &Path) -> String {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.split('.').next().unwrap_or(name).to_ascii_lowercase()
}

/// Names of the package files directly in each of `dirs`.
fn package_names_in(dirs: &[PathBuf]) -> Vec<String> {
    dirs.iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|entries| entries.flatten().map(|e| e.path()))
        .filter(|p| diagnose::is_package_path(p))
        .map(|p| package_name(&p))
        .collect()
}

fn relative(root: &Path, file: &Path) -> PathBuf {
    match file.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_path_buf(),
        _ => PathBuf::from(file.file_name().unwrap_or_default()),
    }
}

fn process(
    exe: &Path,
    root: &Path,
    file: &Path,
    output: &Path,
    known: &[String],
    installed: &[(Game, Vec<String>)],
    opts: &BatchOptions,
) -> PackageReport {
    let rel = relative(root, file);
    let mut report = PackageReport {
        path: rel.display().to_string(),
        bytes: std::fs::metadata(file).map(|m| m.len()).unwrap_or(0),
        status: "unreadable",
        engine: None,
        contents: None,
        missing_dependencies: Vec::new(),
        outputs: Vec::new(),
        problems: Vec::new(),
        notes: Vec::new(),
    };

    let opened = catch_unwind(AssertUnwindSafe(|| {
        diagnose::open_package(file).map(|(pkg, _)| {
            let contents = PackageContents::of(&pkg);
            let deps = if matches!(
                pkg.header.generation,
                EngineGeneration::Ue1 | EngineGeneration::Ue2 | EngineGeneration::Ue3
            ) {
                diagnose::dependencies(&pkg)
            } else {
                Vec::new()
            };
            let engine = format!(
                "{} v{}{}",
                pkg.header.generation,
                pkg.header.version,
                if pkg.header.licensee_version != 0 {
                    format!("/{}", pkg.header.licensee_version)
                } else {
                    String::new()
                }
            );
            let game = game_for_package_version(pkg.header.version);
            (contents, deps, engine, game)
        })
    }));
    let (contents, deps, engine, game) = match opened {
        Ok(Ok(x)) => x,
        Ok(Err(problem)) => {
            // The way out (e.g. `unrealizer unpack` for a UMOD) goes in the
            // notes too, so the JSON says what to do without the console.
            let umod = file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                ["umod", "ut4mod", "ut2mod"]
                    .iter()
                    .any(|u| e.eq_ignore_ascii_case(u))
            });
            if umod {
                report.notes.push(format!(
                    "UMOD installer: run `unrealizer unpack \"{}\" -o <dir>`, then batch that folder.",
                    file.display()
                ));
            } else if let Some(hint) = &problem.hint {
                report.notes.push(hint.clone());
            }
            report.problems.push(problem);
            return report;
        }
        Err(_) => {
            report.problems.push(crash_problem("reading this package"));
            return report;
        }
    };
    let own = package_name(file);
    let stock: &[String] = installed
        .iter()
        .find(|(g, _)| Some(*g) == game)
        .map_or(&[], |(_, names)| names);
    report.missing_dependencies = deps
        .into_iter()
        .filter(|d| {
            let d = d.to_ascii_lowercase();
            d != own && known.binary_search(&d).is_err() && stock.binary_search(&d).is_err()
        })
        .collect();
    if !report.missing_dependencies.is_empty() {
        report.notes.push(
            "Some packages this one needs weren't found; textures or meshes from them may be missing. Point --search at the game's folders to fix that."
                .to_string(),
        );
    }
    report.engine = Some(engine);
    let convertible = has_convertible(&contents);
    report.contents = Some(contents);

    if opts.check_only {
        report.status = "readable";
        return report;
    }
    if !convertible {
        report.status = "nothing-to-convert";
        return report;
    }

    let dest = output.join(&rel);
    let worker = run_worker(exe, file, &dest, &opts.search, opts.timeout);
    report.outputs = list_files(&dest)
        .into_iter()
        .filter_map(|p| p.strip_prefix(output).ok().map(|r| r.display().to_string()))
        .collect();
    match worker {
        Ok(result) => {
            report.notes.extend(result.notes);
            report
                .problems
                .extend(result.problems.into_iter().map(|p| Problem {
                    summary: p.summary,
                    hint: None,
                    technical: p.technical,
                }));
        }
        Err(problem) => report.problems.push(problem),
    }
    // Each failed item and why, in the notes as well as `problems`.
    for p in &report.problems {
        report.notes.push(match &p.technical {
            Some(why) => format!("{} Reason: {why}", p.summary),
            None => p.summary.clone(),
        });
    }
    report.status = match (report.outputs.is_empty(), report.problems.is_empty()) {
        (false, true) => "converted",
        (false, false) => "partial",
        (true, false) => "failed",
        // Everything in it was skipped as unsupported; the notes say why.
        (true, true) => "nothing-to-convert",
    };
    report
}

fn has_convertible(c: &PackageContents) -> bool {
    !(c.maps.is_empty()
        && c.skeletal_meshes.is_empty()
        && c.vertex_meshes.is_empty()
        && c.static_meshes.is_empty()
        && c.textures.is_empty()
        && c.sounds.is_empty())
}

fn crash_problem(what: &str) -> Problem {
    Problem {
        summary: format!(
            "Unrealizer crashed while {what}. This is a bug in Unrealizer, not your file."
        ),
        hint: Some(
            "Open an issue on the Unrealizer repository with the game name and this report.".into(),
        ),
        technical: None,
    }
}

/// Run `batch-package` on one file in a child process, with a time limit.
fn run_worker(
    exe: &Path,
    file: &Path,
    dest: &Path,
    search: &[PathBuf],
    timeout: Duration,
) -> Result<WorkerResult, Problem> {
    let mut cmd = Command::new(exe);
    cmd.arg("batch-package").arg(file).arg("-o").arg(dest);
    for dir in search {
        cmd.arg("--search").arg(dir);
    }
    if let Some(ue) = unrealizer_core::package::ue_version::default_version() {
        cmd.env("UNREALIZER_UE_VERSION", ue.to_string());
    }
    if let Some(usmap) = unrealizer_core::assets::ue45::usmap::default_path() {
        cmd.env("UNREALIZER_USMAP", usmap);
    }
    cmd.env("RUST_BACKTRACE", "0")
        .env("RUST_LIB_BACKTRACE", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| Problem {
        summary: "Couldn't start a converter process.".into(),
        hint: None,
        technical: Some(e.to_string()),
    })?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let stdout = drain(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = drain(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break None,
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();

    let Some(status) = status else {
        return Err(Problem {
            summary: format!(
                "Converting this package took longer than {} seconds, so it was stopped.",
                timeout.as_secs()
            ),
            hint: Some(
                "Re-run with a larger --timeout, or report the file if it never finishes.".into(),
            ),
            technical: None,
        });
    };
    if let Some(result) = stdout
        .lines()
        .rev()
        .find(|l| l.starts_with('{'))
        .and_then(|l| serde_json::from_str::<WorkerResult>(l).ok())
    {
        return Ok(result);
    }
    let technical = error_text(&stderr);
    if status.success() {
        Ok(WorkerResult::default())
    } else if stderr.contains("panicked") || status.code().is_none() {
        Err(Problem {
            technical,
            ..crash_problem("converting this package")
        })
    } else {
        Err(Problem {
            summary: "Converting this package failed.".into(),
            hint: None,
            technical,
        })
    }
}

/// The useful part of a child's stderr: the error and its causes, or the
/// panic message, on one line.
fn error_text(stderr: &str) -> Option<String> {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && *l != "Caused by:"
                && !l.starts_with("note: ")
                && !l.starts_with("Stack backtrace")
        })
        .collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("Error: ") || l.contains("panicked"))
        .unwrap_or(0);
    let text = lines[start..].join(" / ");
    (!text.is_empty()).then(|| {
        text.trim_start_matches("Error: ")
            .chars()
            .take(1000)
            .collect()
    })
}

fn list_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn progress_line(r: &PackageReport) -> String {
    let detail = match r.status {
        "unreadable" => r
            .problems
            .first()
            .map_or(String::new(), |p| p.summary.clone()),
        "converted" => format!("{} file(s)", r.outputs.len()),
        "partial" => format!(
            "{} file(s), {} problem(s)",
            r.outputs.len(),
            r.problems.len()
        ),
        "failed" => r
            .problems
            .first()
            .map_or(String::new(), |p| p.summary.clone()),
        _ => r
            .contents
            .as_ref()
            .map_or(String::new(), PackageContents::describe),
    };
    format!("{}: {} ({detail})", r.path, r.status)
}

fn print_summary(report: &BatchReport, report_path: &Path) {
    let s = &report.summary;
    println!();
    if report.check_only {
        println!(
            "Checked {} package(s) in {}s: {} readable, {} unreadable.",
            s.packages,
            report.seconds,
            s.readable + s.nothing_to_convert,
            s.unreadable
        );
    } else {
        println!(
            "Converted {} package(s) in {}s: {} fully, {} partly, {} failed, {} unreadable, {} with nothing to convert. {} file(s) written.",
            s.packages, report.seconds, s.converted, s.partial, s.failed, s.unreadable, s.nothing_to_convert, s.files_written
        );
    }
    let troubled: Vec<&PackageReport> = report
        .packages
        .iter()
        .filter(|p| !p.problems.is_empty())
        .collect();
    if !troubled.is_empty() {
        println!("\nFiles with problems:");
        for p in troubled.iter().take(50) {
            println!("  {} ({})", p.path, p.status);
            for problem in p.problems.iter().take(3) {
                println!("    - {}", problem.summary);
                if let Some(hint) = &problem.hint {
                    println!("      What to do: {hint}");
                } else if let Some(why) = &problem.technical {
                    let why: String = why.chars().take(160).collect();
                    println!("      Why: {why}");
                }
            }
            if p.problems.len() > 3 {
                println!("    - ...and {} more", p.problems.len() - 3);
            }
        }
        if troubled.len() > 50 {
            println!("  ...and {} more; see the report.", troubled.len() - 50);
        }
    }
    println!("\nFull report: {}", report_path.display());
}

// ---------------------------------------------------------------------------
// `batch-package`: the per-package worker (run as a child process).
// ---------------------------------------------------------------------------

struct TempBatchDir(PathBuf);

impl TempBatchDir {
    fn new() -> anyhow::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..16 {
            let dir = std::env::temp_dir().join(format!(
                "unrealizer-batch-{}-{ts}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("could not create unique temporary batch directory")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempBatchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Convert everything convertible in one package into `output`, then print a
/// one-line [`WorkerResult`] JSON. Per-item failures are recorded, not fatal.
pub fn run_package(source: &Path, output: &Path, search: &[PathBuf]) -> anyhow::Result<()> {
    let (pkg, raw) = diagnose::open_package(source).map_err(|p| anyhow::anyhow!("{p}"))?;
    let contents = PackageContents::of(&pkg);
    let mut result = WorkerResult::default();

    // The convert commands read the file again from disk, so a .uz2 gets a
    // decompressed copy in a RAII temp directory cleaned up on exit/error.
    let _temp_guard;
    let decompressed = if unrealizer_core::compression::uz2::is_uz2_path(source) {
        let raw_stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("package");
        let name = safe_name(raw_stem);
        let temp_dir = TempBatchDir::new()?;
        let path = temp_dir.path().join(name);
        _temp_guard = Some(temp_dir);
        std::fs::write(&path, &raw)?;
        Some(path)
    } else {
        _temp_guard = None;
        None
    };
    let src = decompressed.as_deref().unwrap_or(source);
    // A decompressed copy sits in a temp folder: keep the original file's
    // own and sibling game folders in the search.
    let mut search = search.to_vec();
    if decompressed.is_some() {
        search.extend(default_search_dirs(source, &[]));
    }
    let search = &search[..];

    let is_ue45 = matches!(
        pkg.header.generation,
        EngineGeneration::Ue4 | EngineGeneration::Ue5
    );
    if !contents.maps.is_empty() {
        // A map pulls in its own textures and meshes.
        item(&mut result, "the map", || {
            if is_ue45 {
                super::ue45::convert_map(src, &output.join("map"))
            } else {
                super::convert_map::run(src, &output.join("map"), None, search, false)
            }
        });
    } else {
        convert_items(&pkg, &raw, src, output, search, &mut result);
    }
    if !contents.music.is_empty() {
        result.notes.push(format!(
            "{} music track(s) skipped: music export isn't supported yet.",
            contents.music.len()
        ));
    }

    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

fn convert_items(
    pkg: &Package,
    raw: &[u8],
    src: &Path,
    output: &Path,
    search: &[PathBuf],
    result: &mut WorkerResult,
) {
    let generation = pkg.header.generation;
    let is_ue45 = matches!(generation, EngineGeneration::Ue4 | EngineGeneration::Ue5);
    let mesh_capable = matches!(
        generation,
        EngineGeneration::Ue1
            | EngineGeneration::Ue2
            | EngineGeneration::Ue3
            | EngineGeneration::Ue4
            | EngineGeneration::Ue5
    );
    let bulk = if is_ue45 {
        std::fs::read(src.with_extension("ubulk"))
            .or_else(|_| std::fs::read(src.with_extension("uptnl")))
            .ok()
    } else {
        None
    };
    let mut procedural = 0usize;
    let mut cubemaps = 0usize;
    // Shared by every static mesh, so each texture package loads once.
    let mut package_search: Option<PackageSearch> = None;
    // Exports are addressed by index: a package may hold a Palette and a
    // Texture with the same name.
    for (index, kind) in export_kinds(pkg) {
        let export = &pkg.exports[index];
        let name = export.object_name.as_str();
        let file = safe_name(name);
        match kind {
            ExportKind::SkeletalMesh | ExportKind::VertexMesh if !mesh_capable => {
                result.notes.push(format!(
                    "Mesh {name} skipped: {generation} meshes aren't supported yet."
                ));
            }
            ExportKind::SkeletalMesh | ExportKind::VertexMesh => {
                let dest = output.join("meshes").join(&file);
                item(result, &format!("mesh {name}"), || {
                    super::convert::run(src, Some(name), "gltf", &dest, None, &[], &[], &[], false)
                });
            }
            ExportKind::StaticMesh
                if !matches!(
                    generation,
                    EngineGeneration::Ue2 | EngineGeneration::Ue4 | EngineGeneration::Ue5
                ) =>
            {
                result.notes.push(format!(
                    "Static mesh {name} skipped: {generation} static meshes aren't supported yet."
                ));
            }
            ExportKind::StaticMesh if is_ue45 => {
                item(result, &format!("static mesh {name}"), || {
                    super::ue45::export_textured_gltf(
                        src,
                        Some(name),
                        &[],
                        &output.join("static-meshes").join(&file),
                        false,
                    )
                })
            }
            ExportKind::StaticMesh => item(result, &format!("static mesh {name}"), || {
                // Same closure as `convert --asset <Mesh> --to gltf`: slot
                // materials and textures resolved through the search folders.
                let search = package_search
                    .get_or_insert_with(|| PackageSearch::new(default_search_dirs(src, search)));
                super::convert::write_gltf_static_mesh(
                    src,
                    pkg,
                    raw,
                    name,
                    &output.join("static-meshes"),
                    search,
                )?;
                Ok(())
            }),
            // A UE2 `Cubemap` / UE3 `TextureCube` without pixels of its own
            // only points at six face textures, which export by themselves.
            ExportKind::Texture
                if matches!(
                    export_class_name(pkg, export).as_str(),
                    "Cubemap" | "TextureCube"
                ) && !is_ue45
                    && unrealizer_core::assets::read_texture(raw, pkg, index).is_err() =>
            {
                cubemaps += 1;
            }
            ExportKind::Texture => item(result, &format!("texture {name}"), || {
                let texture = if is_ue45 {
                    unrealizer_core::assets::ue45::texture::read_texture(
                        pkg,
                        export,
                        raw,
                        bulk.as_deref(),
                    )?
                } else {
                    unrealizer_core::assets::read_texture(raw, pkg, index)?
                };
                let png = unrealizer_core::export::encode_texture_png(&texture)?;
                let dir = output.join("textures");
                std::fs::create_dir_all(&dir)?;
                std::fs::write(dir.join(format!("{file}.png")), png)?;
                Ok(())
            }),
            ExportKind::Sound => item(result, &format!("sound {name}"), || {
                let sound = read_sound_export(pkg, index, raw, bulk.as_deref())?;
                let dir = output.join("sounds");
                std::fs::create_dir_all(&dir)?;
                let ext = sound.format.extension();
                std::fs::write(dir.join(format!("{file}.{ext}")), &sound.data)?;
                Ok(())
            }),
            ExportKind::ProceduralTexture => procedural += 1,
            _ => {}
        }
    }
    if cubemaps > 0 {
        result.notes.push(format!(
            "{cubemaps} cubemap(s) skipped: a cubemap only points at its six face textures, which are exported on their own."
        ));
    }
    if procedural > 0 {
        result.notes.push(format!(
            "{procedural} procedural texture(s) (fire, water, ice...) skipped: the game generates them while it runs."
        ));
    }
}

/// Run one conversion; record a failure or a panic as a problem.
fn item(result: &mut WorkerResult, what: &str, f: impl FnOnce() -> anyhow::Result<()>) {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => result.problems.push(WorkerProblem {
            summary: format!("Couldn't convert {what}."),
            technical: Some(format!("{e:#}")),
        }),
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()));
            result.problems.push(WorkerProblem {
                summary: format!("Unrealizer crashed while converting {what}. This is a bug in Unrealizer, not your file."),
                technical: message,
            });
        }
    }
}

/// Export names are normally filesystem-safe; replace anything that isn't.
fn safe_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned.chars().all(|c| c == '.') {
        "unnamed".into()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_name_strips_every_extension() {
        assert_eq!(package_name(Path::new("a/Textures/Foo.utx.uz2")), "foo");
        assert_eq!(package_name(Path::new("Bar.u")), "bar");
    }

    #[test]
    fn error_text_keeps_error_and_causes() {
        let stderr = "Error: failed to load mesh closure\n\nCaused by:\n    bad bone count\n";
        assert_eq!(
            error_text(stderr).unwrap(),
            "failed to load mesh closure / bad bone count"
        );
    }

    #[test]
    fn safe_name_blocks_path_tricks() {
        assert_eq!(safe_name("../evil"), ".._evil");
        assert_eq!(safe_name(".."), "unnamed");
        assert_eq!(safe_name(""), "unnamed");
    }
}
