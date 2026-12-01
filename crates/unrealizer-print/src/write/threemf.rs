//! 3MF: millimetres, one object per part, with colour from the Materials
//! extension (texture groups, colour groups or a filament palette).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Cursor;

use crate::color::{hex, palette, ColorMode};
use crate::model::Mesh;
use crate::PrintJob;

use super::xml_escape;
use super::zip::ZipWriter;

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
 <Default Extension="png" ContentType="image/png"/>
</Types>"#;

const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>"#;

/// A texture's coordinate list and the index of each distinct UV in it.
type TexCoords = (Vec<[f32; 2]>, HashMap<(u32, u32), u32>);

/// How each triangle is coloured: (resource id, index per corner).
enum Paint {
    One(u32, u32),
    Corners(u32, [u32; 3]),
}

pub fn encode(job: &PrintJob, color: ColorMode) -> anyhow::Result<Vec<u8>> {
    let mut res = String::new();
    let mut next_id = 1u32;
    let mut textures: Vec<(String, Vec<u8>)> = Vec::new();
    // Per part, per triangle paint.
    let mut paints: Vec<Vec<Option<Paint>>> = job.parts.iter().map(|_| Vec::new()).collect();

    match color {
        ColorMode::None => {}
        ColorMode::Palette(n) => {
            // One palette for the whole job so parts share filament slots.
            let mut all = Mesh::default();
            for p in &job.parts {
                all.append(&p.mesh, 0);
            }
            let (pal, idx) = palette(&all, &job.materials, n);
            let id = next_id;
            next_id += 1;
            let _ = writeln!(res, r#"  <basematerials id="{id}">"#);
            for (k, c) in pal.iter().enumerate() {
                let _ = writeln!(
                    res,
                    r#"   <base name="Filament {}" displaycolor="{}FF"/>"#,
                    k + 1,
                    hex(*c)
                );
            }
            res.push_str("  </basematerials>\n");
            let mut offset = 0;
            for (pi, p) in job.parts.iter().enumerate() {
                paints[pi] = (0..p.mesh.triangles.len())
                    .map(|t| Some(Paint::One(id, idx[offset + t] as u32)))
                    .collect();
                offset += p.mesh.triangles.len();
            }
        }
        ColorMode::Texture => {
            // Solid materials (and anything untextured) as base materials.
            let base_id = next_id;
            next_id += 1;
            let _ = writeln!(res, r#"  <basematerials id="{base_id}">"#);
            for m in &job.materials {
                let c = m.color_at([0.0, 0.0]);
                // Textured: the average texel is the fallback colour.
                let c = match &m.texture {
                    Some(t) => average(t),
                    None => [c[0], c[1], c[2]],
                };
                let _ = writeln!(
                    res,
                    r#"   <base name="{}" displaycolor="{}FF"/>"#,
                    xml_escape(&m.name),
                    hex(c)
                );
            }
            if job.materials.is_empty() {
                res.push_str("   <base name=\"Default\" displaycolor=\"#CCCCCCFF\"/>\n");
            }
            res.push_str("  </basematerials>\n");

            // Textures and their coordinate groups.
            let mut tex_group: HashMap<usize, u32> = HashMap::new();
            let mut coords: HashMap<usize, TexCoords> = HashMap::new();
            for (mi, m) in job.materials.iter().enumerate() {
                let Some(img) = &m.texture else { continue };
                let mut png = Vec::new();
                image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
                    .ok_or_else(|| anyhow::anyhow!("bad texture size for {}", m.name))?
                    .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)?;
                let path = format!("/3D/Textures/tex{mi}.png");
                let tid = next_id;
                next_id += 1;
                let _ = writeln!(
                    res,
                    r#"  <m:texture2d id="{tid}" path="{path}" contenttype="image/png" tilestyleu="wrap" tilestylev="wrap"/>"#
                );
                textures.push((path, png));
                tex_group.insert(mi, tid);
                coords.insert(mi, (Vec::new(), HashMap::new()));
            }
            // Colour groups for baked per-triangle colours (remeshed solids).
            let mut color_list: Vec<[u8; 3]> = Vec::new();
            let mut color_index: HashMap<[u8; 3], u32> = HashMap::new();
            let color_id = next_id;
            next_id += 1;

            for (pi, p) in job.parts.iter().enumerate() {
                let mesh = &p.mesh;
                paints[pi] = (0..mesh.triangles.len())
                    .map(|t| {
                        if mesh.has_colors() {
                            // Quantise to 5 bits per channel to keep groups small.
                            let c = mesh.colors[t];
                            let q = [c[0] & 0xF8, c[1] & 0xF8, c[2] & 0xF8];
                            let next = color_list.len() as u32;
                            let k = *color_index.entry(q).or_insert_with(|| {
                                color_list.push(q);
                                next
                            });
                            return Some(Paint::One(color_id, k));
                        }
                        let mi = mesh.material.get(t).copied().unwrap_or(0) as usize;
                        if mesh.has_uvs() {
                            if let Some((list, seen)) = coords.get_mut(&mi) {
                                let corner = |uv: [f32; 2], list: &mut Vec<[f32; 2]>, seen: &mut HashMap<(u32, u32), u32>| {
                                    // 3MF texture space has v pointing up.
                                    let uv = [uv[0], 1.0 - uv[1]];
                                    let key = (uv[0].to_bits(), uv[1].to_bits());
                                    *seen.entry(key).or_insert_with(|| {
                                        list.push(uv);
                                        (list.len() - 1) as u32
                                    })
                                };
                                let uv = mesh.uvs[t];
                                let c = [
                                    corner(uv[0], list, seen),
                                    corner(uv[1], list, seen),
                                    corner(uv[2], list, seen),
                                ];
                                return Some(Paint::Corners(1000 + mi as u32, c));
                            }
                        }
                        Some(Paint::One(base_id, mi.min(job.materials.len().saturating_sub(1)) as u32))
                    })
                    .collect();
            }
            // Emit texture groups with stable ids, then remap placeholders.
            let mut group_ids: HashMap<u32, u32> = HashMap::new();
            let mut mis: Vec<usize> = coords.keys().copied().collect();
            mis.sort_unstable();
            for mi in mis {
                let (list, _) = &coords[&mi];
                if list.is_empty() {
                    continue;
                }
                let gid = next_id;
                next_id += 1;
                group_ids.insert(1000 + mi as u32, gid);
                let _ = writeln!(
                    res,
                    r#"  <m:texture2dgroup id="{gid}" texid="{}">"#,
                    tex_group[&mi]
                );
                for uv in list {
                    let _ = writeln!(res, r#"   <m:tex2coord u="{}" v="{}"/>"#, uv[0], uv[1]);
                }
                res.push_str("  </m:texture2dgroup>\n");
            }
            for part in &mut paints {
                for p in part.iter_mut().flatten() {
                    if let Paint::Corners(g, _) = p {
                        if let Some(real) = group_ids.get(g) {
                            *g = *real;
                        }
                    }
                }
            }
            if !color_list.is_empty() {
                let _ = writeln!(res, r#"  <m:colorgroup id="{color_id}">"#);
                for c in &color_list {
                    let _ = writeln!(res, r#"   <m:color color="{}FF"/>"#, hex(*c));
                }
                res.push_str("  </m:colorgroup>\n");
            }
        }
    }

    // Objects.
    let mut object_ids = Vec::new();
    for (pi, part) in job.parts.iter().enumerate() {
        let id = next_id;
        next_id += 1;
        object_ids.push(id);
        let mesh = &part.mesh;
        let first = paints[pi]
            .first()
            .and_then(|p| p.as_ref())
            .map(|p| match p {
                Paint::One(g, i) => (*g, *i),
                Paint::Corners(g, c) => (*g, c[0]),
            });
        match first {
            Some((g, i)) => {
                let _ = writeln!(
                    res,
                    r#"  <object id="{id}" name="{}" type="model" pid="{g}" pindex="{i}">"#,
                    xml_escape(&part.name)
                );
            }
            None => {
                let _ = writeln!(
                    res,
                    r#"  <object id="{id}" name="{}" type="model">"#,
                    xml_escape(&part.name)
                );
            }
        }
        res.push_str("   <mesh>\n    <vertices>\n");
        for p in &mesh.positions {
            let _ = writeln!(res, r#"     <vertex x="{}" y="{}" z="{}"/>"#, p.x, p.y, p.z);
        }
        res.push_str("    </vertices>\n    <triangles>\n");
        for (t, tri) in mesh.triangles.iter().enumerate() {
            let _ = write!(
                res,
                r#"     <triangle v1="{}" v2="{}" v3="{}""#,
                tri[0], tri[1], tri[2]
            );
            match paints[pi].get(t).and_then(|p| p.as_ref()) {
                Some(Paint::One(g, i)) => {
                    let _ = write!(res, r#" pid="{g}" p1="{i}""#);
                }
                Some(Paint::Corners(g, c)) => {
                    let _ = write!(
                        res,
                        r#" pid="{g}" p1="{}" p2="{}" p3="{}""#,
                        c[0], c[1], c[2]
                    );
                }
                None => {}
            }
            res.push_str("/>\n");
        }
        res.push_str("    </triangles>\n   </mesh>\n  </object>\n");
    }

    let mut model = String::new();
    model.push_str(r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xml:lang="en-US" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:m="http://schemas.microsoft.com/3dmanufacturing/material/2015/02">
 <metadata name="Application">Unrealizer</metadata>
"#);
    let _ = writeln!(
        model,
        r#" <metadata name="Title">{}</metadata>"#,
        xml_escape(&job.name)
    );
    model.push_str(" <resources>\n");
    model.push_str(&res);
    model.push_str(" </resources>\n <build>\n");
    for id in object_ids {
        let _ = writeln!(model, r#"  <item objectid="{id}"/>"#);
    }
    model.push_str(" </build>\n</model>\n");

    let mut zip = ZipWriter::default();
    zip.add("[Content_Types].xml", CONTENT_TYPES.as_bytes())?;
    zip.add("_rels/.rels", RELS.as_bytes())?;
    zip.add("3D/3dmodel.model", model.as_bytes())?;
    if !textures.is_empty() {
        let mut rels = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
        );
        for (i, (path, _)) in textures.iter().enumerate() {
            let _ = writeln!(
                rels,
                r#" <Relationship Target="{path}" Id="tex{i}" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dtexture"/>"#
            );
        }
        rels.push_str("</Relationships>\n");
        zip.add("3D/_rels/3dmodel.model.rels", rels.as_bytes())?;
        for (path, png) in &textures {
            zip.add(path.trim_start_matches('/'), png)?;
        }
    }
    Ok(zip.finish())
}

fn average(img: &crate::model::Image) -> [u8; 3] {
    let mut acc = [0u64; 3];
    let n = (img.rgba.len() / 4).max(1) as u64;
    for p in img.rgba.chunks_exact(4) {
        for i in 0..3 {
            acc[i] += p[i] as u64;
        }
    }
    acc.map(|v| (v / n) as u8)
}
