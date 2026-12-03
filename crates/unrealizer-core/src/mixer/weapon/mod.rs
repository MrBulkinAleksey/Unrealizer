//! Weapon part mixer: build a weapon from parts (barrel, stock, scope, grip,
//! magazine, body) of weapons from any supported Unreal game, and pair each
//! fire mode with any projectile.
//!
//! The flow a CLI or viewer drives:
//!
//! 1. Load each weapon with [`load_weapon`] (mesh by name, or through its
//!    script class) and each projectile with [`load_projectile`].
//! 2. [`analyze`] a weapon to show its parts, frame and muzzle.
//! 3. Describe the build as a [`WeaponRecipe`] (serde JSON) and call
//!    [`mix_weapon`].
//! 4. [`write_weapon_folder`] writes the glTF, each projectile's glTF and a
//!    `weapon.json` with sockets and fire modes.
//!
//! The **base** weapon supplies the skeleton, the animations and every part
//! no pick claims. A picked part is moved so its attachment point (rear of a
//! barrel, front of a stock, bottom of a scope, top of a grip) lands on the
//! base's, turned into the base's frame and scaled by the ratio of the two
//! weapons' lengths. It is then carried by the base: rigidly bound to the
//! bone that moved the part it replaces (skeletal weapons), or following
//! that part's vertices frame by frame (UE1 vertex-animated weapons).

pub mod classdefs;
pub mod load;
pub mod math;
pub mod parts;
pub mod projectile;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use self::math::{basis_change, cross, mul, quat_from_m3, rigid_fit, scale, sub, transpose, V3};
use crate::error::{ParseError, Result};
use crate::ir::closure::{CharacterClosure, CharacterSource};
use crate::ir::fidelity::FidelitySeverity;
use crate::ir::{IrCharacter, IrInfluence, IrMeshSection, IrMorphTarget, IrSocket, IrVertex};

pub use self::load::{
    load_mesh, load_weapon, FireModeInfo, LoadedWeapon, WeaponClassInfo, WeaponSourceRef,
    WeaponView,
};
pub use self::parts::{Axis, FrameBox, SplitRule, WeaponFrame, WeaponPart};
pub use self::projectile::{
    load_projectile, LoadedProjectile, ProjectileProfile, ProjectileRef, PROJECTILE_PROPERTIES,
};

fn one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero_v3(v: &[f32; 3]) -> bool {
    *v == [0.0; 3]
}

/// These parts come from this source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponPartPick {
    pub source: String,
    pub parts: Vec<WeaponPart>,
    /// Extra size factor on top of the automatic length match.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f32,
    /// Translation nudge `[x, y, z]` in the base weapon's Unreal units.
    #[serde(default, skip_serializing_if = "is_zero_v3")]
    pub offset: [f32; 3],
    /// Rotation nudge `[rx, ry, rz]` in degrees around the part's mount anchor.
    #[serde(default, skip_serializing_if = "is_zero_v3")]
    pub rotation: [f32; 3],
}

impl Default for WeaponPartPick {
    fn default() -> Self {
        Self {
            source: String::new(),
            parts: Vec::new(),
            scale: 1.0,
            offset: [0.0; 3],
            rotation: [0.0; 3],
        }
    }
}

impl WeaponPartPick {
    pub fn new(source: impl Into<String>, parts: Vec<WeaponPart>) -> Self {
        Self {
            source: source.into(),
            parts,
            ..Default::default()
        }
    }

    pub fn nudge(&self) -> crate::mixer::PartNudge {
        crate::mixer::PartNudge {
            offset: self.offset,
            rotation: self.rotation,
            scale: self.scale,
        }
    }
}

/// One fire mode of the new weapon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FireModePick {
    /// `primary`, `alt`, or any label.
    pub mode: String,
    /// Projectile id (a key of [`WeaponRecipe::projectiles`]); none = keep
    /// the base weapon's (instant hit or its own projectile).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projectile: Option<String>,
    /// Canonical key -> value, applied last (`speed`, `damage`,
    /// `damage_radius`, `momentum`, `lifespan`, `fire_rate`, ...).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub overrides: BTreeMap<String, f32>,
}

/// A saved weapon build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeaponRecipe {
    pub name: String,
    /// Source whose skeleton, animations and unpicked parts the weapon uses.
    pub base: String,
    /// Part picks, applied in order (a later pick of the same part wins).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<WeaponPartPick>,
    /// Parts to leave off entirely (e.g. `hands` for a world model).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remove: Vec<WeaponPart>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fire_modes: Vec<FireModePick>,
    #[serde(default)]
    pub sources: BTreeMap<String, WeaponSourceRef>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub projectiles: BTreeMap<String, ProjectileRef>,
}

impl WeaponRecipe {
    /// Part -> source id (absent = removed).
    pub fn assignment(&self) -> BTreeMap<WeaponPart, String> {
        let mut out: BTreeMap<WeaponPart, String> = WeaponPart::ALL
            .into_iter()
            .map(|p| (p, self.base.clone()))
            .collect();
        for pick in &self.parts {
            for &p in &pick.parts {
                out.insert(p, pick.source.clone());
            }
        }
        for p in &self.remove {
            out.remove(p);
        }
        out
    }
}

/// A weapon split into parts, with its frame and muzzle.
#[derive(Debug, Clone, Serialize)]
pub struct WeaponAnalysis {
    pub name: String,
    pub frame: WeaponFrame,
    /// Part of every triangle.
    #[serde(skip)]
    pub triangle_parts: Vec<WeaponPart>,
    /// Triangles per part present.
    pub part_triangles: BTreeMap<WeaponPart, usize>,
    pub boxes: BTreeMap<WeaponPart, FrameBox>,
    /// Muzzle in mesh space.
    pub muzzle: V3,
    /// Where the muzzle came from (`socket X`, `bone X`, `barrel tip`).
    pub muzzle_from: String,
    /// Vertex-animated (UE1) rather than skinned.
    pub vertex_animated: bool,
}

/// Split `closure`'s mesh into parts using `r`'s overrides.
pub fn analyze(closure: &CharacterClosure, r: &WeaponSourceRef) -> WeaponAnalysis {
    let ch = &closure.character;
    let mesh = &ch.mesh;
    let overrides: HashMap<String, WeaponPart> =
        r.bone_parts.iter().map(|(k, v)| (k.clone(), *v)).collect();
    let bones = parts::bone_parts(&ch.skeleton, &overrides);
    // A single-bone mesh (UE1 vertex mesh, static mesh) has no part bones.
    let hint = if ch.skeleton.bone_count() > 1 {
        parts::triangle_bone_parts(mesh, &bones)
    } else {
        vec![None; mesh.indices.len() / 3]
    };
    let globals = bone_globals(ch);
    let muzzle_hint = mesh
        .sockets
        .iter()
        .find(|s| parts::is_muzzle_name(&s.name))
        .and_then(|s| {
            let (rot, pos) = globals.get(s.bone as usize)?;
            Some((
                math::add(mul(rot, s.translation), *pos),
                format!("socket {}", s.name),
            ))
        })
        .or_else(|| {
            ch.skeleton
                .bones
                .iter()
                .enumerate()
                .find(|(_, b)| parts::is_muzzle_name(&b.name))
                .and_then(|(i, b)| Some((globals.get(i)?.1, format!("bone {}", b.name))))
        });
    let frame = parts::detect_frame(
        mesh,
        &hint,
        r.forward,
        r.up,
        muzzle_hint.as_ref().map(|m| m.0),
    );
    let triangle_parts = parts::triangle_parts(mesh, &frame, &hint, &r.split);
    let boxes = parts::part_boxes(mesh, &frame, &triangle_parts);
    let mut part_triangles = BTreeMap::new();
    for p in &triangle_parts {
        *part_triangles.entry(*p).or_insert(0) += 1;
    }
    let (muzzle, muzzle_from) = match muzzle_hint {
        Some((p, from)) => (p, from),
        None => (
            frame.to_mesh(parts::muzzle(&boxes, &frame, None)),
            if boxes.contains_key(&WeaponPart::Barrel) {
                "barrel tip".into()
            } else {
                "front of the weapon".into()
            },
        ),
    };
    WeaponAnalysis {
        name: ch.name.clone(),
        frame,
        triangle_parts,
        part_triangles,
        boxes,
        muzzle,
        muzzle_from,
        vertex_animated: !mesh.morph_targets.is_empty(),
    }
}

/// Bind-pose rotation and position of every bone in mesh space, in true
/// (standard) rotations. Every weapon loader is a UE1-3 reader, which keeps
/// Unreal's legacy (inverted non-root) bind rotations; vertex placement
/// cannot tell the conventions apart on rigid props such as turrets.
fn bone_globals(ch: &IrCharacter) -> Vec<(math::M3, V3)> {
    let mut skel = ch.skeleton.clone();
    for b in skel.bones.iter_mut().filter(|b| b.parent >= 0) {
        let q = &mut b.bind_rotation;
        *q = [-q[0], -q[1], -q[2], q[3]];
    }
    skel.global_bind_matrices()
        .iter()
        .map(|m| {
            // Column-major 4x4 -> row-major 3x3 + translation.
            let rot = [[m[0], m[4], m[8]], [m[1], m[5], m[9]], [m[2], m[6], m[10]]];
            (rot, [m[12], m[13], m[14]])
        })
        .collect()
}

/// A named point on the mixed weapon.
#[derive(Debug, Clone, Serialize)]
pub struct WeaponSocket {
    pub name: String,
    pub part: WeaponPart,
    pub bone: String,
    /// Mesh space (Unreal units, the base weapon's axes).
    pub position: V3,
    pub forward: V3,
    pub up: V3,
}

/// One fire mode of the mixed weapon, with its merged numbers.
#[derive(Debug, Clone, Serialize)]
pub struct MixedFireMode {
    pub mode: String,
    pub projectile: Option<String>,
    pub projectile_class: Option<String>,
    pub instant_hit: bool,
    /// Weapon class numbers, then projectile class numbers, then overrides.
    pub properties: BTreeMap<String, f32>,
    /// Effect objects of the projectile (not converted).
    pub effects: BTreeMap<String, String>,
}

/// The result of [`mix_weapon`].
#[derive(Debug, Clone)]
pub struct MixedWeapon {
    pub name: String,
    pub closure: CharacterClosure,
    /// Part -> source id, for the parts the weapon has.
    pub parts: BTreeMap<WeaponPart, String>,
    pub sockets: Vec<WeaponSocket>,
    pub fire_modes: Vec<MixedFireMode>,
}

/// `x -> to + size * rot * (x - from)`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    rot: math::M3,
    size: f32,
    from: V3,
    to: V3,
}

impl Placement {
    const IDENTITY: Placement = Placement {
        rot: math::M3_IDENTITY,
        size: 1.0,
        from: [0.0; 3],
        to: [0.0; 3],
    };

    fn translate(from: V3, to: V3) -> Placement {
        Placement {
            from,
            to,
            ..Placement::IDENTITY
        }
    }

    fn apply(&self, p: V3) -> V3 {
        math::add(scale(mul(&self.rot, sub(p, self.from)), self.size), self.to)
    }
}

/// Rigid carrier of a moved part in the base.
enum Carrier {
    /// Skinned base: bind to this bone.
    Bone(u32),
    /// Vertex-animated base: follow these base vertices.
    Vertices(Vec<usize>),
}

/// Build the mixed weapon. `sources` maps every weapon id the recipe uses to
/// its loaded weapon, `projectiles` every projectile id.
pub fn mix_weapon(
    recipe: &WeaponRecipe,
    sources: &HashMap<String, LoadedWeapon>,
    projectiles: &HashMap<String, LoadedProjectile>,
) -> Result<MixedWeapon> {
    let get = |id: &str| {
        sources.get(id).ok_or_else(|| {
            ParseError::Unsupported(format!("weapon recipe references unknown source `{id}`"))
        })
    };
    let source_ref = |id: &str| recipe.sources.get(id).cloned().unwrap_or_default();
    let base = get(&recipe.base)?;
    let base_ch = &base.closure.character;
    let base_mesh = &base_ch.mesh;
    let assignment = recipe.assignment();

    let mut character = IrCharacter::new(recipe.name.clone());
    character.skeleton = base_ch.skeleton.clone();
    character.animations = base_ch.animations.clone();
    character.mesh.name = recipe.name.clone();
    character.mesh.morph_sequences = base_mesh.morph_sequences.clone();
    character.mesh.morph_targets = base_mesh
        .morph_targets
        .iter()
        .map(|m| IrMorphTarget::new(m.name.clone()))
        .collect();

    let mut order = vec![recipe.base.clone()];
    for pick in &recipe.parts {
        if !order.contains(&pick.source) {
            order.push(pick.source.clone());
        }
    }
    let mut out = CharacterClosure::new(
        CharacterSource::Mixed {
            name: recipe.name.clone(),
            sources: order.clone(),
        },
        character,
    );
    let mut by_slot: BTreeMap<usize, Vec<u32>> = BTreeMap::new();

    // Analyses of every source used.
    let mut ans: HashMap<String, WeaponAnalysis> = HashMap::new();
    for id in &order {
        let src = get(id)?;
        ans.insert(id.clone(), analyze(&src.closure, &source_ref(id)));
    }
    let base_an = &ans[&recipe.base];
    let base_axes = base_an.frame.axes();
    let mut pick_nudge: BTreeMap<WeaponPart, crate::mixer::PartNudge> = BTreeMap::new();
    for pick in &recipe.parts {
        let n = pick.nudge().sanitized();
        for &p in &pick.parts {
            pick_nudge.insert(p, n);
        }
    }
    let anchor_of = |an: &WeaponAnalysis, p: WeaponPart| {
        an.frame.to_mesh(parts::anchor(p, &an.boxes, &an.frame))
    };
    // A donor's part, turned into the base's frame and sized by the two
    // weapons' lengths, with its anchor moved to `to` (nudge applied separately).
    let donor = |id: &str, p: WeaponPart, to: V3| {
        let an = &ans[id];
        Placement {
            rot: basis_change(&an.frame.axes(), &base_axes),
            size: base_an.frame.length() / an.frame.length(),
            from: anchor_of(an, p),
            to,
        }
    };
    // Where part `p` attaches: on the base's body, or on a swapped-in body
    // where that body's own weapon had it (following any Body nudge).
    let body_src = assignment
        .get(&WeaponPart::Body)
        .filter(|s| **s != recipe.base)
        .cloned();
    let body_nudge = pick_nudge
        .get(&WeaponPart::Body)
        .copied()
        .unwrap_or_default();
    let body_anchor = anchor_of(base_an, WeaponPart::Body);
    let mount = |p: WeaponPart| {
        let raw = match &body_src {
            Some(b) => donor(b, WeaponPart::Body, body_anchor).apply(anchor_of(&ans[b], p)),
            None => anchor_of(base_an, p),
        };
        if p == WeaponPart::Body || p == WeaponPart::Hands {
            raw
        } else {
            body_nudge.apply_point(raw, body_anchor)
        }
    };
    let pivot = |p: WeaponPart| {
        if p == WeaponPart::Body {
            body_anchor
        } else {
            mount(p)
        }
    };
    let placement = |id: &str, p: WeaponPart| {
        if id != recipe.base {
            donor(id, p, pivot(p))
        } else if (body_src.is_some() || !body_nudge.is_identity())
            && p != WeaponPart::Body
            && p != WeaponPart::Hands
        {
            // A kept base part follows the new or nudged body.
            Placement::translate(anchor_of(base_an, p), mount(p))
        } else {
            Placement::IDENTITY
        }
    };

    // Base geometry of the parts it keeps, one group per (placement, non-identity nudge).
    let keep: BTreeSet<WeaponPart> = assignment
        .iter()
        .filter(|(_, s)| **s == recipe.base)
        .map(|(&p, _)| p)
        .collect();
    let mut groups: Vec<(Placement, Option<WeaponPart>, Vec<WeaponPart>)> = Vec::new();
    for &p in &keep {
        let place = placement(&recipe.base, p);
        let nudged_part = pick_nudge.get(&p).filter(|n| !n.is_identity()).map(|_| p);
        match groups
            .iter_mut()
            .find(|(g, np, _)| *g == place && *np == nudged_part)
        {
            Some((_, _, parts)) => parts.push(p),
            None => groups.push((place, nudged_part, vec![p])),
        }
    }
    for (place, nudged_part, group) in &groups {
        let tris: Vec<usize> = (0..base_an.triangle_parts.len())
            .filter(|&t| group.contains(&base_an.triangle_parts[t]))
            .collect();
        let nudge = nudged_part
            .and_then(|p| pick_nudge.get(&p).copied())
            .unwrap_or_default();
        let nudged_pivot = nudged_part.map(&pivot).unwrap_or([0.0; 3]);
        let remap = append_triangles(&mut out, &base.closure, &tris, &mut by_slot, |v| IrVertex {
            position: nudge.apply_point(place.apply(v.position), nudged_pivot),
            normal: nudge.apply_normal(v.normal),
            ..v.clone()
        });
        for (k, target) in base_mesh.morph_targets.iter().enumerate() {
            let deltas = &mut out.character.mesh.morph_targets[k].position_deltas;
            deltas.resize(out.character.mesh.vertices.len(), [0.0; 3]);
            for (src, dst) in remap.iter().enumerate() {
                if let (Some(d), Some(&delta)) = (dst, target.position_deltas.get(src)) {
                    let rotated = if nudge.is_identity() {
                        delta
                    } else {
                        scale(mul(&nudge.rotation_matrix(), delta), nudge.scale)
                    };
                    deltas[*d] = rotated;
                }
            }
        }
    }
    let mut present: BTreeSet<WeaponPart> = keep
        .iter()
        .copied()
        .filter(|p| base_an.part_triangles.contains_key(p))
        .collect();
    out.report.preserve(format!(
        "{} from base {} ({})",
        list(&present),
        recipe.base,
        base_ch.name
    ));

    // Moved parts.
    let barrel_nudge = pick_nudge
        .get(&WeaponPart::Barrel)
        .copied()
        .unwrap_or_default();
    let barrel_pivot = pivot(WeaponPart::Barrel);
    let mut muzzle = barrel_nudge.apply_point(
        match assignment.get(&WeaponPart::Barrel) {
            Some(id) => placement(id, WeaponPart::Barrel).apply(ans[id].muzzle),
            None => mount(WeaponPart::Barrel),
        },
        barrel_pivot,
    );
    for pick in &recipe.parts {
        if pick.source == recipe.base {
            continue;
        }
        let src = get(&pick.source)?;
        let an = &ans[&pick.source];
        let rot = basis_change(&an.frame.axes(), &base_axes);
        for &part in &pick.parts {
            // A later pick of the same part wins.
            if assignment.get(&part) != Some(&pick.source) {
                continue;
            }
            let tris: Vec<usize> = (0..an.triangle_parts.len())
                .filter(|&t| an.triangle_parts[t] == part)
                .collect();
            if tris.is_empty() {
                out.report.note(
                    FidelitySeverity::Warning,
                    "mesh",
                    format!("{} ({}) has no {}", pick.source, an.name, part.label()),
                );
                if part == WeaponPart::Barrel {
                    muzzle = barrel_nudge.apply_point(mount(WeaponPart::Barrel), barrel_pivot);
                }
                continue;
            }
            present.insert(part);
            let place = placement(&pick.source, part);
            let nudge = pick_nudge.get(&part).copied().unwrap_or_default();
            let part_pivot = pivot(part);
            let carrier = carrier(base_ch, base_an, part);
            let bone = match &carrier {
                Carrier::Bone(b) => *b,
                Carrier::Vertices(_) => 0,
            };
            let first_new = out.character.mesh.vertices.len();
            append_triangles(&mut out, &src.closure, &tris, &mut by_slot, |v| IrVertex {
                position: nudge.apply_point(place.apply(v.position), part_pivot),
                normal: nudge.apply_normal(mul(&rot, v.normal)),
                tangent: None,
                uv: v.uv,
                influences: vec![IrInfluence { bone, weight: 1.0 }],
            });
            follow_carrier(&mut out, base_mesh, &carrier, first_new);
            if !src.closure.character.mesh.morph_targets.is_empty()
                || !src.closure.character.animations.is_empty()
            {
                out.report.loss(
                    FidelitySeverity::Lossy,
                    "animation",
                    format!(
                        "{} from {}: its own animation is dropped; it moves with the base",
                        part.label(),
                        pick.source
                    ),
                );
            }
            out.report.note(
                FidelitySeverity::Info,
                "mesh",
                format!(
                    "{} from {} ({}), scaled x{:.3}",
                    part.label(),
                    pick.source,
                    an.name,
                    place.size * nudge.scale
                ),
            );
        }
    }
    for p in &recipe.remove {
        out.report.note(
            FidelitySeverity::Info,
            "mesh",
            format!("{} removed", p.label()),
        );
    }

    for (slot, indices) in by_slot {
        let mesh = &mut out.character.mesh;
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: indices.len() as u32,
        });
        mesh.indices.extend(indices);
    }

    // Sockets: the base's, minus its muzzle when the barrel changed, plus a
    // muzzle and a mount per part.
    let barrel_moved = assignment.get(&WeaponPart::Barrel) != Some(&recipe.base);
    out.character.mesh.sockets = base_mesh
        .sockets
        .iter()
        .filter(|s| !(barrel_moved && parts::is_muzzle_name(&s.name)))
        .cloned()
        .collect();
    let mut sockets = vec![(
        "Muzzle".to_string(),
        WeaponPart::Barrel,
        muzzle,
        carrier(base_ch, base_an, WeaponPart::Barrel),
    )];
    for &part in assignment.keys() {
        if part == WeaponPart::Hands {
            continue;
        }
        let pos = pick_nudge
            .get(&part)
            .copied()
            .unwrap_or_default()
            .apply_point(mount(part), pivot(part));
        sockets.push((
            format!("{}Mount", part.label()),
            part,
            pos,
            carrier(base_ch, base_an, part),
        ));
    }
    let globals = bone_globals(base_ch);
    let [forward, up, _] = base_axes;
    // Unreal socket axes: X forward, Y right (up x forward), Z up.
    let world = transpose(&[forward, cross(up, forward), up]);
    let mut weapon_sockets = Vec::new();
    for (name, part, position, carrier) in sockets {
        let bone = match carrier {
            Carrier::Bone(b) => b,
            Carrier::Vertices(_) => 0,
        };
        let (brot, bpos) = globals
            .get(bone as usize)
            .copied()
            .unwrap_or((math::M3_IDENTITY, [0.0; 3]));
        let inv = transpose(&brot);
        out.character.mesh.sockets.push(IrSocket {
            name: name.clone(),
            bone,
            translation: mul(&inv, sub(position, bpos)),
            rotation: quat_from_m3(&math::m3_mul(&inv, &world)),
        });
        weapon_sockets.push(WeaponSocket {
            name,
            part,
            bone: base_ch
                .skeleton
                .bones
                .get(bone as usize)
                .map(|b| b.name.clone())
                .unwrap_or_default(),
            position,
            forward,
            up,
        });
    }
    out.character.sync_mesh_skeleton();

    let fire_modes = fire_modes(recipe, base, projectiles, &mut out)?;
    let mut parts = assignment;
    parts.retain(|p, _| present.contains(p));
    Ok(MixedWeapon {
        name: recipe.name.clone(),
        closure: out,
        parts,
        sockets: weapon_sockets,
        fire_modes,
    })
}

fn list(parts: &BTreeSet<WeaponPart>) -> String {
    parts
        .iter()
        .map(|p| p.label())
        .collect::<Vec<_>>()
        .join(", ")
}

/// What carries a part placed where the base's `part` is.
fn carrier(base: &IrCharacter, an: &WeaponAnalysis, part: WeaponPart) -> Carrier {
    let mesh = &base.mesh;
    let tris_of = |p: WeaponPart| -> Vec<usize> {
        (0..an.triangle_parts.len())
            .filter(|&t| an.triangle_parts[t] == p)
            .collect()
    };
    let mut tris = tris_of(part);
    if tris.is_empty() {
        tris = tris_of(WeaponPart::Body);
    }
    if tris.is_empty() {
        tris = (0..an.triangle_parts.len()).collect();
    }
    if !mesh.morph_targets.is_empty() {
        let mut verts: Vec<usize> = tris
            .iter()
            .flat_map(|&t| mesh.indices[t * 3..t * 3 + 3].iter().map(|&i| i as usize))
            .collect();
        verts.sort_unstable();
        verts.dedup();
        return Carrier::Vertices(verts);
    }
    let mut weight: BTreeMap<u32, f32> = BTreeMap::new();
    for &t in &tris {
        for &vi in &mesh.indices[t * 3..t * 3 + 3] {
            for inf in &mesh.vertices[vi as usize].influences {
                *weight.entry(inf.bone).or_default() += inf.weight;
            }
        }
    }
    Carrier::Bone(
        weight
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(b, _)| b),
    )
}

/// Give the vertices appended from `first_new` on morph deltas that follow
/// the carrier vertices rigidly through every base frame.
fn follow_carrier(
    out: &mut CharacterClosure,
    base: &crate::ir::IrSkeletalMesh,
    carrier: &Carrier,
    first_new: usize,
) {
    let mesh = &mut out.character.mesh;
    let count = mesh.vertices.len();
    let Carrier::Vertices(verts) = carrier else {
        for m in &mut mesh.morph_targets {
            m.position_deltas.resize(count, [0.0; 3]);
        }
        return;
    };
    let rest: Vec<V3> = verts
        .iter()
        .filter_map(|&v| base.vertices.get(v).map(|x| x.position))
        .collect();
    for (k, target) in base.morph_targets.iter().enumerate() {
        let posed: Vec<V3> = verts
            .iter()
            .filter_map(|&v| {
                let p = base.vertices.get(v)?.position;
                Some(math::add(
                    p,
                    target.position_deltas.get(v).copied().unwrap_or([0.0; 3]),
                ))
            })
            .collect();
        let fit = rigid_fit(&rest, &posed);
        let deltas = &mut mesh.morph_targets[k].position_deltas;
        deltas.resize(count, [0.0; 3]);
        for (d, v) in deltas[first_new..]
            .iter_mut()
            .zip(&mesh.vertices[first_new..])
        {
            *d = sub(fit.apply(v.position), v.position);
        }
    }
}

/// Append triangles `tris` of `src` to `out` (vertices through `map`),
/// adding `src`'s material slots on first use. Returns `src vertex -> out
/// vertex`.
fn append_triangles(
    out: &mut CharacterClosure,
    src: &CharacterClosure,
    tris: &[usize],
    by_slot: &mut BTreeMap<usize, Vec<u32>>,
    map: impl Fn(&IrVertex) -> IrVertex,
) -> Vec<Option<usize>> {
    let mesh = &src.character.mesh;
    let tri_slot = crate::mixer::part::triangle_slots(mesh);
    let mut remap = vec![None; mesh.vertices.len()];
    let mut slot_map: HashMap<usize, usize> = HashMap::new();
    for &t in tris {
        let tri = &mesh.indices[t * 3..t * 3 + 3];
        if tri.iter().any(|&i| i as usize >= mesh.vertices.len()) {
            continue;
        }
        let src_slot = tri_slot[t];
        let slot = *slot_map.entry(src_slot).or_insert_with(|| {
            let new = out.character.mesh.materials.len();
            let mut m = mesh.materials.get(src_slot).copied().unwrap_or_default();
            m.skin_index = new as i32;
            out.character.mesh.materials.push(m);
            out.materials
                .push(src.materials.get(src_slot).cloned().flatten());
            out.textures
                .push(src.textures.get(src_slot).cloned().flatten());
            new
        });
        for &vi in tri {
            let dst = *remap[vi as usize].get_or_insert_with(|| {
                out.character
                    .mesh
                    .add_vertex(map(&mesh.vertices[vi as usize])) as usize
            });
            by_slot.entry(slot).or_default().push(dst as u32);
        }
    }
    remap
}

/// Merge each fire mode's numbers: base weapon class, projectile, overrides.
fn fire_modes(
    recipe: &WeaponRecipe,
    base: &LoadedWeapon,
    projectiles: &HashMap<String, LoadedProjectile>,
    out: &mut CharacterClosure,
) -> Result<Vec<MixedFireMode>> {
    let original = base
        .class_info
        .as_ref()
        .map(|c| c.fire_modes.clone())
        .unwrap_or_default();
    let mut modes = Vec::new();
    let picks: Vec<FireModePick> = if recipe.fire_modes.is_empty() {
        original
            .iter()
            .map(|m| FireModePick {
                mode: m.mode.clone(),
                projectile: None,
                overrides: BTreeMap::new(),
            })
            .collect()
    } else {
        recipe.fire_modes.clone()
    };
    for pick in &picks {
        let shipped = original.iter().find(|m| m.mode == pick.mode);
        let mut properties = shipped.map(|m| m.properties.clone()).unwrap_or_default();
        let mut mode = MixedFireMode {
            mode: pick.mode.clone(),
            projectile: pick.projectile.clone(),
            projectile_class: shipped.and_then(|m| m.projectile_class.clone()),
            instant_hit: shipped.is_some_and(|m| m.instant_hit),
            properties: BTreeMap::new(),
            effects: BTreeMap::new(),
        };
        if let Some(id) = &pick.projectile {
            let p = projectiles.get(id).ok_or_else(|| {
                ParseError::Unsupported(format!(
                    "fire mode `{}` references unknown projectile `{id}`",
                    pick.mode
                ))
            })?;
            properties.extend(p.profile.properties.clone());
            mode.projectile_class = p.profile.class.clone();
            mode.instant_hit = false;
            mode.effects = p.profile.effects.clone();
            if !p.profile.effects.is_empty() {
                out.report.note(
                    FidelitySeverity::Warning,
                    "effects",
                    format!(
                        "{} fire: {} effect reference(s) of {id} are listed in weapon.json, not converted",
                        pick.mode,
                        p.profile.effects.len()
                    ),
                );
            }
            if let Some(note) = &p.mesh_note {
                out.report.note(
                    FidelitySeverity::Warning,
                    "projectile",
                    format!("{id}: {note}"),
                );
            }
        }
        properties.extend(pick.overrides.clone());
        mode.properties = properties;
        modes.push(mode);
    }
    Ok(modes)
}

/// Write the weapon folder: `<Name>.gltf` (+ `.bin`, `textures/`), each
/// paired projectile under `projectiles/<id>/`, the recipe, and
/// `weapon.json` (parts, sockets, fire modes, report). Returns the files
/// written, relative to `dir`.
pub fn write_weapon_folder(
    dir: &Path,
    recipe: &WeaponRecipe,
    weapon: &MixedWeapon,
    projectiles: &HashMap<String, LoadedProjectile>,
) -> Result<Vec<PathBuf>> {
    let files = weapon_payloads(recipe, weapon, projectiles)?;
    for (rel, bytes) in &files {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, bytes)?;
    }
    Ok(files.into_iter().map(|(p, _)| p).collect())
}

/// The files [`write_weapon_folder`] writes, as relative path -> bytes.
pub fn weapon_payloads(
    recipe: &WeaponRecipe,
    weapon: &MixedWeapon,
    projectiles: &HashMap<String, LoadedProjectile>,
) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    use crate::export::encode_texture_png;
    use crate::export::gltf::{closure_texture_files, export_closure};

    let mut files = Vec::new();
    let mut closure_files = |prefix: &Path, name: &str, c: &CharacterClosure| -> Result<String> {
        let bin = format!("{name}.bin");
        let doc = export_closure(c, &bin, "textures")?;
        let gltf = prefix.join(format!("{name}.gltf"));
        files.push((gltf.clone(), doc.json.into_bytes()));
        files.push((prefix.join(&bin), doc.bin));
        for (file, tex) in closure_texture_files(c) {
            files.push((prefix.join("textures").join(file), encode_texture_png(tex)?));
        }
        Ok(gltf.to_string_lossy().replace('\\', "/"))
    };
    let name = crate::games::sanitize_name(&weapon.name);
    let mesh = closure_files(Path::new(""), &name, &weapon.closure)?;

    let mut used: Vec<&String> = weapon
        .fire_modes
        .iter()
        .filter_map(|m| m.projectile.as_ref())
        .collect();
    used.sort();
    used.dedup();
    let mut projectile_files = BTreeMap::new();
    for id in used {
        let Some(p) = projectiles.get(id) else {
            continue;
        };
        let Some(c) = &p.mesh else { continue };
        let prefix = Path::new("projectiles").join(crate::games::sanitize_name(id));
        let file = closure_files(&prefix, &crate::games::sanitize_name(&c.character.name), c)?;
        projectile_files.insert(id.clone(), file);
    }

    let fire_modes: Vec<serde_json::Value> = weapon
        .fire_modes
        .iter()
        .map(|m| {
            serde_json::json!({
                "mode": m.mode,
                "projectile": m.projectile,
                "projectile_mesh": m.projectile.as_ref().and_then(|id| projectile_files.get(id)),
                "projectile_class": m.projectile_class,
                "instant_hit": m.instant_hit,
                "properties": m.properties,
                "effects": m.effects,
            })
        })
        .collect();
    let manifest = serde_json::json!({
        "name": weapon.name,
        "mesh": mesh,
        "units": "Unreal units in the base weapon's mesh space; each socket gives forward and up",
        "parts": weapon.parts,
        "sockets": weapon.sockets,
        "fire_modes": fire_modes,
        "report": weapon.closure.report,
    });
    files.push((
        PathBuf::from("weapon.json"),
        serde_json::to_vec_pretty(&manifest).map_err(|e| ParseError::Unsupported(e.to_string()))?,
    ));
    files.push((
        PathBuf::from(format!("{name}.recipe.json")),
        serde_json::to_vec_pretty(recipe).map_err(|e| ParseError::Unsupported(e.to_string()))?,
    ));
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{IrBone, IrMeshMaterial};

    /// A rod along +X from 0 to `len`: ten slabs, two triangles each, one
    /// root bone, and optionally one morph frame lifting it by `lift`.
    fn rod(name: &str, len: f32, lift: Option<f32>) -> LoadedWeapon {
        let mut ch = IrCharacter::new(name);
        ch.skeleton.add_bone(IrBone::new("root", -1));
        let mut lifted = Vec::new();
        for i in 0..10 {
            let (x0, x1) = (len * i as f32 / 10.0, len * (i + 1) as f32 / 10.0);
            let base = ch.mesh.vertices.len() as u32;
            for p in [
                [x0, -1.0, 0.0],
                [x1, -1.0, 0.0],
                [x1, 1.0, 1.0],
                [x0, 1.0, 1.0],
            ] {
                let mut v = IrVertex::new(p, [0.0, 0.0]);
                v.influences.push(IrInfluence {
                    bone: 0,
                    weight: 1.0,
                });
                ch.mesh.add_vertex(v);
                lifted.push([0.0, 0.0, lift.unwrap_or(0.0)]);
            }
            ch.mesh.indices.extend([0, 1, 2, 0, 2, 3].map(|k| base + k));
        }
        ch.mesh.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: ch.mesh.indices.len() as u32,
        });
        ch.mesh.materials.push(IrMeshMaterial::default());
        if lift.is_some() {
            let mut m = IrMorphTarget::new("lift");
            m.position_deltas = lifted;
            ch.mesh.morph_targets.push(m);
        }
        ch.sync_mesh_skeleton();
        let mut closure = CharacterClosure::new(
            CharacterSource::Ue1Package {
                path: format!("{name}.u"),
                package_name: name.into(),
                object_name: None,
            },
            ch,
        );
        closure.materials = vec![None];
        closure.textures = vec![None];
        LoadedWeapon {
            id: name.into(),
            closure,
            class_info: None,
        }
    }

    fn recipe(parts: Vec<WeaponPartPick>) -> WeaponRecipe {
        WeaponRecipe {
            name: "Mixed".into(),
            base: "a".into(),
            parts,
            remove: vec![],
            fire_modes: vec![],
            sources: BTreeMap::new(),
            projectiles: BTreeMap::new(),
        }
    }

    #[test]
    fn rod_splits_into_stock_body_and_barrel() {
        let a = analyze(&rod("A", 100.0, None).closure, &WeaponSourceRef::default());
        assert_eq!(a.frame.forward, Axis::PosX);
        // Triangle centres below t = 0.25: slabs 0-1 and one of slab 2.
        assert_eq!(a.part_triangles[&WeaponPart::Stock], 5);
        assert_eq!(a.part_triangles[&WeaponPart::Barrel], 6); // slabs 7-9
        assert!((a.muzzle[0] - 100.0).abs() < 1e-4);
    }

    #[test]
    fn swapped_barrel_lands_on_the_base_and_scales_to_its_length() {
        let sources = HashMap::from([
            ("a".to_string(), rod("A", 100.0, None)),
            ("b".to_string(), rod("B", 50.0, None)),
        ]);
        let r = recipe(vec![WeaponPartPick::new("b", vec![WeaponPart::Barrel])]);
        let w = mix_weapon(&r, &sources, &HashMap::new()).unwrap();
        let mesh = &w.closure.character.mesh;
        // A's barrel (6 tris) replaced by B's (6 tris), scaled x2.
        assert_eq!(mesh.indices.len(), 60);
        let muzzle = w.sockets.iter().find(|s| s.name == "Muzzle").unwrap();
        assert!(
            (muzzle.position[0] - 100.0).abs() < 1e-3,
            "{:?}",
            muzzle.position
        );
        assert_eq!(w.parts[&WeaponPart::Barrel], "b");
        assert_eq!(w.closure.materials.len(), 2);
    }

    #[test]
    fn moved_part_follows_the_base_vertex_animation() {
        let sources = HashMap::from([
            ("a".to_string(), rod("A", 100.0, Some(5.0))),
            ("b".to_string(), rod("B", 80.0, None)),
        ]);
        let r = recipe(vec![WeaponPartPick::new("b", vec![WeaponPart::Barrel])]);
        let w = mix_weapon(&r, &sources, &HashMap::new()).unwrap();
        let mesh = &w.closure.character.mesh;
        let deltas = &mesh.morph_targets[0].position_deltas;
        assert_eq!(deltas.len(), mesh.vertices.len());
        for d in deltas {
            assert!((d[2] - 5.0).abs() < 1e-3 && d[0].abs() < 1e-3, "{d:?}");
        }
    }

    #[test]
    fn removed_parts_and_fire_mode_overrides() {
        let sources = HashMap::from([("a".to_string(), rod("A", 100.0, None))]);
        let mut r = recipe(vec![]);
        r.remove = vec![WeaponPart::Stock];
        r.fire_modes = vec![FireModePick {
            mode: "primary".into(),
            projectile: None,
            overrides: BTreeMap::from([("fire_rate".to_string(), 0.5)]),
        }];
        let w = mix_weapon(&r, &sources, &HashMap::new()).unwrap();
        assert_eq!(w.closure.character.mesh.indices.len(), (20 - 5) * 3);
        assert!(!w.parts.contains_key(&WeaponPart::Stock));
        assert_eq!(w.fire_modes[0].properties["fire_rate"], 0.5);

        r.fire_modes[0].projectile = Some("nope".into());
        let err = mix_weapon(&r, &sources, &HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("nope"));
    }

    #[test]
    fn recipe_round_trips_as_json() {
        let mut r = recipe(vec![WeaponPartPick {
            source: "b".into(),
            parts: vec![WeaponPart::Barrel, WeaponPart::Scope],
            scale: 1.25,
            ..Default::default()
        }]);
        r.sources.insert(
            "b".into(),
            WeaponSourceRef {
                package: "Botpack.u".into(),
                class: Some("UT_Eightball".into()),
                forward: Some(Axis::NegY),
                ..Default::default()
            },
        );
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"scope\"") && json.contains("\"-y\""));
        assert!(!json.contains("\"offset\""));
        assert_eq!(serde_json::from_str::<WeaponRecipe>(&json).unwrap(), r);
    }

    #[test]
    fn weapon_part_nudge_moves_barrel_and_muzzle() {
        let sources = HashMap::from([
            ("a".to_string(), rod("A", 100.0, None)),
            ("b".to_string(), rod("B", 50.0, None)),
        ]);
        let r = recipe(vec![WeaponPartPick {
            source: "b".into(),
            parts: vec![WeaponPart::Barrel],
            scale: 1.0,
            offset: [15.0, 2.0, -3.0],
            rotation: [0.0, 0.0, 0.0],
        }]);
        let w = mix_weapon(&r, &sources, &HashMap::new()).unwrap();
        let muzzle = w.sockets.iter().find(|s| s.name == "Muzzle").unwrap();
        assert!(
            (muzzle.position[0] - 115.0).abs() < 1e-3,
            "{:?}",
            muzzle.position
        );
        assert!(
            (muzzle.position[1] - 2.0).abs() < 1e-3,
            "{:?}",
            muzzle.position
        );
        assert!(
            (muzzle.position[2] - (0.5 - 3.0)).abs() < 1e-3,
            "{:?}",
            muzzle.position
        );
    }

    #[test]
    fn body_nudge_moves_attached_part_mounts() {
        let sources = HashMap::from([
            ("a".to_string(), rod("A", 100.0, None)),
            ("b".to_string(), rod("B", 50.0, None)),
        ]);
        let r = recipe(vec![
            WeaponPartPick {
                source: "b".into(),
                parts: vec![WeaponPart::Body],
                scale: 2.0,
                offset: [10.0, 0.0, 0.0],
                rotation: [0.0; 3],
            },
            WeaponPartPick::new("a", vec![WeaponPart::Barrel]),
        ]);
        let w = mix_weapon(&r, &sources, &HashMap::new()).unwrap();
        let muzzle = w.sockets.iter().find(|s| s.name == "Muzzle").unwrap();
        // Scaled Body doubles distance from Body center (47.5) to Barrel mount (70 -> 92.5),
        // then +10 Body offset shifts barrel+muzzle to > 130 X.
        assert!(muzzle.position[0] > 130.0, "{:?}", muzzle.position);
    }
}
