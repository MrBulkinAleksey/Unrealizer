//! Load a glTF (any Unrealizer conversion or mixer output) and bake one pose
//! into plain triangles: skinning, morph targets and node animation are all
//! evaluated at the chosen animation time.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context};
use glam::{Mat4, Quat, Vec3};
use gltf::animation::util::ReadOutputs;
use gltf::animation::{Interpolation, Property};

use crate::model::{Image, Material, Mesh, Model};

/// Which pose to bake.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pose {
    /// Animation name (case-insensitive) or index; `None` = bind/rest pose.
    pub animation: Option<String>,
    /// Keyframe number within the animation (0-based). Wins over `time`.
    pub frame: Option<usize>,
    /// Time in seconds within the animation.
    pub time: Option<f32>,
}

/// Animation names and keyframe counts, for pose pickers.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct AnimationInfo {
    pub name: String,
    pub frames: usize,
    pub duration: f32,
}

/// List a glTF's animations without baking anything.
pub fn list_animations(path: &Path) -> anyhow::Result<Vec<AnimationInfo>> {
    let (doc, buffers, _) =
        gltf::import(path).with_context(|| format!("failed to import {}", path.display()))?;
    let mut out: Vec<AnimationInfo> = doc
        .animations()
        .map(|a| {
            let times = key_times(&a, &buffers);
            AnimationInfo {
                name: anim_name(&a),
                frames: times.len(),
                duration: times.last().copied().unwrap_or(0.0),
            }
        })
        .collect();
    if out.is_empty() {
        let frames = doc
            .meshes()
            .flat_map(|m| {
                m.primitives()
                    .map(|p| p.morph_targets().len())
                    .collect::<Vec<_>>()
            })
            .max()
            .unwrap_or(0);
        if frames > 0 {
            // Pose these with a frame number and no animation name.
            out.push(AnimationInfo {
                name: String::new(),
                frames,
                duration: 0.0,
            });
        }
    }
    Ok(out)
}

fn anim_name(a: &gltf::Animation) -> String {
    a.name()
        .map(String::from)
        .unwrap_or_else(|| format!("Anim {}", a.index()))
}

/// The longest keyframe time list of an animation (its "frames").
fn key_times(a: &gltf::Animation, buffers: &[gltf::buffer::Data]) -> Vec<f32> {
    let mut best: Vec<f32> = Vec::new();
    for ch in a.channels() {
        let reader = ch.reader(|b| buffers.get(b.index()).map(|d| &d.0[..]));
        if let Some(inputs) = reader.read_inputs() {
            let t: Vec<f32> = inputs.collect();
            if t.len() > best.len() {
                best = t;
            }
        }
    }
    best
}

/// glTF (Y-up, metres) → print space (Z-up, millimetres). A proper rotation,
/// so triangle winding is preserved.
pub fn gltf_to_print(p: Vec3) -> Vec3 {
    Vec3::new(p.x, -p.z, p.y) * 1000.0
}

#[derive(Clone, Copy)]
struct Trs {
    t: Vec3,
    r: Quat,
    s: Vec3,
}

impl Trs {
    fn matrix(&self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.s, self.r, self.t)
    }
}

/// Load `path` and bake `pose` into a [`Model`] in print space.
pub fn load_posed(path: &Path, pose: &Pose) -> anyhow::Result<Model> {
    let (doc, buffers, images) =
        gltf::import(path).with_context(|| format!("failed to import {}", path.display()))?;
    let get = |b: gltf::Buffer| buffers.get(b.index()).map(|d| &d.0[..]);

    // --- materials -------------------------------------------------------
    let images: Vec<Option<Arc<Image>>> = images.into_iter().map(to_rgba).collect();
    let mut materials: Vec<Material> = doc
        .materials()
        .enumerate()
        .map(|(i, m)| {
            let pbr = m.pbr_metallic_roughness();
            Material {
                name: m
                    .name()
                    .map(String::from)
                    .unwrap_or_else(|| format!("Material {i}")),
                color: pbr.base_color_factor(),
                texture: pbr
                    .base_color_texture()
                    .and_then(|t| images.get(t.texture().source().index()).cloned().flatten()),
            }
        })
        .collect();
    let default_material = materials.len() as u32;
    let mut used_default = false;

    // --- pose: node TRS, overridden by the chosen animation ---------------
    let mut trs: Vec<Trs> = doc
        .nodes()
        .map(|n| {
            let (t, r, s) = n.transform().decomposed();
            Trs {
                t: Vec3::from(t),
                r: Quat::from_array(r),
                s: Vec3::from(s),
            }
        })
        .collect();
    let mut morph_weights: HashMap<usize, Vec<f32>> = HashMap::new();

    if let Some(wanted) = &pose.animation {
        let anim = doc
            .animations()
            .find(|a| anim_name(a).eq_ignore_ascii_case(wanted))
            .or_else(|| {
                wanted
                    .parse::<usize>()
                    .ok()
                    .and_then(|i| doc.animations().nth(i))
            })
            .ok_or_else(|| {
                let names: Vec<String> = doc.animations().map(|a| anim_name(&a)).collect();
                if names.is_empty() {
                    anyhow!("this model has no animations; leave the pose empty for the rest pose")
                } else {
                    anyhow!(
                        "no animation named `{wanted}`; available: {}",
                        names.join(", ")
                    )
                }
            })?;
        let times = key_times(&anim, &buffers);
        let t = match (pose.frame, pose.time) {
            (Some(f), _) => {
                if times.is_empty() {
                    0.0
                } else {
                    times[f.min(times.len() - 1)]
                }
            }
            (None, Some(t)) => t,
            (None, None) => times.first().copied().unwrap_or(0.0),
        };
        for ch in anim.channels() {
            let node = ch.target().node().index();
            let reader = ch.reader(get);
            let Some(inputs) = reader.read_inputs() else {
                continue;
            };
            let inputs: Vec<f32> = inputs.collect();
            let Some(outputs) = reader.read_outputs() else {
                continue;
            };
            let interp = ch.sampler().interpolation();
            match (ch.target().property(), outputs) {
                (Property::Translation, ReadOutputs::Translations(it)) => {
                    let v: Vec<Vec3> = it.map(Vec3::from).collect();
                    if let Some(x) = sample(&inputs, &v, t, interp, |a, b, f| a.lerp(b, f)) {
                        trs[node].t = x;
                    }
                }
                (Property::Scale, ReadOutputs::Scales(it)) => {
                    let v: Vec<Vec3> = it.map(Vec3::from).collect();
                    if let Some(x) = sample(&inputs, &v, t, interp, |a, b, f| a.lerp(b, f)) {
                        trs[node].s = x;
                    }
                }
                (Property::Rotation, ReadOutputs::Rotations(it)) => {
                    let v: Vec<Quat> = it.into_f32().map(Quat::from_array).collect();
                    if let Some(x) = sample(&inputs, &v, t, interp, |a, b, f| a.slerp(b, f)) {
                        trs[node].r = x.normalize();
                    }
                }
                (Property::MorphTargetWeights, ReadOutputs::MorphTargetWeights(it)) => {
                    let flat: Vec<f32> = it.into_f32().collect();
                    let n = flat.len() / inputs.len().max(1);
                    if n == 0 {
                        continue;
                    }
                    let frames: Vec<Vec<f32>> = flat.chunks(n).map(|c| c.to_vec()).collect();
                    let w = sample(&inputs, &frames, t, interp, |a, b, f| {
                        a.iter().zip(&b).map(|(x, y)| x + (y - x) * f).collect()
                    });
                    if let Some(w) = w {
                        morph_weights.insert(node, w);
                    }
                }
                _ => {}
            }
        }
    }

    // Vertex-animated meshes without named sequences (UE1 `.3d`): a bare
    // frame number picks that morph frame.
    if pose.animation.is_none() {
        if let Some(f) = pose.frame {
            for node in doc.nodes() {
                let Some(m) = node.mesh() else { continue };
                let targets = m
                    .primitives()
                    .map(|p| p.morph_targets().len())
                    .max()
                    .unwrap_or(0);
                if targets > 0 {
                    let mut w = vec![0.0; targets];
                    w[f.min(targets - 1)] = 1.0;
                    morph_weights.insert(node.index(), w);
                }
            }
        }
    }

    // --- world matrices ---------------------------------------------------
    let mut world = vec![Mat4::IDENTITY; doc.nodes().len()];
    let scene = doc
        .default_scene()
        .or_else(|| doc.scenes().next())
        .ok_or_else(|| anyhow!("glTF has no scene"))?;
    let mut in_scene = vec![false; world.len()];
    let mut stack: Vec<(gltf::Node, Mat4)> = scene.nodes().map(|n| (n, Mat4::IDENTITY)).collect();
    while let Some((node, parent)) = stack.pop() {
        let m = parent * trs[node.index()].matrix();
        world[node.index()] = m;
        in_scene[node.index()] = true;
        for c in node.children() {
            stack.push((c, m));
        }
    }

    // --- bake geometry ----------------------------------------------------
    let mut mesh = Mesh::default();
    let mut any_uv = false;
    for node in doc.nodes() {
        let Some(gmesh) = node.mesh() else { continue };
        if !in_scene[node.index()] {
            continue;
        }
        let joint_mats: Option<Vec<Mat4>> = node.skin().map(|skin| {
            let ibms: Vec<Mat4> = skin
                .reader(get)
                .read_inverse_bind_matrices()
                .map(|it| it.map(|m| Mat4::from_cols_array_2d(&m)).collect())
                .unwrap_or_default();
            skin.joints()
                .enumerate()
                .map(|(i, j)| world[j.index()] * ibms.get(i).copied().unwrap_or(Mat4::IDENTITY))
                .collect()
        });
        let node_world = world[node.index()];
        let weights: Vec<f32> = morph_weights
            .get(&node.index())
            .cloned()
            .or_else(|| gmesh.weights().map(|w| w.to_vec()))
            .unwrap_or_default();

        for prim in gmesh.primitives() {
            if prim.mode() != gltf::mesh::Mode::Triangles {
                continue;
            }
            let reader = prim.reader(get);
            let Some(pos) = reader.read_positions() else {
                continue;
            };
            let mut pos: Vec<Vec3> = pos.map(Vec3::from).collect();
            // Morph targets.
            for (ti, (target_pos, _, _)) in reader.read_morph_targets().enumerate() {
                let w = weights.get(ti).copied().unwrap_or(0.0);
                if w == 0.0 {
                    continue;
                }
                if let Some(d) = target_pos {
                    for (p, d) in pos.iter_mut().zip(d) {
                        *p += Vec3::from(d) * w;
                    }
                }
            }
            // Skinning or rigid transform.
            match (&joint_mats, reader.read_joints(0), reader.read_weights(0)) {
                (Some(jm), Some(joints), Some(wts)) => {
                    for ((p, j), w) in pos.iter_mut().zip(joints.into_u16()).zip(wts.into_f32()) {
                        let mut m = Mat4::ZERO;
                        let mut total = 0.0;
                        for k in 0..4 {
                            if w[k] > 0.0 {
                                if let Some(jmat) = jm.get(j[k] as usize) {
                                    m += *jmat * w[k];
                                    total += w[k];
                                }
                            }
                        }
                        *p = if total > 0.0 {
                            (m * (1.0 / total)).transform_point3(*p)
                        } else {
                            node_world.transform_point3(*p)
                        };
                    }
                }
                _ => {
                    for p in &mut pos {
                        *p = node_world.transform_point3(*p);
                    }
                }
            }
            let mirrored = joint_mats.is_none() && node_world.determinant() < 0.0;

            let uvs: Option<Vec<[f32; 2]>> =
                reader.read_tex_coords(0).map(|t| t.into_f32().collect());
            let indices: Vec<u32> = match reader.read_indices() {
                Some(i) => i.into_u32().collect(),
                None => (0..pos.len() as u32).collect(),
            };
            let material = prim
                .material()
                .index()
                .map(|i| i as u32)
                .unwrap_or_else(|| {
                    used_default = true;
                    default_material
                });
            let base = mesh.positions.len() as u32;
            mesh.positions.extend(pos.iter().map(|p| gltf_to_print(*p)));
            any_uv |= uvs.is_some();
            for tri in indices.chunks_exact(3) {
                if tri.iter().any(|&i| i as usize >= pos.len()) {
                    continue;
                }
                let tri = if mirrored {
                    [tri[0], tri[2], tri[1]]
                } else {
                    [tri[0], tri[1], tri[2]]
                };
                mesh.triangles.push(tri.map(|i| i + base));
                mesh.material.push(material);
                let uv = |i: u32| {
                    uvs.as_ref()
                        .and_then(|u| u.get(i as usize).copied())
                        .unwrap_or([0.0, 0.0])
                };
                mesh.uvs.push([uv(tri[0]), uv(tri[1]), uv(tri[2])]);
            }
        }
    }
    if !any_uv {
        mesh.uvs.clear();
    }
    if used_default {
        materials.push(Material::solid("Default", [0.8, 0.8, 0.8, 1.0]));
    }
    if mesh.triangles.is_empty() {
        bail!("{} has no triangle meshes", path.display());
    }
    Ok(Model {
        name: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "model".into()),
        mesh,
        materials,
    })
}

/// Sample a keyframed track at `t` (clamped to the track's range).
fn sample<T: Clone>(
    times: &[f32],
    values: &[T],
    t: f32,
    interp: Interpolation,
    lerp: impl Fn(T, T, f32) -> T,
) -> Option<T> {
    if times.is_empty() {
        return None;
    }
    // Cubic splines store (in-tangent, value, out-tangent) per key.
    let value = |i: usize| -> Option<T> {
        match interp {
            Interpolation::CubicSpline => values.get(i * 3 + 1).cloned(),
            _ => values.get(i).cloned(),
        }
    };
    if t <= times[0] {
        return value(0);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return value(last);
    }
    let i = times.partition_point(|&k| k <= t).saturating_sub(1);
    let (t0, t1) = (times[i], times[i + 1]);
    let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    match interp {
        Interpolation::Step => value(i),
        _ => Some(lerp(value(i)?, value(i + 1)?, f)),
    }
}

fn to_rgba(img: gltf::image::Data) -> Option<Arc<Image>> {
    use gltf::image::Format;
    let n = (img.width * img.height) as usize;
    let rgba: Vec<u8> = match img.format {
        Format::R8G8B8A8 => img.pixels,
        Format::R8G8B8 => img
            .pixels
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        Format::R8G8 => img
            .pixels
            .chunks_exact(2)
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        Format::R8 => img.pixels.iter().flat_map(|&p| [p, p, p, 255]).collect(),
        _ => return None,
    };
    (rgba.len() == n * 4).then(|| {
        Arc::new(Image {
            width: img.width,
            height: img.height,
            rgba,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes_keep_handedness() {
        let x = gltf_to_print(Vec3::X);
        let y = gltf_to_print(Vec3::Y);
        let z = gltf_to_print(Vec3::Z);
        assert!((x.normalize().cross(y.normalize()) - z.normalize()).length() < 1e-6);
        assert_eq!(y, Vec3::new(0.0, 0.0, 1000.0)); // glTF up is print up
    }

    #[test]
    fn samples_linear_and_clamps() {
        let times = [0.0, 1.0];
        let vals = [0.0f32, 10.0];
        let l = |a: f32, b: f32, f: f32| a + (b - a) * f;
        assert_eq!(
            sample(&times, &vals, 0.5, Interpolation::Linear, l),
            Some(5.0)
        );
        assert_eq!(
            sample(&times, &vals, 9.0, Interpolation::Linear, l),
            Some(10.0)
        );
        assert_eq!(
            sample(&times, &vals, 0.5, Interpolation::Step, l),
            Some(0.0)
        );
    }
}
