use std::collections::HashMap;

use serde::Serialize;

use crate::assets::ue3::lightmap::{self, Lightmap};
use crate::error::Result;
use crate::ir::material::{BlendMode, IrMaterial};
use crate::ir::{IrActor, IrSkeletalMesh, IrTexture, IrTextureMip};
use crate::package::Package;

const PAGE_SIZE: usize = 1024;
const MAX_UV_SETS: usize = 8;

pub struct MapBakedLighting {
    pub textures: Vec<IrTexture>,
    pub bindings: Vec<BakedLightBinding>,
}

#[derive(Serialize)]
pub struct BakedLightBinding {
    pub node: usize,
    pub texture: String,
    pub kind: BakedLightKind,
    pub uv_channel: usize,
    pub uv_scale: [f32; 2],
    pub uv_bias: [f32; 2],
    pub rgb_scale: [f32; 3],
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BakedLightKind {
    Texture,
    Vertex,
}

#[derive(Default)]
struct VertexPages {
    page: usize,
    pixels: Vec<u8>,
}

impl VertexPages {
    fn flush(&mut self, textures: &mut Vec<IrTexture>) -> Result<()> {
        if self.pixels.is_empty() {
            return Ok(());
        }
        let mut texture = IrTexture::new(format!("ue3_vertex_{}", self.page));
        texture.srgb = false;
        self.pixels.resize(PAGE_SIZE * PAGE_SIZE * 4, 0);
        texture.push_mip(IrTextureMip::new(
            PAGE_SIZE as u32,
            PAGE_SIZE as u32,
            std::mem::take(&mut self.pixels),
        )?)?;
        textures.push(texture);
        self.page += 1;
        Ok(())
    }

    fn add(&mut self, colors: &[u8], textures: &mut Vec<IrTexture>) -> Result<(String, [f32; 2])> {
        let stride = PAGE_SIZE * 4;
        let byte_count = colors.len().div_ceil(stride) * stride;
        if self.pixels.len() + byte_count > stride * PAGE_SIZE {
            self.flush(textures)?;
        }
        // Start each placement on its own row so all instances can use the
        // same vertex lookup UVs. The byte order in the source is BGRA.
        let offset = self.pixels.len();
        for color in colors.chunks_exact(4) {
            self.pixels
                .extend_from_slice(&[color[2], color[1], color[0], 255]);
        }
        self.pixels.resize(offset + byte_count, 0);
        Ok((
            format!("ue3_vertex_{}.png", self.page),
            [0.0, (offset / stride) as f32 / PAGE_SIZE as f32],
        ))
    }
}

pub(super) fn collect(
    pkg: &Package,
    data: &[u8],
    actors: &[(IrActor, Option<usize>)],
    meshes: &mut [IrSkeletalMesh],
    atlas_uvs: &[usize],
    materials: &[Option<IrMaterial>],
    first_actor_node: usize,
) -> Result<Option<MapBakedLighting>> {
    let mut textures = Vec::new();
    let mut bindings = Vec::new();
    let mut atlases = HashMap::new();
    let mut pages = VertexPages::default();
    let mut lookup_uvs = vec![None; meshes.len()];

    for (actor_index, (actor, mesh_index)) in actors.iter().enumerate() {
        let (Some(mesh_index), Some(component)) = (*mesh_index, actor.static_mesh_component) else {
            continue;
        };
        let mesh = &mut meshes[mesh_index];
        if !mesh.sections.iter().any(|section| {
            materials
                .get(section.material_index as usize)
                .and_then(Option::as_ref)
                .is_some_and(|m| m.blend_mode == BlendMode::Opaque && !m.unlit)
        }) {
            continue;
        }

        let node = first_actor_node + actor_index;
        match lightmap::read(pkg, data, component) {
            Some(Lightmap::Vertex { bgra, rgb_scale }) => {
                let count = bgra.len() / 4;
                let vertices = &mesh.vertices;
                let matches_mesh = count == vertices.len()
                    || (vertices.len() == 2 * count && vertices[..count] == vertices[count..]);
                if count > PAGE_SIZE * PAGE_SIZE
                    || !matches_mesh
                    || mesh.indices.iter().any(|&i| i as usize >= count)
                {
                    continue;
                }
                let uv_channel = mesh.additional_uvs.len() + 1;
                if lookup_uvs[mesh_index].is_none() {
                    if uv_channel >= MAX_UV_SETS {
                        continue;
                    }
                    mesh.additional_uvs.push(
                        (0..vertices.len())
                            .map(|i| {
                                [
                                    ((i % PAGE_SIZE) as f32 + 0.5) / PAGE_SIZE as f32,
                                    ((i / PAGE_SIZE) as f32 + 0.5) / PAGE_SIZE as f32,
                                ]
                            })
                            .collect(),
                    );
                    lookup_uvs[mesh_index] = Some(uv_channel);
                }
                let (texture, uv_bias) = pages.add(&bgra, &mut textures)?;
                bindings.push(BakedLightBinding {
                    node,
                    texture,
                    kind: BakedLightKind::Vertex,
                    uv_channel: lookup_uvs[mesh_index].unwrap(),
                    uv_scale: [1.0; 2],
                    uv_bias,
                    rgb_scale,
                });
            }
            Some(Lightmap::Texture {
                texture,
                uv_scale,
                uv_bias,
                rgb_scale,
            }) => {
                let uv_channel = atlas_uvs[mesh_index];
                if uv_channel >= lookup_uvs[mesh_index].unwrap_or(mesh.additional_uvs.len() + 1) {
                    continue;
                }
                let name = atlases.entry(texture).or_insert_with(|| {
                    let mut atlas = crate::assets::read_texture(data, pkg, texture).ok()?;
                    atlas.name = format!("ue3_atlas_{}", texture + 1);
                    atlas.srgb = false;
                    let name = format!("{}.png", atlas.name);
                    textures.push(atlas);
                    Some(name)
                });
                let Some(texture) = name.clone() else {
                    continue;
                };
                bindings.push(BakedLightBinding {
                    node,
                    texture,
                    kind: BakedLightKind::Texture,
                    uv_channel,
                    uv_scale,
                    uv_bias,
                    rgb_scale,
                });
            }
            None => {}
        }
    }

    pages.flush(&mut textures)?;
    Ok((!bindings.is_empty()).then_some(MapBakedLighting { textures, bindings }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_placements_use_distinct_rows_and_preserve_rgb() {
        let mut pages = VertexPages::default();
        let mut textures = Vec::new();
        let first = pages.add(&[1, 2, 3, 0, 4, 5, 6, 0], &mut textures).unwrap();
        let second = pages.add(&[7, 8, 9, 0], &mut textures).unwrap();
        pages.flush(&mut textures).unwrap();

        assert_eq!(first, ("ue3_vertex_0.png".to_string(), [0.0, 0.0]));
        assert_eq!(second, (first.0, [0.0, 1.0 / PAGE_SIZE as f32]));
        let rgba = &textures[0].base().unwrap().pixels;
        assert_eq!(rgba[..8], [3, 2, 1, 255, 6, 5, 4, 255]);
        assert_eq!(rgba[PAGE_SIZE * 4..PAGE_SIZE * 4 + 4], [9, 8, 7, 255]);
    }
}
