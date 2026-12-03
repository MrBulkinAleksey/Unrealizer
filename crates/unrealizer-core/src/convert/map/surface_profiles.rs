use crate::ir::{IrTexture, IrTextureMip};

use super::{decode_srgb, encode_srgb};

/// The Deck grate has an opaque pipe layer below an upper metal layer.
/// The UE3 graph samples the pipes at half the UV scale of the grate mask.
pub(super) fn bake_grate(
    [mask, metal, pipes, metal_normal, pipes_normal]: [IrTexture; 5],
    slot: usize,
) -> Option<(IrTexture, IrTexture)> {
    let metal_normal = metal_normal.to_unreal_normal()?;
    let pipes_normal = pipes_normal.to_unreal_normal()?;
    let sources = [&mask, &metal, &pipes, &metal_normal, &pipes_normal];
    let [mask_mip, metal_mip, pipes_mip, upper, lower] = [
        mask.base()?,
        metal.base()?,
        pipes.base()?,
        metal_normal.base()?,
        pipes_normal.base()?,
    ];
    let width = mask_mip.width.checked_mul(2)?.min(4096);
    let height = mask_mip.height.checked_mul(2)?.min(4096);
    if width == 0 || height == 0 || sources.iter().any(|t| t.width == 0 || t.height == 0) {
        return None;
    }
    let mut diffuse = Vec::with_capacity((width * height * 4) as usize);
    let mut normals = Vec::with_capacity(diffuse.capacity());
    let linear = |value, srgb| {
        if srgb {
            decode_srgb(value)
        } else {
            f32::from(value) / 255.0
        }
    };
    for y in 0..height {
        for x in 0..width {
            // Baked texture covers two periods of the grate and one of the pipes.
            let uv = [
                (x as f32 + 0.5) / width as f32,
                (y as f32 + 0.5) / height as f32,
            ];
            let top_uv = uv.map(|v| v * 2.0);
            let alpha = linear(texel(mask_mip, top_uv)[0], mask.srgb);
            let top = texel(metal_mip, top_uv);
            let pipe = linear(texel(pipes_mip, uv)[0], pipes.srgb) * 0.1;
            diffuse.extend(
                top[..3]
                    .iter()
                    .map(|&v| encode_srgb(pipe * (1.0 - alpha) + linear(v, metal.srgb) * alpha)),
            );
            diffuse.push(255);
            let top = texel(upper, top_uv);
            let pipe = texel(lower, uv);
            for (i, factor) in [1.0, 1.0, 0.5].into_iter().enumerate() {
                let t = f32::from(top[i]) / 127.5 - 1.0;
                let b = f32::from(pipe[i]) / 127.5 - 1.0;
                let v = t * alpha + b * factor * (1.0 - alpha);
                normals.push(((v * 0.5 + 0.5) * 255.0).round() as u8);
            }
            normals.push(255);
        }
    }
    let mut color = IrTexture::new(format!("ue3_grate_{slot}_D"));
    color
        .push_mip(IrTextureMip::new(width, height, diffuse).ok()?)
        .ok()?;
    let mut normal = IrTexture::new(format!("ue3_grate_{slot}_N"));
    normal.srgb = false;
    normal
        .push_mip(IrTextureMip::new(width, height, normals).ok()?)
        .ok()?;
    Some((color, normal))
}

fn texel(mip: &IrTextureMip, [u, v]: [f32; 2]) -> &[u8] {
    let x = (u.rem_euclid(1.0) * mip.width as f32) as usize;
    let y = (v.rem_euclid(1.0) * mip.height as f32) as usize;
    let i = (y * mip.width as usize + x) * 4;
    &mip.pixels[i..i + 4]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grate_mask_repeats_twice_over_one_pipe_tile() {
        let texture = |pixels: Vec<u8>| {
            let mut t = IrTexture::new("source");
            t.srgb = false;
            t.push_mip(IrTextureMip::new(2, 1, pixels).unwrap())
                .unwrap();
            t
        };
        let mask = texture(vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let metal = texture(vec![255; 8]);
        let pipes = texture(vec![0, 0, 0, 255, 255, 0, 0, 255]);
        let normal = texture(vec![128, 128, 255, 255, 128, 128, 255, 255]);
        let (grate, _) = bake_grate([mask, metal, pipes, normal.clone(), normal], 1).unwrap();
        let pixels = &grate.base().unwrap().pixels;
        assert_eq!(
            [pixels[0], pixels[4], pixels[8], pixels[12]],
            [0, 255, encode_srgb(0.1), 255]
        );
        assert_eq!((grate.width, grate.height), (4, 2));
    }
}
