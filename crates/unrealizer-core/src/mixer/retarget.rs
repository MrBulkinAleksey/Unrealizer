//! Rebinds a part's vertices from its source skeleton onto a target skeleton.
//!
//! Bone local axes differ between rigs (Biped, UT3, UE mannequin), so the
//! retarget never trusts bone rotations. It works from landmark *positions*:
//!
//! 1. A body frame per rig (pelvis origin; up = pelvis->head; side = right->left
//!    shoulder) aligns the source's mesh space with the target's, and a uniform
//!    scale matches pelvis->head height. This absorbs UE1/2's X-up meshes vs
//!    UE3+'s Z-up meshes and Unreal-unit differences between games.
//! 2. Per landmark, a swing rotation turns the source segment direction (e.g.
//!    upper arm -> forearm) onto the target's, so an A-pose arm lands on a
//!    T-pose arm, and the segment is moved onto the target joint.
//! 3. Each vertex blends its influences' landmark transforms (linear blend
//!    skinning of the bind-pose delta) and is re-weighted to target bones.

use std::collections::HashMap;

use super::rig::{CanonicalBone, RigMap};
use crate::error::{ParseError, Result};
use crate::ir::{IrCharacter, IrInfluence, IrSkeleton, IrVertex};

type V3 = [f32; 3];
/// Row-major 3x3.
type M3 = [[f32; 3]; 3];

const M3_IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn normalize(a: V3) -> Option<V3> {
    let l = len(a);
    (l > 1e-6).then(|| scale(a, 1.0 / l))
}
fn mul(m: &M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}
fn mat_mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

/// Rotation taking unit vector `from` onto unit vector `to` (shortest arc).
fn swing(from: V3, to: V3) -> M3 {
    let c = dot(from, to).clamp(-1.0, 1.0);
    let axis = cross(from, to);
    let s = len(axis);
    let axis = if s < 1e-6 {
        if c > 0.0 {
            return M3_IDENTITY;
        }
        // Opposite directions: turn 180 degrees about any perpendicular.
        let helper = if from[0].abs() < 0.9 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 1.0, 0.0]
        };
        normalize(cross(from, helper)).unwrap_or([0.0, 0.0, 1.0])
    } else {
        scale(axis, 1.0 / s)
    };
    let (x, y, z) = (axis[0], axis[1], axis[2]);
    let sin = s.min(1.0);
    let t = 1.0 - c;
    [
        [t * x * x + c, t * x * y - sin * z, t * x * z + sin * y],
        [t * x * y + sin * z, t * y * y + c, t * y * z - sin * x],
        [t * x * z - sin * y, t * y * z + sin * x, t * z * z + c],
    ]
}

/// Pelvis origin, orientation and pelvis->head height of a rig.
struct BodyFrame {
    origin: V3,
    /// Rows are the frame axes (side, up, forward) in mesh space.
    axes: M3,
    height: f32,
}

/// How an IR skeleton's bind rotations are stored.
///
/// The UE1-3 readers keep Unreal's legacy `FMeshBone` quaternions, which are
/// inverted for every bone but the root (the glTF exporter compensates on
/// write); the UE5 reader stores standard rotations. Composing a legacy
/// skeleton as if it were standard puts the bones nowhere near the mesh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindConvention {
    Standard,
    LegacyUnreal,
}

impl BindConvention {
    /// Pick the convention under which skinned vertices sit closest to their
    /// strongest bone. Characters without skinned vertices are `Standard`.
    pub fn detect(character: &IrCharacter) -> BindConvention {
        let skel = &character.skeleton;
        let score = |conv: BindConvention| -> Option<f32> {
            let pos = bind_positions(skel, conv);
            let mut total = 0.0f32;
            let mut n = 0usize;
            for v in character.mesh.vertices.iter().step_by(7) {
                let Some(p) = v.influences.first().and_then(|i| pos.get(i.bone as usize)) else {
                    continue;
                };
                total += len(sub(v.position, *p));
                n += 1;
            }
            (n > 0).then(|| total / n as f32)
        };
        match (
            score(BindConvention::Standard),
            score(BindConvention::LegacyUnreal),
        ) {
            (Some(std), Some(legacy)) if legacy < std => BindConvention::LegacyUnreal,
            _ => BindConvention::Standard,
        }
    }
}

/// Skeleton-space bind position of every bone under `convention`.
pub fn bind_positions(skeleton: &IrSkeleton, convention: BindConvention) -> Vec<V3> {
    let globals = match convention {
        BindConvention::Standard => skeleton.global_bind_matrices(),
        BindConvention::LegacyUnreal => {
            let mut s = skeleton.clone();
            for b in s.bones.iter_mut().filter(|b| b.parent >= 0) {
                let q = &mut b.bind_rotation;
                *q = [-q[0], -q[1], -q[2], q[3]];
            }
            s.global_bind_matrices()
        }
    };
    globals.iter().map(|m| [m[12], m[13], m[14]]).collect()
}

/// A skeleton with its landmarks and bind positions resolved.
pub struct PosedRig<'a> {
    pub skeleton: &'a IrSkeleton,
    pub rig: RigMap,
    pub positions: Vec<V3>,
}

impl<'a> PosedRig<'a> {
    pub fn new(skeleton: &'a IrSkeleton, rig: RigMap, convention: BindConvention) -> Self {
        PosedRig {
            skeleton,
            rig,
            positions: bind_positions(skeleton, convention),
        }
    }
}

fn body_frame(rig: &RigMap, pos: &[V3], who: &str) -> Result<BodyFrame> {
    use CanonicalBone::*;
    let at = |c: CanonicalBone| rig.landmarks.get(&c).map(|&i| pos[i]);
    let (Some(pelvis), Some(head)) = (at(Pelvis), at(Head)) else {
        return Err(ParseError::Unsupported(format!(
            "{who}: skeleton has no recognizable pelvis/head bones; add bone_overrides"
        )));
    };
    let up_vec = sub(head, pelvis);
    let height = len(up_vec);
    let up = normalize(up_vec)
        .ok_or_else(|| ParseError::Unsupported(format!("{who}: pelvis and head bones coincide")))?;
    let lateral = [
        (LeftUpperArm, RightUpperArm),
        (LeftClavicle, RightClavicle),
        (LeftThigh, RightThigh),
        (LeftHand, RightHand),
    ]
    .into_iter()
    .find_map(|(l, r)| Some(sub(at(l)?, at(r)?)))
    .ok_or_else(|| {
        ParseError::Unsupported(format!("{who}: no left/right bone pair to orient the body"))
    })?;
    let side = normalize(sub(lateral, scale(up, dot(lateral, up)))).ok_or_else(|| {
        ParseError::Unsupported(format!("{who}: left/right bones lie on the spine axis"))
    })?;
    let forward = cross(up, side);
    Ok(BodyFrame {
        origin: pelvis,
        axes: [side, up, forward],
        height,
    })
}

/// One landmark's bind-pose rebind: `x -> origin_t + target + stretch(rot * (align(x) - source))`.
#[derive(Clone, Copy)]
struct LandmarkXform {
    source: V3,
    target: V3,
    rot: M3,
    /// Unit segment direction in target space, and the factor that stretches
    /// geometry along it so the source segment length matches the target's.
    axis: V3,
    stretch: f32,
}

impl LandmarkXform {
    fn apply(&self, aligned: V3) -> V3 {
        let rel = mul(&self.rot, sub(aligned, self.source));
        let along = dot(rel, self.axis);
        add(
            self.target,
            add(rel, scale(self.axis, along * (self.stretch - 1.0))),
        )
    }
}

/// Rebinds vertices from one skeleton to another.
pub struct Retargeter {
    src_origin: V3,
    tgt_origin: V3,
    /// Source mesh space -> target mesh space orientation.
    align: M3,
    scale: f32,
    xforms: HashMap<CanonicalBone, LandmarkXform>,
    /// Per source bone: the landmark whose transform moves it.
    src_bone_xform: Vec<Option<CanonicalBone>>,
    /// Per source bone: the target bone its weights move to.
    bone_remap: Vec<u32>,
}

impl Retargeter {
    pub fn new(source: &PosedRig, target: &PosedRig) -> Result<Retargeter> {
        let (src, src_rig, src_pos) = (source.skeleton, &source.rig, &source.positions);
        let (tgt, tgt_rig, tgt_pos) = (target.skeleton, &target.rig, &target.positions);
        let fs = body_frame(src_rig, src_pos, "source")?;
        let ft = body_frame(tgt_rig, tgt_pos, "target")?;
        // align = Ft^T * Fs: express in the source frame, re-emit in the target's.
        let ft_t = [
            [ft.axes[0][0], ft.axes[1][0], ft.axes[2][0]],
            [ft.axes[0][1], ft.axes[1][1], ft.axes[2][1]],
            [ft.axes[0][2], ft.axes[1][2], ft.axes[2][2]],
        ];
        let align = mat_mul(&ft_t, &fs.axes);
        let s = ft.height / fs.height;
        let to_aligned = |p: V3| scale(mul(&align, sub(p, fs.origin)), s);

        let shared = |c: CanonicalBone| -> Option<(V3, V3)> {
            let si = *src_rig.landmarks.get(&c)?;
            let ti = *tgt_rig.landmarks.get(&c)?;
            Some((to_aligned(src_pos[si]), sub(tgt_pos[ti], ft.origin)))
        };

        let mut xforms = HashMap::new();
        for c in CanonicalBone::ALL {
            let Some((source, target)) = shared(c) else {
                continue;
            };
            // Segment direction: towards the aim child (stretched to the
            // target's segment length), else from the parent (rigid).
            let aimed = c
                .aim_child()
                .and_then(shared)
                .map(|(sc, tc)| (sub(sc, source), sub(tc, target), true));
            let dirs = aimed.or_else(|| {
                c.parent()
                    .and_then(shared)
                    .map(|(sp, tp)| (sub(source, sp), sub(target, tp), false))
            });
            let mut xf = LandmarkXform {
                source,
                target,
                rot: M3_IDENTITY,
                axis: [0.0, 0.0, 1.0],
                stretch: 1.0,
            };
            if let Some((ds, dt, stretchable)) = dirs {
                if let (Some(us), Some(ut)) = (normalize(ds), normalize(dt)) {
                    xf.rot = swing(us, ut);
                    xf.axis = ut;
                    if stretchable {
                        xf.stretch = (len(dt) / len(ds)).clamp(0.5, 2.0);
                    }
                }
            }
            xforms.insert(c, xf);
        }

        let resolve = |c: Option<CanonicalBone>| {
            let mut cur = c.or(Some(CanonicalBone::Pelvis));
            while let Some(c) = cur {
                if xforms.contains_key(&c) {
                    return Some(c);
                }
                cur = c.parent();
            }
            None
        };
        let src_bone_xform = src_rig.bone_landmark.iter().map(|&c| resolve(c)).collect();

        let tgt_fallback = tgt_rig
            .landmarks
            .get(&CanonicalBone::Pelvis)
            .copied()
            .unwrap_or(0);
        let bone_remap = src
            .bones
            .iter()
            .enumerate()
            .map(|(i, bone)| {
                tgt.bone_index(&bone.name)
                    .or_else(|| src_rig.bone_landmark[i].and_then(|c| tgt_rig.bone_for(c)))
                    .unwrap_or(tgt_fallback) as u32
            })
            .collect();

        Ok(Retargeter {
            src_origin: fs.origin,
            tgt_origin: ft.origin,
            align,
            scale: s,
            xforms,
            src_bone_xform,
            bone_remap,
        })
    }

    /// Uniform scale applied to source geometry (target height / source height).
    pub fn scale(&self) -> f32 {
        self.scale
    }

    fn xform_for(&self, bone: u32) -> Option<&LandmarkXform> {
        let c = self.src_bone_xform.get(bone as usize).copied().flatten()?;
        self.xforms.get(&c)
    }

    /// Move one vertex from source bind pose to target bind pose and remap its
    /// influences to target bones.
    pub fn retarget_vertex(&self, v: &IrVertex) -> IrVertex {
        let aligned = scale(
            mul(&self.align, sub(v.position, self.src_origin)),
            self.scale,
        );
        let aligned_n = mul(&self.align, v.normal);

        let mut pos = [0.0f32; 3];
        let mut nrm = [0.0f32; 3];
        let mut total = 0.0f32;
        for inf in &v.influences {
            let Some(x) = self.xform_for(inf.bone) else {
                continue;
            };
            pos = add(pos, scale(x.apply(aligned), inf.weight));
            nrm = add(nrm, scale(mul(&x.rot, aligned_n), inf.weight));
            total += inf.weight;
        }
        let (pos, nrm) = if total > 1e-6 {
            (scale(pos, 1.0 / total), nrm)
        } else {
            // Unskinned vertex: follow the pelvis.
            match self.xforms.get(&CanonicalBone::Pelvis) {
                Some(x) => (x.apply(aligned), mul(&x.rot, aligned_n)),
                None => (aligned, aligned_n),
            }
        };

        let mut influences: Vec<IrInfluence> = Vec::with_capacity(v.influences.len());
        for inf in &v.influences {
            let bone = self.bone_remap.get(inf.bone as usize).copied().unwrap_or(0);
            match influences.iter_mut().find(|i| i.bone == bone) {
                Some(existing) => existing.weight += inf.weight,
                None => influences.push(IrInfluence {
                    bone,
                    weight: inf.weight,
                }),
            }
        }
        influences.sort_by(|a, b| b.weight.total_cmp(&a.weight));
        influences.truncate(8);
        let sum: f32 = influences.iter().map(|i| i.weight).sum();
        if sum > 1e-6 {
            for i in &mut influences {
                i.weight /= sum;
            }
        }

        IrVertex {
            position: add(pos, self.tgt_origin),
            normal: normalize(nrm).unwrap_or(v.normal),
            tangent: None,
            uv: v.uv,
            influences,
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ir::IrBone;

    /// A stick figure: pelvis at origin, head `h` up `up`, shoulders/arms out
    /// along `side`, arms angled down by `arm_drop` (0 = T-pose).
    pub(crate) fn figure(up: V3, side: V3, h: f32, arm_drop: f32) -> IrSkeleton {
        let mut s = IrSkeleton::new();
        let mut bone = |name: &str, parent: i32, global: V3, parent_global: V3| {
            let mut b = IrBone::new(name, parent);
            b.bind_translation = sub(global, parent_global);
            s.add_bone(b)
        };
        let o = [0.0; 3];
        let at = |u: f32, sd: f32| add(scale(up, u * h), scale(side, sd * h));
        bone("pelvis", -1, o, o);
        bone("spine_01", 0, at(0.2, 0.0), o);
        bone("spine_02", 1, at(0.6, 0.0), at(0.2, 0.0));
        bone("neck_01", 2, at(0.8, 0.0), at(0.6, 0.0));
        bone("head", 3, at(1.0, 0.0), at(0.8, 0.0));
        for (sign, sfx, base) in [(1.0, "l", 5), (-1.0, "r", 9)] {
            let clav = at(0.7, 0.1 * sign);
            let ua = at(0.7, 0.2 * sign);
            let fa = add(
                ua,
                add(
                    scale(side, 0.3 * h * sign * (1.0 - arm_drop)),
                    scale(up, -0.3 * h * arm_drop),
                ),
            );
            let hand = add(
                fa,
                add(
                    scale(side, 0.3 * h * sign * (1.0 - arm_drop)),
                    scale(up, -0.3 * h * arm_drop),
                ),
            );
            bone(&format!("clavicle_{sfx}"), 2, clav, at(0.6, 0.0));
            bone(&format!("upperarm_{sfx}"), base, ua, clav);
            bone(&format!("lowerarm_{sfx}"), base + 1, fa, ua);
            bone(&format!("hand_{sfx}"), base + 2, hand, fa);
        }
        bone("thigh_l", 0, at(0.0, 0.1), o);
        bone("thigh_r", 0, at(0.0, -0.1), o);
        s
    }

    fn posed(s: &IrSkeleton) -> PosedRig<'_> {
        PosedRig::new(
            s,
            RigMap::build(s, &HashMap::new()),
            BindConvention::Standard,
        )
    }

    fn global_positions(s: &IrSkeleton) -> Vec<V3> {
        bind_positions(s, BindConvention::Standard)
    }

    fn approx(a: V3, b: V3, eps: f32) -> bool {
        len(sub(a, b)) < eps
    }

    fn vert_on(bone: u32, p: V3) -> IrVertex {
        let mut v = IrVertex::new(p, [0.0, 0.0]);
        v.influences.push(IrInfluence { bone, weight: 1.0 });
        v
    }

    #[test]
    fn x_up_source_lands_on_z_up_target_with_scale() {
        // UE2-style: X up, Y side, 60 units tall; UE5-style: Z up, X side, 180 tall.
        let src = figure([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 60.0, 0.0);
        let tgt = figure([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 180.0, 0.0);
        let r = Retargeter::new(&posed(&src), &posed(&tgt)).unwrap();
        assert!((r.scale() - 3.0).abs() < 1e-5);
        // A vertex at the source head maps to the target head.
        let head = vert_on(4, [60.0, 0.0, 0.0]);
        let out = r.retarget_vertex(&head);
        assert!(
            approx(out.position, [0.0, 0.0, 180.0], 1e-3),
            "{:?}",
            out.position
        );
        assert_eq!(out.influences[0].bone, 4);
    }

    #[test]
    fn a_pose_arm_swings_onto_t_pose_arm() {
        let src = figure([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0, 0.7);
        let tgt = figure([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0, 0.0);
        let r = Retargeter::new(&posed(&src), &posed(&tgt)).unwrap();
        // Midpoint of the source left forearm segment.
        let g = global_positions(&src);
        let fa = src.bone_index("lowerarm_l").unwrap();
        let hand = src.bone_index("hand_l").unwrap();
        let mid = scale(add(g[fa], g[hand]), 0.5);
        let out = r.retarget_vertex(&vert_on(fa as u32, mid));
        let tg = global_positions(&tgt);
        let want = scale(add(tg[fa], tg[hand]), 0.5);
        assert!(
            approx(out.position, want, 1e-3),
            "{:?} vs {want:?}",
            out.position
        );
    }

    #[test]
    fn influences_merge_and_renormalize() {
        let mut src = figure([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0, 0.0);
        let mut helper = IrBone::new("helper_l", 7);
        helper.bind_translation = [1.0, 0.0, 0.0];
        src.add_bone(helper);
        let tgt = figure([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0, 0.0);
        let r = Retargeter::new(&posed(&src), &posed(&tgt)).unwrap();
        let mut v = IrVertex::new([50.0, 0.0, 70.0], [0.0, 0.0]);
        v.influences = vec![
            IrInfluence {
                bone: 7,
                weight: 0.3,
            },
            IrInfluence {
                bone: 15,
                weight: 0.3,
            },
        ];
        let out = r.retarget_vertex(&v);
        assert_eq!(out.influences.len(), 1);
        assert_eq!(out.influences[0].bone, 7);
        assert!((out.influences[0].weight - 1.0).abs() < 1e-6);
    }

    #[test]
    fn legacy_convention_is_detected_from_the_mesh() {
        // Parent at origin rotated 90 degrees about Z; child 10 units along local X.
        let mut s = IrSkeleton::new();
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let mut root = IrBone::new("root", -1);
        root.bind_rotation = [0.0, 0.0, h, h];
        s.add_bone(root);
        let mut mid = IrBone::new("mid", 0);
        mid.bind_rotation = [0.0, 0.0, h, h];
        mid.bind_translation = [10.0, 0.0, 0.0];
        s.add_bone(mid);
        let mut tip = IrBone::new("tip", 1);
        tip.bind_translation = [10.0, 0.0, 0.0];
        s.add_bone(tip);
        let legacy = bind_positions(&s, BindConvention::LegacyUnreal)[2];
        let standard = bind_positions(&s, BindConvention::Standard)[2];
        assert!(len(sub(legacy, standard)) > 1.0);
        let mut ch = IrCharacter::new("c");
        ch.skeleton = s;
        ch.mesh.add_vertex(vert_on(2, legacy));
        assert_eq!(BindConvention::detect(&ch), BindConvention::LegacyUnreal);
        ch.mesh.vertices[0].position = standard;
        assert_eq!(BindConvention::detect(&ch), BindConvention::Standard);
    }

    #[test]
    fn missing_head_is_an_error() {
        let mut s = IrSkeleton::new();
        s.add_bone(IrBone::new("pelvis", -1));
        let err = Retargeter::new(&posed(&s), &posed(&s)).err().unwrap();
        assert!(err.to_string().contains("pelvis/head"));
    }
}
