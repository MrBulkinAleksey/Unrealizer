//! Small vector helpers and a rigid point-set fit for the weapon mixer.

pub type V3 = [f32; 3];
/// Row-major 3x3.
pub type M3 = [[f32; 3]; 3];

pub const M3_IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn scale(a: V3, s: f32) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
pub fn normalize(a: V3) -> Option<V3> {
    let l = len(a);
    (l > 1e-9).then(|| scale(a, 1.0 / l))
}
pub fn mul(m: &M3, v: V3) -> V3 {
    [dot(m[0], v), dot(m[1], v), dot(m[2], v)]
}

/// The rotation taking basis `from` (three orthonormal axes) onto `to`:
/// `R * from[i] = to[i]`.
pub fn basis_change(from: &[V3; 3], to: &[V3; 3]) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| to[k][i] * from[k][j]).sum();
        }
    }
    r
}

/// Rotation matrix -> quaternion `(x, y, z, w)`.
pub fn quat_from_m3(m: &M3) -> [f32; 4] {
    let trace = m[0][0] + m[1][1] + m[2][2];
    let q = if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [
            (m[2][1] - m[1][2]) / s,
            (m[0][2] - m[2][0]) / s,
            (m[1][0] - m[0][1]) / s,
            0.25 * s,
        ]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [
            0.25 * s,
            (m[0][1] + m[1][0]) / s,
            (m[0][2] + m[2][0]) / s,
            (m[2][1] - m[1][2]) / s,
        ]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [
            (m[0][1] + m[1][0]) / s,
            0.25 * s,
            (m[1][2] + m[2][1]) / s,
            (m[0][2] - m[2][0]) / s,
        ]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [
            (m[0][2] + m[2][0]) / s,
            (m[1][2] + m[2][1]) / s,
            0.25 * s,
            (m[1][0] - m[0][1]) / s,
        ]
    };
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    [q[0] / n, q[1] / n, q[2] / n, q[3] / n]
}

/// Quaternion `(x, y, z, w)` -> row-major rotation matrix.
pub fn m3_from_quat(q: [f32; 4]) -> M3 {
    let [x, y, z, w] = q;
    [
        [
            1.0 - 2.0 * (y * y + z * z),
            2.0 * (x * y - z * w),
            2.0 * (x * z + y * w),
        ],
        [
            2.0 * (x * y + z * w),
            1.0 - 2.0 * (x * x + z * z),
            2.0 * (y * z - x * w),
        ],
        [
            2.0 * (x * z - y * w),
            2.0 * (y * z + x * w),
            1.0 - 2.0 * (x * x + y * y),
        ],
    ]
}

pub fn transpose(m: &M3) -> M3 {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

pub fn m3_mul(a: &M3, b: &M3) -> M3 {
    let mut r = [[0.0; 3]; 3];
    for (i, row) in r.iter_mut().enumerate() {
        for (j, cell) in row.iter_mut().enumerate() {
            *cell = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    r
}

/// A rigid motion `x -> rot * (x - from) + to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rigid {
    pub rot: M3,
    pub from: V3,
    pub to: V3,
}

impl Rigid {
    pub fn apply(&self, p: V3) -> V3 {
        add(mul(&self.rot, sub(p, self.from)), self.to)
    }
}

fn centroid(points: &[V3]) -> V3 {
    let n = points.len().max(1) as f32;
    scale(points.iter().fold([0.0; 3], |a, &p| add(a, p)), 1.0 / n)
}

/// The rigid motion that best maps `src[i]` onto `dst[i]` (least squares,
/// Horn's quaternion method). Fewer than three points give a translation.
pub fn rigid_fit(src: &[V3], dst: &[V3]) -> Rigid {
    let (cs, cd) = (centroid(src), centroid(dst));
    if src.len() < 3 || src.len() != dst.len() {
        return Rigid {
            rot: M3_IDENTITY,
            from: cs,
            to: cd,
        };
    }
    // Cross-covariance S[a][b] = sum (src - cs)[a] * (dst - cd)[b].
    let mut s = [[0.0f64; 3]; 3];
    for (p, q) in src.iter().zip(dst) {
        let (p, q) = (sub(*p, cs), sub(*q, cd));
        for a in 0..3 {
            for b in 0..3 {
                s[a][b] += p[a] as f64 * q[b] as f64;
            }
        }
    }
    let (sxx, sxy, sxz) = (s[0][0], s[0][1], s[0][2]);
    let (syx, syy, syz) = (s[1][0], s[1][1], s[1][2]);
    let (szx, szy, szz) = (s[2][0], s[2][1], s[2][2]);
    // Horn's N; its top eigenvector is the rotation quaternion (w, x, y, z).
    let n = [
        [sxx + syy + szz, syz - szy, szx - sxz, sxy - syx],
        [syz - szy, sxx - syy - szz, sxy + syx, szx + sxz],
        [szx - sxz, sxy + syx, -sxx + syy - szz, syz + szy],
        [sxy - syx, szx + sxz, syz + szy, -sxx - syy + szz],
    ];
    let (values, vectors) = jacobi4(n);
    let best = (0..4)
        .max_by(|&i, &j| values[i].total_cmp(&values[j]))
        .unwrap_or(0);
    let v = [
        vectors[1][best],
        vectors[2][best],
        vectors[3][best],
        vectors[0][best],
    ];
    let norm = v.iter().map(|x| x * x).sum::<f64>().sqrt().max(1e-12);
    let q = v.map(|x| (x / norm) as f32);
    Rigid {
        rot: m3_from_quat(q),
        from: cs,
        to: cd,
    }
}

/// Eigen-decomposition of a symmetric 4x4 matrix (cyclic Jacobi). Returns
/// the eigenvalues and the eigenvectors as columns.
fn jacobi4(mut a: [[f64; 4]; 4]) -> ([f64; 4], [[f64; 4]; 4]) {
    let mut v = [[0.0f64; 4]; 4];
    for (i, row) in v.iter_mut().enumerate() {
        row[i] = 1.0;
    }
    for _ in 0..64 {
        let off: f64 = (0..4)
            .flat_map(|i| (0..4).map(move |j| (i, j)))
            .filter(|(i, j)| i != j)
            .map(|(i, j)| a[i][j] * a[i][j])
            .sum();
        if off < 1e-18 {
            break;
        }
        for p in 0..4 {
            for q in p + 1..4 {
                if a[p][q].abs() < 1e-30 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = theta.signum() / (theta.abs() + (theta * theta + 1.0).sqrt());
                let t = if theta == 0.0 { 1.0 } else { t };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for row in a.iter_mut() {
                    let (akp, akq) = (row[p], row[q]);
                    row[p] = c * akp - s * akq;
                    row[q] = s * akp + c * akq;
                }
                let (row_p, row_q) = (a[p], a[q]);
                for k in 0..4 {
                    a[p][k] = c * row_p[k] - s * row_q[k];
                    a[q][k] = s * row_p[k] + c * row_q[k];
                }
                for row in v.iter_mut() {
                    let (vkp, vkq) = (row[p], row[q]);
                    row[p] = c * vkp - s * vkq;
                    row[q] = s * vkp + c * vkq;
                }
            }
        }
    }
    ([a[0][0], a[1][1], a[2][2], a[3][3]], v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rigid_fit_recovers_a_rotation_and_translation() {
        let q = {
            let (s, c) = (0.6f32.sin(), 0.6f32.cos());
            let axis = normalize([1.0, 2.0, 0.5]).unwrap();
            [axis[0] * s, axis[1] * s, axis[2] * s, c]
        };
        let r = m3_from_quat(q);
        let src: Vec<V3> = [
            [0.0, 0.0, 0.0],
            [3.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 1.0, 1.0],
        ]
        .to_vec();
        let dst: Vec<V3> = src
            .iter()
            .map(|&p| add(mul(&r, p), [5.0, -2.0, 1.0]))
            .collect();
        let fit = rigid_fit(&src, &dst);
        for (p, q) in src.iter().zip(&dst) {
            assert!(len(sub(fit.apply(*p), *q)) < 1e-3);
        }
        // A point off the fitted set follows the same motion.
        let extra = [7.0, -1.0, 2.0];
        let want = add(mul(&r, extra), [5.0, -2.0, 1.0]);
        assert!(len(sub(fit.apply(extra), want)) < 1e-3);
    }

    #[test]
    fn basis_change_maps_axes() {
        let from = [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, -1.0, 0.0]];
        let to = [[0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]];
        let r = basis_change(&from, &to);
        for i in 0..3 {
            assert!(len(sub(mul(&r, from[i]), to[i])) < 1e-6);
        }
        let q = quat_from_m3(&r);
        let back = m3_from_quat(q);
        for i in 0..3 {
            assert!(len(sub(mul(&back, from[i]), to[i])) < 1e-5);
        }
    }
}
