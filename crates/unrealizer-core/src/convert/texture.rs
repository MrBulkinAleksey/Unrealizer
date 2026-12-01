//! Texture conversion helpers: mipmap regeneration for now (target-format
//! re-encoding lives in `codecs::texture`, called directly by asset
//! serializers once those exist).
//!
//! Source pixel-format provenance for `Format`-less UC2/UE2 textures is
//! intentionally **not** re-derived here: that inference already lives once in
//! `assets::texture::infer_format` (4Bpp→RGBA8, 3Bpp→RGB8, 1Bpp→P8,
//! block-aligned→DXT1, palette-less P8→grayscale ramp), validated by the
//! `UC2Characters.utx` / `UC2PlayerPictures.utx` work. The convert path
//! records provenance through `ConvertedPackage::with_provenance` instead of
//! pretending `generate_mip_chain` is the place that resolves source format.

use image::{imageops, RgbaImage};

use crate::error::{ParseError, Result};
use crate::ir::IrTextureMip;

/// Regenerates a full mip chain from `base` (mip 0) down to a 1x1 level,
/// using a Lanczos3 downscale filter at each step (`shared/conversion-rules.md`
/// "Mipmap regen"). Used whenever a target format needs mips the source
/// didn't provide, or more levels than the source had.
pub fn generate_mip_chain(base: &IrTextureMip) -> Result<Vec<IrTextureMip>> {
    let mut image =
        RgbaImage::from_raw(base.width, base.height, base.pixels.clone()).ok_or_else(|| {
            ParseError::InvalidData {
                offset: 0,
                message: format!(
                    "mip buffer doesn't match its declared {}x{} dimensions",
                    base.width, base.height
                ),
            }
        })?;

    let mut mips = vec![base.clone()];
    let (mut width, mut height) = (base.width, base.height);

    while width > 1 || height > 1 {
        width = (width / 2).max(1);
        height = (height / 2).max(1);
        image = imageops::resize(&image, width, height, imageops::FilterType::Lanczos3);
        mips.push(IrTextureMip::new(width, height, image.clone().into_raw())?);
    }

    Ok(mips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_a_full_chain_down_to_1x1() {
        let base = IrTextureMip::new(8, 4, vec![200u8; 8 * 4 * 4]).unwrap();
        let mips = generate_mip_chain(&base).unwrap();
        let sizes: Vec<(u32, u32)> = mips.iter().map(|m| (m.width, m.height)).collect();
        assert_eq!(sizes, vec![(8, 4), (4, 2), (2, 1), (1, 1)]);
    }

    #[test]
    fn solid_color_stays_solid_through_downscaling() {
        let base = IrTextureMip::new(16, 16, [10u8, 20, 30, 255].repeat(16 * 16)).unwrap();
        let mips = generate_mip_chain(&base).unwrap();
        let smallest = mips.last().unwrap();
        assert_eq!(smallest.width, 1);
        assert_eq!(smallest.height, 1);
        // Lanczos can ring near hard edges, but a perfectly uniform image
        // should downscale to (very close to) the same flat color.
        for (channel, expected) in smallest.pixels.iter().zip([10, 20, 30, 255]) {
            assert!((*channel as i32 - expected).abs() <= 2);
        }
    }

    #[test]
    fn already_1x1_mip_returns_itself_only() {
        let base = IrTextureMip::new(1, 1, vec![1, 2, 3, 4]).unwrap();
        let mips = generate_mip_chain(&base).unwrap();
        assert_eq!(mips.len(), 1);
    }
}
