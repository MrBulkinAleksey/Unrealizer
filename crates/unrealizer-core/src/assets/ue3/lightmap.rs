//! LOD0 lightmaps on UT3 PC (package 512, licensee 0).

use std::collections::HashMap;

use crate::assets::common::{export_class_name, export_reader, PkgReader};
use crate::ir::level::IrLightmapCoefficient;
use crate::package::{ObjectRef, Package};

use super::props;

pub(crate) enum Lightmap {
    Vertex {
        bgra: Vec<u8>,
        rgb_scale: [f32; 3],
        directional: Option<VertexCoefficients>,
    },
    Texture(TextureLightmap),
}

pub(crate) struct VertexCoefficients {
    pub bgra: [Vec<u8>; 3],
    pub rgb_scales: [[f32; 3]; 3],
}

#[derive(Clone, Copy)]
pub(crate) struct TextureLightmap {
    pub texture: usize,
    pub uv_scale: [f32; 2],
    pub uv_bias: [f32; 2],
    pub rgb_scale: [f32; 3],
    pub directional: Option<[IrLightmapCoefficient; 3]>,
}

pub(crate) struct BspBinding {
    pub component: u16,
    pub material: ObjectRef,
    pub lightmap: TextureLightmap,
}

fn supports_lightmaps(pkg: &Package) -> bool {
    !pkg.reverse_bytes && pkg.header.version == 512 && pkg.header.licensee_version == 0
}

fn component_reader<'a>(pkg: &'a Package, data: &'a [u8], index: usize) -> Option<PkgReader<'a>> {
    let mut r = export_reader(pkg, pkg.exports.get(index)?, data).ok()?;
    r.skip(8).ok()?; // TemplateOwnerClass and NetIndex for placed components.
    while let Some(tag) = props::read_tag(&mut r, pkg).ok()? {
        props::skip_value(&mut r, &tag).ok()?;
    }
    Some(r)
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
    if !supports_lightmaps(pkg) {
        return None;
    }
    let ObjectRef::Export(index) = component else {
        return None;
    };
    let mut r = component_reader(pkg, data, index as usize)?;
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
            let samples = r.read_bytes(size).ok()?;
            let mut rgb_scales = [[0.0; 3]; 3];
            for value in rgb_scales.iter_mut().flatten() {
                *value = r.read_f32().ok()?;
            }
            let rgb_scale = read_vec(&mut r)?;
            let (simple_count, size) = inline_bulk(&mut r, 4)?;
            if count == 0 || count != simple_count {
                return None;
            }
            let directional = rgb_scales
                .iter()
                .flatten()
                .all(|v| v.is_finite() && *v >= 0.0)
                .then(|| {
                    let mut bgra = std::array::from_fn(|_| Vec::with_capacity(count * 4));
                    for vertex in samples.chunks_exact(12) {
                        for (dst, src) in bgra.iter_mut().zip(vertex.chunks_exact(4)) {
                            dst.extend_from_slice(src);
                        }
                    }
                    VertexCoefficients { bgra, rgb_scales }
                });
            Some(Lightmap::Vertex {
                bgra: r.read_bytes(size).ok()?.to_vec(),
                rgb_scale,
                directional,
            })
        }
        2 => read_texture_lightmap(pkg, &mut r)?.map(Lightmap::Texture),
        _ => None,
    }
}

fn read_coefficient(pkg: &Package, r: &mut PkgReader<'_>) -> Option<Option<IrLightmapCoefficient>> {
    let texture = ObjectRef::from_raw(r.read_i32().ok()?);
    let rgb_scale = [r.read_f32().ok()?, r.read_f32().ok()?, r.read_f32().ok()?];
    let ObjectRef::Export(texture) = texture else {
        return Some(None);
    };
    let texture = texture as usize;
    Some(
        pkg.exports
            .get(texture)
            .filter(|entry| {
                export_class_name(pkg, entry) == "LightMapTexture2D"
                    && rgb_scale.iter().all(|v| v.is_finite() && *v >= 0.0)
            })
            .map(|_| IrLightmapCoefficient { texture, rgb_scale }),
    )
}

fn read_texture_lightmap(pkg: &Package, r: &mut PkgReader<'_>) -> Option<Option<TextureLightmap>> {
    skip_array(r, 16)?;
    let coefficients = [
        read_coefficient(pkg, r)?,
        read_coefficient(pkg, r)?,
        read_coefficient(pkg, r)?,
    ];
    let directional = match coefficients {
        [Some(a), Some(b), Some(c)] => Some([a, b, c]),
        _ => None,
    };
    let diffuse = read_coefficient(pkg, r)?;
    let uv_scale = read_vec(r)?;
    let uv_bias = read_vec(r)?;
    Some(diffuse.map(|diffuse| TextureLightmap {
        texture: diffuse.texture,
        rgb_scale: diffuse.rgb_scale,
        uv_scale,
        uv_bias,
        directional,
    }))
}

fn read_nodes(r: &mut PkgReader<'_>) -> Option<Vec<u16>> {
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 2 {
        return None;
    }
    (0..count).map(|_| r.read_u16().ok()).collect()
}

fn read_bsp_component(
    pkg: &Package,
    data: &[u8],
    index: usize,
    model: ObjectRef,
) -> Option<Vec<(u16, BspBinding)>> {
    let mut r = component_reader(pkg, data, index)?;
    if ObjectRef::from_raw(r.read_i32().ok()?) != model {
        return None;
    }
    r.skip(4).ok()?; // ZoneIndex
    let count = usize::try_from(r.read_i32().ok()?).ok()?;
    if count > r.remaining() / 24 {
        return None;
    }
    let component_ref = ObjectRef::Export(index as u32);
    let mut lit = Vec::new();
    for _ in 0..count {
        let lightmap = match r.read_i32().ok()? {
            0 => None,
            2 => read_texture_lightmap(pkg, &mut r)?,
            _ => return None,
        };
        if ObjectRef::from_raw(r.read_i32().ok()?) != component_ref {
            return None;
        }
        let material = ObjectRef::from_raw(r.read_i32().ok()?);
        let nodes = read_nodes(&mut r)?;
        skip_array(&mut r, 4)?; // ShadowMaps
        skip_array(&mut r, 16)?; // IrrelevantLights
        if let Some(lightmap) = lightmap {
            lit.push((nodes, material, lightmap));
        }
    }
    let component = r.read_u16().ok()?;
    let owned_nodes: std::collections::HashSet<_> = read_nodes(&mut r)?.into_iter().collect();
    if r.remaining() != 0 {
        return None;
    }
    let mut out = Vec::new();
    for (nodes, material, lightmap) in lit {
        for node in nodes {
            if !owned_nodes.contains(&node) {
                return None;
            }
            out.push((
                node,
                BspBinding {
                    component,
                    material,
                    lightmap,
                },
            ));
        }
    }
    Some(out)
}

/// ModelElements explicitly list their BSP nodes. ComponentElementIndex in
/// FBspNode can differ from the element's serialized position in cooked maps.
pub(crate) fn bsp_bindings(
    pkg: &Package,
    data: &[u8],
    model_index: usize,
) -> HashMap<u16, Option<BspBinding>> {
    let mut bindings = HashMap::new();
    if !supports_lightmaps(pkg) {
        return bindings;
    }
    let model = ObjectRef::Export(model_index as u32);
    let outer = pkg.exports[model_index].outer;
    for (index, export) in pkg.exports.iter().enumerate() {
        if export.outer == outer && export_class_name(pkg, export) == "ModelComponent" {
            for (node, binding) in read_bsp_component(pkg, data, index, model)
                .into_iter()
                .flatten()
            {
                bindings
                    .entry(node)
                    .and_modify(|previous| *previous = None)
                    .or_insert(Some(binding));
            }
        }
    }
    bindings
}
