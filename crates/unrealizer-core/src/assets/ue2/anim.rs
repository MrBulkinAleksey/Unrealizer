//! UE2 `UMeshAnimation` deserialization (UEViewer `UnAnim2.cpp` /
//! `UnMesh2.h`): raw per-bone keyframe tracks (`AnalogTrack`), grouped by
//! `MotionChunk` and sliced into sequences by `FMeshAnimSeq`.
//!
//! Unlike UE1, UE2 applies no X-mirror (that happens in UE1's `Upgrade()`),
//! stores a leading `Version` field, serializes `FMeshAnimSeq` with an `f28`
//! prefix (version >= 115), a `Groups` array, and a per-notify object
//! reference (version >= 112).

use crate::assets::common::{export_reader, FQuat, PkgReader};
use crate::error::Result;
use crate::ir::{IrAnimNotify, IrAnimSequence, IrBoneTrack, IrSkeleton};
use crate::package::primitives::FVector;
use crate::package::{ExportEntry, Package};

use super::{ensure_count, read_fname_text, read_object_ref, skip_property_list};

struct RawNamedBone {
    name: String,
    _flags: u32,
    _parent: i32,
}

struct RawAnalogTrack {
    _flags: u32,
    key_quat: Vec<FQuat>,
    key_pos: Vec<FVector>,
    key_time: Vec<f32>,
}

struct RawMotionChunk {
    track_time: f32,
    _start_bone: i32,
    _flags: u32,
    _bone_indices: Vec<i32>,
    anim_tracks: Vec<RawAnalogTrack>,
    _root_track: RawAnalogTrack,
}

struct RawAnimSeq {
    name: String,
    _start_frame: i32,
    num_frames: i32,
    rate: f32,
    notifies: Vec<(f32, String)>,
}

/// Parse a UE2 `UMeshAnimation` export into animation IR, mapped onto the given
/// skeleton by bone name.
pub(super) fn parse_animations(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    skeleton: &IrSkeleton,
) -> Result<Vec<IrAnimSequence>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_property_list(&mut r, pkg)?;

    // UE2+ adds a leading Version field (absent from UE1).
    let _version = r.read_i32()?;
    let ref_bones = read_ref_bones(&mut r, pkg)?;
    let moves = if pkg.header.uses_int32_indices() && r.version >= 147 {
        read_uc2_moves(&mut r)?
    } else {
        read_moves(&mut r)?
    };
    let anim_seqs = read_anim_seqs(&mut r, pkg)?;

    let mut sequences = Vec::with_capacity(anim_seqs.len());
    for (i, seq) in anim_seqs.iter().enumerate() {
        let Some(motion) = moves.get(i) else {
            continue;
        };
        sequences.push(build_sequence(seq, motion, &ref_bones, skeleton));
    }
    Ok(sequences)
}

fn read_ref_bones(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<RawNamedBone>> {
    let count = ensure_count(r.read_array_count()?, "ref bones")?;
    let mut out = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        count,
        r.remaining(),
        9,
    ));
    for _ in 0..count {
        out.push(RawNamedBone {
            name: read_fname_text(r, pkg)?,
            _flags: r.read_u32()?,
            _parent: r.read_i32()?,
        });
        // UC2 appends a vector (>= 130) and a byte (>= 132) the engine drops.
        if pkg.header.uses_int32_indices() {
            if r.version >= 130 {
                r.read_fvector()?;
            }
            if r.version >= 132 {
                r.read_u8()?;
            }
        }
    }
    Ok(out)
}

fn read_moves(r: &mut PkgReader<'_>) -> Result<Vec<RawMotionChunk>> {
    let count = ensure_count(r.read_array_count()?, "moves")?;
    let mut out = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        count,
        r.remaining(),
        28,
    ));
    for _ in 0..count {
        let _root_speed = r.read_fvector()?;
        let track_time = r.read_f32()?;
        let _start_bone = r.read_i32()?;
        let _flags = r.read_u32()?;
        let bone_count = ensure_count(r.read_array_count()?, "bone indices")?;
        let mut bone_indices = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
            bone_count,
            r.remaining(),
            4,
        ));
        for _ in 0..bone_count {
            bone_indices.push(r.read_i32()?);
        }
        let track_count = ensure_count(r.read_array_count()?, "anim tracks")?;
        let mut anim_tracks = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
            track_count,
            r.remaining(),
            8,
        ));
        for _ in 0..track_count {
            anim_tracks.push(read_analog_track(r)?);
        }
        let root_track = read_analog_track(r)?;
        // UE2.5 "flex" tracks replace the analog tracks when Flags >= 3.
        let anim_tracks = if _flags >= 3 {
            read_inline_flex_tracks(r)?
        } else {
            anim_tracks
        };
        out.push(RawMotionChunk {
            track_time,
            _start_bone,
            _flags,
            _bone_indices: bone_indices,
            anim_tracks,
            _root_track: root_track,
        });
    }
    Ok(out)
}

fn read_analog_track(r: &mut PkgReader<'_>) -> Result<RawAnalogTrack> {
    if r.pkg().header.uses_uc1_names() {
        return read_uc1_analog_track(r);
    }
    let _flags = r.read_u32()?;
    let quat_count = ensure_count(r.read_array_count()?, "key quat")?;
    let mut key_quat = Vec::with_capacity(quat_count);
    for _ in 0..quat_count {
        key_quat.push(r.read_fquat()?);
    }
    let pos_count = ensure_count(r.read_array_count()?, "key pos")?;
    let mut key_pos = Vec::with_capacity(pos_count);
    for _ in 0..pos_count {
        key_pos.push(r.read_fvector()?);
    }
    let time_count = ensure_count(r.read_array_count()?, "key time")?;
    let mut key_time = Vec::with_capacity(time_count);
    for _ in 0..time_count {
        key_time.push(r.read_f32()?);
    }
    Ok(RawAnalogTrack {
        _flags,
        key_quat,
        key_pos,
        key_time,
    })
}

// ---------------------------------------------------------------------------
// UE2.5 flex tracks and the UC2 (UE2X) split motion stream
// ---------------------------------------------------------------------------

/// `FQuatFixed48NoW`: three u16 components, `(v - 32767) / 32767`, W rebuilt.
fn quat48(x: u16, y: u16, z: u16) -> FQuat {
    let f = |v: u16| (v as f32 - 32767.0) / 32767.0;
    quat_no_w(f(x), f(y), f(z))
}

/// A quaternion stored without W (UEViewer `RESTORE_QUAT_W`).
fn quat_no_w(x: f32, y: f32, z: f32) -> FQuat {
    let w = (1.0 - x * x - y * y - z * z).max(0.0).sqrt();
    FQuat { x, y, z, w }
}

fn read_quat48(r: &mut PkgReader<'_>) -> Result<FQuat> {
    Ok(quat48(r.read_u16()?, r.read_u16()?, r.read_u16()?))
}

fn empty_track() -> RawAnalogTrack {
    RawAnalogTrack {
        _flags: 0,
        key_quat: Vec::new(),
        key_pos: Vec::new(),
        key_time: Vec::new(),
    }
}

/// UC2 from version 130 replaced type 4 (rotation-only) by type 3.
fn flex_track_type(r: &PkgReader<'_>, t: i32) -> i32 {
    if t == 4 && r.pkg().header.uses_int32_indices() && r.version >= 130 {
        3
    } else {
        t
    }
}

/// `TArray<FlexTrackBasePtr>` serialized inline (UE2.5, versions < 147).
fn read_inline_flex_tracks(r: &mut PkgReader<'_>) -> Result<Vec<RawAnalogTrack>> {
    let count = ensure_count(r.read_array_count()?, "flex tracks")?;
    let mut out = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let raw_type = r.read_i32()?;
        let mut t = empty_track();
        match flex_track_type(r, raw_type) {
            0 | 5 | 6 | 7 => {}
            1 => {
                t.key_quat
                    .push(quat_no_w(r.read_f32()?, r.read_f32()?, r.read_f32()?));
                if r.pkg().header.uses_int32_indices() && r.version >= 130 {
                    let n = ensure_count(r.read_array_count()?, "key pos")?;
                    for _ in 0..n {
                        t.key_pos.push(r.read_fvector()?);
                    }
                } else {
                    t.key_pos.push(r.read_fvector()?);
                }
            }
            3 => {
                let n = ensure_count(r.read_array_count()?, "key quat")?;
                for _ in 0..n {
                    t.key_quat.push(read_quat48(r)?);
                }
                let n = ensure_count(r.read_array_count()?, "key pos")?;
                for _ in 0..n {
                    t.key_pos.push(r.read_fvector()?);
                }
                let n = ensure_count(r.read_array_count()?, "key time")?;
                for _ in 0..n {
                    t.key_time.push(r.read_i16()? as f32);
                }
            }
            4 => {
                let n = ensure_count(r.read_array_count()?, "key quat")?;
                for _ in 0..n {
                    t.key_quat.push(read_quat48(r)?);
                }
                let n = ensure_count(r.read_array_count()?, "key time")?;
                for _ in 0..n {
                    t.key_time.push(r.read_i16()? as f32);
                }
                t.key_pos.push(r.read_fvector()?);
            }
            other => {
                return Err(crate::error::ParseError::Unsupported(format!(
                    "unknown animation flex track type {other} at offset {}",
                    r.pos()
                )))
            }
        }
        out.push(t);
    }
    Ok(out)
}

/// UC2 (version >= 147) moves: a byte buffer holding every key, then the
/// motion chunk headers, then per track the byte size of each key array
/// (UEViewer `UMeshAnimation::SerializeUE2XMoves`).
fn read_uc2_moves(r: &mut PkgReader<'_>) -> Result<Vec<RawMotionChunk>> {
    let data_size = ensure_count(r.read_i32()?, "animation buffer")?;
    let external = r.pkg().header.licensee_version == 1 && r.read_i32()? != 0;
    if external {
        return Err(crate::error::ParseError::Unsupported(
            "UC2 animation keys live in an Xbox .xpr file".into(),
        ));
    }
    let buffer = r.read_bytes(data_size)?.to_vec();

    struct Header {
        track_time: f32,
        start_bone: i32,
        flags: u32,
        anim_tracks: usize,
        flex_types: Vec<i32>,
    }
    let count = ensure_count(r.read_array_count()?, "moves")?;
    let mut headers = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let _root_speed = r.read_fvector()?;
        let track_time = r.read_f32()?;
        let start_bone = r.read_i32()?;
        let flags = r.read_u32()?;
        if r.version < 149 {
            let n = r.read_array_count()?;
            super::skip_fixed(r, n, 4)?;
        }
        let anim_tracks = ensure_count(r.read_array_count()?, "anim tracks")?;
        super::skip_fixed(r, anim_tracks as i32, 4)?; // AnalogTrack: Flags only
        let _root_flags = r.read_u32()?;
        let mut flex_types = Vec::new();
        if flags >= 3 {
            let n = ensure_count(r.read_array_count()?, "flex tracks")?;
            for _ in 0..n {
                let t = r.read_i32()?;
                flex_types.push(flex_track_type(r, t));
            }
        }
        headers.push(Header {
            track_time,
            start_bone,
            flags,
            anim_tracks,
            flex_types,
        });
    }

    let mut data = crate::binary::BinaryReader::with_endianness(&buffer, r.reader().endianness());
    let mut out = Vec::with_capacity(headers.len());
    for h in headers {
        // Each raw array: its byte size from the package, its items from the buffer.
        let mut tracks = Vec::with_capacity((h.anim_tracks + h.flex_types.len()).min(1024));
        for _ in 0..h.anim_tracks {
            let mut t = empty_track();
            for _ in 0..r.read_u32()? / 16 {
                t.key_quat.push(FQuat {
                    x: data.read_f32()?,
                    y: data.read_f32()?,
                    z: data.read_f32()?,
                    w: data.read_f32()?,
                });
            }
            for _ in 0..r.read_u32()? / 12 {
                t.key_pos.push(read_buf_vector(&mut data)?);
            }
            for _ in 0..r.read_u32()? / 4 {
                t.key_time.push(data.read_f32()?);
            }
            tracks.push(t);
        }
        // Root track: three empty array sizes.
        super::skip_fixed(r, 3, 4)?;
        for ty in &h.flex_types {
            let mut t = empty_track();
            match ty {
                0 => {}
                1 => {
                    r.read_u32()?;
                    t.key_quat.push(quat_no_w(
                        data.read_f32()?,
                        data.read_f32()?,
                        data.read_f32()?,
                    ));
                    for _ in 0..r.read_u32()? / 12 {
                        t.key_pos.push(read_buf_vector(&mut data)?);
                    }
                }
                3 => {
                    for _ in 0..r.read_u32()? / 6 {
                        t.key_quat.push(read_buf_quat48(&mut data)?);
                    }
                    for _ in 0..r.read_u32()? / 12 {
                        t.key_pos.push(read_buf_vector(&mut data)?);
                    }
                    for _ in 0..r.read_u32()? / 2 {
                        t.key_time.push(data.read_i16()? as f32);
                    }
                }
                5 => {
                    for _ in 0..r.read_u32()? / 6 {
                        t.key_quat.push(read_buf_quat48(&mut data)?);
                    }
                    for _ in 0..r.read_u32()? / 2 {
                        t.key_time.push(data.read_i16()? as f32);
                    }
                }
                6 => {
                    r.read_u32()?;
                    t.key_quat.push(read_buf_quat48(&mut data)?);
                    r.read_u32()?;
                    t.key_pos.push(read_buf_vector(&mut data)?);
                }
                7 => {
                    r.read_u32()?;
                    t.key_quat.push(read_buf_quat48(&mut data)?);
                }
                other => {
                    return Err(crate::error::ParseError::Unsupported(format!(
                        "unknown UC2 animation track type {other} at offset {}",
                        r.pos()
                    )))
                }
            }
            tracks.push(t);
        }
        out.push(RawMotionChunk {
            track_time: h.track_time,
            _start_bone: h.start_bone,
            _flags: h.flags,
            _bone_indices: Vec::new(),
            anim_tracks: tracks,
            _root_track: empty_track(),
        });
    }
    Ok(out)
}

fn read_buf_vector(d: &mut crate::binary::BinaryReader<'_>) -> Result<FVector> {
    Ok(FVector {
        x: d.read_f32()?,
        y: d.read_f32()?,
        z: d.read_f32()?,
    })
}

fn read_buf_quat48(d: &mut crate::binary::BinaryReader<'_>) -> Result<FQuat> {
    Ok(quat48(d.read_u16()?, d.read_u16()?, d.read_u16()?))
}

/// Unreal Championship packs keys as shorts: quaternions scaled by 16383,
/// positions by 100 (UEViewer `AnalogTrack::SerializeUC1`).
fn read_uc1_analog_track(r: &mut PkgReader<'_>) -> Result<RawAnalogTrack> {
    let _flags = r.read_u32()?;
    let quat_count = ensure_count(r.read_array_count()?, "key quat")?;
    let mut key_quat = Vec::with_capacity(quat_count.min(4096));
    for _ in 0..quat_count {
        let s = 1.0 / 16383.0;
        key_quat.push(FQuat {
            x: r.read_i16()? as f32 * s,
            y: r.read_i16()? as f32 * s,
            z: r.read_i16()? as f32 * s,
            w: r.read_i16()? as f32 * s,
        });
    }
    let pos_count = ensure_count(r.read_array_count()?, "key pos")?;
    let mut key_pos = Vec::with_capacity(pos_count.min(4096));
    for _ in 0..pos_count {
        key_pos.push(FVector {
            x: r.read_i16()? as f32 / 100.0,
            y: r.read_i16()? as f32 / 100.0,
            z: r.read_i16()? as f32 / 100.0,
        });
    }
    let time_count = ensure_count(r.read_array_count()?, "key time")?;
    let mut key_time = Vec::with_capacity(time_count.min(4096));
    for _ in 0..time_count {
        key_time.push(r.read_f32()?);
    }
    Ok(RawAnalogTrack {
        _flags,
        key_quat,
        key_pos,
        key_time,
    })
}

fn read_anim_seqs(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<RawAnimSeq>> {
    let count = ensure_count(r.read_array_count()?, "anim seqs")?;
    let mut out = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        count,
        r.remaining(),
        16,
    ));
    for _ in 0..count {
        // UE2 reads f28 before the sequence name (version >= 115).
        let _f28 = if r.version >= 115 { r.read_f32()? } else { 0.0 };
        let name = read_fname_text(r, pkg)?;
        let _groups = read_fname_array(r, pkg)?;
        let start_frame = r.read_i32()?;
        let num_frames = r.read_i32()?;
        let notifies = read_notifies(r, pkg)?;
        let rate = r.read_f32()?;
        out.push(RawAnimSeq {
            name,
            _start_frame: start_frame,
            num_frames,
            rate,
            notifies,
        });
    }
    Ok(out)
}

fn read_fname_array(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<String>> {
    let count = ensure_count(r.read_array_count()?, "groups")?;
    let mut out = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        count,
        r.remaining(),
        1,
    ));
    for _ in 0..count {
        out.push(read_fname_text(r, pkg)?);
    }
    Ok(out)
}

fn read_notifies(r: &mut PkgReader<'_>, pkg: &Package) -> Result<Vec<(f32, String)>> {
    let count = ensure_count(r.read_array_count()?, "notifies")?;
    let mut out = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        count,
        r.remaining(),
        5,
    ));
    for _ in 0..count {
        let time = r.read_f32()?;
        // UC2 licensee 1 keeps only the notify object.
        if pkg.header.uses_int32_indices() && pkg.header.licensee_version == 1 {
            let _notify_obj = read_object_ref(r)?;
            out.push((time, String::new()));
            continue;
        }
        let function = read_fname_text(r, pkg)?;
        // UE2 notifies carry a NotifyObj object reference (version >= 112).
        if r.version >= 112 {
            let _notify_obj = read_object_ref(r)?;
        }
        out.push((time, function));
    }
    Ok(out)
}

fn build_sequence(
    seq: &RawAnimSeq,
    motion: &RawMotionChunk,
    ref_bones: &[RawNamedBone],
    skeleton: &IrSkeleton,
) -> IrAnimSequence {
    let mut out = IrAnimSequence::new(seq.name.clone());
    out.rate = seq.rate;
    out.num_frames = seq.num_frames;

    // Notifies are stored as 0..1 fractions; convert to seconds.
    let duration = seq.num_frames as f32 / seq.rate.max(0.001);
    for (time, function) in &seq.notifies {
        out.notifies.push(IrAnimNotify {
            time: time * duration,
            function: function.clone(),
        });
    }

    // KeyTime is in frames; scale by NumFrames/TrackTime then convert to
    // seconds (mirrors UEViewer ConvertAnims + ExportAnimations).
    let time_scale = if motion.track_time > 0.0 {
        seq.num_frames as f32 / motion.track_time
    } else {
        1.0
    };

    for (j, ref_bone) in ref_bones.iter().enumerate() {
        let Some(track) = motion.anim_tracks.get(j) else {
            continue;
        };
        let Some(bone) = skeleton.bone_index(&ref_bone.name) else {
            continue;
        };

        let key_count = track.key_time.len();
        let count = if key_count == 0 { 1 } else { key_count };
        let mut times = Vec::with_capacity(count);
        let mut rotations = Vec::with_capacity(count);
        let mut translations = Vec::with_capacity(count);

        for k in 0..count {
            let frame = if key_count == 0 {
                0.0
            } else {
                track.key_time[k]
            };
            times.push(frame * time_scale / seq.rate.max(0.001));
            if !track.key_quat.is_empty() {
                let q = track.key_quat[k.min(track.key_quat.len() - 1)];
                rotations.push([q.x, q.y, q.z, q.w]);
            }
            if !track.key_pos.is_empty() {
                let p = track.key_pos[k.min(track.key_pos.len() - 1)];
                translations.push([p.x, p.y, p.z]);
            }
        }

        if rotations.is_empty() && translations.is_empty() {
            continue;
        }
        out.tracks.push(IrBoneTrack {
            bone,
            times,
            rotations,
            translations,
        });
    }
    out
}
