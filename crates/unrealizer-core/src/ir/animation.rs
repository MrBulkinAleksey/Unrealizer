//! Canonical animation IR: raw, uncompressed per-bone keyframe tracks.
//!
//! Per `shared/conversion-rules.md`, animations are always decompressed to raw
//! keyframes in IR; re-compression happens only when writing a target package.
//! Tracks are **local** (parent-relative) transforms, matching Unreal's raw
//! animation storage and glTF's node animation channels.

/// Per-bone keyframe track.
#[derive(Debug, Clone, PartialEq)]
pub struct IrBoneTrack {
    /// Index into `IrSkeleton.bones`.
    pub bone: usize,
    /// Time (or frame) of each key.
    pub times: Vec<f32>,
    /// Rotation key per sample, quaternion `(x, y, z, w)`.
    pub rotations: Vec<[f32; 4]>,
    /// Translation key per sample.
    pub translations: Vec<[f32; 3]>,
}

impl IrBoneTrack {
    pub fn new(bone: usize) -> Self {
        IrBoneTrack {
            bone,
            times: Vec::new(),
            rotations: Vec::new(),
            translations: Vec::new(),
        }
    }

    pub fn key_count(&self) -> usize {
        self.times.len()
    }
}

/// An animation notify/event marker.
#[derive(Debug, Clone, PartialEq)]
pub struct IrAnimNotify {
    /// Time of the notify, in seconds.
    pub time: f32,
    /// Called function / notify name.
    pub function: String,
}

/// A named animation sequence over a skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct IrAnimSequence {
    pub name: String,
    /// Playback rate in frames per second (UE convention).
    pub rate: f32,
    /// Number of frames in the sequence.
    pub num_frames: i32,
    /// One track per animated bone (tracks with zero keys are omitted).
    pub tracks: Vec<IrBoneTrack>,
    /// Notifies/events (times are converted to seconds).
    pub notifies: Vec<IrAnimNotify>,
}

impl IrAnimSequence {
    pub fn new(name: impl Into<String>) -> Self {
        IrAnimSequence {
            name: name.into(),
            rate: 30.0,
            num_frames: 0,
            tracks: Vec::new(),
            notifies: Vec::new(),
        }
    }
}
