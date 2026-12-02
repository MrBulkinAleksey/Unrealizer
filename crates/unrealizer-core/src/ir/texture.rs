//! Texture IR: the canonical form every engine texture reader produces and
//! every exporter/serializer consumes. Textures are decoded to tightly-packed
//! RGBA8 at the reader boundary (per `shared/conversion-rules.md`, source
//! codecs are always decoded before conversion), so the IR never carries
//! engine-specific palettes or block-compressed payloads.

use crate::error::{ParseError, Result};

/// One mip level of a texture, always tightly-packed RGBA8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrTextureMip {
    pub width: u32,
    pub height: u32,
    /// `width * height * 4` bytes, RGBA8, row-major top-to-bottom.
    pub pixels: Vec<u8>,
}

impl IrTextureMip {
    /// Build a mip level, validating that the pixel buffer is exactly
    /// `width * height * 4` bytes.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self> {
        let mip = Self {
            width,
            height,
            pixels,
        };
        mip.validate()?;
        Ok(mip)
    }

    pub fn pixel_count(&self) -> usize {
        self.width as usize * self.height as usize
    }

    pub fn validate(&self) -> Result<()> {
        let expected = self
            .pixel_count()
            .checked_mul(4)
            .ok_or(ParseError::InvalidData {
                offset: 0,
                message: "texture dimensions overflow".into(),
            })?;
        if self.pixels.len() != expected {
            return Err(ParseError::InvalidData {
                offset: 0,
                message: format!(
                    "RGBA8 mip {}x{} has {} bytes, expected {expected}",
                    self.width,
                    self.height,
                    self.pixels.len()
                ),
            });
        }
        Ok(())
    }
}

/// A decoded texture and its mip chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IrTexture {
    pub name: String,
    /// Base (mip 0) dimensions.
    pub width: u32,
    pub height: u32,
    /// Mip levels in descending size order (index 0 = base).
    pub mips: Vec<IrTextureMip>,
    /// Whether the source engine treats this texture's color data as
    /// sRGB-encoded (as opposed to linear, e.g. normal maps).
    pub srgb: bool,
    /// UE2 `UTexture.bMasked` (alpha-tested cutout).
    pub masked: bool,
    /// UE2 `UTexture.bAlphaTexture` (alpha-blended).
    pub alpha_texture: bool,
    /// UE2 `UTexture.bTwoSided`.
    pub two_sided: bool,
}

impl IrTexture {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            width: 0,
            height: 0,
            mips: Vec::new(),
            srgb: true,
            masked: false,
            alpha_texture: false,
            two_sided: false,
        }
    }

    /// Push a mip level, keeping the base dimensions in sync with mip 0.
    pub fn push_mip(&mut self, mip: IrTextureMip) -> Result<()> {
        mip.validate()?;
        if self.mips.is_empty() {
            self.width = mip.width;
            self.height = mip.height;
        }
        self.mips.push(mip);
        Ok(())
    }

    /// An Unreal (DirectX, Y-down) tangent-space normal map in glTF's
    /// convention: green flipped, linear, and Z rebuilt from X/Y when the
    /// source stores only two channels (blue empty, as in BC5/3Dc maps).
    /// Only the base mip is kept.
    pub fn to_gltf_normal(&self) -> Option<IrTexture> {
        self.tangent_normal(true)
    }

    /// Decode the source normal while retaining the Unreal tangent-space axes.
    pub fn to_unreal_normal(&self) -> Option<IrTexture> {
        self.tangent_normal(false)
    }

    fn tangent_normal(&self, flip_green: bool) -> Option<IrTexture> {
        let base = self.base()?;
        let two_channel = base.pixels.chunks_exact(4).all(|p| p[2] == 0);
        let pixels = base
            .pixels
            .chunks_exact(4)
            .flat_map(|p| {
                let z = if two_channel {
                    let x = p[0] as f32 / 127.5 - 1.0;
                    let y = p[1] as f32 / 127.5 - 1.0;
                    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
                    ((z + 1.0) * 127.5).round() as u8
                } else {
                    p[2]
                };
                [p[0], if flip_green { 255 - p[1] } else { p[1] }, z, 255]
            })
            .collect();
        let mut out = IrTexture::new(self.name.clone());
        out.srgb = false;
        out.push_mip(IrTextureMip::new(base.width, base.height, pixels).ok()?)
            .ok()?;
        Some(out)
    }

    pub fn base(&self) -> Option<&IrTextureMip> {
        self.mips.first()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_maps_flip_green_and_rebuild_blue_for_two_channel_maps() {
        let mut t = IrTexture::new("T_N");
        t.push_mip(IrTextureMip::new(2, 1, vec![128, 64, 255, 255, 255, 128, 0, 0]).unwrap())
            .unwrap();
        // Blue present in one texel: a three-channel map, blue kept.
        let n = t.to_gltf_normal().unwrap();
        assert!(!n.srgb);
        assert_eq!(&n.base().unwrap().pixels[..4], &[128, 191, 255, 255]);
        let mut two = IrTexture::new("T_N2");
        two.push_mip(IrTextureMip::new(1, 1, vec![128, 128, 0, 0]).unwrap())
            .unwrap();
        // A flat (0, 0) normal rebuilds z = 1.
        assert_eq!(
            two.to_gltf_normal().unwrap().base().unwrap().pixels,
            [128, 127, 255, 255]
        );
        assert_eq!(
            &t.to_unreal_normal().unwrap().base().unwrap().pixels[..4],
            &[128, 64, 255, 255]
        );
    }
}
