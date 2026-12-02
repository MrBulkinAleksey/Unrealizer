//! UE3 texture composites, including cooked UT3 cinematic meshes with no
//! saved source rectangles. The latter can use stock parts only when their
//! complete sets of triangles and UVs account for the merged material slot.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use crate::assets::common::export_class_name;
use crate::assets::ue3::{self, composite::Recipe, material::Channel};
use crate::ir::{IrSkeletalMesh, IrTexture, IrTextureMip};
use crate::package::{ObjectRef, Package};

use super::map::{ue3_texture_in, PackageSearch, Ue3TextureLookup};

// Keep the decoded RGBA8 atlas within the UE3 reader's 64 MiB mip limit.
const MAX_TEXELS: usize = 4096 * 4096;

/// Copy the recorded rectangles from source textures at their common mip.
pub(super) fn compose_regions(
    name: &str,
    recipe: &Recipe,
    mut load: impl FnMut(ObjectRef) -> Option<IrTexture>,
) -> Option<IrTexture> {
    let mut sources = HashMap::new();
    for region in &recipe.regions {
        if let std::collections::hash_map::Entry::Vacant(entry) = sources.entry(region.source) {
            entry.insert(load(region.source)?);
        }
    }
    let first = sources.get(&recipe.regions.first()?.source)?;
    let [base_width, base_height] = [first.width, first.height];
    let mut shift = 0;
    let (mut width, mut height) = (base_width, base_height);
    if recipe.max_size != 0 {
        while width.max(height) > recipe.max_size {
            width = (width / 2).max(1);
            height = (height / 2).max(1);
            shift += 1;
        }
    }
    let mut pixels = vec![0; texel_count(width, height)? * 4];
    for region in &recipe.regions {
        let source = &sources[&region.source];
        if [source.width, source.height] != [base_width, base_height] {
            return None;
        }
        let mip = source
            .mips
            .iter()
            .find(|mip| [mip.width, mip.height] == [width, height])?;
        let [x, y] = region.offset;
        let right = x.checked_add(region.size[0])?;
        let bottom = y.checked_add(region.size[1])?;
        if right > base_width || bottom > base_height {
            return None;
        }
        for row in (y >> shift)..(bottom >> shift) {
            let start = ((row * width + (x >> shift)) as usize) * 4;
            let end = ((row * width + (right >> shift)) as usize) * 4;
            pixels[start..end].copy_from_slice(mip.pixels.get(start..end)?);
        }
    }
    atlas(
        name,
        width,
        height,
        recipe.srgb.unwrap_or(first.srgb),
        pixels,
    )
}

/// Fill missing cinematic composites with atlases derived from the exact
/// source meshes. Return the part names for the conversion report.
pub(super) fn reconstruct_slot(
    source_path: &str,
    source: (&Package, &[u8]),
    search: &mut PackageSearch,
    mesh: &IrSkeletalMesh,
    slot: usize,
    channels: [(&mut Ue3TextureLookup, Channel); 2],
) -> Option<Vec<String>> {
    if !channels
        .iter()
        .any(|(result, _)| result.composite_without_regions)
    {
        return None;
    }
    let stem = Path::new(source_path)
        .file_stem()?
        .to_str()?
        .to_ascii_lowercase();
    let family_prefix = format!("{}_", stem.strip_suffix("_cine")?);
    let parts = matching_parts(source.0, search, mesh, slot, &family_prefix)?;
    let mut rebuilt = false;
    for (result, channel) in channels {
        if !result.composite_without_regions {
            continue;
        }
        let Some(name) = result.name.as_deref() else {
            continue;
        };
        let sources: Option<Vec<_>> = parts
            .iter()
            .map(|part| {
                ue3_texture_in(Some(&part.package), part.material, source, search, channel).texture
            })
            .collect();
        if let Some(texture) = sources.and_then(|sources| compose_parts(name, &parts, sources)) {
            result.texture = Some(texture);
            rebuilt = true;
        }
    }
    rebuilt.then(|| parts.into_iter().map(|part| part.name).collect())
}

type Triangle = [[u32; 5]; 3];
type UvTriangle = [[f32; 2]; 3];

struct Part {
    package: String,
    name: String,
    material: ObjectRef,
    uvs: Vec<UvTriangle>,
}

fn matching_parts(
    pkg: &Package,
    search: &mut PackageSearch,
    mesh: &IrSkeletalMesh,
    slot: usize,
    family_prefix: &str,
) -> Option<Vec<Part>> {
    let target = triangle_counts(&mesh_triangles(mesh, slot)?);
    if target.is_empty() {
        return None;
    }
    let mut covered = HashMap::new();
    let mut parts = Vec::new();
    let mut seen = HashSet::new();
    // The cinematic package already imports materials from the character
    // family. Search only those sibling packages, using their declared names.
    for import in &pkg.imports {
        let lower_name = import.object_name.to_ascii_lowercase();
        if !import.outer.is_null()
            || !import.class_name.eq_ignore_ascii_case("Package")
            || !lower_name.starts_with(family_prefix)
            || !seen.insert(lower_name)
        {
            continue;
        }
        let Some((package, data)) = search.get(&import.object_name) else {
            continue;
        };
        for export in &package.exports {
            if !export_class_name(package, export).eq_ignore_ascii_case("SkeletalMesh") {
                continue;
            }
            let Ok(part) = ue3::read_skeletal_mesh_export(package, export, data) else {
                continue;
            };
            if part.materials.len() != 1 {
                continue;
            }
            let Some(triangles) = mesh_triangles(&part, 0) else {
                continue;
            };
            let counts = triangle_counts(&triangles);
            if counts.is_empty()
                || !counts
                    .iter()
                    .all(|(triangle, count)| target.get(triangle).is_some_and(|n| n >= count))
            {
                continue;
            }
            for (triangle, count) in counts {
                let sum = covered.entry(triangle).or_insert(0);
                *sum += count;
                if *sum > target[&triangle] {
                    // Two candidates claim the same geometry. The cooked
                    // mesh cannot tell us which of their materials to choose.
                    return None;
                }
            }
            parts.push(Part {
                package: import.object_name.clone(),
                name: export.object_name.clone(),
                material: ObjectRef::from_raw(part.materials[0].texture_ref),
                uvs: triangles.into_iter().map(|(_, uvs)| uvs).collect(),
            });
        }
    }
    (covered == target).then_some(parts)
}

fn mesh_triangles(mesh: &IrSkeletalMesh, slot: usize) -> Option<Vec<(Triangle, UvTriangle)>> {
    let mut triangles = Vec::new();
    for section in &mesh.sections {
        if usize::try_from(section.material_index).ok() != Some(slot) {
            continue;
        }
        let end = section.first_index.checked_add(section.index_count)? as usize;
        let indices = mesh.indices.get(section.first_index as usize..end)?;
        for tri in indices.chunks_exact(3) {
            let [a, b, c] = [
                mesh.vertices.get(tri[0] as usize)?,
                mesh.vertices.get(tri[1] as usize)?,
                mesh.vertices.get(tri[2] as usize)?,
            ];
            let mut signature = [a, b, c].map(|v| {
                [
                    v.position[0],
                    v.position[1],
                    v.position[2],
                    v.uv[0],
                    v.uv[1],
                ]
                .map(|f| if f == 0.0 { 0 } else { f.to_bits() })
            });
            signature.sort_unstable();
            triangles.push((signature, [a.uv, b.uv, c.uv]));
        }
    }
    Some(triangles)
}

fn triangle_counts(triangles: &[(Triangle, UvTriangle)]) -> HashMap<Triangle, usize> {
    let mut counts = HashMap::new();
    for &(key, _) in triangles {
        *counts.entry(key).or_default() += 1;
    }
    counts
}

fn compose_parts(name: &str, parts: &[Part], textures: Vec<IrTexture>) -> Option<IrTexture> {
    let (width, height, srgb) = {
        let first = textures.first()?;
        (first.width, first.height, first.srgb)
    };
    if textures
        .iter()
        .any(|t| (t.width, t.height, t.srgb) != (width, height, srgb))
    {
        return None;
    }
    let count = texel_count(width, height)?;
    let mut sources: Vec<IrTexture> = Vec::new();
    let mut owners = vec![0; count];
    for (part, texture) in parts.iter().zip(textures) {
        let index = sources.iter().position(|source| source == &texture);
        let owner = match index {
            Some(index) => u16::try_from(index + 1).ok()?,
            None => {
                sources.push(texture);
                u16::try_from(sources.len()).ok()?
            }
        };
        for &uv in &part.uvs {
            rasterize(uv, width, height, owner, &mut owners)?;
        }
    }
    if sources.len() == 1 {
        let mut texture = sources.pop()?;
        texture.name = name.to_string();
        return Some(texture);
    }
    extend_uv_islands(width as usize, &mut owners)?;
    let mips: Vec<_> = sources.iter().map(IrTexture::base).collect::<Option<_>>()?;
    let mut pixels = Vec::with_capacity(count * 4);
    for (pixel, owner) in owners.into_iter().enumerate() {
        let offset = pixel * 4;
        pixels.extend_from_slice(
            mips[usize::from(owner) - 1]
                .pixels
                .get(offset..offset + 4)?,
        );
    }
    atlas(name, width, height, srgb, pixels)
}

fn rasterize(uv: UvTriangle, width: u32, height: u32, owner: u16, mask: &mut [u16]) -> Option<()> {
    if uv.iter().flatten().any(|x| !(0.0..=1.0).contains(x)) {
        return None;
    }
    let points = uv.map(|[u, v]| [u * width as f32, v * height as f32]);
    let edge = |a: [f32; 2], b: [f32; 2], p: [f32; 2]| {
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
    };
    let [a, b, c] = points;
    let area = edge(a, b, c);
    if area == 0.0 {
        return Some(());
    }
    let min = |axis: usize| points.iter().map(|v| v[axis].floor() as u32).min().unwrap();
    let max = |axis: usize| points.iter().map(|v| v[axis].ceil() as u32).max().unwrap();
    // Skip exact shared edges between parts: either neighboring island can
    // supply filtering pixels there, and the padding pass fills them in.
    for y in min(1)..max(1).min(height) {
        for x in min(0)..max(0).min(width) {
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            if [edge(a, b, p), edge(b, c, p), edge(c, a, p)]
                .iter()
                .all(|&value| value * area.signum() > 0.0)
            {
                let texel = &mut mask[(y * width + x) as usize];
                if *texel != 0 && *texel != owner {
                    return None;
                }
                *texel = owner;
            }
        }
    }
    Some(())
}

/// Assign UV gutters to the nearest occupied island. Read the corresponding
/// texel from that island's authored texture, preserving its edge padding.
fn extend_uv_islands(width: usize, mask: &mut [u16]) -> Option<()> {
    let mut queue: VecDeque<_> = mask
        .iter()
        .enumerate()
        .filter_map(|(pixel, owner)| (*owner != 0).then_some(pixel))
        .collect();
    if queue.is_empty() {
        return None;
    }
    while let Some(pixel) = queue.pop_front() {
        let col = pixel % width;
        let neighbors = [
            (col != 0).then(|| pixel - 1),
            (col + 1 < width).then(|| pixel + 1),
            pixel.checked_sub(width),
            (pixel + width < mask.len()).then(|| pixel + width),
        ];
        let owner = mask[pixel];
        for neighbor in neighbors.into_iter().flatten() {
            if mask[neighbor] == 0 {
                mask[neighbor] = owner;
                queue.push_back(neighbor);
            }
        }
    }
    Some(())
}

fn texel_count(width: u32, height: u32) -> Option<usize> {
    let count = (width as usize).checked_mul(height as usize)?;
    (count != 0 && count <= MAX_TEXELS).then_some(count)
}

fn atlas(name: &str, width: u32, height: u32, srgb: bool, pixels: Vec<u8>) -> Option<IrTexture> {
    let mut texture = IrTexture::new(name);
    texture.srgb = srgb;
    texture
        .push_mip(IrTextureMip::new(width, height, pixels).ok()?)
        .ok()?;
    Some(texture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::ue3::composite::Region;

    #[test]
    fn copies_recorded_rectangles_at_the_requested_mip_size() {
        let recipe = Recipe {
            regions: vec![
                Region {
                    source: ObjectRef::Import(0),
                    offset: [0, 0],
                    size: [2, 4],
                },
                Region {
                    source: ObjectRef::Import(1),
                    offset: [2, 0],
                    size: [2, 4],
                },
            ],
            max_size: 2,
            srgb: Some(false),
        };
        let composite = compose_regions("test", &recipe, |reference| {
            let value = 10 * reference.to_raw().unsigned_abs() as u8;
            let mut texture = atlas("source", 4, 4, true, vec![value; 64])?;
            texture
                .push_mip(IrTextureMip::new(2, 2, vec![value; 16]).ok()?)
                .ok()?;
            Some(texture)
        })
        .unwrap();
        assert_eq!((composite.width, composite.height), (2, 2));
        assert!(!composite.srgb);
        assert_eq!(
            composite.base().unwrap().pixels,
            [[10; 4], [20; 4], [10; 4], [20; 4]].concat()
        );
    }
}
