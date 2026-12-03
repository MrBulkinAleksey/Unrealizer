//! The asset viewer application: content browser, viewport, details, log.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Instant;

use eframe::egui::{self, Color32, RichText};

use crate::anim::AnimPlayer;
use crate::browser::{ContentTree, TreeEvent, TreeHighlight};
use crate::builder::{BuilderEvent, CharacterBuilder};
use crate::diagnostics::{
    self, AssetSnapshot, BugReportBundle, BugReportInput, MaterialSummary, MeshSummary, ViewDetails,
};
use crate::loaders::{self, LoadedAsset, PackageEntry, ViewAudio, ViewText, ViewTexture};
use crate::mapbuilder::{MapBuilder, MapEvent};
use crate::photo::panel::{PhotoEvent, PhotoPanel};
use crate::prefs::ViewerPrefs;
use crate::print_panel::{PrintAction, PrintPanel};
use crate::scene::{Scene, ViewMesh};
use crate::script_editor::ScriptEditor;
use crate::theme;
use crate::updater::{self, UpdateCheckOutcome, UpdateRelease};
use crate::viewport::Viewport;
use crate::weapon_builder::WeaponBuilder;

#[derive(Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Info,
    Ok,
    Warn,
    Error,
}

impl LogLevel {
    fn tag(self) -> &'static str {
        match self {
            LogLevel::Info | LogLevel::Ok => "Log",
            LogLevel::Warn => "Warning",
            LogLevel::Error => "Error",
        }
    }
}

struct LogLine {
    at: f32,
    level: LogLevel,
    text: String,
}

/// State of the "Report a Problem" window. The package header probe and the
/// built report are cached, so the disk is only read when the window opens.
#[derive(Default)]
struct ReportState {
    open: bool,
    game: String,
    summary: String,
    include_crash: bool,
    probe: Option<String>,
    bundle: Option<BugReportBundle>,
    copied_at: Option<Instant>,
}

/// How long the update status text stays in the status bar.
const FEEDBACK_SECS: f32 = 8.0;

/// What was asked to load, so the result can be matched to the selection.
#[derive(Clone, PartialEq)]
struct LoadRequest {
    path: PathBuf,
    object: Option<PackageEntry>,
    archive_entry: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Details,
    Builder,
    Map,
    Photo,
    Weapons,
}

type LoadResult = (LoadRequest, anyhow::Result<LoadedAsset>, f32);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelMode {
    Rgba,
    Rgb,
    R,
    G,
    B,
    A,
}

impl ChannelMode {
    const ALL: [ChannelMode; 6] = [
        ChannelMode::Rgba,
        ChannelMode::Rgb,
        ChannelMode::R,
        ChannelMode::G,
        ChannelMode::B,
        ChannelMode::A,
    ];

    fn label(self) -> &'static str {
        match self {
            ChannelMode::Rgba => "RGBA",
            ChannelMode::Rgb => "RGB",
            ChannelMode::R => "R",
            ChannelMode::G => "G",
            ChannelMode::B => "B",
            ChannelMode::A => "A",
        }
    }

    fn map_pixels(self, rgba: &[u8]) -> Vec<u8> {
        if self == ChannelMode::Rgba {
            return rgba.to_vec();
        }
        let mut out = Vec::with_capacity(rgba.len());
        for px in rgba.chunks_exact(4) {
            match self {
                ChannelMode::Rgba => unreachable!(),
                ChannelMode::Rgb => out.extend_from_slice(&[px[0], px[1], px[2], 255]),
                ChannelMode::R => out.extend_from_slice(&[px[0], px[0], px[0], 255]),
                ChannelMode::G => out.extend_from_slice(&[px[1], px[1], px[1], 255]),
                ChannelMode::B => out.extend_from_slice(&[px[2], px[2], px[2], 255]),
                ChannelMode::A => out.extend_from_slice(&[px[3], px[3], px[3], 255]),
            }
        }
        out
    }
}

struct TextureViewState {
    tex: ViewTexture,
    mip: usize,
    channel: ChannelMode,
    /// `0.0` = auto-fit to canvas.
    zoom: f32,
    pan: egui::Vec2,
    checkerboard: bool,
    handle: Option<egui::TextureHandle>,
    cached_key: Option<(usize, ChannelMode)>,
}

impl TextureViewState {
    fn new(tex: ViewTexture) -> Self {
        Self {
            tex,
            mip: 0,
            channel: ChannelMode::Rgba,
            zoom: 0.0,
            pan: egui::Vec2::ZERO,
            checkerboard: true,
            handle: None,
            cached_key: None,
        }
    }

    fn ensure_handle(&mut self, ctx: &egui::Context) {
        let key = (self.mip, self.channel);
        if self.cached_key == Some(key) && self.handle.is_some() {
            return;
        }
        let Some(img) = self.tex.mips.get(self.mip) else {
            return;
        };
        let expected_len = (img.width as usize)
            .checked_mul(img.height as usize)
            .and_then(|n| n.checked_mul(4));
        if expected_len != Some(img.pixels.len()) {
            return;
        }
        let pixels = self.channel.map_pixels(&img.pixels);
        let color = egui::ColorImage::from_rgba_unmultiplied(
            [img.width as usize, img.height as usize],
            &pixels,
        );
        self.handle = Some(ctx.load_texture(
            format!(
                "texview:{}:{}:{}",
                self.tex.name,
                self.mip,
                self.channel.label()
            ),
            color,
            egui::TextureOptions::NEAREST,
        ));
        self.cached_key = Some(key);
    }
}

struct AudioViewState {
    audio: ViewAudio,
    child: Option<std::process::Child>,
    temp_file: Option<PathBuf>,
}

impl AudioViewState {
    fn new(audio: ViewAudio) -> Self {
        Self {
            audio,
            child: None,
            temp_file: None,
        }
    }

    fn is_playing(&mut self) -> bool {
        let Some(child) = &mut self.child else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                self.stop();
                false
            }
            Ok(None) => true,
        }
    }

    fn play(&mut self) -> Result<(), String> {
        use std::io::Write;
        static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

        self.stop();
        let ext = if self.audio.extension.is_empty() {
            "bin"
        } else {
            self.audio.extension.as_str()
        };
        let pid = std::process::id();
        let path = loop {
            let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let candidate = std::env::temp_dir().join(format!("unrealizer-play-{pid}-{seq}.{ext}"));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(&self.audio.bytes) {
                        let _ = std::fs::remove_file(&candidate);
                        return Err(format!("temp write: {e}"));
                    }
                    break candidate;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("temp create: {e}")),
            }
        };

        let mut candidates: Vec<(&str, Vec<&str>)> = vec![
            ("pw-play", vec![]),
            ("ffplay", vec!["-nodisp", "-autoexit", "-loglevel", "quiet"]),
            ("paplay", vec![]),
        ];
        if ext.eq_ignore_ascii_case("wav") {
            candidates.push(("aplay", vec![]));
        } else {
            candidates.push(("mpv", vec!["--no-video", "--really-quiet"]));
        }

        for (bin, args) in candidates {
            let mut cmd = std::process::Command::new(bin);
            for a in args {
                cmd.arg(a);
            }
            cmd.arg(&path)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Ok(mut child) = cmd.spawn() {
                // A player that can't read the format (pw-play and paplay can't
                // play UE1 tracker music) quits at once: try the next one.
                std::thread::sleep(std::time::Duration::from_millis(250));
                if matches!(child.try_wait(), Ok(Some(status)) if !status.success()) {
                    continue;
                }
                self.child = Some(child);
                self.temp_file = Some(path);
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(&path);
        if cfg!(windows) {
            return Err(
                "Playback needs ffplay or mpv on PATH. Or use Save Audio and open the file.".into(),
            );
        }
        Err("No audio player found (install PipeWire `pw-play`, `ffplay`, or `mpv`). Use Save Audio to export.".into())
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(path) = self.temp_file.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl Drop for AudioViewState {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
enum ActiveView {
    #[default]
    Mesh,
    Texture(TextureViewState),
    Audio(AudioViewState),
    Text(ViewText),
}

impl ActiveView {
    fn stop_audio(&mut self) {
        if let ActiveView::Audio(a) = self {
            a.stop();
        }
    }
}

/// The top-level workspaces, switched from the menu bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Workspace {
    Viewer,
    Script,
}

pub struct ViewerApp {
    /// The scene shown in the viewport. Public so embedding tools can drive it.
    pub scene: Scene,
    pub viewport: Viewport,
    pub player: AnimPlayer,
    pub builder: CharacterBuilder,
    pub map_builder: MapBuilder,
    /// The viewport shows the Map Builder's layout (keep the camera on edits).
    map_shown: bool,
    /// What was open before the Map Builder took over the viewport; it
    /// comes back when the user leaves the Map Builder tab.
    map_stash: Option<(Scene, ActiveView)>,
    pub photo: PhotoPanel,
    pub weapon_builder: WeaponBuilder,
    right_tab: RightTab,
    tree: ContentTree,
    selected: Option<LoadRequest>,
    loading: Option<LoadRequest>,
    tx: mpsc::Sender<LoadResult>,
    rx: mpsc::Receiver<LoadResult>,
    thumbnails: Vec<Option<egui::TextureHandle>>,
    thumbnails_for: Option<u64>,
    log: Vec<LogLine>,
    started: Instant,
    workspace: Workspace,
    /// The UnrealScript editor workspace.
    pub script: ScriptEditor,
    print: PrintPanel,
    /// The asset scene while a print preview is shown.
    stashed_scene: Option<Scene>,
    ue_version_input: String,
    aes_key_input: String,
    usmap_path_input: String,
    active_view: ActiveView,
    pending_load: Option<LoadRequest>,
    prefs: ViewerPrefs,
    gpu_adapter: String,
    /// Crash notes from the previous session, if it panicked.
    last_crash: Option<String>,
    report: ReportState,
    update_rx: Option<mpsc::Receiver<UpdateCheckOutcome>>,
    update_manual: bool,
    update_available: Option<UpdateRelease>,
    update_dismissed: bool,
    /// Short status text and the time (seconds since start) it was set.
    update_status: Option<(String, f32)>,
}

impl ViewerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        let mut prefs = ViewerPrefs::load();
        theme::apply(&cc.egui_ctx, prefs.theme);
        let (tx, rx) = mpsc::channel();
        let folder = match &start {
            Some(p) if p.is_dir() => p.clone(),
            Some(p) => p.parent().map(Path::to_path_buf).unwrap_or_default(),
            None => default_folder(),
        };
        let mut viewport = Viewport::default();
        prefs.apply_to_options(&mut viewport.options);
        let mut app = ViewerApp {
            scene: Scene::default(),
            viewport,
            player: AnimPlayer::default(),
            builder: CharacterBuilder::default(),
            map_builder: {
                let mut m = MapBuilder::default();
                m.refresh();
                m
            },
            map_shown: false,
            map_stash: None,
            photo: PhotoPanel::default(),
            weapon_builder: WeaponBuilder::default(),
            right_tab: RightTab::Details,
            tree: ContentTree::new(folder),
            selected: None,
            loading: None,
            tx,
            rx,
            thumbnails: Vec::new(),
            thumbnails_for: None,
            log: Vec::new(),
            started: Instant::now(),
            workspace: Workspace::Viewer,
            script: ScriptEditor::default(),
            print: PrintPanel::default(),
            stashed_scene: None,
            ue_version_input: unrealizer_core::package::ue_version::default_version()
                .map(|v| v.to_string())
                .unwrap_or_default(),
            aes_key_input: loaders::aes_key().unwrap_or_default(),
            usmap_path_input: unrealizer_core::assets::ue45::usmap::default_path()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            active_view: ActiveView::Mesh,
            pending_load: None,
            prefs,
            gpu_adapter: cc
                .wgpu_render_state
                .as_ref()
                .map(|rs| {
                    let info = rs.adapter.get_info();
                    format!("{} ({:?})", info.name, info.backend)
                })
                .unwrap_or_else(|| "unknown".to_string()),
            last_crash: diagnostics::read_last_crash(),
            report: ReportState::default(),
            update_rx: None,
            update_manual: false,
            update_available: None,
            update_dismissed: false,
            update_status: None,
        };
        app.log(LogLevel::Info, "Unrealizer viewer ready".into());
        if app.last_crash.is_some() {
            app.log(
                LogLevel::Warn,
                "The previous session crashed. Use Help › Report a Problem… to review and share the details.".into(),
            );
        }
        if app.prefs.check_updates_on_startup {
            app.start_update_check(&cc.egui_ctx, false);
        }
        if let Some(p) = start.as_ref().filter(|p| !p.exists()) {
            app.log(
                LogLevel::Error,
                format!("Can't open {}: no such file or folder", p.display()),
            );
        }
        if let Some(p) = start
            .as_ref()
            .filter(|p| crate::script_editor::is_script_path(p))
        {
            app.workspace = Workspace::Script;
            app.script.open_start(&cc.egui_ctx, p);
            return app;
        }
        if let Some(p) = start.filter(|p| p.is_file()) {
            app.tree.reveal(&p);
            app.request_load(&cc.egui_ctx, p, None);
        }
        app
    }

    fn log(&mut self, level: LogLevel, text: String) {
        let at = self.started.elapsed().as_secs_f32();
        match level {
            LogLevel::Error => tracing::warn!("{text}"),
            _ => tracing::info!("{text}"),
        }
        self.log.push(LogLine { at, level, text });
    }

    /// Load a file in the background; the viewport keeps running meanwhile.
    pub fn request_load(
        &mut self,
        ctx: &egui::Context,
        path: PathBuf,
        object: Option<PackageEntry>,
    ) {
        self.spawn_load(
            ctx,
            LoadRequest {
                path,
                object,
                archive_entry: None,
            },
        );
    }

    /// Load one `.uasset` or `.umap` from inside a `.pak`/`.utoc` archive in the background.
    pub fn request_load_archive(&mut self, ctx: &egui::Context, path: PathBuf, entry: String) {
        self.spawn_load(
            ctx,
            LoadRequest {
                path,
                object: None,
                archive_entry: Some(entry),
            },
        );
    }

    fn has_dirty_text(&self) -> bool {
        matches!(
            &self.active_view,
            ActiveView::Text(txt) if txt.path.is_some() && txt.text != txt.saved
        )
    }

    fn spawn_load(&mut self, ctx: &egui::Context, request: LoadRequest) {
        if self.has_dirty_text() {
            self.pending_load = Some(request);
            self.log(
                LogLevel::Warn,
                "Unsaved edits in text view — Save or Discard in the toolbar first".into(),
            );
            return;
        }
        self.pending_load = None;
        if self.loading.as_ref() == Some(&request) {
            return;
        }
        self.selected = Some(request.clone());
        self.loading = Some(request.clone());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let t = Instant::now();
            let result = match &request.archive_entry {
                Some(entry) => loaders::load_asset_from_archive(&request.path, entry),
                None => loaders::load_asset(&request.path, request.object.as_ref()),
            };
            let _ = tx.send((request, result, t.elapsed().as_secs_f32()));
            ctx.request_repaint();
        });
    }

    fn poll_loads(&mut self, ctx: &egui::Context) {
        while let Ok((request, result, secs)) = self.rx.try_recv() {
            if self.loading.as_ref() == Some(&request) {
                self.loading = None;
            }
            if self.selected.as_ref() != Some(&request) || self.has_dirty_text() {
                continue;
            }
            let label = match (&request.archive_entry, &request.object) {
                (Some(e), _) => format!("{} › {e}", file_name(&request.path)),
                (None, Some(o)) => format!("{} › {}", file_name(&request.path), o.name),
                (None, None) => file_name(&request.path),
            };
            match result {
                Ok(LoadedAsset::Mesh(mesh)) => {
                    self.active_view.stop_audio();
                    self.active_view = ActiveView::Mesh;
                    self.workspace = Workspace::Viewer;
                    self.stashed_scene = None;
                    self.log(
                        LogLevel::Ok,
                        format!(
                            "Loaded {label}: {} verts, {} tris, {} bones ({:.0} ms)",
                            mesh.positions.len(),
                            mesh.triangle_count(),
                            mesh.bones.len(),
                            secs * 1000.0
                        ),
                    );
                    self.show_single(mesh);
                }
                Ok(LoadedAsset::Texture(tex)) => {
                    self.active_view.stop_audio();
                    self.stashed_scene = None;
                    self.workspace = Workspace::Viewer;
                    self.log(
                        LogLevel::Ok,
                        format!(
                            "Opened texture {label}: {}×{}, {} mip(s) ({:.0} ms)",
                            tex.width,
                            tex.height,
                            tex.mips.len(),
                            secs * 1000.0
                        ),
                    );
                    self.active_view = ActiveView::Texture(TextureViewState::new(tex));
                }
                Ok(LoadedAsset::Audio(audio)) => {
                    self.active_view.stop_audio();
                    self.stashed_scene = None;
                    self.workspace = Workspace::Viewer;
                    self.log(
                        LogLevel::Ok,
                        format!(
                            "Opened audio {label}: {} ({} bytes, {:.0} ms)",
                            audio.format,
                            audio.bytes.len(),
                            secs * 1000.0
                        ),
                    );
                    self.active_view = ActiveView::Audio(AudioViewState::new(audio));
                }
                Ok(LoadedAsset::Text(text)) => {
                    self.active_view.stop_audio();
                    self.stashed_scene = None;
                    self.workspace = Workspace::Viewer;
                    self.log(
                        LogLevel::Ok,
                        format!(
                            "Opened {} {label}: {} lines ({:.0} ms)",
                            text.language,
                            text.text.lines().count(),
                            secs * 1000.0
                        ),
                    );
                    self.active_view = ActiveView::Text(text);
                }
                Ok(LoadedAsset::Script { path, class }) => {
                    self.active_view.stop_audio();
                    self.workspace = Workspace::Script;
                    self.script.open_package_class(ctx, &path, class);
                    self.log(
                        LogLevel::Ok,
                        format!("Opened {label} in UnrealScript editor"),
                    );
                }
                Err(e) => self.log(LogLevel::Error, format!("{label}: {e:#}")),
            }
        }
    }

    fn set_update_status(&mut self, text: String) {
        self.update_status = Some((text, self.started.elapsed().as_secs_f32()));
    }

    /// Start a background release check. Startup checks stay quiet on failure.
    fn start_update_check(&mut self, ctx: &egui::Context, manual: bool) {
        if self.update_rx.is_some() {
            self.update_manual |= manual;
            if manual {
                self.set_update_status("Already checking for updates…".into());
            }
            return;
        }
        self.update_manual = manual;
        if manual {
            self.set_update_status("Checking for updates…".into());
        }
        self.update_rx = Some(updater::spawn_update_check(
            env!("CARGO_PKG_VERSION"),
            ctx.clone(),
        ));
    }

    fn poll_update(&mut self) {
        let Some(rx) = &self.update_rx else {
            return;
        };
        let outcome = match rx.try_recv() {
            Ok(o) => o,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.update_rx = None;
                return;
            }
        };
        self.update_rx = None;
        let manual = self.update_manual;
        match outcome {
            UpdateCheckOutcome::Available(rel) => {
                let v = rel.display_version();
                self.log(
                    LogLevel::Ok,
                    format!(
                        "Update available: {v} (click ⬆ in the menu bar to open the download page)"
                    ),
                );
                if manual {
                    self.set_update_status(format!("Update available: {v}"));
                }
                self.update_dismissed = false;
                self.update_available = Some(rel);
            }
            UpdateCheckOutcome::UpToDate { current } => {
                if manual {
                    self.log(
                        LogLevel::Info,
                        format!("Unrealizer v{current} is up to date"),
                    );
                    self.set_update_status("Up to date".into());
                }
            }
            UpdateCheckOutcome::Failed(err) => {
                if manual {
                    self.log(LogLevel::Warn, format!("Update check failed: {err}"));
                    self.set_update_status("Update check failed".into());
                } else {
                    tracing::debug!("startup update check failed: {err}");
                }
            }
        }
    }

    fn recent_log_lines(&self) -> Vec<String> {
        let start = self.log.len().saturating_sub(diagnostics::REPORT_LOG_LINES);
        self.log[start..]
            .iter()
            .map(|l| format!("[{:>7.2}] {}: {}", l.at, l.level.tag(), l.text))
            .collect()
    }

    /// What the viewer is showing, for the bug report (no pixel or mesh data).
    fn asset_snapshot(&self, probe: Option<String>) -> Option<AssetSnapshot> {
        let sel = self.selected.as_ref()?;
        let mut snap = AssetSnapshot::default().with_path(&sel.path);
        snap.export = sel
            .object
            .as_ref()
            .map(|o| format!("{} ({})", o.name, o.class));
        snap.archive_entry = sel.archive_entry.clone();
        snap.package_summary = probe;
        snap.view = match &self.active_view {
            ActiveView::Mesh => {
                let meshes: Vec<MeshSummary> = self
                    .scene
                    .models()
                    .iter()
                    .take(4)
                    .map(|m| MeshSummary {
                        name: m.mesh.name.clone(),
                        vertices: m.mesh.positions.len(),
                        triangles: m.mesh.triangle_count(),
                        bones: m.mesh.bones.len(),
                        materials: m
                            .mesh
                            .materials
                            .iter()
                            .take(16)
                            .map(|mat| MaterialSummary {
                                name: mat.name.clone(),
                                blend_mode: format!("{:?}", mat.blend_mode),
                                alpha_cutoff: mat.alpha_cutoff,
                                masked: mat.masked,
                                unlit: mat.unlit,
                                texture_dims: mat.texture.as_ref().map(|t| (t.width, t.height)),
                            })
                            .collect(),
                    })
                    .collect();
                if meshes.is_empty() {
                    ViewDetails::None
                } else {
                    ViewDetails::Mesh(meshes)
                }
            }
            ActiveView::Texture(tv) => ViewDetails::Texture {
                name: tv.tex.name.clone(),
                width: tv.tex.width,
                height: tv.tex.height,
                format: tv.tex.format.clone(),
                mips: tv.tex.mips.len(),
                channel: tv.channel.label().to_string(),
                shader_summary: tv.tex.shader_summary.clone(),
            },
            ActiveView::Audio(av) => ViewDetails::Audio {
                name: av.audio.name.clone(),
                format: av.audio.format.clone(),
                bytes: av.audio.bytes.len(),
                sample_rate: av.audio.sample_rate,
                channels: av.audio.channels,
                duration_secs: av.audio.duration_secs,
            },
            ActiveView::Text(t) => ViewDetails::Text {
                name: t.name.clone(),
                language: t.language.clone(),
                lines: t.text.lines().count(),
                bytes: t.text.len(),
            },
        };
        let ver = self.ue_version_input.trim();
        snap.ue_version_override = (!ver.is_empty()).then(|| ver.to_string());
        let usmap = self.usmap_path_input.trim();
        snap.usmap = Path::new(usmap)
            .file_name()
            .filter(|_| !usmap.is_empty())
            .map(|n| n.to_string_lossy().into_owned());
        snap.aes_key_set = !self.aes_key_input.trim().is_empty() || loaders::aes_key().is_some();
        Some(snap)
    }

    fn rebuild_report(&mut self) {
        let input = BugReportInput {
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            gpu: self.gpu_adapter.clone(),
            game: self.report.game.clone(),
            summary: self.report.summary.clone(),
            snapshot: self.asset_snapshot(self.report.probe.clone()),
            crash: if self.report.include_crash {
                self.last_crash.clone()
            } else {
                None
            },
            log_lines: self.recent_log_lines(),
        };
        self.report.bundle = Some(diagnostics::build_bug_report(&input));
    }

    /// Open the report window. This is the only place the disk is probed.
    fn open_report(&mut self) {
        self.report.open = true;
        self.report.include_crash = self.last_crash.is_some();
        self.report.copied_at = None;
        self.report.probe = self
            .selected
            .as_ref()
            .filter(|s| s.archive_entry.is_none())
            .and_then(|s| diagnostics::probe_package_summary(&s.path));
        self.rebuild_report();
    }

    fn open_logs_folder(&mut self) {
        match diagnostics::log_dir() {
            Some(dir) => {
                if let Err(e) = diagnostics::open_folder(&dir) {
                    self.log(LogLevel::Error, format!("Open logs folder: {e}"));
                }
            }
            None => self.log(
                LogLevel::Warn,
                "No log folder is available on this system".into(),
            ),
        }
    }

    fn report_window(&mut self, ctx: &egui::Context) {
        if !self.report.open {
            return;
        }
        let mut open = true;
        let mut rebuild = false;
        let mut close = false;
        let mut clear_crash = false;
        let mut open_logs = false;
        let mut copy: Option<(String, Option<String>)> = None;
        let has_crash = self.last_crash.is_some();
        let bundle = self.report.bundle.clone();
        egui::Window::new("Report a Problem")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            // Open in the middle, clear of the menu bar.
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .default_width(640.0)
            .default_height(580.0)
            .show(ctx, |ui| {
                ui.label(
                    "Nothing is sent automatically. Review every line below before sharing, \
                     and never attach copyrighted game files.",
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Game & platform:");
                    rebuild |= ui
                        .add(
                            egui::TextEdit::singleline(&mut self.report.game)
                                .hint_text("e.g. UT2004 PC")
                                .desired_width(f32::INFINITY),
                        )
                        .changed();
                });
                ui.label("What happened (optional):");
                rebuild |= ui
                    .add(
                        egui::TextEdit::multiline(&mut self.report.summary)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY),
                    )
                    .changed();
                if has_crash {
                    ui.horizontal(|ui| {
                        rebuild |= ui
                            .checkbox(&mut self.report.include_crash, "Include previous crash log")
                            .changed();
                        if ui.button("Clear crash notice").clicked() {
                            clear_crash = true;
                        }
                    });
                }
                ui.separator();
                ui.label(RichText::new("Report preview (read-only)").color(theme::text_dim()));
                let preview_h = (ui.available_height() - 40.0).max(120.0);
                egui::ScrollArea::vertical()
                    .max_height(preview_h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let mut text = bundle.as_ref().map_or("", |b| b.markdown.as_str());
                        ui.add(
                            egui::TextEdit::multiline(&mut text)
                                .font(egui::TextStyle::Monospace)
                                .desired_width(f32::INFINITY),
                        );
                    });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if let Some(b) = &bundle {
                        if ui
                            .button("Open GitHub Issue")
                            .on_hover_text("Copies the full report, then opens a pre-filled issue")
                            .clicked()
                        {
                            copy = Some((b.markdown.clone(), Some(b.github_url.clone())));
                        }
                        if ui.button("Copy for ModDB / Discord").clicked() {
                            copy = Some((b.markdown.clone(), None));
                        }
                    }
                    if ui.button("Open Logs Folder").clicked() {
                        open_logs = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if self
                        .report
                        .copied_at
                        .is_some_and(|t| t.elapsed().as_secs_f32() < 3.0)
                    {
                        ui.label(RichText::new("Copied!").color(theme::ok()));
                    }
                });
            });
        if let Some((text, url)) = copy {
            ctx.copy_text(text);
            if let Some(url) = url {
                ctx.open_url(egui::OpenUrl::new_tab(url));
            }
            self.report.copied_at = Some(Instant::now());
            ctx.request_repaint_after(std::time::Duration::from_millis(3100));
        }
        if clear_crash {
            diagnostics::clear_last_crash();
            self.last_crash = None;
            self.report.include_crash = false;
            rebuild = true;
        }
        if open_logs {
            self.open_logs_folder();
        }
        if rebuild {
            self.rebuild_report();
        }
        if close || !open {
            self.report.open = false;
        }
    }

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("menu")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_deep())
                    .inner_margin(egui::Margin::symmetric(8, 4)),
            )
            .show(ui, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.label(
                        RichText::new("⚡ UNREALIZER")
                            .strong()
                            .color(theme::text_bright()),
                    );
                    ui.add_space(12.0);
                    ui.selectable_value(&mut self.workspace, Workspace::Viewer, "👁 Viewer");
                    ui.selectable_value(&mut self.workspace, Workspace::Script, "📜 UnrealScript");
                    ui.add_space(12.0);
                    ui.menu_button("File", |ui| {
                        let can_print =
                            self.selected.is_some() && matches!(self.active_view, ActiveView::Mesh);
                        if ui
                            .add_enabled(can_print, egui::Button::new("⬇ 3D Print…"))
                            .on_hover_text(
                                "Export the open asset for a 3D printer (STL / 3MF / OBJ)",
                            )
                            .clicked()
                        {
                            self.open_print(ui.ctx());
                        }
                        if ui.button("Clear viewport").clicked() {
                            self.active_view.stop_audio();
                            self.active_view = ActiveView::Mesh;
                            self.leave_map_view();
                            self.scene.clear();
                            self.selected = None;
                        }
                        if ui.button("Quit").clicked() {
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                    ui.menu_button("Tools", |ui| {
                        if ui.button("🔨 Character Builder").clicked() {
                            self.right_tab = RightTab::Builder;
                        }
                        if ui.button("🗺 Map Builder").clicked() {
                            self.right_tab = RightTab::Map;
                            self.map_builder.refresh();
                        }
                        if ui.button("📷 Photo Mode").clicked() {
                            self.right_tab = RightTab::Photo;
                        }
                        if ui.button("🔫 Weapon Builder").clicked() {
                            self.right_tab = RightTab::Weapons;
                        }
                    });
                    let mut view_update = crate::prefs::LookUpdate::default();
                    let active_theme = self.prefs.theme;
                    ui.menu_button("View", |ui| {
                        ui.label(RichText::new("Shading").color(theme::text_dim()));
                        for mode in crate::render::ViewMode::ALL {
                            if ui
                                .radio_value(&mut self.prefs.view_mode, mode, mode.label())
                                .changed()
                            {
                                view_update.changed = true;
                                view_update.commit = true;
                            }
                        }
                        ui.separator();
                        ui.label(RichText::new("Backdrop").color(theme::text_dim()));
                        for preset in crate::render::BackdropPreset::ALL {
                            if ui
                                .radio_value(&mut self.prefs.backdrop, preset, preset.label())
                                .changed()
                            {
                                view_update.changed = true;
                                view_update.commit = true;
                            }
                        }
                        ui.separator();
                        let sub = self.prefs.draw_look_controls(ui, active_theme);
                        view_update.changed |= sub.changed;
                        view_update.commit |= sub.commit;
                        ui.separator();
                        if ui.checkbox(&mut self.prefs.show_grid, "Grid").changed() {
                            view_update.changed = true;
                            view_update.commit = true;
                        }
                        if ui
                            .checkbox(&mut self.prefs.show_bones, "Skeleton")
                            .changed()
                        {
                            view_update.changed = true;
                            view_update.commit = true;
                        }
                    });
                    if view_update.changed {
                        self.prefs.apply_to_options(&mut self.viewport.options);
                    }
                    if view_update.commit {
                        self.prefs.save();
                    }
                    ui.menu_button("Theme", |ui| {
                        ui.label(RichText::new("Interface theme").color(theme::text_dim()));
                        for kind in theme::ThemeKind::ALL {
                            let prev_theme = self.prefs.theme;
                            if ui
                                .radio_value(&mut self.prefs.theme, kind, kind.label())
                                .changed()
                            {
                                theme::apply(ui.ctx(), kind);
                                if self.prefs.backdrop == prev_theme.default_backdrop() {
                                    self.prefs.backdrop = kind.default_backdrop();
                                }
                                self.prefs.apply_to_options(&mut self.viewport.options);
                                self.prefs.save();
                            }
                        }
                    });
                    let mut apply_ue45 = false;
                    ui.menu_button("UE4/5", |ui| {
                        ui.label(
                            RichText::new("Unversioned package settings").color(theme::text_dim()),
                        );
                        ui.horizontal(|ui| {
                            ui.label("Version:");
                            if ui.button("Auto").clicked() {
                                self.ue_version_input.clear();
                                apply_ue45 = true;
                            }
                            for preset in ["ut4", "4.18", "4.22", "4.27", "5.1", "5.4"] {
                                if ui.button(preset).clicked() {
                                    self.ue_version_input = preset.to_string();
                                    apply_ue45 = true;
                                }
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.label("Custom:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.ue_version_input)
                                    .desired_width(140.0)
                                    .hint_text("e.g. 4.18, 5.1, ut4"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label("AES key:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.aes_key_input)
                                    .desired_width(240.0)
                                    .hint_text("hex or base64 (optional)"),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(".usmap:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.usmap_path_input)
                                    .desired_width(240.0)
                                    .hint_text("path/to/mappings.usmap (optional)"),
                            );
                        });
                        if ui.button("Apply").clicked() {
                            apply_ue45 = true;
                            ui.close_kind(egui::UiKind::Menu);
                        }
                    });
                    if apply_ue45 {
                        self.apply_ue45_settings();
                    }
                    ui.menu_button("Help", |ui| {
                        if ui.button("🐞 Report a Problem…").clicked() {
                            self.open_report();
                            ui.close_kind(egui::UiKind::Menu);
                        }
                        if ui.button("📂 Open Logs Folder").clicked() {
                            self.open_logs_folder();
                            ui.close_kind(egui::UiKind::Menu);
                        }
                        ui.separator();
                        if ui.button("🔄 Check for Updates").clicked() {
                            self.start_update_check(&ui.ctx().clone(), true);
                            ui.close_kind(egui::UiKind::Menu);
                        }
                        if ui
                            .checkbox(
                                &mut self.prefs.check_updates_on_startup,
                                "Check for updates on startup",
                            )
                            .changed()
                        {
                            self.prefs.save();
                        }
                        ui.separator();
                        ui.label("Unrealizer asset viewer");
                        ui.label(
                            RichText::new("UT99 · UT2004 · UC2 · UT3 · UE4 · UE5")
                                .color(theme::text_dim()),
                        );
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(rel) = self.update_available.clone() {
                            if !self.update_dismissed {
                                if ui.small_button("×").on_hover_text("Dismiss").clicked() {
                                    self.update_dismissed = true;
                                }
                                if ui
                                    .button(
                                        RichText::new(format!(
                                            "⬆ Update {}",
                                            rel.display_version()
                                        ))
                                        .color(theme::accent_warm()),
                                    )
                                    .on_hover_text("Open the download page")
                                    .clicked()
                                {
                                    ui.ctx().open_url(egui::OpenUrl::new_tab(rel.url));
                                }
                            }
                        }
                    });
                });
            });
    }

    fn open_print(&mut self, ctx: &egui::Context) {
        if let Some(sel) = self.selected.clone() {
            self.print
                .open_for(ctx, &sel.path, sel.object.map(|o| o.name));
        }
    }

    fn print_window(&mut self, ctx: &egui::Context) {
        for action in self.print.ui(ctx) {
            match action {
                PrintAction::ShowPreview(mesh) => {
                    if self.stashed_scene.is_none() {
                        self.stashed_scene = Some(self.scene.clone());
                    }
                    self.scene.set_single(*mesh);
                }
                PrintAction::RestoreAsset => {
                    if let Some(s) = self.stashed_scene.take() {
                        // Its older revision differs from the preview's, so
                        // the viewport re-uploads it.
                        self.scene = s;
                        // The animation bar reset to the bind pose when the
                        // preview replaced the asset; match it, or the asset
                        // comes back frozen mid-animation.
                        self.scene.set_pose(0, None);
                    }
                }
                PrintAction::Log(ok, text) => {
                    self.log(if ok { LogLevel::Ok } else { LogLevel::Error }, text)
                }
            }
        }
    }

    fn content_browser(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::left("content_browser")
            .resizable(true)
            .default_size(320.0)
            .min_size(220.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::panel_header(ui, "🗁", "Content Browser");
                egui::Frame::new()
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            if ui.button("⬆").on_hover_text("Parent folder").clicked() {
                                if let Some(parent) = self.tree.root().and_then(Path::parent) {
                                    self.tree.set_root(parent.to_path_buf());
                                }
                            }
                            let edit = ui.add(
                                egui::TextEdit::singleline(&mut self.tree.path_edit)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("Folder path"),
                            );
                            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let path = PathBuf::from(self.tree.path_edit.trim());
                                self.tree.set_root(path);
                            }
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.tree.filter)
                                .desired_width(f32::INFINITY)
                                .hint_text("🔍 Search assets"),
                        );
                    });
                ui.separator();
                let events = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let hl = TreeHighlight {
                            path: self.selected.as_ref().map(|s| s.path.as_path()),
                            object: self.selected.as_ref().and_then(|s| s.object.as_ref()),
                            loading: self.loading.as_ref().map(|l| l.path.as_path()),
                        };
                        self.tree.ui(ui, hl)
                    })
                    .inner;
                for event in events {
                    match event {
                        TreeEvent::Load(path, obj) => self.request_load(&ctx, path, obj),
                        TreeEvent::LoadArchive(archive, entry) => {
                            self.request_load_archive(&ctx, archive, entry)
                        }
                        TreeEvent::Error(e) => self.log(LogLevel::Warn, e),
                    }
                }
            });
    }

    fn apply_ue45_settings(&mut self) {
        use unrealizer_core::assets::ue45::usmap;
        use unrealizer_core::package::ue_version::{self, UeVersion};

        let ver_text = self.ue_version_input.trim();
        let parsed_ver = match if ver_text.is_empty() {
            Ok(None)
        } else {
            ver_text.parse::<UeVersion>().map(Some)
        } {
            Ok(v) => v,
            Err(e) => {
                self.log(LogLevel::Error, format!("UE4/5 version: {e}"));
                return;
            }
        };
        let aes = self.aes_key_input.trim().to_string();
        if !aes.is_empty() {
            if let Err(e) = unrealizer_core::archive::AesKey::parse(&aes) {
                self.log(LogLevel::Error, format!("AES key: {e}"));
                return;
            }
        }
        ue_version::set_default(parsed_ver);
        loaders::set_aes_key((!aes.is_empty()).then_some(aes));
        let usmap_text = self.usmap_path_input.trim();
        if usmap_text.is_empty() {
            usmap::clear_default_path();
        } else {
            usmap::set_default_path(PathBuf::from(usmap_text));
        }
        self.tree.clear_ue45_cache();
        let ver_label = if ver_text.is_empty() {
            "Auto"
        } else {
            ver_text
        };
        self.log(
            LogLevel::Info,
            format!("UE4/5 settings updated (version: {ver_label})"),
        );
    }

    fn refresh_thumbnails(&mut self, ctx: &egui::Context) {
        if self.thumbnails_for == Some(self.scene.revision()) {
            return;
        }
        self.thumbnails_for = Some(self.scene.revision());
        self.thumbnails = self
            .scene
            .models()
            .first()
            .map(|m| {
                m.mesh
                    .materials
                    .iter()
                    .map(|mat| {
                        let img = mat.texture.as_ref()?;
                        let pixels_ok = (img.width as usize)
                            .checked_mul(img.height as usize)
                            .and_then(|n| n.checked_mul(4))
                            == Some(img.pixels.len());
                        pixels_ok.then(|| {
                            ctx.load_texture(
                                &img.name,
                                egui::ColorImage::from_rgba_unmultiplied(
                                    [img.width as usize, img.height as usize],
                                    &img.pixels,
                                ),
                                egui::TextureOptions::LINEAR,
                            )
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    fn details(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        self.refresh_thumbnails(&ui.ctx().clone());
        egui::Panel::right("details")
            .resizable(true)
            .default_size(330.0)
            .min_size(260.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::header_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.selectable_value(&mut self.right_tab, RightTab::Details, "☰ Details");
                        ui.selectable_value(
                            &mut self.right_tab,
                            RightTab::Builder,
                            "🔨 Character Builder",
                        );
                        if ui
                            .selectable_value(&mut self.right_tab, RightTab::Map, "🗺 Map Builder")
                            .clicked()
                        {
                            self.map_builder.refresh();
                        }
                        ui.selectable_value(&mut self.right_tab, RightTab::Photo, "📷 Photo");
                        ui.selectable_value(
                            &mut self.right_tab,
                            RightTab::Weapons,
                            "🔫 Weapon Builder",
                        );
                    });
                });
                // Photo mode's Render button stays on screen while the
                // settings above it scroll.
                if self.right_tab == RightTab::Photo {
                    egui::Panel::bottom("photo_actions")
                        .frame(
                            egui::Frame::new()
                                .fill(theme::bg_header())
                                .inner_margin(egui::Margin::same(8)),
                        )
                        .show(ui, |ui| self.photo_actions(ui, frame));
                }
                // Scroll both ways: content wider than the panel must scroll,
                // not push the panel across the viewport.
                egui::ScrollArea::both()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::same(8))
                            .show(ui, |ui| match self.right_tab {
                                RightTab::Details => self.details_body(ui),
                                RightTab::Builder => self.builder_body(ui),
                                RightTab::Map => self.map_body(ui),
                                RightTab::Photo => self.photo_body(ui),
                                RightTab::Weapons => self.weapon_builder_body(ui),
                            });
                    });
            });
    }

    fn builder_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        self.handle_builder_events(events);
    }

    fn weapon_builder_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.weapon_builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        self.handle_builder_events(events);
    }

    fn handle_builder_events(&mut self, events: Vec<BuilderEvent>) {
        for event in events {
            match event {
                BuilderEvent::Show { mesh, keep_camera } => {
                    self.show_viewport();
                    self.show_single_with_camera(*mesh, keep_camera);
                }
                BuilderEvent::ShowMany {
                    models,
                    keep_camera,
                } => {
                    self.show_viewport();
                    self.leave_map_view();
                    self.viewport.keep_camera = keep_camera;
                    self.scene.clear();
                    for (mesh, transform) in models {
                        self.scene.add(mesh, transform);
                    }
                }
                BuilderEvent::Info(text) => self.log(LogLevel::Ok, text),
                BuilderEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    /// Show one asset; the camera frames it.
    fn show_single(&mut self, mesh: ViewMesh) {
        self.show_single_with_camera(mesh, false);
    }

    fn show_single_with_camera(&mut self, mesh: ViewMesh, keep_camera: bool) {
        self.leave_map_view();
        self.viewport.keep_camera = keep_camera;
        self.scene.set_single(mesh);
    }

    /// A builder drew something in the viewport: bring it forward if a
    /// texture, sound or text view was covering it.
    fn show_viewport(&mut self) {
        self.active_view.stop_audio();
        self.active_view = ActiveView::Mesh;
    }

    /// The viewport is about to show something other than the Map Builder's
    /// layout, so there is no earlier view left to bring back.
    fn leave_map_view(&mut self) {
        self.map_shown = false;
        self.map_stash = None;
    }

    /// Leaving the Map Builder tab brings back the asset that was open
    /// before the map took over the viewport. With nothing to bring back,
    /// the map stays up.
    fn restore_after_map(&mut self) {
        if !self.map_shown || self.right_tab == RightTab::Map {
            return;
        }
        if let Some((scene, view)) = self.map_stash.take() {
            self.map_shown = false;
            self.viewport.keep_camera = false;
            // Its older revision differs from the map's, so the viewport
            // re-uploads it and the animation bar resets to the bind pose.
            self.scene = scene;
            self.scene.set_pose(0, None);
            // A texture or sound opened since then stays on screen.
            if matches!(self.active_view, ActiveView::Mesh) {
                self.active_view = view;
            }
            // Frame it now: photo mode, if that is where the user went,
            // takes over the camera before the viewport would.
            self.viewport.frame_scene(&self.scene);
        }
    }

    fn map_body(&mut self, ui: &mut egui::Ui) {
        let selection = self
            .selected
            .as_ref()
            .map(|s| (s.path.clone(), s.object.clone()));
        let events = self.map_builder.ui(
            ui,
            selection.as_ref().map(|(p, o)| (p.as_path(), o.as_ref())),
        );
        for event in events {
            match event {
                MapEvent::Show(models) => {
                    // Frame the layout when it first appears, then leave the
                    // camera where the user put it while they edit.
                    self.viewport.keep_camera = self.map_shown;
                    // The map draws in the viewport, so bring that forward
                    // if a texture, sound or text view was covering it.
                    self.active_view.stop_audio();
                    let view = std::mem::take(&mut self.active_view);
                    if !self.map_shown
                        && (!self.scene.models().is_empty() || !matches!(view, ActiveView::Mesh))
                    {
                        self.map_stash = Some((self.scene.clone(), view));
                    }
                    self.map_shown = true;
                    self.scene.clear();
                    for (mesh, transform) in models {
                        self.scene.add_shared(mesh, transform);
                    }
                }
                MapEvent::Info(text) => self.log(LogLevel::Ok, text),
                MapEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    fn photo_body(&mut self, ui: &mut egui::Ui) {
        self.photo
            .settings_ui(ui, &self.scene, &mut self.viewport, &self.player);
    }

    fn photo_actions(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let events =
            self.photo
                .actions_ui(ui, frame, &self.scene, &mut self.viewport, &self.player);
        self.photo_events(events);
    }

    fn photo_events(&mut self, events: Vec<PhotoEvent>) {
        for event in events {
            match event {
                PhotoEvent::Info(text) => self.log(LogLevel::Ok, text),
                PhotoEvent::Error(text) => self.log(LogLevel::Error, text),
            }
        }
    }

    fn details_body(&mut self, ui: &mut egui::Ui) {
        match &self.active_view {
            ActiveView::Texture(tv) => {
                ui.label(
                    RichText::new(&tv.tex.name)
                        .size(17.0)
                        .strong()
                        .color(theme::text_bright()),
                );
                ui.horizontal(|ui| {
                    theme::badge(ui, "Texture", theme::family_color("Image"));
                    ui.label(
                        RichText::new(&tv.tex.source)
                            .color(theme::text_dim())
                            .size(11.0),
                    );
                });
                ui.add_space(6.0);
                egui::Grid::new("tex_stats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Dimensions").color(theme::text_dim()));
                        ui.label(format!("{} × {} px", tv.tex.width, tv.tex.height));
                        ui.end_row();
                        ui.label(RichText::new("Format").color(theme::text_dim()));
                        ui.label(&tv.tex.format);
                        ui.end_row();
                        ui.label(RichText::new("Mip levels").color(theme::text_dim()));
                        ui.label(tv.tex.mips.len().to_string());
                        ui.end_row();
                        ui.label(RichText::new("Channel view").color(theme::text_dim()));
                        ui.label(tv.channel.label());
                        ui.end_row();
                        if let Some(summary) = &tv.tex.shader_summary {
                            ui.label(RichText::new("Shader").color(theme::text_dim()));
                            ui.add(egui::Label::new(summary).wrap());
                            ui.end_row();
                        }
                    });
                return;
            }
            ActiveView::Audio(av) => {
                ui.label(
                    RichText::new(&av.audio.name)
                        .size(17.0)
                        .strong()
                        .color(theme::text_bright()),
                );
                ui.horizontal(|ui| {
                    theme::badge(ui, "Audio", theme::family_color("Audio"));
                    ui.label(
                        RichText::new(&av.audio.source)
                            .color(theme::text_dim())
                            .size(11.0),
                    );
                });
                ui.add_space(6.0);
                egui::Grid::new("audio_stats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Container").color(theme::text_dim()));
                        ui.label(format!("{} (.{})", av.audio.format, av.audio.extension));
                        ui.end_row();
                        ui.label(RichText::new("Size").color(theme::text_dim()));
                        ui.label(format!("{} bytes", av.audio.bytes.len()));
                        ui.end_row();
                        if let Some(sr) = av.audio.sample_rate {
                            ui.label(RichText::new("Sample rate").color(theme::text_dim()));
                            ui.label(format!("{sr} Hz"));
                            ui.end_row();
                        }
                        if let Some(ch) = av.audio.channels {
                            ui.label(RichText::new("Channels").color(theme::text_dim()));
                            ui.label(ch.to_string());
                            ui.end_row();
                        }
                        if let Some(dur) = av.audio.duration_secs {
                            ui.label(RichText::new("Duration").color(theme::text_dim()));
                            ui.label(format!("{dur:.2} s"));
                            ui.end_row();
                        }
                    });
                return;
            }
            ActiveView::Text(txt) => {
                ui.label(
                    RichText::new(&txt.name)
                        .size(17.0)
                        .strong()
                        .color(theme::text_bright()),
                );
                ui.horizontal(|ui| {
                    theme::badge(ui, &txt.language, theme::family_color("Config"));
                    ui.label(
                        RichText::new(&txt.source)
                            .color(theme::text_dim())
                            .size(11.0),
                    );
                });
                ui.add_space(6.0);
                egui::Grid::new("text_stats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label(RichText::new("Lines").color(theme::text_dim()));
                        ui.label(txt.text.lines().count().to_string());
                        ui.end_row();
                        ui.label(RichText::new("Bytes").color(theme::text_dim()));
                        ui.label(txt.text.len().to_string());
                        ui.end_row();
                        ui.label(RichText::new("Editable").color(theme::text_dim()));
                        ui.label(if txt.path.is_some() {
                            "Yes"
                        } else {
                            "Read-only summary"
                        });
                        ui.end_row();
                    });
                return;
            }
            ActiveView::Mesh => {}
        }
        let Some(model) = self.scene.models().first() else {
            ui.label(RichText::new("Nothing selected").color(theme::text_dim()));
            return;
        };
        let mesh = model.mesh.clone();
        ui.label(
            RichText::new(&mesh.name)
                .size(17.0)
                .strong()
                .color(theme::text_bright()),
        );
        ui.horizontal(|ui| {
            theme::badge(ui, mesh.kind.label(), theme::accent_warm());
            ui.label(
                RichText::new(&mesh.source)
                    .color(theme::text_dim())
                    .size(11.0),
            );
        });
        ui.add_space(6.0);

        egui::CollapsingHeader::new("Mesh")
            .default_open(true)
            .show(ui, |ui| {
                egui::Grid::new("stats")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        let mut row = |k: &str, v: String| {
                            ui.label(RichText::new(k).color(theme::text_dim()));
                            ui.label(v);
                            ui.end_row();
                        };
                        row("Vertices", mesh.positions.len().to_string());
                        row("Triangles", mesh.triangle_count().to_string());
                        row("Sections", mesh.sections.len().to_string());
                        row("Materials", mesh.materials.len().to_string());
                        row("Bones", mesh.bones.len().to_string());
                        row("Animations", mesh.animation_names.len().to_string());
                        if mesh.morph_target_count > 0 {
                            row("Morph frames", mesh.morph_target_count.to_string());
                        }
                        if let Some((lo, hi)) = mesh.bounds() {
                            let s = hi - lo;
                            row(
                                "Bounds (uu)",
                                format!("{:.0} × {:.0} × {:.0}", s.x, s.y, s.z),
                            );
                        }
                    });
            });

        egui::CollapsingHeader::new(format!("Materials ({})", mesh.materials.len()))
            .default_open(true)
            .show(ui, |ui| {
                for (i, mat) in mesh.materials.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let size = egui::vec2(36.0, 36.0);
                        match self.thumbnails.get(i).and_then(|t| t.as_ref()) {
                            Some(tex) => {
                                ui.add(egui::Image::new((tex.id(), size)).corner_radius(2));
                            }
                            None => {
                                let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
                                let c = mat.base_color;
                                ui.painter().rect_filled(
                                    rect,
                                    2.0,
                                    Color32::from_rgb(
                                        (c[0] * 255.0) as u8,
                                        (c[1] * 255.0) as u8,
                                        (c[2] * 255.0) as u8,
                                    ),
                                );
                            }
                        }
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&mat.name).color(theme::text_bright()));
                            let mut flags = Vec::new();
                            match mat.blend_mode {
                                unrealizer_core::ir::material::BlendMode::Opaque => {}
                                unrealizer_core::ir::material::BlendMode::Masked => {
                                    flags.push(format!("Masked @ {:.2}", mat.alpha_cutoff))
                                }
                                unrealizer_core::ir::material::BlendMode::Translucent => {
                                    flags.push("Translucent".into())
                                }
                                unrealizer_core::ir::material::BlendMode::Additive => {
                                    flags.push("Additive".into())
                                }
                                unrealizer_core::ir::material::BlendMode::Modulate => {
                                    flags.push("Modulate".into())
                                }
                            }
                            if mat.unlit {
                                flags.push("Unlit".into());
                            }
                            let detail = match &mat.texture {
                                Some(t) => format!("Slot {i} · {}×{}", t.width, t.height),
                                None => format!("Slot {i} · no texture"),
                            };
                            let detail = if flags.is_empty() {
                                detail
                            } else {
                                format!("{detail} · {}", flags.join(", "))
                            };
                            ui.label(RichText::new(detail).size(11.0).color(theme::text_dim()));
                        });
                    });
                }
                // A package opened away from its game shows flat slot colours:
                // say where the viewer looked for the skin.
                let untextured = mesh
                    .materials
                    .iter()
                    .filter(|m| m.texture.is_none())
                    .count();
                // Only for the asset as loaded from its file: a print preview
                // or a builder's mix has flat colours for its own reasons.
                let from_package = matches!(
                    mesh.kind,
                    crate::scene::AssetKind::Character
                        | crate::scene::AssetKind::StaticMesh
                        | crate::scene::AssetKind::VertexMesh
                ) && self
                    .selected
                    .as_ref()
                    .is_some_and(|s| mesh.source.ends_with(file_name(&s.path).as_str()));
                if untextured > 0 && from_package {
                    let which = if untextured == mesh.materials.len() {
                        "No skin found".to_string()
                    } else {
                        format!(
                            "{untextured} of {} slots have no skin",
                            mesh.materials.len()
                        )
                    };
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "{which}: it is not in this package, beside it, or in its \
                             game's texture folders."
                        ))
                        .size(11.0)
                        .color(theme::text_dim()),
                    );
                }
            });

        if !mesh.bones.is_empty() {
            egui::CollapsingHeader::new(format!("Skeleton ({})", mesh.bones.len()))
                .default_open(false)
                .show(ui, |ui| {
                    let mut children: Vec<Vec<usize>> = vec![Vec::new(); mesh.bones.len()];
                    let mut roots = Vec::new();
                    for (i, b) in mesh.bones.iter().enumerate() {
                        match b.parent {
                            Some(p) if p < mesh.bones.len() && p != i => children[p].push(i),
                            _ => roots.push(i),
                        }
                    }
                    let mut stack: Vec<(usize, usize)> =
                        roots.into_iter().rev().map(|r| (r, 0)).collect();
                    let mut shown = 0;
                    while let Some((i, depth)) = stack.pop() {
                        shown += 1;
                        if shown > 2000 || depth > 256 {
                            break;
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 10.0);
                            ui.label(RichText::new(format!("• {}", mesh.bones[i].name)).size(12.0));
                        });
                        for &c in children[i].iter().rev() {
                            stack.push((c, depth + 1));
                        }
                    }
                });
        }

        if !mesh.animation_names.is_empty() {
            egui::CollapsingHeader::new(format!("Animations ({})", mesh.animation_names.len()))
                .default_open(false)
                .show(ui, |ui| match mesh.skin.as_ref() {
                    Some(skin) => {
                        for (i, a) in skin.animations.iter().enumerate() {
                            let playing = self.player.current == Some(i);
                            let label = format!("▶ {}  ({:.1}s)", a.name, a.duration);
                            if ui
                                .selectable_label(playing, RichText::new(label).size(12.0))
                                .clicked()
                            {
                                self.player.play(i);
                            }
                        }
                    }
                    None => {
                        for name in &mesh.animation_names {
                            ui.label(RichText::new(format!("▶ {name}")).size(12.0));
                        }
                    }
                });
        }
    }

    fn output_log(&mut self, ui: &mut egui::Ui) {
        let mut want_report = false;
        egui::Panel::bottom("output_log")
            .resizable(true)
            .default_size(120.0)
            .min_size(60.0)
            .frame(theme::panel_frame())
            .show(ui, |ui| {
                theme::header_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("📋").color(theme::accent_warm()));
                        ui.label(
                            RichText::new("Output Log")
                                .color(theme::text_bright())
                                .strong(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .small_button("🐞 Report")
                                .on_hover_text("Report a problem (nothing is sent automatically)")
                                .clicked()
                            {
                                want_report = true;
                            }
                        });
                    });
                });
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                for line in &self.log {
                                    let (tag, color) = match line.level {
                                        LogLevel::Info => ("Log", theme::text()),
                                        LogLevel::Ok => ("Log", theme::ok()),
                                        LogLevel::Warn => ("Warning", theme::warn()),
                                        LogLevel::Error => ("Error", theme::error()),
                                    };
                                    ui.label(
                                        RichText::new(format!(
                                            "[{:>7.2}] LogUnrealizer: {tag}: {}",
                                            line.at, line.text
                                        ))
                                        .monospace()
                                        .size(11.5)
                                        .color(color),
                                    );
                                }
                            });
                    });
            });
        if want_report {
            self.open_report();
        }
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status")
            .frame(
                egui::Frame::new()
                    .fill(theme::bg_deep())
                    .inner_margin(egui::Margin::symmetric(8, 3)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let text = match &self.loading {
                        Some(l) => format!("Loading {}…", file_name(&l.path)),
                        None => match &self.active_view {
                            ActiveView::Mesh => {
                                format!("{} asset(s) in scene", self.scene.models().len())
                            }
                            ActiveView::Texture(tv) => {
                                format!(
                                    "Texture: {} ({}×{})",
                                    tv.tex.name, tv.tex.width, tv.tex.height
                                )
                            }
                            ActiveView::Audio(av) => {
                                format!("Audio: {} ({})", av.audio.name, av.audio.format)
                            }
                            ActiveView::Text(t) => {
                                format!("Document: {} ({})", t.name, t.language)
                            }
                        },
                    };
                    ui.label(RichText::new(text).size(11.0).color(theme::text_dim()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("Unrealizer {}", env!("CARGO_PKG_VERSION")))
                                .size(11.0)
                                .color(theme::text_dim()),
                        );
                        let now = self.started.elapsed().as_secs_f32();
                        if let Some((msg, at)) = &self.update_status {
                            if now - at < FEEDBACK_SECS {
                                ui.label(RichText::new(msg).size(11.0).color(theme::text_dim()));
                                ui.ctx()
                                    .request_repaint_after(std::time::Duration::from_secs(1));
                            }
                        }
                    });
                });
            });
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        for path in dropped {
            let ext = path
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let picture = matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "hdr" | "exr");
            if self.photo.is_active() && picture {
                self.photo.set_background_file(&path);
                self.log(
                    LogLevel::Ok,
                    format!("Photo background: {}", path.display()),
                );
            } else if path.is_dir() {
                self.tree.set_root(path);
            } else {
                if let Some(parent) = path.parent() {
                    self.tree.set_root(parent.to_path_buf());
                }
                self.request_load(ctx, path, None);
            }
        }
    }
}

impl eframe::App for ViewerApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_loads(&ctx);
        self.poll_update();
        self.restore_after_map();
        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        if self.player.tick(dt, &mut self.scene) {
            ctx.request_repaint();
        }
        self.photo
            .set_active(self.right_tab == RightTab::Photo, &mut self.viewport);
        let events = self
            .photo
            .sync(&mut self.scene, &mut self.player, &mut self.viewport);
        self.photo_events(events);
        self.handle_dropped_files(&ctx);

        self.menu_bar(ui);
        self.report_window(&ctx);
        if self.workspace == Workspace::Script {
            egui::CentralPanel::no_frame().show(ui, |ui| self.script.ui(ui));
            return;
        }
        self.status_bar(ui);
        self.content_browser(ui);
        self.details(ui, frame);
        self.output_log(ui);

        let mut logs: Vec<(LogLevel, String)> = Vec::new();
        let mut open_in_script: Option<PathBuf> = None;
        let mut proceed_pending = false;

        egui::CentralPanel::no_frame()
            .frame(egui::Frame::new().fill(theme::bg_deep()))
            .show(ui, |ui| match &mut self.active_view {
                ActiveView::Mesh => {
                    theme::header_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            let upd = self.viewport.toolbar_with_prefs(
                                ui,
                                &self.scene,
                                Some(&mut self.prefs),
                            );
                            if upd.changed {
                                self.prefs.apply_to_options(&mut self.viewport.options);
                            }
                            if upd.commit {
                                self.prefs.save();
                            }
                            ui.separator();
                            if ui
                                .add_enabled(
                                    self.selected.is_some(),
                                    egui::Button::new("⬇ 3D Print"),
                                )
                                .on_hover_text("Make a printable STL / 3MF / OBJ of this asset")
                                .clicked()
                            {
                                self.open_print(&ctx);
                            }
                        });
                    });
                    let skin = self
                        .scene
                        .models()
                        .first()
                        .and_then(|m| m.mesh.skin.clone());
                    if skin.is_some() {
                        egui::Panel::bottom("transport")
                            .frame(theme::header_frame())
                            .show(ui, |ui| self.player.ui(ui, skin.as_deref()));
                    }
                    let rect = ui.available_rect_before_wrap();
                    self.viewport.ui(ui, frame, &self.scene);
                    if self.photo.is_active() {
                        self.photo
                            .preview_ui(ui, frame, rect, &self.scene, &self.viewport.camera);
                    }
                }
                ActiveView::Texture(tv) => {
                    draw_texture_view(ui, &ctx, tv, &mut logs);
                }
                ActiveView::Audio(av) => {
                    if draw_audio_view(ui, av, &mut logs) {
                        ctx.request_repaint_after(std::time::Duration::from_millis(100));
                    }
                }
                ActiveView::Text(txt) => {
                    proceed_pending = draw_text_view(
                        ui,
                        &ctx,
                        txt,
                        &mut self.pending_load,
                        &mut logs,
                        &mut open_in_script,
                    );
                }
            });

        for (lvl, msg) in logs {
            self.log(lvl, msg);
        }
        if proceed_pending {
            if let Some(req) = self.pending_load.take() {
                self.spawn_load(&ctx, req);
            }
        }
        if let Some(p) = open_in_script {
            self.workspace = Workspace::Script;
            self.script.open_path(&ctx, &p);
        }

        self.print_window(&ctx);
        // Keep the viewport live while a load runs in the background.
        if self.loading.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

fn draw_texture_view(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    tv: &mut TextureViewState,
    logs: &mut Vec<(LogLevel, String)>,
) {
    tv.ensure_handle(ctx);
    theme::header_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(&tv.tex.name)
                    .strong()
                    .color(theme::text_bright()),
            );
            ui.separator();
            if ui.button("Fit").clicked() {
                tv.zoom = 0.0;
                tv.pan = egui::Vec2::ZERO;
            }
            if ui.button("100%").clicked() {
                tv.zoom = 1.0;
                tv.pan = egui::Vec2::ZERO;
            }
            if ui.button("−").clicked() {
                let cur = if tv.zoom <= 0.0 { 1.0 } else { tv.zoom };
                tv.zoom = (cur / 1.25).max(0.05);
            }
            if ui.button("+").clicked() {
                let cur = if tv.zoom <= 0.0 { 1.0 } else { tv.zoom };
                tv.zoom = (cur * 1.25).min(32.0);
            }
            ui.separator();
            for ch in ChannelMode::ALL {
                ui.selectable_value(&mut tv.channel, ch, ch.label());
            }
            ui.separator();
            ui.checkbox(&mut tv.checkerboard, "Checker");
            if tv.tex.mips.len() > 1 {
                ui.separator();
                let label = tv
                    .tex
                    .mips
                    .get(tv.mip)
                    .map(|m| format!("Mip {} ({}×{})", tv.mip, m.width, m.height))
                    .unwrap_or_else(|| format!("Mip {}", tv.mip));
                egui::ComboBox::from_id_salt("tex_mip")
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        for (i, m) in tv.tex.mips.iter().enumerate() {
                            ui.selectable_value(
                                &mut tv.mip,
                                i,
                                format!("Mip {i} ({}×{})", m.width, m.height),
                            );
                        }
                    });
            }
            ui.separator();
            if ui.button("💾 Save PNG").clicked() {
                if let Some(img) = tv.tex.mips.get(tv.mip) {
                    let clean: String = tv
                        .tex
                        .name
                        .chars()
                        .map(|c| {
                            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                                c
                            } else {
                                '_'
                            }
                        })
                        .collect();
                    let stem = if clean.is_empty() {
                        "texture"
                    } else {
                        clean.as_str()
                    };
                    let dir = crate::prefs::save_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let dest = dir.join(format!("{stem}.png"));
                    match image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone()) {
                        Some(buf) => match buf.save(&dest) {
                            Ok(()) => {
                                logs.push((LogLevel::Ok, format!("Saved {}", dest.display())))
                            }
                            Err(e) => logs.push((LogLevel::Error, format!("Save PNG failed: {e}"))),
                        },
                        None => logs.push((LogLevel::Error, "Invalid RGBA buffer size".into())),
                    }
                }
            }
        });
    });

    let avail = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(avail, egui::Sense::click_and_drag());
    ui.painter().rect_filled(avail, 0.0, theme::bg_deep());

    if resp.hovered() {
        let scroll = ctx.input(|i| i.smooth_scroll_delta.y);
        if scroll.abs() > 0.01 {
            let factor = (1.0 + scroll * 0.002).clamp(0.5, 2.0);
            let cur = if tv.zoom <= 0.0 {
                let w = tv
                    .tex
                    .mips
                    .get(tv.mip)
                    .map_or(1.0, |m| m.width.max(1) as f32);
                let h = tv
                    .tex
                    .mips
                    .get(tv.mip)
                    .map_or(1.0, |m| m.height.max(1) as f32);
                ((avail.width() - 32.0) / w)
                    .min((avail.height() - 32.0) / h)
                    .clamp(0.05, 16.0)
            } else {
                tv.zoom
            };
            tv.zoom = (cur * factor).clamp(0.05, 32.0);
        }
    }
    if resp.dragged() {
        tv.pan += resp.drag_delta();
    }

    let Some(handle) = &tv.handle else {
        return;
    };
    let size_px = handle.size_vec2();
    let scale = if tv.zoom <= 0.0 {
        ((avail.width() - 32.0) / size_px.x.max(1.0))
            .min((avail.height() - 32.0) / size_px.y.max(1.0))
            .max(0.05)
    } else {
        tv.zoom
    };
    let draw_size = size_px * scale;
    let center = avail.center() + tv.pan;
    let draw_rect = egui::Rect::from_center_size(center, draw_size);

    let painter = ui.painter_at(avail);
    if tv.checkerboard {
        let step = 12.0f32;
        let light = Color32::from_rgb(0x46, 0x46, 0x46);
        let dark = Color32::from_rgb(0x2C, 0x2C, 0x2C);
        painter.rect_filled(draw_rect, 0.0, dark);
        let cols = (draw_rect.width() / step).ceil() as i32;
        let rows = (draw_rect.height() / step).ceil() as i32;
        if cols * rows <= 20_000 {
            for r in 0..rows {
                for c in 0..cols {
                    if (r + c) % 2 == 0 {
                        let x0 = draw_rect.left() + c as f32 * step;
                        let y0 = draw_rect.top() + r as f32 * step;
                        let tile = egui::Rect::from_min_max(
                            egui::pos2(x0, y0),
                            egui::pos2(
                                (x0 + step).min(draw_rect.right()),
                                (y0 + step).min(draw_rect.bottom()),
                            ),
                        );
                        painter.rect_filled(tile, 0.0, light);
                    }
                }
            }
        }
    }
    painter.image(
        handle.id(),
        draw_rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
    painter.rect_stroke(
        draw_rect,
        0.0,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Outside,
    );
}

fn draw_audio_view(
    ui: &mut egui::Ui,
    av: &mut AudioViewState,
    logs: &mut Vec<(LogLevel, String)>,
) -> bool {
    let playing = av.is_playing();
    theme::header_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("🔊 {}", av.audio.name))
                    .strong()
                    .color(theme::text_bright()),
            );
            theme::badge(ui, &av.audio.format, theme::family_color("Audio"));
            ui.separator();
            if playing {
                if ui.button("⏹ Stop").clicked() {
                    av.stop();
                }
            } else if ui.button("▶ Play").clicked() {
                if let Err(e) = av.play() {
                    logs.push((LogLevel::Warn, e));
                }
            }
            if ui.button("💾 Save Audio").clicked() {
                let clean: String = av
                    .audio
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let stem = if clean.is_empty() {
                    "sound"
                } else {
                    clean.as_str()
                };
                let ext = if av.audio.extension.is_empty() {
                    "bin"
                } else {
                    av.audio.extension.as_str()
                };
                let dir = crate::prefs::save_dir();
                let _ = std::fs::create_dir_all(&dir);
                let dest = dir.join(format!("{stem}.{ext}"));
                match std::fs::write(&dest, &av.audio.bytes) {
                    Ok(()) => logs.push((LogLevel::Ok, format!("Saved {}", dest.display()))),
                    Err(e) => logs.push((LogLevel::Error, format!("Save audio failed: {e}"))),
                }
            }
        });
    });

    let avail = ui.available_rect_before_wrap();
    let painter = ui.painter_at(avail);
    painter.rect_filled(avail, 0.0, theme::bg_deep());

    let wave_rect = avail.shrink2(egui::vec2(32.0, 64.0));
    if wave_rect.width() > 40.0 && wave_rect.height() > 40.0 {
        painter.rect_filled(wave_rect, 4.0, theme::bg_panel());
        painter.rect_stroke(
            wave_rect,
            4.0,
            egui::Stroke::new(1.0, theme::border()),
            egui::StrokeKind::Inside,
        );
        let mid_y = wave_rect.center().y;
        painter.line_segment(
            [
                egui::pos2(wave_rect.left() + 8.0, mid_y),
                egui::pos2(wave_rect.right() - 8.0, mid_y),
            ],
            egui::Stroke::new(1.0, theme::bg_widget()),
        );
        if av.audio.waveform.is_empty() {
            painter.text(
                wave_rect.center(),
                egui::Align2::CENTER_CENTER,
                format!(
                    "{} compressed payload ({} bytes)\nPress ▶ Play or Save Audio to export",
                    av.audio.format,
                    av.audio.bytes.len()
                ),
                egui::FontId::proportional(14.0),
                theme::text_dim(),
            );
        } else {
            let n = av.audio.waveform.len() as f32;
            let usable_w = (wave_rect.width() - 24.0).max(1.0);
            let bar_w = (usable_w / n).max(1.5);
            let half_h = (wave_rect.height() * 0.42).max(4.0);
            for (i, &peak) in av.audio.waveform.iter().enumerate() {
                let x = wave_rect.left() + 12.0 + (i as f32 + 0.5) * (usable_w / n);
                let h = (peak * half_h).max(2.0);
                let rect = egui::Rect::from_center_size(
                    egui::pos2(x, mid_y),
                    egui::vec2((bar_w * 0.72).max(1.0), h * 2.0),
                );
                painter.rect_filled(
                    rect,
                    1.0,
                    if playing {
                        theme::accent_warm()
                    } else {
                        theme::accent()
                    },
                );
            }
        }
    }
    playing
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unrealizer");
    let tmp = parent.join(format!(".{stem}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn draw_text_view(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    txt: &mut ViewText,
    pending_load: &mut Option<LoadRequest>,
    logs: &mut Vec<(LogLevel, String)>,
    open_in_script: &mut Option<PathBuf>,
) -> bool {
    let dirty = txt.text != txt.saved;
    let save_shortcut =
        txt.path.is_some() && ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::S));
    let mut do_save = save_shortcut;
    let mut proceed_pending = false;

    theme::header_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let title = if dirty {
                format!("• {}", txt.name)
            } else {
                txt.name.clone()
            };
            ui.label(RichText::new(title).strong().color(theme::text_bright()));
            theme::badge(ui, &txt.language, theme::family_color("Config"));
            ui.separator();
            if txt.path.is_some()
                && ui
                    .add_enabled(dirty, egui::Button::new("💾 Save (Ctrl+S)"))
                    .clicked()
            {
                do_save = true;
            }
            if let Some(p) = &txt.path {
                if ui.button("📜 Open in Script Editor").clicked() {
                    *open_in_script = Some(p.clone());
                }
            }
            if let Some(next) = pending_load {
                ui.separator();
                ui.label(
                    RichText::new(format!("Open {}?", file_name(&next.path))).color(theme::warn()),
                );
                if ui.button("Save & Open").clicked() {
                    do_save = true;
                    proceed_pending = true;
                }
                if ui.button("Discard & Open").clicked() {
                    txt.saved = txt.text.clone();
                    proceed_pending = true;
                }
                if ui.button("Cancel").clicked() {
                    *pending_load = None;
                }
            }
        });
    });

    if do_save {
        if let Some(p) = &txt.path {
            match write_atomic(p, txt.text.as_bytes()) {
                Ok(()) => {
                    txt.saved = txt.text.clone();
                    logs.push((LogLevel::Ok, format!("Saved {}", p.display())));
                }
                Err(e) => {
                    proceed_pending = false;
                    logs.push((LogLevel::Error, format!("Save failed: {e}")));
                }
            }
        }
    }

    let editable = txt.path.is_some();
    egui::ScrollArea::both()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if editable {
                ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut txt.text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            } else {
                let mut ro = txt.text.as_str();
                ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut ro)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_width(f32::INFINITY),
                );
            }
        });
    proceed_pending
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn default_folder() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();
    let assets = cwd.join("test-assets");
    if assets.is_dir() {
        assets
    } else {
        cwd
    }
}
