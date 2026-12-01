//! Cooked UE4/UE5 `Texture2D` (CUE4Parse `UTexture.cs`, `UTexture2D.cs`,
//! `FTexturePlatformData.cs`, `FTexture2DMipMap.cs`).
//!
//! Mips whose bytes live in a `.ubulk` we were not given are skipped, so a
//! texture still exports at the largest size that is present.

use super::bulk::{read_bulk, BulkFiles};
use super::props::{skip_object_guid, Ctx};
use crate::assets::ue4::texture::{expected_mip_bytes, format_from_pixel_format_string};
use crate::binary::BinaryReader;
use crate::codecs::texture;
use crate::error::{ParseError, Result};
use crate::ir::{IrTexture, IrTextureMip};
use crate::package::primitives::read_fstring_fixed;
use crate::package::{ExportEntry, Package};

pub fn read_texture(
    pkg: &Package,
    export: &ExportEntry,
    data: &[u8],
    ubulk: Option<&[u8]>,
) -> Result<IrTexture> {
    let ctx = Ctx::new(pkg)?;
    let mut r = BinaryReader::new(data);
    r.seek(export.serial_offset as u64);
    ctx.read_object_props(&mut r, "Texture2D")?;
    skip_object_guid(&mut r)?;
    r.skip(2)?; // UTexture FStripDataFlags
    r.skip(2)?; // UTexture2D FStripDataFlags
    if !r.read_bool32()? {
        return Err(ParseError::Unsupported(
            "this texture is not cooked (editor asset): only cooked game textures are read".into(),
        ));
    }
    let with_mips = !ctx.at_least(5, 3) || r.read_bool32()?;
    if ctx.name(&mut r)? == "None" {
        return Err(ParseError::Unsupported(
            "texture has no cooked platform data".into(),
        ));
    }
    r.skip(if ctx.at_least(4, 20) { 8 } else { 4 })?; // SkipOffset

    // FTexturePlatformData
    if ctx.at_least(5, 2) {
        if r.read_u8()? != 0 {
            return Err(ParseError::Unsupported(
                "texture platform data refers to derived data (not cooked into the package)".into(),
            ));
        }
        r.skip(15)?;
    } else if ctx.at_least(5, 0) {
        r.skip(16)?;
    }
    r.skip(8)?; // SizeX, SizeY
    let packed = r.read_u32()?;
    let at = r.position();
    let pf = read_fstring_fixed(&mut r)?;
    let format = format_from_pixel_format_string(&pf).ok_or_else(|| ParseError::InvalidData {
        offset: at,
        message: format!("unsupported texture pixel format {pf:?}"),
    })?;
    if packed & (1 << 30) != 0 {
        r.skip(8)?; // FOptTexturePlatformData
    }
    if packed & (1 << 29) != 0 {
        return Err(ParseError::Unsupported(
            "UE5.4+ textures with a CPU copy are not supported yet".into(),
        ));
    }
    r.skip(4)?; // FirstMipToSerialize
    let n = r.read_i32()?;
    if !(0..=32).contains(&n) {
        return Err(ParseError::InvalidData {
            offset: r.position(),
            message: format!("implausible mip count {n}"),
        });
    }
    let files = BulkFiles {
        data,
        ubulk,
        start: pkg.header.bulk_data_start_offset,
        ue4: ctx.ue4,
    };
    let mut tex = IrTexture::new(export.object_name.clone());
    for _ in 0..n {
        if !ctx.at_least(5, 0) {
            r.skip(4)?; // bCooked
        }
        let bytes = if with_mips {
            read_bulk(&mut r, &files)?
        } else {
            None
        };
        let w = r.read_i32()?;
        let h = r.read_i32()?;
        if ctx.at_least(4, 20) {
            r.skip(4)?; // SizeZ
        }
        let Some(bytes) = bytes else {
            if tex.mips.is_empty() {
                continue; // streamed and not given: try the next size down
            }
            break;
        };
        if w <= 0 || h <= 0 {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!("implausible mip size {w}x{h}"),
            });
        }
        let (w, h) = (w as u32, h as u32);
        let want = expected_mip_bytes(format, w, h);
        if want != 0 && bytes.len() < want {
            return Err(ParseError::InvalidData {
                offset: r.position(),
                message: format!(
                    "{w}x{h} {pf} mip has {} bytes, expected {want}",
                    bytes.len()
                ),
            });
        }
        let bytes = if want != 0 { &bytes[..want] } else { bytes };
        tex.push_mip(IrTextureMip::new(
            w,
            h,
            texture::decode(format, bytes, w, h)?,
        )?)?;
    }
    if tex.mips.is_empty() {
        return Err(ParseError::Unsupported(
            "none of this texture's mips are in the package (they need its .ubulk)".into(),
        ));
    }
    Ok(tex)
}
