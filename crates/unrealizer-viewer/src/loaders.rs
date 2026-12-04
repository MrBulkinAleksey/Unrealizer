//! Turn files on disk into [`ViewMesh`]es.
//!
//! Source packages go through the same `unrealizer-core` readers the CLI uses,
//! so the viewer shows exactly what a conversion would produce. Converted
//! glTF folders load through the `gltf` crate and are mapped back to Unreal
//! space (the exporter writes `(x, z, y) * 0.01`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context};
use glam::{Mat4, Vec3};
use unrealizer_core::assets::common::export_class_name;
use unrealizer_core::assets::ue1;
use unrealizer_core::convert::character::{
    load_ue2_closure, load_ue3_closure, resolve_ue3_slots_from_search,
};
use unrealizer_core::convert::map::{default_search_dirs, load_ue3_static_mesh, PackageSearch};
use unrealizer_core::ir::closure::CharacterSource;
use unrealizer_core::ir::IrCharacter;
use unrealizer_core::package::{EngineGeneration, Package};

use crate::scene::{
    AssetKind, ViewBone, ViewImage, ViewMaterial, ViewMesh, ViewNormalMap, ViewSection,
};

/// File extensions the content browser lists.
pub const BROWSABLE_EXTENSIONS: &[&str] = &[
    // Unreal packages & archives
    "u", "ukx", "usx", "utx", "uax", "umx", "unr", "ut2", "un2", "upk", "udk", "ut3", "xxx",
    "uasset", "umap", "pak", "utoc", "uz", "uz2", "gem", // 3D
    "gltf", "glb", "3d", // Images
    "png", "tga", "jpg", "jpeg", "hdr", "exr", // Audio
    "wav", "ogg", "mp3", "flac", "opus", // Scripts & configs
    "uc", "uci", "ini", "int", "upl", "t3d", "json",
];

/// Export classes the viewer can open from inside a package.
const VIEWABLE_CLASSES: &[&str] = &[
    "SkeletalMesh",
    "StaticMesh",
    "LodMesh",
    "Mesh",
    "Level",
    "Texture",
    "Texture2D",
    "TextureCube",
    "Cubemap",
    "Material",
    "MaterialInstance",
    "MaterialInstanceConstant",
    "Shader",
    "FinalBlend",
    "Combiner",
    "ColorModifier",
    "ConstantColor",
    "FadeColor",
    "TexModifier",
    "TexPanner",
    "TexScaler",
    "TexRotator",
    "TexOscillator",
    "TexEnvMap",
    "VariableTexPanner",
    "MaterialSwitch",
    "MaterialSequence",
    "FallbackMaterial",
    "ScriptedTexture",
    "Sound",
    "SoundNodeWave",
    "SoundWave",
    "Music",
    "Class",
];

/// Which game family a file most likely belongs to, from its extension alone.
pub fn guess_family(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "unr" | "3d" => "UT99",
        "ukx" | "usx" | "ut2" | "un2" => "UT2004 / UC2",
        "upk" | "udk" | "ut3" | "xxx" => "UT3",
        "uasset" | "umap" | "pak" | "utoc" => "UE4 / UE5",
        "gem" => "Unreal II",
        "gltf" | "glb" => "Converted",
        "png" | "tga" | "jpg" | "jpeg" | "hdr" | "exr" => "Image",
        "wav" | "ogg" | "mp3" | "flac" | "opus" | "uax" | "umx" => "Audio",
        "uc" | "uci" => "Script",
        "ini" | "int" | "upl" | "t3d" | "json" => "Config",
        _ => "Unreal",
    }
}

/// Which game family a file belongs to. Packages are told apart by their
/// header, because games share extensions (a UC2 map is a `.unr` too);
/// everything else, and any package the header does not settle, goes by
/// extension.
pub fn file_family(path: &Path) -> &'static str {
    header_family(path).unwrap_or_else(|| guess_family(path))
}

/// Game family from the first few hundred bytes of a package (no table reads).
fn header_family(path: &Path) -> Option<&'static str> {
    use std::io::Read;
    use unrealizer_core::games::catalog::{identify_package, Title};
    if !is_expandable_package(path) {
        return None;
    }
    let mut buf = [0u8; 512];
    let n = std::fs::File::open(path).ok()?.read(&mut buf).ok()?;
    let mut r = unrealizer_core::binary::BinaryReader::new(&buf[..n]);
    let header = unrealizer_core::package::PackageHeader::parse(&mut r).ok()?;
    Some(match identify_package(&header, path).first()? {
        Title::Unreal => "Unreal",
        Title::Ut99 | Title::Ut99Dreamcast | Title::Ut99Ps2 => "UT99",
        Title::Ut2003 | Title::Ut2004 | Title::Uc1 | Title::Uc2 => "UT2004 / UC2",
        Title::Unreal2 => "Unreal II",
        Title::Ut3 | Title::Ut3Ps3 | Title::Ut3Xbox360 | Title::Udk => "UT3",
        Title::Ut4 | Title::Ue5 => "UE4 / UE5",
    })
}

/// True when `path` is a multi-export Unreal package (expandable in the tree).
pub fn is_expandable_package(path: &Path) -> bool {
    matches!(
        extension(path).as_str(),
        "u" | "ukx"
            | "usx"
            | "utx"
            | "uax"
            | "umx"
            | "unr"
            | "ut2"
            | "un2"
            | "upk"
            | "udk"
            | "ut3"
            | "xxx"
            | "uasset"
            | "umap"
            | "uz"
            | "uz2"
    )
}

/// A decoded texture ready for the 2D texture viewer.
#[derive(Debug, Clone)]
pub struct ViewTexture {
    pub name: String,
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub format: String,
    pub mips: Vec<ViewImage>,
    pub shader_summary: Option<String>,
}

/// Decoded/extracted audio payload ready for waveform display & playback.
#[derive(Debug, Clone)]
pub struct ViewAudio {
    pub name: String,
    pub source: String,
    pub format: String,
    pub extension: String,
    pub bytes: Vec<u8>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub duration_secs: Option<f32>,
    pub waveform: Vec<f32>,
}

/// Text / config / script content for the lightweight viewer/editor tab.
#[derive(Debug, Clone)]
pub struct ViewText {
    pub name: String,
    pub source: String,
    pub path: Option<PathBuf>,
    pub text: String,
    pub saved: String,
    pub language: String,
}

/// Any double-clicked or opened asset in the viewer.
#[derive(Debug, Clone)]
pub enum LoadedAsset {
    Mesh(ViewMesh),
    Texture(ViewTexture),
    Audio(ViewAudio),
    Text(ViewText),
    Script {
        path: PathBuf,
        class: Option<String>,
    },
}

/// True when `path` is a UE4/UE5 `.pak` or IoStore `.utoc` archive.
pub fn is_archive(path: &Path) -> bool {
    unrealizer_core::archive::vfs::is_archive(path)
}

static AES_KEY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Configure the AES-256 key used when browsing encrypted `.pak`/`.utoc` archives.
pub fn set_aes_key(key: Option<String>) {
    let clean = key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty());
    *AES_KEY.lock().unwrap_or_else(|e| e.into_inner()) = clean;
}

/// Active AES-256 key string (GUI setting or `UNREALIZER_AES_KEY`).
pub fn aes_key() -> Option<String> {
    AES_KEY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .or_else(|| {
            std::env::var("UNREALIZER_AES_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
}

fn parsed_aes_key() -> anyhow::Result<Option<unrealizer_core::archive::AesKey>> {
    match aes_key() {
        Some(raw) => Ok(Some(
            unrealizer_core::archive::AesKey::parse(&raw).map_err(|e| anyhow!("{e}"))?,
        )),
        None => Ok(None),
    }
}

/// Summary of `.uasset`/`.umap` entries inside a `.pak`/`.utoc` archive.
#[derive(Debug, Clone)]
pub struct ArchiveListing {
    pub archive_count: usize,
    pub ut4_detected: bool,
    pub entries: Vec<String>,
    pub entries_lower: Vec<String>,
}

static ARCHIVE_LOAD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct UeVersionGuard {
    prev: Option<unrealizer_core::package::ue_version::UeVersion>,
    applied: unrealizer_core::package::ue_version::UeVersion,
}

impl Drop for UeVersionGuard {
    fn drop(&mut self) {
        if unrealizer_core::package::ue_version::default_version() == Some(self.applied) {
            unrealizer_core::package::ue_version::set_default(self.prev);
        }
    }
}

/// List `.uasset` and `.umap` assets inside a `.pak` or `.utoc` container.
pub fn list_archive(path: &Path) -> anyhow::Result<ArchiveListing> {
    let key = parsed_aes_key()?;
    let vfs = unrealizer_core::archive::GameFiles::open(&[path.to_path_buf()], key)
        .map_err(|e| anyhow!("{e}"))?;
    let mut entries: Vec<String> = vfs.packages().into_iter().map(str::to_string).collect();
    entries.sort_by_key(|a| a.to_ascii_lowercase());
    let entries_lower = entries.iter().map(|s| s.to_ascii_lowercase()).collect();
    Ok(ArchiveListing {
        archive_count: vfs.archive_count(),
        ut4_detected: vfs.detect_ut4(),
        entries,
        entries_lower,
    })
}

/// Load a `.uasset` or `.umap` from inside a `.pak`/`.utoc` archive, resolving
/// referenced meshes, materials, and textures from sibling archives in the same container.
pub fn load_from_archive(archive_path: &Path, entry_path: &str) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::package::ue_version;

    let _serial = ARCHIVE_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = parsed_aes_key()?;
    let vfs = unrealizer_core::archive::GameFiles::open(&[archive_path.to_path_buf()], key)
        .map_err(|e| anyhow!("{e}"))?;

    let prev = ue_version::default_version();
    let _guard = if vfs.detect_ut4() && prev.is_none() {
        ue_version::set_default(Some(ue_version::UT4));
        Some(UeVersionGuard {
            prev,
            applied: ue_version::UT4,
        })
    } else {
        None
    };
    let lp = vfs
        .load_package(entry_path)
        .map_err(|e| anyhow!("failed to open {entry_path}: {e}"))?;
    let source = format!("{} · {entry_path}", file_label(archive_path));
    let ext_actors: Vec<String> = vfs
        .external_actor_packages(entry_path)
        .into_iter()
        .map(str::to_string)
        .collect();
    load_ue45_loaded_with_actors(&lp, None, source, Some(&ext_actors), |rel| {
        vfs.load_package(rel)
    })
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// One openable object inside a package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageEntry {
    pub name: String,
    pub class: String,
}

/// Summary of a package for the content browser.
#[derive(Debug, Clone)]
pub struct PackageListing {
    pub generation: String,
    pub export_count: usize,
    pub viewable: Vec<PackageEntry>,
}

/// List the exports of a package that the viewer can display.
pub fn list_package(path: &Path) -> anyhow::Result<PackageListing> {
    let (pkg, _) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let mut viewable: Vec<PackageEntry> = pkg
        .exports
        .iter()
        .filter_map(|e| {
            let class = export_class_name(&pkg, e);
            VIEWABLE_CLASSES
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&class))
                .then(|| PackageEntry {
                    name: e.object_name.clone(),
                    class,
                })
        })
        .collect();
    // By name, as the tree shows them; export order is save order, which
    // reads as random.
    viewable.sort_by_key(|e| e.name.to_ascii_lowercase());
    Ok(PackageListing {
        generation: pkg.header.generation.to_string(),
        export_count: pkg.exports.len(),
        viewable,
    })
}

/// Load any file or archive asset into the right viewer representation
/// (3D mesh/map, 2D texture, audio clip, text/config, or UnrealScript editor).
pub fn load_asset(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<LoadedAsset> {
    let ext = extension(path);
    match ext.as_str() {
        "uc" | "uci" | "int" | "upl" | "ini" => Ok(LoadedAsset::Script {
            path: path.to_path_buf(),
            class: None,
        }),
        "t3d" | "json" => {
            let bytes = std::fs::read(path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let (text, writable_path) = match std::str::from_utf8(&bytes) {
                Ok(s) => (s.to_owned(), Some(path.to_path_buf())),
                Err(_) => (String::from_utf8_lossy(&bytes).into_owned(), None),
            };
            Ok(LoadedAsset::Text(ViewText {
                name: file_label(path),
                source: format!("{} · {}", guess_family(path), file_label(path)),
                path: writable_path,
                saved: text.clone(),
                text,
                language: ext.to_ascii_uppercase(),
            }))
        }
        "png" | "tga" | "jpg" | "jpeg" | "hdr" | "exr" => load_image_asset(path, &ext),
        "wav" | "ogg" | "mp3" | "flac" | "opus" => load_audio_file_asset(path, &ext),
        "gltf" | "glb" => Ok(LoadedAsset::Mesh(load_gltf(path)?)),
        "3d" => Ok(LoadedAsset::Mesh(load_vertex_mesh(path)?)),
        "gem" => Ok(LoadedAsset::Mesh(load_golem(
            path,
            object.map(|o| o.name.as_str()),
        )?)),
        _ => load_package_asset(path, object),
    }
}

/// Load a `.uasset` or `.umap` from inside a `.pak`/`.utoc` archive into the
/// right viewer representation (mesh/map, texture, material, or sound).
pub fn load_asset_from_archive(
    archive_path: &Path,
    entry_path: &str,
) -> anyhow::Result<LoadedAsset> {
    use unrealizer_core::package::ue_version;

    let _serial = ARCHIVE_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = parsed_aes_key()?;
    let vfs = unrealizer_core::archive::GameFiles::open(&[archive_path.to_path_buf()], key)
        .map_err(|e| anyhow!("{e}"))?;

    let prev = ue_version::default_version();
    let _guard = if vfs.detect_ut4() && prev.is_none() {
        ue_version::set_default(Some(ue_version::UT4));
        Some(UeVersionGuard {
            prev,
            applied: ue_version::UT4,
        })
    } else {
        None
    };
    let lp = vfs
        .load_package(entry_path)
        .map_err(|e| anyhow!("failed to open {entry_path}: {e}"))?;
    let source = format!("{} · {entry_path}", file_label(archive_path));
    load_ue45_asset_from_loaded(&lp, None, source, |rel| vfs.load_package(rel))
}

fn view_texture_from_ir(
    tex: &unrealizer_core::ir::IrTexture,
    source: String,
    format: String,
) -> anyhow::Result<ViewTexture> {
    let mips: Vec<ViewImage> = tex
        .mips
        .iter()
        .map(|m| ViewImage {
            name: tex.name.clone(),
            width: m.width,
            height: m.height,
            pixels: m.pixels.clone(),
        })
        .collect();
    let first = mips
        .first()
        .ok_or_else(|| anyhow!("texture {} has no decoded image mips", tex.name))?;
    Ok(ViewTexture {
        name: tex.name.clone(),
        source,
        width: first.width,
        height: first.height,
        format,
        mips,
        shader_summary: None,
    })
}

fn parse_wav_info(bytes: &[u8]) -> (Option<u32>, Option<u16>, Option<f32>, Vec<f32>) {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return (None, None, None, Vec::new());
    }
    let mut pos = 12usize;
    let mut sample_rate = None;
    let mut channels = None;
    let mut bits_per_sample = 16u16;
    let mut audio_format = 1u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(size).min(bytes.len());
        if id == b"fmt " && payload_end - payload_start >= 16 {
            let p = &bytes[payload_start..payload_end];
            audio_format = u16::from_le_bytes([p[0], p[1]]);
            channels = Some(u16::from_le_bytes([p[2], p[3]]));
            sample_rate = Some(u32::from_le_bytes([p[4], p[5], p[6], p[7]]));
            bits_per_sample = u16::from_le_bytes([p[14], p[15]]);
        } else if id == b"data" {
            data_slice = Some(&bytes[payload_start..payload_end]);
        }
        let step = size + (size & 1);
        pos = match payload_start.checked_add(step) {
            Some(n) if n > pos => n,
            _ => break,
        };
    }

    let (Some(sr), Some(ch), Some(pcm)) = (sample_rate, channels, data_slice) else {
        return (sample_rate, channels, None, Vec::new());
    };
    if sr == 0 || ch == 0 || audio_format != 1 || !matches!(bits_per_sample, 8 | 16) {
        return (Some(sr), Some(ch), None, Vec::new());
    }
    let frame_bytes = (ch as usize) * (bits_per_sample as usize / 8);
    if frame_bytes == 0 || pcm.len() < frame_bytes {
        return (Some(sr), Some(ch), None, Vec::new());
    }
    let total_frames = pcm.len() / frame_bytes;
    let duration = total_frames as f32 / sr as f32;

    const BARS: usize = 160;
    let mut waveform = Vec::with_capacity(BARS);
    for bar in 0..BARS {
        let f0 = bar * total_frames / BARS;
        let f1 = ((bar + 1) * total_frames / BARS)
            .max(f0 + 1)
            .min(total_frames);
        let stride = ((f1 - f0) / 64).max(1);
        let mut peak = 0.0f32;
        let mut f = f0;
        while f < f1 {
            let off = f * frame_bytes;
            let amp = if bits_per_sample == 16 {
                let s = i16::from_le_bytes([pcm[off], pcm[off + 1]]);
                (s as f32 / 32768.0).abs()
            } else {
                ((pcm[off] as f32 - 128.0) / 128.0).abs()
            };
            if amp > peak {
                peak = amp;
            }
            f += stride;
        }
        waveform.push(peak.clamp(0.0, 1.0));
    }
    (Some(sr), Some(ch), Some(duration), waveform)
}

fn view_audio_from_ir(sound: unrealizer_core::ir::sound::IrSound, source: String) -> ViewAudio {
    let ext = sound.format.extension().to_string();
    let format_label = format!("{:?}", sound.format).to_ascii_uppercase();
    let (sample_rate, channels, duration_secs, waveform) = parse_wav_info(&sound.data);
    ViewAudio {
        name: sound.name,
        source,
        format: format_label,
        extension: ext,
        bytes: sound.data,
        sample_rate,
        channels,
        duration_secs,
        waveform,
    }
}

fn load_image_asset(path: &Path, ext: &str) -> anyhow::Result<LoadedAsset> {
    let dyn_img =
        image::open(path).with_context(|| format!("failed to open image {}", path.display()))?;
    let rgba = dyn_img.to_rgba8();
    let (width, height) = rgba.dimensions();
    let name = file_label(path);
    Ok(LoadedAsset::Texture(ViewTexture {
        name: name.clone(),
        source: format!("Image · {name}"),
        width,
        height,
        format: ext.to_ascii_uppercase(),
        mips: vec![ViewImage {
            name,
            width,
            height,
            pixels: rgba.into_raw(),
        }],
        shader_summary: None,
    }))
}

fn load_audio_file_asset(path: &Path, ext: &str) -> anyhow::Result<LoadedAsset> {
    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read audio {}", path.display()))?;
    let (sample_rate, channels, duration_secs, waveform) = parse_wav_info(&bytes);
    let name = file_label(path);
    Ok(LoadedAsset::Audio(ViewAudio {
        name: name.clone(),
        source: format!("Audio · {name}"),
        format: ext.to_ascii_uppercase(),
        extension: ext.to_string(),
        bytes,
        sample_rate,
        channels,
        duration_secs,
        waveform,
    }))
}

fn load_golem(path: &Path, asset: Option<&str>) -> anyhow::Result<ViewMesh> {
    let raw = std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let search_dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
    let closure = unrealizer_core::convert::character::load_golem_closure(
        path,
        &raw,
        asset,
        &[],
        &[],
        &search_dirs,
    )
    .map_err(|e| anyhow!("failed to decode {}: {e}", path.display()))?;
    let mut view = from_character(
        &closure.character,
        AssetKind::Character,
        format!("Unreal II · {}", file_label(path)),
        &closure.textures,
    );
    view.apply_ir_materials(&closure.materials, &closure.textures);
    Ok(view)
}

fn load_ue45_material_asset<F>(
    lp: &unrealizer_core::archive::LoadedPackage,
    export_name: Option<&str>,
    source: String,
    mut load_pkg: F,
) -> anyhow::Result<LoadedAsset>
where
    F: FnMut(&str) -> unrealizer_core::Result<unrealizer_core::archive::LoadedPackage>,
{
    use unrealizer_core::assets::ue45;

    let res = ue45::material::read_material(lp, export_name, &mut load_pkg)
        .map_err(|e| anyhow!("failed to read material in {source}: {e}"))?;
    if let Some(pkg_path) = &res.diffuse_package {
        if let Ok(tp) = load_pkg(pkg_path) {
            if let Some(exp) = tp.package.exports.iter().find(|e| {
                let c = export_class_name(&tp.package, e);
                c.eq_ignore_ascii_case("Texture2D")
                    && res
                        .material
                        .base_color_map
                        .as_deref()
                        .is_none_or(|o| e.object_name.eq_ignore_ascii_case(o))
            }) {
                if let Ok(tex) =
                    ue45::texture::read_texture(&tp.package, exp, &tp.data, tp.bulk.as_deref())
                {
                    let mut vt = view_texture_from_ir(
                        &tex,
                        format!("{source} › {}", res.material.name),
                        "UE4 Texture2D".into(),
                    )?;
                    let m = &res.material;
                    vt.shader_summary = Some(format!(
                        "UE4/5 Material blend={:?} two_sided={} unlit={} clip={:.2} rough={:.2} metal={:.2}",
                        m.blend_mode,
                        m.two_sided,
                        m.unlit,
                        m.alpha_cutoff,
                        m.roughness,
                        m.metallic
                    ));
                    return Ok(LoadedAsset::Texture(vt));
                }
            }
        }
    }
    let m = &res.material;
    let summary = format!(
        "Material: {}\nSource: {}\nBlendMode: {:?}\nTwoSided: {}\nBaseColorTint: [{:.3}, {:.3}, {:.3}, {:.3}]\nRoughness: {:.3}\nMetallic: {:.3}\nBaseColorMap: {}\nNormalMap: {}\nEmissiveMap: {}\nOpacityMap: {}\nDiffusePackage: {}\nNormalPackage: {}\n",
        m.name,
        m.source_name,
        m.blend_mode,
        m.two_sided,
        m.base_color_tint[0],
        m.base_color_tint[1],
        m.base_color_tint[2],
        m.base_color_tint[3],
        m.roughness,
        m.metallic,
        m.base_color_map.as_deref().unwrap_or("(none)"),
        m.normal_map.as_deref().unwrap_or("(none)"),
        m.emissive_map.as_deref().unwrap_or("(none)"),
        m.opacity_map.as_deref().unwrap_or("(none)"),
        res.diffuse_package.as_deref().unwrap_or("(none)"),
        res.normal_package.as_deref().unwrap_or("(none)"),
    );
    Ok(LoadedAsset::Text(ViewText {
        name: m.name.clone(),
        source,
        path: None,
        saved: summary.clone(),
        text: summary,
        language: "Material".into(),
    }))
}

fn load_ue45_asset_from_loaded<F>(
    lp: &unrealizer_core::archive::LoadedPackage,
    object: Option<&PackageEntry>,
    source: String,
    load_pkg: F,
) -> anyhow::Result<LoadedAsset>
where
    F: FnMut(&str) -> unrealizer_core::Result<unrealizer_core::archive::LoadedPackage>,
{
    use unrealizer_core::assets::ue45;

    let find_by_class = |want_classes: &[&str]| {
        lp.package.exports.iter().find(|e| {
            let class = export_class_name(&lp.package, e);
            want_classes.iter().any(|w| class.eq_ignore_ascii_case(w))
                && object.is_none_or(|o| e.object_name.eq_ignore_ascii_case(&o.name))
        })
    };

    if let Some(obj) = object {
        if obj.class.eq_ignore_ascii_case("Class") {
            return Err(anyhow!(
                "cooked UE4/UE5 packages do not contain UnrealScript source"
            ));
        }
        if matches!(
            obj.class.to_ascii_lowercase().as_str(),
            "texture" | "texture2d" | "texturecube" | "cubemap"
        ) {
            let exp = find_by_class(&["Texture2D", "TextureCube", "Cubemap", "Texture"])
                .with_context(|| format!("texture {} not found in {source}", obj.name))?;
            let tex = ue45::texture::read_texture(&lp.package, exp, &lp.data, lp.bulk.as_deref())?;
            return Ok(LoadedAsset::Texture(view_texture_from_ir(
                &tex,
                source,
                "UE4 Texture2D".into(),
            )?));
        }
        if matches!(
            obj.class.to_ascii_lowercase().as_str(),
            "material" | "materialinstanceconstant"
        ) {
            return load_ue45_material_asset(lp, Some(&obj.name), source, load_pkg);
        }
        if obj.class.eq_ignore_ascii_case("SoundWave") {
            let exp = find_by_class(&["SoundWave"])
                .with_context(|| format!("SoundWave {} not found in {source}", obj.name))?;
            let snd = ue45::sound::read_sound_wave(&lp.package, exp, &lp.data, lp.bulk.as_deref())?;
            return Ok(LoadedAsset::Audio(view_audio_from_ir(snd, source)));
        }
        return Ok(LoadedAsset::Mesh(load_ue45_loaded(
            lp,
            Some(obj),
            source,
            load_pkg,
        )?));
    }

    let has_mesh_or_map = lp.package.exports.iter().any(|e| {
        let c = export_class_name(&lp.package, e);
        c.eq_ignore_ascii_case("Level")
            || c.eq_ignore_ascii_case("SkeletalMesh")
            || c.eq_ignore_ascii_case("StaticMesh")
    });
    if has_mesh_or_map {
        return Ok(LoadedAsset::Mesh(load_ue45_loaded(
            lp, None, source, load_pkg,
        )?));
    }
    if let Some(exp) = find_by_class(&["Texture2D", "TextureCube", "Cubemap", "Texture"]) {
        let tex = ue45::texture::read_texture(&lp.package, exp, &lp.data, lp.bulk.as_deref())?;
        return Ok(LoadedAsset::Texture(view_texture_from_ir(
            &tex,
            source,
            "UE4 Texture2D".into(),
        )?));
    }
    if let Some(exp) = find_by_class(&["Material", "MaterialInstanceConstant"]) {
        return load_ue45_material_asset(lp, Some(&exp.object_name), source, load_pkg);
    }
    if let Some(exp) = find_by_class(&["SoundWave"]) {
        let snd = ue45::sound::read_sound_wave(&lp.package, exp, &lp.data, lp.bulk.as_deref())?;
        return Ok(LoadedAsset::Audio(view_audio_from_ir(snd, source)));
    }
    bail!(
        "{source} has {} exports, none of them a supported mesh, map, texture, material, or sound",
        lp.package.exports.len()
    )
}

fn load_package_asset(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<LoadedAsset> {
    let (pkg, data) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let generation = pkg.header.generation;
    let source = format!("{generation} · {}", file_label(path));
    if matches!(generation, EngineGeneration::Ue4 | EngineGeneration::Ue5) {
        let _serial = ARCHIVE_LOAD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let lp = unrealizer_core::archive::LoadedPackage::open(path)
            .with_context(|| format!("failed to open {}", path.display()))?;
        let content_root = path.ancestors().find(|a| {
            a.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("content"))
        });
        return load_ue45_asset_from_loaded(&lp, object, source, |rel| {
            unrealizer_core::convert::character::open_relative_content_package(content_root, rel)
        });
    }

    if let Some(obj) = object {
        let lower = obj.class.to_ascii_lowercase();
        match lower.as_str() {
            "class" => {
                return Ok(LoadedAsset::Script {
                    path: path.to_path_buf(),
                    class: Some(obj.name.clone()),
                });
            }
            "texture" | "texture2d" | "texturecube" | "cubemap" => {
                let idx = pkg
                    .exports
                    .iter()
                    .position(|e| {
                        e.object_name.eq_ignore_ascii_case(&obj.name)
                            && export_class_name(&pkg, e).eq_ignore_ascii_case(&obj.class)
                    })
                    .with_context(|| format!("texture {} not found in {source}", obj.name))?;
                let tex = unrealizer_core::assets::read_texture(&data, &pkg, idx)?;
                return Ok(LoadedAsset::Texture(view_texture_from_ir(
                    &tex,
                    format!("{source} › {}", obj.name),
                    format!("{generation} {}", obj.class),
                )?));
            }
            "sound" | "soundnodewave" | "soundwave" | "music" => {
                let idx = pkg
                    .exports
                    .iter()
                    .position(|e| {
                        e.object_name.eq_ignore_ascii_case(&obj.name)
                            && export_class_name(&pkg, e).eq_ignore_ascii_case(&obj.class)
                    })
                    .with_context(|| format!("sound {} not found in {source}", obj.name))?;
                let snd =
                    unrealizer_core::assets::sound::read_sound_export(&pkg, idx, &data, None)?;
                return Ok(LoadedAsset::Audio(view_audio_from_ir(
                    snd,
                    format!("{source} › {}", obj.name),
                )));
            }
            c if unrealizer_core::assets::ue2::material::is_ue2_material_class(c)
                || matches!(
                    c,
                    "material" | "materialinstance" | "materialinstanceconstant"
                ) =>
            {
                if generation == EngineGeneration::Ue1 && c == "scriptedtexture" {
                    use unrealizer_core::assets::common::{
                        export_reader, object_name, read_property_list_ue12, skip_state_frame,
                    };
                    if let Some(exp) = pkg.exports.iter().find(|e| {
                        e.object_name.eq_ignore_ascii_case(&obj.name)
                            && export_class_name(&pkg, e).eq_ignore_ascii_case("ScriptedTexture")
                    }) {
                        if let Some(src_name) = (|| -> Option<String> {
                            let mut r = export_reader(&pkg, exp, &data).ok()?;
                            skip_state_frame(&mut r, exp).ok()?;
                            let props = read_property_list_ue12(&mut r, &pkg).ok()?;
                            let src = props
                                .iter()
                                .find(|p| p.name == "SourceTexture")?
                                .as_object()
                                .filter(|o| !o.is_null())?;
                            Some(object_name(&pkg, src))
                        })() {
                            if let Ok(tex) = pkg.texture_by_name(&src_name, &data) {
                                let mut vt = view_texture_from_ir(
                                    &tex,
                                    format!("{source} › {}", obj.name),
                                    format!("{generation} ScriptedTexture"),
                                )?;
                                vt.shader_summary =
                                    Some(format!("UE1 ScriptedTexture -> {src_name}"));
                                return Ok(LoadedAsset::Texture(vt));
                            }
                        }
                    }
                }
                if generation == EngineGeneration::Ue2 {
                    if let Some(idx) = pkg.exports.iter().position(|e| {
                        e.object_name.eq_ignore_ascii_case(&obj.name)
                            && export_class_name(&pkg, e).eq_ignore_ascii_case(&obj.class)
                    }) {
                        let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
                        let mut search = unrealizer_core::convert::map::PackageSearch::new(dirs);
                        if let Some(res) =
                            unrealizer_core::convert::map::resolve_ue2_material_export(
                                &pkg,
                                &data,
                                idx,
                                &mut search,
                            )
                        {
                            let summary = res.summary.clone();
                            if let Some(tex) = res.diffuse.or(res.emissive) {
                                let mut vt = view_texture_from_ir(
                                    &tex,
                                    format!("{source} › {}", obj.name),
                                    format!("{generation} {}", obj.class),
                                )?;
                                vt.shader_summary = Some(summary);
                                return Ok(LoadedAsset::Texture(vt));
                            }
                            let text = format!(
                                "Material: {}\nClass: {}\nSummary: {}\nBlend: {:?}\nUnlit: {}\nTwo-sided: {}\n",
                                obj.name,
                                obj.class,
                                summary,
                                res.material.blend_mode,
                                res.material.unlit,
                                res.material.two_sided
                            );
                            return Ok(LoadedAsset::Text(ViewText {
                                name: obj.name.clone(),
                                source,
                                path: None,
                                saved: text.clone(),
                                text,
                                language: obj.class.clone(),
                            }));
                        }
                    }
                }
                if generation == EngineGeneration::Ue3 {
                    if let Some(idx) = pkg.exports.iter().position(|e| {
                        e.object_name.eq_ignore_ascii_case(&obj.name)
                            && export_class_name(&pkg, e).eq_ignore_ascii_case(&obj.class)
                    }) {
                        let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
                        let mut search = unrealizer_core::convert::map::PackageSearch::new(dirs);
                        if let Some(res) =
                            unrealizer_core::convert::map::resolve_ue3_material_export(
                                &pkg,
                                &data,
                                idx,
                                &mut search,
                            )
                        {
                            let summary = res.summary.clone();
                            if let Some(tex) = res.diffuse {
                                let mut vt = view_texture_from_ir(
                                    &tex,
                                    format!("{source} › {}", obj.name),
                                    format!("{generation} {}", obj.class),
                                )?;
                                vt.shader_summary = Some(summary);
                                return Ok(LoadedAsset::Texture(vt));
                            }
                            let text = format!(
                                "Material: {}\nClass: {}\nSummary: {}\nBlend: {:?}\nUnlit: {}\nTwo-sided: {}\n",
                                obj.name,
                                obj.class,
                                summary,
                                res.material.blend_mode,
                                res.material.unlit,
                                res.material.two_sided
                            );
                            return Ok(LoadedAsset::Text(ViewText {
                                name: obj.name.clone(),
                                source,
                                path: None,
                                saved: text.clone(),
                                text,
                                language: obj.class.clone(),
                            }));
                        }
                    }
                }
                if let Ok(tex) = pkg.texture_by_name(&obj.name, &data) {
                    return Ok(LoadedAsset::Texture(view_texture_from_ir(
                        &tex,
                        format!("{source} › {}", obj.name),
                        format!("{generation} {}", obj.class),
                    )?));
                }
                let summary = format!(
                    "Material: {}\nClass: {}\nPackage: {}\n",
                    obj.name,
                    obj.class,
                    path.display()
                );
                return Ok(LoadedAsset::Text(ViewText {
                    name: obj.name.clone(),
                    source,
                    path: None,
                    saved: summary.clone(),
                    text: summary,
                    language: obj.class.clone(),
                }));
            }
            _ => return Ok(LoadedAsset::Mesh(load_package(path, Some(obj))?)),
        }
    }

    // Default double-click on a UE1–UE3 package: pick the richest viewer automatically.
    let has_mesh_or_map = pkg.exports.iter().any(|e| {
        let c = export_class_name(&pkg, e).to_ascii_lowercase();
        matches!(
            c.as_str(),
            "level" | "skeletalmesh" | "staticmesh" | "lodmesh" | "mesh"
        )
    });
    if has_mesh_or_map {
        return Ok(LoadedAsset::Mesh(load_package(path, None)?));
    }
    if let Some((idx, class, name)) = pkg.exports.iter().enumerate().find_map(|(i, e)| {
        let c = export_class_name(&pkg, e);
        matches!(
            c.to_ascii_lowercase().as_str(),
            "texture" | "texture2d" | "texturecube" | "cubemap"
        )
        .then(|| (i, c, e.object_name.clone()))
    }) {
        let tex = unrealizer_core::assets::read_texture(&data, &pkg, idx)?;
        return Ok(LoadedAsset::Texture(view_texture_from_ir(
            &tex,
            format!("{source} › {name}"),
            format!("{generation} {class}"),
        )?));
    }
    if generation == EngineGeneration::Ue2 {
        let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
        let mut search = unrealizer_core::convert::map::PackageSearch::new(dirs);
        for (idx, e) in pkg.exports.iter().enumerate() {
            let class = export_class_name(&pkg, e);
            if unrealizer_core::assets::ue2::material::is_ue2_material_class(&class) {
                if let Some(res) = unrealizer_core::convert::map::resolve_ue2_material_export(
                    &pkg,
                    &data,
                    idx,
                    &mut search,
                ) {
                    let summary = res.summary.clone();
                    if let Some(tex) = res.diffuse.or(res.emissive) {
                        let mut vt = view_texture_from_ir(
                            &tex,
                            format!("{source} › {}", e.object_name),
                            format!("{generation} {class}"),
                        )?;
                        vt.shader_summary = Some(summary);
                        return Ok(LoadedAsset::Texture(vt));
                    }
                }
            }
        }
    }
    if let Some(idx) = pkg
        .exports
        .iter()
        .position(|e| unrealizer_core::assets::sound::is_sound_export(&pkg, e))
    {
        let name = pkg.exports[idx].object_name.clone();
        let snd = unrealizer_core::assets::sound::read_sound_export(&pkg, idx, &data, None)?;
        return Ok(LoadedAsset::Audio(view_audio_from_ir(
            snd,
            format!("{source} › {name}"),
        )));
    }
    if pkg
        .exports
        .iter()
        .any(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Class"))
    {
        return Ok(LoadedAsset::Script {
            path: path.to_path_buf(),
            class: None,
        });
    }
    bail!(
        "{source} has {} exports, none of them a viewable mesh, texture, sound, or script class",
        pkg.exports.len()
    )
}

/// Load a file (optionally one named object inside a package) for 3D mesh display.
pub fn load(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<ViewMesh> {
    match extension(path).as_str() {
        "gltf" | "glb" => load_gltf(path),
        "3d" => load_vertex_mesh(path),
        "gem" => load_golem(path, object.map(|o| o.name.as_str())),
        _ => load_package(path, object),
    }
}

fn file_label(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A character closure (e.g. a mixer result) as a textured, animated mesh.
pub fn view_closure(
    closure: &unrealizer_core::ir::CharacterClosure,
    source: impl Into<String>,
) -> ViewMesh {
    let mut view = from_character(
        &closure.character,
        AssetKind::Character,
        source.into(),
        &closure.textures,
    )
    .with_normal_maps(&closure.normal_textures);
    view.apply_ir_materials(&closure.materials, &closure.textures);
    view
}

fn from_character(
    character: &IrCharacter,
    kind: AssetKind,
    source: String,
    textures: &[Option<unrealizer_core::ir::IrTexture>],
) -> ViewMesh {
    let mut view = ViewMesh::from_ir(&character.mesh, kind, source, textures);
    view.animation_names = character
        .animations
        .iter()
        .map(|a| a.name.clone())
        .collect();
    // UE2 RotOrigin tilt (pitch/roll): stand the mesh up like the engine and
    // the glTF export do.
    let base = character
        .mesh
        .legacy_placement
        .and_then(|p| p.upright_rotator())
        .map_or(Mat4::IDENTITY, |[pitch, yaw, roll]| {
            let [x, y, z] = unrealizer_core::ir::math::rotator_axes(pitch, yaw, roll);
            Mat4::from_cols(
                Vec3::from(x).extend(0.0),
                Vec3::from(y).extend(0.0),
                Vec3::from(z).extend(0.0),
                glam::Vec4::W,
            )
        });
    if base != Mat4::IDENTITY {
        for p in &mut view.positions {
            *p = base.transform_point3(Vec3::from(*p)).to_array();
        }
        for n in &mut view.normals {
            *n = base.transform_vector3(Vec3::from(*n)).to_array();
        }
        for b in &mut view.bones {
            b.position = base.transform_point3(b.position);
        }
    }
    view.skin =
        crate::anim::Skin::from_ir(&character.mesh, &character.skeleton, &character.animations)
            .map(|skin| Arc::new(skin.with_base(base)));
    view
}

fn load_package(path: &Path, object: Option<&PackageEntry>) -> anyhow::Result<ViewMesh> {
    let (pkg, data) =
        Package::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let generation = pkg.header.generation;
    let source = format!("{generation} · {}", file_label(path));
    let is_map = pkg
        .exports
        .iter()
        .any(|e| export_class_name(&pkg, e).eq_ignore_ascii_case("Level"));
    let ue45 = matches!(generation, EngineGeneration::Ue4 | EngineGeneration::Ue5);
    if is_map && object.is_none() && !ue45 {
        return load_map(path, &pkg, &data, source);
    }
    let wants_static = object.is_some_and(|o| o.class.eq_ignore_ascii_case("StaticMesh"));

    match generation {
        EngineGeneration::Ue1 => {
            use unrealizer_core::convert::character::{
                load_ue1_skeletal_closure, load_ue1_vertex_closure,
            };

            let skins: Vec<(Package, Vec<u8>)> = imported_texture_packages(path, &pkg)
                .iter()
                .filter_map(|p| Package::open(p).ok())
                .collect();
            let mut skin_refs: Vec<(&Package, &[u8])> = vec![(&pkg, data.as_slice())];
            skin_refs.extend(skins.iter().map(|(p, d)| (p, d.as_slice())));
            let src = CharacterSource::Ue1Package {
                path: path.display().to_string(),
                package_name: file_label(path),
                object_name: object.map(|o| o.name.clone()),
            };
            let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
            let obj_name = object.map(|o| o.name.as_str());
            let closure = if ue1::has_skeletal_mesh(&pkg, obj_name) {
                load_ue1_skeletal_closure(src, &pkg, &data, obj_name, &skin_refs, &dirs)
            } else {
                load_ue1_vertex_closure(src, &pkg, &data, obj_name, &skin_refs, &dirs)
            }
            .with_context(|| format!("no readable mesh in {}", path.display()))?;
            let mut view = from_character(
                &closure.character,
                AssetKind::Character,
                source,
                &closure.textures,
            );
            view.apply_ir_materials(&closure.materials, &closure.textures);
            Ok(view)
        }
        EngineGeneration::Ue2 if wants_static => load_ue2_static(path, &pkg, &data, object, source),
        EngineGeneration::Ue2 => {
            // Characters first, with skins resolved from the package itself and
            // from imported texture packages found next to it (the CLI's
            // `--skins`, discovered automatically), then the static mesh.
            let skins: Vec<(Package, Vec<u8>)> = imported_texture_packages(path, &pkg)
                .iter()
                .filter_map(|p| Package::open(p).ok())
                .collect();
            let mut skin_refs: Vec<(&Package, &[u8])> = vec![(&pkg, data.as_slice())];
            skin_refs.extend(skins.iter().map(|(p, d)| (p, d.as_slice())));
            let closure = load_ue2_closure(
                CharacterSource::Ue2Package {
                    path: path.display().to_string(),
                    package_name: file_label(path),
                    object_name: object.map(|o| o.name.clone()),
                },
                &pkg,
                &data,
                object.map(|o| o.name.as_str()),
                &skin_refs,
            );
            match closure {
                Ok(mut c) => {
                    let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
                    unrealizer_core::convert::character::resolve_ue2_slots_from_search(
                        &mut c, &pkg, &data, &dirs,
                    );
                    let mut view =
                        from_character(&c.character, AssetKind::Character, source, &c.textures);
                    view.apply_ir_materials(&c.materials, &c.textures);
                    Ok(view)
                }
                // Neither kind of mesh: keep the character error in the chain
                // so callers can tell "nothing here" from a failed read.
                Err(char_err)
                    if unrealizer_core::assets::common::find_static_mesh_export(
                        &pkg,
                        object.map(|o| o.name.as_str()),
                    )
                    .is_none() =>
                {
                    Err(anyhow::Error::new(char_err)
                        .context(format!("no readable mesh in {}", path.display())))
                }
                Err(char_err) => {
                    load_ue2_static(path, &pkg, &data, object, source).map_err(|sm_err| {
                        anyhow!("no readable skeletal or static mesh: {char_err}; {sm_err}")
                    })
                }
            }
        }
        EngineGeneration::Ue3 => {
            let mesh_name = object.map(|entry| entry.name.as_str());
            if wants_static
                || (object.is_none()
                    && !pkg
                        .exports
                        .iter()
                        .any(|export| export_class_name(&pkg, export) == "SkeletalMesh"))
            {
                return load_ue3_static(path, &pkg, &data, object, source);
            }
            let closure = load_ue3_closure(
                CharacterSource::Ue3Package {
                    path: path.display().to_string(),
                    package_name: file_label(path),
                    object_name: mesh_name.map(str::to_string),
                },
                &pkg,
                &data,
                mesh_name,
            );
            match closure {
                Ok(mut c) => {
                    let dirs = unrealizer_core::convert::map::default_search_dirs(path, &[]);
                    resolve_ue3_slots_from_search(&mut c, &pkg, &data, &dirs);
                    Ok(view_closure(&c, source))
                }
                // Neither kind of mesh: keep the character error in the chain
                // so callers can tell "nothing here" from a failed read.
                Err(char_err)
                    if unrealizer_core::assets::common::find_static_mesh_export(
                        &pkg,
                        object.map(|o| o.name.as_str()),
                    )
                    .is_none() =>
                {
                    Err(anyhow::Error::new(char_err)
                        .context(format!("no readable mesh in {}", path.display())))
                }
                Err(char_err) => {
                    load_ue3_static(path, &pkg, &data, object, source).map_err(|sm_err| {
                        anyhow!(
                            "no readable mesh in {}: {char_err}; {sm_err}",
                            path.display()
                        )
                    })
                }
            }
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => load_ue45(path, object, source),
    }
}

fn load_ue2_static(
    path: &Path,
    pkg: &Package,
    data: &[u8],
    object: Option<&PackageEntry>,
    source: String,
) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::assets::common::find_static_mesh_export;
    use unrealizer_core::convert::map::{default_search_dirs, load_static_mesh, PackageSearch};

    let sm_export = find_static_mesh_export(pkg, object.map(|o| o.name.as_str()))
        .ok_or_else(|| anyhow!("no StaticMesh export in {}", path.display()))?;
    let mut search = PackageSearch::new(default_search_dirs(path, &[]));
    let closure = load_static_mesh(pkg, data, &sm_export.object_name, &mut search)
        .with_context(|| format!("failed to load StaticMesh {}", sm_export.object_name))?;
    let mut view = ViewMesh::from_ir(
        &closure.mesh,
        AssetKind::StaticMesh,
        source,
        &closure.textures,
    );
    view.apply_ir_materials(&closure.materials, &closure.textures);
    Ok(view)
}

fn load_ue3_static(
    path: &Path,
    pkg: &Package,
    data: &[u8],
    object: Option<&PackageEntry>,
    source: String,
) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::assets::common::find_static_mesh_export;

    let sm_export = find_static_mesh_export(pkg, object.map(|o| o.name.as_str()))
        .ok_or_else(|| anyhow!("no StaticMesh export in {}", path.display()))?;
    let sm_name = sm_export.object_name.clone();
    let mut search = PackageSearch::new(default_search_dirs(path, &[]));
    let closure = load_ue3_static_mesh(pkg, data, &sm_name, &mut search)
        .with_context(|| format!("failed to read StaticMesh {sm_name} in {}", path.display()))?;
    let mut view = ViewMesh::from_ir(
        &closure.mesh,
        AssetKind::StaticMesh,
        source,
        &closure.textures,
    )
    .with_normal_maps(&closure.normal_textures);
    view.apply_ir_materials(&closure.materials, &closure.textures);
    Ok(view)
}

/// A cooked UE4/UE5 map, static mesh, or skeletal mesh from an already-loaded
/// package, resolving materials and referenced assets through `load_pkg`.
pub fn load_ue45_loaded<F>(
    lp: &unrealizer_core::archive::LoadedPackage,
    object: Option<&PackageEntry>,
    source: String,
    load_pkg: F,
) -> anyhow::Result<ViewMesh>
where
    F: FnMut(&str) -> unrealizer_core::Result<unrealizer_core::archive::LoadedPackage>,
{
    load_ue45_loaded_with_actors(lp, object, source, None, load_pkg)
}

/// Like [`load_ue45_loaded`], with explicit World Partition `__ExternalActors__`
/// package paths (`Some(...)` for `.pak`/`.utoc` archives; `None` for loose
/// disk `.umap`s to walk `__ExternalActors__` on disk).
pub fn load_ue45_loaded_with_actors<F>(
    lp: &unrealizer_core::archive::LoadedPackage,
    object: Option<&PackageEntry>,
    source: String,
    external_actors: Option<&[String]>,
    mut load_pkg: F,
) -> anyhow::Result<ViewMesh>
where
    F: FnMut(&str) -> unrealizer_core::Result<unrealizer_core::archive::LoadedPackage>,
{
    use unrealizer_core::assets::ue45;

    let is_map = object.is_none()
        && lp
            .package
            .exports
            .iter()
            .any(|e| export_class_name(&lp.package, e).eq_ignore_ascii_case("Level"));
    if is_map {
        return load_ue45_map(lp, source, external_actors, &mut load_pkg);
    }

    let export = lp
        .package
        .exports
        .iter()
        .find(|e| {
            let class = export_class_name(&lp.package, e);
            let is_mesh = class.eq_ignore_ascii_case("StaticMesh")
                || class.eq_ignore_ascii_case("SkeletalMesh");
            is_mesh
                && object.is_none_or(|o| {
                    e.object_name.eq_ignore_ascii_case(&o.name)
                        && (o.class.is_empty() || class.eq_ignore_ascii_case(&o.class))
                })
        })
        .with_context(|| format!("no static or skeletal mesh in {source}"))?;

    let is_skeletal = export_class_name(&lp.package, export).eq_ignore_ascii_case("SkeletalMesh");
    let mesh = if is_skeletal {
        ue45::skeletal_mesh::read_skeletal_mesh(&lp.package, export, &lp.data, lp.bulk.as_deref())?
    } else {
        ue45::static_mesh::read_static_mesh(&lp.package, export, &lp.data, lp.bulk.as_deref())?
    };

    let mut mat_cache = ue45::material::MaterialCache::default();
    let res =
        ue45::material::resolve_mesh_materials_cached(lp, &mesh, &mut mat_cache, &mut load_pkg);

    let mut view = if is_skeletal {
        let mut character = IrCharacter::new(mesh.name.clone());
        character.skeleton = mesh.skeleton.clone();
        character.mesh = mesh;
        from_character(
            &character,
            AssetKind::Character,
            source,
            &res.diffuse_textures,
        )
    } else {
        ViewMesh::from_ir(&mesh, AssetKind::StaticMesh, source, &res.diffuse_textures)
    };
    apply_ue45_materials(&mut view, &res.materials);
    Ok(view)
}

fn apply_ue45_materials(
    view: &mut ViewMesh,
    materials: &[unrealizer_core::ir::material::IrMaterial],
) {
    use unrealizer_core::ir::material::BlendMode;
    for (slot, ir_mat) in materials.iter().enumerate() {
        if let Some(vm) = view.materials.get_mut(slot) {
            if !ir_mat.name.is_empty() {
                vm.name = ir_mat.name.clone();
            }
            vm.base_color = ir_mat.base_color_tint;
            vm.blend_mode = ir_mat.blend_mode;
            vm.masked = matches!(ir_mat.blend_mode, BlendMode::Masked);
            vm.alpha_cutoff = ir_mat.alpha_cutoff;
            vm.unlit = ir_mat.unlit;
        }
    }
}

fn load_ue45_map<F>(
    lp: &unrealizer_core::archive::LoadedPackage,
    source: String,
    external_actors: Option<&[String]>,
    load_pkg: &mut F,
) -> anyhow::Result<ViewMesh>
where
    F: FnMut(&str) -> unrealizer_core::Result<unrealizer_core::archive::LoadedPackage>,
{
    use unrealizer_core::assets::ue45;
    use unrealizer_core::ir::material::IrMaterial;
    use unrealizer_core::ir::math::rotator_axes;
    use unrealizer_core::ir::{IrSkeletalMesh, IrTexture};

    let mut level = ue45::level::read_level(&lp.package, &lp.data)
        .with_context(|| format!("failed to read level {source}"))?;
    let from_disk = external_actors.is_none();
    match external_actors {
        Some(paths) => {
            for ext_path in paths {
                if let Ok(ext) = load_pkg(ext_path) {
                    if let Ok(sub) = ue45::level::read_level(&ext.package, &ext.data) {
                        level.extend(sub, Some((ext_path, &ext.package)));
                    }
                }
            }
        }
        None if !lp.path.is_empty() => {
            for ext_file in ue45::level::external_actor_files_on_disk(Path::new(&lp.path)) {
                let label = ext_file.display().to_string();
                if let Ok(ext) = unrealizer_core::archive::LoadedPackage::open(&ext_file) {
                    if let Ok(sub) = ue45::level::read_level(&ext.package, &ext.data) {
                        level.extend(sub, Some((&label, &ext.package)));
                    }
                }
            }
        }
        None => {}
    }
    let map_name = Path::new(&lp.path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Map".into());
    let mut merged = IrSkeletalMesh::new(map_name);
    let mut merged_materials: Vec<IrMaterial> = Vec::new();
    let mut merged_textures: Vec<Option<IrTexture>> = Vec::new();
    let mut mat_cache = ue45::material::MaterialCache::default();

    for tile in &level.landscapes {
        let hm = if let Some(exp_idx) = tile.heightmap_export {
            lp.package.exports.get(exp_idx).and_then(|e| {
                ue45::texture::read_texture(&lp.package, e, &lp.data, lp.bulk.as_deref()).ok()
            })
        } else if let Some((ref pkg_path, ref obj_name)) = tile.heightmap_package {
            let loaded = if from_disk && Path::new(pkg_path).is_file() {
                unrealizer_core::archive::LoadedPackage::open(Path::new(pkg_path)).ok()
            } else {
                load_pkg(pkg_path).ok()
            };
            loaded.and_then(|hp| {
                let exp = hp.package.exports.iter().find(|e| {
                    export_class_name(&hp.package, e).eq_ignore_ascii_case("Texture2D")
                        && e.object_name.eq_ignore_ascii_case(obj_name)
                })?;
                ue45::texture::read_texture(&hp.package, exp, &hp.data, hp.bulk.as_deref()).ok()
            })
        } else {
            None
        };
        if let Some(tex) = hm {
            if let Some(mut lmesh) = ue45::level::build_landscape_mesh(tile, &tex) {
                let base = merged_textures.len();
                merged_materials.push(IrMaterial::new(tile.name.clone()));
                merged_textures.push(None);
                for s in &mut lmesh.sections {
                    s.material_index = base as i32;
                }
                append_mesh(&mut merged, &lmesh, Mat4::IDENTITY);
            }
        }
    }

    const MAX_VIEWER_MAP_VERTS: usize = 4_000_000;
    #[derive(Hash, PartialEq, Eq)]
    struct MapSlotKey {
        name: String,
        base_map: Option<String>,
        tint: [u32; 4],
        blend: u8,
    }
    let mut slot_dedup: HashMap<MapSlotKey, usize> = HashMap::new();
    let mut mesh_cache: HashMap<(String, String), Option<IrSkeletalMesh>> = HashMap::new();
    for p in &level.placements {
        if p.actor.hidden {
            continue;
        }
        let key = (
            p.mesh_package.to_ascii_lowercase(),
            p.mesh_name.to_ascii_lowercase(),
        );
        if !mesh_cache.contains_key(&key) {
            let decoded = load_pkg(&p.mesh_package).ok().and_then(|mlp| {
                let export = mlp
                    .package
                    .exports
                    .iter()
                    .find(|e| {
                        let class = export_class_name(&mlp.package, e);
                        let is_mesh = class.eq_ignore_ascii_case("StaticMesh")
                            || class.eq_ignore_ascii_case("SkeletalMesh");
                        is_mesh
                            && (p.mesh_name.is_empty()
                                || e.object_name.eq_ignore_ascii_case(&p.mesh_name))
                    })
                    .or_else(|| {
                        if p.mesh_name.is_empty() {
                            mlp.package.exports.iter().find(|e| {
                                let class = export_class_name(&mlp.package, e);
                                class.eq_ignore_ascii_case("StaticMesh")
                                    || class.eq_ignore_ascii_case("SkeletalMesh")
                            })
                        } else {
                            None
                        }
                    })?;
                let mut m = if export_class_name(&mlp.package, export)
                    .eq_ignore_ascii_case("SkeletalMesh")
                {
                    ue45::skeletal_mesh::read_skeletal_mesh(
                        &mlp.package,
                        export,
                        &mlp.data,
                        mlp.bulk.as_deref(),
                    )
                    .ok()?
                } else {
                    ue45::static_mesh::read_static_mesh(
                        &mlp.package,
                        export,
                        &mlp.data,
                        mlp.bulk.as_deref(),
                    )
                    .ok()?
                };
                let mut res = ue45::material::resolve_mesh_materials_cached(
                    &mlp,
                    &m,
                    &mut mat_cache,
                    load_pkg,
                );
                let needed = m
                    .sections
                    .iter()
                    .filter_map(|s| usize::try_from(s.material_index).ok())
                    .max()
                    .map_or(0, |idx| idx + 1)
                    .max(res.materials.len())
                    .max(1);
                while res.materials.len() < needed {
                    res.materials
                        .push(IrMaterial::new(format!("Slot{}", res.materials.len())));
                    res.diffuse_textures.push(None);
                }
                let mut slot_remap = Vec::with_capacity(res.materials.len());
                for (mat, dtex) in res.materials.into_iter().zip(res.diffuse_textures) {
                    let skey = MapSlotKey {
                        name: mat.name.clone(),
                        base_map: mat.base_color_map.clone(),
                        tint: mat.base_color_tint.map(f32::to_bits),
                        blend: mat.blend_mode as u8,
                    };
                    let global_idx = *slot_dedup.entry(skey).or_insert_with(|| {
                        let idx = merged_textures.len();
                        merged_materials.push(mat);
                        merged_textures.push(dtex);
                        idx
                    });
                    slot_remap.push(global_idx);
                }
                for s in &mut m.sections {
                    let local = usize::try_from(s.material_index).unwrap_or(0);
                    let mapped = slot_remap.get(local).copied().unwrap_or(local);
                    s.material_index = mapped as i32;
                }
                m.materials.clear();
                Some(m)
            });
            mesh_cache.insert(key.clone(), decoded);
        }
        if let Some(Some(mesh)) = mesh_cache.get(&key) {
            if merged.vertices.len().saturating_add(mesh.vertices.len()) > MAX_VIEWER_MAP_VERTS {
                tracing::warn!(
                    "viewer map {source} hit vertex cap ({MAX_VIEWER_MAP_VERTS}); stopping remaining placements"
                );
                break;
            }
            let [x, y, z] = rotator_axes(
                p.actor.rotation[0],
                p.actor.rotation[1],
                p.actor.rotation[2],
            );
            let scale = Vec3::from(p.actor.draw_scale3d) * p.actor.draw_scale;
            let xf = Mat4::from_translation(Vec3::from(p.actor.location))
                * Mat4::from_cols(
                    Vec3::from(x).extend(0.0),
                    Vec3::from(y).extend(0.0),
                    Vec3::from(z).extend(0.0),
                    glam::Vec4::W,
                )
                * Mat4::from_scale(scale);
            append_mesh(&mut merged, mesh, xf);
        }
    }
    for v in &mut merged.vertices {
        v.influences.clear();
    }
    if merged.vertices.is_empty() {
        bail!("no placed meshes decoded from {source}");
    }
    merged.materials.clear();
    let mut view = ViewMesh::from_ir(&merged, AssetKind::Map, source, &merged_textures);
    apply_ue45_materials(&mut view, &merged_materials);
    Ok(view)
}

/// A cooked UE4/UE5 static or skeletal mesh (the named export, else the
/// first mesh). Unversioned files need UNREALIZER_UE_VERSION (and
/// UNREALIZER_USMAP for unversioned properties).
fn load_ue45(
    path: &Path,
    object: Option<&PackageEntry>,
    source: String,
) -> anyhow::Result<ViewMesh> {
    let lp = unrealizer_core::archive::LoadedPackage::open(path)
        .with_context(|| format!("failed to open {}", path.display()))?;
    let content_root = path.ancestors().find(|a| {
        a.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("content"))
    });
    load_ue45_loaded(&lp, object, source, |rel| {
        unrealizer_core::convert::character::open_relative_content_package(content_root, rel)
    })
}

/// `.utx` files for the packages `pkg` imports, looked up in the package's
/// own folder and the game's sibling `Textures` folder.
pub(crate) fn imported_texture_packages(path: &Path, pkg: &Package) -> Vec<PathBuf> {
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let wanted: Vec<String> = pkg
        .imports
        .iter()
        .filter(|i| i.class_name.eq_ignore_ascii_case("Package"))
        .map(|i| format!("{}.utx", i.object_name.to_ascii_lowercase()))
        .collect();
    let mut found = Vec::new();
    for candidate in [
        dir.to_path_buf(),
        dir.join("../Textures"),
        dir.join("../textures"),
    ] {
        let Ok(entries) = std::fs::read_dir(&candidate) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if wanted.contains(&name)
                && !found
                    .iter()
                    .any(|f: &PathBuf| f.file_name() == Some(&entry.file_name()))
            {
                found.push(entry.path());
            }
        }
    }
    found.truncate(16);
    found
}

/// A level: BSP world, terrains and every actor's mesh merged into one
/// mesh in world space, sharing the map's texture slots (so each texture
/// uploads once however many actors use it).
fn load_map(path: &Path, pkg: &Package, data: &[u8], source: String) -> anyhow::Result<ViewMesh> {
    use unrealizer_core::convert::map::load_map;
    use unrealizer_core::ir::math::rotator_axes;

    let mut search = PackageSearch::new(default_search_dirs(path, &[]));
    let map = load_map(&path.display().to_string(), pkg, data, &mut search)
        .context("failed to load map")?;

    let mut merged = map.world.clone();
    merged.name = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| map.world.name.clone());
    merged.skeleton = Default::default();
    merged.morph_targets.clear();
    for terrain in &map.terrains {
        append_mesh(&mut merged, terrain, Mat4::IDENTITY);
    }
    let mut placed = 0;
    for (actor, mesh) in &map.actors {
        let Some(mesh) = mesh.and_then(|i| map.placed_meshes.get(i)) else {
            continue;
        };
        let [x, y, z] = rotator_axes(actor.rotation[0], actor.rotation[1], actor.rotation[2]);
        let scale = Vec3::from(actor.draw_scale3d) * actor.draw_scale;
        let xf = Mat4::from_translation(Vec3::from(actor.location))
            * Mat4::from_cols(
                Vec3::from(x).extend(0.0),
                Vec3::from(y).extend(0.0),
                Vec3::from(z).extend(0.0),
                glam::Vec4::W,
            )
            * Mat4::from_scale(scale);
        append_mesh(&mut merged, mesh, xf);
        placed += 1;
    }
    for v in &mut merged.vertices {
        v.influences.clear();
    }
    let mut view = ViewMesh::from_ir(&merged, AssetKind::Map, source, &map.textures);
    view.apply_ir_materials(&map.materials, &map.textures);
    view.spawns = map
        .actors
        .iter()
        .filter(|(a, _)| a.class.contains("PlayerStart"))
        .map(|(a, _)| crate::scene::Spawn {
            position: Vec3::from(a.location),
            yaw: a.rotation[1] as f32 * std::f32::consts::TAU / 65536.0,
        })
        .collect();
    // Name slots after their textures even when the texture didn't resolve.
    for (slot, (name, _)) in map.texture_status.iter().enumerate() {
        if let Some(m) = view.materials.get_mut(slot) {
            m.name = name.clone();
        }
    }
    tracing::info!(
        "map {}: {} actors, {} placed meshes, {}/{} textures resolved",
        view.name,
        map.actors.len(),
        placed,
        map.texture_status.iter().filter(|(_, ok)| *ok).count(),
        map.texture_status.len()
    );
    Ok(view)
}

/// Append `src` to `dst` transformed by `xf`, keeping its section slots.
fn append_mesh(
    dst: &mut unrealizer_core::ir::IrSkeletalMesh,
    src: &unrealizer_core::ir::IrSkeletalMesh,
    xf: Mat4,
) {
    let base = dst.vertices.len() as u32;
    let first = dst.indices.len() as u32;
    let nxf = xf.inverse().transpose();
    for v in &src.vertices {
        let mut v = v.clone();
        v.position = xf.transform_point3(Vec3::from(v.position)).to_array();
        v.normal = nxf
            .transform_vector3(Vec3::from(v.normal))
            .normalize_or(Vec3::Z)
            .to_array();
        dst.vertices.push(v);
    }
    dst.indices.extend(src.indices.iter().map(|i| i + base));
    if src.sections.is_empty() {
        dst.sections.push(unrealizer_core::ir::IrMeshSection {
            material_index: 0,
            first_index: first,
            index_count: src.indices.len() as u32,
        });
    } else {
        dst.sections.extend(
            src.sections
                .iter()
                .map(|s| unrealizer_core::ir::IrMeshSection {
                    first_index: s.first_index + first,
                    ..*s
                }),
        );
    }
    if dst.materials.len() < src.materials.len() {
        dst.materials
            .extend_from_slice(&src.materials[dst.materials.len()..]);
    }
}

fn load_vertex_mesh(path: &Path) -> anyhow::Result<ViewMesh> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let base = stem
        .strip_suffix("_d")
        .or_else(|| stem.strip_suffix("_a"))
        .ok_or_else(|| anyhow!("expected a *_d.3d or *_a.3d file"))?;
    let data_path: PathBuf = path.with_file_name(format!("{base}_d.3d"));
    let anim_path: PathBuf = path.with_file_name(format!("{base}_a.3d"));
    let data = std::fs::read(&data_path)
        .with_context(|| format!("failed to read {}", data_path.display()))?;
    let anim = std::fs::read(&anim_path)
        .with_context(|| format!("failed to read {}", anim_path.display()))?;
    let mesh = ue1::read_vertex_mesh(&data, &anim)?;
    Ok(ViewMesh::from_ir(
        &mesh,
        AssetKind::VertexMesh,
        format!("UE1 · {base}_d.3d"),
        &[],
    ))
}

/// glTF (Y-up, metres, right-handed) → Unreal (Z-up, cm): swap Y/Z, ×100.
fn gltf_to_unreal(p: Vec3) -> Vec3 {
    Vec3::new(p.x, p.z, p.y) * 100.0
}

fn load_gltf(path: &Path) -> anyhow::Result<ViewMesh> {
    let (doc, buffers, images) =
        gltf::import(path).with_context(|| format!("failed to import {}", path.display()))?;

    let images: Vec<Option<Arc<ViewImage>>> = images
        .into_iter()
        .enumerate()
        .map(|(i, img)| gltf_image_rgba(img, format!("Image {i}")).map(Arc::new))
        .collect();

    let materials: Vec<ViewMaterial> = doc
        .materials()
        .enumerate()
        .map(|(i, m)| {
            let pbr = m.pbr_metallic_roughness();
            let texture = pbr
                .base_color_texture()
                .and_then(|t| images.get(t.texture().source().index()).cloned().flatten());
            let normal_map = m
                .normal_texture()
                .filter(|t| t.tex_coord() == 0)
                .and_then(|t| {
                    let image = images.get(t.texture().source().index())?.clone()?;
                    Some(ViewNormalMap {
                        image,
                        scale: t.scale(),
                    })
                });
            ViewMaterial {
                name: m
                    .name()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Material {i}")),
                base_color: pbr.base_color_factor(),
                texture,
                normal_map,
                blend_mode: match m.alpha_mode() {
                    gltf::material::AlphaMode::Opaque => {
                        unrealizer_core::ir::material::BlendMode::Opaque
                    }
                    gltf::material::AlphaMode::Mask => {
                        unrealizer_core::ir::material::BlendMode::Masked
                    }
                    gltf::material::AlphaMode::Blend => {
                        unrealizer_core::ir::material::BlendMode::Translucent
                    }
                },
                masked: matches!(m.alpha_mode(), gltf::material::AlphaMode::Mask),
                alpha_cutoff: m.alpha_cutoff().unwrap_or(0.5),
                unlit: false,
                one_sided: false,
            }
        })
        .collect();
    let default_material = materials.len();

    // World matrices of every node.
    let mut world: HashMap<usize, Mat4> = HashMap::new();
    let mut parent_of: HashMap<usize, usize> = HashMap::new();
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| anyhow!("glTF has no scene"))?;
    let mut stack: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    while let Some((node, parent)) = stack.pop() {
        let m = parent * Mat4::from_cols_array_2d(&node.transform().matrix());
        world.insert(node.index(), m);
        for child in node.children() {
            parent_of.insert(child.index(), node.index());
            stack.push((child, m));
        }
    }

    let mut out = ViewMesh {
        name: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        kind: AssetKind::Gltf,
        source: format!("glTF · {}", file_label(path)),
        positions: Vec::new(),
        normals: Vec::new(),
        uvs: Vec::new(),
        indices: Vec::new(),
        sections: Vec::new(),
        materials,
        bones: Vec::new(),
        spawns: Vec::new(),
        animation_names: doc
            .animations()
            .enumerate()
            .map(|(i, a)| {
                a.name()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Anim {i}"))
            })
            .collect(),
        morph_target_count: 0,
        skin: None,
    };
    let primary_skin = doc.skins().next();
    let primary_skin_idx = primary_skin.as_ref().map(|s| s.index());
    let joint_slot: HashMap<usize, usize> = primary_skin
        .as_ref()
        .map(|s| {
            s.joints()
                .enumerate()
                .map(|(i, j)| (j.index(), i))
                .collect()
        })
        .unwrap_or_default();
    let joint_count = joint_slot.len();
    // Joints inherit the transform of their non-joint ancestors (an armature
    // object's tilt, or Unrealizer's UE2 RotOrigin tilt on the mesh node);
    // glTF draws the skinned mesh with it, so the bind pose takes it too.
    let skin_root = primary_skin
        .as_ref()
        .and_then(|s| {
            s.joints().find(|j| {
                !parent_of
                    .get(&j.index())
                    .is_some_and(|p| joint_slot.contains_key(p))
            })
        })
        .and_then(|j| parent_of.get(&j.index()))
        .and_then(|p| world.get(p).copied())
        .unwrap_or(Mat4::IDENTITY);

    let mut needs_default_material = false;
    let mut computed_normals = false;
    let mut vertex_sets: HashMap<(usize, Option<usize>), (u32, u32)> = HashMap::new();
    let mut vertex_influences: Vec<Vec<(usize, f32)>> = Vec::new();

    for node in doc.nodes() {
        let Some(mesh) = node.mesh() else { continue };
        // Skinned meshes are drawn in bind pose: the mesh's own space placed
        // by the joints' non-joint ancestors; rigid meshes take the node
        // transform.
        let xf = if node
            .skin()
            .is_some_and(|s| Some(s.index()) == primary_skin_idx)
        {
            skin_root
        } else {
            world.get(&node.index()).copied().unwrap_or(Mat4::IDENTITY)
        };
        let nxf = xf.inverse().transpose();
        for prim in mesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
            // Primitives often share one vertex set (the Unrealizer exporter
            // writes one per mesh); upload each set once per node.
            let key = (
                node.index(),
                prim.get(&gltf::Semantic::Positions).map(|a| a.index()),
            );
            let base = match vertex_sets.get(&key) {
                Some(&(base, _)) => base,
                None => {
                    let Some(positions) = reader.read_positions() else {
                        continue;
                    };
                    let base = out.positions.len() as u32;
                    let positions: Vec<Vec3> = positions.map(Vec3::from).collect();
                    let count = positions.len();
                    out.positions.extend(
                        positions
                            .iter()
                            .map(|p| gltf_to_unreal(xf.transform_point3(*p)).to_array()),
                    );
                    match reader.read_normals() {
                        Some(n) => out.normals.extend(n.map(|n| {
                            let n = nxf.transform_vector3(Vec3::from(n)).normalize_or_zero();
                            [n.x, n.z, n.y]
                        })),
                        None => {
                            computed_normals = true;
                            out.normals
                                .extend(std::iter::repeat_n([0.0, 0.0, 1.0], count));
                        }
                    }
                    match reader.read_tex_coords(0) {
                        Some(uv) => out.uvs.extend(uv.into_f32()),
                        None => out.uvs.extend(std::iter::repeat_n([0.0, 0.0], count)),
                    }
                    if node
                        .skin()
                        .is_some_and(|s| Some(s.index()) == primary_skin_idx)
                        && joint_count > 0
                    {
                        let joints_it = reader.read_joints(0).map(|j| j.into_u16());
                        let weights_it = reader.read_weights(0).map(|w| w.into_f32());
                        if let (Some(ji), Some(wi)) = (joints_it, weights_it) {
                            for (js, ws) in ji.zip(wi) {
                                let pairs: Vec<(usize, f32)> = js
                                    .into_iter()
                                    .zip(ws)
                                    .filter(|&(j, w)| w > 0.0 && (j as usize) < joint_count)
                                    .map(|(j, w)| (j as usize, w))
                                    .collect();
                                vertex_influences.push(pairs);
                            }
                        }
                        vertex_influences.resize_with(base as usize + count, Vec::new);
                    } else {
                        vertex_influences.extend(std::iter::repeat_n(Vec::new(), count));
                    }
                    vertex_sets.insert(key, (base, count as u32));
                    base
                }
            };
            let count = vertex_sets[&key].1;
            let first_index = out.indices.len() as u32;
            match reader.read_indices() {
                Some(idx) => out.indices.extend(idx.into_u32().map(|i| i + base)),
                None => out.indices.extend((0..count).map(|i| i + base)),
            }
            let material = prim.material().index().unwrap_or_else(|| {
                needs_default_material = true;
                default_material
            });
            out.sections.push(ViewSection {
                material,
                first_index,
                index_count: out.indices.len() as u32 - first_index,
            });
        }
    }
    if needs_default_material {
        out.materials
            .push(ViewMaterial::untextured("Default", default_material));
    }
    if out.positions.is_empty() {
        bail!("glTF has no triangle meshes");
    }
    if computed_normals {
        out.normals.clear(); // force a rebuild for the whole mesh
        out.repair_normals();
    }

    if let Some(skin) = primary_skin {
        let mut parents = Vec::with_capacity(joint_count);
        let mut bind_local = Vec::with_capacity(joint_count);
        for j in skin.joints() {
            let parent = parent_of
                .get(&j.index())
                .and_then(|p| joint_slot.get(p).copied());
            parents.push(parent);
            let m = world.get(&j.index()).copied().unwrap_or(Mat4::IDENTITY);
            out.bones.push(ViewBone {
                name: j.name().unwrap_or("bone").to_string(),
                parent,
                position: gltf_to_unreal(m.w_axis.truncate()),
            });
            let (t, r, s) = j.transform().decomposed();
            bind_local.push((Vec3::from(t), safe_quat(r), Vec3::from(s)));
        }
        let sreader = skin.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
        let mut inverse_bind: Vec<Mat4> = sreader
            .read_inverse_bind_matrices()
            .map(|it| it.map(|m| Mat4::from_cols_array_2d(&m)).collect())
            .unwrap_or_else(|| vec![Mat4::IDENTITY; joint_count]);
        inverse_bind.resize(joint_count, Mat4::IDENTITY);

        let mut anims = Vec::new();
        for (ai, anim) in doc.animations().enumerate() {
            let name = anim
                .name()
                .map(String::from)
                .unwrap_or_else(|| format!("Anim {ai}"));
            let mut tracks: Vec<Option<crate::anim::RawTrack>> = vec![None; joint_count];
            let mut any = false;
            for ch in anim.channels() {
                let Some(&bone) = joint_slot.get(&ch.target().node().index()) else {
                    continue;
                };
                let interp = ch.sampler().interpolation();
                let is_step = interp == gltf::animation::Interpolation::Step;
                let is_cubic = interp == gltf::animation::Interpolation::CubicSpline;
                let creader = ch.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
                let Some(inputs) = creader.read_inputs() else {
                    continue;
                };
                let mut times: Vec<f32> = inputs.collect();
                if times.is_empty() {
                    continue;
                }
                let Some(outputs) = creader.read_outputs() else {
                    continue;
                };
                let entry = tracks[bone].get_or_insert_with(Default::default);
                match outputs {
                    gltf::animation::util::ReadOutputs::Rotations(r) => {
                        let raw: Vec<[f32; 4]> = r.into_f32().collect();
                        let mut rots: Vec<glam::Quat> = if is_cubic {
                            raw.chunks_exact(3).map(|c| safe_quat(c[1])).collect()
                        } else {
                            raw.into_iter().map(safe_quat).collect()
                        };
                        let n = times.len().min(rots.len());
                        times.truncate(n);
                        rots.truncate(n);
                        if n > 0 {
                            entry.rot_times = times;
                            entry.rotations = rots;
                            entry.rot_step = is_step;
                            any = true;
                        }
                    }
                    gltf::animation::util::ReadOutputs::Translations(t) => {
                        let raw: Vec<[f32; 3]> = t.collect();
                        let mut trans: Vec<Vec3> = if is_cubic {
                            raw.chunks_exact(3).map(|c| Vec3::from(c[1])).collect()
                        } else {
                            raw.into_iter().map(Vec3::from).collect()
                        };
                        let n = times.len().min(trans.len());
                        times.truncate(n);
                        trans.truncate(n);
                        if n > 0 {
                            entry.trans_times = times;
                            entry.translations = trans;
                            entry.trans_step = is_step;
                            any = true;
                        }
                    }
                    _ => {}
                }
            }
            if any {
                anims.push(crate::anim::ViewAnimation::from_raw_tracks(name, tracks));
            }
        }
        out.skin = crate::anim::Skin::from_gltf(
            parents,
            bind_local,
            inverse_bind,
            vertex_influences,
            anims,
        )
        .map(|sk| Arc::new(sk.with_base(skin_root)));
        if let Some(sk) = &out.skin {
            out.animation_names = sk.animations.iter().map(|a| a.name.clone()).collect();
        }
    }
    Ok(out)
}

fn safe_quat(q: [f32; 4]) -> glam::Quat {
    if q.iter().all(|v| v.is_finite()) {
        let quat = glam::Quat::from_array(q);
        if quat.length_squared() > 1e-12 {
            return quat.normalize();
        }
    }
    glam::Quat::IDENTITY
}

fn gltf_image_rgba(img: gltf::image::Data, name: String) -> Option<ViewImage> {
    use gltf::image::Format;
    let pixels = match img.format {
        Format::R8G8B8A8 => img.pixels,
        Format::R8G8B8 => img
            .pixels
            .chunks_exact(3)
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect(),
        Format::R8 => img.pixels.iter().flat_map(|&v| [v, v, v, 255]).collect(),
        Format::R8G8 => img
            .pixels
            .chunks_exact(2)
            .flat_map(|c| [c[0], c[0], c[0], c[1]])
            .collect(),
        _ => return None,
    };
    Some(ViewImage {
        name,
        width: img.width,
        height: img.height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(rel: &str) -> Option<PathBuf> {
        unrealizer_core::test_support::test_asset(env!("CARGO_MANIFEST_DIR"), rel)
    }

    #[test]
    fn families_follow_extensions() {
        assert_eq!(guess_family(Path::new("DM-Deck16.unr")), "UT99");
        assert_eq!(guess_family(Path::new("HumanFemaleA.ukx")), "UT2004 / UC2");
        assert_eq!(guess_family(Path::new("Foo.UPK")), "UT3");
        assert_eq!(guess_family(Path::new("Game.pak")), "UE4 / UE5");
        assert_eq!(
            guess_family(Path::new("pakchunk0-Windows.utoc")),
            "UE4 / UE5"
        );
        assert!(is_archive(Path::new("Game.PAK")));
        assert!(is_archive(Path::new("Game.utoc")));
        assert!(!is_archive(Path::new("Mesh.uasset")));
    }

    #[test]
    fn package_listing_is_sorted_by_name() {
        let Some(path) = asset("HumanFemaleA.ukx") else {
            return;
        };
        let listing = list_package(&path).unwrap();
        let names: Vec<String> = listing
            .viewable
            .iter()
            .map(|e| e.name.to_ascii_lowercase())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(names, sorted);
        assert!(listing.viewable.len() < listing.export_count);
    }

    #[test]
    fn package_family_comes_from_the_header_not_the_extension() {
        // DM-Praxis.unr is an Unreal Championship 2 map; `.unr` alone says UT99.
        let Some(praxis) = asset("DM-Praxis.unr") else {
            return;
        };
        assert_eq!(file_family(&praxis), "UT2004 / UC2");
        // Unreadable packages and other files fall back to the extension.
        assert_eq!(file_family(Path::new("missing/DM-Deck16.unr")), "UT99");
        assert_eq!(file_family(Path::new("missing/shot.png")), "Image");
    }

    #[test]
    fn list_archive_rejects_invalid_pak() {
        let tmp =
            std::env::temp_dir().join(format!("unrealizer-bad-pak-{}.pak", std::process::id()));
        std::fs::write(&tmp, b"not a pak archive").unwrap();
        let err = list_archive(&tmp).unwrap_err();
        let _ = std::fs::remove_file(&tmp);
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn gltf_axes_map_back_to_unreal() {
        assert_eq!(
            gltf_to_unreal(Vec3::new(0.01, 0.02, 0.03)),
            Vec3::new(1.0, 3.0, 2.0)
        );
    }

    #[test]
    fn loads_ue1_vertex_mesh_sample() {
        let Some(path) = asset("ue1/Marine_d.3d") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert!(mesh.triangle_count() > 0);
        assert_eq!(mesh.normals.len(), mesh.positions.len());
    }

    #[test]
    fn loads_cooked_ue4_skeletal_mesh() {
        let Some(path) = asset("ue4/cooked/CodeVein/SK_Inner_Female1.uasset") else {
            return;
        };
        use unrealizer_core::package::ue_version::{set_default, ue};
        set_default(Some(ue(4, 18)));
        let view = load(&path, None).unwrap();
        assert!(view.skin.is_some());
    }

    #[test]
    fn loads_ut99_map_as_one_merged_mesh() {
        let Some(path) = asset("ue1/UT-Logo-Map.unr") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert_eq!(mesh.kind, AssetKind::Map);
        assert!(mesh.triangle_count() > 0);
        assert!(mesh.materials.iter().any(|m| m.name.contains("UTLogo")));
    }

    #[test]
    fn loads_ue2_static_mesh_sample() {
        let Some(path) = asset("ue2/GeneralStatic.usx") else {
            return;
        };
        let mesh = load(&path, None).unwrap();
        assert_eq!(mesh.kind, AssetKind::StaticMesh);
        assert!(mesh.triangle_count() > 0);
    }

    #[test]
    fn round_trips_a_converted_gltf() {
        // Export a vertex mesh with the core glTF writer, then load it back.
        let (Some(data_path), Some(anim_path)) =
            (asset("ue1/Marine_d.3d"), asset("ue1/Marine_a.3d"))
        else {
            return;
        };
        let direct = load(&data_path, None).unwrap();
        let data = std::fs::read(&data_path).unwrap();
        let anim = std::fs::read(&anim_path).unwrap();
        let ir = ue1::read_vertex_mesh(&data, &anim).unwrap();
        let doc = unrealizer_core::export::gltf::export_mesh(&ir, "m.bin").unwrap();
        let dir = std::env::temp_dir().join(format!("unrealizer-viewer-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.gltf"), &doc.json).unwrap();
        std::fs::write(dir.join("m.bin"), &doc.bin).unwrap();
        let back = load(&dir.join("m.gltf"), None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(back.positions.len(), direct.positions.len());
        let (lo_a, hi_a) = direct.bounds().unwrap();
        let (lo_b, hi_b) = back.bounds().unwrap();
        assert!((lo_a - lo_b).length() < 0.1 && (hi_a - hi_b).length() < 0.1);
    }

    #[test]
    fn round_trips_animated_skeletal_gltf() {
        let Some(path) = asset("HumanFemaleA.ukx") else {
            return;
        };
        let (pkg, data) = Package::open(&path).unwrap();
        let ch =
            unrealizer_core::assets::ue2::read_character_named(&pkg, &data, Some("MercFemaleB"))
                .unwrap();
        assert!(!ch.animations.is_empty());
        let doc = unrealizer_core::export::gltf::export_character(&ch, "m.bin").unwrap();
        let dir = std::env::temp_dir().join(format!("unrealizer-anim-gltf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("m.gltf"), &doc.json).unwrap();
        std::fs::write(dir.join("m.bin"), &doc.bin).unwrap();
        let back = load(&dir.join("m.gltf"), None).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let skin = back.skin.as_ref().expect("skinned glTF should load Skin");
        assert!(!skin.animations.is_empty());
        assert_eq!(back.animation_names.len(), skin.animations.len());
        let pose = skin.pose(&skin.animations[0], 0.1, &back.positions, &back.normals);
        assert_eq!(pose.positions.len(), back.positions.len());
        assert!(pose.positions.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn load_asset_routes_loose_files_to_matching_viewers() {
        let dir = std::env::temp_dir().join(format!("unrealizer-assets-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let uc = dir.join("Sample.uc");
        std::fs::write(&uc, b"class Sample extends Actor;").unwrap();
        assert!(matches!(
            load_asset(&uc, None).unwrap(),
            LoadedAsset::Script { .. }
        ));

        let json = dir.join("recipe.json");
        std::fs::write(&json, b"{\"name\":\"ok\"}").unwrap();
        match load_asset(&json, None).unwrap() {
            LoadedAsset::Text(t) => {
                assert!(t.text.contains("\"ok\""));
                assert_eq!(t.path.as_deref(), Some(json.as_path()));
            }
            other => panic!("expected Text, got {other:?}"),
        }

        let t3d = dir.join("legacy.t3d");
        std::fs::write(&t3d, b"Begin Actor Name=Test\xFF\nEnd Actor\n").unwrap();
        match load_asset(&t3d, None).unwrap() {
            LoadedAsset::Text(t) => assert!(t.path.is_none()),
            other => panic!("expected Text, got {other:?}"),
        }

        let png = dir.join("tex.png");
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([255, 0, 0, 255]));
        img.save(&png).unwrap();
        match load_asset(&png, None).unwrap() {
            LoadedAsset::Texture(t) => {
                assert_eq!((t.width, t.height), (4, 4));
                assert_eq!(t.mips.len(), 1);
            }
            other => panic!("expected Texture, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
