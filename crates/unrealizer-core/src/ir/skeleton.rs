//! Canonical skeleton IR: bone names, parent indices, and bind-pose transforms.
//!
//! Bind poses are stored in **local space** (relative to the parent bone), the
//! same convention Unreal uses for `FMeshBone.BonePos` (UE1-3) and
//! `FReferenceSkeleton.RefBonePose` (UE4/5). Handedness and unit conversion are
//! the reader's responsibility; IR is always canonical (UE3+ left-handed, Z-up).

use std::collections::HashMap;

use super::math::{compose, mat4_mul, IDENTITY};

/// One bone in the skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct IrBone {
    pub name: String,
    /// Parent bone index, or -1 for the root bone.
    pub parent: i32,
    /// Bind-pose translation (local, relative to parent).
    pub bind_translation: [f32; 3],
    /// Bind-pose rotation as a quaternion `(x, y, z, w)`, local.
    pub bind_rotation: [f32; 4],
    /// Bind-pose scale (UE4/5; 1.0 for UE1-3, which store no scale).
    pub bind_scale: [f32; 3],
}

impl IrBone {
    pub fn new(name: impl Into<String>, parent: i32) -> Self {
        IrBone {
            name: name.into(),
            parent,
            bind_translation: [0.0, 0.0, 0.0],
            bind_rotation: [0.0, 0.0, 0.0, 1.0],
            bind_scale: [1.0, 1.0, 1.0],
        }
    }
}

/// An ordered bone hierarchy with name lookup.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct IrSkeleton {
    pub bones: Vec<IrBone>,
    name_to_index: HashMap<String, usize>,
}

impl IrSkeleton {
    pub fn new() -> Self {
        IrSkeleton {
            bones: Vec::new(),
            name_to_index: HashMap::new(),
        }
    }

    pub fn add_bone(&mut self, bone: IrBone) -> usize {
        let index = self.bones.len();
        self.name_to_index.insert(bone.name.clone(), index);
        self.bones.push(bone);
        index
    }

    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.name_to_index.get(name).copied()
    }

    pub fn bone_count(&self) -> usize {
        self.bones.len()
    }

    pub fn root_indices(&self) -> Vec<usize> {
        self.bones
            .iter()
            .enumerate()
            .filter(|(_, b)| b.parent < 0)
            .map(|(i, _)| i)
            .collect()
    }

    /// Direct child indices for each bone.
    pub fn child_indices(&self) -> Vec<Vec<usize>> {
        let mut children = vec![Vec::new(); self.bones.len()];
        for (i, bone) in self.bones.iter().enumerate() {
            if bone.parent >= 0 && (bone.parent as usize) < self.bones.len() {
                children[bone.parent as usize].push(i);
            }
        }
        children
    }

    /// Local (parent-relative) bind transform of each bone as a 4x4 matrix.
    pub fn local_bind_matrices(&self) -> Vec<[f32; 16]> {
        self.bones
            .iter()
            .map(|b| compose(b.bind_translation, b.bind_rotation, b.bind_scale))
            .collect()
    }

    /// Global (skeleton-space) bind transform of each bone as a 4x4 matrix.
    pub fn global_bind_matrices(&self) -> Vec<[f32; 16]> {
        let local = self.local_bind_matrices();
        let mut global = vec![IDENTITY; self.bones.len()];
        for (i, bone) in self.bones.iter().enumerate() {
            let parent = if bone.parent >= 0 && (bone.parent as usize) < i {
                global[bone.parent as usize]
            } else {
                IDENTITY
            };
            global[i] = mat4_mul(parent, local[i]);
        }
        global
    }
}
