//! UE5 asset deserialization.
//!
//! UE5 shares UE4's `UTexture2D` platform-data layout — see
//! `assets::ue4::texture` for the implementation and its documented
//! confidence caveats (the UE5-only differences — no per-mip `cooked`
//! bool, `FileVersionUE5` in the header — are handled inside that reader).
pub mod skeleton;

pub mod texture {
    pub use crate::assets::ue4::texture::read_texture;
}
