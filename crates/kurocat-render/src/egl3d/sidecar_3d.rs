//! Pure-Rust headless builders and deterministic `anim` evaluators for 3D `sticker_2d`
//! (alpha-blended textured quad) and `procedural_3d` (bounded multi-primitive studio mesh)
//! **Wardrobe Loadout** sidecars (`wardrobe-accessories/<id>.json`, ADR 0008, ADR 0010).

#![forbid(unsafe_code)]

use core::f32::consts::{PI, TAU};

use kurocat_core::{
    parse_hex_rgb_u8, CatPose, WardrobeAccessorySidecar, WardrobeProceduralShape,
    WardrobeSidecarAnim, WardrobeSidecarError, WardrobeSidecarGlbSpec, WardrobeSidecarStickerSpec,
    WardrobeSlot, WardrobeTransform,
};

use super::cat_mesh::CatAnchors3d;
use super::glb_loader::{
    evaluate_glb_slot_model_matrix, DecodedGlbTexture, GlbAlphaMode, GlbPrimitiveDraw3d,
    GlbTextureColorSpace, LoadedGlbAccessory, GLB_VERTEX_FLOATS,
};
use super::mesh::{
    add3, hex_rgb, lerp3, mat3_mul_vec3, mat4_from_rot3_trans_scale, mat4_identity, mat4_mul,
    mat4_transform_point3, mat4_translation, mat4_trs_yxz, normal_mat3_from_mat4, normalize3,
    scale3, srgb_rgb_to_linear, sub3,
};

/// Upper bound on primitive count accepted from a single `procedural_3d` sidecar.
pub const MAX_PROCEDURAL_PRIMITIVES: usize = 128;

/// Upper bound on total vertices generated for a single `procedural_3d` sidecar.
pub const MAX_PROCEDURAL_VERTICES: usize = 65_536;

/// Custom 3D sidecar mode metadata retained by `GlbGpuCache` for per-frame slot anchor evaluation.
#[derive(Debug, Clone, PartialEq)]
pub enum CustomSidecar3dKind {
    Glb(Option<WardrobeSidecarGlbSpec>),
    Sticker(Option<WardrobeSidecarStickerSpec>),
    Procedural3d,
}

/// Evaluate deterministic 3D 4x4 local animation transform for official sidecar `anim` modes
/// (`"none"`, `"float"`, `"bob"`, `"sway"`, `"spin"`) driven by `elapsed_secs`.
pub fn evaluate_sidecar_anim_3d(anim: WardrobeSidecarAnim, elapsed_secs: f32) -> [f32; 16] {
    let t = if elapsed_secs.is_finite() {
        elapsed_secs
    } else {
        0.0
    };
    match anim {
        WardrobeSidecarAnim::None => mat4_identity(),
        WardrobeSidecarAnim::Float => {
            let phase = (t * 2.6).rem_euclid(TAU);
            mat4_translation([0.0, phase.sin() * 0.028, 0.0])
        }
        WardrobeSidecarAnim::Bob => {
            let phase = (t * 3.6).rem_euclid(TAU);
            let dy = phase.sin() * 0.024;
            let roll = (phase * 0.5).cos() * 0.045;
            mat4_trs_yxz([0.0, dy, 0.0], 0.0, 0.0, roll, [1.0, 1.0, 1.0])
        }
        WardrobeSidecarAnim::Sway => {
            let phase = (t * 3.12).rem_euclid(TAU);
            mat4_trs_yxz(
                [0.0, 0.0, 0.0],
                0.0,
                0.0,
                phase.sin() * 0.095,
                [1.0, 1.0, 1.0],
            )
        }
        WardrobeSidecarAnim::Spin => {
            let yaw = (t * 1.1).rem_euclid(TAU);
            mat4_trs_yxz([0.0, 0.0, 0.0], 0.0, yaw, 0.0, [1.0, 1.0, 1.0])
        }
    }
}

/// Evaluate the 4x4 world model matrix for any custom sidecar (`glb_3d`, `sticker_2d`, `procedural_3d`)
/// attached to `anchors` with user `WardrobeTransform`, live `CatPose` kinematics, and deterministic `anim`.
pub fn evaluate_custom_sidecar_model_matrix_3d(
    slot: WardrobeSlot,
    anchors: &CatAnchors3d,
    user_transform: WardrobeTransform,
    kind: &CustomSidecar3dKind,
    anim: WardrobeSidecarAnim,
    pose: &CatPose,
) -> [f32; 16] {
    let anim_mat = evaluate_sidecar_anim_3d(anim, pose.elapsed_secs);
    match kind {
        CustomSidecar3dKind::Glb(spec) => {
            let base =
                evaluate_glb_slot_model_matrix(slot, anchors, user_transform, spec.as_ref(), pose);
            mat4_mul(base, anim_mat)
        }
        CustomSidecar3dKind::Sticker(spec) => {
            let ut = user_transform.normalized();
            let ox = spec
                .as_ref()
                .map_or(0.0, WardrobeSidecarStickerSpec::effective_offset_x);
            let oy = spec
                .as_ref()
                .map_or(0.0, WardrobeSidecarStickerSpec::effective_offset_y);
            let (anchor_mat, local_pos, roll) = match slot {
                WardrobeSlot::HeadTop => {
                    let sway =
                        -pose.typing_sway * 0.028 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.022;
                    let bob = pose.breath_wave * 0.002;
                    (
                        anchors.head_top,
                        [ut.x * 0.42 + ox, 0.06 + ut.y * 0.42 + oy + bob, 0.16],
                        sway,
                    )
                }
                WardrobeSlot::Face => (
                    anchors.face,
                    [ut.x * 0.36 + ox, -0.015 + ut.y * 0.34 + oy, 0.039],
                    0.0,
                ),
                WardrobeSlot::Neck => {
                    let roll = pose.tag_swing_angle * 0.14 + pose.typing_sway * 0.030;
                    (
                        anchors.neck,
                        [ut.x * 0.30 + ox, -0.015 + ut.y * 0.28 + oy, 0.015],
                        roll,
                    )
                }
            };
            let local = mat4_trs_yxz(local_pos, 0.0, 0.0, roll, [ut.scale, ut.scale, ut.scale]);
            mat4_mul(mat4_mul(anchor_mat, local), anim_mat)
        }
        CustomSidecar3dKind::Procedural3d => {
            let ut = user_transform.normalized();
            let (anchor_mat, local_pos, roll) = match slot {
                WardrobeSlot::HeadTop => {
                    let sway =
                        -pose.typing_sway * 0.028 - pose.scruff_swing.clamp(-1.5, 1.5) * 0.022;
                    let bob = pose.breath_wave * 0.002;
                    (
                        anchors.head_top,
                        [ut.x * 0.42, -0.010 + ut.y * 0.42 + bob, 0.0],
                        sway,
                    )
                }
                WardrobeSlot::Face => (
                    anchors.face,
                    [ut.x * 0.36, -0.015 + ut.y * 0.34, 0.039],
                    0.0,
                ),
                WardrobeSlot::Neck => {
                    let roll = pose.tag_swing_angle * 0.14 + pose.typing_sway * 0.030;
                    (
                        anchors.neck,
                        [ut.x * 0.30, -0.015 + ut.y * 0.28, 0.015],
                        roll,
                    )
                }
            };
            let local = mat4_trs_yxz(local_pos, 0.0, 0.0, roll, [ut.scale, ut.scale, ut.scale]);
            mat4_mul(mat4_mul(anchor_mat, local), anim_mat)
        }
    }
}

/// Decode a `mode: "sticker_2d"` sidecar into an aspect-preserving alpha-blended 3D quad
/// (`GlbAlphaMode::Blend`, `unlit: true`) paired with its RGBA8 GPU texture.
pub fn build_sticker_quad_3d_for_slot(
    sidecar: &WardrobeAccessorySidecar,
    slot: WardrobeSlot,
) -> Result<LoadedGlbAccessory, WardrobeSidecarError> {
    let decoded = sidecar.decode_sticker_image()?;
    let base_h = match slot {
        WardrobeSlot::HeadTop => 0.46,
        WardrobeSlot::Face => 0.34,
        WardrobeSlot::Neck => 0.36,
    };
    let scale_mult = sidecar
        .sticker
        .as_ref()
        .map_or(1.0, WardrobeSidecarStickerSpec::effective_scale);
    let h = (base_h * scale_mult).max(0.02);
    let aspect = ((decoded.width as f32) / (decoded.height.max(1) as f32)).clamp(0.05, 20.0);
    let w = h * aspect;
    let hw = w * 0.5;
    let hh = h * 0.5;

    // Row 0 of `decoded.rgba8` is top of image (`v = 0.0` at `y = +hh`, `v = 1.0` at `y = -hh`).
    let quad_verts = [
        ([-hw, -hh, 0.0], [0.0, 1.0]),
        ([hw, -hh, 0.0], [1.0, 1.0]),
        ([hw, hh, 0.0], [1.0, 0.0]),
        ([-hw, hh, 0.0], [0.0, 0.0]),
    ];
    let mut vertices = Vec::with_capacity(4 * GLB_VERTEX_FLOATS);
    for (pos, uv) in quad_verts {
        vertices.extend_from_slice(&[
            pos[0], pos[1], pos[2], 0.0, 0.0, 1.0, uv[0], uv[1], 1.0, 1.0, 1.0, 1.0,
        ]);
    }
    let indices = vec![0, 1, 2, 0, 2, 3];
    let bounds = ([-hw, -hh, 0.0], [hw, hh, 0.0]);

    Ok(LoadedGlbAccessory {
        slot,
        vertices,
        indices,
        primitives: vec![GlbPrimitiveDraw3d {
            first_index: 0,
            index_count: 6,
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            base_color_texture: Some(0),
            metallic_factor: 0.0,
            roughness_factor: 1.0,
            metallic_roughness_texture: None,
            emissive_factor: [0.0, 0.0, 0.0],
            emissive_texture: None,
            alpha_mode: GlbAlphaMode::Blend,
            double_sided: true,
            unlit: true,
            center: [0.0, 0.0, 0.0],
        }],
        textures: vec![DecodedGlbTexture {
            width: decoded.width,
            height: decoded.height,
            rgba8: decoded.rgba8,
            wrap_s_clamp: true,
            wrap_t_clamp: true,
            nearest_filter: false,
            color_space: GlbTextureColorSpace::Srgb,
        }],
        raw_bounds: bounds,
        normalized_bounds: bounds,
        normalization_scale: 1.0,
    })
}

/// Column-major 3x3 intrinsic `XYZ` Euler rotation matrix (`R = Rx(rx) * Ry(ry) * Rz(rz)`),
/// matching Three.js `mesh.rotation.set(rx, ry, rz)` default `'XYZ'` order.
#[inline]
fn mat3_rotation_xyz(rx: f32, ry: f32, rz: f32) -> [f32; 9] {
    let (sx, cx) = rx.sin_cos();
    let (sy, cy) = ry.sin_cos();
    let (sz, cz) = rz.sin_cos();
    [
        // col 0
        cy * cz,
        sx * sy * cz + cx * sz,
        -cx * sy * cz + sx * sz,
        // col 1
        -cy * sz,
        -sx * sy * sz + cx * cz,
        cx * sy * sz + sx * cz,
        // col 2
        sy,
        -sx * cy,
        cx * cy,
    ]
}

#[inline]
fn sanitize_pos_axis(v: f64) -> f32 {
    let f = v as f32;
    if f.is_finite() {
        f.clamp(-3.0, 3.0)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_rot_axis(v: f64) -> f32 {
    let f = v as f32;
    if f.is_finite() {
        f.rem_euclid(TAU)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_scale_axis(v: f64) -> Option<f32> {
    let f = v as f32;
    if !f.is_finite() {
        Some(1.0)
    } else if f.abs() < 0.002 {
        None
    } else {
        Some(f.clamp(-4.0, 4.0))
    }
}

struct PrimEmitCtx<'a> {
    vertices: &'a mut Vec<f32>,
    indices: &'a mut Vec<u32>,
    xform: [f32; 16],
    nrm_mat: [f32; 9],
    color: [f32; 3],
    flip_winding: bool,
}

impl PrimEmitCtx<'_> {
    #[inline]
    fn vertex_count(&self) -> usize {
        self.vertices.len() / GLB_VERTEX_FLOATS
    }

    #[inline]
    fn push_vert(&mut self, local_pos: [f32; 3], local_nrm: [f32; 3]) -> u32 {
        let idx = self.vertex_count() as u32;
        let p = mat4_transform_point3(self.xform, local_pos);
        let n = normalize3(mat3_mul_vec3(self.nrm_mat, local_nrm));
        self.vertices.extend_from_slice(&[
            p[0],
            p[1],
            p[2],
            n[0],
            n[1],
            n[2],
            0.0,
            0.0,
            self.color[0],
            self.color[1],
            self.color[2],
            1.0,
        ]);
        idx
    }

    #[inline]
    fn push_tri(&mut self, a: u32, b: u32, c: u32) {
        if a != b && b != c && a != c {
            if self.flip_winding {
                self.indices.extend_from_slice(&[a, c, b]);
            } else {
                self.indices.extend_from_slice(&[a, b, c]);
            }
        }
    }

    #[inline]
    fn push_quad(&mut self, a: u32, b: u32, c: u32, d: u32) {
        self.push_tri(a, b, c);
        self.push_tri(a, c, d);
    }
}

fn append_unit_sphere(ctx: &mut PrimEmitCtx<'_>, stacks: usize, slices: usize) {
    let base = ctx.vertex_count() as u32;
    let stride = (slices + 1) as u32;
    for i in 0..=stacks {
        let phi = PI * (i as f32) / (stacks as f32);
        let (sin_p, cos_p) = phi.sin_cos();
        for j in 0..=slices {
            let theta = TAU * (j as f32) / (slices as f32);
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [sin_p * sin_t, cos_p, sin_p * cos_t];
            ctx.push_vert(n, n);
        }
    }
    for i in 0..(stacks as u32) {
        for j in 0..(slices as u32) {
            let r0 = base + i * stride + j;
            let r1 = r0 + stride;
            ctx.push_quad(r0, r1, r1 + 1, r0 + 1);
        }
    }
}

fn append_unit_box(ctx: &mut PrimEmitCtx<'_>) {
    let h = 0.5_f32;
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0.0, 0.0, 1.0],
            [[-h, -h, h], [h, -h, h], [h, h, h], [-h, h, h]],
        ),
        (
            [0.0, 0.0, -1.0],
            [[h, -h, -h], [-h, -h, -h], [-h, h, -h], [h, h, -h]],
        ),
        (
            [1.0, 0.0, 0.0],
            [[h, -h, h], [h, -h, -h], [h, h, -h], [h, h, h]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [[-h, -h, -h], [-h, -h, h], [-h, h, h], [-h, h, -h]],
        ),
        (
            [0.0, 1.0, 0.0],
            [[-h, h, h], [h, h, h], [h, h, -h], [-h, h, -h]],
        ),
        (
            [0.0, -1.0, 0.0],
            [[-h, -h, -h], [h, -h, -h], [h, -h, h], [-h, -h, h]],
        ),
    ];
    for (n, corners) in faces {
        let i0 = ctx.push_vert(corners[0], n);
        let i1 = ctx.push_vert(corners[1], n);
        let i2 = ctx.push_vert(corners[2], n);
        let i3 = ctx.push_vert(corners[3], n);
        ctx.push_quad(i0, i1, i2, i3);
    }
}

fn append_unit_rounded_box(ctx: &mut PrimEmitCtx<'_>, subdiv: usize, radius: f32) {
    let h = 0.5_f32;
    let r = radius.clamp(0.02, 0.48);
    let core_h = h - r;
    // 6 cube faces defined by `(normal_dir, right_u_dir, up_v_dir)` with `normal x right = -up`?
    // Verify CCW winding: `(u0,v0) -> (u1,v0) -> (u1,v1) -> (u0,v1)` has outward normal `u_dir x v_dir`!
    let faces: [([f32; 3], [f32; 3], [f32; 3]); 6] = [
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ];
    let stride = (subdiv + 1) as u32;
    for (n_dir, u_dir, v_dir) in faces {
        let base = ctx.vertex_count() as u32;
        for iv in 0..=subdiv {
            let fv = -h + (iv as f32 / subdiv as f32);
            for iu in 0..=subdiv {
                let fu = -h + (iu as f32 / subdiv as f32);
                let p_cube = add3(scale3(n_dir, h), add3(scale3(u_dir, fu), scale3(v_dir, fv)));
                let core = [
                    p_cube[0].clamp(-core_h, core_h),
                    p_cube[1].clamp(-core_h, core_h),
                    p_cube[2].clamp(-core_h, core_h),
                ];
                let n = normalize3(sub3(p_cube, core));
                let pos = add3(core, scale3(n, r));
                ctx.push_vert(pos, n);
            }
        }
        for iv in 0..(subdiv as u32) {
            for iu in 0..(subdiv as u32) {
                let i0 = base + iv * stride + iu;
                let i1 = i0 + 1;
                let i2 = i1 + stride;
                let i3 = i0 + stride;
                ctx.push_quad(i0, i1, i2, i3);
            }
        }
    }
}

fn append_unit_cylinder(ctx: &mut PrimEmitCtx<'_>, slices: usize) {
    let rad = 0.5_f32;
    let hy = 0.5_f32;

    // Lateral tube (`y` in `-0.5..=+0.5`)
    let side_base = ctx.vertex_count() as u32;
    for j in 0..=slices {
        let theta = TAU * (j as f32) / (slices as f32);
        let (sin_t, cos_t) = theta.sin_cos();
        let n = [sin_t, 0.0, cos_t];
        ctx.push_vert([rad * sin_t, -hy, rad * cos_t], n);
        ctx.push_vert([rad * sin_t, hy, rad * cos_t], n);
    }
    for j in 0..(slices as u32) {
        let b0 = side_base + j * 2;
        let t0 = b0 + 1;
        let b1 = b0 + 2;
        let t1 = b0 + 3;
        ctx.push_quad(b0, b1, t1, t0);
    }

    // Top cap (`+Y`)
    let top_center = ctx.push_vert([0.0, hy, 0.0], [0.0, 1.0, 0.0]);
    let top_ring = ctx.vertex_count() as u32;
    for j in 0..=slices {
        let theta = TAU * (j as f32) / (slices as f32);
        let (sin_t, cos_t) = theta.sin_cos();
        ctx.push_vert([rad * sin_t, hy, rad * cos_t], [0.0, 1.0, 0.0]);
    }
    for j in 0..(slices as u32) {
        ctx.push_tri(top_center, top_ring + j, top_ring + j + 1);
    }

    // Bottom cap (`-Y`)
    let bot_center = ctx.push_vert([0.0, -hy, 0.0], [0.0, -1.0, 0.0]);
    let bot_ring = ctx.vertex_count() as u32;
    for j in 0..=slices {
        let theta = TAU * (j as f32) / (slices as f32);
        let (sin_t, cos_t) = theta.sin_cos();
        ctx.push_vert([rad * sin_t, -hy, rad * cos_t], [0.0, -1.0, 0.0]);
    }
    for j in 0..(slices as u32) {
        ctx.push_tri(bot_center, bot_ring + j + 1, bot_ring + j);
    }
}

fn append_unit_cone(ctx: &mut PrimEmitCtx<'_>, slices: usize) {
    let rad = 0.5_f32;
    let hy = 0.5_f32;
    // Slope normal components for `radius = 0.5`, `height = 1.0`: `(h, r) / hypot(h, r)`
    let inv_len = (1.0_f32 + rad * rad).sqrt().recip();
    let nr = inv_len;
    let ny = rad * inv_len;

    let side_base = ctx.vertex_count() as u32;
    for j in 0..=slices {
        let theta = TAU * (j as f32) / (slices as f32);
        let (sin_t, cos_t) = theta.sin_cos();
        let n = [nr * sin_t, ny, nr * cos_t];
        ctx.push_vert([rad * sin_t, -hy, rad * cos_t], n);
        ctx.push_vert([0.0, hy, 0.0], n);
    }
    for j in 0..(slices as u32) {
        let b0 = side_base + j * 2;
        let b1 = b0 + 2;
        let apex = b0 + 1;
        ctx.push_tri(b0, b1, apex);
    }

    let bot_center = ctx.push_vert([0.0, -hy, 0.0], [0.0, -1.0, 0.0]);
    let bot_ring = ctx.vertex_count() as u32;
    for j in 0..=slices {
        let theta = TAU * (j as f32) / (slices as f32);
        let (sin_t, cos_t) = theta.sin_cos();
        ctx.push_vert([rad * sin_t, -hy, rad * cos_t], [0.0, -1.0, 0.0]);
    }
    for j in 0..(slices as u32) {
        ctx.push_tri(bot_center, bot_ring + j + 1, bot_ring + j);
    }
}

/// Three.js `TorusGeometry(0.5, 0.16, 14, 28)` in the XY plane around the Z axis.
fn append_unit_torus_xy(ctx: &mut PrimEmitCtx<'_>, radial_segs: usize, tubular_segs: usize) {
    let major_r = 0.5_f32;
    let tube_r = 0.16_f32;
    let base = ctx.vertex_count() as u32;
    let stride = (tubular_segs + 1) as u32;

    for j in 0..=radial_segs {
        let v = TAU * (j as f32) / (radial_segs as f32);
        let (sin_v, cos_v) = v.sin_cos();
        for i in 0..=tubular_segs {
            let u = TAU * (i as f32) / (tubular_segs as f32);
            let (sin_u, cos_u) = u.sin_cos();
            let ring_r = major_r + tube_r * cos_v;
            let pos = [ring_r * cos_u, ring_r * sin_u, tube_r * sin_v];
            let n = [cos_v * cos_u, cos_v * sin_u, sin_v];
            ctx.push_vert(pos, n);
        }
    }

    for j in 0..(radial_segs as u32) {
        for i in 0..(tubular_segs as u32) {
            let a = base + (j + 1) * stride + i;
            let b = base + j * stride + i;
            let c = b + 1;
            let d = a + 1;
            ctx.push_quad(a, b, c, d);
        }
    }
}

/// Three.js `CapsuleGeometry(0.35, 0.45, 8, 16)` along the vertical Y axis.
fn append_unit_capsule(ctx: &mut PrimEmitCtx<'_>, cap_rings: usize, slices: usize) {
    let rad = 0.35_f32;
    let half_len = 0.225_f32;
    let total_rings = cap_rings * 2 + 1;
    let base = ctx.vertex_count() as u32;
    let stride = (slices + 1) as u32;

    for i in 0..=total_rings {
        let (phi, y_offset) = if i <= cap_rings {
            ((PI * 0.5) * (i as f32) / (cap_rings as f32), half_len)
        } else {
            let k = i - cap_rings - 1;
            (
                (PI * 0.5) + (PI * 0.5) * (k as f32) / (cap_rings as f32),
                -half_len,
            )
        };
        let (sin_p, cos_p) = phi.sin_cos();
        for j in 0..=slices {
            let theta = TAU * (j as f32) / (slices as f32);
            let (sin_t, cos_t) = theta.sin_cos();
            let n = [sin_p * sin_t, cos_p, sin_p * cos_t];
            let pos = [rad * n[0], y_offset + rad * n[1], rad * n[2]];
            ctx.push_vert(pos, n);
        }
    }

    for i in 0..(total_rings as u32) {
        for j in 0..(slices as u32) {
            let r0 = base + i * stride + j;
            let r1 = r0 + stride;
            ctx.push_quad(r0, r1, r1 + 1, r0 + 1);
        }
    }
}

/// Build a bounded, vertex-colored 3D triangle mesh from an official `mode: "procedural_3d"` sidecar
/// (`wardrobe-accessories/<id>.json`), ready for cached single-draw GPU upload.
pub fn build_procedural_3d_for_slot(
    sidecar: &WardrobeAccessorySidecar,
    slot: WardrobeSlot,
) -> Result<LoadedGlbAccessory, WardrobeSidecarError> {
    let primitives = sidecar.validate_procedural_3d()?;
    let mut vertices = Vec::with_capacity(primitives.len().min(16) * 512 * GLB_VERTEX_FLOATS);
    let mut indices = Vec::with_capacity(primitives.len().min(16) * 2048);

    for prim in primitives.iter().take(MAX_PROCEDURAL_PRIMITIVES) {
        if vertices.len() / GLB_VERTEX_FLOATS + 1500 > MAX_PROCEDURAL_VERTICES {
            break;
        }
        let (Some(sx), Some(sy), Some(sz)) = (
            sanitize_scale_axis(prim.scale[0]),
            sanitize_scale_axis(prim.scale[1]),
            sanitize_scale_axis(prim.scale[2]),
        ) else {
            continue;
        };
        let pos = [
            sanitize_pos_axis(prim.pos[0]),
            sanitize_pos_axis(prim.pos[1]),
            sanitize_pos_axis(prim.pos[2]),
        ];
        let [rx, ry, rz] = prim.rot.map_or([0.0, 0.0, 0.0], |r| {
            [
                sanitize_rot_axis(r[0]),
                sanitize_rot_axis(r[1]),
                sanitize_rot_axis(r[2]),
            ]
        });

        let rot3 = mat3_rotation_xyz(rx, ry, rz);
        let xform = mat4_from_rot3_trans_scale(rot3, pos, [sx, sy, sz]);
        let nrm_mat = normal_mat3_from_mat4(xform);
        let flip_winding = (sx * sy * sz) < 0.0;

        let mut rgb = parse_hex_rgb_u8(&prim.color).map_or_else(
            || hex_rgb(0xF5C842),
            |[r, g, b]| {
                [
                    f32::from(r) / 255.0,
                    f32::from(g) / 255.0,
                    f32::from(b) / 255.0,
                ]
            },
        );
        if let Some([er, eg, eb]) = prim.emissive.as_deref().and_then(parse_hex_rgb_u8) {
            let emit_rgb = [
                f32::from(er) / 255.0,
                f32::from(eg) / 255.0,
                f32::from(eb) / 255.0,
            ];
            rgb = lerp3(rgb, emit_rgb, 0.24);
        }
        let linear_rgb = srgb_rgb_to_linear(rgb);

        let mut ctx = PrimEmitCtx {
            vertices: &mut vertices,
            indices: &mut indices,
            xform,
            nrm_mat,
            color: linear_rgb,
            flip_winding,
        };

        match prim.parsed_shape() {
            WardrobeProceduralShape::Sphere | WardrobeProceduralShape::Ellipsoid => {
                append_unit_sphere(&mut ctx, 14, 20);
            }
            WardrobeProceduralShape::Box => {
                append_unit_box(&mut ctx);
            }
            WardrobeProceduralShape::RoundedBox => {
                append_unit_rounded_box(&mut ctx, 5, 0.16);
            }
            WardrobeProceduralShape::Cylinder => {
                append_unit_cylinder(&mut ctx, 20);
            }
            WardrobeProceduralShape::Cone => {
                append_unit_cone(&mut ctx, 20);
            }
            WardrobeProceduralShape::Torus => {
                append_unit_torus_xy(&mut ctx, 12, 24);
            }
            WardrobeProceduralShape::Capsule => {
                append_unit_capsule(&mut ctx, 6, 16);
            }
        }
    }

    if indices.is_empty() || vertices.is_empty() {
        return Err(WardrobeSidecarError::EmptyProceduralPrimitives);
    }

    let mut min_b = [f32::INFINITY; 3];
    let mut max_b = [f32::NEG_INFINITY; 3];
    let (vert_chunks, _) = vertices.as_chunks::<GLB_VERTEX_FLOATS>();
    for v in vert_chunks {
        for axis in 0..3 {
            min_b[axis] = min_b[axis].min(v[axis]);
            max_b[axis] = max_b[axis].max(v[axis]);
        }
    }
    let bounds = (min_b, max_b);
    let center = [
        (min_b[0] + max_b[0]) * 0.5,
        (min_b[1] + max_b[1]) * 0.5,
        (min_b[2] + max_b[2]) * 0.5,
    ];
    let index_count = indices.len() as i32;

    Ok(LoadedGlbAccessory {
        slot,
        vertices,
        indices,
        primitives: vec![GlbPrimitiveDraw3d {
            first_index: 0,
            index_count,
            base_color_factor: [1.0, 1.0, 1.0, 1.0],
            base_color_texture: None,
            metallic_factor: 0.08,
            roughness_factor: 0.46,
            metallic_roughness_texture: None,
            emissive_factor: [0.0, 0.0, 0.0],
            emissive_texture: None,
            alpha_mode: GlbAlphaMode::Opaque,
            double_sided: true,
            unlit: false,
            center,
        }],
        textures: Vec::new(),
        raw_bounds: bounds,
        normalized_bounds: bounds,
        normalization_scale: 1.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};
    use kurocat_core::PetState;
    use std::io::Cursor;

    #[test]
    fn sticker_2d_quad_preserves_aspect_ratio_scale_and_blend_alpha_mode() {
        let mut png_bytes = Vec::new();
        let img = RgbaImage::from_pixel(40, 20, Rgba([0x48, 0xB8, 0xE8, 0xCC]));
        img.write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .unwrap();

        let mut sidecar = WardrobeAccessorySidecar::from_sticker_bytes(
            "community:stk-ribbon-1234",
            "蝴蝶结贴纸",
            WardrobeSlot::HeadTop,
            &png_bytes,
        )
        .unwrap();
        sidecar.sticker.as_mut().unwrap().scale = Some(1.5);

        let quad = build_sticker_quad_3d_for_slot(&sidecar, WardrobeSlot::HeadTop)
            .expect("build 3D sticker quad");
        assert_eq!(quad.vertex_count(), 4);
        assert_eq!(quad.triangle_count(), 2);
        assert_eq!(quad.textures.len(), 1);
        assert_eq!(quad.textures[0].width, 40);
        assert_eq!(quad.textures[0].height, 20);
        assert!(quad.has_translucent_primitives());
        assert!(!quad.has_opaque_primitives());
        assert!(quad.primitives[0].unlit);

        // Aspect 2:1 with HeadTop base height 0.46 * 1.5 = 0.69 -> width = 1.38
        let (min_b, max_b) = quad.normalized_bounds;
        let w = max_b[0] - min_b[0];
        let h = max_b[1] - min_b[1];
        assert!((h - 0.69).abs() < 1e-4, "expected height 0.69, got {h}");
        assert!((w - 1.38).abs() < 1e-4, "expected width 1.38, got {w}");
    }

    #[test]
    fn procedural_3d_builds_bounded_valid_geometry_across_all_eight_shapes_and_caps_primitives() {
        let raw_json = r##"{
            "slot": "headTop",
            "mode": "procedural_3d",
            "anim": "float",
            "procedural3d": {
                "primitives": [
                    { "shape": "sphere", "pos": [0.0, 0.2, 0.0], "scale": [0.15, 0.15, 0.15], "color": "#ffe066" },
                    { "shape": "ellipsoid", "pos": [-0.1, 0.25, 0.0], "scale": [0.2, 0.1, 0.14], "color": "#ff88aa" },
                    { "shape": "box", "pos": [0.1, 0.12, 0.05], "rot": [0.2, 0.4, -0.1], "scale": [0.12, 0.08, 0.1], "color": "#52f7d4" },
                    { "shape": "roundedBox", "pos": [0.0, 0.35, 0.0], "scale": [0.16, 0.12, 0.16], "color": "#2d214a", "emissive": "#f5c842" },
                    { "shape": "cylinder", "pos": [0.0, 0.05, 0.0], "scale": [0.3, 0.06, 0.3], "color": "#c44552" },
                    { "shape": "cone", "pos": [0.05, 0.48, -0.02], "scale": [0.18, 0.28, 0.18], "color": "#3d7fd6" },
                    { "shape": "torus", "pos": [0.0, 0.56, 0.0], "rot": [1.5708, 0.0, 0.0], "scale": [0.42, 0.42, 0.42], "color": "#ffe066" },
                    { "shape": "capsule", "pos": [-0.18, 0.18, 0.04], "scale": [-0.12, 0.18, 0.12], "color": "#66cc52" }
                ]
            }
        }"##;
        let sidecar: WardrobeAccessorySidecar = serde_json::from_str(raw_json).unwrap();
        let mesh = build_procedural_3d_for_slot(&sidecar, WardrobeSlot::HeadTop)
            .expect("build procedural_3d mesh");

        let v_count = mesh.vertex_count();
        assert!(v_count > 100 && v_count <= MAX_PROCEDURAL_VERTICES);
        assert!(mesh.triangle_count() > 150);
        assert!(mesh.has_opaque_primitives());
        assert!(!mesh.has_translucent_primitives());

        // Every vertex must have finite bounded coordinates, unit normal, and valid [0..1] RGBA color
        let (verts, _) = mesh.vertices.as_chunks::<GLB_VERTEX_FLOATS>();
        for (vi, v) in verts.iter().enumerate() {
            assert!(
                v.iter().all(|f| f.is_finite()),
                "non-finite float at vertex {vi}: {v:?}"
            );
            assert!(v[0].abs() <= 8.0 && v[1].abs() <= 8.0 && v[2].abs() <= 8.0);
            let n_len = (v[3] * v[3] + v[4] * v[4] + v[5] * v[5]).sqrt();
            assert!(
                (n_len - 1.0).abs() < 1e-3,
                "vertex {vi} normal not unit length: {n_len}"
            );
            for &c in &v[8..12] {
                assert!((0.0..=1.0).contains(&c));
            }
        }
        for &idx in &mesh.indices {
            assert!((idx as usize) < v_count, "index {idx} >= {v_count}");
        }

        // Verify safety cap when > MAX_PROCEDURAL_PRIMITIVES primitives are supplied
        let mut many_sidecar = sidecar;
        let single_box = many_sidecar.procedural3d.as_ref().unwrap().primitives[2].clone();
        many_sidecar.procedural3d.as_mut().unwrap().primitives =
            vec![single_box; MAX_PROCEDURAL_PRIMITIVES + 64];
        let capped_mesh =
            build_procedural_3d_for_slot(&many_sidecar, WardrobeSlot::HeadTop).unwrap();
        assert_eq!(
            capped_mesh.vertex_count(),
            MAX_PROCEDURAL_PRIMITIVES * 24,
            "primitive count must be capped cleanly at MAX_PROCEDURAL_PRIMITIVES"
        );
    }

    #[test]
    fn sidecar_anim_3d_produces_deterministic_finite_transforms_across_modes_and_slots() {
        let pet_a = PetState::new("ragdoll");
        let mut pet_b = PetState::new("ragdoll");
        pet_b.tick(0.30);
        pet_b.tick(0.30);

        let pose_a = pet_a.pose();
        let pose_b = pet_b.pose();
        let anchors_a = super::super::cat_mesh::cat_anchors_from_pose(&pose_a);
        let anchors_b = super::super::cat_mesh::cat_anchors_from_pose(&pose_b);

        for anim in [
            WardrobeSidecarAnim::Float,
            WardrobeSidecarAnim::Bob,
            WardrobeSidecarAnim::Sway,
            WardrobeSidecarAnim::Spin,
        ] {
            let m0 = evaluate_sidecar_anim_3d(anim, 0.0);
            let m1 = evaluate_sidecar_anim_3d(anim, 0.45);
            let m1_repeat = evaluate_sidecar_anim_3d(anim, 0.45);
            let m_huge = evaluate_sidecar_anim_3d(anim, 250_000.0);
            let m_nan = evaluate_sidecar_anim_3d(anim, f32::NAN);

            assert_eq!(m1, m1_repeat, "anim {anim:?} must be 100% deterministic");
            assert_ne!(m0, m1, "anim {anim:?} must vary over time");
            assert_eq!(m_nan, m0, "non-finite time must fall back safely to t=0");
            assert!(m_huge.iter().all(|f| f.is_finite() && f.abs() <= 4.0));

            for slot in WardrobeSlot::ALL {
                for kind in [
                    CustomSidecar3dKind::Glb(None),
                    CustomSidecar3dKind::Sticker(None),
                    CustomSidecar3dKind::Procedural3d,
                ] {
                    let world_a = evaluate_custom_sidecar_model_matrix_3d(
                        slot,
                        &anchors_a,
                        WardrobeTransform::new(0.2, -0.1, 1.2),
                        &kind,
                        anim,
                        &pose_a,
                    );
                    let world_b = evaluate_custom_sidecar_model_matrix_3d(
                        slot,
                        &anchors_b,
                        WardrobeTransform::new(0.2, -0.1, 1.2),
                        &kind,
                        anim,
                        &pose_b,
                    );
                    assert!(world_a.iter().all(|f| f.is_finite()));
                    assert!(world_b.iter().all(|f| f.is_finite()));
                    assert_ne!(world_a, world_b);
                }
            }
        }
    }
}
