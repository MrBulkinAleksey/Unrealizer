//! Cooked UE4/UE5 `UAnimSequence` reader and keyframe decompressor
//! (UEViewer `UnAnim4.cpp`, `UnMeshTypes.h`):
//! supports UE4.0–4.11 property-backed streams, UE4.12–4.22 (`SerializeCompressedData`
//! including `TransferPerTrackData` byte-swap fix), UE4.23–4.24 (`SerializeCompressedData2`),
//! UE4.25–4.27+ (`SerializeCompressedData3`), and raw `FRawAnimSequenceTrack` fallback.

use super::material::resolve_object_package_path;
use super::props::{skip_object_guid, Ctx, Prop, Props};
use super::static_mesh::{bulk_array, count};
use crate::binary::BinaryReader;
use crate::error::{ParseError, Result};
use crate::ir::{IrAnimSequence, IrBoneTrack, IrSkeleton};
use crate::package::primitives::read_fstring_fixed;
use crate::package::{ExportEntry, ObjectRef, Package};
use std::collections::HashMap;

const VER_UE4_ANIM_SUPPORT_NONUNIFORM_SCALE: i32 = 335;
const VER_UE4_SKELETON_GUID_SERIALIZATION: i32 = 338;
const VER_UE4_SKELETON_ADD_SMARTNAMES: i32 = 388;
const VER_UE4_ANIMATION_ADD_TRACKCURVES: i32 = 417;

/// Maximum per-track key count we will allocate from a binary header before
/// treating the stream as corrupt.
const MAX_KEYS_PER_TRACK: usize = 1_000_000;

/// Animation compression codec (`AnimationCompressionFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Acf {
    None = 0,
    Float96NoW = 1,
    Fixed48NoW = 2,
    IntervalFixed32NoW = 3,
    Fixed32NoW = 4,
    Float32NoW = 5,
    Identity = 6,
}

impl Acf {
    fn from_u8(v: u8, offset: u64) -> Result<Self> {
        match v {
            0 => Ok(Acf::None),
            1 => Ok(Acf::Float96NoW),
            2 => Ok(Acf::Fixed48NoW),
            3 => Ok(Acf::IntervalFixed32NoW),
            4 => Ok(Acf::Fixed32NoW),
            5 => Ok(Acf::Float32NoW),
            6 => Ok(Acf::Identity),
            other => Err(ParseError::Unsupported(format!(
                "unsupported UE4 animation compression format {other} at offset {offset}"
            ))),
        }
    }

    fn from_prop(p: &Prop) -> Option<Self> {
        if let Some(i) = p.as_i64() {
            return u8::try_from(i).ok().and_then(|v| Self::from_u8(v, 0).ok());
        }
        let s = p.as_str()?.rsplit("::").next()?.trim();
        match s {
            "ACF_None" => Some(Acf::None),
            "ACF_Float96NoW" => Some(Acf::Float96NoW),
            "ACF_Fixed48NoW" => Some(Acf::Fixed48NoW),
            "ACF_IntervalFixed32NoW" => Some(Acf::IntervalFixed32NoW),
            "ACF_Fixed32NoW" => Some(Acf::Fixed32NoW),
            "ACF_Float32NoW" => Some(Acf::Float32NoW),
            "ACF_Identity" => Some(Acf::Identity),
            _ => None,
        }
    }
}

/// Keyframe storage layout (`AnimationKeyFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyFormat {
    ConstantKeyLerp,
    VariableKeyLerp,
    PerTrackCompression,
}

impl KeyFormat {
    fn from_u8(v: u8, offset: u64) -> Result<Self> {
        match v {
            0 => Ok(KeyFormat::ConstantKeyLerp),
            1 => Ok(KeyFormat::VariableKeyLerp),
            2 => Ok(KeyFormat::PerTrackCompression),
            other => Err(ParseError::Unsupported(format!(
                "unsupported UE4 animation key format {other} at offset {offset}"
            ))),
        }
    }

    fn from_prop(p: &Prop) -> Option<Self> {
        if let Some(i) = p.as_i64() {
            return u8::try_from(i).ok().and_then(|v| Self::from_u8(v, 0).ok());
        }
        let s = p.as_str()?.rsplit("::").next()?.trim();
        match s {
            "AKF_ConstantKeyLerp" => Some(KeyFormat::ConstantKeyLerp),
            "AKF_VariableKeyLerp" => Some(KeyFormat::VariableKeyLerp),
            "AKF_PerTrackCompression" => Some(KeyFormat::PerTrackCompression),
            _ => None,
        }
    }
}

#[derive(Default)]
struct RawTrack {
    pos: Vec<[f32; 3]>,
    rot: Vec<[f32; 4]>,
}

struct CompressedAnimData {
    key_format: KeyFormat,
    trans_format: Acf,
    rot_format: Acf,
    track_offsets: Vec<i32>,
    track_to_skeleton: Vec<i32>,
    byte_stream: Vec<u8>,
    acl_bytes: Option<Vec<u8>>,
    compressed_num_frames: Option<i32>,
    use_raw_only: bool,
}

fn export_reader<'a>(export: &ExportEntry, data: &'a [u8]) -> Result<(BinaryReader<'a>, &'a [u8])> {
    let off = usize::try_from(export.serial_offset).map_err(|_| ParseError::InvalidData {
        offset: 0,
        message: format!(
            "AnimSequence {}: negative serial offset",
            export.object_name
        ),
    })?;
    let end = if export.serial_size > 0 {
        off.saturating_add(export.serial_size as usize)
            .min(data.len())
    } else {
        data.len()
    };
    if off > end {
        return Err(ParseError::InvalidData {
            offset: off as u64,
            message: format!("AnimSequence {} offset exceeds buffer", export.object_name),
        });
    }
    let slice = &data[..end];
    let mut r = BinaryReader::new(slice);
    r.seek(off as u64);
    Ok((r, slice))
}

/// Returns the package path (e.g. `/Game/.../MySkeleton`) referenced by an
/// `AnimSequence`'s `Skeleton` property, if present.
pub fn anim_skeleton_path(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
) -> Result<Option<String>> {
    let ctx = Ctx::new(pkg)?;
    let (mut r, _) = export_reader(export, data)?;
    let props = ctx.read_object_props(&mut r, "AnimSequence")?;
    let Some(obj) = props.get("Skeleton").and_then(Prop::as_object) else {
        return Ok(None);
    };
    Ok(resolve_object_package_path(pkg, ObjectRef::from_raw(obj)).map(|(path, _)| path))
}

/// Reads and decompresses a cooked or raw UE4/UE5 `AnimSequence` into [`IrAnimSequence`],
/// remapping bone tracks onto `target_skeleton`.
pub fn read_anim_sequence(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    target_skeleton: &IrSkeleton,
    source_skeleton: Option<&IrSkeleton>,
) -> Result<IrAnimSequence> {
    let ctx = Ctx::new(pkg)?;
    let (mut r, _) = export_reader(export, data)?;
    let props = ctx.read_object_props(&mut r, "AnimSequence")?;
    skip_object_guid(&mut r)?;
    if ctx.ue4 >= VER_UE4_SKELETON_GUID_SERIALIZATION {
        r.skip(16)?; // UAnimationAsset::SkeletonGuid
    }

    let seq_length = props
        .get("SequenceLength")
        .and_then(Prop::as_f64)
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(1.0);
    let prop_num_frames = props
        .get("NumFrames")
        .and_then(Prop::as_i64)
        .map(|v| v as i32)
        .unwrap_or(0);

    let fw_ver = framework_ver(&ctx);
    // UAnimSequenceBase::PostSerialize: pre-4.13 curve UIDs after Super::Serialize.
    if fw_ver < 7 && ctx.ue4 >= VER_UE4_SKELETON_ADD_SMARTNAMES {
        if let Some(curves) = props
            .get("RawCurveData")
            .and_then(Prop::as_struct)
            .and_then(|c| c.get("FloatCurves"))
            .map(Prop::as_array)
        {
            r.skip(curves.len() * 2)?;
        }
    }

    // FStripDataFlags
    let strip_global = r.read_u8()?;
    let _strip_class = r.read_u8()?;
    let raw_tracks = if (strip_global & 1) == 0 {
        let raw = read_raw_tracks(&mut r, &ctx)?;
        if ctx.ue4 >= VER_UE4_ANIMATION_ADD_TRACKCURVES {
            let _ = read_raw_tracks(&mut r, &ctx)?; // SourceRawAnimationData
        }
        raw
    } else {
        Vec::new()
    };

    let compressed = if fw_ver < 5 {
        Some(read_pre412_compressed(&mut r, &props)?)
    } else {
        let b_serialize_compressed = r.read_bool32()?;
        if b_serialize_compressed {
            let mut c = if !ctx.at_least(4, 23) {
                read_compressed_v1(&mut r, &ctx, prop_num_frames)?
            } else if !ctx.at_least(4, 25) {
                read_compressed_v2(&mut r, &ctx)?
            } else {
                read_compressed_v3(&mut r, &ctx)?
            };
            if r.remaining() >= 4 {
                c.use_raw_only |= r.read_bool32()?;
            }
            Some(c)
        } else {
            None
        }
    };

    let raw_bone_map = read_track_map_from_props(&props, "TrackToSkeletonMapTable");
    let num_frames = compressed
        .as_ref()
        .and_then(|c| c.compressed_num_frames)
        .filter(|&n| n > 0)
        .unwrap_or(prop_num_frames)
        .max(1);
    // In UE4, N frames span (N - 1) intervals over SequenceLength (RateScale is playback speed).
    let rate = (num_frames - 1).max(1) as f32 / seq_length;

    let mut seq = IrAnimSequence::new(export.object_name.clone());
    seq.rate = rate;
    seq.num_frames = num_frames;

    let bone_lookup = build_target_bone_lookup(target_skeleton);

    if let Some(c) = &compressed {
        if let Some(acl_bytes) = &c.acl_bytes {
            let clip = super::acl::decode_raw_acl_clip(acl_bytes)?;
            let clip_frames = (clip.num_samples as i32).max(1);
            let clip_rate = if prop_num_frames > 0 {
                rate
            } else {
                clip.sample_rate
            };
            let frames = if prop_num_frames > 0 {
                num_frames
            } else {
                clip_frames
            };
            seq.rate = clip_rate;
            seq.num_frames = frames;
            let mut seen_bones = vec![false; target_skeleton.bone_count()];
            for (track_idx, (trans_opt, rot_opt)) in clip.tracks.into_iter().enumerate() {
                let skel_bone = if c.track_to_skeleton.is_empty() {
                    track_idx as i32
                } else if let Some(&sb) = c.track_to_skeleton.get(track_idx) {
                    sb
                } else {
                    continue;
                };
                let Some(target_bone) = resolve_target_bone(
                    skel_bone,
                    source_skeleton,
                    &bone_lookup,
                    target_skeleton.bone_count(),
                ) else {
                    continue;
                };
                if seen_bones[target_bone] {
                    continue;
                }
                if let Some(track) = assemble_bone_track(
                    target_bone,
                    trans_opt.unwrap_or_default(),
                    Vec::new(),
                    rot_opt.unwrap_or_default(),
                    Vec::new(),
                    frames,
                    clip_rate,
                ) {
                    seen_bones[target_bone] = true;
                    seq.tracks.push(track);
                }
            }
            return Ok(seq);
        }
        if !c.use_raw_only && !c.track_offsets.is_empty() && !c.byte_stream.is_empty() {
            decode_compressed_tracks(
                c,
                num_frames,
                rate,
                source_skeleton,
                &bone_lookup,
                target_skeleton.bone_count(),
                &mut seq,
            )?;
            return Ok(seq);
        }
    }

    if !raw_tracks.is_empty() {
        let map = compressed
            .as_ref()
            .filter(|c| !c.track_to_skeleton.is_empty())
            .map(|c| c.track_to_skeleton.as_slice())
            .unwrap_or(&raw_bone_map);
        decode_raw_tracks(
            &raw_tracks,
            map,
            num_frames,
            rate,
            source_skeleton,
            &bone_lookup,
            target_skeleton.bone_count(),
            &mut seq,
        );
    }

    Ok(seq)
}

fn framework_ver(ctx: &Ctx) -> i32 {
    if let Some(cv) = ctx.custom_version(0xCFFC743F, 0x43B04480, 0x939114DF, 0x171D2073) {
        return cv;
    }
    let v = |a, b| ctx.at_least(a, b);
    if v(4, 25) {
        37
    } else if v(4, 24) {
        36
    } else if v(4, 22) {
        35
    } else if v(4, 20) {
        34
    } else if v(4, 19) {
        33
    } else if v(4, 18) {
        30
    } else if v(4, 17) {
        28
    } else if v(4, 16) {
        23
    } else if v(4, 15) {
        22
    } else if v(4, 14) {
        17
    } else if v(4, 13) {
        12
    } else if v(4, 12) {
        6
    } else {
        0
    }
}

fn anim_phys_ver(ctx: &Ctx) -> i32 {
    if let Some(cv) = ctx.custom_version(0x29E575DD, 0xE0A34627, 0x9D10D276, 0x232CDCEA) {
        return cv;
    }
    let v = |a, b| ctx.at_least(a, b);
    if v(4, 20) {
        17
    } else if v(4, 19) {
        16
    } else if v(4, 18) {
        12
    } else if v(4, 17) {
        7
    } else if v(4, 16) {
        3
    } else {
        0
    }
}

fn skip_smart_name(r: &mut BinaryReader, ctx: &Ctx) -> Result<()> {
    let _display = ctx.name(r)?;
    let apv = anim_phys_ver(ctx);
    if apv < 5 {
        r.skip(2)?; // UID
    }
    if apv < 10 {
        r.skip(16)?; // Guid
    }
    Ok(())
}

fn read_raw_tracks(r: &mut BinaryReader, ctx: &Ctx) -> Result<Vec<RawTrack>> {
    let n = r.read_i32()?;
    let n = count(r, n, 16)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let pos = read_bulk_vec3(r)?;
        let rot = read_bulk_quat(r)?;
        if ctx.ue4 >= VER_UE4_ANIM_SUPPORT_NONUNIFORM_SCALE {
            let _ = bulk_array(r)?; // ScaleKeys
        }
        out.push(RawTrack { pos, rot });
    }
    Ok(out)
}

fn read_bulk_vec3(r: &mut BinaryReader) -> Result<Vec<[f32; 3]>> {
    let (elem, n, bytes) = bulk_array(r)?;
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut br = BinaryReader::new(bytes);
    match elem {
        12 => {
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push([br.read_f32()?, br.read_f32()?, br.read_f32()?]);
            }
            Ok(out)
        }
        24 => {
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push([
                    br.read_f64()? as f32,
                    br.read_f64()? as f32,
                    br.read_f64()? as f32,
                ]);
            }
            Ok(out)
        }
        other => Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("unexpected raw PosKeys element size {other}"),
        }),
    }
}

fn read_bulk_quat(r: &mut BinaryReader) -> Result<Vec<[f32; 4]>> {
    let (elem, n, bytes) = bulk_array(r)?;
    if n == 0 {
        return Ok(Vec::new());
    }
    let mut br = BinaryReader::new(bytes);
    match elem {
        16 => {
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push([
                    br.read_f32()?,
                    br.read_f32()?,
                    br.read_f32()?,
                    br.read_f32()?,
                ]);
            }
            Ok(out)
        }
        32 => {
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push([
                    br.read_f64()? as f32,
                    br.read_f64()? as f32,
                    br.read_f64()? as f32,
                    br.read_f64()? as f32,
                ]);
            }
            Ok(out)
        }
        other => Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("unexpected raw RotKeys element size {other}"),
        }),
    }
}

fn read_i32_array(r: &mut BinaryReader) -> Result<Vec<i32>> {
    let n = r.read_i32()?;
    let n = count(r, n, 4)?;
    (0..n).map(|_| r.read_i32()).collect()
}

fn read_track_map_from_props(props: &Props, name: &str) -> Vec<i32> {
    let Some(arr) = props.get(name).map(Prop::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .map(|item| {
            item.as_struct()
                .and_then(|s| s.get("BoneTreeIndex"))
                .and_then(Prop::as_i64)
                .map(|v| v as i32)
                .unwrap_or(-1)
        })
        .collect()
}

fn read_pre412_compressed(r: &mut BinaryReader, props: &Props) -> Result<CompressedAnimData> {
    let key_format = props
        .get("KeyEncodingFormat")
        .and_then(KeyFormat::from_prop)
        .unwrap_or(KeyFormat::ConstantKeyLerp);
    let trans_format = props
        .get("TranslationCompressionFormat")
        .and_then(Acf::from_prop)
        .unwrap_or(Acf::None);
    let rot_format = props
        .get("RotationCompressionFormat")
        .and_then(Acf::from_prop)
        .unwrap_or(Acf::None);
    let track_offsets = props
        .get("CompressedTrackOffsets")
        .map(Prop::as_array)
        .unwrap_or(&[])
        .iter()
        .filter_map(Prop::as_i64)
        .map(|v| v as i32)
        .collect::<Vec<_>>();
    let (scale_offsets, scale_strip_size) = props
        .get("CompressedScaleOffsets")
        .and_then(Prop::as_struct)
        .map(|s| {
            let off: Vec<i32> = s
                .get("OffsetData")
                .map(Prop::as_array)
                .unwrap_or(&[])
                .iter()
                .filter_map(Prop::as_i64)
                .map(|v| v as i32)
                .collect();
            let strip = s.get("StripSize").and_then(Prop::as_i64).unwrap_or(1) as i32;
            (off, strip)
        })
        .unwrap_or_default();
    let track_to_skeleton = {
        let compressed_map = read_track_map_from_props(props, "CompressedTrackToSkeletonMapTable");
        if compressed_map.is_empty() {
            read_track_map_from_props(props, "TrackToSkeletonMapTable")
        } else {
            compressed_map
        }
    };
    let n = r.read_i32()?;
    let n = count(r, n, 1)?;
    let mut byte_stream = r.read_bytes(n)?.to_vec();
    if key_format == KeyFormat::PerTrackCompression && !scale_offsets.is_empty() {
        byte_stream = transfer_per_track_data(
            &byte_stream,
            &track_offsets,
            &scale_offsets,
            scale_strip_size,
            props.get("NumFrames").and_then(Prop::as_i64).unwrap_or(0) as i32,
        )?;
    }
    Ok(CompressedAnimData {
        key_format,
        trans_format,
        rot_format,
        track_offsets,
        track_to_skeleton,
        byte_stream,
        acl_bytes: None,
        compressed_num_frames: None,
        use_raw_only: false,
    })
}

/// UE4.12–4.22: `UAnimSequence4::SerializeCompressedData`.
fn read_compressed_v1(
    r: &mut BinaryReader,
    ctx: &Ctx,
    prop_num_frames: i32,
) -> Result<CompressedAnimData> {
    let kf_pos = r.position();
    let key_format = KeyFormat::from_u8(r.read_u8()?, kf_pos)?;
    let tf_pos = r.position();
    let trans_format = Acf::from_u8(r.read_u8()?, tf_pos)?;
    let rf_pos = r.position();
    let rot_format = Acf::from_u8(r.read_u8()?, rf_pos)?;
    let _scale_fmt = r.read_u8()?;

    let track_offsets = read_i32_array(r)?;
    let scale_offsets = read_i32_array(r)?;
    let scale_strip_size = r.read_i32()?;

    if ctx.at_least(4, 21) {
        let seg_count = r.read_i32()?;
        let seg_count = count(r, seg_count, 15)?;
        r.skip(seg_count * 15)?; // FCompressedSegment: 3*i32 + 3*u8
    }

    let track_to_skeleton = read_i32_array(r)?;

    if !ctx.at_least(4, 22) {
        let curves = ctx.read_object_props(r, "RawCurveTracks")?;
        if !ctx.at_least(4, 13) {
            if let Some(arr) = curves.get("FloatCurves").map(Prop::as_array) {
                r.skip(arr.len() * 2)?;
            }
        }
    } else {
        let curve_count = r.read_i32()?;
        let curve_count = count(r, curve_count, 8)?;
        for _ in 0..curve_count {
            skip_smart_name(r, ctx)?;
        }
    }

    if ctx.at_least(4, 17) {
        let _compressed_raw_data_size = r.read_i32()?;
    }
    let compressed_num_frames = if ctx.at_least(4, 22) {
        Some(r.read_i32()?)
    } else {
        None
    };

    let num_bytes = r.read_i32()?;
    let num_bytes = count(r, num_bytes, 1)?;
    let mut byte_stream = r.read_bytes(num_bytes)?.to_vec();

    if ctx.at_least(4, 22) {
        let _curve_codec = read_fstring_fixed(r)?;
        let curve_bytes = r.read_i32()?;
        let curve_bytes = count(r, curve_bytes, 1)?;
        r.skip(curve_bytes)?;
    }

    if key_format == KeyFormat::PerTrackCompression && !scale_offsets.is_empty() {
        let frames_hint = compressed_num_frames
            .filter(|&n| n > 0)
            .unwrap_or(prop_num_frames);
        byte_stream = transfer_per_track_data(
            &byte_stream,
            &track_offsets,
            &scale_offsets,
            scale_strip_size,
            frames_hint,
        )?;
    }

    Ok(CompressedAnimData {
        key_format,
        trans_format,
        rot_format,
        track_offsets,
        track_to_skeleton,
        byte_stream,
        acl_bytes: None,
        compressed_num_frames,
        use_raw_only: false,
    })
}

/// UE4.23–4.24: `UAnimSequence4::SerializeCompressedData2`.
fn read_compressed_v2(r: &mut BinaryReader, ctx: &Ctx) -> Result<CompressedAnimData> {
    let _raw_size = r.read_i32()?;
    let track_to_skeleton = read_i32_array(r)?;
    let curve_count = r.read_i32()?;
    let curve_count = count(r, curve_count, 8)?;
    for _ in 0..curve_count {
        skip_smart_name(r, ctx)?;
    }

    let kf_pos = r.position();
    let key_format = KeyFormat::from_u8(r.read_u8()?, kf_pos)?;
    let tf_pos = r.position();
    let trans_format = Acf::from_u8(r.read_u8()?, tf_pos)?;
    let rf_pos = r.position();
    let rot_format = Acf::from_u8(r.read_u8()?, rf_pos)?;
    let _scale_fmt = r.read_u8()?;

    let compressed_num_frames = r.read_i32()?;
    let track_offsets_num = r.read_i32()?;
    let scale_offsets_num = r.read_i32()?;
    let _scale_strip_size = r.read_i32()?;
    let byte_stream_num = r.read_i32()?;

    let num_bytes = r.read_i32()?;
    let b_use_bulk = r.read_bool32()?;
    if b_use_bulk {
        return Err(ParseError::Unsupported(
            "UE4 streamed bulk animations (bUseBulkDataForLoad) are not supported yet".into(),
        ));
    }

    let view_pos = r.position();
    let serialized = r.read_bytes(count(r, num_bytes, 1)?)?;
    let (track_offsets, _scale_offsets, byte_stream) = split_serialized_views(
        serialized,
        view_pos,
        track_offsets_num,
        scale_offsets_num,
        byte_stream_num,
    )?;

    let _curve_codec = read_fstring_fixed(r)?;
    let curve_bytes = r.read_i32()?;
    let curve_bytes = count(r, curve_bytes, 1)?;
    r.skip(curve_bytes)?;

    Ok(CompressedAnimData {
        key_format,
        trans_format,
        rot_format,
        track_offsets,
        track_to_skeleton,
        byte_stream,
        acl_bytes: None,
        compressed_num_frames: Some(compressed_num_frames),
        use_raw_only: false,
    })
}

/// UE4.25–4.27+: `UAnimSequence4::SerializeCompressedData3`.
fn read_compressed_v3(r: &mut BinaryReader, ctx: &Ctx) -> Result<CompressedAnimData> {
    let _raw_size = r.read_i32()?;
    let track_to_skeleton = read_i32_array(r)?;
    let curve_count = r.read_i32()?;
    let curve_count = count(r, curve_count, 8)?;
    for _ in 0..curve_count {
        skip_smart_name(r, ctx)?;
    }

    let num_bytes = r.read_i32()?;
    let b_use_bulk = r.read_bool32()?;
    if b_use_bulk {
        return Err(ParseError::Unsupported(
            "UE4 streamed bulk animations (bUseBulkDataForLoad) are not supported yet".into(),
        ));
    }
    let view_pos = r.position();
    let serialized = r.read_bytes(count(r, num_bytes, 1)?)?;

    let bone_codec = read_fstring_fixed(r)?;
    let _curve_codec = read_fstring_fixed(r)?;
    let curve_bytes = r.read_i32()?;
    let curve_bytes = count(r, curve_bytes, 1)?;
    r.skip(curve_bytes)?;

    if bone_codec.is_empty() {
        return Ok(CompressedAnimData {
            key_format: KeyFormat::ConstantKeyLerp,
            trans_format: Acf::None,
            rot_format: Acf::None,
            track_offsets: Vec::new(),
            track_to_skeleton,
            byte_stream: Vec::new(),
            acl_bytes: None,
            compressed_num_frames: None,
            use_raw_only: true,
        });
    }
    if bone_codec.to_ascii_lowercase().contains("acl") {
        return Ok(CompressedAnimData {
            key_format: KeyFormat::ConstantKeyLerp,
            trans_format: Acf::None,
            rot_format: Acf::None,
            track_offsets: Vec::new(),
            track_to_skeleton,
            byte_stream: Vec::new(),
            acl_bytes: Some(serialized.to_vec()),
            compressed_num_frames: None,
            use_raw_only: false,
        });
    }

    let compressed_num_frames = r.read_i32()?;
    let kf_pos = r.position();
    let key_format = KeyFormat::from_u8(r.read_u8()?, kf_pos)?;
    let tf_pos = r.position();
    let trans_format = Acf::from_u8(r.read_u8()?, tf_pos)?;
    let rf_pos = r.position();
    let rot_format = Acf::from_u8(r.read_u8()?, rf_pos)?;
    let _scale_fmt = r.read_u8()?;

    let byte_stream_num = r.read_i32()?;
    let track_offsets_num = r.read_i32()?;
    let scale_offsets_num = r.read_i32()?;
    let _scale_strip_size = r.read_i32()?;

    let (track_offsets, _scale_offsets, byte_stream) = split_serialized_views(
        serialized,
        view_pos,
        track_offsets_num,
        scale_offsets_num,
        byte_stream_num,
    )?;

    Ok(CompressedAnimData {
        key_format,
        trans_format,
        rot_format,
        track_offsets,
        track_to_skeleton,
        byte_stream,
        acl_bytes: None,
        compressed_num_frames: Some(compressed_num_frames),
        use_raw_only: false,
    })
}

fn split_serialized_views(
    serialized: &[u8],
    base_offset: u64,
    track_offsets_num: i32,
    scale_offsets_num: i32,
    byte_stream_num: i32,
) -> Result<(Vec<i32>, Vec<i32>, Vec<u8>)> {
    if track_offsets_num < 0 || scale_offsets_num < 0 || byte_stream_num < 0 {
        return Err(ParseError::InvalidData {
            offset: base_offset,
            message: format!(
                "negative animation view size: track={track_offsets_num} scale={scale_offsets_num} bytes={byte_stream_num}"
            ),
        });
    }
    let t_count = track_offsets_num as usize;
    let s_count = scale_offsets_num as usize;
    let b_count = byte_stream_num as usize;
    let t_bytes = t_count.checked_mul(4).ok_or(ParseError::InvalidData {
        offset: base_offset,
        message: "animation track offset view overflows".into(),
    })?;
    let s_bytes = s_count.checked_mul(4).ok_or(ParseError::InvalidData {
        offset: base_offset,
        message: "animation scale offset view overflows".into(),
    })?;
    let total = t_bytes
        .checked_add(s_bytes)
        .and_then(|v| v.checked_add(b_count))
        .ok_or(ParseError::InvalidData {
            offset: base_offset,
            message: "animation view total overflows".into(),
        })?;
    if total > serialized.len() {
        return Err(ParseError::InvalidData {
            offset: base_offset,
            message: format!(
                "animation views need {total} bytes but stream has {}",
                serialized.len()
            ),
        });
    }
    let track_offsets = serialized[..t_bytes]
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let scale_offsets = serialized[t_bytes..t_bytes + s_bytes]
        .chunks_exact(4)
        .map(|c| i32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let byte_stream = serialized[t_bytes + s_bytes..t_bytes + s_bytes + b_count].to_vec();
    Ok((track_offsets, scale_offsets, byte_stream))
}

/// Workaround for pre-UE4.23 `AEFPerTrackCompressionCodec::ByteSwapOut` bug
/// (`UnAnim4.cpp:1524-1632`): Epic serialized tracks sequentially in `(trans, rot, scale)`
/// order while storing offsets pointing to `(scale, trans, rot)`.
fn transfer_per_track_data(
    src: &[u8],
    track_offsets: &[i32],
    scale_offsets: &[i32],
    scale_strip_size: i32,
    num_frames: i32,
) -> Result<Vec<u8>> {
    const NUM_COMPONENTS: [usize; 8] = [3, 1, 1, 2, 1, 2, 2, 3];
    let mut dst = vec![0u8; src.len()];
    let mut src_pos = 0usize;
    let num_tracks = track_offsets.len() / 2;
    let strip = scale_strip_size.max(1) as usize;

    let copy_bytes =
        |dst: &mut [u8], dst_pos: &mut usize, src_pos: &mut usize, len: usize| -> Result<()> {
            let s_end = src_pos.checked_add(len).ok_or(ParseError::InvalidData {
                offset: *src_pos as u64,
                message: "TransferPerTrackData source overflow".into(),
            })?;
            let d_end = dst_pos.checked_add(len).ok_or(ParseError::InvalidData {
                offset: *dst_pos as u64,
                message: "TransferPerTrackData dest overflow".into(),
            })?;
            if s_end > src.len() || d_end > dst.len() {
                return Err(ParseError::InvalidData {
                    offset: *src_pos as u64,
                    message: format!(
                        "TransferPerTrackData out of bounds: src={s_end}/{}, dst={d_end}/{}",
                        src.len(),
                        dst.len()
                    ),
                });
            }
            dst[*dst_pos..d_end].copy_from_slice(&src[*src_pos..s_end]);
            *src_pos = s_end;
            *dst_pos = d_end;
            Ok(())
        };

    for track_idx in 0..num_tracks {
        for kind in 0..3 {
            let off = match kind {
                0 => track_offsets[track_idx * 2],
                1 => track_offsets[track_idx * 2 + 1],
                _ => scale_offsets.get(track_idx * strip).copied().unwrap_or(-1),
            };
            if off < 0 {
                continue;
            }
            let mut dst_pos = off as usize;
            if src_pos + 4 > src.len() {
                return Err(ParseError::InvalidData {
                    offset: src_pos as u64,
                    message: "TransferPerTrackData truncated header".into(),
                });
            }
            let packed = u32::from_le_bytes(src[src_pos..src_pos + 4].try_into().unwrap());
            copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, 4)?;

            let key_fmt = Acf::from_u8((packed >> 28) as u8, src_pos as u64)?;
            let comp_mask = ((packed >> 24) & 0xF) as usize;
            let num_keys = (packed & 0xFF_FFFF) as usize;
            let has_time_tracks = (comp_mask & 8) != 0;
            let num_comps = NUM_COMPONENTS[comp_mask & 7];

            if key_fmt == Acf::IntervalFixed32NoW {
                copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, 4 * num_comps * 2)?;
            }
            let key_bytes = match key_fmt {
                Acf::None | Acf::Float96NoW => 4usize
                    .checked_mul(num_comps)
                    .and_then(|v| v.checked_mul(num_keys)),
                Acf::Fixed48NoW => 2usize
                    .checked_mul(num_comps)
                    .and_then(|v| v.checked_mul(num_keys)),
                Acf::IntervalFixed32NoW | Acf::Fixed32NoW | Acf::Float32NoW => {
                    4usize.checked_mul(num_keys)
                }
                Acf::Identity => Some(0),
            }
            .ok_or(ParseError::InvalidData {
                offset: src_pos as u64,
                message: "TransferPerTrackData key byte count overflows".into(),
            })?;
            copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, key_bytes)?;

            if has_time_tracks && num_keys > 1 {
                let aligned = (dst_pos + 3) & !3;
                if aligned > dst_pos {
                    let pad = aligned - dst_pos;
                    copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, pad)?;
                }
                let time_bytes = if num_frames < 256 { 1usize } else { 2usize } * num_keys;
                copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, time_bytes)?;
            }

            let aligned = (dst_pos + 3) & !3;
            if aligned > dst_pos {
                let pad = aligned - dst_pos;
                copy_bytes(&mut dst, &mut dst_pos, &mut src_pos, pad)?;
            }
        }
    }

    Ok(dst)
}

fn build_target_bone_lookup(target: &IrSkeleton) -> HashMap<String, usize> {
    let mut map = HashMap::with_capacity(target.bone_count());
    for (idx, bone) in target.bones.iter().enumerate() {
        map.entry(bone.name.to_ascii_lowercase()).or_insert(idx);
    }
    map
}

fn resolve_target_bone(
    bone_tree_idx: i32,
    source_skeleton: Option<&IrSkeleton>,
    target_lookup: &HashMap<String, usize>,
    target_bone_count: usize,
) -> Option<usize> {
    if bone_tree_idx < 0 {
        return None;
    }
    let idx = bone_tree_idx as usize;
    if let Some(src) = source_skeleton {
        return src
            .bones
            .get(idx)
            .and_then(|bone| target_lookup.get(&bone.name.to_ascii_lowercase()).copied());
    }
    (idx < target_bone_count).then_some(idx)
}

fn decode_compressed_tracks(
    c: &CompressedAnimData,
    num_frames: i32,
    rate: f32,
    source_skeleton: Option<&IrSkeleton>,
    target_lookup: &HashMap<String, usize>,
    target_bone_count: usize,
    seq: &mut IrAnimSequence,
) -> Result<()> {
    let per_bone = if c.key_format == KeyFormat::PerTrackCompression {
        2
    } else {
        4
    };
    let num_tracks = c.track_offsets.len() / per_bone;
    let mut r = BinaryReader::new(&c.byte_stream);
    let mut seen_bones = vec![false; target_bone_count];

    for track_idx in 0..num_tracks {
        let skel_bone = c
            .track_to_skeleton
            .get(track_idx)
            .copied()
            .unwrap_or(track_idx as i32);
        let Some(target_bone) =
            resolve_target_bone(skel_bone, source_skeleton, target_lookup, target_bone_count)
        else {
            continue;
        };
        if seen_bones[target_bone] {
            continue;
        }

        let (trans, trans_frames, rot, rot_frames) =
            if c.key_format == KeyFormat::PerTrackCompression {
                let t_off = c.track_offsets[track_idx * 2];
                let r_off = c.track_offsets[track_idx * 2 + 1];

                let (trans, t_frames) = if t_off >= 0 {
                    r.seek(t_off as u64);
                    read_per_track_vec(&mut r, num_frames)?
                } else {
                    (Vec::new(), Vec::new())
                };
                let (rot, r_frames) = if r_off >= 0 {
                    r.seek(r_off as u64);
                    read_per_track_quat(&mut r, num_frames)?
                } else {
                    (Vec::new(), Vec::new())
                };
                (trans, t_frames, rot, r_frames)
            } else {
                let base = track_idx * 4;
                let t_off = c.track_offsets[base];
                let t_keys = c.track_offsets[base + 1];
                let r_off = c.track_offsets[base + 2];
                let r_keys = c.track_offsets[base + 3];
                let has_time = c.key_format == KeyFormat::VariableKeyLerp;

                let (trans, t_frames) = if t_keys > 0 && t_off >= 0 {
                    r.seek(t_off as u64);
                    read_uniform_vec(&mut r, c.trans_format, t_keys, num_frames, has_time)?
                } else {
                    (Vec::new(), Vec::new())
                };
                let (rot, r_frames) = if r_keys > 0 && r_off >= 0 {
                    r.seek(r_off as u64);
                    read_uniform_quat(&mut r, c.rot_format, r_keys, num_frames, has_time)?
                } else {
                    (Vec::new(), Vec::new())
                };
                (trans, t_frames, rot, r_frames)
            };

        if let Some(track) = assemble_bone_track(
            target_bone,
            trans,
            trans_frames,
            rot,
            rot_frames,
            num_frames,
            rate,
        ) {
            seen_bones[target_bone] = true;
            seq.tracks.push(track);
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_raw_tracks(
    raw: &[RawTrack],
    track_to_skeleton: &[i32],
    num_frames: i32,
    rate: f32,
    source_skeleton: Option<&IrSkeleton>,
    target_lookup: &HashMap<String, usize>,
    target_bone_count: usize,
    seq: &mut IrAnimSequence,
) {
    let mut seen_bones = vec![false; target_bone_count];
    for (track_idx, rt) in raw.iter().enumerate() {
        let skel_bone = track_to_skeleton
            .get(track_idx)
            .copied()
            .unwrap_or(track_idx as i32);
        let Some(target_bone) =
            resolve_target_bone(skel_bone, source_skeleton, target_lookup, target_bone_count)
        else {
            continue;
        };
        if seen_bones[target_bone] {
            continue;
        }
        if let Some(track) = assemble_bone_track(
            target_bone,
            rt.pos.clone(),
            Vec::new(),
            rt.rot.clone(),
            Vec::new(),
            num_frames,
            rate,
        ) {
            seen_bones[target_bone] = true;
            seq.tracks.push(track);
        }
    }
}

fn read_uniform_vec(
    r: &mut BinaryReader,
    fmt: Acf,
    keys: i32,
    num_frames: i32,
    has_time: bool,
) -> Result<(Vec<[f32; 3]>, Vec<f32>)> {
    let n = count_keys(r, keys)?;
    let fmt = if n == 1 { Acf::None } else { fmt };
    let mins_ranges = if fmt == Acf::IntervalFixed32NoW {
        Some(read_mins_ranges(r)?)
    } else {
        None
    };
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let v = match fmt {
            Acf::None | Acf::Float96NoW => [r.read_f32()?, r.read_f32()?, r.read_f32()?],
            Acf::Fixed48NoW => {
                const SCALE: f32 = 128.0 / 32767.0;
                [
                    (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
                    (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
                    (r.read_u16()? as i32 as f32 - 32767.0) * SCALE,
                ]
            }
            Acf::IntervalFixed32NoW => {
                let (mins, ranges) = mins_ranges.unwrap();
                decode_vec_interval32(r.read_u32()?, mins, ranges)
            }
            Acf::Identity => [0.0, 0.0, 0.0],
            other => {
                return Err(ParseError::Unsupported(format!(
                    "unsupported translation compression format {other:?}"
                )));
            }
        };
        out.push(v);
    }
    align4(r)?;
    let times = if has_time {
        read_time_array(r, n, num_frames)?
    } else {
        Vec::new()
    };
    Ok((out, times))
}

fn read_uniform_quat(
    r: &mut BinaryReader,
    fmt: Acf,
    keys: i32,
    num_frames: i32,
    has_time: bool,
) -> Result<(Vec<[f32; 4]>, Vec<f32>)> {
    let n = count_keys(r, keys)?;
    let fmt = if n == 1 { Acf::Float96NoW } else { fmt };
    let mins_ranges = if n > 1 && fmt == Acf::IntervalFixed32NoW {
        Some(read_mins_ranges(r)?)
    } else {
        None
    };
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let q = match fmt {
            Acf::None => [r.read_f32()?, r.read_f32()?, r.read_f32()?, r.read_f32()?],
            Acf::Float96NoW => {
                let (x, y, z) = (r.read_f32()?, r.read_f32()?, r.read_f32()?);
                [x, y, z, restore_w(x, y, z)]
            }
            Acf::Fixed48NoW => decode_quat_fixed48(r.read_u16()?, r.read_u16()?, r.read_u16()?),
            Acf::Fixed32NoW => decode_quat_fixed32(r.read_u32()?),
            Acf::IntervalFixed32NoW => {
                let (mins, ranges) = mins_ranges.unwrap();
                decode_quat_interval32(r.read_u32()?, mins, ranges)
            }
            Acf::Float32NoW => decode_quat_float32(r.read_u32()?),
            Acf::Identity => [0.0, 0.0, 0.0, 1.0],
        };
        out.push(q);
    }
    if has_time {
        align4(r)?;
        let times = read_time_array(r, n, num_frames)?;
        Ok((out, times))
    } else {
        Ok((out, Vec::new()))
    }
}

fn read_per_track_vec(r: &mut BinaryReader, num_frames: i32) -> Result<(Vec<[f32; 3]>, Vec<f32>)> {
    let pos = r.position();
    let packed = r.read_u32()?;
    let fmt = Acf::from_u8((packed >> 28) as u8, pos)?;
    let raw_mask = ((packed >> 24) & 0xF) as u8;
    let has_time = (raw_mask & 8) != 0;
    let mask = if raw_mask & 7 == 0 { 7 } else { raw_mask & 7 };
    let num_keys = (packed & 0xFF_FFFF) as usize;
    if num_keys > MAX_KEYS_PER_TRACK {
        return Err(ParseError::InvalidData {
            offset: pos,
            message: format!("implausible per-track vector key count {num_keys}"),
        });
    }

    let (mins, ranges) = if fmt == Acf::IntervalFixed32NoW {
        read_masked_mins_ranges(r, mask)?
    } else {
        ([0.0; 3], [0.0; 3])
    };

    let mut out = Vec::with_capacity(num_keys);
    for _ in 0..num_keys {
        let v = match fmt {
            Acf::None | Acf::Float96NoW => {
                if (mask & 7) != 0 {
                    let x = if mask & 1 != 0 { r.read_f32()? } else { 0.0 };
                    let y = if mask & 2 != 0 { r.read_f32()? } else { 0.0 };
                    let z = if mask & 4 != 0 { r.read_f32()? } else { 0.0 };
                    [x, y, z]
                } else {
                    [r.read_f32()?, r.read_f32()?, r.read_f32()?]
                }
            }
            Acf::IntervalFixed32NoW => decode_vec_interval32(r.read_u32()?, mins, ranges),
            Acf::Fixed48NoW => {
                let x = if mask & 1 != 0 {
                    decode_fixed48_per_track(r.read_u16()?)
                } else {
                    0.0
                };
                let y = if mask & 2 != 0 {
                    decode_fixed48_per_track(r.read_u16()?)
                } else {
                    0.0
                };
                let z = if mask & 4 != 0 {
                    decode_fixed48_per_track(r.read_u16()?)
                } else {
                    0.0
                };
                [x, y, z]
            }
            Acf::Identity => [0.0, 0.0, 0.0],
            other => {
                return Err(ParseError::Unsupported(format!(
                    "unsupported per-track vector compression {other:?}"
                )));
            }
        };
        out.push(v);
    }
    align4(r)?;
    let times = if has_time {
        read_time_array(r, num_keys, num_frames)?
    } else {
        Vec::new()
    };
    Ok((out, times))
}

fn read_per_track_quat(r: &mut BinaryReader, num_frames: i32) -> Result<(Vec<[f32; 4]>, Vec<f32>)> {
    let pos = r.position();
    let packed = r.read_u32()?;
    let fmt = Acf::from_u8((packed >> 28) as u8, pos)?;
    let raw_mask = ((packed >> 24) & 0xF) as u8;
    let has_time = (raw_mask & 8) != 0;
    let mask = if raw_mask & 7 == 0 { 7 } else { raw_mask & 7 };
    let num_keys = (packed & 0xFF_FFFF) as usize;
    if num_keys > MAX_KEYS_PER_TRACK {
        return Err(ParseError::InvalidData {
            offset: pos,
            message: format!("implausible per-track quat key count {num_keys}"),
        });
    }

    let (mins, ranges) = if fmt == Acf::IntervalFixed32NoW {
        read_masked_mins_ranges(r, mask)?
    } else {
        ([0.0; 3], [0.0; 3])
    };

    let mut out = Vec::with_capacity(num_keys);
    for _ in 0..num_keys {
        let q = match fmt {
            Acf::None | Acf::Float96NoW => {
                let (x, y, z) = (r.read_f32()?, r.read_f32()?, r.read_f32()?);
                [x, y, z, restore_w(x, y, z)]
            }
            Acf::Fixed48NoW => {
                let x = if mask & 1 != 0 { r.read_u16()? } else { 32767 };
                let y = if mask & 2 != 0 { r.read_u16()? } else { 32767 };
                let z = if mask & 4 != 0 { r.read_u16()? } else { 32767 };
                decode_quat_fixed48(x, y, z)
            }
            Acf::Fixed32NoW => decode_quat_fixed32(r.read_u32()?),
            Acf::IntervalFixed32NoW => decode_quat_interval32(r.read_u32()?, mins, ranges),
            Acf::Float32NoW => decode_quat_float32(r.read_u32()?),
            Acf::Identity => [0.0, 0.0, 0.0, 1.0],
        };
        out.push(q);
    }
    align4(r)?;
    let times = if has_time {
        read_time_array(r, num_keys, num_frames)?
    } else {
        Vec::new()
    };
    Ok((out, times))
}

fn count_keys(r: &BinaryReader, keys: i32) -> Result<usize> {
    if keys < 0 || keys as usize > MAX_KEYS_PER_TRACK {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible animation key count {keys}"),
        });
    }
    Ok(keys as usize)
}

fn read_mins_ranges(r: &mut BinaryReader) -> Result<([f32; 3], [f32; 3])> {
    let mins = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
    let ranges = [r.read_f32()?, r.read_f32()?, r.read_f32()?];
    Ok((mins, ranges))
}

fn read_masked_mins_ranges(r: &mut BinaryReader, mask: u8) -> Result<([f32; 3], [f32; 3])> {
    let mut mins = [0.0f32; 3];
    let mut ranges = [0.0f32; 3];
    if mask & 1 != 0 {
        mins[0] = r.read_f32()?;
        ranges[0] = r.read_f32()?;
    }
    if mask & 2 != 0 {
        mins[1] = r.read_f32()?;
        ranges[1] = r.read_f32()?;
    }
    if mask & 4 != 0 {
        mins[2] = r.read_f32()?;
        ranges[2] = r.read_f32()?;
    }
    Ok((mins, ranges))
}

fn align4(r: &mut BinaryReader) -> Result<()> {
    let pos = r.position();
    let aligned = (pos + 3) & !3;
    if aligned > pos {
        r.skip((aligned - pos) as usize)?;
    }
    Ok(())
}

fn read_time_array(r: &mut BinaryReader, num_keys: usize, num_frames: i32) -> Result<Vec<f32>> {
    let mut out = Vec::with_capacity(num_keys);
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

#[inline]
fn restore_w(x: f32, y: f32, z: f32) -> f32 {
    let w_sq = 1.0 - (x * x + y * y + z * z);
    if w_sq > 0.0 {
        w_sq.sqrt()
    } else {
        0.0
    }
}

#[inline]
fn decode_fixed48_per_track(v: u16) -> f32 {
    // Log2 = 7: Offset = (1 << (15 - 7)) - 1 = 255, InvFactor = 1 / (255 >> 7) = 1.0.
    v as i32 as f32 - 255.0
}

#[inline]
fn decode_quat_fixed48(x: u16, y: u16, z: u16) -> [f32; 4] {
    let fx = (x as i32 - 32767) as f32 / 32767.0;
    let fy = (y as i32 - 32767) as f32 / 32767.0;
    let fz = (z as i32 - 32767) as f32 / 32767.0;
    [fx, fy, fz, restore_w(fx, fy, fz)]
}

#[inline]
/// `FQuatFixed32NoW`: C++ little-endian bitfields `unsigned Z:10, Y:11, X:11`.
fn decode_quat_fixed32(data: u32) -> [f32; 4] {
    let z = (data & 0x3FF) as f32 / 511.0 - 1.0;
    let y = ((data >> 10) & 0x7FF) as f32 / 1023.0 - 1.0;
    let x = ((data >> 21) & 0x7FF) as f32 / 1023.0 - 1.0;
    [x, y, z, restore_w(x, y, z)]
}

#[inline]
/// `FQuatIntervalFixed32NoW`: C++ little-endian bitfields `unsigned Z:10, Y:11, X:11`.
fn decode_quat_interval32(data: u32, mins: [f32; 3], ranges: [f32; 3]) -> [f32; 4] {
    let z = ((data & 0x3FF) as f32 / 511.0 - 1.0) * ranges[2] + mins[2];
    let y = (((data >> 10) & 0x7FF) as f32 / 1023.0 - 1.0) * ranges[1] + mins[1];
    let x = (((data >> 21) & 0x7FF) as f32 / 1023.0 - 1.0) * ranges[0] + mins[0];
    [x, y, z, restore_w(x, y, z)]
}

#[inline]
/// `FVectorIntervalFixed32`: C++ little-endian bitfields `unsigned X:10, Y:11, Z:11`.
fn decode_vec_interval32(data: u32, mins: [f32; 3], ranges: [f32; 3]) -> [f32; 3] {
    let x = ((data & 0x3FF) as f32 / 511.0 - 1.0) * ranges[0] + mins[0];
    let y = (((data >> 10) & 0x7FF) as f32 / 1023.0 - 1.0) * ranges[1] + mins[1];
    let z = (((data >> 21) & 0x7FF) as f32 / 1023.0 - 1.0) * ranges[2] + mins[2];
    [x, y, z]
}

#[inline]
fn decode_quat_float32(data: u32) -> [f32; 4] {
    let x = (data >> 21) as i32;
    let y = ((data >> 10) & 0x7FF) as i32;
    let z = (data & 0x3FF) as i32;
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

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if n > 0.0 && n.is_finite() {
        q.map(|c| c / n)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn keys_to_seconds(key_count: usize, frames: &[f32], num_frames: i32, rate: f32) -> Vec<f32> {
    let inv_rate = 1.0 / rate.max(0.001);
    if !frames.is_empty() && frames.len() == key_count {
        return frames.iter().map(|&f| f * inv_rate).collect();
    }
    if key_count <= 1 {
        return vec![0.0; key_count];
    }
    let last_frame = (num_frames - 1).max(1) as f32;
    let scale = if num_frames > 1 && key_count != num_frames as usize {
        last_frame / (key_count - 1) as f32
    } else {
        1.0
    };
    (0..key_count)
        .map(|k| k as f32 * scale * inv_rate)
        .collect()
}

fn sample_vec3(times: &[f32], values: &[[f32; 3]], t: f32) -> [f32; 3] {
    if values.len() == 1 || t <= times[0] {
        return values[0];
    }
    let last = values.len() - 1;
    if t >= times[last] {
        return values[last];
    }
    let idx = times.partition_point(|&x| x <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let span = times[i1] - times[i0];
    if span <= 1e-6 {
        return values[i0];
    }
    let alpha = ((t - times[i0]) / span).clamp(0.0, 1.0);
    let (a, b) = (values[i0], values[i1]);
    [
        a[0] + (b[0] - a[0]) * alpha,
        a[1] + (b[1] - a[1]) * alpha,
        a[2] + (b[2] - a[2]) * alpha,
    ]
}

fn sample_quat(times: &[f32], values: &[[f32; 4]], t: f32) -> [f32; 4] {
    if values.len() == 1 || t <= times[0] {
        return normalize_quat(values[0]);
    }
    let last = values.len() - 1;
    if t >= times[last] {
        return normalize_quat(values[last]);
    }
    let idx = times.partition_point(|&x| x <= t);
    let i0 = idx.saturating_sub(1);
    let i1 = idx.min(last);
    let span = times[i1] - times[i0];
    if span <= 1e-6 {
        return normalize_quat(values[i0]);
    }
    let alpha = ((t - times[i0]) / span).clamp(0.0, 1.0);
    let a = normalize_quat(values[i0]);
    let mut b = normalize_quat(values[i1]);
    let mut dot = a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3];
    if dot < 0.0 {
        b = [-b[0], -b[1], -b[2], -b[3]];
        dot = -dot;
    }
    if dot > 0.9995 {
        return normalize_quat([
            a[0] + (b[0] - a[0]) * alpha,
            a[1] + (b[1] - a[1]) * alpha,
            a[2] + (b[2] - a[2]) * alpha,
            a[3] + (b[3] - a[3]) * alpha,
        ]);
    }
    let theta = dot.clamp(-1.0, 1.0).acos();
    let sin_theta = theta.sin();
    let w0 = ((1.0 - alpha) * theta).sin() / sin_theta;
    let w1 = (alpha * theta).sin() / sin_theta;
    normalize_quat([
        a[0] * w0 + b[0] * w1,
        a[1] * w0 + b[1] * w1,
        a[2] * w0 + b[2] * w1,
        a[3] * w0 + b[3] * w1,
    ])
}

/// Assembles one `IrBoneTrack` enforcing a unified sorted time array for both
/// translation and rotation, applying IR's child-bone conjugation convention.
fn assemble_bone_track(
    bone: usize,
    translations: Vec<[f32; 3]>,
    trans_frames: Vec<f32>,
    rotations: Vec<[f32; 4]>,
    rot_frames: Vec<f32>,
    num_frames: i32,
    rate: f32,
) -> Option<IrBoneTrack> {
    if translations.is_empty() && rotations.is_empty() {
        return None;
    }

    let conj = |q: [f32; 4]| {
        let q = normalize_quat(q);
        if bone == 0 {
            q
        } else {
            [-q[0], -q[1], -q[2], q[3]]
        }
    };

    let t_secs = keys_to_seconds(translations.len(), &trans_frames, num_frames, rate);
    let r_secs = keys_to_seconds(rotations.len(), &rot_frames, num_frames, rate);

    let (mut times, mut out_pos, mut out_rot) =
        match (translations.is_empty(), rotations.is_empty()) {
            (true, false) => (
                r_secs,
                Vec::new(),
                rotations.into_iter().map(conj).collect(),
            ),
            (false, true) => (t_secs, translations, Vec::new()),
            (false, false) => {
                if t_secs.len() == r_secs.len()
                    && t_secs
                        .iter()
                        .zip(&r_secs)
                        .all(|(a, b)| (a - b).abs() <= 1e-5)
                {
                    (
                        r_secs,
                        translations,
                        rotations.into_iter().map(conj).collect(),
                    )
                } else if translations.len() == 1 {
                    let p = vec![translations[0]; r_secs.len()];
                    (r_secs, p, rotations.into_iter().map(conj).collect())
                } else if rotations.len() == 1 {
                    let q = vec![conj(rotations[0]); t_secs.len()];
                    (t_secs, translations, q)
                } else {
                    let mut merged = Vec::with_capacity(t_secs.len() + r_secs.len());
                    merged.extend_from_slice(&t_secs);
                    merged.extend_from_slice(&r_secs);
                    merged.sort_by(|a, b| a.total_cmp(b));
                    merged.dedup_by(|a, b| (*a - *b).abs() <= 1e-5);
                    let out_pos = merged
                        .iter()
                        .map(|&t| sample_vec3(&t_secs, &translations, t))
                        .collect();
                    let out_rot = merged
                        .iter()
                        .map(|&t| conj(sample_quat(&r_secs, &rotations, t)))
                        .collect();
                    (merged, out_pos, out_rot)
                }
            }
            (true, true) => return None,
        };

    // glTF keyframe inputs must be strictly increasing.
    if times.len() > 1 {
        let mut keep = Vec::with_capacity(times.len());
        let mut prev = f32::NEG_INFINITY;
        for (i, &t) in times.iter().enumerate() {
            if i == 0 || t - prev > 1e-6 {
                keep.push(i);
                prev = t;
            }
        }
        if keep.len() < times.len() {
            times = keep.iter().map(|&i| times[i]).collect();
            if !out_pos.is_empty() {
                out_pos = keep.iter().map(|&i| out_pos[i]).collect();
            }
            if !out_rot.is_empty() {
                out_rot = keep.iter().map(|&i| out_rot[i]).collect();
            }
        }
    }

    if times.is_empty() {
        return None;
    }

    Some(IrBoneTrack {
        bone,
        times,
        rotations: out_rot,
        translations: out_pos,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::IrBone;
    use crate::package::{
        EngineGeneration, ImportEntry, NameTableEntry, PackageHeader, PACKAGE_FILE_TAG,
    };

    fn test_skeleton(names: &[&str]) -> IrSkeleton {
        let mut s = IrSkeleton::new();
        for (i, &n) in names.iter().enumerate() {
            s.add_bone(IrBone::new(n, if i == 0 { -1 } else { 0 }));
        }
        s
    }

    fn dummy_anim_pkg(names: &[&str], file_ver: i32) -> Package {
        let entries = names
            .iter()
            .map(|&s| NameTableEntry {
                name: s.into(),
                ..Default::default()
            })
            .collect();
        Package {
            header: PackageHeader {
                tag: PACKAGE_FILE_TAG,
                generation: EngineGeneration::Ue4,
                version: file_ver,
                licensee_version: 0,
                legacy_file_version: -7,
                file_version_ue4: file_ver,
                file_version_ue5: 0,
                total_header_size: 0,
                custom_versions: Vec::new(),
                folder_name: String::new(),
                package_flags: 0,
                name_count: names.len() as i32,
                name_offset: 0,
                export_count: 1,
                export_offset: 0,
                import_count: 2,
                import_offset: 0,
                depends_offset: None,
                guid: None,
                generations: Vec::new(),
                engine_version: None,
                cooker_version: None,
                compression_flags: None,
                compressed_chunks: Vec::new(),
                bulk_data_start_offset: 0,
                unversioned: false,
                soft_object_path_count: 0,
            },
            names: entries,
            imports: vec![
                ImportEntry {
                    class_package: "CoreUObject".into(),
                    class_name: "Package".into(),
                    outer: ObjectRef::Null,
                    object_name: "/Script/Engine".into(),
                },
                ImportEntry {
                    class_package: "CoreUObject".into(),
                    class_name: "Class".into(),
                    outer: ObjectRef::Import(0),
                    object_name: "AnimSequence".into(),
                },
            ],
            exports: vec![ExportEntry {
                class: ObjectRef::Import(1),
                super_field: ObjectRef::Null,
                archetype: ObjectRef::Null,
                outer: ObjectRef::Null,
                object_name: "TestAnim".into(),
                flags: 0,
                serial_size: 0,
                serial_offset: 0,
            }],
            reverse_bytes: false,
            source_dir: None,
        }
    }

    fn write_fname(buf: &mut Vec<u8>, idx: i32) {
        buf.extend_from_slice(&idx.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
    }

    fn write_int_prop(buf: &mut Vec<u8>, name_idx: i32, type_idx: i32, val: i32) {
        write_fname(buf, name_idx);
        write_fname(buf, type_idx);
        buf.extend_from_slice(&4i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.push(0); // property guid flag = 0 (UE4.12+)
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn write_float_prop(buf: &mut Vec<u8>, name_idx: i32, type_idx: i32, val: f32) {
        write_fname(buf, name_idx);
        write_fname(buf, type_idx);
        buf.extend_from_slice(&4i32.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes());
        buf.push(0);
        buf.extend_from_slice(&val.to_le_bytes());
    }

    fn write_fstring(buf: &mut Vec<u8>, s: &str) {
        if s.is_empty() {
            buf.extend_from_slice(&0i32.to_le_bytes());
            return;
        }
        buf.extend_from_slice(&((s.len() + 1) as i32).to_le_bytes());
        buf.extend_from_slice(s.as_bytes());
        buf.push(0);
    }

    fn write_i32_array(buf: &mut Vec<u8>, items: &[i32]) {
        buf.extend_from_slice(&(items.len() as i32).to_le_bytes());
        for &v in items {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }

    fn pad4(buf: &mut Vec<u8>) {
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
    }

    fn pack_per_track_info(fmt: Acf, mask: u8, num_keys: u32, has_time: bool) -> u32 {
        let m = mask | if has_time { 8 } else { 0 };
        ((fmt as u32) << 28) | ((m as u32) << 24) | (num_keys & 0xFF_FFFF)
    }

    #[test]
    fn decodes_constant_key_lerp_v1_with_skeleton_remap() {
        // Target mesh skeleton has bones ["Root", "Arm", "Barrel"],
        // source USkeleton has ["Root", "Barrel", "Arm"] (swapped order!).
        let target = test_skeleton(&["Root", "Arm", "Barrel"]);
        let source = test_skeleton(&["Root", "Barrel", "Arm"]);

        let pkg = dummy_anim_pkg(
            &[
                "None",
                "SequenceLength",
                "FloatProperty",
                "NumFrames",
                "IntProperty",
            ],
            513, // UE4.17 (reads CompressedRawDataSize)
        );
        let mut data = Vec::new();
        write_float_prop(&mut data, 1, 2, 1.0); // SequenceLength = 1.0s
        write_int_prop(&mut data, 3, 4, 2); // NumFrames = 2
        write_fname(&mut data, 0); // None
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid absent
        data.extend_from_slice(&[0u8; 16]); // UAnimationAsset::SkeletonGuid
        data.extend_from_slice(&[1u8, 0u8]); // FStripDataFlags: editor stripped
        data.extend_from_slice(&1i32.to_le_bytes()); // bSerializeCompressedData = true

        // Format header: ConstantKeyLerp (0), Trans=Float96NoW (1), Rot=Fixed48NoW (2), Scale=Identity (6)
        data.extend_from_slice(&[0u8, 1u8, 2u8, 6u8]);

        // Build byte stream for 1 track (source bone 2 = "Arm" -> target bone 1)
        let mut stream = Vec::new();
        let trans_off = stream.len() as i32;
        for v in [[1.0f32, 2.0, 3.0], [4.0, 5.0, 6.0]] {
            for f in v {
                stream.extend_from_slice(&f.to_le_bytes());
            }
        }
        pad4(&mut stream);
        let rot_off = stream.len() as i32;
        // Two Fixed48NoW quats: (0,0,0,1) -> 32767, and (0.5, 0, 0, ...) -> 49150
        for &u in &[32767u16, 32767, 32767, 49150, 32767, 32767] {
            stream.extend_from_slice(&u.to_le_bytes());
        }
        pad4(&mut stream);

        write_i32_array(&mut data, &[trans_off, 2, rot_off, 2]); // TrackOffsets
        write_i32_array(&mut data, &[]); // ScaleOffsets
        data.extend_from_slice(&0i32.to_le_bytes()); // StripSize
        write_i32_array(&mut data, &[2]); // TrackToSkeletonMap: track 0 -> source bone 2 ("Arm")
        write_fname(&mut data, 0); // CompressedCurveData (empty RawCurveTracks props)
        data.extend_from_slice(&(stream.len() as i32).to_le_bytes()); // CompressedRawDataSize (>= 4.17)
        data.extend_from_slice(&(stream.len() as i32).to_le_bytes());
        data.extend_from_slice(&stream);
        data.extend_from_slice(&0i32.to_le_bytes()); // bUseRawDataOnly = false

        let seq = read_anim_sequence(&pkg, &pkg.exports[0], &data, &target, Some(&source)).unwrap();
        assert_eq!(seq.tracks.len(), 1);
        let tr = &seq.tracks[0];
        assert_eq!(tr.bone, 1); // remapped from source 2 ("Arm") -> target 1 ("Arm")
        assert_eq!(tr.translations, vec![[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]]);
        assert!((tr.times[0] - 0.0).abs() < 1e-5);
        assert!((tr.times[1] - 1.0).abs() < 1e-5);
        // Child bone (bone > 0) rotations are conjugated in IR
        assert!((tr.rotations[1][0] + 0.5).abs() < 1e-3);
        assert!(tr.rotations[1][3] > 0.8);
    }

    #[test]
    fn decodes_per_track_with_pre423_byte_swap_fix() {
        let target = test_skeleton(&["Root"]);
        let pkg = dummy_anim_pkg(
            &[
                "None",
                "SequenceLength",
                "FloatProperty",
                "NumFrames",
                "IntProperty",
            ],
            510, // UE4.15 (< 4.17 & < 4.23, triggers TransferPerTrackData)
        );
        let mut data = Vec::new();
        write_float_prop(&mut data, 1, 2, 1.0);
        write_int_prop(&mut data, 3, 4, 3);
        write_fname(&mut data, 0);
        data.extend_from_slice(&0i32.to_le_bytes());
        data.extend_from_slice(&[0u8; 16]); // UAnimationAsset::SkeletonGuid
        data.extend_from_slice(&[1u8, 0u8]);
        data.extend_from_slice(&1i32.to_le_bytes());
        data.extend_from_slice(&[2u8, 6u8, 6u8, 6u8]); // PerTrackCompression

        // Construct canonical dst segments first, then emit src bytes in (trans, rot, scale) order
        // while offsets point to (scale, trans, rot) — reproducing Epic's pre-4.23 bug!
        let mut scale_seg = Vec::new();
        scale_seg.extend_from_slice(&pack_per_track_info(Acf::Identity, 0, 1, false).to_le_bytes());
        pad4(&mut scale_seg);

        let mut trans_seg = Vec::new();
        // Trans: Float96NoW, X component only (mask=1), 2 keys + u8 time keys [0, 2]
        trans_seg
            .extend_from_slice(&pack_per_track_info(Acf::Float96NoW, 1, 2, true).to_le_bytes());
        trans_seg.extend_from_slice(&5.0f32.to_le_bytes());
        trans_seg.extend_from_slice(&15.0f32.to_le_bytes());
        pad4(&mut trans_seg);
        trans_seg.extend_from_slice(&[0u8, 2u8, 0u8, 0u8]); // padded TimeTrack

        let mut rot_seg = Vec::new();
        // Rot: Fixed32NoW, 1 key (or Fixed48NoW mask=4 -> Z component only)
        rot_seg.extend_from_slice(&pack_per_track_info(Acf::Fixed48NoW, 4, 1, false).to_le_bytes());
        rot_seg.extend_from_slice(&49150u16.to_le_bytes()); // z ~ +0.5
        pad4(&mut rot_seg);

        let scale_off = 0i32;
        let trans_off = scale_seg.len() as i32;
        let rot_off = (scale_seg.len() + trans_seg.len()) as i32;

        // Wire stream has Epic's swapped order: (trans, rot, scale)!
        let mut wire_stream = Vec::new();
        wire_stream.extend_from_slice(&trans_seg);
        wire_stream.extend_from_slice(&rot_seg);
        wire_stream.extend_from_slice(&scale_seg);

        write_i32_array(&mut data, &[trans_off, rot_off]);
        write_i32_array(&mut data, &[scale_off]);
        data.extend_from_slice(&1i32.to_le_bytes()); // StripSize = 1
        write_i32_array(&mut data, &[0]); // Bone 0 (Root)
        write_fname(&mut data, 0); // empty RawCurveTracks
        data.extend_from_slice(&(wire_stream.len() as i32).to_le_bytes());
        data.extend_from_slice(&wire_stream);
        data.extend_from_slice(&0i32.to_le_bytes()); // bUseRawDataOnly

        let seq = read_anim_sequence(&pkg, &pkg.exports[0], &data, &target, None).unwrap();
        assert_eq!(seq.tracks.len(), 1);
        let tr = &seq.tracks[0];
        assert_eq!(tr.translations, vec![[5.0, 0.0, 0.0], [15.0, 0.0, 0.0]]);
        assert_eq!(tr.rotations.len(), 2); // constant rotation repeated to match 2 pos times
                                           // Root bone (bone == 0) keeps unconjugated +Z
        assert!((tr.rotations[0][2] - 0.5).abs() < 1e-3);
        assert!((tr.times[0] - 0.0).abs() < 1e-5);
        assert!((tr.times[1] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn decodes_v3_426_view_and_rejects_acl() {
        let target = test_skeleton(&["Root"]);
        let pkg = dummy_anim_pkg(
            &[
                "None",
                "SequenceLength",
                "FloatProperty",
                "NumFrames",
                "IntProperty",
            ],
            522, // UE4.26
        );

        let mut serialized = Vec::new();
        // TrackOffsets: [trans_off=0, trans_keys=1, rot_off=12, rot_keys=1]
        let mut bytestream = Vec::new();
        for f in [1.0f32, 2.0, 3.0] {
            bytestream.extend_from_slice(&f.to_le_bytes());
        }
        for f in [0.0f32, 0.0, 0.0] {
            bytestream.extend_from_slice(&f.to_le_bytes());
        }
        let track_offsets = [0i32, 1, 12, 1];
        for &v in &track_offsets {
            serialized.extend_from_slice(&v.to_le_bytes());
        }
        serialized.extend_from_slice(&bytestream);

        let make_v3 = |codec: &str| {
            let mut data = Vec::new();
            write_float_prop(&mut data, 1, 2, 1.0);
            write_int_prop(&mut data, 3, 4, 1);
            write_fname(&mut data, 0);
            data.extend_from_slice(&0i32.to_le_bytes());
            data.extend_from_slice(&[0u8; 16]); // UAnimationAsset::SkeletonGuid
            data.extend_from_slice(&[1u8, 0u8]);
            data.extend_from_slice(&1i32.to_le_bytes()); // bSerializeCompressedData
            data.extend_from_slice(&24i32.to_le_bytes()); // CompressedRawDataSize
            write_i32_array(&mut data, &[0]); // TrackToSkeletonMap
            data.extend_from_slice(&0i32.to_le_bytes()); // CurveNames
            data.extend_from_slice(&(serialized.len() as i32).to_le_bytes());
            data.extend_from_slice(&0i32.to_le_bytes()); // bUseBulkDataForLoad = false
            data.extend_from_slice(&serialized);
            write_fstring(&mut data, codec);
            write_fstring(&mut data, "");
            data.extend_from_slice(&0i32.to_le_bytes()); // CompressedCurveByteStream
            data.extend_from_slice(&1i32.to_le_bytes()); // CompressedNumFrames
            data.extend_from_slice(&[0u8, 1u8, 1u8, 6u8]);
            data.extend_from_slice(&(bytestream.len() as i32).to_le_bytes());
            data.extend_from_slice(&(track_offsets.len() as i32).to_le_bytes());
            data.extend_from_slice(&0i32.to_le_bytes());
            data.extend_from_slice(&0i32.to_le_bytes());
            data.extend_from_slice(&0i32.to_le_bytes());
            data
        };

        let ok_data = make_v3("UE4DefaultBoneCodec");
        let seq = read_anim_sequence(&pkg, &pkg.exports[0], &ok_data, &target, None).unwrap();
        assert_eq!(seq.tracks.len(), 1);
        assert_eq!(seq.tracks[0].translations, vec![[1.0, 2.0, 3.0]]);

        let acl_data = make_v3("ACLAnimCompress");
        let err = read_anim_sequence(&pkg, &pkg.exports[0], &acl_data, &target, None).unwrap_err();
        assert!(matches!(err, ParseError::Unsupported(_)));
    }

    #[test]
    fn merges_variable_time_grids_without_panicking_on_truncation() {
        let target = test_skeleton(&["Root", "Bone"]);
        let tr = assemble_bone_track(
            1,
            vec![[0.0, 0.0, 0.0], [10.0, 0.0, 0.0]],
            vec![0.0, 2.0],
            vec![[0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.70710677, 0.70710677]],
            vec![0.0, 1.0],
            3,
            3.0,
        )
        .unwrap();
        assert_eq!(tr.times.len(), 3);
        assert_eq!(tr.translations.len(), 3);
        assert_eq!(tr.rotations.len(), 3);
        // At t = 1/3 (frame 1), midpoint between frame 0 (0) and frame 2 (10) is 5.0
        assert!((tr.translations[1][0] - 5.0).abs() < 1e-4);

        // Truncated streams must return Err, never panic.
        let pkg = dummy_anim_pkg(&["None"], 513);
        let sample = vec![0u8; 40];
        for len in 0..sample.len() {
            let _ = read_anim_sequence(&pkg, &pkg.exports[0], &sample[..len], &target, None);
        }
    }

    #[test]
    fn decodes_v2_variable_key_lerp_interval_and_fixed32_codecs() {
        let target = test_skeleton(&["Root", "Spine"]);
        let pkg = dummy_anim_pkg(
            &[
                "None",
                "SequenceLength",
                "FloatProperty",
                "NumFrames",
                "IntProperty",
            ],
            517, // UE4.23 (v2 SerializeCompressedData2)
        );

        let mut bytestream = Vec::new();
        // Trans: 2 keys of ACF_IntervalFixed32NoW + u8 time tracks [0, 3]
        let t_off = bytestream.len() as i32;
        for f in [10.0f32, 20.0, 30.0, 2.0, 4.0, 6.0] {
            bytestream.extend_from_slice(&f.to_le_bytes()); // mins + ranges
        }
        // key 0: midpoints (x=511, y=1023, z=1023) -> mins
        let k0 = 511u32 | (1023u32 << 10) | (1023u32 << 21);
        // key 1: (x=1022 -> +1, y=1023 -> 0, z=1023 -> 0) -> (mins.x + ranges.x, mins.y, mins.z)
        let k1 = 1022u32 | (1023u32 << 10) | (1023u32 << 21);
        bytestream.extend_from_slice(&k0.to_le_bytes());
        bytestream.extend_from_slice(&k1.to_le_bytes());
        pad4(&mut bytestream);
        bytestream.extend_from_slice(&[0u8, 3u8, 0u8, 0u8]); // u8 frame times

        // Rot: 2 keys of ACF_Fixed32NoW (Z:10, Y:11, X:11) + u8 time tracks [0, 3]
        let r_off = bytestream.len() as i32;
        let q_id = 511u32 | (1023u32 << 10) | (1023u32 << 21); // (0,0,0,1)
        let q_x = 511u32 | (1023u32 << 10) | (1535u32 << 21); // X ~ +0.5
        bytestream.extend_from_slice(&q_id.to_le_bytes());
        bytestream.extend_from_slice(&q_x.to_le_bytes());
        pad4(&mut bytestream);
        bytestream.extend_from_slice(&[0u8, 3u8, 0u8, 0u8]);

        let track_offsets = [t_off, 2, r_off, 2];
        let mut serialized = Vec::new();
        for &v in &track_offsets {
            serialized.extend_from_slice(&v.to_le_bytes());
        }
        serialized.extend_from_slice(&bytestream);

        let mut data = Vec::new();
        write_float_prop(&mut data, 1, 2, 1.0);
        write_int_prop(&mut data, 3, 4, 4);
        write_fname(&mut data, 0);
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid
        data.extend_from_slice(&[0u8; 16]); // UAnimationAsset::SkeletonGuid
        data.extend_from_slice(&[1u8, 0u8]); // FStripDataFlags
        data.extend_from_slice(&1i32.to_le_bytes()); // bSerializeCompressedData
        data.extend_from_slice(&64i32.to_le_bytes()); // CompressedRawDataSize
        write_i32_array(&mut data, &[1]); // TrackToSkeletonMap -> bone 1 ("Spine")
        data.extend_from_slice(&0i32.to_le_bytes()); // CurveNames
        data.extend_from_slice(&[1u8, 3u8, 4u8, 6u8]); // VariableKeyLerp, IntervalFixed32, Fixed32, Identity
        data.extend_from_slice(&4i32.to_le_bytes()); // CompressedNumFrames
        data.extend_from_slice(&(track_offsets.len() as i32).to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes());
        data.extend_from_slice(&(bytestream.len() as i32).to_le_bytes());
        data.extend_from_slice(&(serialized.len() as i32).to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes()); // bUseBulkDataForLoad
        data.extend_from_slice(&serialized);
        write_fstring(&mut data, "");
        data.extend_from_slice(&0i32.to_le_bytes());
        data.extend_from_slice(&0i32.to_le_bytes()); // bUseRawDataOnly

        let seq = read_anim_sequence(&pkg, &pkg.exports[0], &data, &target, None).unwrap();
        assert_eq!(seq.tracks.len(), 1);
        let tr = &seq.tracks[0];
        assert_eq!(tr.bone, 1);
        assert!((tr.translations[0][0] - 10.0).abs() < 1e-3);
        assert!((tr.translations[1][0] - 12.0).abs() < 1e-3);
        // Bone 1 (child): X ~ +0.5 becomes conjugated -0.5
        assert!((tr.rotations[1][0] + 0.5).abs() < 5e-3);
        // Also exercise decode_quat_float32 on non-zero bits
        let qf = decode_quat_float32(q_id);
        assert!(qf[3].is_finite());
    }

    #[test]
    fn decodes_raw_uncooked_tracks_and_fixed48_translation() {
        let target = test_skeleton(&["Root"]);
        let pkg = dummy_anim_pkg(
            &[
                "None",
                "SequenceLength",
                "FloatProperty",
                "NumFrames",
                "IntProperty",
            ],
            513, // UE4.17
        );

        let mut data = Vec::new();
        write_float_prop(&mut data, 1, 2, 1.0);
        write_int_prop(&mut data, 3, 4, 2);
        write_fname(&mut data, 0);
        data.extend_from_slice(&0i32.to_le_bytes()); // ObjectGuid
        data.extend_from_slice(&[0u8; 16]); // SkeletonGuid
        data.extend_from_slice(&[0u8, 0u8]); // FStripDataFlags: editor data PRESENT

        // RawAnimationData: 1 track (BulkSerialize PosKeys, RotKeys, ScaleKeys)
        data.extend_from_slice(&1i32.to_le_bytes());
        data.extend_from_slice(&12i32.to_le_bytes()); // PosKeys elem size
        data.extend_from_slice(&2i32.to_le_bytes()); // PosKeys count
        for f in [0.0f32, 0.0, 0.0, 10.0, 20.0, 30.0] {
            data.extend_from_slice(&f.to_le_bytes());
        }
        data.extend_from_slice(&16i32.to_le_bytes()); // RotKeys elem size
        data.extend_from_slice(&1i32.to_le_bytes()); // RotKeys count
        for f in [0.0f32, 0.0, 0.0, 1.0] {
            data.extend_from_slice(&f.to_le_bytes());
        }
        data.extend_from_slice(&12i32.to_le_bytes()); // ScaleKeys elem size
        data.extend_from_slice(&0i32.to_le_bytes()); // ScaleKeys count
        data.extend_from_slice(&0i32.to_le_bytes()); // SourceRawAnimationData (0 tracks)
        data.extend_from_slice(&0i32.to_le_bytes()); // bSerializeCompressedData = false

        let seq = read_anim_sequence(&pkg, &pkg.exports[0], &data, &target, None).unwrap();
        assert_eq!(seq.tracks.len(), 1);
        assert_eq!(
            seq.tracks[0].translations,
            vec![[0.0, 0.0, 0.0], [10.0, 20.0, 30.0]]
        );
        assert!((seq.tracks[0].times[1] - 1.0).abs() < 1e-5);

        // Verify both UEViewer-documented Fixed48NoW translation paths:
        // uniform FVectorFixed48 ((v-32767)*128/32767) and per-track DecodeFixed48_PerTrackComponent<7> (v-255).
        assert!((decode_fixed48_per_track(265) - 10.0).abs() < 1e-5);
        let mut br = BinaryReader::new(&[
            0xff, 0x7f, 0xff, 0x7f, 0xff, 0x7f, // key 0 = (0, 0, 0)
            0xff, 0x8f, 0xff, 0x7f, 0xff, 0x7f, // key 1 = (+4096 * 128/32767, 0, 0)
        ]);
        let (vecs, _) = read_uniform_vec(&mut br, Acf::Fixed48NoW, 2, 2, false).unwrap();
        assert_eq!(vecs.len(), 2);
        assert!(vecs[0][0].abs() < 1e-5);
        assert!((vecs[1][0] - (4096.0 * 128.0 / 32767.0)).abs() < 1e-3);

        // Zero element size with huge count must return InvalidData, never attempt OOM allocation.
        let mut zero_elem = BinaryReader::new(&[0, 0, 0, 0, 0xff, 0xff, 0xff, 0x3f]);
        assert!(matches!(
            read_bulk_vec3(&mut zero_elem),
            Err(ParseError::InvalidData { .. })
        ));
    }
}
