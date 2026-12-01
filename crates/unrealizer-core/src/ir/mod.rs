//! Intermediate Representation (IR): canonical in-memory forms for character
//! and material assets. All readers produce IR; all writers and exporters consume IR.

pub mod animation;
pub mod character;
pub mod closure;
pub mod fidelity;
pub mod level;
pub mod material;
pub mod math;
pub mod mesh;
pub mod skeleton;
pub mod sound;
pub mod texture;

pub use animation::{IrAnimNotify, IrAnimSequence, IrBoneTrack};
pub use character::IrCharacter;
pub use closure::CharacterClosure;
pub use fidelity::{FidelityDecision, FidelityReport, FidelitySeverity};
pub use level::{IrActor, IrBspPoly, IrLevel, IrLight, IrLightKind};
pub use mesh::{
    IrInfluence, IrMeshMaterial, IrMeshSection, IrMorphSequence, IrMorphTarget, IrSkeletalMesh,
    IrSocket, IrVertex,
};
pub use skeleton::{IrBone, IrSkeleton};
pub use sound::{AudioFormat, IrSound};
pub use texture::{IrTexture, IrTextureMip};
