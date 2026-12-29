//! Pure-Rust 3D linear algebra, fixed perspective camera (`FOV 22°`, `elevation 24.5°`),
//! color helpers, and MSAA sample selection for `Egl3dRenderer`.

#![forbid(unsafe_code)]

use kurocat_core::Rgba;

/// Official KuroCat 3D camera vertical field of view in degrees.
pub const CAMERA_FOV_Y_DEG: f32 = 22.0;

/// Official KuroCat 3D camera elevation angle in degrees.
pub const CAMERA_ELEVATION_DEG: f32 = 24.5;

/// Fixed world-space look-at anchor framing the `1.98`-unit pear-shaped cat and front desk.
pub const CAMERA_TARGET: [f32; 3] = [0.0, 0.86, 0.32];

/// Fixed camera orbit distance matching `315 x 330` Analytic Hit-Mask framing at `FOV 22°`.
pub const CAMERA_DISTANCE: f32 = 11.2;

/// Return the ordered MSAA sample candidates (`4x -> 2x -> 1x`) supported by `driver_max_samples`.
pub fn msaa_sample_candidates(driver_max_samples: i32) -> Vec<i32> {
    let cap = driver_max_samples.max(1);
    let mut out = Vec::with_capacity(3);
    for candidate in [4, 2, 1] {
        if candidate <= cap {
            out.push(candidate);
        }
    }
    if out.is_empty() {
        out.push(1);
    }
    out
}

/// Convert an `[r, g, b, a]` `u8` color tuple into normalized `[0.0..=1.0; 3]` RGB floats.
#[inline]
pub fn rgba_to_rgb_f32(c: Rgba) -> [f32; 3] {
    [
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
    ]
}

/// Convert a 24-bit `0xRRGGBB` hex literal into normalized `[0.0..=1.0; 3]` RGB floats.
#[inline]
pub const fn hex_rgb(hex: u32) -> [f32; 3] {
    [
        ((hex >> 16) & 0xFF) as f32 / 255.0,
        ((hex >> 8) & 0xFF) as f32 / 255.0,
        (hex & 0xFF) as f32 / 255.0,
    ]
}

/// Convert a single IEC 61966-2-1 sRGB channel (`0.0..=1.0`) into linear light (`0.0..=1.0`).
#[inline]
pub fn srgb_to_linear_f32(c: f32) -> f32 {
    if !c.is_finite() {
        return 0.0;
    }
    let v = c.clamp(0.0, 1.0);
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// Convert an sRGB `[r, g, b]` color (`0.0..=1.0`) into linear light (`0.0..=1.0`).
#[inline]
pub fn srgb_rgb_to_linear(rgb: [f32; 3]) -> [f32; 3] {
    [
        srgb_to_linear_f32(rgb[0]),
        srgb_to_linear_f32(rgb[1]),
        srgb_to_linear_f32(rgb[2]),
    ]
}

/// Determinant of the upper-left 3x3 basis of a column-major 4x4 matrix (`> 0.0` for non-inverted transforms).
#[inline]
pub fn mat4_upper3x3_determinant(m: [f32; 16]) -> f32 {
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];
    c0[0] * (c1[1] * c2[2] - c1[2] * c2[1]) - c1[0] * (c0[1] * c2[2] - c0[2] * c2[1])
        + c2[0] * (c0[1] * c1[2] - c0[2] * c1[1])
}

/// Hermite smoothstep interpolation (`0.0..=1.0`), matching GLSL `smoothstep(edge0, edge1, x)`.
#[inline]
pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = edge1 - edge0;
    if span.abs() <= 1e-7 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [
        lerp(a[0], b[0], t),
        lerp(a[1], b[1], t),
        lerp(a[2], b[2], t),
    ]
}

#[inline]
pub fn add3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[inline]
pub fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

#[inline]
pub fn scale3(v: [f32; 3], s: f32) -> [f32; 3] {
    [v[0] * s, v[1] * s, v[2] * s]
}

#[inline]
pub fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[inline]
pub fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
pub fn length3(v: [f32; 3]) -> f32 {
    dot3(v, v).sqrt()
}

#[inline]
pub fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len_sq = dot3(v, v);
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// Column-major 4x4 identity matrix.
#[inline]
pub const fn mat4_identity() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, // col 0
        0.0, 1.0, 0.0, 0.0, // col 1
        0.0, 0.0, 1.0, 0.0, // col 2
        0.0, 0.0, 0.0, 1.0, // col 3
    ]
}

/// Column-major 4x4 translation matrix.
#[inline]
pub const fn mat4_translation(t: [f32; 3]) -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, // col 0
        0.0, 1.0, 0.0, 0.0, // col 1
        0.0, 0.0, 1.0, 0.0, // col 2
        t[0], t[1], t[2], 1.0, // col 3
    ]
}

/// Column-major 3x3 Euler `YXZ` rotation matrix (`R = Ry(yaw) * Rx(pitch) * Rz(roll)`),
/// matching the exact head rotation formula in the GLES 3.00 ES fur vertex shader.
pub fn mat3_rotation_yxz(pitch: f32, yaw: f32, roll: f32) -> [f32; 9] {
    let (sx, cx) = pitch.sin_cos();
    let (sy, cy) = yaw.sin_cos();
    let (sz, cz) = roll.sin_cos();

    [
        // col 0
        cy * cz + sy * sx * sz,
        cx * sz,
        -sy * cz + cy * sx * sz,
        // col 1
        -cy * sz + sy * sx * cz,
        cx * cz,
        sy * sz + cy * sx * cz,
        // col 2
        sy * cx,
        -sx,
        cy * cx,
    ]
}

/// Transform a 3D vector by a column-major 3x3 matrix.
#[inline]
pub fn mat3_mul_vec3(m: [f32; 9], v: [f32; 3]) -> [f32; 3] {
    [
        m[0] * v[0] + m[3] * v[1] + m[6] * v[2],
        m[1] * v[0] + m[4] * v[1] + m[7] * v[2],
        m[2] * v[0] + m[5] * v[1] + m[8] * v[2],
    ]
}

/// Compose a column-major 4x4 model matrix from a column-major 3x3 rotation, translation, and scale.
#[inline]
pub fn mat4_from_rot3_trans_scale(
    rot3: [f32; 9],
    translate: [f32; 3],
    scale: [f32; 3],
) -> [f32; 16] {
    [
        rot3[0] * scale[0],
        rot3[1] * scale[0],
        rot3[2] * scale[0],
        0.0,
        rot3[3] * scale[1],
        rot3[4] * scale[1],
        rot3[5] * scale[1],
        0.0,
        rot3[6] * scale[2],
        rot3[7] * scale[2],
        rot3[8] * scale[2],
        0.0,
        translate[0],
        translate[1],
        translate[2],
        1.0,
    ]
}

/// Compose a column-major 4x4 `TRS` matrix using `YXZ` Euler rotation (`pitch`, `yaw`, `roll`).
#[inline]
pub fn mat4_trs_yxz(
    translate: [f32; 3],
    pitch: f32,
    yaw: f32,
    roll: f32,
    scale: [f32; 3],
) -> [f32; 16] {
    let rot3 = mat3_rotation_yxz(pitch, yaw, roll);
    mat4_from_rot3_trans_scale(rot3, translate, scale)
}

/// Compute the column-major 3x3 inverse-transpose normal matrix for `m`
/// so non-uniformly scaled parts (ears, plush paws) preserve perpendicular surface normals.
pub fn normal_mat3_from_mat4(m: [f32; 16]) -> [f32; 9] {
    let c0 = [m[0], m[1], m[2]];
    let c1 = [m[4], m[5], m[6]];
    let c2 = [m[8], m[9], m[10]];

    let cof0 = cross3(c1, c2);
    let cof1 = cross3(c2, c0);
    let cof2 = cross3(c0, c1);

    let det = dot3(c0, cof0);
    if det.abs() > 1e-10 {
        let inv_det = det.recip();
        [
            cof0[0] * inv_det,
            cof0[1] * inv_det,
            cof0[2] * inv_det,
            cof1[0] * inv_det,
            cof1[1] * inv_det,
            cof1[2] * inv_det,
            cof2[0] * inv_det,
            cof2[1] * inv_det,
            cof2[2] * inv_det,
        ]
    } else {
        [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
    }
}

/// Column-major 4x4 matrix multiplication (`a * b`).
pub fn mat4_mul(a: [f32; 16], b: [f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut sum = 0.0_f32;
            for k in 0..4 {
                sum += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = sum;
        }
    }
    out
}

/// Transform a 3D point (`w = 1`) by an affine column-major 4x4 matrix, returning `[x, y, z]`.
#[inline]
pub fn mat4_transform_point3(m: [f32; 16], p: [f32; 3]) -> [f32; 3] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
    ]
}

/// Transform a 3D point by a column-major 4x4 matrix, returning clip-space `[x, y, z, w]`.
#[inline]
pub fn mat4_mul_point(m: [f32; 16], p: [f32; 3]) -> [f32; 4] {
    [
        m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12],
        m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13],
        m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14],
        m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15],
    ]
}

/// OpenGL clip-space (`z in [-1, 1]`) right-handed perspective matrix (column-major).
pub fn mat4_perspective(fov_y_rad: f32, aspect: f32, near: f32, far: f32) -> [f32; 16] {
    let safe_aspect = if aspect.is_finite() && aspect > 0.05 {
        aspect
    } else {
        315.0 / 330.0
    };
    let f = (0.5 * fov_y_rad).tan().recip();
    let nf = (near - far).recip();
    [
        f / safe_aspect,
        0.0,
        0.0,
        0.0,
        0.0,
        f,
        0.0,
        0.0,
        0.0,
        0.0,
        (far + near) * nf,
        -1.0,
        0.0,
        0.0,
        (2.0 * far * near) * nf,
        0.0,
    ]
}

/// Right-handed `look_at` view matrix (column-major).
pub fn mat4_look_at(eye: [f32; 3], target: [f32; 3], up: [f32; 3]) -> [f32; 16] {
    let f = normalize3(sub3(target, eye));
    let s = normalize3(cross3(f, up));
    let u = cross3(s, f);
    [
        s[0],
        u[0],
        -f[0],
        0.0,
        s[1],
        u[1],
        -f[1],
        0.0,
        s[2],
        u[2],
        -f[2],
        0.0,
        -dot3(s, eye),
        -dot3(u, eye),
        dot3(f, eye),
        1.0,
    ]
}

/// Build the official fixed `FOV 22° / elevation 24.5°` `(view, proj, view_proj)` matrices.
pub fn build_camera_view_proj(aspect: f32) -> ([f32; 16], [f32; 16], [f32; 16]) {
    let elev = CAMERA_ELEVATION_DEG.to_radians();
    let eye = [
        CAMERA_TARGET[0],
        CAMERA_TARGET[1] + CAMERA_DISTANCE * elev.sin(),
        CAMERA_TARGET[2] + CAMERA_DISTANCE * elev.cos(),
    ];
    let view = mat4_look_at(eye, CAMERA_TARGET, [0.0, 1.0, 0.0]);
    let proj = mat4_perspective(CAMERA_FOV_Y_DEG.to_radians(), aspect, 1.0, 32.0);
    let vp = mat4_mul(proj, view);
    (view, proj, vp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn msaa_candidates_degrade_4_to_2_to_1_respecting_driver_limit() {
        assert_eq!(msaa_sample_candidates(8), vec![4, 2, 1]);
        assert_eq!(msaa_sample_candidates(4), vec![4, 2, 1]);
        assert_eq!(msaa_sample_candidates(2), vec![2, 1]);
        assert_eq!(msaa_sample_candidates(1), vec![1]);
        assert_eq!(msaa_sample_candidates(0), vec![1]);
    }

    #[test]
    fn normal_matrix_preserves_perpendicularity_under_non_uniform_scale() {
        let model = mat4_trs_yxz([0.3, 1.2, -0.4], 0.25, -0.35, 0.18, [0.22, 0.11, 0.19]);
        let n_mat = normal_mat3_from_mat4(model);

        // Tangent along local X and normal along local Y remain orthogonal after transform
        let t_world = [model[0], model[1], model[2]];
        let n_world = normalize3(mat3_mul_vec3(n_mat, [0.0, 1.0, 0.0]));
        assert!(dot3(t_world, n_world).abs() < 1e-5);
        assert!((length3(n_world) - 1.0).abs() < 1e-5);
    }
}
