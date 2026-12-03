//! Persistent logs, panic capture, and the privacy-scrubbed bug reporter.
//!
//! Nothing here talks to the network. Reports are built as plain text that the
//! user reviews and shares by hand. Everything written to disk or into a report
//! passes through [`scrub_current_env`] so home directories and AES keys do not
//! leak.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// How many session logs survive pruning at startup.
pub const KEEP_LOGS: usize = 5;
/// How many trailing output-log lines go into a bug report.
pub const REPORT_LOG_LINES: usize = 40;
/// Hard cap for the pre-filled GitHub issue URL.
pub const MAX_URL_BYTES: usize = 6000;

const REPO_ISSUE_URL: &str = "https://github.com/urpackage-org/Unrealizer/issues/new";
const TRUNCATION_MARKER: &str = "\n... (truncated for URL; full report copied to clipboard)";
const HOME_TOKEN: &str = "<HOME>";
const AES_TOKEN: &str = "<AES-KEY-REDACTED>";

// ---------------------------------------------------------------------------
// Log directory
// ---------------------------------------------------------------------------

fn non_empty(v: Option<&str>) -> Option<&str> {
    v.map(str::trim).filter(|s| !s.is_empty())
}

fn abs_non_empty<'a>(os: &str, v: Option<&'a str>) -> Option<&'a str> {
    non_empty(v).filter(|s| match os {
        "windows" => {
            Path::new(s).is_absolute()
                || s.starts_with("\\\\")
                || (s.len() >= 3
                    && s.as_bytes()[1] == b':'
                    && (s.as_bytes()[2] == b'\\' || s.as_bytes()[2] == b'/'))
        }
        _ => s.starts_with('/'),
    })
}

/// Pure log-directory resolution (testable without touching the environment).
pub fn log_dir_from(
    os: &str,
    xdg_state_home: Option<&str>,
    home: Option<&str>,
    xdg_config_home: Option<&str>,
    local_appdata: Option<&str>,
    appdata: Option<&str>,
) -> Option<PathBuf> {
    let state = abs_non_empty(os, xdg_state_home);
    let home = non_empty(home);
    let config = abs_non_empty(os, xdg_config_home);
    match os {
        "windows" => non_empty(local_appdata)
            .or(non_empty(appdata))
            .map(|b| PathBuf::from(b).join("unrealizer").join("logs")),
        "macos" => home
            .map(|h| {
                PathBuf::from(h)
                    .join("Library")
                    .join("Logs")
                    .join("Unrealizer")
            })
            .or_else(|| state.map(|s| PathBuf::from(s).join("unrealizer").join("logs"))),
        _ => state
            .map(|s| PathBuf::from(s).join("unrealizer").join("logs"))
            .or_else(|| {
                home.map(|h| {
                    PathBuf::from(h)
                        .join(".local")
                        .join("state")
                        .join("unrealizer")
                        .join("logs")
                })
            })
            .or_else(|| config.map(|c| PathBuf::from(c).join("unrealizer").join("logs"))),
    }
}

/// Where logs live on this machine.
pub fn log_dir() -> Option<PathBuf> {
    let env = |k: &str| std::env::var(k).ok();
    log_dir_from(
        std::env::consts::OS,
        env("XDG_STATE_HOME").as_deref(),
        env("HOME").as_deref(),
        env("XDG_CONFIG_HOME").as_deref(),
        env("LOCALAPPDATA").as_deref(),
        env("APPDATA").as_deref(),
    )
}

// ---------------------------------------------------------------------------
// Session log + tee writer
// ---------------------------------------------------------------------------

static SESSION_FILE: Mutex<Option<File>> = Mutex::new(None);
static CURRENT_LOG: OnceLock<PathBuf> = OnceLock::new();

fn lock_session() -> MutexGuard<'static, Option<File>> {
    SESSION_FILE.lock().unwrap_or_else(|e| e.into_inner())
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Path of this session's log file, if one could be opened.
pub fn current_log_path() -> Option<PathBuf> {
    CURRENT_LOG.get().cloned()
}

/// Writes every log record to stderr and to the session file.
///
/// The file copy is scrubbed of home directories. If no file is open (no log
/// directory, permission error) it quietly behaves like plain stderr.
#[derive(Clone, Copy, Debug, Default)]
pub struct TeeWriter;

impl Write for TeeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        // Scrub before acquiring SESSION_FILE so lock order cannot invert with loaders::AES_KEY.
        let clean = scrub_current_env(&String::from_utf8_lossy(buf));
        let mut guard = lock_session();
        if let Some(file) = guard.as_mut() {
            if file.write_all(clean.as_bytes()).is_err() {
                // Disk full or file removed: stop trying, keep stderr.
                *guard = None;
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Some(file) = lock_session().as_mut() {
            let _ = file.flush();
        }
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for TeeWriter {
    type Writer = TeeWriter;
    fn make_writer(&'a self) -> Self::Writer {
        TeeWriter
    }
}

/// Start logging to stderr and a fresh `viewer-<secs>-<pid>.log`.
pub fn init_logging() {
    if let Some(dir) = log_dir() {
        if std::fs::create_dir_all(&dir).is_ok() {
            prune_old_logs(&dir, KEEP_LOGS.saturating_sub(1));
            let path = dir.join(format!("viewer-{}-{}.log", unix_secs(), std::process::id()));
            if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
                *lock_session() = Some(file);
                let _ = CURRENT_LOG.set(path);
            }
        }
    }
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(TeeWriter)
        .try_init();
    tracing::info!(
        "Unrealizer viewer {} on {} {} (pid {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::process::id()
    );
}

fn log_sort_key(name: &str) -> Option<(u64, u64)> {
    let stem = name.strip_prefix("viewer-")?.strip_suffix(".log")?;
    let (secs, pid) = stem.split_once('-')?;
    Some((secs.parse().ok()?, pid.parse().unwrap_or(0)))
}

/// Delete the oldest `viewer-*.log` files so at most `keep` remain.
pub fn prune_old_logs(dir: &Path, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut logs: Vec<((u64, u64), PathBuf)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            log_sort_key(&name).map(|k| (k, e.path()))
        })
        .collect();
    if logs.len() <= keep {
        return;
    }
    logs.sort();
    let excess = logs.len() - keep;
    for (_, path) in logs.into_iter().take(excess) {
        let _ = std::fs::remove_file(path);
    }
}

/// Append to the session file. The panic hook uses `try_lock` so a panic while
/// the log lock is held cannot deadlock.
fn append_raw(text: &str, try_only: bool) {
    let guard = if try_only {
        match SESSION_FILE.try_lock() {
            Ok(g) => Some(g),
            Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    } else {
        Some(lock_session())
    };
    if let Some(mut guard) = guard {
        if let Some(file) = guard.as_mut() {
            let _ = file.write_all(text.as_bytes());
            let _ = file.flush();
        }
    }
}

// ---------------------------------------------------------------------------
// Panic capture
// ---------------------------------------------------------------------------

pub fn last_crash_path() -> Option<PathBuf> {
    log_dir().map(|d| d.join("last-crash.txt"))
}

pub fn read_last_crash() -> Option<String> {
    let text = std::fs::read_to_string(last_crash_path()?).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

pub fn clear_last_crash() {
    if let Some(p) = last_crash_path() {
        let _ = std::fs::remove_file(p);
    }
}

/// Plain-text crash block (unscrubbed; callers scrub before writing).
pub fn format_crash_block(
    version: &str,
    thread: &str,
    message: &str,
    location: &str,
    backtrace: &str,
    unix_time: u64,
) -> String {
    format!(
        "=== Unrealizer crash ===\n\
         time (unix): {unix_time}\n\
         version: {version}\n\
         platform: {} {}\n\
         thread: {thread}\n\
         location: {location}\n\
         message: {message}\n\
         backtrace:\n{backtrace}\n\
         === end crash ===\n",
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Record panics to the session log and `last-crash.txt`, then chain on.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".to_string());
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        let block = format_crash_block(
            env!("CARGO_PKG_VERSION"),
            thread.name().unwrap_or("<unnamed>"),
            &message,
            &location,
            &backtrace,
            unix_secs(),
        );
        let block = scrub_current_env(&block);
        append_raw(&block, true);
        if let Some(path) = last_crash_path() {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(path, &block);
        }
        previous(info);
    }));
}

// ---------------------------------------------------------------------------
// Privacy scrubber
// ---------------------------------------------------------------------------

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn is_sep(b: u8) -> bool {
    b == b'/' || b == b'\\'
}

/// Replace `needle` with `repl` where it ends on a name boundary.
fn replace_dir(text: &str, needle: &str, repl: &str, ignore_case: bool) -> String {
    let (hb, nb) = (text.as_bytes(), needle.as_bytes());
    if nb.is_empty() || hb.len() < nb.len() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i + nb.len() <= hb.len() {
        let hit = if ignore_case {
            hb[i..i + nb.len()].eq_ignore_ascii_case(nb)
        } else {
            &hb[i..i + nb.len()] == nb
        };
        let end = i + nb.len();
        if hit
            && text.is_char_boundary(i)
            && text.is_char_boundary(end)
            && !text[end..].chars().next().is_some_and(is_name_char)
        {
            out.push_str(&text[copied..i]);
            out.push_str(repl);
            i = end;
            copied = end;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

fn trim_dir(dir: &str) -> &str {
    dir.trim().trim_end_matches(['/', '\\'])
}

/// Replace `/home/<user>`-style prefixes with `<HOME>`, keeping the subpath.
fn scrub_user_prefixes(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut copied = 0;
    while i < b.len() {
        let prev_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let mut prefix_len = 0;
        if prev_ok {
            let rest = &b[i..];
            if rest.starts_with(b"/home/") {
                prefix_len = 6;
            } else if rest.starts_with(b"/Users/") {
                prefix_len = 7;
            } else if rest.len() >= 9
                && rest[0].is_ascii_alphabetic()
                && rest[1] == b':'
                && is_sep(rest[2])
                && rest[3..8].eq_ignore_ascii_case(b"users")
                && is_sep(rest[8])
            {
                prefix_len = 9;
            }
        }
        if prefix_len > 0 {
            let start = i + prefix_len;
            let mut end = start;
            while end < b.len()
                && !is_sep(b[end])
                && !b[end].is_ascii_whitespace()
                && !matches!(b[end], b'"' | b'\'' | b'<' | b'>' | b'`' | b')' | b']')
            {
                end += 1;
            }
            if end > start && text.is_char_boundary(end) {
                out.push_str(&text[copied..i]);
                out.push_str(HOME_TOKEN);
                i = end;
                copied = end;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&text[copied..]);
    out
}

fn scrub_with(text: &str, home_dirs: &[String], secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if secret.trim().len() >= 8 {
            out = out.replace(secret.trim(), AES_TOKEN);
        }
    }
    // Longest first so nested homes do not leave half a path behind.
    let mut homes: Vec<&str> = home_dirs
        .iter()
        .map(|d| trim_dir(d))
        .filter(|d| d.len() >= 3)
        .collect();
    homes.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for home in homes {
        let windows_like = home.contains('\\') || home.as_bytes().get(1) == Some(&b':');
        let mut variants = vec![home.to_string()];
        let flipped = if home.contains('\\') {
            home.replace('\\', "/")
        } else {
            home.replace('/', "\\")
        };
        if flipped != home {
            variants.push(flipped);
        }
        for v in variants {
            out = replace_dir(&out, &v, HOME_TOKEN, windows_like);
        }
    }
    scrub_user_prefixes(&out)
}

/// Hide home directories (given and `/home/<user>`-style) in `text`.
pub fn scrub_sensitive_text(text: &str, home_dirs: &[String]) -> String {
    scrub_with(text, home_dirs, &[])
}

fn current_home_dirs() -> &'static Vec<String> {
    static HOMES: OnceLock<Vec<String>> = OnceLock::new();
    HOMES.get_or_init(|| {
        ["HOME", "USERPROFILE"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .filter(|v| !v.trim().is_empty())
            .collect()
    })
}

/// [`scrub_sensitive_text`] using this process's home dirs, plus the active AES key.
pub fn scrub_current_env(text: &str) -> String {
    let secrets: Vec<String> = crate::loaders::aes_key().into_iter().collect();
    scrub_with(text, current_home_dirs(), &secrets)
}

/// How an AES key is reported: never the key itself.
pub fn aes_key_status(set: bool) -> &'static str {
    if set {
        "set (redacted)"
    } else {
        "none"
    }
}

// ---------------------------------------------------------------------------
// Asset snapshot
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct MaterialSummary {
    pub name: String,
    pub blend_mode: String,
    pub alpha_cutoff: f32,
    pub masked: bool,
    pub unlit: bool,
    pub texture_dims: Option<(u32, u32)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshSummary {
    pub name: String,
    pub vertices: usize,
    pub triangles: usize,
    pub bones: usize,
    pub materials: Vec<MaterialSummary>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub enum ViewDetails {
    #[default]
    None,
    Mesh(Vec<MeshSummary>),
    Texture {
        name: String,
        width: u32,
        height: u32,
        format: String,
        mips: usize,
        channel: String,
        shader_summary: Option<String>,
    },
    Audio {
        name: String,
        format: String,
        bytes: usize,
        sample_rate: Option<u32>,
        channels: Option<u16>,
        duration_secs: Option<f32>,
    },
    Text {
        name: String,
        language: String,
        lines: usize,
        bytes: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct AssetSnapshot {
    /// File name only, never the full path.
    pub file_name: Option<String>,
    pub extension: Option<String>,
    /// Selected export as `Name (Class)`.
    pub export: Option<String>,
    pub archive_entry: Option<String>,
    pub package_summary: Option<String>,
    pub view: ViewDetails,
    pub ue_version_override: Option<String>,
    /// `.usmap` file name only.
    pub usmap: Option<String>,
    pub aes_key_set: bool,
}

impl AssetSnapshot {
    /// Reduce a path to its file name and extension.
    pub fn with_path(mut self, path: &Path) -> Self {
        self.file_name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        self.extension = path.extension().map(|e| e.to_string_lossy().into_owned());
        self
    }

    pub fn to_markdown(&self) -> String {
        let mut s = String::new();
        let mut line = |label: &str, value: String| {
            s.push_str(&format!("- {label}: {value}\n"));
        };
        if let Some(n) = &self.file_name {
            line("File", n.clone());
        }
        if let Some(e) = &self.extension {
            line("Extension", format!(".{e}"));
        }
        if let Some(e) = &self.export {
            line("Export", e.clone());
        }
        if let Some(e) = &self.archive_entry {
            line("Archive entry", e.clone());
        }
        if let Some(p) = &self.package_summary {
            line("Package header", p.clone());
        }
        match &self.view {
            ViewDetails::None => {}
            ViewDetails::Mesh(meshes) => {
                for m in meshes {
                    line(
                        "Mesh",
                        format!(
                            "{} ({} verts, {} tris, {} bones, {} material slot(s))",
                            m.name,
                            m.vertices,
                            m.triangles,
                            m.bones,
                            m.materials.len()
                        ),
                    );
                    for (i, mat) in m.materials.iter().enumerate() {
                        let tex = match mat.texture_dims {
                            Some((w, h)) => format!("{w}x{h}"),
                            None => "none".to_string(),
                        };
                        line(
                            &format!("  Slot {i}"),
                            format!(
                                "{} | blend {} | alpha cutoff {:.2}{} | {} | texture {tex}",
                                mat.name,
                                mat.blend_mode,
                                mat.alpha_cutoff,
                                if mat.masked { " (masked)" } else { "" },
                                if mat.unlit { "unlit" } else { "lit" },
                            ),
                        );
                    }
                }
            }
            ViewDetails::Texture {
                name,
                width,
                height,
                format,
                mips,
                channel,
                shader_summary,
            } => {
                line(
                    "Texture",
                    format!("{name} {width}x{height} {format}, {mips} mip(s), channel {channel}"),
                );
                if let Some(sh) = shader_summary {
                    line("Shader", sh.clone());
                }
            }
            ViewDetails::Audio {
                name,
                format,
                bytes,
                sample_rate,
                channels,
                duration_secs,
            } => {
                let mut v = format!("{name} {format}, {bytes} bytes");
                if let Some(sr) = sample_rate {
                    v.push_str(&format!(", {sr} Hz"));
                }
                if let Some(c) = channels {
                    v.push_str(&format!(", {c} ch"));
                }
                if let Some(d) = duration_secs {
                    v.push_str(&format!(", {d:.2} s"));
                }
                line("Audio", v);
            }
            ViewDetails::Text {
                name,
                language,
                lines,
                bytes,
            } => line(
                "Text",
                format!("{name} ({language}, {lines} lines, {bytes} bytes)"),
            ),
        }
        line(
            "UE4/5 version override",
            self.ue_version_override
                .clone()
                .unwrap_or_else(|| "Auto".to_string()),
        );
        line(
            ".usmap",
            self.usmap.clone().unwrap_or_else(|| "none".to_string()),
        );
        line("AES key", aes_key_status(self.aes_key_set).to_string());
        s
    }
}

/// Read only the package header (first 64 KiB) and describe it. `None` for
/// anything that is not an Unreal package. No export data is read.
pub fn probe_package_summary(path: &Path) -> Option<String> {
    use unrealizer_core::binary::BinaryReader;
    use unrealizer_core::package::PackageHeader;

    let mut buf = Vec::new();
    File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut buf)
        .ok()?;
    if buf.len() < 16 {
        return None;
    }
    let mut r = BinaryReader::new(&buf);
    let h = PackageHeader::parse(&mut r).ok()?;
    let mut s = format!(
        "{} package, version {}, licensee {}, {} exports, {} imports, {} names",
        h.generation, h.version, h.licensee_version, h.export_count, h.import_count, h.name_count
    );
    if h.unversioned {
        s.push_str(", unversioned");
    }
    Some(s)
}

// ---------------------------------------------------------------------------
// Bug report
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct BugReportInput {
    pub version: String,
    pub os: String,
    pub arch: String,
    pub gpu: String,
    pub game: String,
    pub summary: String,
    pub snapshot: Option<AssetSnapshot>,
    pub crash: Option<String>,
    pub log_lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BugReportBundle {
    pub markdown: String,
    pub github_url: String,
}

/// RFC 3986 percent-encoding; only unreserved characters pass through.
pub fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3 / 2);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn encoded_len(c: char) -> usize {
    if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') {
        1
    } else {
        c.len_utf8() * 3
    }
}

/// Longest prefix of `s` (on a char boundary) whose encoding fits `max` bytes.
fn prefix_fitting(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += encoded_len(c);
        if used > max {
            return &s[..i];
        }
    }
    s
}

fn github_os_label(os: &str) -> &'static str {
    match os {
        "windows" => "Windows",
        "linux" => "Linux",
        "macos" => "macOS",
        _ => "Other",
    }
}

fn fence_safe(s: &str) -> String {
    s.replace("```", "'''")
}

pub fn build_bug_report(input: &BugReportInput) -> BugReportBundle {
    let game = scrub_current_env(input.game.trim());
    let summary = scrub_current_env(input.summary.trim());
    let version = input.version.trim().trim_start_matches(['v', 'V']);

    let mut md = String::new();
    md.push_str("## Environment\n");
    md.push_str(&format!("- Unrealizer: v{version}\n"));
    md.push_str(&format!("- OS: {} {}\n", input.os, input.arch));
    md.push_str(&format!("- GPU adapter: {}\n", input.gpu));
    if !game.is_empty() {
        md.push_str(&format!("- Game and platform: {game}\n"));
    }
    if !summary.is_empty() {
        md.push_str(&format!("\n## What happened\n{summary}\n"));
    }
    md.push_str("\n## Active asset snapshot\n");
    match &input.snapshot {
        Some(snap) => md.push_str(&snap.to_markdown()),
        None => md.push_str("None\n"),
    }
    if let Some(crash) = input.crash.as_deref().filter(|c| !c.trim().is_empty()) {
        md.push_str("\n## Previous crash\n```text\n");
        md.push_str(fence_safe(crash.trim_end()).as_str());
        md.push_str("\n```\n");
    }
    md.push_str(&format!(
        "\n## Output log (last {REPORT_LOG_LINES} lines)\n```text\n"
    ));
    let skip = input.log_lines.len().saturating_sub(REPORT_LOG_LINES);
    for l in &input.log_lines[skip..] {
        md.push_str(&fence_safe(l));
        md.push('\n');
    }
    md.push_str("```\n");
    let markdown = scrub_current_env(&md);

    let github_url = build_issue_url(&input.os, version, &game, &summary, &markdown);
    BugReportBundle {
        markdown,
        github_url,
    }
}

fn build_issue_url(os: &str, version: &str, game: &str, summary: &str, repro: &str) -> String {
    let game_enc = percent_encode(prefix_fitting(game, 300));
    let summary_enc = percent_encode(prefix_fitting(summary, 1500));
    let base = format!(
        "{REPO_ISSUE_URL}?template=bug_report.yml&os={}&version=v{}&game={game_enc}&summary={summary_enc}&repro=",
        github_os_label(os),
        percent_encode(version),
    );
    let budget = MAX_URL_BYTES.saturating_sub(base.len());
    let full = percent_encode(repro);
    if full.len() <= budget {
        return format!("{base}{full}");
    }
    let marker_len = percent_encode(TRUNCATION_MARKER).len();
    let kept = prefix_fitting(repro, budget.saturating_sub(marker_len));
    let mut url = base;
    url.push_str(&percent_encode(kept));
    if budget >= marker_len {
        url.push_str(&percent_encode(TRUNCATION_MARKER));
    }
    url
}

// ---------------------------------------------------------------------------
// Open folder
// ---------------------------------------------------------------------------

/// Open `path` in the system file manager (created if missing).
pub fn open_folder(path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(path)
        .map_err(|e| format!("could not create {}: {e}", path.display()))?;
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        let mut c = std::process::Command::new("explorer");
        c.creation_flags(0x0800_0000);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = std::process::Command::new("open");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = std::process::Command::new("xdg-open");
    cmd.arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("could not open {}: {e}", path.display()))?;
    // Reap the helper so it does not linger as a zombie.
    let _ = std::thread::Builder::new()
        .name("open-folder".into())
        .spawn(move || {
            let _ = child.wait();
        });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_dir_per_platform() {
        let j = |root: &str, parts: &[&str]| {
            let mut p = PathBuf::from(root);
            for part in parts {
                p.push(part);
            }
            Some(p)
        };
        assert_eq!(
            log_dir_from("linux", Some("/s"), Some("/h"), Some("/c"), None, None),
            j("/s", &["unrealizer", "logs"])
        );
        assert_eq!(
            log_dir_from("linux", None, Some("/h"), Some("/c"), None, None),
            j("/h", &[".local", "state", "unrealizer", "logs"])
        );
        assert_eq!(
            log_dir_from("linux", Some(""), None, Some("/c"), None, None),
            j("/c", &["unrealizer", "logs"])
        );
        assert_eq!(log_dir_from("linux", None, None, None, None, None), None);
        assert_eq!(
            log_dir_from("windows", None, None, None, Some("L"), Some("A")),
            j("L", &["unrealizer", "logs"])
        );
        assert_eq!(
            log_dir_from("windows", None, None, None, None, Some("A")),
            j("A", &["unrealizer", "logs"])
        );
        assert_eq!(
            log_dir_from("macos", None, Some("/Users/c"), None, None, None),
            j("/Users/c", &["Library", "Logs", "Unrealizer"])
        );
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = std::env::temp_dir().join(format!("unrealizer_prune_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for secs in [9, 100, 20, 3, 1000, 50, 7] {
            std::fs::write(dir.join(format!("viewer-{secs}-1.log")), "x").unwrap();
        }
        std::fs::write(dir.join("last-crash.txt"), "x").unwrap();
        prune_old_logs(&dir, 5);
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(
            left,
            vec![
                "last-crash.txt",
                "viewer-100-1.log",
                "viewer-1000-1.log",
                "viewer-20-1.log",
                "viewer-50-1.log",
                "viewer-9-1.log",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrub_unix_and_mac_homes() {
        let alice = concat!("/ho", "me/alice/");
        let alicia = concat!("/ho", "me/alicia/x");
        let carol = concat!("at /Us", "ers/carol/Library/Logs");
        let homes = vec![alice.to_string()];
        assert_eq!(
            scrub_sensitive_text(&format!("open {alice}.config/x.json now"), &homes),
            "open <HOME>/.config/x.json now"
        );
        assert_eq!(
            scrub_sensitive_text(alicia, &homes),
            "<HOME>/x" // generic home/<user> rule still hides other users
        );
        assert_eq!(scrub_sensitive_text(carol, &[]), "at <HOME>/Library/Logs");
        assert_eq!(
            scrub_sensitive_text("/usr/home/x /opt/a", &[]),
            "/usr/home/x /opt/a"
        );
    }

    #[test]
    fn scrub_windows_homes_any_case() {
        let win_bob_bs = concat!("C:\\Us", "ers\\Bob\\AppData\\x.log");
        let win_bob_fs = concat!("C:/Us", "ers/Bob/AppData");
        let win_bob_lc = concat!("c:\\us", "ers\\Bob\\x");
        assert_eq!(
            scrub_sensitive_text(win_bob_bs, &[]),
            r"<HOME>\AppData\x.log"
        );
        assert_eq!(scrub_sensitive_text(win_bob_fs, &[]), "<HOME>/AppData");
        assert_eq!(scrub_sensitive_text(win_bob_lc, &[]), r"<HOME>\x");
        let homes = vec![r"D:\Profiles\Zed\".to_string()];
        assert_eq!(
            scrub_sensitive_text(r"d:\profiles\zed\Games and D:/Profiles/Zed/x", &homes),
            r"<HOME>\Games and <HOME>/x"
        );
    }

    #[test]
    fn scrub_secret_and_status() {
        let out = scrub_with(
            "key=0123456789abcdef0123456789abcdef!",
            &[],
            &["0123456789abcdef0123456789abcdef".to_string()],
        );
        assert_eq!(out, "key=<AES-KEY-REDACTED>!");
        assert_eq!(aes_key_status(true), "set (redacted)");
        assert_eq!(aes_key_status(false), "none");
    }

    #[test]
    fn percent_encoding() {
        assert_eq!(percent_encode("aZ09-_.~"), "aZ09-_.~");
        assert_eq!(percent_encode("a b&c\n"), "a%20b%26c%0A");
        assert_eq!(percent_encode("é"), "%C3%A9");
    }

    fn sample_input() -> BugReportInput {
        BugReportInput {
            version: "0.2.1".into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            gpu: "Test GPU (Vulkan)".into(),
            game: "UT2004 PC".into(),
            summary: "Mesh is black".into(),
            snapshot: None,
            crash: None,
            log_lines: (0..60).map(|i| format!("line {i}")).collect(),
        }
    }

    #[test]
    fn report_url_fields_and_log_tail() {
        let b = build_bug_report(&sample_input());
        assert!(b.github_url.starts_with(
            "https://github.com/urpackage-org/Unrealizer/issues/new?template=bug_report.yml&os=Linux&version=v0.2.1&game=UT2004%20PC&summary=Mesh%20is%20black&repro="
        ));
        assert!(b.markdown.contains("## Active asset snapshot\nNone"));
        assert!(b.markdown.contains("line 59"));
        assert!(b.markdown.contains("line 20"));
        assert!(!b.markdown.contains("line 19\n"));
        assert!(b.github_url.len() <= MAX_URL_BYTES);
    }

    #[test]
    fn report_url_cap_is_utf8_safe() {
        let mut input = sample_input();
        input.crash = Some("é日本語🦀 ".repeat(3000));
        let b = build_bug_report(&input);
        assert!(
            b.github_url.len() <= MAX_URL_BYTES,
            "{}",
            b.github_url.len()
        );
        assert!(b.github_url.ends_with(&percent_encode(TRUNCATION_MARKER)));
        // Full report is untouched.
        assert!(b.markdown.len() > MAX_URL_BYTES);
        // Huge summary/game cannot push the URL past the cap either.
        input.summary = "日".repeat(5000);
        input.game = "🦀".repeat(5000);
        let b = build_bug_report(&input);
        assert!(b.github_url.len() <= MAX_URL_BYTES);
    }

    #[test]
    fn report_scrubs_and_redacts() {
        let mut input = sample_input();
        input.summary = concat!("failed at /ho", "me/dave/Games/x.utx").into();
        input.snapshot = Some(AssetSnapshot {
            aes_key_set: true,
            ..Default::default()
        });
        let b = build_bug_report(&input);
        assert!(!b.markdown.contains("dave"));
        assert!(!b.github_url.contains("dave"));
        assert!(b.markdown.contains("AES key: set (redacted)"));
    }

    #[test]
    fn snapshot_formatting() {
        let snap = AssetSnapshot {
            file_name: Some("Tex.utx".into()),
            extension: Some("utx".into()),
            export: Some("Wall (Texture)".into()),
            package_summary: Some("UE2 package, version 128".into()),
            view: ViewDetails::Mesh(vec![MeshSummary {
                name: "Bot".into(),
                vertices: 10,
                triangles: 5,
                bones: 2,
                materials: vec![MaterialSummary {
                    name: "Skin".into(),
                    blend_mode: "Masked".into(),
                    alpha_cutoff: 0.5,
                    masked: true,
                    unlit: false,
                    texture_dims: Some((256, 128)),
                }],
            }]),
            ue_version_override: Some("4.27".into()),
            usmap: Some("map.usmap".into()),
            aes_key_set: false,
            ..Default::default()
        };
        let md = snap.to_markdown();
        assert!(md.contains("- File: Tex.utx"));
        assert!(md.contains("- Export: Wall (Texture)"));
        assert!(md.contains("Bot (10 verts, 5 tris, 2 bones, 1 material slot(s))"));
        assert!(md.contains("blend Masked | alpha cutoff 0.50 (masked) | lit | texture 256x128"));
        assert!(md.contains("UE4/5 version override: 4.27"));
        assert!(md.contains(".usmap: map.usmap"));
        assert!(md.contains("AES key: none"));
        let p = AssetSnapshot::default().with_path(Path::new("/a/b/Foo.ukx"));
        assert_eq!(p.file_name.as_deref(), Some("Foo.ukx"));
        assert_eq!(p.extension.as_deref(), Some("ukx"));

        let tex = AssetSnapshot {
            view: ViewDetails::Texture {
                name: "Diff".into(),
                width: 512,
                height: 512,
                format: "DXT5".into(),
                mips: 9,
                channel: "RGBA".into(),
                shader_summary: Some("FinalBlend".into()),
            },
            ..Default::default()
        }
        .to_markdown();
        assert!(tex.contains("Diff 512x512 DXT5, 9 mip(s), channel RGBA"));
        assert!(tex.contains("- Shader: FinalBlend"));

        let audio = AssetSnapshot {
            view: ViewDetails::Audio {
                name: "Shot".into(),
                format: "PCM WAV".into(),
                bytes: 4096,
                sample_rate: Some(44100),
                channels: Some(2),
                duration_secs: Some(1.25),
            },
            ..Default::default()
        }
        .to_markdown();
        assert!(audio.contains("Shot PCM WAV, 4096 bytes, 44100 Hz, 2 ch, 1.25 s"));

        let txt = AssetSnapshot {
            view: ViewDetails::Text {
                name: "Bot.uc".into(),
                language: "UnrealScript".into(),
                lines: 12,
                bytes: 340,
            },
            ..Default::default()
        }
        .to_markdown();
        assert!(txt.contains("Bot.uc (UnrealScript, 12 lines, 340 bytes)"));
    }

    #[test]
    fn relative_xdg_dirs_are_ignored() {
        assert_eq!(
            log_dir_from("linux", Some("rel/state"), Some("/h"), None, None, None),
            Some(
                PathBuf::from("/h")
                    .join(".local")
                    .join("state")
                    .join("unrealizer")
                    .join("logs")
            )
        );
        assert_eq!(
            log_dir_from("linux", None, None, Some("rel/cfg"), None, None),
            None
        );
    }

    #[test]
    fn fences_inside_logs_and_crashes_are_escaped() {
        let mut input = sample_input();
        input.crash = Some("before ``` after".into());
        input.log_lines = vec!["line ``` end".into()];
        let b = build_bug_report(&input);
        assert!(b.markdown.contains("before ''' after"));
        assert!(b.markdown.contains("line ''' end"));
    }

    #[test]
    fn probe_rejects_non_packages() {
        let dir = std::env::temp_dir().join(format!("unrealizer_probe_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("notes.txt");
        std::fs::write(&f, "hello world, this is not a package at all").unwrap();
        assert_eq!(probe_package_summary(&f), None);
        assert_eq!(probe_package_summary(&dir.join("missing.utx")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crash_block_has_fields() {
        let b = format_crash_block("0.2.1", "main", "boom", "src/x.rs:1", "bt", 5);
        for needle in [
            "version: 0.2.1",
            "thread: main",
            "message: boom",
            "src/x.rs:1",
        ] {
            assert!(b.contains(needle), "{needle}");
        }
    }
}
