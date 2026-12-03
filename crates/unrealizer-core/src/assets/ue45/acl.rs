//! Pure-Rust inline ACL (`AnimBoneCompressionCodec_ACL` / `nfrechette::acl`
//! `compressed_tracks` with `track_type8::qvvf`) animation decompressor.
//!
//! Decodes inline `acl::compressed_tracks` streams (versions 7..=10 / ACL
//! 2.0–2.1) stored inside UE4.25+/UE5 `UAnimSequence` `CompressedByteStream`s:
//! default tracks, constant tracks (`quatf_full`, `quatf_drop_w_full`,
//! `quatf_drop_w_variable`, `vector3f_full`), single- and multi-segment
//! variable-bit-rate packed tracks (`bit_rate == 0` constant-in-segment and
//! `bit_rate` 1..=23/32 big-endian bitstream), clip-range & segment-range
//! unquantization, and positive-W quaternion reconstruction.
//!
//! Database-split (`has_database`) and stripped-keyframe ACL streams report a
//! clear [`ParseError::Unsupported`] rather than misreading frames.

use crate::error::{ParseError, Result};
use crate::ir::IrBoneTrack;

const ACL_TAG: u32 = 0xAC11_AC11;
const TRACK_TYPE_QVVF: u8 = 5;

const MAX_TRACKS: usize = 16_384;
const MAX_SAMPLES: usize = 1_000_000;
const MAX_SEGMENTS: usize = 65_536;
const MAX_TOTAL_ELEMENTS: usize = 2_000_000;

/// ACL 2.0 (`compressed_tracks_version16::v02_00_00 = 7`) bit-rate table.
const K_BIT_RATE_NUM_BITS_V0: [u8; 19] = [
    0, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 32,
];

/// ACL 2.1+ (`version >= 8`) bit-rate table.
const K_BIT_RATE_NUM_BITS: [u8; 25] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 32,
];

const ROT_FMT_QUATF_FULL: u8 = 0;
const ROT_FMT_QUATF_DROP_W_FULL: u8 = 2;
const ROT_FMT_QUATF_DROP_W_VARIABLE: u8 = 3;

const VEC_FMT_FULL: u8 = 0;
const VEC_FMT_VARIABLE: u8 = 1;

#[cfg_attr(not(test), allow(dead_code))]
const SUBTRACK_DEFAULT: u8 = 0;
const SUBTRACK_CONSTANT: u8 = 1;
const SUBTRACK_ANIMATED: u8 = 2;

/// Decompressed ACL animation clip mapped onto target skeleton bones.
#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAcl {
    pub num_frames: i32,
    pub rate: f32,
    pub tracks: Vec<IrBoneTrack>,
}

/// Decoded per-ACL-track vectors before skeleton remapping.
pub(crate) struct RawAclClip {
    pub num_samples: usize,
    pub sample_rate: f32,
    /// One entry per ACL track: `(translations, rotations)`.
    pub tracks: Vec<(Option<Vec<[f32; 3]>>, Option<Vec<[f32; 4]>>)>,
}

/// Decompress inline ACL `compressed_tracks` bytes and map them through
/// `track_to_skeleton` into [`IrBoneTrack`] entries bounded by `num_bones`.
pub fn decode_acl_tracks(
    bytes: &[u8],
    track_to_skeleton: &[i32],
    num_bones: usize,
) -> Result<DecodedAcl> {
    let clip = decode_raw_acl_clip(bytes)?;
    let rate = clip.sample_rate;
    let num_samples = clip.num_samples;
    let times: Vec<f32> = (0..num_samples).map(|f| f as f32 / rate).collect();

    let mut seen = vec![false; num_bones];
    let mut tracks = Vec::new();
    for (track_idx, (trans_opt, rot_opt)) in clip.tracks.into_iter().enumerate() {
        let skel_bone = track_to_skeleton
            .get(track_idx)
            .copied()
            .unwrap_or(track_idx as i32);
        let Ok(bone) = usize::try_from(skel_bone) else {
            continue;
        };
        if bone >= num_bones || seen[bone] {
            continue;
        }
        seen[bone] = true;
        tracks.push(IrBoneTrack {
            bone,
            times: times.clone(),
            rotations: rot_opt.unwrap_or_else(|| vec![[0.0, 0.0, 0.0, 1.0]; num_samples]),
            translations: trans_opt.unwrap_or_else(|| vec![[0.0, 0.0, 0.0]; num_samples]),
        });
    }

    Ok(DecodedAcl {
        num_frames: num_samples as i32,
        rate,
        tracks,
    })
}

/// Decompress inline ACL `compressed_tracks` bytes into raw per-track
/// translation and rotation arrays (before skeleton bone remapping).
pub(crate) fn decode_raw_acl_clip(bytes: &[u8]) -> Result<RawAclClip> {
    // UE wraps `acl::raw_buffer_header` (8B: size + hash) immediately before
    // `tracks_header`, or occasionally adds a 4-8B codec prefix.
    let th_off = [8usize, 0, 4, 12, 16]
        .into_iter()
        .find(|&off| {
            off.checked_add(24).is_some_and(|e| e <= bytes.len())
                && read_u32_le(bytes, off).ok() == Some(ACL_TAG)
        })
        .ok_or_else(|| {
            ParseError::Unsupported("not a recognized ACL compressed_tracks buffer".into())
        })?;

    let version = read_u16_le(bytes, th_off + 4)?;
    if !(7..=10).contains(&version) {
        return Err(ParseError::Unsupported(format!(
            "unsupported ACL compressed_tracks version {version} (expected 7..=10)"
        )));
    }
    let _algorithm_type = *bytes.get(th_off + 6).ok_or(eof(th_off + 6))?;
    let track_type = *bytes.get(th_off + 7).ok_or(eof(th_off + 7))?;
    if track_type != TRACK_TYPE_QVVF {
        return Err(ParseError::Unsupported(format!(
            "unsupported ACL track type {track_type} (expected qvvf = 5)"
        )));
    }

    let num_tracks = read_u32_le(bytes, th_off + 8)? as usize;
    let num_samples = read_u32_le(bytes, th_off + 12)? as usize;
    let sample_rate_raw = read_f32_le(bytes, th_off + 16)?;
    let sample_rate = if sample_rate_raw.is_finite() && sample_rate_raw > 0.0 {
        sample_rate_raw
    } else {
        30.0
    };
    let misc_packed = read_u32_le(bytes, th_off + 20)?;

    if num_tracks == 0 || num_tracks > MAX_TRACKS {
        return Err(ParseError::InvalidData {
            offset: (th_off + 8) as u64,
            message: format!("implausible ACL track count {num_tracks}"),
        });
    }
    if num_samples == 0 || num_samples > MAX_SAMPLES {
        return Err(ParseError::InvalidData {
            offset: (th_off + 12) as u64,
            message: format!("implausible ACL sample count {num_samples}"),
        });
    }
    if num_tracks.saturating_mul(num_samples) > MAX_TOTAL_ELEMENTS {
        return Err(ParseError::InvalidData {
            offset: (th_off + 8) as u64,
            message: format!("ACL track*sample grid ({num_tracks}*{num_samples}) exceeds limit"),
        });
    }

    let has_scale = (misc_packed & 1) != 0;
    let scale_format = ((misc_packed >> 2) & 1) as u8;
    let trans_format = ((misc_packed >> 3) & 1) as u8;
    let rot_format = ((misc_packed >> 4) & 0xF) as u8;
    let has_database = (misc_packed & (1 << 8)) != 0;
    let has_stripped_keyframes = (misc_packed & (1 << 10)) != 0;

    if has_database {
        return Err(ParseError::Unsupported(
            "ACL animations streamed from an AnimationDatabase are not supported".into(),
        ));
    }
    if has_stripped_keyframes {
        return Err(ParseError::Unsupported(
            "ACL animations with stripped keyframes are not supported".into(),
        ));
    }
    if !matches!(
        rot_format,
        ROT_FMT_QUATF_FULL | ROT_FMT_QUATF_DROP_W_FULL | ROT_FMT_QUATF_DROP_W_VARIABLE
    ) {
        return Err(ParseError::Unsupported(format!(
            "unsupported ACL rotation format {rot_format}"
        )));
    }
    if !matches!(trans_format, VEC_FMT_FULL | VEC_FMT_VARIABLE) {
        return Err(ParseError::Unsupported(format!(
            "unsupported ACL translation format {trans_format}"
        )));
    }
    if has_scale && !matches!(scale_format, VEC_FMT_FULL | VEC_FMT_VARIABLE) {
        return Err(ParseError::Unsupported(format!(
            "unsupported ACL scale format {scale_format}"
        )));
    }

    // transform_tracks_header starts immediately after tracks_header (24 bytes).
    let tth_off = th_off + 24;
    if tth_off + 52 > bytes.len() {
        return Err(eof(tth_off + 52));
    }

    let num_segments = read_u32_le(bytes, tth_off)? as usize;
    if num_segments == 0 || num_segments > MAX_SEGMENTS {
        return Err(ParseError::InvalidData {
            offset: tth_off as u64,
            message: format!("implausible ACL segment count {num_segments}"),
        });
    }
    let num_anim_var_sub_tracks = read_u32_le(bytes, tth_off + 4)? as usize;
    let num_anim_rot = read_u32_le(bytes, tth_off + 8)? as usize;
    let num_anim_trans = read_u32_le(bytes, tth_off + 12)? as usize;
    let num_anim_scale = read_u32_le(bytes, tth_off + 16)? as usize;
    let _num_const_rot = read_u32_le(bytes, tth_off + 20)? as usize;
    let _num_const_trans = read_u32_le(bytes, tth_off + 24)? as usize;
    let _num_const_scale = read_u32_le(bytes, tth_off + 28)? as usize;
    let _db_hdr_off = read_u32_le(bytes, tth_off + 32)? as usize;
    let seg_hdrs_rel = read_u32_le(bytes, tth_off + 36)? as usize;
    let sub_types_rel = read_u32_le(bytes, tth_off + 40)? as usize;
    let const_data_rel = read_u32_le(bytes, tth_off + 44)? as usize;
    let clip_range_rel = read_u32_le(bytes, tth_off + 48)? as usize;

    // 1. Decode packed_sub_track_types (MSB-first 2 bits per track, 16 per u32).
    let words_per_type = num_tracks.div_ceil(16);
    let num_type_groups = if has_scale { 3 } else { 2 };
    let total_type_words = words_per_type
        .checked_mul(num_type_groups)
        .ok_or_else(|| bad_data(tth_off + 40, "ACL sub-track word count overflow"))?;
    let sub_types_off = checked_add(tth_off, sub_types_rel, "sub_track_types")?;
    if sub_types_off + total_type_words * 4 > bytes.len() {
        return Err(eof(sub_types_off + total_type_words * 4));
    }

    let mut rot_types = Vec::with_capacity(num_tracks);
    let mut trans_types = Vec::with_capacity(num_tracks);
    let mut scale_types = Vec::with_capacity(if has_scale { num_tracks } else { 0 });
    for i in 0..num_tracks {
        rot_types.push(read_subtrack_type(bytes, sub_types_off, i)?);
        trans_types.push(read_subtrack_type(
            bytes,
            sub_types_off + words_per_type * 4,
            i,
        )?);
        if has_scale {
            scale_types.push(read_subtrack_type(
                bytes,
                sub_types_off + 2 * words_per_type * 4,
                i,
            )?);
        }
    }

    // 2. Decode constant_track_data (rotations then translations).
    let mut const_pos = checked_add(tth_off, const_data_rel, "constant_track_data")?;
    let mut const_rots = vec![[0.0f32, 0.0, 0.0, 1.0]; num_tracks];
    let mut const_trans = vec![[0.0f32; 3]; num_tracks];
    for (i, &ty) in rot_types.iter().enumerate() {
        if ty == SUBTRACK_CONSTANT {
            const_rots[i] = if rot_format == ROT_FMT_QUATF_FULL {
                let q = [
                    read_f32_le(bytes, const_pos)?,
                    read_f32_le(bytes, const_pos + 4)?,
                    read_f32_le(bytes, const_pos + 8)?,
                    read_f32_le(bytes, const_pos + 12)?,
                ];
                const_pos += 16;
                normalize_quat(q)
            } else {
                let q = quat_from_positive_w(
                    read_f32_le(bytes, const_pos)?,
                    read_f32_le(bytes, const_pos + 4)?,
                    read_f32_le(bytes, const_pos + 8)?,
                );
                const_pos += 12;
                q
            };
        }
    }
    for (i, &ty) in trans_types.iter().enumerate() {
        if ty == SUBTRACK_CONSTANT {
            const_trans[i] = [
                read_f32_le(bytes, const_pos)?,
                read_f32_le(bytes, const_pos + 4)?,
                read_f32_le(bytes, const_pos + 8)?,
            ];
            const_pos += 12;
        }
    }

    // Validate sub-track counts BEFORE reserving/allocating clip_range or sample buffers.
    let anim_rot_tracks: Vec<usize> = rot_types
        .iter()
        .enumerate()
        .filter_map(|(i, &ty)| (ty == SUBTRACK_ANIMATED).then_some(i))
        .collect();
    let anim_trans_tracks: Vec<usize> = trans_types
        .iter()
        .enumerate()
        .filter_map(|(i, &ty)| (ty == SUBTRACK_ANIMATED).then_some(i))
        .collect();

    if anim_rot_tracks.len() != num_anim_rot || anim_trans_tracks.len() != num_anim_trans {
        return Err(bad_data(
            tth_off,
            format!(
                "ACL animated sub-track count mismatch: rot {}/{} trans {}/{}",
                anim_rot_tracks.len(),
                num_anim_rot,
                anim_trans_tracks.len(),
                num_anim_trans
            ),
        ));
    }
    let var_rot_count = if rot_format == ROT_FMT_QUATF_DROP_W_VARIABLE {
        num_anim_rot
    } else {
        0
    };
    let var_trans_count = if trans_format == VEC_FMT_VARIABLE {
        num_anim_trans
    } else {
        0
    };
    let var_scale_count = if has_scale && scale_format == VEC_FMT_VARIABLE {
        num_anim_scale
    } else {
        0
    };
    if var_rot_count + var_trans_count + var_scale_count != num_anim_var_sub_tracks {
        return Err(bad_data(
            tth_off,
            format!(
                "ACL variable sub-track count {} does not match sum {}",
                num_anim_var_sub_tracks,
                var_rot_count + var_trans_count + var_scale_count
            ),
        ));
    }

    // 3. Decode clip_range_data (rotations if variable, then translations if variable).
    let mut clip_pos = checked_add(tth_off, clip_range_rel, "clip_range_data")?;
    let mut clip_rot_ranges = Vec::new();
    if rot_format == ROT_FMT_QUATF_DROP_W_VARIABLE {
        let need = num_anim_rot
            .checked_mul(24)
            .ok_or_else(|| bad_data(clip_pos, "ACL rot clip range overflow"))?;
        if clip_pos.saturating_add(need) > bytes.len() {
            return Err(eof(clip_pos.saturating_add(need)));
        }
        clip_rot_ranges.reserve(num_anim_rot);
        for _ in 0..num_anim_rot {
            clip_rot_ranges.push(read_range6(bytes, clip_pos)?);
            clip_pos += 24;
        }
    }
    let mut clip_trans_ranges = Vec::new();
    if trans_format == VEC_FMT_VARIABLE {
        let need = num_anim_trans
            .checked_mul(24)
            .ok_or_else(|| bad_data(clip_pos, "ACL trans clip range overflow"))?;
        if clip_pos.saturating_add(need) > bytes.len() {
            return Err(eof(clip_pos.saturating_add(need)));
        }
        clip_trans_ranges.reserve(num_anim_trans);
        for _ in 0..num_anim_trans {
            clip_trans_ranges.push(read_range6(bytes, clip_pos)?);
            clip_pos += 24;
        }
    }
    if has_scale && scale_format == VEC_FMT_VARIABLE {
        let skip = num_anim_scale
            .checked_mul(24)
            .ok_or_else(|| bad_data(clip_pos, "ACL scale clip range overflow"))?;
        if clip_pos.saturating_add(skip) > bytes.len() {
            return Err(eof(clip_pos.saturating_add(skip)));
        }
    }

    // 4. Parse & validate segment_start_indices + segment_headers before sample allocations.
    let mut seg_starts = Vec::with_capacity(num_segments + 1);
    if num_segments > 1 {
        let starts_off = tth_off + 52;
        let need = (num_segments + 1) * 4;
        if starts_off + need > bytes.len() {
            return Err(eof(starts_off + need));
        }
        for s in 0..=num_segments {
            seg_starts.push(read_u32_le(bytes, starts_off + s * 4)? as usize);
        }
        if seg_starts[0] != 0
            || seg_starts[num_segments] > num_samples
            || seg_starts.windows(2).any(|w| w[0] > w[1])
        {
            return Err(bad_data(
                starts_off,
                "invalid ACL segment_start_indices sequence",
            ));
        }
    } else {
        seg_starts.push(0);
        seg_starts.push(num_samples);
    }

    let seg_hdrs_off = checked_add(tth_off, seg_hdrs_rel, "segment_headers")?;
    let seg_hdrs_end = seg_hdrs_off
        .checked_add(num_segments * 16)
        .ok_or_else(|| bad_data(seg_hdrs_off, "ACL segment headers overflow"))?;
    if seg_hdrs_end > bytes.len() {
        return Err(eof(seg_hdrs_end));
    }

    struct SegHdr {
        pose_bits: usize,
        seg_data_off: usize,
    }
    let mut segs = Vec::with_capacity(num_segments);
    for s in 0..num_segments {
        let base = seg_hdrs_off + s * 16;
        let pose_bits = read_u32_le(bytes, base)? as usize;
        let seg_data_rel = read_u32_le(bytes, base + 12)? as usize;
        let seg_data_off = checked_add(tth_off, seg_data_rel, "segment_data")?;
        let local_frames = seg_starts[s + 1].saturating_sub(seg_starts[s]);
        let need_anim_bits = local_frames
            .checked_mul(pose_bits)
            .ok_or_else(|| bad_data(base, "ACL segment bit size overflow"))?;
        let range_off_rel = align_up(num_anim_var_sub_tracks, 2);
        let seg_ranges_bytes = if num_segments > 1 {
            num_anim_var_sub_tracks
                .checked_mul(6)
                .ok_or_else(|| bad_data(seg_data_off, "ACL segment range overflow"))?
        } else {
            0
        };
        let anim_data_rel = align_up(range_off_rel + seg_ranges_bytes, 4);
        let need_bytes = seg_data_off
            .checked_add(anim_data_rel)
            .and_then(|o| o.checked_add(need_anim_bits.div_ceil(8)))
            .ok_or_else(|| bad_data(seg_data_off, "ACL segment data overflow"))?;
        if need_bytes > bytes.len() {
            return Err(eof(need_bytes));
        }
        segs.push(SegHdr {
            pose_bits,
            seg_data_off,
        });
    }

    // Pre-allocate decoded track outputs (None = default bone bind pose).
    let mut out_trans: Vec<Option<Vec<[f32; 3]>>> = (0..num_tracks)
        .map(|i| match trans_types[i] {
            SUBTRACK_CONSTANT => Some(vec![const_trans[i]; num_samples]),
            SUBTRACK_ANIMATED => Some(vec![[0.0; 3]; num_samples]),
            _ => None,
        })
        .collect();
    let mut out_rots: Vec<Option<Vec<[f32; 4]>>> = (0..num_tracks)
        .map(|i| match rot_types[i] {
            SUBTRACK_CONSTANT => Some(vec![const_rots[i]; num_samples]),
            SUBTRACK_ANIMATED => Some(vec![[0.0, 0.0, 0.0, 1.0]; num_samples]),
            _ => None,
        })
        .collect();

    let bit_rate_table: &[u8] = if version == 7 {
        &K_BIT_RATE_NUM_BITS_V0
    } else {
        &K_BIT_RATE_NUM_BITS
    };

    // 5. Decompress each segment frame-by-frame.
    for (seg_idx, seg) in segs.iter().enumerate() {
        let start = seg_starts[seg_idx].min(num_samples);
        let end = seg_starts[seg_idx + 1].min(num_samples);
        if start >= end {
            continue;
        }
        let seg_off = seg.seg_data_off;
        let fmt_bytes = num_anim_var_sub_tracks;
        let range_off_rel = align_up(fmt_bytes, 2);
        let seg_ranges_bytes = if num_segments > 1 {
            num_anim_var_sub_tracks
                .checked_mul(6)
                .ok_or_else(|| bad_data(seg_off, "ACL segment range bytes overflow"))?
        } else {
            0
        };
        let anim_data_rel = align_up(range_off_rel + seg_ranges_bytes, 4);
        let anim_off = checked_add(seg_off, anim_data_rel, "animated_data")?;

        if seg_off + range_off_rel + seg_ranges_bytes > bytes.len() || anim_off > bytes.len() {
            return Err(eof(bytes.len()));
        }
        let fmt_slice = &bytes[seg_off..seg_off + fmt_bytes];
        let range_slice = if num_segments > 1 {
            &bytes[seg_off + range_off_rel..seg_off + range_off_rel + seg_ranges_bytes]
        } else {
            &[]
        };
        let anim_slice = &bytes[anim_off..];

        let mut seg_rot_ranges = Vec::new();
        if num_segments > 1 && rot_format == ROT_FMT_QUATF_DROP_W_VARIABLE {
            seg_rot_ranges.reserve(var_rot_count);
            for r in 0..var_rot_count {
                seg_rot_ranges.push(read_seg_range6(range_slice, r * 6));
            }
        }
        let mut seg_trans_ranges = Vec::new();
        if num_segments > 1 && trans_format == VEC_FMT_VARIABLE {
            seg_trans_ranges.reserve(var_trans_count);
            for t in 0..var_trans_count {
                let base = (var_rot_count + t) * 6;
                seg_trans_ranges.push(read_seg_range6(range_slice, base));
            }
        }

        for frame in start..end {
            let local_f = frame - start;
            let mut bit = local_f * seg.pose_bits;

            // Rotations first.
            for (r_idx, &track_idx) in anim_rot_tracks.iter().enumerate() {
                let q = match rot_format {
                    ROT_FMT_QUATF_FULL => {
                        let x = f32::from_bits(read_bits_be(anim_slice, bit, 32)? as u32);
                        let y = f32::from_bits(read_bits_be(anim_slice, bit + 32, 32)? as u32);
                        let z = f32::from_bits(read_bits_be(anim_slice, bit + 64, 32)? as u32);
                        let w = f32::from_bits(read_bits_be(anim_slice, bit + 96, 32)? as u32);
                        bit += 128;
                        normalize_quat([x, y, z, w])
                    }
                    ROT_FMT_QUATF_DROP_W_FULL => {
                        let x = f32::from_bits(read_bits_be(anim_slice, bit, 32)? as u32);
                        let y = f32::from_bits(read_bits_be(anim_slice, bit + 32, 32)? as u32);
                        let z = f32::from_bits(read_bits_be(anim_slice, bit + 64, 32)? as u32);
                        bit += 96;
                        quat_from_positive_w(x, y, z)
                    }
                    ROT_FMT_QUATF_DROP_W_VARIABLE => {
                        let num_bits = lookup_bit_rate(bit_rate_table, fmt_slice[r_idx], seg_off)?;
                        let (mut x, mut y, mut z) = if num_bits == 0 {
                            if num_segments > 1 {
                                unpack_rot_u48_from_range(range_slice, r_idx * 6)
                            } else {
                                (0.5, 0.5, 0.5)
                            }
                        } else if num_bits == 32 {
                            let x = f32::from_bits(read_bits_be(anim_slice, bit, 32)? as u32);
                            let y = f32::from_bits(read_bits_be(anim_slice, bit + 32, 32)? as u32);
                            let z = f32::from_bits(read_bits_be(anim_slice, bit + 64, 32)? as u32);
                            bit += 96;
                            (x, y, z)
                        } else {
                            let vx = read_bits_norm_be(anim_slice, bit, num_bits)?;
                            let vy = read_bits_norm_be(anim_slice, bit + num_bits, num_bits)?;
                            let vz = read_bits_norm_be(anim_slice, bit + num_bits * 2, num_bits)?;
                            bit += num_bits * 3;
                            (vx, vy, vz)
                        };
                        if num_bits != 32 {
                            if num_segments > 1 && num_bits != 0 {
                                let (min, ext) = seg_rot_ranges[r_idx];
                                x = min[0] + ext[0] * x;
                                y = min[1] + ext[1] * y;
                                z = min[2] + ext[2] * z;
                            }
                            let (cmin, cext) = clip_rot_ranges[r_idx];
                            x = cmin[0] + cext[0] * x;
                            y = cmin[1] + cext[1] * y;
                            z = cmin[2] + cext[2] * z;
                        }
                        quat_from_positive_w(x, y, z)
                    }
                    _ => unreachable!(),
                };
                if let Some(vec) = out_rots[track_idx].as_mut() {
                    vec[frame] = q;
                }
            }

            // Translations next.
            for (t_idx, &track_idx) in anim_trans_tracks.iter().enumerate() {
                let v = match trans_format {
                    VEC_FMT_FULL => {
                        let x = f32::from_bits(read_bits_be(anim_slice, bit, 32)? as u32);
                        let y = f32::from_bits(read_bits_be(anim_slice, bit + 32, 32)? as u32);
                        let z = f32::from_bits(read_bits_be(anim_slice, bit + 64, 32)? as u32);
                        bit += 96;
                        [x, y, z]
                    }
                    VEC_FMT_VARIABLE => {
                        let num_bits = lookup_bit_rate(
                            bit_rate_table,
                            fmt_slice[var_rot_count + t_idx],
                            seg_off,
                        )?;
                        let (mut x, mut y, mut z) = if num_bits == 0 {
                            if num_segments > 1 {
                                unpack_vec_u48_le_from_range(
                                    range_slice,
                                    (var_rot_count + t_idx) * 6,
                                )
                            } else {
                                (0.5, 0.5, 0.5)
                            }
                        } else if num_bits == 32 {
                            let x = f32::from_bits(read_bits_be(anim_slice, bit, 32)? as u32);
                            let y = f32::from_bits(read_bits_be(anim_slice, bit + 32, 32)? as u32);
                            let z = f32::from_bits(read_bits_be(anim_slice, bit + 64, 32)? as u32);
                            bit += 96;
                            (x, y, z)
                        } else {
                            let vx = read_bits_norm_be(anim_slice, bit, num_bits)?;
                            let vy = read_bits_norm_be(anim_slice, bit + num_bits, num_bits)?;
                            let vz = read_bits_norm_be(anim_slice, bit + num_bits * 2, num_bits)?;
                            bit += num_bits * 3;
                            (vx, vy, vz)
                        };
                        if num_bits != 32 {
                            if num_segments > 1 && num_bits != 0 {
                                let (min, ext) = seg_trans_ranges[t_idx];
                                x = min[0] + ext[0] * x;
                                y = min[1] + ext[1] * y;
                                z = min[2] + ext[2] * z;
                            }
                            let (cmin, cext) = clip_trans_ranges[t_idx];
                            x = cmin[0] + cext[0] * x;
                            y = cmin[1] + cext[1] * y;
                            z = cmin[2] + cext[2] * z;
                        }
                        [x, y, z]
                    }
                    _ => unreachable!(),
                };
                if let Some(vec) = out_trans[track_idx].as_mut() {
                    vec[frame] = v;
                }
            }
        }
    }

    let tracks = out_trans.into_iter().zip(out_rots).collect();
    Ok(RawAclClip {
        num_samples,
        sample_rate,
        tracks,
    })
}

fn read_subtrack_type(bytes: &[u8], base: usize, track_idx: usize) -> Result<u8> {
    let word = read_u32_le(bytes, base + (track_idx / 16) * 4)?;
    let shift = (15 - (track_idx % 16)) * 2;
    Ok(((word >> shift) & 0x3) as u8)
}

fn read_range6(bytes: &[u8], offset: usize) -> Result<([f32; 3], [f32; 3])> {
    Ok((
        [
            read_f32_le(bytes, offset)?,
            read_f32_le(bytes, offset + 4)?,
            read_f32_le(bytes, offset + 8)?,
        ],
        [
            read_f32_le(bytes, offset + 12)?,
            read_f32_le(bytes, offset + 16)?,
            read_f32_le(bytes, offset + 20)?,
        ],
    ))
}

fn read_seg_range6(range: &[u8], off: usize) -> ([f32; 3], [f32; 3]) {
    let s = 1.0 / 255.0;
    (
        [
            range[off] as f32 * s,
            range[off + 1] as f32 * s,
            range[off + 2] as f32 * s,
        ],
        [
            range[off + 3] as f32 * s,
            range[off + 4] as f32 * s,
            range[off + 5] as f32 * s,
        ],
    )
}

fn unpack_rot_u48_from_range(range: &[u8], off: usize) -> (f32, f32, f32) {
    let x = (((range[off] as u16) << 8) | (range[off + 3] as u16)) as f32 / 65535.0;
    let y = (((range[off + 1] as u16) << 8) | (range[off + 4] as u16)) as f32 / 65535.0;
    let z = (((range[off + 2] as u16) << 8) | (range[off + 5] as u16)) as f32 / 65535.0;
    (x, y, z)
}

fn unpack_vec_u48_le_from_range(range: &[u8], off: usize) -> (f32, f32, f32) {
    let x = u16::from_le_bytes([range[off], range[off + 1]]) as f32 / 65535.0;
    let y = u16::from_le_bytes([range[off + 2], range[off + 3]]) as f32 / 65535.0;
    let z = u16::from_le_bytes([range[off + 4], range[off + 5]]) as f32 / 65535.0;
    (x, y, z)
}

fn lookup_bit_rate(table: &[u8], rate_idx: u8, off: usize) -> Result<usize> {
    table
        .get(rate_idx as usize)
        .copied()
        .map(|b| b as usize)
        .ok_or_else(|| bad_data(off, format!("invalid ACL bit-rate index {rate_idx}")))
}

/// Read `num_bits` (0..=32) MSB-first from big-endian packed bitstream `data`.
fn read_bits_be(data: &[u8], bit_offset: usize, num_bits: usize) -> Result<u64> {
    if num_bits == 0 {
        return Ok(0);
    }
    let end_byte = (bit_offset + num_bits - 1) / 8;
    if end_byte >= data.len() {
        return Err(eof(end_byte + 1));
    }
    let mut acc = 0u64;
    for k in 0..num_bits {
        let pos = bit_offset + k;
        let b = (data[pos >> 3] >> (7 - (pos & 7))) & 1;
        acc = (acc << 1) | (b as u64);
    }
    Ok(acc)
}

fn read_bits_norm_be(data: &[u8], bit_offset: usize, num_bits: usize) -> Result<f32> {
    let raw = read_bits_be(data, bit_offset, num_bits)?;
    let denom = ((1u64 << num_bits) - 1) as f32;
    Ok(raw as f32 / denom)
}

fn normalize_quat(q: [f32; 4]) -> [f32; 4] {
    let len = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if len > 1e-8 {
        [q[0] / len, q[1] / len, q[2] / len, q[3] / len]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

fn quat_from_positive_w(x: f32, y: f32, z: f32) -> [f32; 4] {
    let w_sq = (1.0 - (x * x + y * y + z * z)).max(0.0);
    normalize_quat([x, y, z, w_sq.sqrt()])
}

fn align_up(v: usize, align: usize) -> usize {
    (v + (align - 1)) & !(align - 1)
}

fn checked_add(a: usize, b: usize, label: &str) -> Result<usize> {
    a.checked_add(b)
        .ok_or_else(|| bad_data(a, format!("ACL {label} offset overflow")))
}

fn eof(needed: usize) -> ParseError {
    ParseError::UnexpectedEof {
        offset: needed as u64,
        needed,
        available: 0,
    }
}

fn bad_data(offset: usize, message: impl Into<String>) -> ParseError {
    ParseError::InvalidData {
        offset: offset as u64,
        message: message.into(),
    }
}

fn read_u16_le(bytes: &[u8], offset: usize) -> Result<u16> {
    let s = bytes.get(offset..offset + 2).ok_or(eof(offset + 2))?;
    Ok(u16::from_le_bytes(s.try_into().unwrap()))
}

fn read_u32_le(bytes: &[u8], offset: usize) -> Result<u32> {
    let s = bytes.get(offset..offset + 4).ok_or(eof(offset + 4))?;
    Ok(u32::from_le_bytes(s.try_into().unwrap()))
}

fn read_f32_le(bytes: &[u8], offset: usize) -> Result<f32> {
    let s = bytes.get(offset..offset + 4).ok_or(eof(offset + 4))?;
    Ok(f32::from_le_bytes(s.try_into().unwrap()))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct BitWriterBe {
        bytes: Vec<u8>,
        bit_pos: usize,
    }

    impl BitWriterBe {
        fn new() -> Self {
            Self {
                bytes: Vec::new(),
                bit_pos: 0,
            }
        }

        fn push_bits(&mut self, val: u64, num_bits: usize) {
            for k in (0..num_bits).rev() {
                let b = ((val >> k) & 1) as u8;
                let byte_idx = self.bit_pos >> 3;
                if byte_idx >= self.bytes.len() {
                    self.bytes.push(0);
                }
                let bit_in_byte = 7 - (self.bit_pos & 7);
                self.bytes[byte_idx] |= b << bit_in_byte;
                self.bit_pos += 1;
            }
        }

        fn push_f32(&mut self, v: f32) {
            self.push_bits(v.to_bits() as u64, 32);
        }

        fn finish(self) -> Vec<u8> {
            self.bytes
        }
    }

    fn encode_subtrack_words(types: &[u8]) -> Vec<u32> {
        let words = types.len().div_ceil(16);
        let mut out = vec![0u32; words];
        for (i, &ty) in types.iter().enumerate() {
            let shift = (15 - (i % 16)) * 2;
            out[i / 16] |= ((ty as u32) & 0x3) << shift;
        }
        out
    }

    struct SynthClip<'a> {
        version: u16,
        rot_fmt: u8,
        trans_fmt: u8,
        num_tracks: u32,
        num_samples: u32,
        sample_rate: f32,
        has_database: bool,
        rot_types: &'a [u8],
        trans_types: &'a [u8],
        const_data: Vec<u8>,
        clip_ranges: Vec<u8>,
        seg_starts: Vec<u32>,
        segments: Vec<(u32, Vec<u8>, Vec<u8>, Vec<u8>)>, // (pose_bits, fmts, ranges, anim)
    }

    fn build_synth_acl(c: SynthClip<'_>) -> Vec<u8> {
        let misc = ((c.trans_fmt as u32 & 1) << 3)
            | ((c.rot_fmt as u32 & 0xF) << 4)
            | ((c.has_database as u32) << 8);
        let num_anim_rot = c
            .rot_types
            .iter()
            .filter(|&&t| t == SUBTRACK_ANIMATED)
            .count() as u32;
        let num_anim_trans = c
            .trans_types
            .iter()
            .filter(|&&t| t == SUBTRACK_ANIMATED)
            .count() as u32;
        let num_const_rot = c
            .rot_types
            .iter()
            .filter(|&&t| t == SUBTRACK_CONSTANT)
            .count() as u32;
        let num_const_trans = c
            .trans_types
            .iter()
            .filter(|&&t| t == SUBTRACK_CONSTANT)
            .count() as u32;
        let var_rot = if c.rot_fmt == ROT_FMT_QUATF_DROP_W_VARIABLE {
            num_anim_rot
        } else {
            0
        };
        let var_trans = if c.trans_fmt == VEC_FMT_VARIABLE {
            num_anim_trans
        } else {
            0
        };
        let num_var = var_rot + var_trans;
        let num_segments = c.segments.len() as u32;

        // Build body relative to transform_tracks_header (offset 52 onward).
        let mut body = Vec::new();
        if num_segments > 1 {
            for &s in &c.seg_starts {
                body.extend(s.to_le_bytes());
            }
        }
        let seg_hdrs_rel = 52 + body.len();
        let seg_hdrs_pos = body.len();
        body.resize(seg_hdrs_pos + (num_segments as usize) * 16, 0);

        let sub_types_rel = 52 + body.len();
        for w in encode_subtrack_words(c.rot_types) {
            body.extend(w.to_le_bytes());
        }
        for w in encode_subtrack_words(c.trans_types) {
            body.extend(w.to_le_bytes());
        }

        let const_rel = 52 + body.len();
        body.extend(&c.const_data);

        let clip_rel = 52 + body.len();
        body.extend(&c.clip_ranges);
        while body.len() % 4 != 0 {
            body.push(0);
        }

        for (i, (pose_bits, fmts, ranges, anim)) in c.segments.iter().enumerate() {
            let seg_data_rel = (52 + body.len()) as u32;
            let hdr_off = seg_hdrs_pos + i * 16;
            body[hdr_off..hdr_off + 4].copy_from_slice(&pose_bits.to_le_bytes());
            body[hdr_off + 12..hdr_off + 16].copy_from_slice(&seg_data_rel.to_le_bytes());

            let start = body.len();
            body.extend(fmts);
            while (body.len() - start) % 2 != 0 {
                body.push(0);
            }
            body.extend(ranges);
            while (body.len() - start) % 4 != 0 {
                body.push(0);
            }
            body.extend(anim);
            while body.len() % 4 != 0 {
                body.push(0);
            }
        }

        let mut out = Vec::new();
        // raw_buffer_header (8B)
        let total_size = (8 + 24 + 52 + body.len()) as u32;
        out.extend(total_size.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        // tracks_header (24B)
        out.extend(ACL_TAG.to_le_bytes());
        out.extend(c.version.to_le_bytes());
        out.push(0); // algorithm_type
        out.push(TRACK_TYPE_QVVF);
        out.extend(c.num_tracks.to_le_bytes());
        out.extend(c.num_samples.to_le_bytes());
        out.extend(c.sample_rate.to_le_bytes());
        out.extend(misc.to_le_bytes());
        // transform_tracks_header (52B)
        for v in [
            num_segments,
            num_var,
            num_anim_rot,
            num_anim_trans,
            0u32,
            num_const_rot,
            num_const_trans,
            0u32,
            0u32, // database_header_offset
            seg_hdrs_rel as u32,
            sub_types_rel as u32,
            const_rel as u32,
            clip_rel as u32,
        ] {
            out.extend(v.to_le_bytes());
        }
        out.extend(body);
        out
    }

    #[test]
    fn decodes_default_and_constant_acl_tracks() {
        // Track 0: default rot + constant translation [10, 20, 30]
        // Track 1: constant drop_w rot (0, 0, sin(30deg)) + default translation
        let z_rot = 0.5f32;
        let mut const_data = Vec::new();
        for f in [0.0f32, 0.0, z_rot, 10.0, 20.0, 30.0] {
            const_data.extend(f.to_le_bytes());
        }
        let bytes = build_synth_acl(SynthClip {
            version: 10,
            rot_fmt: ROT_FMT_QUATF_DROP_W_FULL,
            trans_fmt: VEC_FMT_FULL,
            num_tracks: 2,
            num_samples: 3,
            sample_rate: 30.0,
            has_database: false,
            rot_types: &[SUBTRACK_DEFAULT, SUBTRACK_CONSTANT],
            trans_types: &[SUBTRACK_CONSTANT, SUBTRACK_DEFAULT],
            const_data,
            clip_ranges: Vec::new(),
            seg_starts: vec![0, 3],
            segments: vec![(0, vec![], vec![], vec![])],
        });

        let decoded = decode_acl_tracks(&bytes, &[0, 1], 2).unwrap();
        assert_eq!(decoded.num_frames, 3);
        assert_eq!(decoded.tracks.len(), 2);
        assert_eq!(decoded.tracks[0].translations[1], [10.0, 20.0, 30.0]);
        assert_eq!(decoded.tracks[0].rotations[1], [0.0, 0.0, 0.0, 1.0]);
        assert!((decoded.tracks[1].rotations[2][2] - 0.5).abs() < 1e-5);
        assert!((decoded.tracks[1].rotations[2][3] - (0.75f32).sqrt()).abs() < 1e-5);
    }

    #[test]
    fn decodes_single_segment_variable_bit_packed_and_raw_32bit() {
        // Track 0: bit-packed 8-bit rot + raw 32-bit trans
        // Clip range for rot: min [0, 0, 0], extent [0.5, 0, 0]
        let mut clip_ranges = Vec::new();
        for f in [
            0.0f32, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0, 100.0, 100.0,
        ] {
            clip_ranges.extend(f.to_le_bytes());
        }
        let mut bw = BitWriterBe::new();
        // Frame 0: rot 8-bit (0,0,0), trans raw f32 (1,2,3)
        bw.push_bits(0, 8);
        bw.push_bits(0, 8);
        bw.push_bits(0, 8);
        bw.push_f32(1.0);
        bw.push_f32(2.0);
        bw.push_f32(3.0);
        // Frame 1: rot 8-bit (255,0,0) -> x=0.5, trans raw f32 (4,5,6)
        bw.push_bits(255, 8);
        bw.push_bits(0, 8);
        bw.push_bits(0, 8);
        bw.push_f32(4.0);
        bw.push_f32(5.0);
        bw.push_f32(6.0);

        let pose_bits = 3 * 8 + 3 * 32;
        // ACL v2.1 table: index 8 = 8 bits, index 24 = 32 bits.
        let bytes = build_synth_acl(SynthClip {
            version: 10,
            rot_fmt: ROT_FMT_QUATF_DROP_W_VARIABLE,
            trans_fmt: VEC_FMT_VARIABLE,
            num_tracks: 1,
            num_samples: 2,
            sample_rate: 20.0,
            has_database: false,
            rot_types: &[SUBTRACK_ANIMATED],
            trans_types: &[SUBTRACK_ANIMATED],
            const_data: vec![],
            clip_ranges,
            seg_starts: vec![0, 2],
            segments: vec![(pose_bits, vec![8, 24], vec![], bw.finish())],
        });

        let decoded = decode_acl_tracks(&bytes, &[0], 1).unwrap();
        assert_eq!(decoded.tracks[0].translations[0], [1.0, 2.0, 3.0]);
        assert_eq!(decoded.tracks[0].translations[1], [4.0, 5.0, 6.0]);
        assert!((decoded.tracks[0].rotations[1][0] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn decodes_multi_segment_with_zero_bitrate_and_v0_table() {
        // 2 segments, 2 frames total, 1 track animated rot + trans using ACL v2.0 (version=7)
        // Clip range: rot [0, 0, 0] + [1, 0, 0]; trans [10, 0, 0] + [90, 0, 0]
        let mut clip_ranges = Vec::new();
        for f in [
            0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 10.0, 0.0, 0.0, 90.0, 0.0, 0.0,
        ] {
            clip_ranges.extend(f.to_le_bytes());
        }
        // Seg 0: bit_rate = 0 (constant in segment!) for rot & trans.
        // rot u48 (0.5 -> 0x8000 stored as min[0]=0x80, ext[0]=0x00 -> ~0.502),
        // trans u48 LE (0xFFFF -> 1.0 -> 10 + 90 = 100.0)
        let mut s0_ranges = Vec::new();
        s0_ranges.extend([0x80, 0x00, 0x00, 0x00, 0x00, 0x00]); // rot u48
        s0_ranges.extend(u16::MAX.to_le_bytes());
        s0_ranges.extend(0u16.to_le_bytes());
        s0_ranges.extend(0u16.to_le_bytes());

        // Seg 1: v2.0 index 6 = 8 bits for rot & trans, with segment range min=0, ext=255 (1.0)
        let mut bw1 = BitWriterBe::new();
        bw1.push_bits(0, 8);
        bw1.push_bits(0, 8);
        bw1.push_bits(0, 8);
        bw1.push_bits(255, 8);
        bw1.push_bits(0, 8);
        bw1.push_bits(0, 8);
        let s1_ranges = vec![0u8, 0, 0, 255, 255, 255, 0, 0, 0, 255, 255, 255];

        let bytes = build_synth_acl(SynthClip {
            version: 7,
            rot_fmt: ROT_FMT_QUATF_DROP_W_VARIABLE,
            trans_fmt: VEC_FMT_VARIABLE,
            num_tracks: 1,
            num_samples: 2,
            sample_rate: 30.0,
            has_database: false,
            rot_types: &[SUBTRACK_ANIMATED],
            trans_types: &[SUBTRACK_ANIMATED],
            const_data: vec![],
            clip_ranges,
            seg_starts: vec![0, 1, 2],
            segments: vec![
                (0, vec![0, 0], s0_ranges, vec![]),
                (48, vec![6, 6], s1_ranges, bw1.finish()),
            ],
        });

        let decoded = decode_acl_tracks(&bytes, &[0], 1).unwrap();
        assert!((decoded.tracks[0].rotations[0][0] - (0x8000 as f32 / 65535.0)).abs() < 1e-4);
        assert!((decoded.tracks[0].translations[0][0] - 100.0).abs() < 1e-3);
        assert!((decoded.tracks[0].translations[1][0] - 100.0).abs() < 1e-3);
    }

    #[test]
    fn rejects_database_and_corrupt_acl_buffers() {
        let db = build_synth_acl(SynthClip {
            version: 10,
            rot_fmt: ROT_FMT_QUATF_FULL,
            trans_fmt: VEC_FMT_FULL,
            num_tracks: 1,
            num_samples: 1,
            sample_rate: 30.0,
            has_database: true,
            rot_types: &[SUBTRACK_DEFAULT],
            trans_types: &[SUBTRACK_DEFAULT],
            const_data: vec![],
            clip_ranges: vec![],
            seg_starts: vec![0, 1],
            segments: vec![(0, vec![], vec![], vec![])],
        });
        assert!(decode_acl_tracks(&db, &[0], 1)
            .unwrap_err()
            .to_string()
            .contains("AnimationDatabase"));
        assert!(decode_acl_tracks(&[0u8; 40], &[0], 1).is_err());

        // Corrupt u32::MAX num_anim_rot / num_samples must error cleanly without OOM/panic.
        let mut oom = build_synth_acl(SynthClip {
            version: 10,
            rot_fmt: ROT_FMT_QUATF_DROP_W_VARIABLE,
            trans_fmt: VEC_FMT_VARIABLE,
            num_tracks: 1,
            num_samples: 1,
            sample_rate: 30.0,
            has_database: false,
            rot_types: &[SUBTRACK_DEFAULT],
            trans_types: &[SUBTRACK_DEFAULT],
            const_data: vec![],
            clip_ranges: vec![],
            seg_starts: vec![0, 1],
            segments: vec![(0, vec![], vec![], vec![])],
        });
        oom[32 + 8..32 + 12].copy_from_slice(&u32::MAX.to_le_bytes()); // num_anim_rot
        assert!(decode_acl_tracks(&oom, &[0], 1).is_err());
    }
}
