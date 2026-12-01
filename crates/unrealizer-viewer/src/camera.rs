//! Orbit camera with Unreal editor conventions: Z-up, centimetres,
//! left-handed world (X forward, Y right).

use glam::{Mat4, Vec3};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrbitCamera {
    pub target: Vec3,
    /// Radians around Z, 0 = looking down +X.
    pub yaw: f32,
    /// Radians above the XY plane.
    pub pitch: f32,
    pub distance: f32,
    pub fov_y: f32,
}

impl Default for OrbitCamera {
    fn default() -> Self {
        OrbitCamera {
            target: Vec3::new(0.0, 0.0, 50.0),
            yaw: std::f32::consts::PI * 0.75,
            pitch: 0.25,
            distance: 300.0,
            fov_y: 60f32.to_radians(),
        }
    }
}

/// Unreal space is left-handed; mirror Y so the right-handed renderer shows
/// assets the way the Unreal editor does instead of flipped.
pub fn unreal_to_render() -> Mat4 {
    Mat4::from_scale(Vec3::new(1.0, -1.0, 1.0))
}

impl OrbitCamera {
    pub fn eye(&self) -> Vec3 {
        let dir = Vec3::new(
            self.pitch.cos() * self.yaw.cos(),
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
        );
        self.target + dir * self.distance
    }

    /// View-projection in render space (Unreal space mirrored on Y).
    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        let m = unreal_to_render();
        let eye = m.transform_point3(self.eye());
        let target = m.transform_point3(self.target);
        let near = (self.distance * 0.005).max(0.5);
        let far = self.distance * 50.0 + 10_000.0;
        let proj = Mat4::perspective_rh(self.fov_y, aspect.max(0.01), near, far);
        proj * Mat4::look_at_rh(eye, target, Vec3::Z) * m
    }

    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.55, 1.55);
    }

    /// Pan in the view plane; `dx`/`dy` are screen pixels.
    pub fn pan(&mut self, dx: f32, dy: f32, viewport_height: f32) {
        let forward = (self.target - self.eye()).normalize_or_zero();
        // Left-handed world: right = up × forward.
        let right = Vec3::Z.cross(forward).normalize_or(Vec3::Y);
        let up = forward.cross(right).normalize_or(Vec3::Z);
        let scale = 2.0 * self.distance * (self.fov_y * 0.5).tan() / viewport_height.max(1.0);
        self.target += (-right * dx + up * dy) * scale;
    }

    /// Fly the camera (UE "RMB + WASD"): `forward`, `right`, `up` in
    /// -1..=1, `dt` seconds. Speed scales with the orbit distance.
    pub fn fly(&mut self, forward: f32, right: f32, up: f32, dt: f32) {
        let f = (self.target - self.eye()).normalize_or_zero();
        let r = Vec3::Z.cross(f).normalize_or(Vec3::Y);
        let speed = (self.distance * 1.5).max(100.0);
        self.target += (f * forward + r * right + Vec3::Z * up) * speed * dt;
    }

    pub fn zoom(&mut self, scroll: f32) {
        self.distance = (self.distance * (-scroll * 0.0015).exp()).clamp(1.0, 1_000_000.0);
    }

    /// Frame a bounding box (UE "F" key).
    pub fn frame(&mut self, lo: Vec3, hi: Vec3) {
        let radius = ((hi - lo).length() * 0.5).max(1.0);
        self.target = (lo + hi) * 0.5;
        self.distance = radius / (self.fov_y * 0.5).sin() * 1.1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing_centres_the_box() {
        let mut cam = OrbitCamera::default();
        cam.frame(Vec3::new(-50.0, -50.0, 0.0), Vec3::new(50.0, 50.0, 180.0));
        assert_eq!(cam.target, Vec3::new(0.0, 0.0, 90.0));
        let clip = cam.view_proj(1.0).project_point3(cam.target);
        assert!(clip.x.abs() < 1e-4 && clip.y.abs() < 1e-4);
    }

    #[test]
    fn flying_forward_moves_toward_the_view_direction() {
        let mut cam = OrbitCamera {
            target: Vec3::ZERO,
            yaw: std::f32::consts::PI,
            pitch: 0.0,
            distance: 100.0,
            ..OrbitCamera::default()
        };
        cam.fly(1.0, 0.0, 0.0, 0.1);
        assert!(cam.target.x > 0.0 && cam.target.y.abs() < 1e-3);
        cam.fly(0.0, 1.0, 0.0, 0.1);
        assert!(
            cam.target.y > 0.0,
            "D strafes toward +Y when looking down +X"
        );
    }

    #[test]
    fn plus_y_appears_to_the_right_when_looking_down_x() {
        // Unreal: camera behind the origin looking down +X sees +Y on the right.
        let cam = OrbitCamera {
            target: Vec3::ZERO,
            yaw: std::f32::consts::PI,
            pitch: 0.0,
            distance: 100.0,
            ..OrbitCamera::default()
        };
        let p = cam.view_proj(1.0).project_point3(Vec3::new(0.0, 10.0, 0.0));
        assert!(p.x > 0.0, "expected +Y on screen right, got {p:?}");
    }
}
