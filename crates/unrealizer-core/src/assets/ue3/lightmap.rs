//! Diffuse-only LOD0 lightmaps on UT3 PC (package 512, licensee 0).

use crate::assets::common::{export_class_name, export_reader, PkgReader};
use crate::package::{ObjectRef, Package};

use super::props;

pub(crate) enum Lightmap {
    Vertex {
        bgra: Vec<u8>,
        rgb_scale: [f32; 3],
    },
    Texture {
        texture: usize,
        uv_scale: [f32; 2],
        uv_bias: [f32; 2],
        rgb_scale: [f32; 3],
    },
}

fn skip_array(r: &mut PkgReader<'_>, element_size: u64) -> Option<()> {
    let count = u64::try_from(r.read_i32().ok()?).ok()?;
    r.skip(count * element_size).ok()
}

fn read_vec<const N: usize>(r: &mut PkgReader<'_>) -> Option<[f32; N]> {
    let mut values = [0.0; N];
    for v in &mut values {
        *v = r.read_f32().ok()?;
        if !v.is_finite() {
            return None;
        }
    }
    Some(values)
}

fn inline_bulk(r: &mut PkgReader<'_>, stride: usize) -> Option<(usize, usize)> {
    let flags = r.read_u32().ok()?;
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    let size = usize::try_from(r.read_i32().ok()?).ok()?;
    let _offset = r.read_i32().ok()?;
    (flags == 0 && size <= r.remaining() && count.checked_mul(stride)? == size)
        .then_some((count, size))
}

pub(crate) fn read(pkg: &Package, data: &[u8], component: ObjectRef) -> Option<Lightmap> {
    if pkg.reverse_bytes || pkg.header.version != 512 || pkg.header.licensee_version != 0 {
        return None;
    }
    let ObjectRef::Export(index) = component else {
        return None;
    };
    let export = pkg.exports.get(index as usize)?;
    let mut r = export_reader(pkg, export, data).ok()?;
    r.skip(8).ok()?; // TemplateOwnerClass and NetIndex for placed components.
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        props::skip_value(&mut r, &tag).ok()?;
    }
    if r.read_i32().ok()? <= 0 {
        return None;
    }
    skip_array(&mut r, 4)?; // ShadowMaps
    skip_array(&mut r, 4)?; // ShadowVertexBuffers

    match r.read_i32().ok()? {
        1 => {
            skip_array(&mut r, 16)?; // Light GUIDs
            if ObjectRef::from_raw(r.read_i32().ok()?) != component {
                return None;
            }
            let (count, size) = inline_bulk(&mut r, 12)?;
            r.skip(size as u64).ok()?; // Three directional coefficients per vertex.
            r.skip(36).ok()?; // Directional RGB scales.
            let rgb_scale = read_vec(&mut r)?;
            let (simple_count, size) = inline_bulk(&mut r, 4)?;
            if count == 0 || count != simple_count {
                return None;
            }
            Some(Lightmap::Vertex {
                bgra: r.read_bytes(size).ok()?.to_vec(),
                rgb_scale,
            })
        }
        2 => {
            skip_array(&mut r, 16)?;
            r.skip(48).ok()?; // Three directional texture references and RGB scales.
            let ObjectRef::Export(texture) = ObjectRef::from_raw(r.read_i32().ok()?) else {
                return None;
            };
            let texture = texture as usize;
            let entry = pkg.exports.get(texture)?;
            if export_class_name(pkg, entry) != "LightMapTexture2D" {
                return None;
            }
            Some(Lightmap::Texture {
                texture,
                rgb_scale: read_vec(&mut r)?,
                uv_scale: read_vec(&mut r)?,
                uv_bias: read_vec(&mut r)?,
            })
        }
        _ => None,
    }
}
