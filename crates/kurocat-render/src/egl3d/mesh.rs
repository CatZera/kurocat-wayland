//! Pure-Rust 3D camera projection (`FOV 22°`, `elevation 24.5°`), procedural placeholder
//! cat silhouette mesh, and MSAA sample selection helpers for `Egl3dRenderer`.

#![forbid(unsafe_code)]

use core::f32::consts::{PI, TAU};

use kurocat_core::{breed_palette, BreedPalette, CompanionProp, Rgba};

use crate::cat_draw::scene_effective_opacity;
use crate::renderer::RenderScene;

/// Official KuroCat 3D camera vertical field of view in degrees.
pub const CAMERA_FOV_Y_DEG: f32 = 22.0;

/// Official KuroCat 3D camera elevation angle in degrees.
pub const CAMERA_ELEVATION_DEG: f32 = 24.5;

/// Number of `f32` scalars per packed vertex (`pos.xyz`, `normal.xyz`, `part_tag`).
pub const VERTEX_FLOATS: usize = 7;

/// Interleaved static placeholder mesh (`[x, y, z, nx, ny, nz, part_tag]`) + triangle indices.
#[derive(Debug, Clone)]
pub struct PlaceholderCatMesh {
    pub vertices: Vec<f32>,
    pub indices: Vec<u16>,
    /// Index count for the cat body + head + ears + paws alone (excluding desk slab).
    pub cat_only_index_count: i32,
    /// Total index count including the slim desk slab.
    pub with_desk_index_count: i32,
}

/// Extracted per-frame shader uniforms for the 3D placeholder silhouette.
#[derive(Debug, Clone, Copy)]
pub struct PlaceholderSceneUniforms {
    pub mvp: [f32; 16],
    pub model_rot: [f32; 9],
    pub primary_rgb: [f32; 3],
    pub secondary_rgb: [f32; 3],
    pub desk_rgb: [f32; 3],
    pub opacity: f32,
    pub show_desk: bool,
}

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

#[inline]
fn rgba_to_linear_f32(c: Rgba) -> [f32; 3] {
    [
        f32::from(c[0]) / 255.0,
        f32::from(c[1]) / 255.0,
        f32::from(c[2]) / 255.0,
    ]
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq > 1e-12 {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 1.0, 0.0]
    }
}

#[inline]
fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

#[inline]
fn dot3(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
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

/// Transform a 3D point by a column-major 4x4 matrix, returning clip-space `[x, y, z, w]`.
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
    let f = normalize3([target[0] - eye[0], target[1] - eye[1], target[2] - eye[2]]);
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

fn mat4_model_trs(
    translate: [f32; 3],
    yaw: f32,
    roll: f32,
    scale: [f32; 3],
) -> ([f32; 16], [f32; 9]) {
    let (sy, cy) = yaw.sin_cos();
    let (sr, cr) = roll.sin_cos();

    // R = Rz(roll) * Ry(yaw)
    let r00 = cr * cy;
    let r10 = sr * cy;
    let r20 = -sy;

    let r01 = -sr;
    let r11 = cr;
    let r21 = 0.0;

    let r02 = cr * sy;
    let r12 = sr * sy;
    let r22 = cy;

    let rot3 = [r00, r10, r20, r01, r11, r21, r02, r12, r22];
    let model = [
        r00 * scale[0],
        r10 * scale[0],
        r20 * scale[0],
        0.0,
        r01 * scale[1],
        r11 * scale[1],
        r21 * scale[1],
        0.0,
        r02 * scale[2],
        r12 * scale[2],
        r22 * scale[2],
        0.0,
        translate[0],
        translate[1],
        translate[2],
        1.0,
    ];
    (model, rot3)
}

/// Build the fixed `FOV 22° / elevation 24.5°` camera + pose-responsive uniforms for `scene`.
pub fn build_scene_uniforms(scene: &RenderScene, aspect: f32) -> PlaceholderSceneUniforms {
    let (palette, pose, show_desk, white_kb): (BreedPalette, _, bool, bool) = match scene {
        RenderScene::Main(main) => (
            breed_palette(&main.pet.breed),
            main.pet.pose(),
            !main.desk_peripherals_hidden,
            main.white_keyboard,
        ),
        RenderScene::Guest(guest_scene) => (
            breed_palette(&guest_scene.guest.breed),
            guest_scene.guest.pose(),
            guest_scene.guest.prop == CompanionProp::Keyboard,
            guest_scene.white_keyboard,
        ),
    };

    let elev = CAMERA_ELEVATION_DEG.to_radians();
    let cam_dist = 5.45_f32;
    let target = [0.0_f32, 0.06, 0.0];
    let eye = [
        0.0,
        target[1] + cam_dist * elev.sin(),
        cam_dist * elev.cos(),
    ];
    let proj = mat4_perspective(CAMERA_FOV_Y_DEG.to_radians(), aspect, 0.5, 20.0);
    let view = mat4_look_at(eye, target, [0.0, 1.0, 0.0]);
    let vp = mat4_mul(proj, view);

    let lean_x = (pose.spine_lean / 315.0).clamp(-0.18, 0.18);
    let yaw = (pose.face_turn_x * 0.22).clamp(-0.28, 0.28);
    let roll = (-pose.scruff_swing * 0.18 - lean_x * 0.35).clamp(-0.32, 0.32);
    let sleep_squash = 1.0 - 0.12 * pose.sleep_amount.clamp(0.0, 1.0);
    let scruff_stretch = 1.0 + 0.10 * pose.scruff_amount.clamp(0.0, 1.0);

    // Slight screen-right offset (+0.04) matches canonical 2D `cat_cx = 164 / 315` Analytic Hit-Mask!
    let (model, model_rot) = mat4_model_trs(
        [0.04 + lean_x * 0.85, 0.02 + pose.breath_wave * 0.012, 0.0],
        yaw,
        roll,
        [
            1.0 / scruff_stretch.sqrt(),
            sleep_squash * scruff_stretch,
            1.0,
        ],
    );

    let desk_rgb = if white_kb {
        [0.88, 0.90, 0.93]
    } else {
        [0.19, 0.21, 0.26]
    };

    PlaceholderSceneUniforms {
        mvp: mat4_mul(vp, model),
        model_rot,
        primary_rgb: rgba_to_linear_f32(palette.fur_primary),
        secondary_rgb: rgba_to_linear_f32(palette.inner_ear),
        desk_rgb,
        opacity: scene_effective_opacity(scene),
        show_desk,
    }
}

/// Build the static rounded pear/capsule cat + two ear cones + resting paws + slim desk slab mesh.
pub fn build_placeholder_cat_mesh() -> PlaceholderCatMesh {
    let mut vertices = Vec::with_capacity(900 * VERTEX_FLOATS);
    let mut indices = Vec::with_capacity(4200);

    // 1. Plump mochi pear torso ellipsoid centered around y = -0.02
    append_ellipsoid(
        &mut vertices,
        &mut indices,
        [0.0, -0.04, -0.02],
        [0.42, 0.45, 0.36],
        18,
        24,
        0.0,
    );

    // 2. Smooth rounded head sphere overlapping upper torso at y = +0.42
    append_ellipsoid(
        &mut vertices,
        &mut indices,
        [0.0, 0.41, 0.05],
        [0.34, 0.30, 0.31],
        16,
        24,
        0.0,
    );

    // 3. Left & right rounded ear cones tilted outward on the crown
    append_ear_cone(
        &mut vertices,
        &mut indices,
        [-0.20, 0.63, 0.05],
        [-0.31, 0.87, 0.07],
        0.135,
        14,
    );
    append_ear_cone(
        &mut vertices,
        &mut indices,
        [0.20, 0.63, 0.05],
        [0.31, 0.87, 0.07],
        0.135,
        14,
    );

    // 4. Cute plump resting forepaws in front
    append_ellipsoid(
        &mut vertices,
        &mut indices,
        [-0.17, -0.34, 0.31],
        [0.10, 0.075, 0.12],
        10,
        14,
        0.25,
    );
    append_ellipsoid(
        &mut vertices,
        &mut indices,
        [0.17, -0.34, 0.31],
        [0.10, 0.075, 0.12],
        10,
        14,
        0.25,
    );

    // 5. Curled plush tail tucked beside screen-right hip
    append_ellipsoid(
        &mut vertices,
        &mut indices,
        [0.44, -0.10, -0.06],
        [0.16, 0.22, 0.11],
        10,
        14,
        0.0,
    );

    let cat_only_index_count = indices.len() as i32;

    // 6. Optional slim desk keyboard/pad slab in front of paws (`part_tag = 2.0`)
    append_rounded_slab(
        &mut vertices,
        &mut indices,
        [-0.05, -0.45, 0.44],
        [0.58, 0.045, 0.22],
        2.0,
    );

    let with_desk_index_count = indices.len() as i32;

    PlaceholderCatMesh {
        vertices,
        indices,
        cat_only_index_count,
        with_desk_index_count,
    }
}

fn push_vertex(vertices: &mut Vec<f32>, pos: [f32; 3], normal: [f32; 3], part_tag: f32) -> u16 {
    let idx = (vertices.len() / VERTEX_FLOATS) as u16;
    let n = normalize3(normal);
    vertices.extend_from_slice(&[pos[0], pos[1], pos[2], n[0], n[1], n[2], part_tag]);
    idx
}

fn append_ellipsoid(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center: [f32; 3],
    radii: [f32; 3],
    rings: u16,
    sectors: u16,
    part_tag: f32,
) {
    let base = (vertices.len() / VERTEX_FLOATS) as u16;
    let stride = sectors + 1;

    for r in 0..=rings {
        let v = f32::from(r) / f32::from(rings);
        let phi = v * PI;
        let (sin_phi, cos_phi) = phi.sin_cos();

        // Subtle pear widening toward lower half when radii[1] > 0.4 (torso)
        let pear = if radii[1] > 0.40 {
            1.0 + 0.14 * (1.0 - cos_phi) * 0.5
        } else {
            1.0
        };

        for s in 0..=sectors {
            let u = f32::from(s) / f32::from(sectors);
            let theta = u * TAU;
            let (sin_theta, cos_theta) = theta.sin_cos();

            let ux = sin_phi * cos_theta;
            let uy = cos_phi;
            let uz = sin_phi * sin_theta;

            let pos = [
                center[0] + ux * radii[0] * pear,
                center[1] + uy * radii[1],
                center[2] + uz * radii[2] * pear,
            ];
            let normal = [
                ux / (radii[0] * pear).max(1e-4),
                uy / radii[1].max(1e-4),
                uz / (radii[2] * pear).max(1e-4),
            ];
            push_vertex(vertices, pos, normal, part_tag);
        }
    }

    for r in 0..rings {
        for s in 0..sectors {
            let i0 = base + r * stride + s;
            let i1 = i0 + 1;
            let i2 = i0 + stride;
            let i3 = i2 + 1;
            indices.extend_from_slice(&[i0, i2, i1, i1, i2, i3]);
        }
    }
}

fn append_ear_cone(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    base_center: [f32; 3],
    tip: [f32; 3],
    base_radius: f32,
    sectors: u16,
) {
    let axis = normalize3([
        tip[0] - base_center[0],
        tip[1] - base_center[1],
        tip[2] - base_center[2],
    ]);
    let side_a = normalize3(cross3(axis, [0.0, 0.0, 1.0]));
    let side_b = normalize3(cross3(side_a, axis));

    let tip_idx = push_vertex(vertices, tip, axis, 0.35);
    let ring_start = (vertices.len() / VERTEX_FLOATS) as u16;

    for s in 0..=sectors {
        let theta = (f32::from(s) / f32::from(sectors)) * TAU;
        let (st, ct) = theta.sin_cos();
        let radial = [
            side_a[0] * ct + side_b[0] * st,
            side_a[1] * ct + side_b[1] * st,
            side_a[2] * ct + side_b[2] * st,
        ];
        let pos = [
            base_center[0] + radial[0] * base_radius,
            base_center[1] + radial[1] * base_radius,
            base_center[2] + radial[2] * base_radius,
        ];
        let n = normalize3([
            radial[0] * 0.85 + axis[0] * 0.45,
            radial[1] * 0.85 + axis[1] * 0.45,
            radial[2] * 0.85 + axis[2] * 0.45,
        ]);
        // Front-facing inner ear gets subtle pink inner-ear tint (`part_tag = 0.75`)
        let frontness = radial[2].max(0.0);
        push_vertex(vertices, pos, n, frontness * 0.75);
    }

    for s in 0..sectors {
        let b0 = ring_start + s;
        let b1 = b0 + 1;
        indices.extend_from_slice(&[tip_idx, b0, b1]);
    }
}

fn append_rounded_slab(
    vertices: &mut Vec<f32>,
    indices: &mut Vec<u16>,
    center: [f32; 3],
    half: [f32; 3],
    part_tag: f32,
) {
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        // +Y top
        (
            [0.0, 1.0, 0.0],
            [
                [-1.0, 1.0, -1.0],
                [-1.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, -1.0],
            ],
        ),
        // -Y bottom
        (
            [0.0, -1.0, 0.0],
            [
                [-1.0, -1.0, -1.0],
                [1.0, -1.0, -1.0],
                [1.0, -1.0, 1.0],
                [-1.0, -1.0, 1.0],
            ],
        ),
        // +Z front
        (
            [0.0, 0.0, 1.0],
            [
                [-1.0, -1.0, 1.0],
                [1.0, -1.0, 1.0],
                [1.0, 1.0, 1.0],
                [-1.0, 1.0, 1.0],
            ],
        ),
        // -Z back
        (
            [0.0, 0.0, -1.0],
            [
                [1.0, -1.0, -1.0],
                [-1.0, -1.0, -1.0],
                [-1.0, 1.0, -1.0],
                [1.0, 1.0, -1.0],
            ],
        ),
        // +X right
        (
            [1.0, 0.0, 0.0],
            [
                [1.0, -1.0, 1.0],
                [1.0, -1.0, -1.0],
                [1.0, 1.0, -1.0],
                [1.0, 1.0, 1.0],
            ],
        ),
        // -X left
        (
            [-1.0, 0.0, 0.0],
            [
                [-1.0, -1.0, -1.0],
                [-1.0, -1.0, 1.0],
                [-1.0, 1.0, 1.0],
                [-1.0, 1.0, -1.0],
            ],
        ),
    ];

    for (normal, quad) in faces {
        let v0 = push_vertex(
            vertices,
            [
                center[0] + quad[0][0] * half[0],
                center[1] + quad[0][1] * half[1],
                center[2] + quad[0][2] * half[2],
            ],
            normal,
            part_tag,
        );
        for corner in &quad[1..] {
            push_vertex(
                vertices,
                [
                    center[0] + corner[0] * half[0],
                    center[1] + corner[1] * half[1],
                    center[2] + corner[2] * half[2],
                ],
                normal,
                part_tag,
            );
        }
        indices.extend_from_slice(&[v0, v0 + 1, v0 + 2, v0, v0 + 2, v0 + 3]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurocat_core::PetState;

    #[test]
    fn msaa_candidates_degrade_4_to_2_to_1_respecting_driver_limit() {
        assert_eq!(msaa_sample_candidates(8), vec![4, 2, 1]);
        assert_eq!(msaa_sample_candidates(4), vec![4, 2, 1]);
        assert_eq!(msaa_sample_candidates(2), vec![2, 1]);
        assert_eq!(msaa_sample_candidates(1), vec![1]);
        assert_eq!(msaa_sample_candidates(0), vec![1]);
    }

    #[test]
    fn placeholder_mesh_has_unit_normals_and_projects_inside_transparent_corner_bounds() {
        let mesh = build_placeholder_cat_mesh();
        assert!(mesh.cat_only_index_count > 0);
        assert!(mesh.with_desk_index_count > mesh.cat_only_index_count);
        assert_eq!(mesh.vertices.len() % VERTEX_FLOATS, 0);

        let vert_count = mesh.vertices.len() / VERTEX_FLOATS;
        for &idx in &mesh.indices {
            assert!((idx as usize) < vert_count);
        }

        let scene = RenderScene::main(PetState::new("ragdoll"));
        let uniforms = build_scene_uniforms(&scene, 315.0 / 330.0);

        let mut min_ndc_x = f32::INFINITY;
        let mut max_ndc_x = f32::NEG_INFINITY;
        let mut min_ndc_y = f32::INFINITY;
        let mut max_ndc_y = f32::NEG_INFINITY;

        for v_idx in 0..vert_count {
            let base = v_idx * VERTEX_FLOATS;
            let pos = [
                mesh.vertices[base],
                mesh.vertices[base + 1],
                mesh.vertices[base + 2],
            ];
            let norm = [
                mesh.vertices[base + 3],
                mesh.vertices[base + 4],
                mesh.vertices[base + 5],
            ];
            let len = (norm[0] * norm[0] + norm[1] * norm[1] + norm[2] * norm[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-3, "non-unit normal: {norm:?}");

            let clip = mat4_mul_point(uniforms.mvp, pos);
            assert!(clip[3] > 0.1, "vertex behind near plane: {clip:?}");
            let ndc_x = clip[0] / clip[3];
            let ndc_y = clip[1] / clip[3];
            let ndc_z = clip[2] / clip[3];
            assert!(
                (-1.0..=1.0).contains(&ndc_z),
                "ndc_z out of clip depth: {ndc_z}"
            );
            min_ndc_x = min_ndc_x.min(ndc_x);
            max_ndc_x = max_ndc_x.max(ndc_x);
            min_ndc_y = min_ndc_y.min(ndc_y);
            max_ndc_y = max_ndc_y.max(ndc_y);
        }

        // Fixed FOV 22 deg / elevation 24.5 deg framing leaves generous transparent borders & corners
        assert!(min_ndc_x > -0.88 && max_ndc_x < 0.88);
        assert!(min_ndc_y > -0.88 && max_ndc_y < 0.88);
        // Spans central head + torso region overlapping Analytic Hit-Mask
        assert!(min_ndc_x < -0.15 && max_ndc_x > 0.20);
        assert!(min_ndc_y < -0.25 && max_ndc_y > 0.35);
    }
}
