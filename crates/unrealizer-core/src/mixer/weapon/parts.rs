//! Splitting a weapon mesh into parts (stock, body, barrel, scope, grip,
//! magazine, and the arms that 1st-person meshes carry) and finding where
//! each part attaches.
//!
//! Weapon meshes are not authored in parts, so a part is a set of triangles:
//!
//! 1. **Bone names.** A triangle whose skin weight sits mostly on a bone named
//!    like a part (`Barrel`, `Bone_Scope`, `Bip01 R Hand`, ...) is that part.
//! 2. **Geometry.** Every other triangle is placed by its centre in the
//!    weapon's frame: along the forward axis (0 = rear, 1 = muzzle) the rear
//!    is the stock and the front the barrel; in between, triangles high up
//!    are the scope and low ones the grip (rear half) or magazine (front
//!    half). [`SplitRule`] holds the thresholds.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use super::math::{add, cross, dot, scale, sub, V3};
use crate::ir::{IrSkeletalMesh, IrSkeleton};
use crate::mixer::rig::tokenize;

/// One part of a weapon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponPart {
    /// Receiver / frame: everything no other part claims.
    Body,
    Barrel,
    Stock,
    Scope,
    Grip,
    Magazine,
    /// Arms and hands baked into a 1st-person mesh (UT2004 `*_1st`).
    Hands,
}

impl WeaponPart {
    pub const ALL: [WeaponPart; 7] = [
        WeaponPart::Body,
        WeaponPart::Barrel,
        WeaponPart::Stock,
        WeaponPart::Scope,
        WeaponPart::Grip,
        WeaponPart::Magazine,
        WeaponPart::Hands,
    ];

    pub fn label(self) -> &'static str {
        match self {
            WeaponPart::Body => "Body",
            WeaponPart::Barrel => "Barrel",
            WeaponPart::Stock => "Stock",
            WeaponPart::Scope => "Scope",
            WeaponPart::Grip => "Grip",
            WeaponPart::Magazine => "Magazine",
            WeaponPart::Hands => "Hands",
        }
    }
}

/// A signed mesh axis (`"+x"`, `"-z"`, ...).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    #[serde(rename = "+x")]
    PosX,
    #[serde(rename = "-x")]
    NegX,
    #[serde(rename = "+y")]
    PosY,
    #[serde(rename = "-y")]
    NegY,
    #[serde(rename = "+z")]
    PosZ,
    #[serde(rename = "-z")]
    NegZ,
}

impl Axis {
    pub const ALL: [Axis; 6] = [
        Axis::PosX,
        Axis::NegX,
        Axis::PosY,
        Axis::NegY,
        Axis::PosZ,
        Axis::NegZ,
    ];

    pub fn vector(self) -> V3 {
        match self {
            Axis::PosX => [1.0, 0.0, 0.0],
            Axis::NegX => [-1.0, 0.0, 0.0],
            Axis::PosY => [0.0, 1.0, 0.0],
            Axis::NegY => [0.0, -1.0, 0.0],
            Axis::PosZ => [0.0, 0.0, 1.0],
            Axis::NegZ => [0.0, 0.0, -1.0],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Axis::PosX => "+x",
            Axis::NegX => "-x",
            Axis::PosY => "+y",
            Axis::NegY => "-y",
            Axis::PosZ => "+z",
            Axis::NegZ => "-z",
        }
    }

    fn from_index(i: usize, positive: bool) -> Axis {
        match (i, positive) {
            (0, true) => Axis::PosX,
            (0, false) => Axis::NegX,
            (1, true) => Axis::PosY,
            (1, false) => Axis::NegY,
            (2, true) => Axis::PosZ,
            _ => Axis::NegZ,
        }
    }

    fn index(self) -> usize {
        match self {
            Axis::PosX | Axis::NegX => 0,
            Axis::PosY | Axis::NegY => 1,
            Axis::PosZ | Axis::NegZ => 2,
        }
    }
}

/// Thresholds of the geometric split. `t` runs along the weapon from the
/// rear (0) to the muzzle (1); `h` from the bottom (0) to the top (1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitRule {
    /// Triangles with `t` below this are the stock.
    pub stock_end: f32,
    /// Triangles with `t` above this are the barrel.
    pub barrel_start: f32,
    /// Between the two: `h` above this is the scope (1.0 = no scope).
    pub scope_above: f32,
    /// Between the two: `h` below this is the grip (rear half of the middle)
    /// or the magazine (front half). 0.0 = neither.
    pub low_below: f32,
}

impl Default for SplitRule {
    fn default() -> Self {
        SplitRule {
            stock_end: 0.25,
            barrel_start: 0.7,
            scope_above: 1.0,
            low_below: 0.3,
        }
    }
}

impl SplitRule {
    pub fn is_default(&self) -> bool {
        *self == SplitRule::default()
    }

    fn classify(&self, t: f32, h: f32) -> WeaponPart {
        if t < self.stock_end {
            WeaponPart::Stock
        } else if t > self.barrel_start {
            WeaponPart::Barrel
        } else if h > self.scope_above {
            WeaponPart::Scope
        } else if h < self.low_below {
            if t < (self.stock_end + self.barrel_start) / 2.0 {
                WeaponPart::Grip
            } else {
                WeaponPart::Magazine
            }
        } else {
            WeaponPart::Body
        }
    }
}

/// The part a bone's name says it belongs to, if any.
pub fn bone_name_part(name: &str) -> Option<WeaponPart> {
    let tokens = tokenize(name);
    let has = |words: &[&str]| {
        tokens
            .iter()
            .any(|t| words.iter().any(|w| t.starts_with(w)))
    };
    if has(&[
        "hand", "arm", "finger", "thumb", "clavicle", "forearm", "palm", "wrist", "elbow", "spine",
        "neck", "head", "pelvis",
    ]) {
        Some(WeaponPart::Hands)
    } else if has(&["scope", "sight", "zoom", "lens"]) {
        Some(WeaponPart::Scope)
    } else if has(&["stock", "butt"]) {
        Some(WeaponPart::Stock)
    } else if has(&["barrel", "muzzle", "nozzle", "spin"]) {
        Some(WeaponPart::Barrel)
    } else if has(&["mag", "clip", "ammo", "drum", "canister", "cylinder"]) {
        Some(WeaponPart::Magazine)
    } else if has(&["grip", "trigger", "handle"]) {
        Some(WeaponPart::Grip)
    } else {
        None
    }
}

/// Is `name` (a bone or socket) a muzzle / fire point?
pub fn is_muzzle_name(name: &str) -> bool {
    let tokens = tokenize(name);
    tokens
        .iter()
        .any(|t| ["muzzle", "flash", "tip", "fire"].iter().any(|w| t == w))
}

/// Per-bone part from names, with `overrides` (exact bone name -> part)
/// taking precedence.
pub fn bone_parts(
    skeleton: &IrSkeleton,
    overrides: &HashMap<String, WeaponPart>,
) -> Vec<Option<WeaponPart>> {
    skeleton
        .bones
        .iter()
        .map(|b| {
            overrides
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&b.name))
                .map(|(_, &p)| p)
                .or_else(|| bone_name_part(&b.name))
        })
        .collect()
}

/// An axis box in frame coordinates (`[t, h, s]`, unnormalized).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct FrameBox {
    pub min: V3,
    pub max: V3,
}

impl FrameBox {
    fn empty() -> FrameBox {
        FrameBox {
            min: [f32::MAX; 3],
            max: [f32::MIN; 3],
        }
    }

    fn grow(&mut self, c: V3) {
        for (k, v) in c.into_iter().enumerate() {
            self.min[k] = self.min[k].min(v);
            self.max[k] = self.max[k].max(v);
        }
    }

    fn is_empty(&self) -> bool {
        self.min[0] > self.max[0]
    }

    pub fn center(&self) -> V3 {
        scale(add(self.min, self.max), 0.5)
    }

    pub fn size(&self) -> V3 {
        sub(self.max, self.min)
    }
}

/// The weapon's own axes: forward (towards the muzzle), up, and side
/// (`forward x up`), plus the extent of the weapon (arms excluded).
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct WeaponFrame {
    pub forward: Axis,
    pub up: Axis,
    pub extent: FrameBox,
}

impl WeaponFrame {
    pub fn axes(&self) -> [V3; 3] {
        let f = self.forward.vector();
        let u = self.up.vector();
        [f, u, cross(f, u)]
    }

    /// Mesh space -> frame coordinates `[t, h, s]`.
    pub fn to_frame(&self, p: V3) -> V3 {
        let [f, u, s] = self.axes();
        [dot(p, f), dot(p, u), dot(p, s)]
    }

    /// Frame coordinates -> mesh space.
    pub fn to_mesh(&self, c: V3) -> V3 {
        let [f, u, s] = self.axes();
        add(add(scale(f, c[0]), scale(u, c[1])), scale(s, c[2]))
    }

    /// Length along the forward axis.
    pub fn length(&self) -> f32 {
        (self.extent.max[0] - self.extent.min[0]).max(1e-6)
    }

    /// `[t, h]` of a frame point, each 0..1 over the weapon's extent.
    fn normalized(&self, c: V3) -> (f32, f32) {
        let e = &self.extent;
        let n = |k: usize| (c[k] - e.min[k]) / (e.max[k] - e.min[k]).max(1e-6);
        (n(0), n(1))
    }
}

fn mesh_box(mesh: &IrSkeletalMesh, keep: impl Fn(usize) -> bool) -> Option<(V3, V3)> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    let mut any = false;
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if !keep(t) {
            continue;
        }
        for &vi in tri {
            let Some(v) = mesh.vertices.get(vi as usize) else {
                continue;
            };
            any = true;
            for k in 0..3 {
                lo[k] = lo[k].min(v.position[k]);
                hi[k] = hi[k].max(v.position[k]);
            }
        }
    }
    any.then_some((lo, hi))
}

/// Pick the weapon's frame. `forward` / `up` override the guesses:
/// forward is the longest axis, pointing at `muzzle` when given, else +X
/// (Unreal's forward) when X is the longest axis, else at the end with the
/// smaller cross-section; up is +Z (Unreal's up) unless forward runs along Z.
pub fn detect_frame(
    mesh: &IrSkeletalMesh,
    tri_hint: &[Option<WeaponPart>],
    forward: Option<Axis>,
    up: Option<Axis>,
    muzzle: Option<V3>,
) -> WeaponFrame {
    let not_hands = |t: usize| tri_hint.get(t).copied().flatten() != Some(WeaponPart::Hands);
    let (lo, hi) = mesh_box(mesh, not_hands)
        .or_else(|| mesh_box(mesh, |_| true))
        .unwrap_or(([0.0; 3], [1.0; 3]));
    let size = sub(hi, lo);
    let forward = forward.unwrap_or_else(|| {
        let a = (0..3)
            .max_by(|&i, &j| size[i].total_cmp(&size[j]))
            .unwrap_or(0);
        let mid = (lo[a] + hi[a]) / 2.0;
        let positive = match muzzle {
            Some(m) if (m[a] - mid).abs() > 0.1 * size[a] => m[a] > mid,
            // Unreal meshes face +X.
            _ if a == 0 => true,
            _ => {
                // Cross-section of the last 15% at each end.
                let (b, c) = ((a + 1) % 3, (a + 2) % 3);
                let mut ends = [FrameBox::empty(), FrameBox::empty()];
                for v in &mesh.vertices {
                    let p = v.position;
                    let f = (p[a] - lo[a]) / size[a].max(1e-6);
                    let end = if f < 0.15 {
                        0
                    } else if f > 0.85 {
                        1
                    } else {
                        continue;
                    };
                    ends[end].grow([p[b], p[c], 0.0]);
                }
                let area = |e: &FrameBox| {
                    if e.is_empty() {
                        0.0
                    } else {
                        e.size()[0] * e.size()[1]
                    }
                };
                // Ties go to Unreal's forward (+).
                area(&ends[1]) <= area(&ends[0]) * 1.05
            }
        };
        Axis::from_index(a, positive)
    });
    let up = up
        .filter(|u| u.index() != forward.index())
        .unwrap_or(if forward.index() == 2 {
            Axis::PosX
        } else {
            Axis::PosZ
        });
    let mut frame = WeaponFrame {
        forward,
        up,
        extent: FrameBox::empty(),
    };
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        if !not_hands(t) {
            continue;
        }
        for &vi in tri {
            if let Some(v) = mesh.vertices.get(vi as usize) {
                let c = frame.to_frame(v.position);
                frame.extent.grow(c);
            }
        }
    }
    if frame.extent.is_empty() {
        frame.extent = FrameBox {
            min: [0.0; 3],
            max: [1.0; 3],
        };
    }
    frame
}

/// The bone-name part of every triangle (`None` = names say nothing): the
/// part holding the most skin weight, if it outweighs unnamed bones.
pub fn triangle_bone_parts(
    mesh: &IrSkeletalMesh,
    bones: &[Option<WeaponPart>],
) -> Vec<Option<WeaponPart>> {
    mesh.indices
        .chunks_exact(3)
        .map(|tri| {
            let mut weight: BTreeMap<Option<WeaponPart>, f32> = BTreeMap::new();
            for &vi in tri {
                let Some(v) = mesh.vertices.get(vi as usize) else {
                    continue;
                };
                for inf in &v.influences {
                    let part = bones.get(inf.bone as usize).copied().flatten();
                    *weight.entry(part).or_default() += inf.weight;
                }
            }
            weight
                .into_iter()
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .and_then(|(p, _)| p)
        })
        .collect()
}

/// The part of every triangle: its bone-name part, else the geometric split.
pub fn triangle_parts(
    mesh: &IrSkeletalMesh,
    frame: &WeaponFrame,
    bone_hint: &[Option<WeaponPart>],
    rule: &SplitRule,
) -> Vec<WeaponPart> {
    mesh.indices
        .chunks_exact(3)
        .enumerate()
        .map(|(t, tri)| {
            if let Some(p) = bone_hint.get(t).copied().flatten() {
                return p;
            }
            let mut c = [0.0; 3];
            for &vi in tri {
                if let Some(v) = mesh.vertices.get(vi as usize) {
                    c = add(c, scale(frame.to_frame(v.position), 1.0 / 3.0));
                }
            }
            let (t, h) = frame.normalized(c);
            rule.classify(t, h)
        })
        .collect()
}

/// Frame-space box of each part present.
pub fn part_boxes(
    mesh: &IrSkeletalMesh,
    frame: &WeaponFrame,
    parts: &[WeaponPart],
) -> BTreeMap<WeaponPart, FrameBox> {
    let mut boxes: BTreeMap<WeaponPart, FrameBox> = BTreeMap::new();
    for (t, tri) in mesh.indices.chunks_exact(3).enumerate() {
        let Some(&part) = parts.get(t) else { continue };
        let b = boxes.entry(part).or_insert_with(FrameBox::empty);
        for &vi in tri {
            if let Some(v) = mesh.vertices.get(vi as usize) {
                b.grow(frame.to_frame(v.position));
            }
        }
    }
    boxes.retain(|_, b| !b.is_empty());
    boxes
}

/// Where `part` meets the rest of the weapon, in frame coordinates: the rear
/// of the barrel, the front of the stock, the bottom of the scope, the top of
/// the grip / magazine. A part the weapon lacks gets the matching point on
/// its body (or on the whole weapon).
pub fn anchor(part: WeaponPart, boxes: &BTreeMap<WeaponPart, FrameBox>, frame: &WeaponFrame) -> V3 {
    let (b, own) = match boxes.get(&part) {
        Some(b) => (*b, true),
        None => (
            boxes
                .get(&WeaponPart::Body)
                .copied()
                .unwrap_or(frame.extent),
            false,
        ),
    };
    let c = b.center();
    match (part, own) {
        (WeaponPart::Barrel, true) => [b.min[0], c[1], c[2]],
        (WeaponPart::Barrel, false) => [b.max[0], c[1], c[2]],
        (WeaponPart::Stock, true) => [b.max[0], c[1], c[2]],
        (WeaponPart::Stock, false) => [b.min[0], c[1], c[2]],
        (WeaponPart::Scope, true) => [c[0], b.min[1], c[2]],
        (WeaponPart::Scope, false) => [c[0], b.max[1], c[2]],
        (WeaponPart::Grip | WeaponPart::Magazine, true) => [c[0], b.max[1], c[2]],
        (WeaponPart::Grip | WeaponPart::Magazine, false) => [c[0], b.min[1], c[2]],
        (WeaponPart::Body | WeaponPart::Hands, _) => c,
    }
}

/// The muzzle in frame coordinates: `hint` (a muzzle bone or socket) when
/// given, else the front centre of the barrel (or of the whole weapon).
pub fn muzzle(boxes: &BTreeMap<WeaponPart, FrameBox>, frame: &WeaponFrame, hint: Option<V3>) -> V3 {
    if let Some(h) = hint {
        return frame.to_frame(h);
    }
    let b = boxes
        .get(&WeaponPart::Barrel)
        .copied()
        .unwrap_or(frame.extent);
    let c = b.center();
    [b.max[0], c[1], c[2]]
}
