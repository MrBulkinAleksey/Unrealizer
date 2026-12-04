//! Skeletal animation playback: sample IR keyframe tracks and CPU-skin the
//! mesh. Legacy (UE1-3) quaternions follow the same convention as the bind
//! pose: every bone except the root stores its rotation inverted (see
//! `scene::legacy_bind_positions` and `export::gltf`).

use eframe::egui;
use glam::{Mat4, Quat, Vec3};
use unrealizer_core::ir::{IrAnimSequence, IrSkeletalMesh, IrSkeleton};

#[derive(Debug, Clone, PartialEq)]
struct Track {
    rot_times: Vec<f32>,
    rotations: Vec<Quat>,
    rot_step: bool,
    trans_times: Vec<f32>,
    translations: Vec<Vec3>,
    trans_step: bool,
}

/// Raw track inputs supplied by loaders (separate rotation/translation clocks
/// and optional STEP interpolation flags).
#[derive(Debug, Clone, Default)]
pub struct RawTrack {
    pub rot_times: Vec<f32>,
    pub rotations: Vec<Quat>,
    pub rot_step: bool,
    pub trans_times: Vec<f32>,
    pub translations: Vec<Vec3>,
    pub trans_step: bool,
}

/// One animation, keys already converted to viewer conventions.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewAnimation {
    pub name: String,
    pub duration: f32,
    pub frame_count: i32,
    tracks: Vec<Option<Track>>,
}

/// Everything needed to pose and skin a mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct Skin {
    parents: Vec<Option<usize>>,
    bind_local: Vec<(Vec3, Quat, Vec3)>,
    inverse_bind: Vec<Mat4>,
    /// Per vertex: up to 8 `(bone, weight)` pairs.
    influences: Vec<Vec<(usize, f32)>>,
    pub animations: Vec<ViewAnimation>,
    /// True when bind/inverse-bind/animations live in glTF meters/Y-up space.
    gltf_space: bool,
    /// Model-space placement put in front of the skeleton (UE2 `RotOrigin`
    /// tilt); the mesh's bind positions are already placed with it.
    base: Mat4,
}

/// A posed mesh: skinned vertices plus bone positions.
#[derive(Debug, Clone, PartialEq)]
pub struct Pose {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub bones: Vec<Vec3>,
}

fn legacy_quat(q: [f32; 4], bone: usize) -> Quat {
    let q = Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize();
    if bone == 0 {
        q
    } else {
        q.conjugate()
    }
}

impl Skin {
    /// `None` when the mesh has no skeleton or no skinned vertices.
    pub fn from_ir(
        mesh: &IrSkeletalMesh,
        skeleton: &IrSkeleton,
        anims: &[IrAnimSequence],
    ) -> Option<Self> {
        let n = skeleton.bones.len();
        if n == 0 || mesh.vertices.iter().all(|v| v.influences.is_empty()) {
            return None;
        }
        let parents: Vec<Option<usize>> = skeleton
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| usize::try_from(b.parent).ok().filter(|&p| p < i))
            .collect();
        let bind_local: Vec<(Vec3, Quat, Vec3)> = skeleton
            .bones
            .iter()
            .enumerate()
            .map(|(i, b)| {
                (
                    Vec3::from(b.bind_translation),
                    legacy_quat(b.bind_rotation, i),
                    Vec3::from(b.bind_scale),
                )
            })
            .collect();
        let mut skin = Skin {
            parents,
            bind_local,
            inverse_bind: Vec::new(),
            influences: mesh
                .vertices
                .iter()
                .map(|v| {
                    v.influences
                        .iter()
                        .filter(|i| (i.bone as usize) < n && i.weight > 0.0)
                        .map(|i| (i.bone as usize, i.weight))
                        .collect()
                })
                .collect(),
            animations: Vec::new(),
            gltf_space: false,
            base: Mat4::IDENTITY,
        };
        skin.inverse_bind = skin
            .globals(&skin.bind_local)
            .iter()
            .map(|m| m.inverse())
            .collect();
        skin.animations = anims
            .iter()
            .filter(|a| !a.tracks.is_empty())
            .map(|a| ViewAnimation::from_ir(a, n))
            .collect();
        Some(skin)
    }

    /// Build a skin directly from glTF joint transforms, inverse bind matrices,
    /// vertex skin weights, and animations (evaluated in glTF space).
    /// Place the skeleton with `base` (bind positions given to [`Skin::pose`]
    /// must already be transformed by it).
    pub fn with_base(mut self, base: Mat4) -> Self {
        self.base = base;
        self
    }

    pub fn from_gltf(
        parents: Vec<Option<usize>>,
        bind_local: Vec<(Vec3, Quat, Vec3)>,
        inverse_bind: Vec<Mat4>,
        influences: Vec<Vec<(usize, f32)>>,
        animations: Vec<ViewAnimation>,
    ) -> Option<Self> {
        if bind_local.is_empty()
            || parents.len() != bind_local.len()
            || inverse_bind.len() != bind_local.len()
            || influences.iter().all(|v| v.is_empty())
        {
            return None;
        }
        Some(Skin {
            parents,
            bind_local,
            inverse_bind,
            influences,
            animations,
            gltf_space: true,
            base: Mat4::IDENTITY,
        })
    }

    fn globals(&self, locals: &[(Vec3, Quat, Vec3)]) -> Vec<Mat4> {
        let mut out = vec![Mat4::IDENTITY; locals.len()];
        let mut state = vec![0u8; locals.len()];
        fn eval(
            i: usize,
            parents: &[Option<usize>],
            locals: &[(Vec3, Quat, Vec3)],
            out: &mut [Mat4],
            state: &mut [u8],
        ) -> Mat4 {
            if state[i] == 2 {
                return out[i];
            }
            if state[i] == 1 {
                return Mat4::IDENTITY;
            }
            state[i] = 1;
            let (t, r, s) = locals[i];
            let local = Mat4::from_scale_rotation_translation(s, r, t);
            let parent = parents[i]
                .filter(|&p| p < locals.len())
                .map_or(Mat4::IDENTITY, |p| eval(p, parents, locals, out, state));
            out[i] = parent * local;
            state[i] = 2;
            out[i]
        }
        for i in 0..locals.len() {
            eval(i, &self.parents, locals, &mut out, &mut state);
        }
        out
    }

    /// Pose `positions`/`normals` (bind pose) with `anim` at `time` seconds.
    pub fn pose(
        &self,
        anim: &ViewAnimation,
        time: f32,
        positions: &[[f32; 3]],
        normals: &[[f32; 3]],
    ) -> Pose {
        let locals: Vec<(Vec3, Quat, Vec3)> = self
            .bind_local
            .iter()
            .enumerate()
            .map(
                |(i, bind)| match anim.tracks.get(i).and_then(|t| t.as_ref()) {
                    Some(track) => {
                        let (t, r) = track.sample(time);
                        (t.unwrap_or(bind.0), r.unwrap_or(bind.1), bind.2)
                    }
                    None => *bind,
                },
            )
            .collect();
        let globals: Vec<Mat4> = self
            .globals(&locals)
            .iter()
            .map(|g| self.base * *g)
            .collect();
        let base_inverse = self.base.inverse();
        let skinning: Vec<Mat4> = globals
            .iter()
            .zip(&self.inverse_bind)
            .map(|(g, ib)| *g * *ib * base_inverse)
            .collect();

        let mut out_p = Vec::with_capacity(positions.len());
        let mut out_n = Vec::with_capacity(positions.len());
        for (i, p) in positions.iter().enumerate() {
            let p_orig = Vec3::from(*p);
            let n_orig = Vec3::from(normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]));
            let infl = self.influences.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let total: f32 = infl.iter().map(|(_, w)| w).sum();
            if infl.is_empty() || total <= 0.0 {
                out_p.push(p_orig.to_array());
                out_n.push(n_orig.to_array());
                continue;
            }
            let (p, n) = if self.gltf_space {
                (
                    Vec3::new(p_orig.x, p_orig.z, p_orig.y) * 0.01,
                    Vec3::new(n_orig.x, n_orig.z, n_orig.y),
                )
            } else {
                (p_orig, n_orig)
            };
            let mut sp = Vec3::ZERO;
            let mut sn = Vec3::ZERO;
            for &(bone, w) in infl {
                let Some(m) = skinning.get(bone) else {
                    continue;
                };
                sp += m.transform_point3(p) * (w / total);
                sn += m.transform_vector3(n) * (w / total);
            }
            if self.gltf_space {
                sp = Vec3::new(sp.x, sp.z, sp.y) * 100.0;
                sn = Vec3::new(sn.x, sn.z, sn.y);
            }
            out_p.push(sp.to_array());
            out_n.push(sn.normalize_or(Vec3::Z).to_array());
        }
        let bones = globals
            .iter()
            .map(|m| {
                let t = m.w_axis.truncate();
                if self.gltf_space {
                    Vec3::new(t.x, t.z, t.y) * 100.0
                } else {
                    t
                }
            })
            .collect();
        Pose {
            positions: out_p,
            normals: out_n,
            bones,
        }
    }
}

impl ViewAnimation {
    fn from_ir(seq: &IrAnimSequence, bone_count: usize) -> Self {
        let mut tracks = vec![None; bone_count];
        let mut duration = 0.0f32;
        for t in &seq.tracks {
            if t.bone >= bone_count || t.times.is_empty() {
                continue;
            }
            duration = duration.max(*t.times.last().unwrap());
            tracks[t.bone] = Some(Track {
                rot_times: if t.rotations.is_empty() {
                    Vec::new()
                } else {
                    t.times.clone()
                },
                rotations: t
                    .rotations
                    .iter()
                    .map(|q| legacy_quat(*q, t.bone))
                    .collect(),
                trans_times: if t.translations.is_empty() {
                    Vec::new()
                } else {
                    t.times.clone()
                },
                translations: t.translations.iter().map(|p| Vec3::from(*p)).collect(),
                rot_step: false,
                trans_step: false,
            });
        }
        if seq.num_frames > 0 && seq.rate > 0.0 {
            duration = duration.max(seq.num_frames as f32 / seq.rate);
        }
        ViewAnimation {
            name: seq.name.clone(),
            duration: duration.max(1.0 / 30.0),
            frame_count: seq.num_frames,
            tracks,
        }
    }

    /// Build an animation directly from glTF joint tracks.
    pub fn from_raw_tracks(name: String, raw: Vec<Option<RawTrack>>) -> Self {
        let mut duration = 0.0f32;
        let tracks = raw
            .into_iter()
            .map(|opt| {
                opt.map(|rt| {
                    if let Some(&last) = rt.rot_times.last() {
                        duration = duration.max(last);
                    }
                    if let Some(&last) = rt.trans_times.last() {
                        duration = duration.max(last);
                    }
                    Track {
                        rot_times: rt.rot_times,
                        rotations: rt.rotations,
                        rot_step: rt.rot_step,
                        trans_times: rt.trans_times,
                        translations: rt.translations,
                        trans_step: rt.trans_step,
                    }
                })
            })
            .collect();
        ViewAnimation {
            name,
            duration: duration.max(1.0 / 30.0),
            frame_count: 0,
            tracks,
        }
    }
}

fn sample_span(times: &[f32], time: f32) -> (usize, usize, f32) {
    match times.iter().position(|&k| k > time) {
        Some(0) => (0, 0, 0.0),
        Some(next) => {
            let prev = next - 1;
            let span = times[next] - times[prev];
            let f = if span > 0.0 {
                (time - times[prev]) / span
            } else {
                0.0
            };
            (prev, next, f.clamp(0.0, 1.0))
        }
        None => {
            let last = times.len() - 1;
            (last, last, 0.0)
        }
    }
}

impl Track {
    /// Sample at `time` (linear/slerp or step hold), clamped to the keys.
    fn sample(&self, time: f32) -> (Option<Vec3>, Option<Quat>) {
        let pick = |len: usize, i: usize| i.min(len.saturating_sub(1));
        let t = (!self.translations.is_empty() && !self.trans_times.is_empty()).then(|| {
            let (a, b, f) = sample_span(&self.trans_times, time);
            let n = self.translations.len();
            if self.trans_step {
                self.translations[pick(n, a)]
            } else {
                self.translations[pick(n, a)].lerp(self.translations[pick(n, b)], f)
            }
        });
        let r = (!self.rotations.is_empty() && !self.rot_times.is_empty()).then(|| {
            let (a, b, f) = sample_span(&self.rot_times, time);
            let n = self.rotations.len();
            if self.rot_step {
                self.rotations[pick(n, a)]
            } else {
                self.rotations[pick(n, a)].slerp(self.rotations[pick(n, b)], f)
            }
        });
        (t, r)
    }
}

/// Playback state for the first model in a scene: which animation, where in
/// it, and how fast. Embedding tools can reuse it with their own scene.
#[derive(Debug, Clone)]
pub struct AnimPlayer {
    pub current: Option<usize>,
    pub time: f32,
    pub playing: bool,
    pub speed: f32,
    pub looping: bool,
    scene_revision: Option<u64>,
    applied: Option<(usize, f32)>,
}

impl Default for AnimPlayer {
    fn default() -> Self {
        AnimPlayer {
            current: None,
            time: 0.0,
            playing: false,
            speed: 1.0,
            looping: true,
            scene_revision: None,
            applied: None,
        }
    }
}

impl AnimPlayer {
    /// Start `index` from the beginning.
    pub fn play(&mut self, index: usize) {
        self.current = Some(index);
        self.time = 0.0;
        self.playing = true;
    }

    /// Back to the bind pose.
    pub fn stop(&mut self) {
        self.current = None;
        self.playing = false;
        self.time = 0.0;
    }

    /// Keep the current selection through a scene edit that did not change
    /// the posed asset (photo mode standing it in a map, say).
    pub fn adopt_scene(&mut self, scene: &crate::scene::Scene) {
        self.scene_revision = Some(scene.revision());
    }

    /// Advance by `dt` seconds and pose model 0. Returns true while playing.
    pub fn tick(&mut self, dt: f32, scene: &mut crate::scene::Scene) -> bool {
        if self.scene_revision != Some(scene.revision()) {
            // New asset: drop the old selection.
            self.scene_revision = Some(scene.revision());
            self.stop();
            self.applied = None;
        }
        let Some(model) = scene.models().first() else {
            return false;
        };
        let mesh = model.mesh.clone();
        let Some(skin) = mesh.skin.as_ref() else {
            return false;
        };
        let Some(anim) = self.current.and_then(|i| skin.animations.get(i)) else {
            if self.applied.take().is_some() {
                scene.set_pose(0, None);
            }
            return false;
        };
        if self.playing {
            self.time += dt * self.speed;
            if self.time > anim.duration {
                if self.looping {
                    self.time %= anim.duration;
                } else {
                    self.time = anim.duration;
                    self.playing = false;
                }
            }
        }
        let key = (self.current.unwrap_or(0), self.time);
        if self.applied != Some(key) {
            self.applied = Some(key);
            scene.set_pose(
                0,
                Some(skin.pose(anim, self.time, &mesh.positions, &mesh.normals)),
            );
        }
        self.playing
    }

    /// Transport bar: animation picker, play/pause/stop, scrubber, speed.
    pub fn ui(&mut self, ui: &mut egui::Ui, skin: Option<&Skin>) {
        let Some(skin) = skin.filter(|s| !s.animations.is_empty()) else {
            ui.label(
                egui::RichText::new("No animations")
                    .size(11.0)
                    .color(crate::theme::text_dim()),
            );
            return;
        };
        ui.horizontal(|ui| {
            let label = self
                .current
                .and_then(|i| skin.animations.get(i))
                .map_or("Bind pose", |a| a.name.as_str());
            let mut pick = None;
            egui::ComboBox::from_id_salt("anim_pick")
                .selected_text(format!("🏃 {label}"))
                .width(170.0)
                .height(360.0)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(self.current.is_none(), "Bind pose")
                        .clicked()
                    {
                        self.stop();
                    }
                    for (i, a) in skin.animations.iter().enumerate() {
                        if ui
                            .selectable_label(self.current == Some(i), &a.name)
                            .clicked()
                        {
                            pick = Some(i);
                        }
                    }
                });
            if let Some(i) = pick {
                self.play(i);
            }
            let has_anim = self.current.is_some();
            let icon = if self.playing { "⏸" } else { "▶" };
            if ui
                .add_enabled(
                    has_anim || !skin.animations.is_empty(),
                    egui::Button::new(icon),
                )
                .on_hover_text("Play / pause")
                .clicked()
            {
                if self.current.is_none() {
                    self.play(0);
                } else {
                    self.playing = !self.playing;
                }
            }
            if ui
                .add_enabled(has_anim, egui::Button::new("⏹"))
                .on_hover_text("Stop (bind pose)")
                .clicked()
            {
                self.stop();
            }
            ui.toggle_value(&mut self.looping, "🔁")
                .on_hover_text("Loop");
            egui::ComboBox::from_id_salt("anim_speed")
                .selected_text(format!("{}×", self.speed))
                .width(56.0)
                .show_ui(ui, |ui| {
                    for s in [0.1, 0.25, 0.5, 1.0, 2.0] {
                        ui.selectable_value(&mut self.speed, s, format!("{s}×"));
                    }
                });
            if let Some(anim) = self.current.and_then(|i| skin.animations.get(i)) {
                let fps = if anim.frame_count > 0 {
                    anim.frame_count as f32 / anim.duration
                } else {
                    30.0
                };
                let frame = (self.time * fps).floor() as i32;
                ui.label(
                    egui::RichText::new(format!(
                        "{:>5.2}s / {:.2}s · frame {frame}",
                        self.time, anim.duration
                    ))
                    .monospace()
                    .size(11.0)
                    .color(crate::theme::text_dim()),
                );
                ui.spacing_mut().slider_width = ui.available_width().max(60.0) - 8.0;
                let r = ui
                    .add(egui::Slider::new(&mut self.time, 0.0..=anim.duration).show_value(false));
                if r.dragged() {
                    self.playing = false;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unrealizer_core::ir::{IrBone, IrBoneTrack, IrInfluence, IrVertex};

    /// Two bones stacked on Z; one vertex bound to the child.
    fn rig() -> (IrSkeletalMesh, IrSkeleton) {
        let mut sk = IrSkeleton::new();
        sk.add_bone(IrBone::new("Root", -1));
        let mut child = IrBone::new("Child", 0);
        child.bind_translation = [0.0, 0.0, 10.0];
        sk.add_bone(child);
        let mut mesh = IrSkeletalMesh::new("m");
        let mut v = IrVertex::new([5.0, 0.0, 10.0], [0.0, 0.0]);
        v.influences.push(IrInfluence {
            bone: 1,
            weight: 1.0,
        });
        mesh.add_vertex(v);
        mesh.skeleton = sk.clone();
        (mesh, sk)
    }

    #[test]
    fn bind_pose_frame_leaves_vertices_in_place() {
        let (mesh, sk) = rig();
        let mut seq = IrAnimSequence::new("Idle");
        let mut t = IrBoneTrack::new(1);
        t.times = vec![0.0, 1.0];
        t.rotations = vec![[0.0, 0.0, 0.0, 1.0]; 2];
        t.translations = vec![[0.0, 0.0, 10.0]; 2];
        seq.tracks.push(t);
        let skin = Skin::from_ir(&mesh, &sk, &[seq]).unwrap();
        let pose = skin.pose(
            &skin.animations[0],
            0.5,
            &[[5.0, 0.0, 10.0]],
            &[[0.0, 0.0, 1.0]],
        );
        assert!((Vec3::from(pose.positions[0]) - Vec3::new(5.0, 0.0, 10.0)).length() < 1e-4);
    }

    #[test]
    fn rotating_the_child_swings_its_vertex() {
        let (mesh, sk) = rig();
        let mut seq = IrAnimSequence::new("Turn");
        let mut t = IrBoneTrack::new(1);
        t.times = vec![0.0, 1.0];
        // Stored inverted (legacy convention): conjugate of +90° about Z.
        let q = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2).conjugate();
        t.rotations = vec![[0.0, 0.0, 0.0, 1.0], [q.x, q.y, q.z, q.w]];
        t.translations = vec![[0.0, 0.0, 10.0]; 2];
        seq.tracks.push(t);
        let skin = Skin::from_ir(&mesh, &sk, &[seq]).unwrap();
        let pose = skin.pose(
            &skin.animations[0],
            1.0,
            &[[5.0, 0.0, 10.0]],
            &[[0.0, 0.0, 1.0]],
        );
        let p = Vec3::from(pose.positions[0]);
        assert!((p - Vec3::new(0.0, 5.0, 10.0)).length() < 1e-3, "{p:?}");
        // Halfway is a slerp, still on the circle.
        let half = skin.pose(
            &skin.animations[0],
            0.5,
            &[[5.0, 0.0, 10.0]],
            &[[0.0, 0.0, 1.0]],
        );
        assert!(
            ((Vec3::from(half.positions[0]) - Vec3::new(0.0, 0.0, 10.0)).length() - 5.0).abs()
                < 1e-3
        );
    }

    #[test]
    fn player_poses_model_and_resets_on_new_asset() {
        let (mesh, sk) = rig();
        let mut seq = IrAnimSequence::new("Idle");
        let mut t = IrBoneTrack::new(1);
        t.times = vec![0.0, 1.0];
        t.rotations = vec![[0.0, 0.0, 0.0, 1.0]; 2];
        t.translations = vec![[0.0, 0.0, 10.0], [0.0, 0.0, 20.0]];
        seq.tracks.push(t);
        let mut view =
            crate::scene::ViewMesh::from_ir(&mesh, crate::scene::AssetKind::Character, "t", &[]);
        view.skin = Skin::from_ir(&mesh, &sk, &[seq]).map(std::sync::Arc::new);
        let mut scene = crate::scene::Scene::default();
        scene.set_single(view.clone());

        let mut player = AnimPlayer::default();
        player.tick(0.0, &mut scene);
        player.play(0);
        assert!(player.tick(0.5, &mut scene));
        let z = scene.models()[0].pose.as_ref().unwrap().positions[0][2];
        assert!((z - 15.0).abs() < 1e-3, "{z}");
        // Looping wraps time.
        player.tick(0.75, &mut scene);
        assert!((player.time - 0.25).abs() < 1e-4);

        scene.set_single(view);
        assert!(!player.tick(0.1, &mut scene));
        assert!(player.current.is_none());
    }

    #[test]
    fn unskinned_meshes_have_no_skin() {
        let (mut mesh, sk) = rig();
        mesh.vertices[0].influences.clear();
        assert!(Skin::from_ir(&mesh, &sk, &[]).is_none());
    }

    #[test]
    fn gltf_skin_poses_without_nan() {
        let parents = vec![None, Some(0)];
        let bind_local = vec![
            (Vec3::ZERO, Quat::IDENTITY, Vec3::ONE),
            (Vec3::new(0.0, 0.1, 0.0), Quat::IDENTITY, Vec3::ONE),
        ];
        let ibms = vec![
            Mat4::IDENTITY,
            Mat4::from_translation(Vec3::new(0.0, -0.1, 0.0)),
        ];
        let anim = ViewAnimation::from_raw_tracks(
            "Turn".into(),
            vec![
                None,
                Some(RawTrack {
                    rot_times: vec![0.0, 1.0],
                    rotations: vec![
                        Quat::IDENTITY,
                        Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
                    ],
                    rot_step: false,
                    trans_times: vec![0.0, 2.0],
                    translations: vec![Vec3::new(0.0, 0.1, 0.0), Vec3::new(0.0, 0.2, 0.0)],
                    trans_step: false,
                }),
            ],
        );
        let skin = Skin::from_gltf(parents, bind_local, ibms, vec![vec![(1, 1.0)]], vec![anim])
            .expect("gltf skin");
        let pose_half = skin.pose(
            &skin.animations[0],
            0.5,
            &[[5.0, 0.0, 10.0]],
            &[[1.0, 0.0, 0.0]],
        );
        assert!(pose_half.positions[0].iter().all(|v| v.is_finite()));
        let pose = skin.pose(
            &skin.animations[0],
            1.0,
            &[[5.0, 0.0, 10.0]],
            &[[1.0, 0.0, 0.0]],
        );
        assert!(pose.positions[0].iter().all(|v| v.is_finite()));
        // 90° around Y maps [0.05, 0, 0] -> [0, 0, -0.05] in glTF -> [0, -0.05*100, ...] + Z up shift.
        assert!(
            (pose.positions[0][1] - (-5.0)).abs() < 1e-2,
            "{:?}",
            pose.positions[0]
        );
        assert!(
            (pose.positions[0][2] - 15.0).abs() < 1e-2,
            "{:?}",
            pose.positions[0]
        );

        // Cyclic parent links must terminate without hanging and produce finite poses.
        let cyclic = Skin::from_gltf(
            vec![Some(1), Some(0)],
            vec![
                (Vec3::ZERO, Quat::IDENTITY, Vec3::ONE),
                (Vec3::ZERO, Quat::IDENTITY, Vec3::ONE),
            ],
            vec![Mat4::IDENTITY; 2],
            vec![vec![(0, 1.0)]],
            vec![ViewAnimation::from_raw_tracks(
                "Step".into(),
                vec![
                    Some(RawTrack {
                        rot_times: vec![0.0, 1.0],
                        rotations: vec![Quat::IDENTITY, Quat::from_rotation_z(1.0)],
                        rot_step: true,
                        trans_times: Vec::new(),
                        translations: Vec::new(),
                        trans_step: true,
                    }),
                    None,
                ],
            )],
        )
        .expect("cyclic skin");
        let step_pose = cyclic.pose(
            &cyclic.animations[0],
            0.5,
            &[[1.0, 0.0, 0.0]],
            &[[0.0, 0.0, 1.0]],
        );
        assert!((step_pose.positions[0][0] - 1.0).abs() < 1e-3);
    }
}
