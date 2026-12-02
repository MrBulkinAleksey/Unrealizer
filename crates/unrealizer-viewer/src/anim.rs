//! Skeletal animation playback: sample IR keyframe tracks and CPU-skin the
//! mesh. Legacy (UE1-3) quaternions follow the same convention as the bind
//! pose: every bone except the root stores its rotation inverted (see
//! `scene::legacy_bind_positions` and `export::gltf`).

use eframe::egui;
use glam::{Mat4, Quat, Vec3};
use unrealizer_core::ir::{IrAnimSequence, IrSkeletalMesh, IrSkeleton};

#[derive(Debug, Clone, PartialEq)]
struct Track {
    times: Vec<f32>,
    rotations: Vec<Quat>,
    translations: Vec<Vec3>,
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

    fn globals(&self, locals: &[(Vec3, Quat, Vec3)]) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(locals.len());
        for (i, (t, r, s)) in locals.iter().enumerate() {
            let local = Mat4::from_scale_rotation_translation(*s, *r, *t);
            let parent = self.parents[i].map_or(Mat4::IDENTITY, |p| out[p]);
            out.push(parent * local);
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
        let globals = self.globals(&locals);
        let skinning: Vec<Mat4> = globals
            .iter()
            .zip(&self.inverse_bind)
            .map(|(g, ib)| *g * *ib)
            .collect();

        let mut out_p = Vec::with_capacity(positions.len());
        let mut out_n = Vec::with_capacity(positions.len());
        for (i, p) in positions.iter().enumerate() {
            let p = Vec3::from(*p);
            let n = Vec3::from(normals.get(i).copied().unwrap_or([0.0, 0.0, 1.0]));
            let infl = self.influences.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let total: f32 = infl.iter().map(|(_, w)| w).sum();
            if infl.is_empty() || total <= 0.0 {
                out_p.push(p.to_array());
                out_n.push(n.to_array());
                continue;
            }
            let mut sp = Vec3::ZERO;
            let mut sn = Vec3::ZERO;
            for &(bone, w) in infl {
                let m = skinning[bone];
                sp += m.transform_point3(p) * (w / total);
                sn += m.transform_vector3(n) * (w / total);
            }
            out_p.push(sp.to_array());
            out_n.push(sn.normalize_or(Vec3::Z).to_array());
        }
        Pose {
            positions: out_p,
            normals: out_n,
            bones: globals.iter().map(|m| m.w_axis.truncate()).collect(),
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
                times: t.times.clone(),
                rotations: t
                    .rotations
                    .iter()
                    .map(|q| legacy_quat(*q, t.bone))
                    .collect(),
                translations: t.translations.iter().map(|p| Vec3::from(*p)).collect(),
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
}

impl Track {
    /// Linear (slerp for rotation) sample at `time`, clamped to the keys.
    fn sample(&self, time: f32) -> (Option<Vec3>, Option<Quat>) {
        let (a, b, f) = match self.times.iter().position(|&k| k > time) {
            Some(0) => (0, 0, 0.0),
            Some(next) => {
                let prev = next - 1;
                let span = self.times[next] - self.times[prev];
                let f = if span > 0.0 {
                    (time - self.times[prev]) / span
                } else {
                    0.0
                };
                (prev, next, f.clamp(0.0, 1.0))
            }
            None => (self.times.len() - 1, self.times.len() - 1, 0.0),
        };
        let pick = |len: usize, i: usize| i.min(len.saturating_sub(1));
        let t = (!self.translations.is_empty()).then(|| {
            let n = self.translations.len();
            self.translations[pick(n, a)].lerp(self.translations[pick(n, b)], f)
        });
        let r = (!self.rotations.is_empty()).then(|| {
            let n = self.rotations.len();
            self.rotations[pick(n, a)].slerp(self.rotations[pick(n, b)], f)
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
}
