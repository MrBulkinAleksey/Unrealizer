use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context};
use unrealizer_core::assets::sound;
use unrealizer_core::codecs::audio;
use unrealizer_core::ir::{AudioFormat, IrSound};
use unrealizer_core::package::Package;

/// Export sounds/music from a package. One object (named, or the first)
/// goes to the file `output`; `--all` writes every one into the folder
/// `output`. `wav` decodes Ogg and renders tracker music to WAV; a `.wav`
/// output file name implies it.
pub fn run(
    package_path: &Path,
    object: Option<&str>,
    output: &Path,
    all: bool,
    wav: bool,
) -> anyhow::Result<()> {
    if !super::ue45::using_game()
        && sniff_header(package_path, 64).is_some_and(|h| audio::is_adx(&h))
    {
        if all {
            bail!("--all applies to packages, not standalone .adx streams");
        }
        let raw_file = std::fs::read(package_path)
            .with_context(|| format!("failed to read {}", package_path.display()))?;
        let wav_bytes = audio::adx_to_wav(&raw_file)
            .with_context(|| format!("failed to decode {}", package_path.display()))?;
        let stem = package_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("sound");
        let s = IrSound::new(stem, "ADX", wav_bytes);
        return write_sound(&s, output, true);
    }
    let loaded;
    let (pkg, raw, ubulk_owned);
    let ubulk: Option<&[u8]> = if super::ue45::using_game() {
        loaded = super::ue45::load(package_path)?;
        pkg = loaded.package;
        raw = loaded.data;
        loaded.bulk.as_deref()
    } else {
        (pkg, raw) = Package::open(package_path)
            .with_context(|| format!("failed to open {}", package_path.display()))?;
        ubulk_owned = std::fs::read(package_path.with_extension("ubulk"))
            .or_else(|_| std::fs::read(package_path.with_extension("uptnl")))
            .ok();
        ubulk_owned.as_deref()
    };

    if all {
        std::fs::create_dir_all(output)
            .with_context(|| format!("failed to create {}", output.display()))?;
        let (mut ok, mut failed) = (0usize, 0usize);
        let mut used_names = std::collections::HashSet::new();
        for index in sound::sound_exports(&pkg) {
            let name = &pkg.exports[index].object_name;
            let result = sound::read_sound_export(&pkg, index, &raw, ubulk)
                .map_err(anyhow::Error::from)
                .and_then(|s| {
                    let ext = if wav { "wav" } else { s.format.extension() };
                    let base = safe_sound_stem(&s.name);
                    let mut stem = base.clone();
                    let mut n = 1usize;
                    while !used_names.insert(format!("{}.{ext}", stem.to_ascii_lowercase())) {
                        stem = format!("{base}_{n}");
                        n += 1;
                    }
                    let dest = output.join(format!("{stem}.{ext}"));
                    write_sound(&s, &dest, wav)
                });
            match result {
                Ok(()) => ok += 1,
                Err(e) => {
                    failed += 1;
                    eprintln!("skip {name}: {e:#}");
                }
            }
        }
        println!(
            "Exported {ok} sound(s) to {} ({failed} failed)",
            output.display()
        );
        if ok == 0 && failed > 0 {
            bail!("no sound could be exported");
        }
        return Ok(());
    }

    let s = match object {
        Some(name) => sound::read_sound_by_name(&pkg, name, &raw, ubulk)?,
        None => sound::read_first_sound_with_bulk(&pkg, &raw, ubulk)
            .context("no sound or music export found")
            .map_err(|e| super::explain_missing_asset(e, package_path))?,
    };
    let to_wav = wav || has_ext(output, "wav");
    // `-o <existing folder>` writes `<folder>/<sound>.<ext>`.
    if output.is_dir() {
        let ext = if to_wav { "wav" } else { s.format.extension() };
        let dest = output.join(format!("{}.{ext}", safe_sound_stem(&s.name)));
        return write_sound(&s, &dest, to_wav);
    }
    write_sound(&s, output, to_wav)
}

fn has_ext(path: &Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn sniff_header(path: &Path, len: usize) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = vec![0u8; len];
    let n = f.read(&mut buf).ok()?;
    buf.truncate(n);
    Some(buf)
}

fn write_sound(s: &IrSound, dest: &Path, to_wav: bool) -> anyhow::Result<()> {
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let bytes = if s.format == AudioFormat::Wav {
        // Normalize Dreamcast AICA ADPCM WAVs to PCM even without --wav; other WAV tags pass through.
        if to_wav || audio::is_aica_wav(&s.data) {
            audio::to_wav(s)?
        } else {
            s.data.clone()
        }
    } else if !to_wav {
        s.data.clone()
    } else if s.format.is_tracker() {
        render_tracker(s)?
    } else if matches!(s.format, AudioFormat::Msf | AudioFormat::Xma) {
        transcode_console_to_wav(s)?
    } else {
        audio::to_wav(s)?
    };
    std::fs::write(dest, &bytes).with_context(|| format!("failed to write {}", dest.display()))?;
    let detail = match audio::parse_wav(&bytes) {
        Ok(i) => format!(
            "{} ch, {} Hz, {:.2}s",
            i.channels,
            i.sample_rate,
            i.duration_secs()
        ),
        Err(_) => format!("{} bytes", bytes.len()),
    };
    println!("{} {} -> {} ({detail})", s.class, s.name, dest.display());
    Ok(())
}

fn safe_sound_stem(name: &str) -> String {
    unrealizer_core::export::gltf::sanitize_file_stem(name, "sound")
}

struct TempWorkDir(PathBuf);

impl TempWorkDir {
    fn new(prefix: &str) -> anyhow::Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for _ in 0..16 {
            let dir = std::env::temp_dir().join(format!(
                "{prefix}-{}-{ts}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(Self(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("could not create unique temporary directory for {prefix}")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn transcode_console_to_wav(s: &IrSound) -> anyhow::Result<Vec<u8>> {
    let dir = TempWorkDir::new("unrealizer-console-audio")?;
    let (in_name, in_fmt, in_bytes) = match s.format {
        AudioFormat::Msf => ("input.msf", "msf", s.data.clone()),
        AudioFormat::Xma => ("input.wav", "wav", audio::wrap_ue3_xma2_to_riff(&s.data)?),
        other => anyhow::bail!("unsupported console audio format {}", other.extension()),
    };
    let in_path = dir.path().join(in_name);
    let wav_path = dir.path().join("output.wav");
    std::fs::write(&in_path, &in_bytes)?;
    let status = Command::new("ffmpeg")
        .stdin(std::process::Stdio::null())
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-protocol_whitelist",
            "file",
            "-f",
            in_fmt,
            "-i",
        ])
        .arg(&in_path)
        .args(["-acodec", "pcm_s16le"])
        .arg(&wav_path)
        .status()
        .with_context(|| {
            format!(
                "{}: decoding {} audio to WAV requires ffmpeg on PATH",
                s.name,
                s.format.extension()
            )
        })?;
    if !status.success() {
        anyhow::bail!(
            "{}: ffmpeg failed to decode {} audio to WAV (export without --wav to keep raw .{})",
            s.name,
            s.format.extension(),
            s.format.extension()
        );
    }
    std::fs::read(&wav_path).map_err(anyhow::Error::from)
}

/// Render a tracker module to WAV with `openmpt123` or `ffmpeg` (libopenmpt
/// build), whichever is installed. Neither ships with Unrealizer.
fn render_tracker(s: &IrSound) -> anyhow::Result<Vec<u8>> {
    let dir = TempWorkDir::new("unrealizer-music")?;
    let module = dir.path().join(format!("input.{}", s.format.extension()));
    std::fs::write(&module, &s.data)?;
    let wav: PathBuf = dir.path().join("output.wav");
    let rendered = (Command::new("openmpt123")
        .stdin(std::process::Stdio::null())
        .args(["--batch", "--quiet", "--force", "--render", "--"])
        .arg(&module)
        .status()
        .is_ok_and(|st| st.success())
        && std::fs::rename(
            dir.path()
                .join(format!("input.{}.wav", s.format.extension())),
            &wav,
        )
        .is_ok())
        || Command::new("ffmpeg")
            .stdin(std::process::Stdio::null())
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-y",
                "-protocol_whitelist",
                "file",
                "-i",
            ])
            .arg(&module)
            .arg(&wav)
            .status()
            .is_ok_and(|st| st.success());
    if rendered {
        std::fs::read(&wav).map_err(anyhow::Error::from)
    } else {
        Err(anyhow::anyhow!(
            "{}: rendering {} music to WAV needs openmpt123 or ffmpeg on PATH; export without --wav to keep the module",
            s.name,
            s.format.extension()
        ))
    }
}
