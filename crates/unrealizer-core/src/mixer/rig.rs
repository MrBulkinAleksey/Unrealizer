//! Canonical humanoid rig: maps each game's bone names onto one shared set of
//! body landmarks, and each landmark onto a body region.
//!
//! Unreal games disagree on bone names (`Bip01 L UpperArm` in UT99/UT2004
//! Biped rigs, `b_LeftArm` in UT3, `upperarm_l` on the UE4/UE5 mannequin,
//! `nf_b_armupper_L` on some UE5 rigs). The mixer never matches names across
//! games directly: every bone is classified into a [`CanonicalBone`] (or into
//! its nearest classified ancestor), and parts move between skeletons through
//! those landmarks.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::ir::IrSkeleton;

/// A humanoid landmark shared by every supported rig.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CanonicalBone {
    Pelvis,
    /// First spine bone above the pelvis.
    Spine,
    /// Last spine bone below the neck.
    Chest,
    Neck,
    Head,
    LeftClavicle,
    LeftUpperArm,
    LeftForearm,
    LeftHand,
    RightClavicle,
    RightUpperArm,
    RightForearm,
    RightHand,
    LeftThigh,
    LeftCalf,
    LeftFoot,
    LeftToe,
    RightThigh,
    RightCalf,
    RightFoot,
    RightToe,
}

impl CanonicalBone {
    pub const ALL: [CanonicalBone; 21] = [
        CanonicalBone::Pelvis,
        CanonicalBone::Spine,
        CanonicalBone::Chest,
        CanonicalBone::Neck,
        CanonicalBone::Head,
        CanonicalBone::LeftClavicle,
        CanonicalBone::LeftUpperArm,
        CanonicalBone::LeftForearm,
        CanonicalBone::LeftHand,
        CanonicalBone::RightClavicle,
        CanonicalBone::RightUpperArm,
        CanonicalBone::RightForearm,
        CanonicalBone::RightHand,
        CanonicalBone::LeftThigh,
        CanonicalBone::LeftCalf,
        CanonicalBone::LeftFoot,
        CanonicalBone::LeftToe,
        CanonicalBone::RightThigh,
        CanonicalBone::RightCalf,
        CanonicalBone::RightFoot,
        CanonicalBone::RightToe,
    ];

    /// The landmark this one hangs from in the canonical hierarchy.
    pub fn parent(self) -> Option<CanonicalBone> {
        use CanonicalBone::*;
        Some(match self {
            Pelvis => return None,
            Spine => Pelvis,
            Chest => Spine,
            Neck => Chest,
            Head => Neck,
            LeftClavicle | RightClavicle => Chest,
            LeftUpperArm => LeftClavicle,
            LeftForearm => LeftUpperArm,
            LeftHand => LeftForearm,
            RightUpperArm => RightClavicle,
            RightForearm => RightUpperArm,
            RightHand => RightForearm,
            LeftThigh | RightThigh => Pelvis,
            LeftCalf => LeftThigh,
            LeftFoot => LeftCalf,
            LeftToe => LeftFoot,
            RightCalf => RightThigh,
            RightFoot => RightCalf,
            RightToe => RightFoot,
        })
    }

    /// The landmark a limb segment points towards, used to measure its direction.
    pub fn aim_child(self) -> Option<CanonicalBone> {
        use CanonicalBone::*;
        Some(match self {
            Pelvis => Spine,
            Spine => Chest,
            Chest => Neck,
            Neck => Head,
            LeftClavicle => LeftUpperArm,
            LeftUpperArm => LeftForearm,
            LeftForearm => LeftHand,
            RightClavicle => RightUpperArm,
            RightUpperArm => RightForearm,
            RightForearm => RightHand,
            LeftThigh => LeftCalf,
            LeftCalf => LeftFoot,
            LeftFoot => LeftToe,
            RightThigh => RightCalf,
            RightCalf => RightFoot,
            RightFoot => RightToe,
            Head | LeftHand | RightHand | LeftToe | RightToe => return None,
        })
    }

    pub fn region(self) -> BodyRegion {
        use CanonicalBone::*;
        match self {
            Pelvis => BodyRegion::Hips,
            Spine | Chest | LeftClavicle | RightClavicle => BodyRegion::Torso,
            Neck | Head => BodyRegion::Head,
            LeftUpperArm | LeftForearm => BodyRegion::LeftArm,
            RightUpperArm | RightForearm => BodyRegion::RightArm,
            LeftHand => BodyRegion::LeftHand,
            RightHand => BodyRegion::RightHand,
            LeftThigh | LeftCalf => BodyRegion::LeftLeg,
            RightThigh | RightCalf => BodyRegion::RightLeg,
            LeftFoot | LeftToe => BodyRegion::LeftFoot,
            RightFoot | RightToe => BodyRegion::RightFoot,
        }
    }
}

/// A swappable slice of the body. Every triangle of a character belongs to
/// exactly one region (the one its vertices are mostly skinned to).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyRegion {
    Head,
    Torso,
    Hips,
    LeftArm,
    RightArm,
    LeftHand,
    RightHand,
    LeftLeg,
    RightLeg,
    LeftFoot,
    RightFoot,
}

impl BodyRegion {
    pub const ALL: [BodyRegion; 11] = [
        BodyRegion::Head,
        BodyRegion::Torso,
        BodyRegion::Hips,
        BodyRegion::LeftArm,
        BodyRegion::RightArm,
        BodyRegion::LeftHand,
        BodyRegion::RightHand,
        BodyRegion::LeftLeg,
        BodyRegion::RightLeg,
        BodyRegion::LeftFoot,
        BodyRegion::RightFoot,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
}

/// Split a bone name into lowercase words on separators, camelCase humps and
/// letter/digit boundaries: `b_LeftForeArm` -> `[b, left, fore, arm]`.
pub(crate) fn tokenize(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            prev = None;
            continue;
        }
        if let Some(p) = prev {
            let hump = p.is_ascii_lowercase() && c.is_ascii_uppercase();
            let digit_edge = p.is_ascii_alphabetic() && c.is_ascii_digit();
            if (hump || digit_edge) && !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c.to_ascii_lowercase());
        prev = Some(c);
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

/// What one bone name says about itself, before structural resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NameClass {
    Spine,
    Bone(CanonicalBone),
}

fn classify_name(name: &str) -> Option<NameClass> {
    use CanonicalBone::*;
    let mut tokens = tokenize(name);
    let mut side = None;
    tokens.retain(|t| match t.as_str() {
        "l" | "left" => {
            side = Some(Side::Left);
            false
        }
        "r" | "right" => {
            side = Some(Side::Right);
            false
        }
        _ => true,
    });
    // Try the longest token suffix first so rig prefixes (`bip01`, `b`, `nf`,
    // `mixamorig`) fall away: [nf, b, arm, upper] -> "armupper".
    for start in 0..tokens.len() {
        let core: String = tokens[start..].concat();
        if core.starts_with("spine") && core[5..].chars().all(|c| c.is_ascii_digit()) {
            return Some(NameClass::Spine);
        }
        let stem = core.trim_end_matches(|c: char| c.is_ascii_digit());
        let sided = |l: CanonicalBone, r: CanonicalBone| match side {
            Some(Side::Left) => Some(NameClass::Bone(l)),
            Some(Side::Right) => Some(NameClass::Bone(r)),
            None => None,
        };
        let hit = match stem {
            "pelvis" | "hips" | "hip" => Some(NameClass::Bone(Pelvis)),
            "neck" => Some(NameClass::Bone(Neck)),
            "head" => Some(NameClass::Bone(Head)),
            "clavicle" | "shoulder" | "collar" => sided(LeftClavicle, RightClavicle),
            "upperarm" | "armupper" | "uparm" | "arm" => sided(LeftUpperArm, RightUpperArm),
            "forearm" | "lowerarm" | "armlower" => sided(LeftForearm, RightForearm),
            "hand" => sided(LeftHand, RightHand),
            "thigh" | "upperleg" | "legupper" | "upleg" => sided(LeftThigh, RightThigh),
            "calf" | "lowerleg" | "leglower" | "shin" | "leg" => sided(LeftCalf, RightCalf),
            "foot" | "ankle" => sided(LeftFoot, RightFoot),
            "toe" | "toebase" | "ball" | "toes" => sided(LeftToe, RightToe),
            _ => None,
        };
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// The resolved landmark map of one skeleton.
#[derive(Debug, Clone, PartialEq)]
pub struct RigMap {
    /// Landmark -> bone index in the skeleton.
    pub landmarks: HashMap<CanonicalBone, usize>,
    /// Per bone: the landmark of the bone itself or of its nearest classified
    /// ancestor (`None` above the pelvis, e.g. a root/origin bone).
    pub bone_landmark: Vec<Option<CanonicalBone>>,
}

impl RigMap {
    /// Classify every bone of `skeleton`. `overrides` maps exact bone names to
    /// landmarks for rigs the name rules get wrong; it wins over the rules.
    pub fn build(skeleton: &IrSkeleton, overrides: &HashMap<String, CanonicalBone>) -> RigMap {
        let n = skeleton.bones.len();
        let depth = bone_depths(skeleton);
        let mut landmarks: HashMap<CanonicalBone, usize> = HashMap::new();
        let mut spine_bones = Vec::new();

        let claim = |landmarks: &mut HashMap<CanonicalBone, usize>, c: CanonicalBone, i: usize| {
            // Two bones named "hand": the shallower one is the real joint
            // (UT2004 has both `Bip01 L Clavicle` and a `Bone_L_shoulder` helper).
            match landmarks.get(&c) {
                Some(&j) if depth[j] <= depth[i] => {}
                _ => {
                    landmarks.insert(c, i);
                }
            }
        };

        for (i, bone) in skeleton.bones.iter().enumerate() {
            if let Some(&c) = overrides.get(&bone.name) {
                landmarks.insert(c, i);
                continue;
            }
            match classify_name(&bone.name) {
                Some(NameClass::Bone(c)) if !overrides.values().any(|&o| o == c) => {
                    claim(&mut landmarks, c, i)
                }
                Some(NameClass::Spine) => spine_bones.push(i),
                _ => {}
            }
        }

        // Spine chains have 1-5 bones depending on the rig; keep the first
        // as Spine and the one under the neck as Chest.
        spine_bones.sort_by_key(|&i| depth[i]);
        if !overrides.values().any(|&o| o == CanonicalBone::Spine) {
            if let Some(&first) = spine_bones.first() {
                landmarks.insert(CanonicalBone::Spine, first);
            }
        }
        if !overrides.values().any(|&o| o == CanonicalBone::Chest) {
            let neck_parent = landmarks
                .get(&CanonicalBone::Neck)
                .map(|&neck| skeleton.bones[neck].parent)
                .filter(|&p| p >= 0)
                .map(|p| p as usize);
            let chest = neck_parent
                .filter(|p| spine_bones.contains(p))
                .or_else(|| spine_bones.last().copied());
            if let Some(chest) = chest.filter(|&c| Some(&c) != landmarks.get(&CanonicalBone::Spine))
            {
                landmarks.insert(CanonicalBone::Chest, chest);
            }
        }

        let mut own: Vec<Option<CanonicalBone>> = vec![None; n];
        for (&c, &i) in &landmarks {
            own[i] = Some(c);
        }
        let mut bone_landmark = vec![None; n];
        for i in 0..n {
            // Bones are stored parent-first, so a parent is always resolved.
            bone_landmark[i] = own[i].or_else(|| {
                let p = skeleton.bones[i].parent;
                if p >= 0 && (p as usize) < i {
                    bone_landmark[p as usize]
                } else {
                    None
                }
            });
            // Spine bones between Spine and Chest are torso.
            if bone_landmark[i].is_none() && spine_bones.contains(&i) {
                bone_landmark[i] = Some(CanonicalBone::Spine);
            }
        }

        RigMap {
            landmarks,
            bone_landmark,
        }
    }

    /// The body region of a bone (via its landmark). Bones above the pelvis
    /// (root/origin) count as hips.
    pub fn bone_region(&self, bone: usize) -> BodyRegion {
        self.bone_landmark
            .get(bone)
            .copied()
            .flatten()
            .map(CanonicalBone::region)
            .unwrap_or(BodyRegion::Hips)
    }

    /// The bone for `landmark`, or for its nearest canonical ancestor that the
    /// rig has.
    pub fn bone_for(&self, landmark: CanonicalBone) -> Option<usize> {
        let mut cur = Some(landmark);
        while let Some(c) = cur {
            if let Some(&i) = self.landmarks.get(&c) {
                return Some(i);
            }
            cur = c.parent();
        }
        None
    }

    /// Landmarks the mixer cannot work without.
    pub fn missing_core(&self) -> Vec<CanonicalBone> {
        [CanonicalBone::Pelvis, CanonicalBone::Head]
            .into_iter()
            .filter(|c| !self.landmarks.contains_key(c))
            .collect()
    }
}

fn bone_depths(skeleton: &IrSkeleton) -> Vec<usize> {
    let mut depth = vec![0usize; skeleton.bones.len()];
    for (i, bone) in skeleton.bones.iter().enumerate() {
        if bone.parent >= 0 && (bone.parent as usize) < i {
            depth[i] = depth[bone.parent as usize] + 1;
        }
    }
    depth
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::IrBone;
    use CanonicalBone::*;

    fn class(name: &str) -> Option<CanonicalBone> {
        match classify_name(name) {
            Some(NameClass::Bone(c)) => Some(c),
            _ => None,
        }
    }

    #[test]
    fn biped_names_ut99_ut2004() {
        assert_eq!(class("Bip01 Pelvis"), Some(Pelvis));
        assert_eq!(class("Bip01 L UpperArm"), Some(LeftUpperArm));
        assert_eq!(class("bip01 l hand"), Some(LeftHand));
        assert_eq!(class("Bip01 R Forearm"), Some(RightForearm));
        assert_eq!(class("Bip01 R Calf"), Some(RightCalf));
        assert_eq!(class("Bip01 L Toe0"), Some(LeftToe));
        assert_eq!(class("Bip01 Head"), Some(Head));
        assert_eq!(class("Bip01 Ponytail1"), None);
        assert_eq!(class("Bone_weapon"), None);
        assert_eq!(classify_name("bip01 Spine2"), Some(NameClass::Spine));
    }

    #[test]
    fn ut3_and_mixamo_style_names() {
        assert_eq!(class("b_LeftArm"), Some(LeftUpperArm));
        assert_eq!(class("b_LeftForeArm"), Some(LeftForearm));
        assert_eq!(class("b_RightLegUpper"), Some(RightThigh));
        assert_eq!(class("b_RightLeg"), Some(RightCalf));
        assert_eq!(class("b_LeftAnkle"), Some(LeftFoot));
        assert_eq!(class("b_LeftArmRoll"), None);
        assert_eq!(class("mixamorig:LeftUpLeg"), Some(LeftThigh));
        assert_eq!(class("mixamorig:RightToeBase"), Some(RightToe));
    }

    #[test]
    fn ue4_ue5_names() {
        assert_eq!(class("upperarm_l"), Some(LeftUpperArm));
        assert_eq!(class("lowerarm_r"), Some(RightForearm));
        assert_eq!(class("upperarm_twist_01_l"), None);
        assert_eq!(class("neck_01"), Some(Neck));
        assert_eq!(class("ball_l"), Some(LeftToe));
        assert_eq!(class("nf_b_armupper_L"), Some(LeftUpperArm));
        assert_eq!(class("nf_b_leglower_R"), Some(RightCalf));
        assert_eq!(class("nf_b_shoulder_L"), Some(LeftClavicle));
        assert_eq!(class("nf_b_foot_L_end"), None);
        assert_eq!(classify_name("spine_03"), Some(NameClass::Spine));
    }

    fn chain(names: &[(&str, i32)]) -> IrSkeleton {
        let mut s = IrSkeleton::new();
        for (n, p) in names {
            s.add_bone(IrBone::new(*n, *p));
        }
        s
    }

    #[test]
    fn spine_chain_resolves_first_and_last() {
        let s = chain(&[
            ("root", -1),
            ("pelvis", 0),
            ("spine_01", 1),
            ("spine_02", 2),
            ("spine_03", 3),
            ("neck_01", 4),
            ("head", 5),
            ("ponytail", 6),
        ]);
        let rig = RigMap::build(&s, &HashMap::new());
        assert_eq!(rig.landmarks[&Spine], 2);
        assert_eq!(rig.landmarks[&Chest], 4);
        assert_eq!(rig.bone_landmark[3], Some(Spine));
        assert_eq!(rig.bone_region(7), BodyRegion::Head);
        assert_eq!(rig.bone_region(0), BodyRegion::Hips);
        assert!(rig.missing_core().is_empty());
    }

    #[test]
    fn shallowest_duplicate_wins_and_overrides_apply() {
        let s = chain(&[
            ("Bip01 Pelvis", -1),
            ("Bip01 L Clavicle", 0),
            ("Bone_L_shoulder", 1),
            ("weird_thing", 0),
        ]);
        let rig = RigMap::build(&s, &HashMap::new());
        assert_eq!(rig.landmarks[&LeftClavicle], 1);
        let overrides = HashMap::from([("weird_thing".to_string(), Head)]);
        let rig = RigMap::build(&s, &overrides);
        assert_eq!(rig.landmarks[&Head], 3);
        assert_eq!(rig.bone_for(LeftHand), Some(1));
    }
}
