//! Texture export to interchange file formats. PNG and TGA go through the
//! `image` crate; EXR goes through the `exr` crate.
//!
//! EXR export here is a straightforward `u8/255.0` upcast of the RGBA8 IR
//! to `f32`, not true HDR: `texture2ddecoder`'s BC6H decoder (the one HDR
//! source format this crate reads) already tonemaps to LDR RGBA8 before
//! the data ever reaches `IrTexture` (see `codecs::texture::block`'s
//! module doc comment), so there's no HDR data left to preserve by the
//! time export runs. Real HDR round-tripping would need a parallel f32 IR
//! path, deferred as follow-up.

use std::path::Path;

use image::RgbaImage;

use crate::error::{ParseError, Result};
use crate::ir::IrTextureMip;

fn to_rgba_image(mip: &IrTextureMip) -> Result<RgbaImage> {
    RgbaImage::from_raw(mip.width, mip.height, mip.pixels.clone()).ok_or_else(|| {
        ParseError::InvalidData {
            offset: 0,
            message: format!(
                "mip buffer doesn't match its declared {}x{} dimensions",
                mip.width, mip.height
            ),
        }
    })
}

fn save_via_image_crate(mip: &IrTextureMip, path: &Path) -> Result<()> {
    to_rgba_image(mip)?
        .save(path)
        .map_err(|e| ParseError::InvalidData {
            offset: 0,
            message: format!("failed to write {}: {e}", path.display()),
        })
}

pub fn save_png(mip: &IrTextureMip, path: &Path) -> Result<()> {
    save_via_image_crate(mip, path)
}

pub fn save_tga(mip: &IrTextureMip, path: &Path) -> Result<()> {
    save_via_image_crate(mip, path)
}

pub fn save_exr(mip: &IrTextureMip, path: &Path) -> Result<()> {
    let (width, height) = (mip.width as usize, mip.height as usize);
    exr::prelude::write_rgba_file(path, width, height, |x, y| {
        let i = (y * width + x) * 4;
        let px = &mip.pixels[i..i + 4];
        (
            px[0] as f32 / 255.0,
            px[1] as f32 / 255.0,
            px[2] as f32 / 255.0,
            px[3] as f32 / 255.0,
        )
    })
    .map_err(|e| ParseError::InvalidData {
        offset: 0,
        message: format!("failed to write {}: {e}", path.display()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkerboard_mip() -> IrTextureMip {
        let mut rgba = Vec::new();
        for y in 0..4u32 {
            for x in 0..4u32 {
                let on = (x + y) % 2 == 0;
                rgba.extend_from_slice(if on {
                    &[255, 255, 255, 255]
                } else {
                    &[0, 0, 0, 255]
                });
            }
        }
        IrTextureMip::new(4, 4, rgba).unwrap()
    }

    #[test]
    fn exports_png_and_reads_back_identical_pixels() {
        let dir =
            std::env::temp_dir().join(format!("unrealizer-export-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.png");

        let mip = checkerboard_mip();
        save_png(&mip, &path).unwrap();

        let loaded = image::open(&path).unwrap().to_rgba8();
        assert_eq!(loaded.into_raw(), mip.pixels);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exports_tga_and_reads_back_identical_pixels() {
        let dir =
            std::env::temp_dir().join(format!("unrealizer-export-test-tga-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.tga");

        let mip = checkerboard_mip();
        save_tga(&mip, &path).unwrap();

        let loaded = image::open(&path).unwrap().to_rgba8();
        assert_eq!(loaded.into_raw(), mip.pixels);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exports_exr_without_error_and_produces_a_nonempty_file() {
        let dir =
            std::env::temp_dir().join(format!("unrealizer-export-test-exr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.exr");

        let mip = checkerboard_mip();
        save_exr(&mip, &path).unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 0);

        std::fs::remove_dir_all(&dir).ok();
    }
}
