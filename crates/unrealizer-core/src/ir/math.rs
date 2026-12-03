//! Minimal 4x4 matrix math for skeleton bind-pose and export transforms.
//!
//! Matrices are stored **column-major** (the convention used by glTF/OpenGL),
//! i.e. element `m[c * 4 + r]` is the value at row `r`, column `c`.

/// 4x4 identity matrix (column-major).
pub const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, //
    0.0, 1.0, 0.0, 0.0, //
    0.0, 0.0, 1.0, 0.0, //
    0.0, 0.0, 0.0, 1.0,
];

/// Build a rotation matrix from a quaternion `(x, y, z, w)`, column-major.
pub fn quat_to_matrix(q: [f32; 4]) -> [f32; 16] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let (xx, yy, zz) = (x * x, y * y, z * z);
    let (xy, xz, yz) = (x * y, x * z, y * z);
    let (xw, yw, zw) = (x * w, y * w, z * w);

    // Row-major rotation entries R[row][col]:
    //   [ 1-2(yy+zz)   2(xy-zw)    2(xz+yw)  ]
    //   [ 2(xy+zw)     1-2(xx+zz)  2(yz-xw)  ]
    //   [ 2(xz-yw)     2(yz+xw)    1-2(xx+yy) ]
    let r00 = 1.0 - 2.0 * (yy + zz);
    let r01 = 2.0 * (xy - zw);
    let r02 = 2.0 * (xz + yw);
    let r10 = 2.0 * (xy + zw);
    let r11 = 1.0 - 2.0 * (xx + zz);
    let r12 = 2.0 * (yz - xw);
    let r20 = 2.0 * (xz - yw);
    let r21 = 2.0 * (yz + xw);
    let r22 = 1.0 - 2.0 * (xx + yy);

    [
        r00, r10, r20, 0.0, // column 0
        r01, r11, r21, 0.0, // column 1
        r02, r12, r22, 0.0, // column 2
        0.0, 0.0, 0.0, 1.0, // column 3
    ]
}

/// Unreal rotation units: 65536 per full turn.
const ROTATOR_TO_RADIANS: f32 = std::f32::consts::PI * 2.0 / 65536.0;

/// The three Unreal-space axes of an `FRotator(pitch, yaw, roll)` as rows
/// (UE `FRotationMatrix`): a local vector `v` maps to
/// `v.x * rows[0] + v.y * rows[1] + v.z * rows[2]`. Yaw turns X toward +Y,
/// pitch turns X toward +Z.
pub fn rotator_axes(pitch: i32, yaw: i32, roll: i32) -> [[f32; 3]; 3] {
    let (sp, cp) = (pitch as f32 * ROTATOR_TO_RADIANS).sin_cos();
    let (sy, cy) = (yaw as f32 * ROTATOR_TO_RADIANS).sin_cos();
    let (sr, cr) = (roll as f32 * ROTATOR_TO_RADIANS).sin_cos();
    [
        [cp * cy, cp * sy, sp],
        [sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, -sr * cp],
        [-(cr * sp * cy + sr * sy), cy * sr - cr * sp * sy, cr * cp],
    ]
}

/// Convert UnrealEd light `LightHue` / `LightSaturation` (0..=255; saturation
/// 255 = pure white) to RGB `[r, g, b]` in `[0.0, 1.0]`.
pub fn ue_light_hsv_to_rgb(hue: u8, saturation: u8) -> [f32; 3] {
    let h = hue as f32 / 255.0 * 6.0;
    let x = 1.0 - ((h % 2.0) - 1.0).abs();
    let (r, g, b) = match h as u32 {
        0 => (1.0, x, 0.0),
        1 => (x, 1.0, 0.0),
        2 => (0.0, 1.0, x),
        3 => (0.0, x, 1.0),
        4 => (x, 0.0, 1.0),
        _ => (1.0, 0.0, x),
    };
    let white = saturation as f32 / 255.0;
    [r, g, b].map(|c: f32| c + (1.0 - c) * white)
}

/// Rotate an Unreal-space vector by `rotator_axes` rows.
pub fn rotate_by_axes(axes: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        *o = v[0] * axes[0][k] + v[1] * axes[1][k] + v[2] * axes[2][k];
    }
    out
}

/// Compose a TRS transform `T * R * S` (column-major).
pub fn compose(translation: [f32; 3], rotation: [f32; 4], scale: [f32; 3]) -> [f32; 16] {
    let r = quat_to_matrix(rotation);
    [
        r[0] * scale[0],
        r[1] * scale[0],
        r[2] * scale[0],
        0.0,
        r[4] * scale[1],
        r[5] * scale[1],
        r[6] * scale[1],
        0.0,
        r[8] * scale[2],
        r[9] * scale[2],
        r[10] * scale[2],
        0.0,
        translation[0],
        translation[1],
        translation[2],
        1.0,
    ]
}

/// Multiply two column-major 4x4 matrices: `a * b`.
pub fn mat4_mul(a: [f32; 16], b: [f32; 16]) -> [f32; 16] {
    let mut m = [0.0; 16];
    for c in 0..4 {
        for r in 0..4 {
            let mut acc = 0.0;
            for k in 0..4 {
                acc += a[k * 4 + r] * b[c * 4 + k];
            }
            m[c * 4 + r] = acc;
        }
    }
    m
}

/// Invert a column-major 4x4 matrix using Gauss-Jordan elimination with partial
/// pivoting. Returns the identity matrix for singular input (callers never feed
/// singular bind matrices in practice).
pub fn mat4_inverse(m: [f32; 16]) -> [f32; 16] {
    let mut a = m;
    let mut inv = IDENTITY;

    for i in 0..4 {
        // Pivot: largest magnitude in column `i`, rows `i..4`.
        let mut pivot = i;
        let mut best = a[i * 4 + i].abs();
        for r in (i + 1)..4 {
            let v = a[i * 4 + r].abs();
            if v > best {
                best = v;
                pivot = r;
            }
        }
        if best <= f32::EPSILON {
            return IDENTITY;
        }
        if pivot != i {
            for c in 0..4 {
                a.swap(c * 4 + pivot, c * 4 + i);
                inv.swap(c * 4 + pivot, c * 4 + i);
            }
        }

        let d = a[i * 4 + i];
        for c in 0..4 {
            a[c * 4 + i] /= d;
            inv[c * 4 + i] /= d;
        }
        for r in 0..4 {
            if r == i {
                continue;
            }
            let f = a[i * 4 + r];
            for c in 0..4 {
                a[c * 4 + r] -= f * a[c * 4 + i];
                inv[c * 4 + r] -= f * inv[c * 4 + i];
            }
        }
    }
    inv
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_quat_is_identity() {
        let m = quat_to_matrix([0.0, 0.0, 0.0, 1.0]);
        assert_eq!(m, IDENTITY);
    }

    #[test]
    fn compose_then_invert_roundtrips() {
        let m = compose([1.0, 2.0, 3.0], [0.0, 0.0, 0.0, 1.0], [1.0, 1.0, 1.0]);
        let inv = mat4_inverse(m);
        let prod = mat4_mul(m, inv);
        for c in 0..4 {
            for r in 0..4 {
                let expect = if c == r { 1.0 } else { 0.0 };
                assert!(
                    (prod[c * 4 + r] - expect).abs() < 1e-5,
                    "identity check failed at ({r},{c}): {}",
                    prod[c * 4 + r]
                );
            }
        }
    }

    #[test]
    fn rotation_inverse_is_transpose() {
        let mut q: [f32; 4] = [0.5, -0.5, 0.25, 0.5];
        let mag = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
        for c in q.iter_mut() {
            *c /= mag;
        }
        let rot = quat_to_matrix(q);
        let inv = mat4_inverse(rot);
        // For a pure rotation the inverse equals the transpose.
        for c in 0..4 {
            for row in 0..4 {
                let transpose = rot[row * 4 + c];
                assert!(
                    (inv[c * 4 + row] - transpose).abs() < 1e-6,
                    "({row},{c}): {} != {}",
                    inv[c * 4 + row],
                    transpose
                );
            }
        }
    }

    #[test]
    fn rotator_axes_follow_unreal_conventions() {
        let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5);
        // Yaw 90 degrees turns +X toward +Y.
        let yaw = rotator_axes(0, 16384, 0);
        assert!(close(
            rotate_by_axes(&yaw, [1.0, 0.0, 0.0]),
            [0.0, 1.0, 0.0]
        ));
        // Pitch 90 degrees turns +X toward +Z.
        let pitch = rotator_axes(16384, 0, 0);
        assert!(close(
            rotate_by_axes(&pitch, [1.0, 0.0, 0.0]),
            [0.0, 0.0, 1.0]
        ));
        // The identity rotator leaves vectors alone.
        let none = rotator_axes(0, 0, 0);
        assert!(close(
            rotate_by_axes(&none, [1.0, 2.0, 3.0]),
            [1.0, 2.0, 3.0]
        ));
    }
}
