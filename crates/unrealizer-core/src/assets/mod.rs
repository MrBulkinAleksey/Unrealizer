//! Per-engine asset deserializers (package objects → IR).

pub mod common;
pub mod golem;
pub mod level;
pub mod linear;
pub mod sound;
pub mod texture;
pub mod ue1;
pub mod ue2;
pub mod ue3;
pub mod ue4;
pub mod ue45;
pub mod ue5;

use crate::error::Result;
use crate::ir::IrTexture;
use crate::package::{EngineGeneration, Package};

/// Reads one texture export, dispatching to the right per-engine
/// deserializer by `package.header.generation`. UE1/UE2 share the
/// real-asset-validated `assets::texture` reader; UE3 and UE4/5 each have
/// their own platform-data layout.
pub fn read_texture(data: &[u8], package: &Package, export_index: usize) -> Result<IrTexture> {
    match package.header.generation {
        EngineGeneration::Ue1 | EngineGeneration::Ue2 => {
            let export = package.exports.get(export_index).ok_or(
                crate::error::ParseError::IndexOutOfRange {
                    offset: 0,
                    index: export_index as i64,
                    len: package.exports.len(),
                },
            )?;
            texture::read_texture_export(package, export, data)
        }
        EngineGeneration::Ue3 => ue3::texture::read_texture(data, package, export_index),
        EngineGeneration::Ue4 | EngineGeneration::Ue5 => {
            let export = package.exports.get(export_index).ok_or(
                crate::error::ParseError::IndexOutOfRange {
                    offset: 0,
                    index: export_index as i64,
                    len: package.exports.len(),
                },
            )?;
            ue45::texture::read_texture(package, export, data, None)
        }
    }
}
