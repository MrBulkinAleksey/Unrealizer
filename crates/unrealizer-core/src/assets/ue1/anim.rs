//! UE1 `UMeshAnimation` deserialization (UEViewer `UnAnim2.cpp` /
//! `UnMesh2.h`): raw per-bone keyframe tracks (`AnalogTrack`), grouped by
//! `MotionChunk` and sliced into sequences by `FMeshAnimSeq`.

use crate::assets::common::{export_reader, FQuat, PkgReader};
use crate::error::Result;
use crate::ir::{IrAnimNotify, IrAnimSequence, IrBoneTrack, IrSkeleton};
use crate::package::primitives::FVector;
use crate::package::{ExportEntry, Package};

use super::{ensure_count, read_fname_text, skip_property_list};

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

/// Parse a UE1 `UMeshAnimation` export into animation IR, mapped onto the given
/// skeleton by bone name.
pub(super) fn parse_animations(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    skeleton: &IrSkeleton,
) -> Result<Vec<IrAnimSequence>> {
    let mut r = export_reader(pkg, export, data)?;
    skip_property_list(&mut r, pkg)?;

    // UE1 UMeshAnimation has no `Version` field (UE2+ only).
    let ref_bones = read_ref_bones(&mut r, pkg)?;
    let moves = read_moves(&mut r)?;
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
    let _flags = r.read_u32()?;
    let quat_count = ensure_count(r.read_array_count()?, "key quat")?;
    let mut key_quat = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        quat_count,
        r.remaining(),
        16,
    ));
    for _ in 0..quat_count {
        key_quat.push(r.read_fquat()?);
    }
    let pos_count = ensure_count(r.read_array_count()?, "key pos")?;
    let mut key_pos = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        pos_count,
        r.remaining(),
        12,
    ));
    for _ in 0..pos_count {
        key_pos.push(r.read_fvector()?);
    }
    let time_count = ensure_count(r.read_array_count()?, "key time")?;
    let mut key_time = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
        time_count,
        r.remaining(),
        4,
    ));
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
        let name = read_fname_text(r, pkg)?;
        let _group = read_fname_text(r, pkg)?; // UE1 stores a single group FName
        let start_frame = r.read_i32()?;
        let num_frames = r.read_i32()?;
        let notify_count = ensure_count(r.read_array_count()?, "notifies")?;
        let mut notifies = Vec::with_capacity(crate::assets::common::safe_vec_capacity(
            notify_count,
            r.remaining(),
            5,
        ));
        for _ in 0..notify_count {
            let time = r.read_f32()?;
            let function = read_fname_text(r, pkg)?;
            notifies.push((time, function));
        }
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

    // KeyTime is in frames; scale by NumFrames/TrackTime then convert to seconds.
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
        let count = if key_count == 0 {
            track.key_quat.len().max(track.key_pos.len()).max(1)
        } else {
            key_count
        };
        let mut times = Vec::with_capacity(count);
        let mut rotations = Vec::with_capacity(count);
        let mut translations = Vec::with_capacity(count);

        for k in 0..count {
            let t = if key_count == 0 {
                k as f32 / seq.rate.max(0.001)
            } else {
                track.key_time[k] * time_scale / seq.rate.max(0.001)
            };
            times.push(t);
            if !track.key_quat.is_empty() {
                rotations.push(track.key_quat[k.min(track.key_quat.len() - 1)].into());
            }
            if !track.key_pos.is_empty() {
                translations.push(track.key_pos[k.min(track.key_pos.len() - 1)].into());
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

impl From<FQuat> for [f32; 4] {
    fn from(q: FQuat) -> Self {
        // UE1 X-mirror for animation quaternions (UEViewer UMeshAnimation::Upgrade).
        [-q.x, q.y, q.z, -q.w]
    }
}

impl From<FVector> for [f32; 3] {
    fn from(v: FVector) -> Self {
        // UE1 X-mirror for animation positions.
        [-v.x, v.y, v.z]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::IrBone;

    #[test]
    fn build_sequence_generates_uniform_times_when_key_time_is_empty() {
        let mut skeleton = IrSkeleton::new();
        skeleton.add_bone(IrBone {
            name: "Root".into(),
            parent: -1,
            bind_translation: [0.0; 3],
            bind_rotation: [0.0, 0.0, 0.0, 1.0],
            bind_scale: [1.0; 3],
        });
        let seq = RawAnimSeq {
            name: "Idle".into(),
            _start_frame: 0,
            num_frames: 2,
            rate: 10.0,
            notifies: Vec::new(),
        };
        let motion = RawMotionChunk {
            track_time: 2.0,
            _start_bone: 0,
            _flags: 0,
            _bone_indices: Vec::new(),
            anim_tracks: vec![RawAnalogTrack {
                _flags: 0,
                key_quat: vec![
                    FQuat {
                        x: 0.0,
                        y: 0.0,
                        z: 0.0,
                        w: 1.0,
                    },
                    FQuat {
                        x: 0.0,
                        y: 0.5,
                        z: 0.0,
                        w: 0.866,
                    },
                ],
                key_pos: Vec::new(),
                key_time: Vec::new(),
            }],
            _root_track: RawAnalogTrack {
                _flags: 0,
                key_quat: Vec::new(),
                key_pos: Vec::new(),
                key_time: Vec::new(),
            },
        };
        let out = build_sequence(
            &seq,
            &motion,
            &[RawNamedBone {
                name: "Root".into(),
                _flags: 0,
                _parent: -1,
            }],
            &skeleton,
        );
        assert_eq!(out.tracks.len(), 1);
        assert_eq!(out.tracks[0].times, vec![0.0, 0.1]);
        assert_eq!(out.tracks[0].rotations.len(), 2);
    }
}
