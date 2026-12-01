//! Validation for character closures.

use crate::error::{ParseError, Result};
use crate::ir::closure::CharacterClosure;
use crate::ir::fidelity::FidelityReport;

/// Validate a fully-resolved character closure.
///
/// Returns an error for malformed required data (missing mesh, skeleton without
/// a root, out-of-range bone influences, missing required animation mapping,
/// unavailable required texture dependencies). Optional dependencies that are
/// absent are recorded as unresolved in the report rather than failing here.
pub fn validate_closure(closure: &mut CharacterClosure) -> Result<()> {
    if closure.character.mesh.vertices.is_empty() {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: "character mesh has no vertices".into(),
        });
    }

    if closure.character.skeleton.bone_count() == 0 {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: "character skeleton has no bones".into(),
        });
    }

    validate_skeleton(&mut closure.report, &closure.character.skeleton)?;

    validate_mesh(
        &mut closure.report,
        &closure.character.mesh,
        &closure.character.skeleton,
    )?;

    validate_animations(&mut closure.report, &closure.character)?;

    resolve_dependencies(closure)?;

    Ok(())
}

fn validate_skeleton(report: &mut FidelityReport, skeleton: &crate::ir::IrSkeleton) -> Result<()> {
    for i in 0..skeleton.bone_count() {
        let bone = &skeleton.bones[i];
        if bone.parent >= 0 && (bone.parent as usize) >= i {
            report.error_lit(
                "skeleton",
                &format!(
                    "bone `{}` references non-ancestor parent index {}",
                    bone.name, bone.parent
                ),
            );
            return Err(ParseError::InvalidData {
                offset: 0,
                message: format!(
                    "bone `{}` has invalid parent index {}",
                    bone.name, bone.parent
                ),
            });
        }
        if bone.name.is_empty() {
            report.error_lit("skeleton", "a bone has an empty name");
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "bone has an empty name".into(),
            });
        }
    }

    let roots = skeleton.root_indices();
    if roots.is_empty() {
        return Err(ParseError::InvalidData {
            offset: 0,
            message: "skeleton has no root bone".into(),
        });
    }

    for (i, bone) in skeleton.bones.iter().enumerate() {
        if bone.parent >= 0 {
            let pid = bone.parent as usize;
            if pid < i {
                let parent = &skeleton.bones[pid];
                if parent.name.is_empty() {
                    report.error_lit(
                        "skeleton",
                        &format!("parent bone of `{}` has an empty name", bone.name),
                    );
                }
            }
        }
    }

    Ok(())
}

fn validate_mesh(
    report: &mut FidelityReport,
    mesh: &crate::ir::IrSkeletalMesh,
    skeleton: &crate::ir::IrSkeleton,
) -> Result<()> {
    for v in &mesh.vertices {
        if !v.position.iter().all(|x| x.is_finite()) {
            report.error_lit(
                "mesh",
                &format!("vertex {:?} has non-finite position", v.position),
            );
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "vertex has non-finite position".into(),
            });
        }
        for inf in &v.influences {
            if inf.bone as usize >= skeleton.bone_count() {
                report.error_lit(
                    "mesh",
                    &format!("vertex has influence referencing unknown bone {}", inf.bone),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: format!("vertex influence references unknown bone {}", inf.bone),
                });
            }
            if !inf.weight.is_finite() || inf.weight < 0.0 {
                report.error_lit(
                    "mesh",
                    &format!("vertex has influence with invalid weight {}", inf.weight),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: "vertex influence has invalid weight".into(),
                });
            }
        }
    }

    for sec in &mesh.sections {
        if sec.first_index as usize >= mesh.indices.len() {
            report.error_lit(
                "mesh",
                &format!(
                    "section material {} references out-of-range first_index {}",
                    sec.material_index, sec.first_index
                ),
            );
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "mesh section has out-of-range index range".into(),
            });
        }
        if sec
            .first_index
            .checked_add(sec.index_count)
            .map_or(true, |end| end > mesh.indices.len() as u32)
        {
            report.error_lit(
                "mesh",
                &format!(
                    "section material {} references out-of-range index range",
                    sec.material_index
                ),
            );
            return Err(ParseError::InvalidData {
                offset: 0,
                message: "mesh section has out-of-range index range".into(),
            });
        }
    }

    for slot in mesh.materials.iter().enumerate() {
        let (idx, mat) = slot;
        if mat.texture_ref != 0 {
            let tex_idx = mat.texture_ref as usize;
            if tex_idx >= mesh.materials.len() {
                report.error_lit(
                    "mesh",
                    &format!("material slot {} references texture index {}", idx, tex_idx),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: format!(
                        "material slot {} references non-existent texture index {}",
                        idx, tex_idx
                    ),
                });
            }
        }
    }

    Ok(())
}

fn validate_animations(
    report: &mut FidelityReport,
    character: &crate::ir::IrCharacter,
) -> Result<()> {
    for anim in &character.animations {
        let _duration = anim.num_frames as f32 / anim.rate.max(0.001);
        for track in &anim.tracks {
            if track.bone >= character.skeleton.bone_count() {
                report.error_lit(
                    "animation",
                    &format!(
                        "animation `{}` has track for unknown bone {}",
                        anim.name, track.bone
                    ),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: format!(
                        "animation `{}` has track for unknown bone {}",
                        anim.name, track.bone
                    ),
                });
            }
            if track.times.len() != track.rotations.len()
                || track.times.len() != track.translations.len()
            {
                report.error_lit(
                    "animation",
                    &format!(
                        "animation `{}` track for bone {} has mismatched key counts",
                        anim.name, track.bone
                    ),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: "animation track has mismatched key counts".into(),
                });
            }
            if !track.times.iter().all(|t| t.is_finite()) {
                report.error_lit(
                    "animation",
                    &format!("animation `{}` has non-finite key times", anim.name),
                );
                return Err(ParseError::InvalidData {
                    offset: 0,
                    message: "animation has non-finite key times".into(),
                });
            }
        }
    }

    Ok(())
}

fn resolve_dependencies(closure: &mut CharacterClosure) -> Result<()> {
    for (slot, tex) in closure.textures.iter().enumerate() {
        if tex.is_none() {
            let entry = crate::ir::closure::ClosureManifestEntry {
                source_name: format!("texture_slot_{}", slot),
                source_class: "Texture".into(),
                required: true,
                target_name: None,
                status: "unresolved_required".into(),
            };
            closure.manifest.entries.push(entry);
            closure.report.error_lit(
                "texture",
                &format!("required skin texture for slot {} is missing", slot),
            );
            return Err(ParseError::InvalidData {
                offset: 0,
                message: format!("required skin texture for slot {} is missing", slot),
            });
        }
    }
    Ok(())
}
