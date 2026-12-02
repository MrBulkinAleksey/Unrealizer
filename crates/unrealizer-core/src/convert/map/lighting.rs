use std::collections::HashMap;

use serde::Serialize;

use crate::assets::ue3::lightmap::{self, Lightmap};
use crate::error::Result;
use crate::ir::level::IrBspLightmap;
use crate::ir::material::{BlendMode, IrMaterial};
use crate::ir::{IrActor, IrMeshSection, IrSkeletalMesh, IrTexture, IrTextureMip};
use crate::package::Package;

const PAGE_SIZE: usize = 1024;
const MAX_UV_SETS: usize = 8;

pub struct MapBakedLighting {
    pub textures: Vec<IrTexture>,
    pub bindings: Vec<BakedLightBinding>,
    pub bsp: Option<BspRenderLighting>,
}

pub struct BspRenderLighting {
    pub mesh: IrSkeletalMesh,
    pub sections: Vec<BspRenderSection>,
    pub lit_triangles: usize,
    pub directional_triangles: usize,
}

#[derive(Serialize)]
pub struct BspRenderSection {
    pub source_material: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub atlas: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directional: Option<BspDirectional>,
}

#[derive(Serialize)]
pub struct BspDirectional {
    pub atlases: [String; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal: Option<String>,
}

pub(super) type BspFaces<'a> = Vec<(usize, &'a IrBspLightmap)>;

#[derive(Serialize)]
pub struct BakedLightBinding {
    pub node: usize,
    pub texture: String,
    pub kind: BakedLightKind,
    pub uv_channel: usize,
    pub uv_scale: [f32; 2],
    pub uv_bias: [f32; 2],
    pub rgb_scale: [f32; 3],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub directional: Option<MeshDirectional>,
}

#[derive(Serialize)]
pub struct MeshDirectional {
    pub atlases: [String; 3],
    pub rgb_scales: [[f32; 3]; 3],
    pub uv_bias: [f32; 2],
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BakedLightKind {
    Texture,
    Vertex,
}

struct VertexPages {
    prefix: String,
    page: usize,
    pixels: Vec<u8>,
}

impl VertexPages {
    fn new(prefix: String) -> Self {
        Self {
            prefix,
            page: 0,
            pixels: Vec::new(),
        }
    }

    fn flush(&mut self, textures: &mut Vec<IrTexture>) -> Result<()> {
        if self.pixels.is_empty() {
            return Ok(());
        }
        let mut texture = IrTexture::new(format!("{}_{}", self.prefix, self.page));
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
            format!("{}_{}.png", self.prefix, self.page),
            [0.0, (offset / stride) as f32 / PAGE_SIZE as f32],
        ))
    }
}

#[derive(Default)]
struct Atlases {
    names: HashMap<usize, Option<String>>,
    textures: Vec<IrTexture>,
}

impl Atlases {
    fn load(&mut self, pkg: &Package, data: &[u8], index: usize) -> Option<String> {
        self.names
            .entry(index)
            .or_insert_with(|| {
                let mut atlas = crate::assets::read_texture(data, pkg, index).ok()?;
                atlas.name = format!("ue3_atlas_{}", index + 1);
                atlas.srgb = false;
                let name = format!("{}.png", atlas.name);
                self.textures.push(atlas);
                Some(name)
            })
            .clone()
    }
}

fn opaque_lit(materials: &[Option<IrMaterial>], slot: usize) -> bool {
    materials
        .get(slot)
        .and_then(Option::as_ref)
        .is_some_and(|m| m.blend_mode == BlendMode::Opaque && !m.unlit)
}

fn preview_bsp(
    world: &IrSkeletalMesh,
    faces: BspFaces<'_>,
    materials: &[Option<IrMaterial>],
    mut load_atlas: impl FnMut(usize) -> Option<String>,
) -> Option<BspRenderLighting> {
    if faces.is_empty() {
        return None;
    }
    let mut uv1 = vec![[0.0; 2]; world.vertices.len()];
    let mut red_green = vec![[0.0; 2]; world.vertices.len()];
    let mut blue = vec![[0.0; 2]; world.vertices.len()];
    let mut directional_uvs: [Vec<[f32; 2]>; 4] =
        std::array::from_fn(|_| vec![[0.0; 2]; world.vertices.len()]);
    let mut by_vertex = vec![None; world.vertices.len()];
    for (first, face) in faces {
        let range = first..first + face.atlas_uvs.len();
        let [r, g, simple_blue] = face.rgb_scale;
        uv1[range.clone()].copy_from_slice(&face.atlas_uvs);
        red_green[range.clone()].fill([r, g]);
        blue[range.clone()].fill([simple_blue, 0.0]);
        if let Some([a, b, c]) = face.directional {
            let [ar, ag, ab] = a.rgb_scale;
            let [br, bg, bb] = b.rgb_scale;
            let [cr, cg, cb] = c.rgb_scale;
            // UV3 has one unused component after the blue gain of the simple atlas.
            blue[range.clone()].fill([simple_blue, ar]);
            for (uv, packed) in
                directional_uvs
                    .iter_mut()
                    .zip([[ag, ab], [br, bg], [bb, cr], [cg, cb]])
            {
                uv[range.clone()].fill(packed);
            }
        }
        by_vertex[range].fill(Some((
            face.texture,
            face.directional.map(|set| set.map(|c| c.texture)),
        )));
    }

    let mut sections = Vec::new();
    let mut runs: Vec<Vec<u32>> = Vec::new();
    let mut lit_triangles = 0;
    let mut directional_triangles = 0;
    for section in &world.sections {
        let slot = section.material_index as usize;
        let eligible = opaque_lit(materials, slot);
        let start = section.first_index as usize;
        let end = start + section.index_count as usize;
        let mut by_atlas = HashMap::new();
        let mut fallback = None;
        for tri in world.indices[start..end].chunks_exact(3) {
            // BSP polygons own their vertices. A triangle never crosses a polygon.
            let key = by_vertex[tri[0] as usize].filter(|_| eligible);
            let group = *by_atlas.entry(key).or_insert_with(|| {
                let atlas = key.and_then(|(diffuse, _)| load_atlas(diffuse));
                // Missing atlases use the same material section as unbaked triangles.
                if atlas.is_none() {
                    return *fallback.get_or_insert_with(|| {
                        let index = sections.len();
                        sections.push(BspRenderSection {
                            source_material: slot,
                            atlas: None,
                            directional: None,
                        });
                        runs.push(Vec::new());
                        index
                    });
                }
                let index = sections.len();
                let directional = key.and_then(|(_, textures)| {
                    let [a, b, c] = textures?;
                    Some(BspDirectional {
                        atlases: [load_atlas(a)?, load_atlas(b)?, load_atlas(c)?],
                        normal: None,
                    })
                });
                sections.push(BspRenderSection {
                    source_material: slot,
                    atlas,
                    directional,
                });
                runs.push(Vec::new());
                index
            });
            runs[group].extend_from_slice(tri);
            lit_triangles += usize::from(sections[group].atlas.is_some());
            directional_triangles += usize::from(sections[group].directional.is_some());
        }
    }
    if lit_triangles == 0 {
        return None;
    }

    let mut mesh = world.clone();
    mesh.name = "BSP_Baked_Render".into();
    // Chart-specific gains are constant across each triangle. Carry them in
    // float UV attributes so sections with the same material and atlas can merge.
    mesh.additional_uvs.extend([uv1, red_green, blue]);
    if directional_triangles != 0 {
        mesh.additional_uvs.extend(directional_uvs);
    }
    mesh.sections.clear();
    mesh.indices.clear();
    for (i, run) in runs.into_iter().enumerate() {
        mesh.sections.push(IrMeshSection {
            material_index: i as i32,
            first_index: mesh.indices.len() as u32,
            index_count: run.len() as u32,
        });
        mesh.indices.extend(run);
    }
    Some(BspRenderLighting {
        mesh,
        sections,
        lit_triangles,
        directional_triangles,
    })
}

pub(super) fn collect(
    pkg: &Package,
    data: &[u8],
    actors: &[(IrActor, Option<usize>)],
    meshes: &mut [IrSkeletalMesh],
    atlas_uvs: &[usize],
    materials: &[Option<IrMaterial>],
    first_actor_node: usize,
    bsp: (&IrSkeletalMesh, BspFaces<'_>),
) -> Result<Option<MapBakedLighting>> {
    let mut bindings = Vec::new();
    let mut atlases = Atlases::default();
    let mut pages = VertexPages::new("ue3_vertex".into());
    let mut coefficient_pages: [VertexPages; 3] =
        std::array::from_fn(|i| VertexPages::new(format!("ue3_vertex_direction_{i}")));
    let mut lookup_uvs = vec![None; meshes.len()];

    for (actor_index, (actor, mesh_index)) in actors.iter().enumerate() {
        let (Some(mesh_index), Some(component)) = (*mesh_index, actor.static_mesh_component) else {
            continue;
        };
        let mesh = &mut meshes[mesh_index];
        if !mesh
            .sections
            .iter()
            .any(|section| opaque_lit(materials, section.material_index as usize))
        {
            continue;
        }

        let node = first_actor_node + actor_index;
        match lightmap::read(pkg, data, component) {
            Some(Lightmap::Vertex {
                bgra,
                rgb_scale,
                directional,
            }) => {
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
                let (texture, uv_bias) = pages.add(&bgra, &mut atlases.textures)?;
                let directional = if let Some(coefficients) = directional {
                    let [a, b, c] = &mut coefficient_pages;
                    let (a, bias) = a.add(&coefficients.bgra[0], &mut atlases.textures)?;
                    let (b, _) = b.add(&coefficients.bgra[1], &mut atlases.textures)?;
                    let (c, _) = c.add(&coefficients.bgra[2], &mut atlases.textures)?;
                    Some(MeshDirectional {
                        atlases: [a, b, c],
                        rgb_scales: coefficients.rgb_scales,
                        uv_bias: bias,
                    })
                } else {
                    None
                };
                bindings.push(BakedLightBinding {
                    node,
                    texture,
                    kind: BakedLightKind::Vertex,
                    uv_channel: lookup_uvs[mesh_index].unwrap(),
                    uv_scale: [1.0; 2],
                    uv_bias,
                    rgb_scale,
                    directional,
                });
            }
            Some(Lightmap::Texture(lm)) => {
                let uv_channel = atlas_uvs[mesh_index];
                if uv_channel >= lookup_uvs[mesh_index].unwrap_or(mesh.additional_uvs.len() + 1) {
                    continue;
                }
                let Some(texture) = atlases.load(pkg, data, lm.texture) else {
                    continue;
                };
                let directional = lm.directional.and_then(|coefficients| {
                    let [a, b, c] = coefficients;
                    Some(MeshDirectional {
                        atlases: [
                            atlases.load(pkg, data, a.texture)?,
                            atlases.load(pkg, data, b.texture)?,
                            atlases.load(pkg, data, c.texture)?,
                        ],
                        rgb_scales: coefficients.map(|c| c.rgb_scale),
                        uv_bias: lm.uv_bias,
                    })
                });
                bindings.push(BakedLightBinding {
                    node,
                    texture,
                    kind: BakedLightKind::Texture,
                    uv_channel,
                    uv_scale: lm.uv_scale,
                    uv_bias: lm.uv_bias,
                    rgb_scale: lm.rgb_scale,
                    directional,
                });
            }
            None => {}
        }
    }

    pages.flush(&mut atlases.textures)?;
    for page in &mut coefficient_pages {
        page.flush(&mut atlases.textures)?;
    }
    let bsp = preview_bsp(bsp.0, bsp.1, materials, |index| {
        atlases.load(pkg, data, index)
    });
    Ok(
        (!bindings.is_empty() || bsp.is_some()).then_some(MapBakedLighting {
            textures: atlases.textures,
            bindings,
            bsp,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::level::IrLightmapCoefficient;

    #[test]
    fn bsp_preview_keeps_geometry_and_shares_an_atlas_across_scales() {
        let mut world = IrSkeletalMesh::new("BSP");
        world
            .vertices
            .extend((0..15).map(|i| crate::ir::IrVertex::new([i as f32, 0.0, 0.0], [1.5, 2.0])));
        world.indices.extend(0..15);
        world.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: 15,
        });
        let lightmap = IrBspLightmap {
            texture: 1,
            rgb_scale: [2.0; 3],
            atlas_uvs: vec![[0.25, 0.5], [0.3, 0.5], [0.25, 0.6]],
            directional: None,
        };
        let different_scale = IrBspLightmap {
            rgb_scale: [1.0; 3],
            ..lightmap.clone()
        };
        let missing_atlas = IrBspLightmap {
            texture: 2,
            ..lightmap.clone()
        };
        let preview = preview_bsp(
            &world,
            vec![
                (3, &lightmap),
                (6, &different_scale),
                (9, &missing_atlas),
                (12, &lightmap),
            ],
            &[Some(IrMaterial::new("Floor"))],
            |i| (i == 1).then(|| "ue3_atlas_2.png".into()),
        )
        .unwrap();
        assert_eq!(preview.lit_triangles, 3);
        assert_eq!(preview.mesh.vertices, world.vertices);
        assert_eq!(preview.mesh.additional_uvs[0][3..6], lightmap.atlas_uvs);
        assert_eq!(
            preview.mesh.indices,
            [0, 1, 2, 9, 10, 11, 3, 4, 5, 6, 7, 8, 12, 13, 14]
        );
        assert_eq!(preview.sections.len(), 2);
        assert!(preview.sections[0].atlas.is_none());
        assert_eq!(
            preview.sections[1].atlas.as_deref(),
            Some("ue3_atlas_2.png")
        );
        assert_eq!(preview.mesh.additional_uvs[1][3..6], [[2.0; 2]; 3]);
        assert_eq!(preview.mesh.additional_uvs[2][6..9], [[1.0, 0.0]; 3]);
        assert!(world.additional_uvs.is_empty());
    }

    #[test]
    fn bsp_directional_preview_packs_coefficients_and_keeps_diffuse_fallback() {
        let mut world = IrSkeletalMesh::new("BSP");
        world
            .vertices
            .extend((0..6).map(|i| crate::ir::IrVertex::new([i as f32, 0.0, 0.0], [1.5, 2.0])));
        world.indices.extend(0..6);
        world.sections.push(IrMeshSection {
            material_index: 0,
            first_index: 0,
            index_count: 6,
        });
        let coefficients = [
            IrLightmapCoefficient {
                texture: 2,
                rgb_scale: [1.0, 2.0, 3.0],
            },
            IrLightmapCoefficient {
                texture: 3,
                rgb_scale: [4.0, 5.0, 6.0],
            },
            IrLightmapCoefficient {
                texture: 4,
                rgb_scale: [7.0, 8.0, 9.0],
            },
        ];
        let face = IrBspLightmap {
            texture: 1,
            rgb_scale: [0.1, 0.2, 0.3],
            atlas_uvs: vec![[0.25, 0.5], [0.3, 0.5], [0.25, 0.6]],
            directional: Some(coefficients),
        };
        let mut missing = face.clone();
        missing.directional.as_mut().unwrap()[2].texture = 5;
        let preview = preview_bsp(
            &world,
            vec![(0, &face), (3, &missing)],
            &[Some(IrMaterial::new("Floor"))],
            |i| (i < 5).then(|| format!("atlas_{i}.png")),
        )
        .unwrap();
        assert_eq!(preview.lit_triangles, 2);
        assert_eq!(preview.directional_triangles, 1);
        let directional = preview.sections[0].directional.as_ref().unwrap();
        assert_eq!(
            directional.atlases,
            ["atlas_2.png", "atlas_3.png", "atlas_4.png"]
        );
        assert!(preview.sections[1].directional.is_none());
        assert_eq!(preview.sections[1].atlas.as_deref(), Some("atlas_1.png"));
        let packed: Vec<_> = preview.mesh.additional_uvs[2..]
            .iter()
            .map(|uv| uv[0])
            .collect();
        assert_eq!(
            packed,
            [[0.3, 1.0], [2.0, 3.0], [4.0, 5.0], [6.0, 7.0], [8.0, 9.0]]
        );
    }

    #[test]
    fn vertex_placements_use_distinct_rows_and_preserve_rgb() {
        let mut pages = VertexPages::new("ue3_vertex".into());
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
