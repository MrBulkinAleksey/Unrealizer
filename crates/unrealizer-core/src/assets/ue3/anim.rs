//! UE3 `UAnimSet` + `UAnimSequence` deserialization and ACF decompression
//! (UEViewer `UnAnim3.cpp`, fixed-point math from `UnMeshTypes.h`).
//!
//! Both objects serialize their fields through the script property system.
//! `UAnimSequence` then appends its raw key data (`RawAnimData`) and the
//! compressed byte stream natively for package version >= 577.
//!
//! Supported formats:
//! - Raw (`ACF_None`) keyframes.
//! - Translation codecs: `ACF_None`, `ACF_Float96NoW`, `ACF_Fixed48NoW`,
//!   `ACF_IntervalFixed32NoW`, `ACF_Identity`.
//! - Rotation codecs: `ACF_None`, `ACF_Float96NoW`, `ACF_Fixed48NoW`,
//!   `ACF_IntervalFixed32NoW`, `ACF_Fixed32NoW`, `ACF_Float32NoW`,
//!   `ACF_Identity`.
//! - Key formats: `AKF_ConstantKeyLerp`, `AKF_VariableKeyLerp`.
//!
//! `AKF_PerTrackCompression` and licensee-specific codecs (Batman, Borderlands,
//! Mass Effect, ...) return `Unsupported`.

use crate::assets::common::{export_class_name, export_reader, PkgReader};
use crate::error::{ParseError, Result};
use crate::ir::{IrAnimSequence, IrBoneTrack, IrSkeleton};
use crate::package::{ExportEntry, Package};

use super::props;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Acf {
    None,
    Float96NoW,
    Fixed48NoW,
    IntervalFixed32NoW,
    Fixed32NoW,
    Float32NoW,
    Identity,
}

#[derive(Clone, Copy, PartialEq)]
enum Akf {
    ConstantKeyLerp,
    VariableKeyLerp,
}

fn acf_from(s: &str) -> Result<Acf> {
    match s {
        "ACF_None" | "0" => Ok(Acf::None),
        "ACF_Float96NoW" | "1" => Ok(Acf::Float96NoW),
        "ACF_Fixed48NoW" | "2" => Ok(Acf::Fixed48NoW),
        "ACF_IntervalFixed32NoW" | "3" => Ok(Acf::IntervalFixed32NoW),
        "ACF_Fixed32NoW" | "4" => Ok(Acf::Fixed32NoW),
        "ACF_Float32NoW" | "5" => Ok(Acf::Float32NoW),
        "ACF_Identity" | "6" => Ok(Acf::Identity),
        other => Err(ParseError::Unsupported(format!(
            "UE3 animation compression format {other} is not implemented yet"
        ))),
    }
}

fn akf_from(s: &str) -> Result<Akf> {
    match s {
        "AKF_ConstantKeyLerp" | "0" => Ok(Akf::ConstantKeyLerp),
        "AKF_VariableKeyLerp" | "1" => Ok(Akf::VariableKeyLerp),
        "AKF_PerTrackCompression" | "2" => Err(ParseError::Unsupported(
            "UE3 per-track animation compression is not implemented yet".to_string(),
        )),
        other => Err(ParseError::Unsupported(format!(
            "UE3 animation key format {other} is not implemented yet"
        ))),
    }
}

/// Raw `FRawAnimSequenceTrack` (native serialization for version >= 577).
struct RawTrack {
    pos: Vec<[f32; 3]>,
    rot: Vec<[f32; 4]>,
    /// Key frame indices; empty when the sequence is frame-based.
    times: Vec<f32>,
}

/// Read just an `AnimSet`'s `TrackBoneNames`.
pub(super) fn track_bone_names(
    pkg: &Package,
    animset_export: &ExportEntry,
    data: &[u8],
) -> Result<Vec<String>> {
    let mut r = export_reader(pkg, animset_export, data)?;
    props::skip_net_index(&mut r)?;
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.name.eq_ignore_ascii_case("TrackBoneNames") {
            return props::read_fname_array(&mut r, pkg, &tag);
        }
        props::skip_value(&mut r, &tag)?;
    }
    Ok(Vec::new())
}

/// Parse every `UAnimSequence` referenced by a `UAnimSet` export, mapped onto
/// the given skeleton by bone name.
pub(super) fn parse_animations(
    pkg: &Package,
    animset_export: &ExportEntry,
    data: &[u8],
    skeleton: &IrSkeleton,
) -> Result<Vec<IrAnimSequence>> {
    let mut r = export_reader(pkg, animset_export, data)?;
    props::skip_net_index(&mut r)?;

    let mut track_bone_names = Vec::new();
    let mut sequences = Vec::new();
    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.name.eq_ignore_ascii_case("TrackBoneNames") {
            track_bone_names = props::read_fname_array(&mut r, pkg, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("Sequences") {
            sequences = props::read_obj_array(&mut r, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("bAnimRotationOnly") {
            let _ = props::read_bool_value(&tag)?;
        } else if tag.name.eq_ignore_ascii_case("UseTranslationBoneNames")
            || tag
                .name
                .eq_ignore_ascii_case("ForceMeshTranslationBoneNames")
        {
            let _ = props::read_fname_array(&mut r, pkg, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("PreviewSkelMeshName") {
            let _ = props::read_fname_value(&mut r, pkg, &tag)?;
        } else {
            props::skip_value(&mut r, &tag)?;
        }
    }

    let mut out = Vec::new();
    for seq_ref in sequences {
        if seq_ref <= 0 {
            continue;
        }
        let index = (seq_ref - 1) as usize;
        let Some(seq_export) = pkg.exports.get(index) else {
            continue;
        };
        if !export_class_name(pkg, seq_export).eq_ignore_ascii_case("AnimSequence") {
            continue;
        }
        if let Ok(seq) = parse_sequence(pkg, seq_export, data, &track_bone_names, skeleton) {
            out.push(seq);
        }
    }
    Ok(out)
}

fn parse_sequence(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    track_bone_names: &[String],
    skeleton: &IrSkeleton,
) -> Result<IrAnimSequence> {
    let mut r = export_reader(pkg, export, data)?;
    props::skip_net_index(&mut r)?;
    let mut name = String::new();
    let mut sequence_length = 0.0f32;
    let mut num_frames = 0i32;
    let mut rate_scale = 1.0f32;
    let mut trans_format = Acf::None;
    let mut rot_format = Acf::None;
    let mut key_format = Akf::ConstantKeyLerp;
    let mut track_offsets = Vec::new();

    while let Some(tag) = props::read_tag(&mut r, pkg)? {
        if tag.name.eq_ignore_ascii_case("SequenceName") {
            name = props::read_fname_value(&mut r, pkg, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("SequenceLength") {
            sequence_length = props::read_f32_value(&mut r, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("NumFrames") {
            num_frames = props::read_i32_value(&mut r, &tag)?;
        } else if tag.name.eq_ignore_ascii_case("RateScale") {
            rate_scale = props::read_f32_value(&mut r, &tag)?;
        } else if tag
            .name
            .eq_ignore_ascii_case("TranslationCompressionFormat")
        {
            trans_format = acf_from(&props::read_enum_value(&mut r, pkg, &tag)?)?;
        } else if tag.name.eq_ignore_ascii_case("RotationCompressionFormat") {
            rot_format = acf_from(&props::read_enum_value(&mut r, pkg, &tag)?)?;
        } else if tag.name.eq_ignore_ascii_case("KeyEncodingFormat") {
            key_format = akf_from(&props::read_enum_value(&mut r, pkg, &tag)?)?;
        } else if tag.name.eq_ignore_ascii_case("CompressedTrackOffsets") {
            track_offsets = props::read_i32_array(&mut r, &tag)?;
        } else {
            props::skip_value(&mut r, &tag)?;
        }
    }

    // Native tail: RawAnimData (TArray<FRawAnimSequenceTrack>, ArVer >= 577;
    // older packages keep it as a script property, skipped above) then the
    // compressed byte stream.
    let raw_tracks = if pkg.header.version >= 577 {
        read_raw_tracks(&mut r)?
    } else {
        Vec::new()
    };
    let byte_stream = props::read_u8_array(&mut r)?;

    // Playback rate in frames per second.
    let rate = num_frames as f32 / sequence_length.max(0.001) * rate_scale;
    let mut seq = IrAnimSequence::new(name);
    seq.rate = rate;
    seq.num_frames = num_frames;

    if track_offsets.is_empty() {
        build_raw_tracks(&mut seq, &raw_tracks, track_bone_names, skeleton, rate);
    } else {
        build_compressed_tracks(
            &mut seq,
            pkg,
            &byte_stream,
            &track_offsets,
            track_bone_names,
            skeleton,
            trans_format,
            rot_format,
            key_format,
            num_frames,
            rate,
        )?;
    }

    Ok(seq)
}

// ---------------------------------------------------------------------------
// Raw keyframes
// ---------------------------------------------------------------------------

fn read_raw_tracks(r: &mut PkgReader<'_>) -> Result<Vec<RawTrack>> {
    let count = r.read_i32()?;
    let count = checked_count(count)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let pos_count = checked_count(r.read_i32()?)?;
        let mut pos = Vec::with_capacity(pos_count);
        for _ in 0..pos_count {
            let v = r.read_fvector()?;
            pos.push([v.x, v.y, v.z]);
        }
        let rot_count = checked_count(r.read_i32()?)?;
        let mut rot = Vec::with_capacity(rot_count);
        for _ in 0..rot_count {
            let q = r.read_fquat()?;
            rot.push([q.x, q.y, q.z, q.w]);
        }
        let mut times = Vec::new();
        if r.version < 604 {
            let t_count = checked_count(r.read_i32()?)?;
            for _ in 0..t_count {
                times.push(r.read_f32()?);
            }
        }
        out.push(RawTrack { pos, rot, times });
    }
    Ok(out)
}

fn build_raw_tracks(
    seq: &mut IrAnimSequence,
    raw: &[RawTrack],
    track_bone_names: &[String],
    skeleton: &IrSkeleton,
    rate: f32,
) {
    for (j, bone_name) in track_bone_names.iter().enumerate() {
        let Some(track) = raw.get(j) else { continue };
        let Some(bone) = skeleton.bone_index(bone_name) else {
            continue;
        };
        let key_count = track.pos.len().max(track.rot.len());
        if key_count == 0 {
            continue;
        }
        let mut times = Vec::with_capacity(key_count);
        for k in 0..key_count {
            let frame = if !track.times.is_empty() {
                track.times[k.min(track.times.len() - 1)]
            } else {
                k as f32
            };
            times.push(frame / rate.max(0.001));
        }
        seq.tracks.push(IrBoneTrack {
            bone,
            times,
            rotations: track.rot.clone(),
            translations: track.pos.clone(),
        });
    }
}

// ---------------------------------------------------------------------------
// Compressed keyframes
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn build_compressed_tracks(
    seq: &mut IrAnimSequence,
    pkg: &Package,
    byte_stream: &[u8],
    track_offsets: &[i32],
    track_bone_names: &[String],
    skeleton: &IrSkeleton,
    trans_format: Acf,
    rot_format: Acf,
    key_format: Akf,
    num_frames: i32,
    rate: f32,
) -> Result<()> {
    let offsets_per_bone = 4;
    if track_offsets.len() != track_bone_names.len() * offsets_per_bone {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!(
                "CompressedTrackOffsets has {} entries, expected {} for {} bones",
                track_offsets.len(),
                track_bone_names.len() * offsets_per_bone,
                track_bone_names.len()
            ),
        });
    }

    let mut r = PkgReader::new(byte_stream, pkg);
    let has_time_tracks = key_format == Akf::VariableKeyLerp;

    for (j, bone_name) in track_bone_names.iter().enumerate() {
        let Some(bone) = skeleton.bone_index(bone_name) else {
            continue;
        };
        let base = j * offsets_per_bone;
        let trans_offset = track_offsets[base];
        let trans_keys = track_offsets[base + 1];
        let rot_offset = track_offsets[base + 2];
        let rot_keys = track_offsets[base + 3];

        let mut translations = Vec::new();
        let mut rotations = Vec::new();
        let mut trans_times = Vec::new();
        let mut rot_times = Vec::new();

        // Translation keys.
        if trans_keys > 0 {
            r.seek(trans_offset.max(0) as u64)?;
            let mut fmt = trans_format;
            if trans_keys == 1 {
                fmt = Acf::None; // single key stored uncompressed
            }
            let mut mins_ranges = None;
            if fmt == Acf::IntervalFixed32NoW {
                mins_ranges = Some(read_mins_ranges(&mut r)?);
            }
            for _ in 0..trans_keys {
                translations.push(decode_vec(&mut r, fmt, mins_ranges)?);
            }
            align4(&mut r)?;
            if has_time_tracks {
                trans_times = read_time_array(&mut r, trans_keys, num_frames)?;
            }
        }

        // Rotation keys.
        if rot_keys > 0 {
            r.seek(rot_offset.max(0) as u64)?;
            let mut fmt = rot_format;
            if rot_keys == 1 {
                fmt = Acf::Float96NoW; // single key stored uncompressed
            }
            let mut mins_ranges = None;
            // Before ArVer 761 every multi-key rotation track carries
            // Mins/Ranges; a single key never does (UEViewer UnAnim3.cpp).
            if rot_keys > 1 && (fmt == Acf::IntervalFixed32NoW || r.version < 761) {
                mins_ranges = Some(read_mins_ranges(&mut r)?);
            }
            for _ in 0..rot_keys {
                rotations.push(decode_quat(&mut r, fmt, mins_ranges)?);
            }
            align4(&mut r)?;
            if has_time_tracks {
                rot_times = read_time_array(&mut r, rot_keys, num_frames)?;
            }
        }

        if translations.is_empty() && rotations.is_empty() {
            continue;
        }

        // Key times: explicit per-track frames (VariableKeyLerp) or an evenly
        // spaced 0..N-1 sequence (ConstantKeyLerp).
        let key_count = rotations.len().max(translations.len());
        let frames: &[f32] = if has_time_tracks {
            if !rot_times.is_empty() {
                &rot_times
            } else {
                &trans_times
            }
        } else {
            &[]
        };
        let mut times = Vec::with_capacity(key_count);
        for k in 0..key_count {
            let frame = if frames.is_empty() {
                k as f32
            } else {
                frames[k.min(frames.len() - 1)]
            };
            times.push(frame / rate.max(0.001));
        }

        // Rotation and translation tracks carry their own key counts (one
        // key for a constant channel); IR tracks share one time array, so
        // stretch the shorter channel across it.
        seq.tracks.push(IrBoneTrack {
            bone,
            times,
            rotations: stretch(rotations, key_count)
                .into_iter()
                .map(normalize)
                .collect(),
            translations: stretch(translations, key_count),
        });
    }
    Ok(())
}

/// Unit-length quaternion: packed formats that rebuild W from X/Y/Z
/// (`*NoW`) leave a key slightly off unit when X²+Y²+Z² overshoots 1.
fn normalize(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 0.0 && n.is_finite() {
        q.map(|c| c / n)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Resample `keys` to `count` entries by nearest proportional index (empty
/// stays empty).
fn stretch<T: Copy>(keys: Vec<T>, count: usize) -> Vec<T> {
    if keys.is_empty() || keys.len() == count {
        return keys;
    }
    let last = keys.len() - 1;
    (0..count)
        .map(|k| keys[(k * last + (count - 1) / 2) / (count - 1).max(1)])
        .collect()
}

fn read_mins_ranges(r: &mut PkgReader<'_>) -> Result<([f32; 3], [f32; 3])> {
    let mins = r.read_fvector()?;
    let ranges = r.read_fvector()?;
    Ok(([mins.x, mins.y, mins.z], [ranges.x, ranges.y, ranges.z]))
}

/// `ReadTimeArray`: key times as byte (NumFrames < 256) or uint16 frames,
/// aligned to 4 bytes.
fn read_time_array(r: &mut PkgReader<'_>, num_keys: i32, num_frames: i32) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(num_keys.max(0) as usize);
    if num_keys <= 1 {
        return Ok(out);
    }
    for _ in 0..num_keys {
        let frame = if num_frames < 256 {
            r.read_u8()? as f32
        } else {
            r.read_u16()? as f32
        };
        out.push(frame);
    }
    align4(r)?;
    Ok(out)
}

fn align4(r: &mut PkgReader<'_>) -> Result<()> {
    let pos = r.pos();
    r.seek((pos + 3) & !3)
}

// ---------------------------------------------------------------------------
// Codec decode (UnMeshTypes.h)
// ---------------------------------------------------------------------------

/// Restore a quaternion W component from X/Y/Z (normalized quaternion).
fn restore_w(x: f32, y: f32, z: f32) -> f32 {
    let w_sq = 1.0 - (x * x + y * y + z * z);
    if w_sq > 0.0 {
        w_sq.sqrt()
    } else {
        0.0
    }
}

fn decode_vec(
    r: &mut PkgReader<'_>,
    fmt: Acf,
    mins_ranges: Option<([f32; 3], [f32; 3])>,
) -> Result<[f32; 3]> {
    match fmt {
        Acf::None | Acf::Float96NoW => {
            let v = r.read_fvector()?;
            Ok([v.x, v.y, v.z])
        }
        Acf::Fixed48NoW => {
            const SCALE: f32 = 128.0 / 32767.0;
            Ok([
                (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
                (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
                (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
            ])
        }
        Acf::IntervalFixed32NoW => {
            let (mins, ranges) = mins_ranges.ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: "IntervalFixed32NoW vector missing mins/ranges".to_string(),
            })?;
            let data = r.read_u32()?;
            let x = (data & 0x3FF) as f32; // 10 bits
            let y = ((data >> 10) & 0x7FF) as f32; // 11 bits
            let z = ((data >> 21) & 0x7FF) as f32; // 11 bits
            Ok([
                (x / 511.0 - 1.0) * ranges[0] + mins[0],
                (y / 1023.0 - 1.0) * ranges[1] + mins[1],
                (z / 1023.0 - 1.0) * ranges[2] + mins[2],
            ])
        }
        Acf::Identity => Ok([0.0, 0.0, 0.0]),
        other => Err(ParseError::Unsupported(format!(
            "{other:?} is not a valid UE3 translation compression format"
        ))),
    }
}

fn decode_quat(
    r: &mut PkgReader<'_>,
    fmt: Acf,
    mins_ranges: Option<([f32; 3], [f32; 3])>,
) -> Result<[f32; 4]> {
    match fmt {
        Acf::None => {
            let q = r.read_fquat()?;
            Ok([q.x, q.y, q.z, q.w])
        }
        Acf::Float96NoW => {
            let x = r.read_f32()?;
            let y = r.read_f32()?;
            let z = r.read_f32()?;
            Ok([x, y, z, restore_w(x, y, z)])
        }
        Acf::Fixed48NoW => {
            let x = (r.read_u16()? as i32 as f32 - 32767.0) / 32767.0;
            let y = (r.read_u16()? as i32 as f32 - 32767.0) / 32767.0;
            let z = (r.read_u16()? as i32 as f32 - 32767.0) / 32767.0;
            Ok([x, y, z, restore_w(x, y, z)])
        }
        Acf::Fixed32NoW => {
            let data = r.read_u32()?;
            let x = (data & 0x7FF) as f32; // 11 bits
            let y = ((data >> 11) & 0x7FF) as f32; // 11 bits
            let z = ((data >> 22) & 0x3FF) as f32; // 10 bits
            let x = x / 1023.0 - 1.0;
            let y = y / 1023.0 - 1.0;
            let z = z / 511.0 - 1.0;
            Ok([x, y, z, restore_w(x, y, z)])
        }
        Acf::IntervalFixed32NoW => {
            let (mins, ranges) = mins_ranges.ok_or_else(|| ParseError::InvalidData {
                offset: r.pos(),
                message: "IntervalFixed32NoW quaternion missing mins/ranges".to_string(),
            })?;
            let data = r.read_u32()?;
            let x = (data & 0x7FF) as f32; // 11 bits
            let y = ((data >> 11) & 0x7FF) as f32; // 11 bits
            let z = ((data >> 22) & 0x3FF) as f32; // 10 bits
            let x = (x / 1023.0 - 1.0) * ranges[0] + mins[0];
            let y = (y / 1023.0 - 1.0) * ranges[1] + mins[1];
            let z = (z / 511.0 - 1.0) * ranges[2] + mins[2];
            Ok([x, y, z, restore_w(x, y, z)])
        }
        Acf::Float32NoW => Ok(decode_quat_float32(r.read_u32()?)),
        Acf::Identity => Ok([0.0, 0.0, 0.0, 1.0]),
    }
}

/// `FQuatFloat32NoW`: an 11/11/10-bit float encoding (UnMeshTypes.h).
fn decode_quat_float32(data: u32) -> [f32; 4] {
    let x = (data >> 21) as i32; // 11 bits
    let y = ((data >> 10) & 0x7FF) as i32; // 11 bits
    let z = (data & 0x3FF) as i32; // 10 bits

    // 0xFFFFFC00 == -1024 and 0xFFFFFE00 == -512 as i32 (sign extension
    // masks from the reference C++ bit packing).
    let fx = f32::from_bits(
        ((((x >> 7) & 7) + 123) << 23 | ((x & 0x7F) | 32 * (x & -1024)) << 16) as u32,
    );
    let fy = f32::from_bits(
        ((((y >> 7) & 7) + 123) << 23 | ((y & 0x7F) | 32 * (y & -1024)) << 16) as u32,
    );
    let fz = f32::from_bits(
        ((((z >> 6) & 7) + 123) << 23 | ((z & 0x3F) | 32 * (z & -512)) << 17) as u32,
    );
    [fx, fy, fz, restore_w(fx, fy, fz)]
}

fn checked_count(count: i32) -> Result<usize> {
    if count < 0 || count > 100_000_000 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: format!("implausible UE3 array count {count}"),
        });
    }
    Ok(count as usize)
}

#[cfg(test)]
mod tests {
    use super::stretch;

    #[test]
    fn stretch_repeats_a_constant_key_and_resamples_longer_runs() {
        assert_eq!(stretch(vec![7], 3), vec![7, 7, 7]);
        assert_eq!(stretch(vec![0, 1], 5), vec![0, 0, 1, 1, 1]);
        assert_eq!(stretch(Vec::<i32>::new(), 4), Vec::<i32>::new());
    }
}
