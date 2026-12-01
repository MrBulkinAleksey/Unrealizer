//! Wavefront OBJ + MTL (+ PNG textures). Millimetres, Z up, as slicers
//! expect.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::color::{palette, ColorMode};
use crate::PrintJob;

use super::file_stem;

pub fn write(job: &PrintJob, path: &Path, color: ColorMode) -> anyhow::Result<Vec<PathBuf>> {
    let stem = file_stem(path);
    let mtl_name = format!("{stem}.mtl");
    let mut written = Vec::new();
    let mut obj = String::new();
    let mut mtl = String::new();
    let _ = writeln!(obj, "# Unrealizer 3D print export (mm, Z up)");
    if color != ColorMode::None {
        let _ = writeln!(obj, "mtllib {mtl_name}");
    }

    // Decide each triangle's material name.
    let use_palette = match color {
        ColorMode::Palette(n) => Some(n),
        // Remeshed solids carry baked colours, not UVs: keep 16 shades.
        ColorMode::Texture if job.parts.iter().any(|p| p.mesh.has_colors()) => Some(16),
        _ => None,
    };
    let mut pal_idx: Vec<Vec<u8>> = Vec::new();
    if let Some(n) = use_palette {
        let mut all = crate::model::Mesh::default();
        for p in &job.parts {
            all.append(&p.mesh, 0);
        }
        let (pal, idx) = palette(&all, &job.materials, n);
        for (k, c) in pal.iter().enumerate() {
            let f = c.map(|v| v as f32 / 255.0);
            let _ = writeln!(
                mtl,
                "newmtl color_{}\nKd {} {} {}\n",
                k + 1,
                f[0],
                f[1],
                f[2]
            );
        }
        let mut off = 0;
        for p in &job.parts {
            pal_idx.push(idx[off..off + p.mesh.triangles.len()].to_vec());
            off += p.mesh.triangles.len();
        }
    } else if color == ColorMode::Texture {
        let tex_dir = format!("{stem}_textures");
        for (i, m) in job.materials.iter().enumerate() {
            let c = m.color;
            let _ = writeln!(mtl, "newmtl mat_{i}\nKd {} {} {}", c[0], c[1], c[2]);
            if let Some(img) = &m.texture {
                let rel = format!("{tex_dir}/mat_{i}.png");
                let dest = path.with_file_name(&rel);
                if let Some(d) = dest.parent() {
                    std::fs::create_dir_all(d)?;
                }
                image::RgbaImage::from_raw(img.width, img.height, img.rgba.clone())
                    .ok_or_else(|| anyhow::anyhow!("bad texture size for {}", m.name))?
                    .save(&dest)
                    .with_context(|| format!("failed to write {}", dest.display()))?;
                written.push(dest);
                let _ = writeln!(mtl, "map_Kd {rel}");
            }
            mtl.push('\n');
        }
    }

    let mut v_base = 1usize;
    let mut vt_base = 1usize;
    for (pi, part) in job.parts.iter().enumerate() {
        let mesh = &part.mesh;
        let _ = writeln!(obj, "o {}", part.name.replace(char::is_whitespace, "_"));
        for p in &mesh.positions {
            let _ = writeln!(obj, "v {} {} {}", p.x, p.y, p.z);
        }
        let textured = color == ColorMode::Texture && use_palette.is_none() && mesh.has_uvs();
        if textured {
            for uv in &mesh.uvs {
                for c in uv {
                    let _ = writeln!(obj, "vt {} {}", c[0], 1.0 - c[1]);
                }
            }
        }
        // Group faces by material to keep `usemtl` switches few.
        let key = |t: usize| -> String {
            if let Some(idx) = pal_idx.get(pi) {
                format!("color_{}", idx[t] as usize + 1)
            } else {
                format!("mat_{}", mesh.material.get(t).copied().unwrap_or(0))
            }
        };
        let mut order: Vec<usize> = (0..mesh.triangles.len()).collect();
        order.sort_by_key(|&t| key(t));
        let mut current = String::new();
        for t in order {
            if color != ColorMode::None {
                let k = key(t);
                if k != current {
                    let _ = writeln!(obj, "usemtl {k}");
                    current = k;
                }
            }
            let tri = mesh.triangles[t];
            if textured {
                let vt = vt_base + t * 3;
                let _ = writeln!(
                    obj,
                    "f {}/{} {}/{} {}/{}",
                    tri[0] as usize + v_base,
                    vt,
                    tri[1] as usize + v_base,
                    vt + 1,
                    tri[2] as usize + v_base,
                    vt + 2
                );
            } else {
                let _ = writeln!(
                    obj,
                    "f {} {} {}",
                    tri[0] as usize + v_base,
                    tri[1] as usize + v_base,
                    tri[2] as usize + v_base
                );
            }
        }
        v_base += mesh.positions.len();
        if textured {
            vt_base += mesh.uvs.len() * 3;
        }
    }
    std::fs::write(path, obj).with_context(|| format!("failed to write {}", path.display()))?;
    written.insert(0, path.to_path_buf());
    if color != ColorMode::None {
        let mtl_path = path.with_file_name(&mtl_name);
        std::fs::write(&mtl_path, mtl)?;
        written.insert(1, mtl_path);
    }
    Ok(written)
}
