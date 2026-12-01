//! Character closure validation tests.

use unrealizer_core::convert::validate_closure;
use unrealizer_core::ir::closure::{CharacterClosure, CharacterSource};
use unrealizer_core::ir::fidelity::FidelitySeverity;
use unrealizer_core::ir::{IrBone, IrCharacter, IrInfluence, IrVertex};

fn make_character(name: &str, bone_count: usize) -> IrCharacter {
    let mut character = IrCharacter::new(name);
    for i in 0..bone_count {
        let parent = if i == 0 { -1 } else { 0 };
        character
            .skeleton
            .add_bone(IrBone::new(format!("bone_{}", i), parent));
    }
    let mut vertex = IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]);
    vertex.influences.push(IrInfluence {
        bone: 0,
        weight: 1.0,
    });
    character.mesh.add_vertex(vertex);
    character.sync_mesh_skeleton();
    character
}

#[test]
fn validates_a_valid_skeleton_character() {
    let character = make_character("Valid", 2);
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_ok());
    assert!(!closure.report.has_loss());
}

#[test]
fn rejects_character_with_empty_mesh() {
    let mut character = IrCharacter::new("EmptyMesh");
    character.skeleton.add_bone(IrBone::new("root", -1));
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_character_with_empty_skeleton() {
    let character = make_character("NoBones", 0);
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_influence_with_unknown_bone() {
    let mut character = IrCharacter::new("BadInfluence");
    character.skeleton.add_bone(IrBone::new("root", -1));
    let mut vertex = IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]);
    vertex.influences.push(IrInfluence {
        bone: 9,
        weight: 1.0,
    });
    character.mesh.add_vertex(vertex);
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_non_finite_vertex_position() {
    let mut character = IrCharacter::new("NaNPos");
    character.skeleton.add_bone(IrBone::new("root", -1));
    let mut vertex = IrVertex::new([f32::NAN, 0.0, 0.0], [0.0, 0.0]);
    vertex.influences.push(IrInfluence {
        bone: 0,
        weight: 1.0,
    });
    character.mesh.add_vertex(vertex);
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_negative_influence_weight() {
    let mut character = IrCharacter::new("NegWeight");
    character.skeleton.add_bone(IrBone::new("root", -1));
    let mut vertex = IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]);
    vertex.influences.push(IrInfluence {
        bone: 0,
        weight: -1.0,
    });
    character.mesh.add_vertex(vertex);
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_skeleton_bone_with_invalid_parent() {
    let mut character = IrCharacter::new("BadParent");
    character.skeleton.add_bone(IrBone::new("root", -1));
    character.skeleton.add_bone(IrBone::new("child", 5));
    let mut vertex = IrVertex::new([0.0, 0.0, 0.0], [0.0, 0.0]);
    vertex.influences.push(IrInfluence {
        bone: 0,
        weight: 1.0,
    });
    character.mesh.add_vertex(vertex);
    character.sync_mesh_skeleton();
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_err());
}

#[test]
fn rejects_missing_required_texture_dependency() {
    let character = make_character("SkinDep", 1);
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    closure.textures.push(None);
    assert!(validate_closure(&mut closure).is_err());
    assert!(
        closure.report.has_loss()
            || closure
                .report
                .decisions
                .iter()
                .any(|d| d.severity == FidelitySeverity::Error)
    );
}

#[test]
fn records_preservation_for_valid_character() {
    let character = make_character("Preserved", 2);
    let mut closure = CharacterClosure::new(
        CharacterSource::Ue1Package {
            path: "x.u".into(),
            package_name: "X".into(),
            object_name: None,
        },
        character,
    );
    assert!(validate_closure(&mut closure).is_ok());
    // No lost decisions expected for this trivial valid fixture.
    for decision in &closure.report.decisions {
        assert_ne!(decision.severity, FidelitySeverity::Lossy);
        assert_ne!(decision.severity, FidelitySeverity::Error);
    }
}
