//! Character part mixer: build a new character from body regions (head, torso,
//! arms, legs...) of characters from any supported Unreal game.
//!
//! The flow a CLI or viewer drives:
//!
//! 1. Load each source as a [`CharacterClosure`] ([`load_source`] for package
//!    files, or any closure the caller already has).
//! 2. [`summarize`] a source to show which regions it has and whether its rig
//!    was recognized.
//! 3. Describe the mix as a [`MixRecipe`] (serializable, so a viewer can save
//!    and reload it) and call [`mix`].
//! 4. Hand the resulting closure to any exporter (`export::gltf::export_closure`)
//!    or to [`crate::games`] to install it into a game.
//!
//! The mixed character uses the **base** source's skeleton and animations;
//! every other part is rebound onto that skeleton by [`retarget::Retargeter`].

pub mod part;
pub mod retarget;
pub mod rig;
pub mod seam;
pub mod weapon;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{ParseError, Result};
use crate::ir::closure::{CharacterClosure, CharacterSource};
use crate::ir::fidelity::FidelitySeverity;
use crate::ir::{IrCharacter, IrMeshSection};

pub use part::{extract_part, region_triangle_counts};
pub use retarget::{BindConvention, PosedRig, Retargeter};
pub use rig::{BodyRegion, CanonicalBone, RigMap};

/// Where to load one source character from.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SourceRef {
    /// Package holding the skeletal mesh (`.ukx`, `.u`, `.upk`...).
    pub package: PathBuf,
    /// Skeletal mesh export name; the first one in the package when omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<String>,
    /// Extra packages to resolve skin textures from (e.g. `PlayerSkins.utx`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skins: Vec<PathBuf>,
    /// Exact bone name -> landmark, for rigs the naming rules miss.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub bone_overrides: HashMap<String, CanonicalBone>,
}

fn one() -> f32 {
    1.0
}

fn is_one(v: &f32) -> bool {
    *v == 1.0
}

fn is_zero_v3(v: &[f32; 3]) -> bool {
    *v == [0.0; 3]
}

/// Optional per-pick spatial tweak (translation in UU, XYZ Euler degrees, scale).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PartNudge {
    pub offset: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: f32,
}

impl Default for PartNudge {
    fn default() -> Self {
        Self {
            offset: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
        }
    }
}

impl PartNudge {
    pub fn is_identity(&self) -> bool {
        self.offset.iter().all(|v| v.abs() < 1e-6)
            && self.rotation.iter().all(|v| v.abs() < 1e-6)
            && (self.scale - 1.0).abs() < 1e-6
    }

    /// Canonical bit key for grouping identical nudges without float Eq issues.
    pub fn key(self) -> ([u32; 3], [u32; 3], u32) {
        if self.is_identity() {
            ([0; 3], [0; 3], 1.0f32.to_bits())
        } else {
            let s = self.sanitized();
            (
                s.offset
                    .map(|v| if v == 0.0 { 0.0f32 } else { v }.to_bits()),
                s.rotation
                    .map(|v| if v == 0.0 { 0.0f32 } else { v }.to_bits()),
                s.scale.to_bits(),
            )
        }
    }

    /// Guard against NaN/Inf/zero/negative scales loaded from external JSON.
    pub fn sanitized(self) -> Self {
        let finite = |v: f32, fallback: f32| if v.is_finite() { v } else { fallback };
        Self {
            offset: self.offset.map(|v| finite(v, 0.0)),
            rotation: self.rotation.map(|v| finite(v, 0.0)),
            scale: finite(self.scale, 1.0).clamp(0.05, 20.0),
        }
    }

    /// Row-major 3x3 rotation matrix from `[rx, ry, rz]` Euler angles in degrees (`Rz * Ry * Rx`).
    pub fn rotation_matrix(&self) -> weapon::math::M3 {
        let [rx, ry, rz] = self.sanitized().rotation.map(f32::to_radians);
        let (sx, cx) = rx.sin_cos();
        let (sy, cy) = ry.sin_cos();
        let (sz, cz) = rz.sin_cos();
        let mx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
        let my = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
        let mz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
        weapon::math::m3_mul(&mz, &weapon::math::m3_mul(&my, &mx))
    }

    /// Transform a point around `pivot`, then translate by `offset`.
    pub fn apply_point(&self, p: [f32; 3], pivot: [f32; 3]) -> [f32; 3] {
        let s = self.sanitized();
        if s.is_identity() {
            return p;
        }
        let rot = s.rotation_matrix();
        let rel = weapon::math::scale(weapon::math::sub(p, pivot), s.scale);
        weapon::math::add(
            weapon::math::add(pivot, weapon::math::mul(&rot, rel)),
            s.offset,
        )
    }

    /// Transform a direction/normal by the rotation matrix and renormalize.
    pub fn apply_normal(&self, n: [f32; 3]) -> [f32; 3] {
        if self.rotation.iter().all(|v| v.abs() < 1e-6) {
            return n;
        }
        let rotated = weapon::math::mul(&self.rotation_matrix(), n);
        weapon::math::normalize(rotated).unwrap_or(n)
    }
}

/// One pick in a recipe: these regions come from this source.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartPick {
    pub source: String,
    pub regions: Vec<BodyRegion>,
    /// Translation nudge `[x, y, z]` in Unreal units, applied after rebinding.
    #[serde(default, skip_serializing_if = "is_zero_v3")]
    pub offset: [f32; 3],
    /// Rotation nudge `[rx, ry, rz]` in degrees around the part centroid.
    #[serde(default, skip_serializing_if = "is_zero_v3")]
    pub rotation: [f32; 3],
    /// Uniform scale nudge around the part centroid.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub scale: f32,
}

impl Default for PartPick {
    fn default() -> Self {
        Self {
            source: String::new(),
            regions: Vec::new(),
            offset: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
        }
    }
}

impl PartPick {
    pub fn new(source: impl Into<String>, regions: Vec<BodyRegion>) -> Self {
        Self {
            source: source.into(),
            regions,
            ..Default::default()
        }
    }

    pub fn nudge(&self) -> PartNudge {
        PartNudge {
            offset: self.offset,
            rotation: self.rotation,
            scale: self.scale,
        }
    }
}

/// A saved mix: which source supplies each body region.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MixRecipe {
    /// Name of the new character.
    pub name: String,
    /// Source whose skeleton, animations and unpicked regions the mix uses.
    pub base: String,
    /// Region picks, applied in order (a later pick of the same region wins).
    #[serde(default)]
    pub parts: Vec<PartPick>,
    /// Source id -> where to load it. Optional for callers that pass closures.
    #[serde(default)]
    pub sources: BTreeMap<String, SourceRef>,
}

impl MixRecipe {
    /// Region -> source id after applying the base and every pick.
    pub fn assignment(&self) -> BTreeMap<BodyRegion, String> {
        let mut out: BTreeMap<BodyRegion, String> = BodyRegion::ALL
            .into_iter()
            .map(|r| (r, self.base.clone()))
            .collect();
        for pick in &self.parts {
            for &r in &pick.regions {
                out.insert(r, pick.source.clone());
            }
        }
        out
    }

    /// Region -> winning spatial nudge after applying the base and every pick.
    pub fn region_nudges(&self) -> BTreeMap<BodyRegion, PartNudge> {
        let mut out: BTreeMap<BodyRegion, PartNudge> = BodyRegion::ALL
            .into_iter()
            .map(|r| (r, PartNudge::default()))
            .collect();
        for pick in &self.parts {
            let nudge = pick.nudge();
            for &r in &pick.regions {
                out.insert(r, nudge);
            }
        }
        out
    }

    fn overrides(&self, id: &str) -> HashMap<String, CanonicalBone> {
        self.sources
            .get(id)
            .map(|s| s.bone_overrides.clone())
            .unwrap_or_default()
    }
}

/// What a viewer needs to offer a source in its part picker.
#[derive(Debug, Clone, Serialize)]
pub struct SourceSummary {
    pub name: String,
    pub bone_count: usize,
    pub triangle_count: usize,
    /// Triangles per region; regions with none are absent.
    pub regions: BTreeMap<BodyRegion, usize>,
    /// Landmark -> source bone name.
    pub landmarks: BTreeMap<CanonicalBone, String>,
    /// Landmarks the mixer requires but could not find (empty = mixable).
    pub missing_core: Vec<CanonicalBone>,
}

pub fn summarize(
    closure: &CharacterClosure,
    bone_overrides: &HashMap<String, CanonicalBone>,
) -> SourceSummary {
    let ch = &closure.character;
    let rig = RigMap::build(&ch.skeleton, bone_overrides);
    SourceSummary {
        name: ch.name.clone(),
        bone_count: ch.skeleton.bone_count(),
        triangle_count: ch.mesh.indices.len() / 3,
        regions: region_triangle_counts(&ch.mesh, &rig),
        landmarks: rig
            .landmarks
            .iter()
            .map(|(&c, &i)| (c, ch.skeleton.bones[i].name.clone()))
            .collect(),
        missing_core: rig.missing_core(),
    }
}

/// Build the mixed character. `sources` maps every id the recipe uses to its
/// loaded closure.
pub fn mix(
    recipe: &MixRecipe,
    sources: &HashMap<String, CharacterClosure>,
) -> Result<CharacterClosure> {
    let get = |id: &str| {
        sources.get(id).ok_or_else(|| {
            ParseError::Unsupported(format!("mix recipe references unknown source `{id}`"))
        })
    };
    let base = get(&recipe.base)?;
    let target_skel = &base.character.skeleton;
    let target = PosedRig::new(
        target_skel,
        RigMap::build(target_skel, &recipe.overrides(&recipe.base)),
        BindConvention::detect(&base.character),
    );

    // Group regions by (source, nudge), in recipe order for stable slot numbering.
    let assignment = recipe.assignment();
    let nudges = recipe.region_nudges();
    let mut order: Vec<String> = vec![recipe.base.clone()];
    for pick in &recipe.parts {
        if !order.contains(&pick.source) {
            order.push(pick.source.clone());
        }
    }

    let mut character = IrCharacter::new(recipe.name.clone());
    character.skeleton = target_skel.clone();
    character.animations = base.character.animations.clone();
    character.mesh.name = recipe.name.clone();
    character.mesh.legacy_placement = base.character.mesh.legacy_placement;

    let mut out = CharacterClosure::new(
        CharacterSource::Mixed {
            name: recipe.name.clone(),
            sources: order.clone(),
        },
        character,
    );
    let mut triangles_by_slot: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
    // Which extracted piece each output vertex came from (distinct per part group).
    let mut vertex_part: Vec<usize> = Vec::new();
    let mut vertex_cut: Vec<bool> = Vec::new();
    let mut source_slot_map: HashMap<(String, usize), usize> = HashMap::new();
    let mut piece_index = 0usize;

    for id in &order {
        let mut by_nudge: BTreeMap<
            (bool, ([u32; 3], [u32; 3], u32)),
            (PartNudge, BTreeSet<BodyRegion>),
        > = BTreeMap::new();
        for (&r, s) in &assignment {
            if s == id {
                let n = nudges.get(&r).copied().unwrap_or_default().sanitized();
                // Identity pieces (false) always sort before nudged pieces (true).
                let entry = by_nudge
                    .entry((!n.is_identity(), n.key()))
                    .or_insert_with(|| (n, BTreeSet::new()));
                entry.1.insert(r);
            }
        }
        if by_nudge.is_empty() {
            continue;
        }
        let src = get(id)?;
        let src_ch = &src.character;
        let src_rig = RigMap::build(&src_ch.skeleton, &recipe.overrides(id));
        let mut retarget: Option<Option<Retargeter>> = None;
        let mut morph_loss_noted = false;

        for (_, (nudge, regions)) in by_nudge {
            let (piece, piece_cuts) =
                part::extract_part_with_cuts(&src_ch.mesh, &src_rig, &regions);
            let region_list = regions
                .iter()
                .map(|r| format!("{r:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            if piece.indices.is_empty() {
                out.report.note(
                    FidelitySeverity::Warning,
                    "mesh",
                    format!("{id} ({}) has no triangles in {region_list}", src_ch.name),
                );
                continue;
            }
            if retarget.is_none() {
                retarget = Some(if id == &recipe.base {
                    None
                } else {
                    let source = PosedRig::new(
                        &src_ch.skeleton,
                        src_rig.clone(),
                        BindConvention::detect(src_ch),
                    );
                    Some(Retargeter::new(&source, &target).map_err(|e| {
                        ParseError::Unsupported(format!(
                            "cannot rebind {id} ({}): {e}",
                            src_ch.name
                        ))
                    })?)
                });
            }
            let retarget_ref = retarget.as_ref().and_then(|o| o.as_ref());

            let vertex_base = out.character.mesh.vertices.len() as u32;
            let mut verts: Vec<crate::ir::IrVertex> = piece
                .vertices
                .iter()
                .map(|v| match retarget_ref {
                    Some(r) => r.retarget_vertex(v),
                    None => v.clone(),
                })
                .collect();

            let nudged = !nudge.is_identity();
            if nudged && !verts.is_empty() {
                let n = verts.len() as f32;
                let mut sum = [0.0f32; 3];
                for v in &verts {
                    for k in 0..3 {
                        sum[k] += v.position[k];
                    }
                }
                let centroid = [sum[0] / n, sum[1] / n, sum[2] / n];
                for v in &mut verts {
                    v.position = nudge.apply_point(v.position, centroid);
                    v.normal = nudge.apply_normal(v.normal);
                }
            }

            let cur_piece = piece_index;
            piece_index += 1;
            out.character.mesh.vertices.extend(verts);
            vertex_part.resize(out.character.mesh.vertices.len(), cur_piece);
            if nudged {
                // Keep deliberately nudged parts from snapping back onto un-nudged seams.
                vertex_cut.resize(out.character.mesh.vertices.len(), false);
            } else {
                vertex_cut.extend(piece_cuts);
            }

            for section in &piece.sections {
                let src_slot = section.material_index.max(0) as usize;
                let new_slot = *source_slot_map
                    .entry((id.clone(), src_slot))
                    .or_insert_with(|| {
                        let new = out.character.mesh.materials.len();
                        let mut slot = src_ch
                            .mesh
                            .materials
                            .get(src_slot)
                            .copied()
                            .unwrap_or_default();
                        // Actor skin lists index the mixed mesh's own slots.
                        slot.skin_index = new as i32;
                        out.character.mesh.materials.push(slot);
                        out.materials
                            .push(src.materials.get(src_slot).cloned().flatten());
                        out.textures
                            .push(src.textures.get(src_slot).cloned().flatten());
                        out.normal_textures
                            .push(src.normal_textures.get(src_slot).cloned().flatten());
                        new
                    });
                let start = section.first_index as usize;
                let end = start + section.index_count as usize;
                triangles_by_slot
                    .entry(new_slot)
                    .or_default()
                    .extend(piece.indices[start..end].iter().map(|i| i + vertex_base));
            }

            if !src_ch.mesh.morph_targets.is_empty() && !morph_loss_noted {
                morph_loss_noted = true;
                out.report.loss(
                    FidelitySeverity::Lossy,
                    "mesh",
                    format!("{id}: vertex morph targets are not carried into mixed parts"),
                );
            }
            match retarget_ref {
                None => out
                    .report
                    .preserve(format!("{region_list} from base {id} ({})", src_ch.name)),
                Some(r) => out.report.note(
                    FidelitySeverity::Info,
                    "mesh",
                    format!(
                        "{region_list} from {id} ({}), rebound onto {} at scale {:.3}",
                        src_ch.name,
                        base.character.name,
                        r.scale()
                    ),
                ),
            }
        }
    }

    for (slot, indices) in triangles_by_slot {
        let mesh = &mut out.character.mesh;
        mesh.sections.push(IrMeshSection {
            material_index: slot as i32,
            first_index: mesh.indices.len() as u32,
            index_count: indices.len() as u32,
        });
        mesh.indices.extend(indices);
    }
    out.character.sync_mesh_skeleton();

    let distinct_cut_parts = vertex_cut
        .iter()
        .zip(&vertex_part)
        .filter(|(&cut, _)| cut)
        .map(|(_, &part)| part)
        .collect::<BTreeSet<_>>()
        .len();
    if distinct_cut_parts > 1 {
        let region: Vec<BodyRegion> = out
            .character
            .mesh
            .vertices
            .iter()
            .map(|v| {
                let bone = v.influences.first().map_or(0, |i| i.bone as usize);
                target.rig.bone_region(bone)
            })
            .collect();
        let height = target_height(&target);
        let stats = seam::weld_seams(
            &mut out.character.mesh,
            &vertex_part,
            &region,
            &vertex_cut,
            SEAM_REACH * height,
        );
        let collapsed = seam::drop_collapsed_triangles(&mut out.character.mesh);
        out.report.note(
            FidelitySeverity::Info,
            "mesh",
            format!(
                "welded {} seam vertices onto neighbouring parts ({} left open: no neighbour within {:.0}% of pelvis-head height); removed {collapsed} triangle(s) the weld collapsed",
                stats.snapped,
                stats.unmatched,
                SEAM_REACH * 100.0
            ),
        );
    }
    Ok(out)
}

/// How far (as a fraction of pelvis-to-head height) a border vertex may move
/// to close a seam. Neck and shoulder rings of humanoid parts land within
/// a few percent of each other after rebinding; much further means the
/// parts do not actually meet there.
const SEAM_REACH: f32 = 0.12;

fn target_height(target: &PosedRig) -> f32 {
    let at = |c: CanonicalBone| target.rig.landmarks.get(&c).map(|&i| target.positions[i]);
    match (at(CanonicalBone::Pelvis), at(CanonicalBone::Head)) {
        (Some(p), Some(h)) => (0..3).map(|k| (p[k] - h[k]).powi(2)).sum::<f32>().sqrt(),
        _ => 0.0,
    }
}

/// Load a source character from disk with materials and textures resolved
/// from the package and nearby game directories.
pub fn load_source(id: &str, source: &SourceRef) -> Result<CharacterClosure> {
    use crate::assets::ue1;
    use crate::convert::character::{
        load_ue2_closure, load_ue3_closure, load_ue45_closure, resolve_ue2_slots_from_search,
        resolve_ue3_slots_from_search,
    };
    use crate::convert::map::default_search_dirs;
    use crate::package::{EngineGeneration, Package};

    let (pkg, data) = Package::open(&source.package)?;
    let path = source.package.display().to_string();
    let package_name = source
        .package
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(id)
        .to_string();
    let object_name = source.asset.clone();

    let mut closure = match pkg.header.generation {
        EngineGeneration::Ue2 => {
            let skin_data: Vec<Vec<u8>> = source
                .skins
                .iter()
                .map(std::fs::read)
                .collect::<std::io::Result<_>>()?;
            let skin_pkgs: Vec<Package> = skin_data
                .iter()
                .map(|d| Package::parse(d))
                .collect::<Result<_>>()?;
            let skins: Vec<(&Package, &[u8])> = skin_pkgs
                .iter()
                .zip(&skin_data)
                .map(|(p, d)| (p, d.as_slice()))
                .collect();
            let mut closure = load_ue2_closure(
                CharacterSource::Ue2Package {
                    path,
                    package_name,
                    object_name,
                },
                &pkg,
                &data,
                source.asset.as_deref(),
                &skins,
            )?;
            let dirs = default_search_dirs(&source.package, &[]);
            resolve_ue2_slots_from_search(&mut closure, &pkg, &data, &dirs);
            closure
        }
        EngineGeneration::Ue1 => {
            let ch = ue1::read_character(&pkg, &data)?;
            CharacterClosure::new(
                CharacterSource::Ue1Package {
                    path,
                    package_name,
                    object_name,
                },
                ch,
            )
        }
        EngineGeneration::Ue3 => {
            let mut closure = load_ue3_closure(
                CharacterSource::Ue3Package {
                    path,
                    package_name,
                    object_name,
                },
                &pkg,
                &data,
                source.asset.as_deref(),
            )?;
            let dirs = default_search_dirs(&source.package, &[]);
            resolve_ue3_slots_from_search(&mut closure, &pkg, &data, &dirs);
            closure
        }
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => load_ue45_closure(
            CharacterSource::Ue45Package {
                path,
                package_name,
                object_name,
            },
            &source.package,
            source.asset.as_deref(),
        )?,
    };
    closure.character.mesh.ensure_smooth_normals();
    Ok(closure)
}

#[cfg(test)]
mod tests {
    use super::retarget::tests::figure;
    use super::*;
    use crate::ir::{IrInfluence, IrMeshMaterial, IrVertex};

    /// A figure with one triangle per bone, each bone's triangle in its own slot.
    fn character(name: &str, up: [f32; 3], side: [f32; 3], h: f32) -> CharacterClosure {
        let skel = figure(up, side, h, 0.0);
        let g = skel.global_bind_matrices();
        let mut ch = IrCharacter::new(name);
        ch.skeleton = skel.clone();
        for (b, m) in g.iter().enumerate() {
            let p = [m[12], m[13], m[14]];
            for k in 0..3 {
                let mut v = IrVertex::new([p[0] + k as f32, p[1], p[2]], [0.0, 0.0]);
                v.influences.push(IrInfluence {
                    bone: b as u32,
                    weight: 1.0,
                });
                ch.mesh.add_vertex(v);
            }
            ch.mesh
                .indices
                .extend([0, 1, 2].map(|k| (b * 3 + k) as u32));
            ch.mesh.sections.push(IrMeshSection {
                material_index: b as i32,
                first_index: (b * 3) as u32,
                index_count: 3,
            });
            ch.mesh.materials.push(IrMeshMaterial {
                poly_flags: 0,
                texture_ref: b as i32,
                skin_index: b as i32,
            });
        }
        ch.sync_mesh_skeleton();
        CharacterClosure::new(
            CharacterSource::Ue2Package {
                path: format!("{name}.ukx"),
                package_name: name.into(),
                object_name: None,
            },
            ch,
        )
    }

    fn recipe(parts: Vec<PartPick>) -> MixRecipe {
        MixRecipe {
            name: "Mixed".into(),
            base: "a".into(),
            parts,
            sources: BTreeMap::new(),
        }
    }

    #[test]
    fn summary_lists_regions_and_landmarks() {
        let a = character("A", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0);
        let s = summarize(&a, &HashMap::new());
        assert!(s.missing_core.is_empty());
        assert_eq!(s.regions[&BodyRegion::Head], 2); // neck + head
        assert_eq!(s.landmarks[&CanonicalBone::LeftHand], "hand_l");
    }

    #[test]
    fn base_only_mix_reproduces_the_base_geometry() {
        let a = character("A", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0);
        let sources = HashMap::from([("a".to_string(), a.clone())]);
        let m = mix(&recipe(vec![]), &sources).unwrap();
        assert_eq!(
            m.character.mesh.indices.len(),
            a.character.mesh.indices.len()
        );
        assert_eq!(
            m.character.mesh.vertices.len(),
            a.character.mesh.vertices.len()
        );
        assert_eq!(m.character.skeleton, a.character.skeleton);
    }

    #[test]
    fn head_swap_across_engines_lands_on_base_head() {
        let a = character("A", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 180.0); // UE3+ style
        let b = character("B", [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], 60.0); // UE2 style
        let sources = HashMap::from([("a".to_string(), a.clone()), ("b".to_string(), b)]);
        let m = mix(
            &recipe(vec![PartPick::new("b", vec![BodyRegion::Head])]),
            &sources,
        )
        .unwrap();
        // Same triangle count: head (2 tris) swapped, nothing lost or doubled.
        assert_eq!(
            m.character.mesh.indices.len(),
            a.character.mesh.indices.len()
        );
        // The swapped head triangle's first vertex sits on A's head bone (scaled x3).
        let head_bone = a.character.skeleton.bone_index("head").unwrap() as u32;
        let b_start = a.character.mesh.vertices.len() - 6; // A minus its neck+head verts
        let v = m.character.mesh.vertices[b_start..]
            .iter()
            .find(|v| v.influences[0].bone == head_bone)
            .unwrap();
        assert!((v.position[2] - 180.0).abs() < 1e-2, "{:?}", v.position);
        // B's slots were appended after A's surviving ones.
        assert_eq!(
            m.character.mesh.materials.len(),
            m.character.mesh.sections.len()
        );
        assert!(matches!(m.source, CharacterSource::Mixed { .. }));
    }

    #[test]
    fn unknown_source_is_an_error() {
        let a = character("A", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 100.0);
        let sources = HashMap::from([("a".to_string(), a)]);
        let r = recipe(vec![PartPick::new("zzz", vec![BodyRegion::Head])]);
        assert!(mix(&r, &sources).unwrap_err().to_string().contains("zzz"));
    }

    #[test]
    fn recipe_round_trips_as_json() {
        let r = recipe(vec![PartPick::new(
            "b",
            vec![BodyRegion::Head, BodyRegion::LeftArm],
        )]);
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"left_arm\""));
        assert!(!json.contains("offset"));
        assert_eq!(serde_json::from_str::<MixRecipe>(&json).unwrap(), r);

        let legacy =
            r#"{"name":"M","base":"a","parts":[{"source":"b","regions":["head"]}],"sources":{}}"#;
        let parsed: MixRecipe = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.parts[0].offset, [0.0; 3]);
        assert_eq!(parsed.parts[0].rotation, [0.0; 3]);
        assert_eq!(parsed.parts[0].scale, 1.0);
    }

    #[test]
    fn nudged_part_moves_rotates_scales_without_disturbing_rest() {
        let a = character("A", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 180.0);
        let b = character("B", [0.0, 0.0, 1.0], [1.0, 0.0, 0.0], 180.0);
        let sources = HashMap::from([("a".to_string(), a.clone()), ("b".to_string(), b)]);
        let base_only = mix(&recipe(vec![]), &sources).unwrap();
        let nudged = mix(
            &recipe(vec![PartPick {
                source: "b".into(),
                regions: vec![BodyRegion::Head],
                offset: [0.0, 0.0, 12.0],
                rotation: [0.0, 0.0, 90.0],
                scale: 2.0,
            }]),
            &sources,
        )
        .unwrap();
        let neck_bone = a.character.skeleton.bone_index("neck_01").unwrap() as u32;
        let head_bone = a.character.skeleton.bone_index("head").unwrap() as u32;
        let avg_z = |c: &CharacterClosure, in_head_part: bool| {
            let pts: Vec<f32> = c
                .character
                .mesh
                .vertices
                .iter()
                .filter(|v| {
                    let b = v.influences[0].bone;
                    (b == head_bone || b == neck_bone) == in_head_part
                })
                .map(|v| v.position[2])
                .collect();
            pts.iter().sum::<f32>() / pts.len() as f32
        };
        assert!(
            ((avg_z(&nudged, true) - avg_z(&base_only, true)) - 12.0).abs() < 1e-2,
            "head piece centroid Z should shift by +12 UU"
        );
        assert!(
            (avg_z(&nudged, false) - avg_z(&base_only, false)).abs() < 1e-3,
            "non-head vertices should stay put"
        );

        // Nudging a region on the base character alone does not split-weld spuriously.
        let base_nudged = mix(
            &recipe(vec![PartPick {
                source: "a".into(),
                regions: vec![BodyRegion::Head],
                offset: [0.0, 0.0, 8.0],
                rotation: [0.0; 3],
                scale: 1.0,
            }]),
            &sources,
        )
        .unwrap();
        assert!(
            ((avg_z(&base_nudged, true) - avg_z(&base_only, true)) - 8.0).abs() < 1e-2,
            "base head piece should shift by +8 UU without seam-weld interference"
        );
        assert!(
            !base_nudged
                .report
                .decisions
                .iter()
                .any(|d| d.message.starts_with("welded")),
            "single-source split should not emit a seam-weld pass"
        );
    }

    #[test]
    fn loads_ue4_skeletal_mesh_source() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-assets/ue4/cooked/CodeVein/SK_Inner_Female1.uasset");
        if !path.exists() {
            return;
        }
        struct VerGuard {
            _lock: std::sync::MutexGuard<'static, ()>,
            prev: Option<crate::package::ue_version::UeVersion>,
        }
        impl Drop for VerGuard {
            fn drop(&mut self) {
                crate::package::ue_version::set_default(self.prev);
            }
        }
        let _guard = VerGuard {
            _lock: crate::package::ue_version::test_lock(),
            prev: crate::package::ue_version::default_version(),
        };
        crate::package::ue_version::set_default(Some(crate::package::ue_version::ue(4, 18)));
        let src = SourceRef {
            package: path,
            skins: Vec::new(),
            asset: None,
            bone_overrides: HashMap::new(),
        };
        let closure = load_source("cv", &src).unwrap();
        assert!(matches!(
            closure.source,
            CharacterSource::Ue45Package { .. }
        ));
        assert!(!closure.character.mesh.vertices.is_empty());
        assert!(!closure.character.skeleton.bones.is_empty());
    }

    #[test]
    fn loads_ue3_closure_with_asset_and_materials() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test-assets/CH_Krall_Cine.upk");
        if !path.exists() {
            return;
        }
        let src = SourceRef {
            package: path,
            skins: Vec::new(),
            asset: Some("SK_CH_Krall_Cine_Male01".into()),
            bone_overrides: HashMap::new(),
        };
        let closure = load_source("krall", &src).unwrap();
        assert!(matches!(closure.source, CharacterSource::Ue3Package { .. }));
        assert_eq!(closure.character.name, "SK_CH_Krall_Cine_Male01");
        assert!(!closure.character.mesh.vertices.is_empty());
        assert_eq!(
            closure.materials.len(),
            closure.character.mesh.materials.len()
        );
    }
}
